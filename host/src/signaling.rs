//! Nostr is an untrusted mailbox, never an authorization service or media relay.
use crate::{config::Video, negotiation::Hello};
use anyhow::{bail, ensure, Result};
use futures_util::{
    stream::{BoxStream, SelectAll, SplitSink},
    SinkExt, StreamExt,
};
use nostr::{
    nips::nip59::{GiftWrapBuilder, UnwrappedGift},
    prelude::*,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::net::TcpStream;
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
    MaybeTlsStream, WebSocketStream,
};

pub const SIGNAL_KIND: u16 = 21_731; // Application-specific inner rumor; not a registered NIP.
pub const MAX_SIGNAL: usize = 48 * 1024;
pub fn unix_seconds() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
pub fn session_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("session RNG: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Description {
    pub ufrag: String,
    pub password: String,
    pub candidates: Vec<String>,
    pub fingerprint: Vec<u8>,
    pub hello: Vec<u8>,
}
impl Description {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (4..=256).contains(&self.ufrag.len()) && (22..=256).contains(&self.password.len()),
            "invalid ICE credentials"
        );
        ensure!(
            !self.candidates.is_empty()
                && self.candidates.len() <= 32
                && self
                    .candidates
                    .iter()
                    .all(|c| !c.is_empty() && c.len() <= 1024),
            "invalid ICE candidates"
        );
        ensure!(
            self.fingerprint.len() == 32,
            "invalid certificate fingerprint"
        );
        Hello::decode(&self.hello)?;
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Body {
    Connect {
        route: u8,
        video: Video,
    },
    Offer {
        description: Description,
        turn: Option<crate::transport::Turn>,
    },
    Answer {
        description: Description,
    },
    Reject,
    Unavailable,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signal {
    pub protocol: String,
    pub version: u8,
    pub session: String,
    pub expires: u64,
    pub body: Body,
}
impl Signal {
    pub fn new(session: String, body: Body) -> Result<Self> {
        Ok(Self {
            protocol: "evoparseq".into(),
            version: 1,
            session,
            expires: unix_seconds()?.saturating_add(60),
            body,
        })
    }
    pub fn validate(&self, now: u64) -> Result<()> {
        ensure!(
            self.protocol == "evoparseq" && self.version == 1,
            "foreign signaling protocol"
        );
        ensure!(
            self.session.len() == 32 && self.session.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid session id"
        );
        ensure!(
            self.expires > now && self.expires <= now.saturating_add(90),
            "expired or future signaling"
        );
        match &self.body {
            Body::Connect { route, video } => {
                ensure!(*route <= 3, "unknown route");
                video.validate()?;
            }
            Body::Offer { description, turn } => {
                description.validate()?;
                if let Some(turn) = turn {
                    turn.validate(now)?;
                }
            }
            Body::Answer { description } => description.validate()?,
            Body::Reject | Body::Unavailable => {}
        }
        Ok(())
    }
    fn replay_key(&self) -> String {
        let kind = match self.body {
            Body::Connect { .. } => 0,
            Body::Offer { .. } => 1,
            Body::Answer { .. } => 2,
            Body::Reject => 3,
            Body::Unavailable => 4,
        };
        format!("{}:{kind}", self.session)
    }
}
pub fn seal(keys: &Keys, peer: PublicKey, signal: &Signal) -> Result<Event> {
    signal.validate(unix_seconds()?)?;
    let content = serde_json::to_string(signal)?;
    ensure!(content.len() < 16 * 1024, "signal payload too large");
    let rumor =
        EventBuilder::new(Kind::Custom(SIGNAL_KIND), content).finalize_unsigned(keys.public_key());
    // Outer timestamps are randomized by NIP-59. Actual freshness is checked
    // against the encrypted application's expires value, not created_at.
    Ok(GiftWrapBuilder::new(peer, rumor)
        .expiration(Duration::from_secs(172_890))
        .finalize(keys)?)
}
pub fn unseal(keys: &Keys, peer: PublicKey, event: &Event, now: u64) -> Result<Signal> {
    ensure!(event.as_json().len() <= MAX_SIGNAL, "oversized Nostr event");
    let gift = UnwrappedGift::from_gift_wrap(keys, event)?;
    ensure!(
        gift.sender == peer
            && gift.rumor.pubkey == peer
            && gift.rumor.kind == Kind::Custom(SIGNAL_KIND),
        "unpaired sender or foreign event kind"
    );
    let signal: Signal = serde_json::from_str(&gift.rumor.content)?;
    signal.validate(now)?;
    Ok(signal)
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
pub struct Mailbox {
    keys: Keys,
    peer: PublicKey,
    sinks: Vec<SplitSink<Socket, Message>>,
    streams: SelectAll<
        BoxStream<
            'static,
            (
                usize,
                std::result::Result<Message, tokio_tungstenite::tungstenite::Error>,
            ),
        >,
    >,
    seen: VecDeque<(String, u64)>,
}
impl Mailbox {
    pub async fn connect(keys: Keys, peer: PublicKey, relays: &[String]) -> Result<Self> {
        ensure!(
            (2..=4).contains(&relays.len()),
            "configure two to four independent Nostr relays"
        );
        let mut sinks = Vec::new();
        let mut streams = SelectAll::new();
        let request=serde_json::json!(["REQ","evoparseq",{"kinds":[1059],"#p":[keys.public_key().to_hex()],"limit":16}]).to_string();
        for relay in relays {
            let url = url::Url::parse(relay)?;
            ensure!(
                url.scheme() == "wss" && url.username().is_empty() && url.password().is_none(),
                "Nostr relay must be a credential-free WSS URL"
            );
            let config = WebSocketConfig::default()
                .max_message_size(Some(MAX_SIGNAL))
                .max_frame_size(Some(MAX_SIGNAL));
            if let Ok(Ok((mut socket, _))) = tokio::time::timeout(
                Duration::from_secs(5),
                connect_async_with_config(relay, Some(config), false),
            )
            .await
            {
                socket.send(Message::Text(request.clone().into())).await?;
                let index = sinks.len();
                let (sink, stream) = socket.split();
                sinks.push(sink);
                streams.push(stream.map(move |item| (index, item)).boxed());
            }
        }
        ensure!(
            !sinks.is_empty(),
            "no configured Nostr relay could be reached"
        );
        Ok(Self {
            keys,
            peer,
            sinks,
            streams,
            seen: VecDeque::new(),
        })
    }
    pub async fn send(&mut self, signal: &Signal) -> Result<()> {
        let event = seal(&self.keys, self.peer, signal)?;
        let message = Message::Text(serde_json::json!(["EVENT", event]).to_string().into());
        let mut sent = false;
        for sink in &mut self.sinks {
            if matches!(
                tokio::time::timeout(Duration::from_secs(3), sink.send(message.clone())).await,
                Ok(Ok(()))
            ) {
                sent = true;
            }
        }
        ensure!(sent, "all Nostr relay writes failed");
        Ok(())
    }
    pub async fn receive(&mut self, session: Option<&str>) -> Result<Signal> {
        tokio::time::timeout(Duration::from_secs(30), async {
            for _ in 0..128 {
                let Some((index, message)) = self.streams.next().await else {
                    bail!("all Nostr relays closed");
                };
                let Ok(message) = message else {
                    continue;
                };
                let text = match message {
                    Message::Text(text) => text,
                    Message::Ping(bytes) => {
                        let _ = self.sinks[index].send(Message::Pong(bytes)).await;
                        continue;
                    }
                    _ => continue,
                };
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                    continue;
                };
                let Some(parts) = value.as_array() else {
                    continue;
                };
                if parts.len() != 3 || parts[0] != "EVENT" || parts[1] != "evoparseq" {
                    continue;
                }
                let Ok(event) = serde_json::from_value::<Event>(parts[2].clone()) else {
                    continue;
                };
                let now = unix_seconds()?;
                let Ok(signal) = unseal(&self.keys, self.peer, &event, now) else {
                    continue;
                };
                if session.is_some_and(|s| s != signal.session) {
                    continue;
                }
                self.seen.retain(|(_, expires)| *expires > now);
                let key = signal.replay_key();
                if self.seen.iter().any(|(seen, _)| seen == &key) {
                    continue;
                }
                ensure!(self.seen.len() < 128, "signaling replay budget exhausted");
                self.seen.push_back((key, signal.expires));
                return Ok(signal);
            }
            bail!("Nostr receive budget exhausted")
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn synthetic_pairing_encryption_expiry_and_sender_authentication() {
        let a = Keys::generate();
        let b = Keys::generate();
        let c = Keys::generate();
        let s = Signal::new(
            session_id().unwrap(),
            Body::Connect {
                route: 0,
                video: Video::default(),
            },
        )
        .unwrap();
        let event = seal(&a, b.public_key(), &s).unwrap();
        assert!(!event.as_json().contains("evoparseq"));
        let result = unseal(&b, a.public_key(), &event, unix_seconds().unwrap()).unwrap();
        assert_eq!(result.session, s.session);
        assert!(unseal(&c, a.public_key(), &event, unix_seconds().unwrap()).is_err());
        assert!(unseal(&b, c.public_key(), &event, unix_seconds().unwrap()).is_err());
        assert!(unseal(&b, a.public_key(), &event, s.expires).is_err());
        assert!(s.validate(s.expires - 91).is_err());
        for invalid in [
            Signal {
                protocol: "other".into(),
                ..s.clone()
            },
            Signal {
                version: 2,
                ..s.clone()
            },
            Signal {
                session: "bad".into(),
                ..s.clone()
            },
            Signal {
                body: Body::Connect {
                    route: 4,
                    video: Video::default(),
                },
                ..s.clone()
            },
        ] {
            assert!(invalid.validate(unix_seconds().unwrap()).is_err());
        }
        assert_ne!(
            s.replay_key(),
            Signal {
                body: Body::Reject,
                ..s
            }
            .replay_key()
        );
    }
}
