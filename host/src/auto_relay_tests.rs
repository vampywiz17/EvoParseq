//! Isolated, real TLS/WebSocket relays. No public writes, profiles or credentials.
use super::*;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::sync::{Arc, Mutex};
use tokio::{net::TcpListener, sync::broadcast, task::JoinHandle};

#[derive(Default)]
struct Store {
    events: Vec<Event>,
    reject: bool,
    closed: bool,
    offline: bool,
    stall_catalogue: bool,
    ack_delay: Duration,
    early_replies: Vec<Event>,
    connections: usize,
}

#[tokio::test]
async fn authenticated_trickle_drivers_exchange_end_of_candidates_and_preserve_dtls_video() {
    use crate::{
        candidate_exchange::{Remote, Snapshot},
        route::Attempt,
        session::candidates::{answer, Driver},
        transport::Endpoint,
    };
    let f = Fixture::new(3).await;
    let a = Keys::generate();
    let b = Keys::generate();
    let mut am = Inbox::Automatic(Box::new(
        f.inbox(a.clone(), b.public_key(), "trickle-a").await,
    ));
    let mut bm = Inbox::Automatic(Box::new(f.inbox(b, a.public_key(), "trickle-b").await));
    let id = session_id().unwrap();
    let a = Endpoint::new(Attempt::Direct, None, true).await.unwrap();
    let b = Endpoint::new(Attempt::Direct, None, true).await.unwrap();
    let mut ag = a.start_gathering().unwrap();
    let mut bg = b.start_gathering().unwrap();
    let ad = ag.initial(&a).await.unwrap();
    let bd = bg.initial(&b).await.unwrap();
    // Exercise candidate snapshots arriving before the Answer on real encrypted
    // NIP-59 messages, then the production driver and real ICE/DTLS below.
    let early = Snapshot {
        candidates: bd.candidates.clone(),
        complete: false,
    };
    bm.send(
        &Signal::new(
            id.clone(),
            Body::Candidates {
                snapshot: early.clone(),
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();
    bm.send(
        &Signal::new(
            id.clone(),
            Body::Answer {
                description: bd.clone(),
            },
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let (answer, pending) = answer(&mut am, &id).await.unwrap();
    assert_eq!(pending, Some(early));
    a.prepare_remote(&answer).unwrap();
    b.prepare_remote(&ad).unwrap();
    let left = Driver {
        endpoint: &a,
        mailbox: &mut am,
        gathering: ag,
        local: Snapshot {
            candidates: ad.candidates.clone(),
            complete: false,
        },
        remote: Remote::new(bd.candidates.clone()).unwrap(),
        session: &id,
    }
    .run();
    let right = Driver {
        endpoint: &b,
        mailbox: &mut bm,
        gathering: bg,
        local: Snapshot {
            candidates: bd.candidates.clone(),
            complete: false,
        },
        remote: Remote::new(ad.candidates.clone()).unwrap(),
        session: &id,
    }
    .run();
    tokio::pin!(left, right);
    let (ac,bc)=tokio::time::timeout(Duration::from_secs(3),async{tokio::select!{
        value=async{tokio::try_join!(a.establish_prepared(&bd,true),b.establish_prepared(&ad,false))}=>value.unwrap(),
        _=&mut left=>panic!("driver terminated"),_=&mut right=>panic!("driver terminated")
    }}).await.expect("local authenticated session exceeded three seconds");
    ac.write(b"encoded-fixture", Some(Duration::from_secs(1)))
        .await
        .unwrap();
    let mut bytes = [0; 64];
    let n = bc
        .read(&mut bytes, Some(Duration::from_secs(1)))
        .await
        .unwrap();
    assert_eq!(&bytes[..n], b"encoded-fixture");
    // Drive both final snapshots to the ordinary maintenance state, without
    // allowing signaling maintenance to hold up the media connection.
    tokio::select! {_=&mut left=>panic!("driver stopped"),_=&mut right=>panic!("driver stopped"),_=tokio::time::sleep(Duration::from_millis(100))=>{}}
    let _ = ac.close().await;
    let _ = bc.close().await;
    a.close().await;
    b.close().await;
}

#[tokio::test]
async fn reused_socket_keeps_an_authenticated_reply_arriving_before_its_publication_ack() {
    let f = Fixture::new(3).await;
    let a = Keys::generate();
    let b = Keys::generate();
    let mut am = f.inbox(a.clone(), b.public_key(), "reuse-a").await;
    let _bm = f.inbox(b.clone(), a.public_key(), "reuse-b").await;
    am.healthy.get_mut(&f.urls[0]).unwrap().0 = 1;
    am.healthy.get_mut(&f.urls[1]).unwrap().0 = u64::MAX / 2;
    let request = Signal::new(session_id().unwrap(), Body::Reject).unwrap();
    let reply = Signal::new(request.session.clone(), Body::Unavailable).unwrap();
    f.stores[0]
        .lock()
        .unwrap()
        .early_replies
        .push(seal(&b, a.public_key(), &reply).unwrap());
    let before: usize = f.stores.iter().map(|s| s.lock().unwrap().connections).sum();
    am.send(&request).await.unwrap();
    assert_eq!(am.pending.len(), 1);
    let received = am.receive(Some(&request.session)).await.unwrap();
    assert!(matches!(received.body, Body::Unavailable));
    let after: usize = f.stores.iter().map(|s| s.lock().unwrap().connections).sum();
    assert!(
        after - before <= 1,
        "metadata lookup or primary publication unnecessarily reopened WebSockets"
    );
    for i in 0..10 {
        am.buffer_signal(Box::new(
            Signal::new(format!("{i:032x}"), Body::Reject).unwrap(),
        ));
    }
    assert_eq!(am.pending.len(), 8);
    am.pending[0].expires = 0;
    assert!(am.take_pending(Some(&"0".repeat(32))).unwrap().is_none());
    assert_eq!(am.pending.len(), 7);
}

#[tokio::test]
async fn cached_standbys_do_not_delay_a_reachable_bootstrap_and_are_expanded_later() {
    let f = Fixture::new(4).await;
    let a = Keys::generate();
    let b = Keys::generate();
    let path = f.cache("warm");
    Cache {
        version: 1,
        candidates: vec![f.urls[3].clone()],
        ..Cache::default()
    }
    .write(&path)
    .await
    .unwrap();
    f.stores[3].lock().unwrap().ack_delay = Duration::from_secs(2);
    let mut am = tokio::time::timeout(
        Duration::from_secs(1),
        AutoMailbox::start(
            a,
            b.public_key(),
            &path,
            f.network.clone(),
            f.urls[..2].to_vec(),
            vec![f.urls[2].clone()],
        ),
    )
    .await
    .expect("cached standby probe held up reachable shared inboxes")
    .unwrap();
    assert_eq!(am.active_urls().len(), 2);
    assert!(
        am.healthy.values().all(|(_, stamp)| stamp.is_none()),
        "startup samples require background measurement without backdating Instant"
    );
    assert!(am.cache.candidates.contains(&f.urls[3]));
    am.tick().await.unwrap();
    assert!(am.healthy.values().all(|(_, stamp)| stamp.is_some()));
    assert!(am.active_urls().contains(&f.urls[3]));
}
struct Fixture {
    network: Network,
    urls: Vec<String>,
    stores: Vec<Arc<Mutex<Store>>>,
    task: JoinHandle<()>,
    directory: PathBuf,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}
fn matches_filter(event: &Event, filter: &Value) -> bool {
    if let Some(kinds) = filter["kinds"].as_array() {
        if !kinds.contains(&json!(event.kind.as_u16())) {
            return false;
        }
    }
    if let Some(authors) = filter["authors"].as_array() {
        if !authors.contains(&json!(event.pubkey.to_hex())) {
            return false;
        }
    }
    if let Some(recipients) = filter["#p"].as_array() {
        if !event.tags.iter().any(|tag| {
            let s = tag.as_slice();
            s.len() >= 2 && s[0] == "p" && recipients.contains(&json!(s[1]))
        }) {
            return false;
        }
    }
    true
}
impl Fixture {
    async fn new(count: usize) -> Self {
        let certificate = rcgen::generate_simple_self_signed(vec!["relay.example".into()]).unwrap();
        let der = CertificateDer::from(certificate.cert.der().to_vec());
        let private = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            certificate.key_pair.serialize_der(),
        ));
        let server = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![der.clone()], private)
            .unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(der).unwrap();
        let client = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        let stores: Vec<_> = (0..count)
            .map(|_| Arc::new(Mutex::new(Store::default())))
            .collect();
        let buses: Vec<_> = (0..count)
            .map(|_| broadcast::channel::<Event>(256).0)
            .collect();
        let state = stores.clone();
        let task = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                let state = state.clone();
                let buses = buses.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let chosen = Arc::new(Mutex::new(0usize));
                    let select = chosen.clone();
                    let callback=move |req:&tokio_tungstenite::tungstenite::handshake::server::Request,response:tokio_tungstenite::tungstenite::handshake::server::Response|{
                        *select.lock().unwrap()=req.uri().path().trim_matches('/').parse().unwrap();Ok(response)
                    };
                    let Ok(mut socket) = tokio_tungstenite::accept_hdr_async(tls, callback).await
                    else {
                        return;
                    };
                    let index = *chosen.lock().unwrap();
                    let store = state[index].clone();
                    let bus = &buses[index];
                    let mut rx = bus.subscribe();
                    let mut subscriptions: BTreeMap<String, Value> = BTreeMap::new();
                    store.lock().unwrap().connections += 1;
                    if store.lock().unwrap().offline {
                        return;
                    }
                    // NIP-42 optional challenge: anonymous operations still work.
                    let _ = socket
                        .send(Message::Text(
                            json!(["AUTH", "synthetic-challenge"]).to_string().into(),
                        ))
                        .await;
                    loop {
                        tokio::select! {
                            incoming=socket.next()=>{
                                let Some(Ok(message))=incoming else{return};
                            if store.lock().unwrap().offline{let _=socket.close(None).await;return}
                                let Message::Text(text)=message else {if let Message::Ping(bytes)=message {let _=socket.send(Message::Pong(bytes)).await;}continue};
                                let value:Value=serde_json::from_str(&text).unwrap();
                                if value[0]=="EVENT" {
                                    let event:Event=serde_json::from_value(value[1].clone()).unwrap();assert!(event.verify().is_ok());
                                    let accepted=!store.lock().unwrap().reject;
                                    if accepted {store.lock().unwrap().events.push(event.clone());}
                                    let replies=std::mem::take(&mut store.lock().unwrap().early_replies);
                                    for reply in replies {if socket.send(Message::Text(json!(["EVENT","evoparseq",reply]).to_string().into())).await.is_err(){return}}
                                    let delay=store.lock().unwrap().ack_delay;
                                    tokio::time::sleep(delay).await;
                                    if socket.send(Message::Text(json!(["OK",event.id.to_hex(),accepted,""]).to_string().into())).await.is_err(){return}
                                    if accepted {let _=bus.send(event);}
                                } else if value[0]=="REQ" {
                                    if value[2]["kinds"][0]==30166 && store.lock().unwrap().stall_catalogue {std::future::pending::<()>().await;}
                                    let id=value[1].as_str().unwrap().to_string();let filter=value[2].clone();
                                    if store.lock().unwrap().closed {let _=socket.send(Message::Text(json!(["CLOSED",id,"auth-required: fixture"]).to_string().into())).await;continue}
                                    let events=store.lock().unwrap().events.clone();
                                    if filter["limit"]!=0 {for event in events {if matches_filter(&event,&filter) && socket.send(Message::Text(json!(["EVENT",id,event]).to_string().into())).await.is_err(){return}}}
                                    if socket.send(Message::Text(json!(["EOSE",id]).to_string().into())).await.is_err(){return}
                                    subscriptions.insert(id,filter);
                                } else if value[0]=="CLOSE" {if let Some(id)=value[1].as_str(){subscriptions.remove(id);}}
                            },
                            outgoing=rx.recv()=>{
                                let Ok(event)=outgoing else{return};
                                for (id,filter) in &subscriptions {if matches_filter(&event,filter) && socket.send(Message::Text(json!(["EVENT",id,event]).to_string().into())).await.is_err(){return}}
                            }
                        }
                    }
                });
            }
        });
        let urls: Vec<_> = (0..count)
            .map(|i| format!("wss://relay.example/{i}"))
            .collect();
        let network = Network {
            fixture: Some(FixtureNetwork {
                addresses: urls.iter().map(|u| (u.clone(), address)).collect(),
                connector: tokio_tungstenite::Connector::Rustls(Arc::new(client)),
            }),
        };
        let directory =
            std::env::temp_dir().join(format!("evoparseq-relays-{}", session_id().unwrap()));
        tokio::fs::create_dir(&directory).await.unwrap();
        Self {
            network,
            urls,
            stores,
            task,
            directory,
        }
    }
    fn cache(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }
    async fn inbox(&self, keys: Keys, peer: PublicKey, name: &str) -> AutoMailbox {
        let mut inbox = AutoMailbox::start(
            keys,
            peer,
            &self.cache(name),
            self.network.clone(),
            self.urls[..2].to_vec(),
            vec![self.urls[2].clone()],
        )
        .await
        .unwrap();
        // Establish deterministic stored metadata before a test injects faults
        // into later publications. Production start still advances on one ACK.
        while inbox.publications.join_next().await.is_some() {}
        inbox
    }
    fn monitor(&self, index: usize, url: &str) {
        let event = EventBuilder::new(Kind::Custom(30166), "")
            .tags([Tag::custom("d", [url])])
            .finalize(&Keys::generate())
            .unwrap();
        self.stores[index].lock().unwrap().events.push(event);
    }
}

#[tokio::test]
async fn inbox_advertisement_finishes_on_one_bootstrap_ack_and_background_tasks_run_without_maintenance(
) {
    let f = Fixture::new(3).await;
    let mut am = f
        .inbox(Keys::generate(), Keys::generate().public_key(), "advertise")
        .await;
    f.stores[1].lock().unwrap().ack_delay = Duration::from_secs(2);
    let urls = am.active_urls();
    am.healthy.get_mut(&f.urls[0]).unwrap().0 = 1;
    am.healthy.get_mut(&f.urls[1]).unwrap().0 = u64::MAX / 2;
    tokio::time::timeout(Duration::from_secs(1), am.advertise(&urls))
        .await
        .expect("slow second bootstrap delayed an acknowledged inbox")
        .unwrap();
    assert_eq!(am.advertised, urls);
    assert!(am.publications.len() <= MAX_PUBLICATIONS);
    // Simulate ICE/DTLS work: the mailbox itself is not polled here.
    tokio::time::sleep(Duration::from_millis(2200)).await;
    let (_, eligible, result) = am
        .publications
        .try_join_next()
        .expect("background publication did not finish independently")
        .unwrap();
    assert!(eligible);
    result.unwrap();
}

#[tokio::test]
async fn first_ack_advances_signaling_while_other_publications_finish_and_acks_stay_correlated() {
    let f = Fixture::new(3).await;
    let a = Keys::generate();
    let b = Keys::generate();
    let mut am = f.inbox(a.clone(), b.public_key(), "fast-a").await;
    let _bm = f.inbox(b, a.public_key(), "fast-b").await;
    f.stores[1].lock().unwrap().ack_delay = Duration::from_secs(2);
    let before = f.stores[1].lock().unwrap().events.len();
    am.healthy.get_mut(&f.urls[0]).unwrap().0 = 1;
    am.healthy.get_mut(&f.urls[1]).unwrap().0 = u64::MAX / 2;
    let first = Signal::new(session_id().unwrap(), Body::Reject).unwrap();
    tokio::time::timeout(Duration::from_secs(1), am.send(&first))
        .await
        .expect("slow unrelated relay held up the accepted signal")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while f.stores[1].lock().unwrap().events.len() == before {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("background publication did not reach the other recipient");
    // Both destinations receive attempts; an old event's later successful ACK
    // must not make a new event succeed when every recipient rejects it.
    for store in &f.stores[..2] {
        store.lock().unwrap().reject = true;
    }
    let second = Signal::new(session_id().unwrap(), Body::Reject).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(3), am.send(&second))
            .await
            .unwrap()
            .is_err()
    );
}

#[tokio::test]
async fn session_reply_is_received_before_due_slow_catalogue_maintenance() {
    let f = Fixture::new(3).await;
    let a = Keys::generate();
    let b = Keys::generate();
    let mut am = f.inbox(a.clone(), b.public_key(), "reply-a").await;
    let mut bm = f.inbox(b, a.public_key(), "reply-b").await;
    f.stores[2].lock().unwrap().stall_catalogue = true;
    am.next_tick = Instant::now() - Duration::from_secs(1);
    am.next_catalogue = Instant::now() - Duration::from_secs(1);
    let response = Signal::new(session_id().unwrap(), Body::Reject).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(am.receive(Some(&response.session)), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            bm.send(&response).await
        })
    })
    .await
    .expect("due catalogue maintenance delayed the paired reply beyond the ICE startup budget");
    assert_eq!(result.0.unwrap().session, response.session);
    result.1.unwrap();
}

#[tokio::test]
async fn anonymous_probes_require_ack_and_readback_but_ignore_optional_auth() {
    let f = Fixture::new(3).await;
    assert!(probe(&f.network, &f.urls[0]).await.is_ok());
    f.stores[0].lock().unwrap().reject = true;
    assert!(probe(&f.network, &f.urls[0]).await.is_err());
    f.stores[0].lock().unwrap().reject = false;
    f.stores[0].lock().unwrap().closed = true;
    assert!(probe(&f.network, &f.urls[0]).await.is_err());
    assert!(
        peer_list(&f.network, &f.urls[0], Keys::generate().public_key())
            .await
            .is_err()
    );
    assert!(catalogue(&f.network, &f.urls[0]).await.is_err());
    let event = policy::announce(
        &Keys::generate(),
        &[f.urls[0].clone()],
        unix_seconds().unwrap(),
    )
    .unwrap();
    f.stores[1].lock().unwrap().reject = true;
    assert!(publish(&f.network, &f.urls[1], &event).await.is_err());
    assert!(f.network.open("wss://127.0.0.1/").await.is_err());
    assert!(f.network.open("wss://unknown.example/").await.is_err());
    assert!(Network::default().open("wss://127.0.0.1/").await.is_err());
    assert_eq!(
        Network::addresses(&url::Url::parse("wss://8.8.8.8/").unwrap())
            .await
            .unwrap()[0]
            .to_string(),
        "8.8.8.8:443"
    );
    assert_eq!(
        Network::addresses(&url::Url::parse("wss://[2606:4700:4700::1111]:8443/").unwrap())
            .await
            .unwrap()[0]
            .to_string(),
        "[2606:4700:4700::1111]:8443"
    );
    assert!(
        Network::addresses(&url::Url::parse("wss://127.0.0.1/").unwrap())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn different_local_pools_exchange_paired_encrypted_signals_and_refill() {
    let f = Fixture::new(14).await;
    for url in &f.urls[3..] {
        f.monitor(2, url);
    }
    let a = Keys::generate();
    let b = Keys::generate();
    let mut am = f.inbox(a.clone(), b.public_key(), "a").await;
    let mut bm = f.inbox(b.clone(), a.public_key(), "b").await;
    am.discover().await;
    assert_eq!(am.cache.candidates.len(), 11);
    am.measure(am.cache.candidates.clone()).await;
    am.replace().await.unwrap();
    assert_eq!(am.active_urls().len(), TARGET);
    // B has only its two shared anchors; A has ten. No relay-to-relay gossip.
    assert_eq!(bm.active_urls().len(), 2);
    let signal = Signal::new(session_id().unwrap(), Body::Reject).unwrap();
    am.send(&signal).await.unwrap();
    assert_eq!(
        bm.receive(Some(&signal.session)).await.unwrap().session,
        signal.session
    );
    let response = Signal::new(signal.session.clone(), Body::Unavailable).unwrap();
    bm.send(&response).await.unwrap();
    assert_eq!(
        am.receive(Some(&signal.session)).await.unwrap().session,
        signal.session
    );
    let replay = am.mailbox.seen.len();
    let removed = am.active_urls()[0].clone();
    am.healthy.remove(&removed);
    am.replace().await.unwrap();
    assert_eq!(am.active_urls().len(), TARGET);
    assert!(!am.active_urls().contains(&removed));
    assert_eq!(am.mailbox.seen.len(), replay);
    // Ordinary health work neither stops media nor repeats publication when
    // membership is stable. Retain the replay guard across pool replacement.
    am.next_catalogue = Instant::now() + Duration::from_secs(900);
    am.tick().await.unwrap();
    let final_signal = Signal::new(session_id().unwrap(), Body::Reject).unwrap();
    bm.send(&final_signal).await.unwrap();
    assert_eq!(
        am.receive(Some(&final_signal.session))
            .await
            .unwrap()
            .session,
        final_signal.session
    );
    assert!(am.mailbox.pings.iter().all(Option::is_none));
}

#[tokio::test]
async fn signed_empty_revocation_beats_cached_list_and_failed_migration_keeps_inbox() {
    let f = Fixture::new(4).await;
    let a = Keys::generate();
    let b = Keys::generate();
    let mut am = f.inbox(a.clone(), b.public_key(), "a").await;
    assert!(am.recipient().await.is_err());
    let old = policy::announce(&b, &[f.urls[3].clone()], unix_seconds().unwrap()).unwrap();
    publish(&f.network, &f.urls[0], &old).await.unwrap();
    assert_eq!(am.recipient().await.unwrap(), [f.urls[3].clone()]);
    let empty = EventBuilder::new(Kind::RelayList, "")
        .custom_created_at(Timestamp::from(old.created_at.as_secs() + 1))
        .finalize(&b)
        .unwrap();
    publish(&f.network, &f.urls[1], &empty).await.unwrap();
    assert!(am.recipient().await.is_err());
    assert_eq!(am.cache.peer.as_ref().unwrap().id, empty.id);
    let active = am.active_urls();
    am.measure(vec![f.urls[3].clone()]).await;
    for store in &f.stores[..2] {
        store.lock().unwrap().reject = true;
    }
    assert!(am.replace().await.is_err());
    assert_eq!(am.active_urls(), active);
    // Total metadata outage remains an error to signaling, while maintain()
    // stays pending instead of terminating an already established media path.
    let mut inbox = Inbox::Automatic(Box::new(am));
    tokio::select! { result=inbox.maintain()=>panic!("maintenance ended: {result:?}"),_=tokio::time::sleep(Duration::from_millis(50))=>{} }
    let _ = Inbox::Manual(Box::new(Mailbox::empty(a, b.public_key(), false)));
}

#[tokio::test]
async fn cache_roundtrip_limits_signature_validation_and_replaceable_order() {
    let f = Fixture::new(3).await;
    let peer = Keys::generate();
    let path = f.cache("public.json");
    let event = policy::announce(&peer, &[f.urls[0].clone()], unix_seconds().unwrap()).unwrap();
    let cache = Cache {
        version: 1,
        candidates: vec![f.urls[0].clone(), "wss://10.0.0.1/".into()],
        peer: Some(event.clone()),
        published_at: 1,
    };
    cache.write(&path).await.unwrap();
    let read = Cache::read(&path, peer.public_key()).await;
    assert_eq!(read.candidates, [f.urls[0].clone()]);
    assert_eq!(read.peer.unwrap().id, event.id);
    assert!(Cache::read(&path, Keys::generate().public_key())
        .await
        .peer
        .is_none());
    cache.write(&path).await.unwrap(); // replacement is supported on Windows.
    tokio::fs::write(&path, vec![0; CACHE_LIMIT + 1])
        .await
        .unwrap();
    assert!(Cache::read(&path, peer.public_key()).await.peer.is_none());
    tokio::fs::write(&path, b"{}").await.unwrap();
    assert_eq!(Cache::read(&path, peer.public_key()).await.version, 0);
    let mut invalid = cache;
    invalid.version = 2;
    invalid.write(&path).await.unwrap();
    assert_eq!(Cache::read(&path, peer.public_key()).await.version, 0);
    assert!(invalid.write(&f.cache("absent/fail")).await.is_err());
    assert!(newer_event(&event, None));
    assert!(!newer_event(&event, Some(&event)));
    let newer =
        policy::announce(&peer, &[f.urls[1].clone()], event.created_at.as_secs() + 1).unwrap();
    assert!(newer_event(&newer, Some(&event)));
    assert!(!newer_event(&event, Some(&newer)));
    let tie = policy::announce(&peer, &[f.urls[1].clone()], event.created_at.as_secs()).unwrap();
    assert_eq!(newer_event(&tie, Some(&event)), tie.id < event.id);
}

#[tokio::test]
async fn health_failure_recovers_after_cooldown_without_infinite_extension() {
    let f = Fixture::new(4).await;
    let a = Keys::generate();
    let b = Keys::generate();
    let mut am = f.inbox(a.clone(), b.public_key(), "health").await;
    am.next_catalogue = Instant::now() + Duration::from_secs(900);
    am.mailbox.live.fill(false);
    am.healthy.clear();
    for store in &f.stores[..2] {
        store.lock().unwrap().offline = true;
    }
    assert!(am.tick().await.is_err());
    let first = am.cooldown[&f.urls[0]];
    assert!(am.tick().await.is_err());
    assert_eq!(am.cooldown[&f.urls[0]], first);
    for store in &f.stores[..2] {
        store.lock().unwrap().offline = false;
    }
    for until in am.cooldown.values_mut() {
        *until = Instant::now() - Duration::from_secs(1);
    }
    am.tick().await.unwrap();
    assert_eq!(am.active_urls().len(), 2);
    // Missing Pong on one connection is failed health, not positive evidence
    // about the unrelated live route. Replacement retains the paired inbox.
    am.mailbox.pings[0] = Some((vec![1], Instant::now() - HEALTH_INTERVAL));
    am.measure(vec![f.urls[3].clone()]).await;
    am.tick().await.unwrap();
    assert_eq!(am.active_urls().len(), 2);
    let signal = Signal::new(session_id().unwrap(), Body::Reject).unwrap();
    let recipient = policy::announce(&b, &[f.urls[3].clone()], unix_seconds().unwrap()).unwrap();
    publish(&f.network, &f.urls[1], &recipient).await.unwrap();
    f.stores[3].lock().unwrap().reject = true;
    assert!(am.send(&signal).await.is_err());
    let mut inbox = Inbox::Automatic(Box::new(am));
    tokio::select! { result=inbox.receive(None)=>panic!("unexpected inbound signal: {}",result.is_ok()),_=tokio::time::sleep(Duration::from_millis(50))=>{} }
    // Manual maintenance is permanently idle and introduces no relay timers.
    let mut manual = Inbox::Manual(Box::new(Mailbox::empty(a, b.public_key(), false)));
    tokio::select! { result=manual.maintain()=>panic!("manual maintenance ended: {result:?}"),_=tokio::time::sleep(Duration::from_millis(10))=>{} }
    assert!(manual.receive(None).await.is_err());
    assert!(manual.send(&signal).await.is_err());
}

#[tokio::test]
async fn fresh_catalogue_replaces_old_standbys_and_bounds_health_history() {
    let f = Fixture::new(4).await;
    let a = Keys::generate();
    let b = Keys::generate();
    let mut am = f.inbox(a, b.public_key(), "churn").await;
    let now = Instant::now();
    for i in 0..MAX_CANDIDATES {
        let url = format!("wss://old-{i}.example/");
        am.cache.candidates.push(url.clone());
        am.healthy.insert(url.clone(), (1, Some(now)));
        am.cooldown.insert(url, now + HEALTH_INTERVAL);
        f.monitor(2, &format!("wss://fresh-{i}.example/"));
    }
    let active = am.active_urls();
    am.discover().await;
    assert_eq!(am.cache.candidates.len(), MAX_CANDIDATES - am.anchors.len());
    assert!(am.cache.candidates.iter().all(|url| url.contains("fresh-")));
    assert!(am.cooldown.is_empty());
    assert!(am.healthy.keys().all(|url| active.contains(url)));
    assert_eq!(am.active_urls(), active);
    // Monitoring outages preserve the bounded cache and live inbox.
    f.stores[2].lock().unwrap().offline = true;
    let previous = am.cache.candidates.clone();
    am.discover().await;
    assert_eq!(am.cache.candidates, previous);
    assert_eq!(am.active_urls(), active);
}
