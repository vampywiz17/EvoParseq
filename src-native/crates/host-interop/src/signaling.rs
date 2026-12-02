//! Account signaling has its own lifecycle; losing it is not peer failure.
use crate::liveness::{Backoff, Health, NetworkEvent, SIGNAL_CONNECT};
use anyhow::Result;
use futures_util::{stream, SinkExt, Stream, StreamExt};
use serde_json::Value;
use std::{future::Future, time::Duration};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::Instant;
use tokio_tungstenite::{
    tungstenite::{self, client::IntoClientRequest, http::HeaderValue, Message},
    WebSocketStream,
};

pub(crate) type Socket = WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Static error categories deliberately discard server text, token-bearing URLs,
/// headers and the underlying TLS/HTTP error's potentially sensitive Display.
#[derive(Debug)]
pub(crate) struct Failure {
    cause: &'static str,
    code: Option<u16>,
    terminal: bool,
    expired: bool,
}
impl Failure {
    fn new(cause: &'static str, terminal: bool) -> Self {
        Self {
            cause,
            terminal,
            code: None,
            expired: false,
        }
    }
    fn websocket(error: tungstenite::Error) -> Self {
        match error {
            tungstenite::Error::Http(response) => {
                let code = response.status().as_u16();
                Self {
                    cause: "http",
                    code: Some(code),
                    terminal: (400..500).contains(&code) && code != 429,
                    expired: matches!(code, 401 | 403),
                }
            }
            tungstenite::Error::Io(error) => {
                if error
                    .get_ref()
                    .is_some_and(|inner| inner.is::<rustls::Error>())
                {
                    Self::new("tls_validation", true)
                } else {
                    Self::new("connection_lost", false)
                }
            }
            tungstenite::Error::ConnectionClosed
            | tungstenite::Error::AlreadyClosed
            | tungstenite::Error::Protocol(
                tungstenite::error::ProtocolError::ResetWithoutClosingHandshake
                | tungstenite::error::ProtocolError::HandshakeIncomplete,
            ) => Self::new("connection_lost", false),
            // Certificate validation, protocol/framing and capacity errors are
            // not a reason to downgrade security or retry a broken contract.
            _ => Self::new("tls_or_protocol", true),
        }
    }
    fn close(code: Option<u16>) -> Self {
        Self {
            cause: "websocket_close",
            code,
            terminal: code.is_some_and(|c| matches!(c, 1002 | 1003 | 1007..=1010)),
            expired: false,
        }
    }
    pub(crate) fn into_error(self) -> anyhow::Error {
        if self.expired {
            crate::ExpiredSession.into()
        } else {
            anyhow::anyhow!("Phaze signaling {}", self.cause)
        }
    }
}

pub(crate) async fn open(url: &str, token: &str) -> std::result::Result<Socket, Failure> {
    let mut request = url
        .into_client_request()
        .map_err(|_| Failure::new("invalid_request", true))?;
    let mut header = HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| Failure::new("invalid_session", true))?;
    header.set_sensitive(true);
    request.headers_mut().insert("Authorization", header);
    let config = tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(1024 * 1024))
        .max_frame_size(Some(1024 * 1024));
    let tls = crate::tls().map_err(|_| Failure::new("tls_configuration", true))?;
    match tokio::time::timeout(
        SIGNAL_CONNECT,
        tokio_tungstenite::connect_async_tls_with_config(
            request,
            Some(config),
            false,
            Some(tokio_tungstenite::Connector::Rustls(tls)),
        ),
    )
    .await
    {
        Ok(result) => result.map(|(socket, _)| socket).map_err(Failure::websocket),
        Err(_) => Err(Failure::new("connect_timeout", false)),
    }
}

pub(crate) async fn send<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    health: &Health,
    message: Message,
) -> std::result::Result<(), Failure> {
    tokio::time::timeout_at(Instant::from_std(health.deadline()), socket.send(message))
        .await
        .map_err(|_| Failure::new("write_timeout", false))?
        .map_err(Failure::websocket)
}

/// Stock application messages with a zero/missing timestamp also acknowledge
/// service liveness. This never substitutes for the encrypted peer CD03 clock.
fn acknowledges(value: &Value) -> bool {
    value.is_object()
        && match value.get("timestamp") {
            None | Some(Value::Null) => true,
            Some(Value::Number(n)) => n.as_u64() == Some(0),
            Some(Value::String(s)) => s == "0001-01-01T00:00:00Z",
            _ => false,
        }
}

pub(crate) async fn receive<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    health: &mut Health,
    deadline: Option<Instant>,
) -> std::result::Result<Value, Failure> {
    loop {
        let write_until = deadline.map_or(Instant::from_std(health.deadline()), |phase| {
            phase.min(Instant::from_std(health.deadline()))
        });
        let overall = async {
            if let Some(deadline) = deadline {
                tokio::time::sleep_until(deadline).await
            } else {
                std::future::pending::<()>().await
            }
        };
        tokio::select! {
            biased;
            _ = overall => return Err(Failure::new("phase_timeout", false)),
            _ = tokio::time::sleep_until(Instant::from_std(health.deadline())) => return Err(Failure::new("pong_timeout", false)),
            _ = tokio::time::sleep_until(Instant::from_std(health.next_ping)) => {
                tokio::time::timeout_at(write_until, send(socket, health, Message::Ping(b"ping".as_slice().into()))).await
                    .map_err(|_| Failure::new("write_timeout", false))??;
                health.ping_sent(Instant::now().into_std());
            }
            message = socket.next() => match message {
                Some(Ok(Message::Pong(payload))) if payload.as_ref() == b"ping" => health.pong(Instant::now().into_std()),
                Some(Ok(Message::Ping(_))) => {
                    // Tungstenite queues the RFC 6455 same-payload Pong itself.
                    tokio::time::timeout_at(write_until, socket.flush()).await
                        .map_err(|_| Failure::new("write_timeout", false))?.map_err(Failure::websocket)?;
                }
                Some(Ok(Message::Text(text))) => if let Ok(value) = serde_json::from_str::<Value>(&text) {
                    if value["action"] == "close" { return Err(Failure::new("service_close", true)) }
                    if acknowledges(&value) { health.pong(Instant::now().into_std()); }
                    return Ok(value);
                },
                Some(Ok(Message::Close(frame))) => return Err(Failure::close(frame.map(|f| f.code.into()))),
                Some(Err(error)) => return Err(Failure::websocket(error)),
                None => return Err(Failure::new("connection_lost", false)),
                _ => {}
            }
        }
    }
}

pub(crate) async fn ready<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    health: &mut Health,
) -> std::result::Result<(), Failure> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while receive(socket, health, Some(deadline)).await?["action"] != "ready" {}
    Ok(())
}

pub(crate) enum Event {
    Network(NetworkEvent),
    Stopped(Failure),
}
pub(crate) fn apply(event: Option<Event>, sink: &mut impl crate::Sink) -> Result<()> {
    match event {
        Some(Event::Network(event)) => {
            sink.network_event(&event);
            Ok(())
        }
        Some(Event::Stopped(failure)) => {
            sink.network_event(&NetworkEvent::SignalingStopped {
                cause: failure.cause,
                close_code: failure.code,
            });
            Err(failure.into_error())
        }
        None => anyhow::bail!("Phaze signaling monitor stopped"),
    }
}

struct State<S, C> {
    online: Option<(WebSocketStream<S>, Health, Instant)>,
    connect: C,
    backoff: Backoff,
    delay: Option<Duration>,
    ended: bool,
}

/// Unfold retains the in-flight connect/write future when a transport select
/// branch wins. Dropping the stream cancels all signaling work with the peer.
/// No detached worker, event queue, new peer offer or route change is involved.
pub(crate) fn monitor<S, C, F>(
    socket: WebSocketStream<S>,
    health: Health,
    connect: C,
) -> impl Stream<Item = Event>
where
    S: AsyncRead + AsyncWrite + Unpin,
    C: FnMut() -> F,
    F: Future<Output = std::result::Result<(WebSocketStream<S>, Health), Failure>>,
{
    stream::unfold(
        State {
            online: Some((socket, health, Instant::now())),
            connect,
            backoff: Backoff::default(),
            delay: None,
            ended: false,
        },
        |mut state| async move {
            if state.ended {
                return None;
            }
            let failure = if let Some((mut socket, mut health, started)) = state.online.take() {
                let failure = loop {
                    if let Err(failure) = receive(&mut socket, &mut health, None).await {
                        break failure;
                    }
                };
                state.backoff.stable(started.elapsed());
                failure
            } else if let Some(delay) = state.delay.take() {
                tokio::time::sleep(delay).await;
                match (state.connect)().await {
                    Ok((socket, health)) => {
                        state.online = Some((socket, health, Instant::now()));
                        return Some((Event::Network(NetworkEvent::SignalingRestored), state));
                    }
                    Err(failure) => failure,
                }
            } else {
                let mut jitter = [0];
                // Timer jitter is not security material; no retry spin if OS RNG fails.
                let _ = getrandom::fill(&mut jitter);
                let (attempt, delay) = state.backoff.next(jitter[0]);
                state.delay = Some(delay);
                return Some((
                    Event::Network(NetworkEvent::SignalingRetry {
                        attempt,
                        delay_ms: delay.as_millis() as u64,
                    }),
                    state,
                ));
            };
            let event = if failure.terminal {
                state.ended = true;
                Event::Stopped(failure)
            } else {
                Event::Network(NetworkEvent::SignalingLost {
                    cause: failure.cause,
                    close_code: failure.code,
                })
            };
            Some((event, state))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use tokio::io::DuplexStream;
    use tungstenite::protocol::{frame::coding::CloseCode, CloseFrame, Role};

    async fn pair() -> (WebSocketStream<DuplexStream>, WebSocketStream<DuplexStream>) {
        let (a, b) = tokio::io::duplex(8192);
        tokio::join!(
            WebSocketStream::from_raw_socket(a, Role::Client, None),
            WebSocketStream::from_raw_socket(b, Role::Server, None)
        )
    }
    fn health() -> Health {
        Health::new(Instant::now().into_std())
    }
    fn lost(event: Option<Event>, cause: &str) {
        assert!(
            matches!(event, Some(Event::Network(NetworkEvent::SignalingLost {cause: actual, ..})) if actual == cause)
        );
    }

    #[test]
    fn errors_preserve_authentication_and_redact_remote_details() {
        for code in [401, 403, 404, 429, 500] {
            let response = tungstenite::http::Response::builder()
                .status(code)
                .header("secret", "credential")
                .body(None)
                .unwrap();
            let f = Failure::websocket(tungstenite::Error::Http(Box::new(response)));
            assert_eq!(f.terminal, matches!(code, 401 | 403 | 404));
            assert_eq!(f.expired, matches!(code, 401 | 403));
            let error = f.into_error();
            assert_eq!(
                error.is::<crate::ExpiredSession>(),
                matches!(code, 401 | 403)
            );
            assert!(!format!("{error:?}").contains("credential"));
        }
        assert!(
            Failure::websocket(tungstenite::Error::Capacity(
                tungstenite::error::CapacityError::TooManyHeaders
            ))
            .terminal
        );
        assert!(
            !Failure::websocket(tungstenite::Error::Io(std::io::Error::other("secret"))).terminal
        );
        assert!(!Failure::websocket(tungstenite::Error::ConnectionClosed).terminal);
        assert!(!Failure::websocket(tungstenite::Error::AlreadyClosed).terminal);
        assert!(
            !Failure::websocket(tungstenite::Error::Protocol(
                tungstenite::error::ProtocolError::ResetWithoutClosingHandshake
            ))
            .terminal
        );
        for code in [1000, 1001, 1006, 1011, 1012, 1013] {
            assert!(!Failure::close(Some(code)).terminal);
        }
        for code in [1002, 1003, 1007, 1008, 1009, 1010] {
            assert!(Failure::close(Some(code)).terminal);
        }
        assert!(!Failure::close(None).terminal);
        for value in [
            serde_json::json!({}),
            serde_json::json!({"timestamp":null}),
            serde_json::json!({"timestamp":0}),
            serde_json::json!({"timestamp":"0001-01-01T00:00:00Z"}),
        ] {
            assert!(acknowledges(&value));
        }
        for value in [
            serde_json::json!(null),
            serde_json::json!({"timestamp":1}),
            serde_json::json!({"timestamp":true}),
            serde_json::json!({"timestamp":"now"}),
        ] {
            assert!(!acknowledges(&value));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stock_ping_payload_and_matching_pong_keep_the_service_alive() {
        let (mut client, mut server) = pair().await;
        let started = Instant::now();
        let mut h = health();
        let server = async {
            for expected in [10, 20, 30, 40] {
                assert!(
                    matches!(server.next().await.unwrap().unwrap(), Message::Ping(p) if p.as_ref() == b"ping")
                );
                assert_eq!(started.elapsed(), Duration::from_secs(expected));
                server.flush().await.unwrap();
            }
            server
                .send(Message::Text("{\"action\":\"ready\"}".into()))
                .await
                .unwrap();
        };
        let (value, _) = tokio::join!(receive(&mut client, &mut h, None), server);
        assert_eq!(value.unwrap()["action"], "ready");
        assert!(h.deadline() > started.into_std() + Duration::from_secs(60));
    }

    #[tokio::test(start_paused = true)]
    async fn peer_ping_gets_same_payload_pong_and_malformed_text_is_ignored() {
        let (mut client, mut server) = pair().await;
        let server = async {
            server
                .send(Message::Ping(b"remote-nonce".as_slice().into()))
                .await
                .unwrap();
            assert!(
                matches!(server.next().await.unwrap().unwrap(), Message::Pong(p) if p.as_ref() == b"remote-nonce")
            );
            server.send(Message::Text("not json".into())).await.unwrap();
            server
                .send(Message::Binary(vec![1, 2].into()))
                .await
                .unwrap();
            server
                .send(Message::Text("{\"action\":\"ready\"}".into()))
                .await
                .unwrap();
        };
        let mut h = health();
        let (result, _) = tokio::join!(ready(&mut client, &mut h), server);
        result.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn unrelated_pongs_and_sent_pings_do_not_hide_a_dead_service() {
        let (mut client, mut server) = pair().await;
        server
            .send(Message::Pong(b"unrelated".as_slice().into()))
            .await
            .unwrap();
        let mut h = health();
        let start = Instant::now();
        let result = receive(&mut client, &mut h, None).await.unwrap_err();
        assert_eq!(result.cause, "pong_timeout");
        assert_eq!(start.elapsed(), Duration::from_secs(30));
        // A ready/approval phase also has an absolute deadline independent of Pong.
        let (mut client, _server) = pair().await;
        let mut h = health();
        let failure = receive(
            &mut client,
            &mut h,
            Some(Instant::now() + Duration::from_secs(2)),
        )
        .await
        .unwrap_err();
        assert_eq!(failure.cause, "phase_timeout");
    }

    #[tokio::test(start_paused = true)]
    async fn service_close_and_policy_close_stop_without_reconnecting() {
        for message in [
            Message::Text("{\"action\":\"close\",\"data\":\"secret\"}".into()),
            Message::Close(Some(CloseFrame {
                code: CloseCode::Policy,
                reason: "secret".into(),
            })),
        ] {
            let (client, mut server) = pair().await;
            server.send(message).await.unwrap();
            let events = monitor(client, health(), || async {
                panic!("must not retry policy failure")
            });
            tokio::pin!(events);
            let Some(Event::Stopped(f)) = events.next().await else {
                panic!("expected terminal")
            };
            assert!(f.terminal);
            assert!(!format!("{f:?}").contains("secret"));
            assert!(events.next().await.is_none());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn socket_loss_retries_restores_without_another_peer_offer() {
        let (client, mut server) = pair().await;
        let (replacement, mut service) = pair().await;
        server.close(None).await.unwrap();
        let mut replacement = Some(replacement);
        let events = monitor(client, health(), move || {
            let socket = replacement.take().unwrap();
            async move { Ok((socket, health())) }
        });
        tokio::pin!(events);
        lost(events.next().await, "websocket_close");
        assert!(matches!(
            events.next().await,
            Some(Event::Network(NetworkEvent::SignalingRetry {
                attempt: 1,
                delay_ms: 1000..=1250
            }))
        ));
        assert!(matches!(
            events.next().await,
            Some(Event::Network(NetworkEvent::SignalingRestored))
        ));
        // No offer/sync or peer recreation is sent on the replacement socket.
        let server = async {
            assert!(matches!(
                service.next().await.unwrap().unwrap(),
                Message::Ping(_)
            ));
            service
                .send(Message::Text("{\"action\":\"close\"}".into()))
                .await
                .unwrap();
        };
        let (event, _) = tokio::join!(events.next(), server);
        assert!(matches!(event, Some(Event::Stopped(_))));
    }

    #[tokio::test(start_paused = true)]
    async fn failed_reconnect_backs_off_and_authentication_failure_stops() {
        let (client, server) = pair().await;
        drop(server);
        let mut attempts = 0;
        let events = monitor(client, health(), move || {
            attempts += 1;
            let attempt = attempts;
            async move {
                Err(if attempt == 1 {
                    Failure::new("connect_timeout", false)
                } else {
                    Failure::websocket(tungstenite::Error::Http(
                        tungstenite::http::Response::builder()
                            .status(401)
                            .body(None)
                            .unwrap()
                            .into(),
                    ))
                })
            }
        });
        tokio::pin!(events);
        assert!(matches!(
            events.next().await,
            Some(Event::Network(NetworkEvent::SignalingLost { .. }))
        ));
        assert!(matches!(
            events.next().await,
            Some(Event::Network(NetworkEvent::SignalingRetry {
                attempt: 1,
                ..
            }))
        ));
        lost(events.next().await, "connect_timeout");
        assert!(matches!(
            events.next().await,
            Some(Event::Network(NetworkEvent::SignalingRetry {
                attempt: 2,
                delay_ms: 2000..=2500
            }))
        ));
        let Some(Event::Stopped(f)) = events.next().await else {
            panic!("expected expired")
        };
        assert!(f.into_error().is::<crate::ExpiredSession>());
        assert!(events.next().await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn transport_polling_does_not_restart_connector_and_drop_cancels_it() {
        struct Guard(Arc<AtomicUsize>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let started = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let (client, server) = pair().await;
        drop(server);
        let (starts, drops) = (started.clone(), dropped.clone());
        {
            let events = monitor(client, health(), move || {
                starts.fetch_add(1, Ordering::SeqCst);
                let guard = Guard(drops.clone());
                async move {
                    let _guard = guard;
                    std::future::pending().await
                }
            });
            tokio::pin!(events);
            assert!(matches!(
                events.next().await,
                Some(Event::Network(NetworkEvent::SignalingLost { .. }))
            ));
            assert!(matches!(
                events.next().await,
                Some(Event::Network(NetworkEvent::SignalingRetry { .. }))
            ));
            for _ in 0..1000 {
                tokio::select! {
                    _ = events.next() => panic!("connector must remain pending"),
                    _ = tokio::time::sleep(Duration::from_millis(4)) => {}
                }
            }
            assert_eq!(started.load(Ordering::SeqCst), 1);
            assert_eq!(dropped.load(Ordering::SeqCst), 0);
        }
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn invalid_requests_fail_locally_without_network_or_credentials() {
        assert!(open("invalid url", "fixture").await.unwrap_err().terminal);
        assert!(
            open("wss://example.invalid/", "invalid\r\nheader")
                .await
                .unwrap_err()
                .terminal
        );
    }

    #[tokio::test]
    async fn mid_upgrade_eof_is_retryable_but_tls_rejection_is_terminal() {
        use tokio::io::AsyncReadExt;
        let (client, mut server) = tokio::io::duplex(8192);
        let peer = async {
            let mut bytes = [0; 1024];
            assert!(server.read(&mut bytes).await.unwrap() > 0);
            drop(server);
        };
        let (result, ()) = tokio::join!(
            tokio_tungstenite::client_async("ws://synthetic.invalid/", client),
            peer
        );
        let error = result.unwrap_err();
        assert!(matches!(
            error,
            tungstenite::Error::Protocol(tungstenite::error::ProtocolError::HandshakeIncomplete)
        ));
        assert!(!Failure::websocket(error).terminal);
        let error = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
        );
        let failure = Failure::websocket(tungstenite::Error::Io(error));
        assert!(failure.terminal);
        assert_eq!(failure.cause, "tls_validation");
    }

    #[test]
    fn monitor_events_reach_sink_and_terminal_errors_retain_their_type() {
        #[derive(Default)]
        struct Sink {
            events: Vec<Value>,
        }
        impl crate::Sink for Sink {
            fn stage(&mut self, _: &'static str) {}
            fn outputs(&mut self, _: &[crate::Output]) {}
            fn video(&mut self, _: &[u8], _: bool) -> Result<()> {
                Ok(())
            }
            fn audio(&mut self, _: &[i16], _: crate::AudioCodec, _: usize) -> Result<()> {
                Ok(())
            }
            fn poll(
                &mut self,
                _: Option<u32>,
                _: &mut crate::InputBatch,
                _: &mut Vec<crate::ClientControl>,
            ) -> Result<bool> {
                Ok(true)
            }
            fn network_event(&mut self, event: &NetworkEvent) {
                self.events.push(serde_json::to_value(event).unwrap());
            }
        }
        let mut sink = Sink::default();
        apply(
            Some(Event::Network(NetworkEvent::SignalingRestored)),
            &mut sink,
        )
        .unwrap();
        let failure = Failure {
            cause: "http",
            code: Some(403),
            terminal: true,
            expired: true,
        };
        assert!(apply(Some(Event::Stopped(failure)), &mut sink)
            .unwrap_err()
            .is::<crate::ExpiredSession>());
        assert_eq!(sink.events[0]["event"], "signaling_restored");
        assert_eq!(sink.events[1]["close_code"], 403);
        assert!(apply(None, &mut sink).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn blocked_write_is_bounded_by_liveness_deadline() {
        let (a, _b) = tokio::io::duplex(1);
        let mut socket = WebSocketStream::from_raw_socket(a, Role::Client, None).await;
        let start = Instant::now();
        let error = send(
            &mut socket,
            &health(),
            Message::Ping(b"ping".as_slice().into()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.cause, "write_timeout");
        assert_eq!(start.elapsed(), Duration::from_secs(30));
    }
}
