use super::{parallel_display_probe, wire, Answer, DisplayCommand, InputBatch, Sink};
use anyhow::{bail, ensure, Context, Result};
use futures_util::{Stream, StreamExt};
use hmac::{Hmac, Mac};
use purecrypto::{
    ec::{BoxedEcdsaPrivateKey, CurveId},
    tls::{Config, Connection, ProtocolVersion, SigningKey},
    x509::{CertSigner, Certificate, DistinguishedName, Time, Validity},
};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::net::UdpSocket;

pub struct Identity {
    key: BoxedEcdsaPrivateKey,
    der: Vec<u8>,
    pub fingerprint: String,
}
impl Identity {
    pub fn generate() -> Result<Self> {
        let mut rng = purecrypto::rng::OsRng;
        let key = BoxedEcdsaPrivateKey::generate(CurveId::P256, &mut rng);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .context("System clock is before Unix epoch")?
            .as_secs();
        let cert = Certificate::self_signed_general(
            &CertSigner::Ecdsa(&key),
            &DistinguishedName::common_name("EvoParseq"),
            &Validity::new(
                Time::from_unix(now.saturating_sub(300)),
                Time::from_unix(now.saturating_add(86400)),
            ),
            1,
            false,
            &[],
        )
        .map_err(|_| anyhow::anyhow!("Ephemeral certificate creation failed"))?;
        let der = cert.to_der().to_vec();
        ensure!(der.len() <= 512, "Certificate exceeds native Phaze bound");
        let fingerprint = hex(&Sha256::digest(&der));
        Ok(Self {
            key,
            der,
            fingerprint,
        })
    }
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
fn attr(b: &mut Vec<u8>, kind: u16, v: &[u8]) {
    b.extend(kind.to_be_bytes());
    b.extend((v.len() as u16).to_be_bytes());
    b.extend(v);
    while !b.len().is_multiple_of(4) {
        b.push(0)
    }
}
fn header(kind: u16, id: [u8; 12]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(kind.to_be_bytes());
    b.extend([0, 0]);
    b.extend(0x2112a442u32.to_be_bytes());
    b.extend(id);
    b
}
fn finish_stun(b: &mut Vec<u8>, key: &str) -> Result<()> {
    let n = b.len();
    b[2..4].copy_from_slice(&((n + 24 - 20) as u16).to_be_bytes());
    let mut mac = Hmac::<Sha1>::new_from_slice(key.as_bytes()).unwrap();
    mac.update(b);
    let tag = mac.finalize().into_bytes();
    attr(b, 8, &tag);
    let n = b.len();
    b[2..4].copy_from_slice(&((n + 8 - 20) as u16).to_be_bytes());
    let crc = crc32fast::hash(b) ^ 0x5354554e;
    attr(b, 0x8028, &crc.to_be_bytes());
    Ok(())
}
fn check_stun<'a>(b: &'a [u8], key: &str) -> Result<Option<&'a [u8]>> {
    ensure!(
        b.len() >= 20 && b[4..8] == 0x2112a442u32.to_be_bytes(),
        "Invalid STUN header"
    );
    ensure!(
        u16::from_be_bytes(b[2..4].try_into().unwrap()) as usize + 20 == b.len(),
        "Invalid STUN length"
    );
    let mut p = 20;
    let mut username = None;
    let mut integrity = false;
    let mut fp = false;
    while p + 4 <= b.len() {
        let kind = u16::from_be_bytes(b[p..p + 2].try_into().unwrap());
        let n = u16::from_be_bytes(b[p + 2..p + 4].try_into().unwrap()) as usize;
        ensure!(p + 4 + n <= b.len(), "Truncated STUN attribute");
        match kind {
            6 => {
                ensure!(!integrity, "Unauthenticated trailing username");
                username = Some(&b[p + 4..p + 4 + n])
            }
            8 => {
                ensure!(n == 20 && !integrity, "Invalid STUN integrity");
                let mut prefix = b[..p].to_vec();
                prefix[2..4].copy_from_slice(&((p + 24 - 20) as u16).to_be_bytes());
                let mut m = Hmac::<Sha1>::new_from_slice(key.as_bytes()).unwrap();
                m.update(&prefix);
                m.verify_slice(&b[p + 4..p + 24])
                    .map_err(|_| anyhow::anyhow!("STUN authentication failed"))?;
                integrity = true
            }
            0x8028 => {
                ensure!(n == 4 && p + 8 == b.len(), "Invalid STUN fingerprint");
                let x = u32::from_be_bytes(b[p + 4..p + 8].try_into().unwrap());
                ensure!(
                    x == crc32fast::hash(&b[..p]) ^ 0x5354554e,
                    "STUN fingerprint mismatch"
                );
                fp = true
            }
            _ => {}
        }
        p += 4 + n.div_ceil(4) * 4;
    }
    ensure!(
        p == b.len() && integrity && fp,
        "Incomplete authenticated STUN packet"
    );
    Ok(username)
}
fn reply_stun(id: [u8; 12], addr: SocketAddr, key: &str) -> Result<Vec<u8>> {
    let mut b = header(0x0101, id);
    let mut x = Vec::new();
    match canonical_ip(addr.ip()) {
        IpAddr::V4(ip) => {
            x.extend([0, 1]);
            x.extend((addr.port() ^ 0x2112).to_be_bytes());
            x.extend((u32::from(ip) ^ 0x2112a442).to_be_bytes());
        }
        IpAddr::V6(ip) => {
            x.extend([0, 2]);
            x.extend((addr.port() ^ 0x2112).to_be_bytes());
            let mut mask = [0; 16];
            mask[..4].copy_from_slice(&0x2112a442u32.to_be_bytes());
            mask[4..].copy_from_slice(&id);
            x.extend(ip.octets().iter().zip(mask).map(|(a, b)| a ^ b));
        }
    }
    attr(&mut b, 0x20, &x);
    finish_stun(&mut b, key)?;
    Ok(b)
}
pub fn local_socket() -> Result<UdpSocket> {
    let socket = socket2::Socket::new(
        socket2::Domain::IPV6,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )
    .context("Create dual-stack UDP socket")?;
    socket
        .set_only_v6(false)
        .context("Enable IPv4/IPv6 dual stack")?;
    socket
        .bind(&SocketAddr::new(Ipv6Addr::UNSPECIFIED.into(), 0).into())
        .context("Bind dual-stack UDP socket")?;
    socket.set_nonblocking(true)?;
    UdpSocket::from_std(socket.into()).context("Register dual-stack UDP socket")
}
fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v) => v.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        _ => ip,
    }
}
fn local_ips() -> Result<BTreeSet<IpAddr>> {
    let mut ips = BTreeSet::from([
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ]);
    for i in if_addrs::get_if_addrs().context("Enumerate local interface addresses")? {
        let ip = canonical_ip(i.ip());
        if !ip.is_unspecified() && !ip.is_multicast() {
            ips.insert(ip);
        }
    }
    Ok(ips)
}
pub fn local_candidates(port: u16) -> Result<Vec<SocketAddr>> {
    // Native peer info has room for sixteen addresses. Prefer loopback and IPv4;
    // scoped link-local IPv6 needs separate interface-index handling and is omitted.
    let ips = local_ips()?;
    let mut out = vec![
        SocketAddr::new("::1".parse().unwrap(), port),
        SocketAddr::new("127.0.0.1".parse().unwrap(), port),
    ];
    for ip in ips {
        if ip.is_loopback() || matches!(ip,IpAddr::V6(v)if v.is_unicast_link_local()) {
            continue;
        }
        if out.len() == 16 {
            break;
        }
        out.push(SocketAddr::new(ip, port));
    }
    Ok(out)
}
pub(crate) fn dual_endpoint(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V4(v) => {
            SocketAddr::V6(SocketAddrV6::new(v.ip().to_ipv6_mapped(), v.port(), 0, 0))
        }
        _ => addr,
    }
}
fn candidate_endpoint(c: &super::Candidate) -> Option<SocketAddr> {
    if c.port == 0 {
        return None;
    }
    let addr = if let Ok(ip) = c.addr.parse::<IpAddr>() {
        SocketAddr::new(ip, c.port)
    } else {
        format!("[{}]:{}", c.addr, c.port).parse().ok()?
    };
    Some(dual_endpoint(addr))
}
fn probe_targets(a: &Answer) -> BTreeSet<SocketAddr> {
    a.candidates
        .iter()
        .filter_map(candidate_endpoint)
        .filter(|a| !a.ip().is_unspecified() && !a.ip().is_multicast())
        .take(32)
        .collect()
}
fn unreachable(e: &std::io::Error) -> bool {
    e.raw_os_error() == Some(10054)
        || matches!(
            e.kind(),
            std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionRefused
                | std::io::ErrorKind::NetworkUnreachable
                | std::io::ErrorKind::HostUnreachable
        )
}
async fn select_peer(
    socket: &impl crate::Datagram,
    own: &str,
    pwd: &str,
    a: &Answer,
) -> Result<SocketAddr> {
    let mut targets: Vec<_> = probe_targets(a)
        .into_iter()
        .filter_map(|a| socket.endpoint(a))
        .collect();
    if targets.is_empty() {
        return Err(crate::route::CandidateUnavailable(
            "Host answer has no numeric candidate for the selected carrier".into(),
        )
        .into());
    }
    let mut id = [0; 12];
    getrandom::fill(&mut id).map_err(|_| anyhow::anyhow!("OS randomness unavailable"))?;
    let mut req = header(1, id);
    attr(&mut req, 6, format!("{own}:{}", a.ufrag).as_bytes());
    finish_stun(&mut req, pwd)?;
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    let stop = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut buf = [0; 2048];
    let (
        mut sent,
        mut unreachable_sends,
        mut received,
        mut invalid_stun,
        mut authenticated_requests,
    ) = (0u32, 0u32, 0u32, 0u32, 0u32);
    loop {
        tokio::select! {
        _=tokio::time::sleep_until(stop)=>return Err(crate::route::CandidateUnavailable(format!("No authenticated STUN response from advertised host candidates (candidates={}, sent={}, unreachable={}, received={}, invalid_stun={}, authenticated_requests={})", targets.len(), sent, unreachable_sends, received, invalid_stun, authenticated_requests)).into()),
        _=tick.tick()=>{for target in &targets{match socket.send_to(&req,*target).await{Ok(_)=>{sent+=1;},Err(err)if unreachable(&err)=>{unreachable_sends+=1;},Err(err)=>return Err(crate::route::CandidateUnavailable(format!("STUN candidate send failed: {err}")).into())}}},
        r=socket.recv_from(&mut buf)=>{
        let(n,src)=match r{Ok(v)=>v,Err(err)if unreachable(&err)=>{continue},Err(err)=>return Err(crate::route::CandidateUnavailable(format!("STUN receive failed: {err}")).into())};received+=1;let Some(src)=socket.endpoint(src) else { continue };
        if n<20{invalid_stun+=1;continue}let b=&buf[..n];if b[4..8]!=0x2112a442u32.to_be_bytes(){invalid_stun+=1;continue}
        let username=match check_stun(b,&a.pwd){Ok(u)=>u,Err(_)=>{invalid_stun+=1;continue}};
        let kind=u16::from_be_bytes(b[..2].try_into().unwrap());
        if kind==1{if username!=Some(format!("{}:{own}",a.ufrag).as_bytes()){invalid_stun+=1;continue}authenticated_requests+=1;let txid=b[8..20].try_into().unwrap();socket.send_to(&reply_stun(txid,src,pwd)?,src).await?;
            // An authenticated peer-reflexive endpoint may have a different NAT
            // port from signaling. Never learn it from an unsigned datagram.
            if !targets.contains(&src)&&targets.len()<64 {targets.push(src);socket.send_to(&req,src).await?;}
        }
        else if kind==0x101&&b[8..20]==id{return Ok(src)}
        }}
    }
}
// The installed host routes non-Hello handshake datagrams only if a CID
// record is present in that same datagram. Gather the library's ready records
// without changing their contents or the cryptographic transcript.
fn datagram_cid(b: &[u8]) -> Option<[u8; 8]> {
    if b.len() > 13 && b[0] == 22 && b[13] == 1 {
        return routing_cid(b);
    }
    let mut p = 0;
    while p + 13 <= b.len() {
        if b[p] == 25 {
            return b.get(p + 11..p + 19)?.try_into().ok();
        }
        let n = u16::from_be_bytes(b[p + 11..p + 13].try_into().ok()?) as usize;
        p = p.checked_add(13 + n)?;
    }
    None
}
fn outbound_batches(c: &mut Connection) -> Result<Vec<Vec<u8>>> {
    let mut batches = Vec::new();
    let mut batch = Vec::new();
    loop {
        let record = c
            .pop()
            .map_err(|_| anyhow::anyhow!("DTLS outbound record error"))?;
        if record.is_empty() {
            break;
        }
        ensure!(record.len() <= 1232, "DTLS record exceeds probe MTU");
        // pop() already returns a complete datagram. Only handshake flights
        // need the CID-gathering workaround below. Keep independently routed
        // application messages separate, including simultaneous mouse/keys.
        if c.is_handshake_complete() && batch.is_empty() && datagram_cid(&record).is_some() {
            batches.push(record);
            continue;
        }
        if batch.len() + record.len() > 1232 {
            ensure!(
                datagram_cid(&batch).is_some(),
                "Handshake flight exceeds single routable datagram bound"
            );
            batches.push(std::mem::take(&mut batch));
        }
        batch.extend(record);
    }
    if !batch.is_empty() {
        ensure!(
            datagram_cid(&batch).is_some(),
            "Outgoing handshake datagram has no Phaze routing CID"
        );
        batches.push(batch);
    }
    Ok(batches)
}

async fn flush(c: &mut Connection, socket: &impl crate::Datagram, peer: SocketAddr) -> Result<u64> {
    let mut bytes = 0;
    for packet in outbound_batches(c)? {
        bytes += socket.send_to(&packet, peer).await? as u64;
    }
    Ok(bytes)
}
fn send(c: &mut Connection, b: &[u8]) -> Result<()> {
    let mut app = vec![0xcd, 2];
    app.extend(b);
    c.send(&app)
        .map_err(|_| anyhow::anyhow!("DTLS application write failed"))
}
async fn release_and_close(
    c: &mut Connection,
    reliable: &mut wire::Reliable,
    socket: &impl crate::Datagram,
    peer: SocketAddr,
    usb: Option<&mut crate::usb_probe::Probe>,
) {
    let usb_frames = usb.map_or_else(Vec::new, crate::usb_probe::Probe::disconnect);
    if !usb_frames.is_empty() {
        for frame in usb_frames {
            if let Ok(packets) = reliable.frame(&frame) {
                for packet in packets {
                    let _ = send(c, &packet);
                }
            }
        }
        // Flush the reliable USB release and link-down before the media close.
        // Allow one bounded ACK window so the close cannot overtake them.
        let _ = tokio::time::timeout(Duration::from_millis(350), async {
            if flush(c, socket, peer).await.is_err() {
                return;
            }
            let mut datagram = [0; 4096];
            while reliable.pending().count() != 0 {
                let Ok((len, source)) = socket.recv_from(&mut datagram).await else {
                    break;
                };
                if socket.endpoint(source) != Some(peer) || c.feed(&datagram[..len]).is_err() {
                    continue;
                }
                while let Ok(bytes) = c.recv() {
                    if bytes.is_empty() {
                        break;
                    }
                    if let Some(wire::Envelope::Reliable(payload)) = wire::envelope(&bytes) {
                        let _ = reliable.receive_at(payload, Instant::now());
                    }
                }
            }
        })
        .await;
    }
    if let Ok(packets) = reliable.frame(&crate::Input::Release.encode(0)) {
        for packet in packets {
            let _ = send(c, &packet);
        }
    }
    // Close is outside the reliable window, so a full/lost input queue cannot
    // prevent the host from ending this peer and releasing its pressed state.
    let _ = c.send(&[0xcd, 1]);
    let _ = tokio::time::timeout(Duration::from_secs(1), flush(c, socket, peer)).await;
}

fn startup_output(outputs: &[wire::Output]) -> Option<u32> {
    outputs
        .iter()
        .filter(|output| output.active)
        .min_by_key(|output| !output.primary)
        .map(|output| output.id)
}
async fn handle_stun(
    s: &impl crate::Datagram,
    b: &[u8],
    src: SocketAddr,
    own: &str,
    pwd: &str,
    a: &Answer,
) -> Result<()> {
    if b.len() < 20 {
        return Ok(());
    }
    if let Ok(Some(username)) = check_stun(b, &a.pwd) {
        if b[..2] == [0, 1] && username == format!("{}:{own}", a.ufrag).as_bytes() {
            s.send_to(&reply_stun(b[8..20].try_into().unwrap(), src, pwd)?, src)
                .await?;
        }
    }
    Ok(())
}
fn routing_cid(b: &[u8]) -> Option<[u8; 8]> {
    if b.len() < 60 || b[..3] != [22, 0xfe, 0xfd] || b[13] != 1 {
        return None;
    }
    let end = (13 + u16::from_be_bytes(b[11..13].try_into().ok()?) as usize).min(b.len());
    let mut p = 60 + b[59] as usize;
    let n = *b.get(p)? as usize;
    p = p.checked_add(1 + n)?;
    let n = u16::from_be_bytes(b.get(p..p + 2)?.try_into().ok()?) as usize;
    p = p.checked_add(2 + n)?;
    let n = *b.get(p)? as usize;
    p = p.checked_add(1 + n + 2)?;
    while p + 4 <= end {
        let ty = u16::from_be_bytes(b[p..p + 2].try_into().ok()?);
        let n = u16::from_be_bytes(b[p + 2..p + 4].try_into().ok()?) as usize;
        p += 4;
        if p + n > end {
            return None;
        }
        if ty == 0x36 {
            if n != 9 || b[p] != 8 {
                return None;
            }
            return b.get(p + 1..p + 9)?.try_into().ok();
        }
        p += n;
    }
    None
}

#[derive(Default)]
struct DisplayRoutes {
    secondary: [Option<u32>; 3],
    routed_video: bool,
    visible_cursor: Option<u32>,
}

impl DisplayRoutes {
    fn command(
        &mut self,
        command: DisplayCommand,
        primary: Option<u32>,
        outputs: &[wire::Output],
        sink: &mut impl Sink,
        send: impl FnOnce(&[u8]) -> Result<()>,
    ) -> Result<()> {
        match command {
            DisplayCommand::Open(output, config) => {
                let allowed = Some(output) != primary
                    && !self.secondary.contains(&Some(output))
                    && outputs.iter().any(|o| o.active && o.id == output);
                if let Some(slot) = self
                    .secondary
                    .iter_mut()
                    .find(|slot| slot.is_none())
                    .filter(|_| allowed)
                {
                    send(&config.request(output)?)?;
                    *slot = Some(output);
                    self.routed_video = true;
                } else {
                    sink.secondary_lost(output);
                }
            }
            DisplayCommand::Close(output) => {
                if let Some(slot) = self
                    .secondary
                    .iter_mut()
                    .find(|slot| **slot == Some(output))
                {
                    send(&wire::stop_video(output))?;
                    *slot = None;
                    if self.visible_cursor == Some(output) {
                        self.visible_cursor = None;
                    }
                }
            }
        }
        Ok(())
    }

    fn promote(&mut self, primary: u32, sink: &mut impl Sink) {
        if let Some(slot) = self
            .secondary
            .iter_mut()
            .find(|slot| **slot == Some(primary))
        {
            *slot = None;
            sink.secondary_lost(primary);
            if self.visible_cursor == Some(primary) {
                self.visible_cursor = None;
            }
        }
    }

    fn advertised(&mut self, outputs: &[wire::Output], sink: &mut impl Sink) {
        for slot in &mut self.secondary {
            if let Some(output) = *slot {
                if !outputs
                    .iter()
                    .any(|entry| entry.id == output && entry.active)
                {
                    *slot = None;
                    sink.secondary_lost(output);
                    if self.visible_cursor == Some(output) {
                        self.visible_cursor = None;
                    }
                }
            }
        }
    }

    fn input_target(
        &self,
        primary: u32,
        target: Option<u32>,
        command: crate::Input,
    ) -> Option<u32> {
        let target = target.unwrap_or(primary);
        (target == primary
            || self.secondary.contains(&Some(target))
            || command == crate::Input::Release)
            .then_some(target)
    }

    fn video(
        &self,
        primary: Option<u32>,
        frame: &[u8],
        encoded: &[u8],
        sink: &mut impl Sink,
    ) -> Result<bool> {
        let reset = wire::be(frame, 8) & 1 != 0;
        if self.routed_video {
            let output = wire::be(frame, 0);
            if Some(output) != primary {
                if self.secondary.contains(&Some(output)) {
                    sink.secondary_video(output, encoded, reset);
                }
                return Ok(false);
            }
        }
        sink.video(encoded, reset)?;
        Ok(!encoded.is_empty())
    }

    fn cursor(&mut self, primary: Option<u32>, body: &[u8], sink: &mut impl Sink) {
        let Some((relative, visible)) =
            crate::cursor::mode(body, body.get(..4).map(|_| wire::be(body, 0)))
        else {
            return;
        };
        let output = wire::be(body, 0);
        if Some(output) != primary
            && (!self.routed_video || !self.secondary.contains(&Some(output)))
        {
            return;
        }
        if self.routed_video && !relative && visible && self.visible_cursor != Some(output) {
            // A visible cursor on this output retires the departed output's
            // hidden state, including while its HWND still owns drag capture.
            self.visible_cursor = Some(output);
            if primary.is_some_and(|id| id != output) {
                sink.cursor_mode(false, true);
            }
            for peer in self
                .secondary
                .iter()
                .flatten()
                .copied()
                .filter(|id| *id != output)
            {
                sink.secondary_cursor_mode(peer, false, true);
            }
        }
        let visible = visible
            || (self.routed_video
                && !relative
                && self.visible_cursor.is_some_and(|owner| owner != output));
        if Some(output) == primary {
            sink.cursor_mode(relative, visible);
        } else {
            sink.secondary_cursor_mode(output, relative, visible);
        }
    }
}

pub async fn run(
    socket: impl crate::Datagram,
    identity: Identity,
    own_cid: u32,
    ufrag: &str,
    pwd: &str,
    negotiated: (Answer, impl Stream<Item = crate::signaling::Event>),
    sink: &mut impl Sink,
) -> Result<()> {
    let (a, signaling) = negotiated;
    tokio::pin!(signaling);
    sink.stage("probing_authenticated_stun");
    let probing = tokio::time::timeout(
        Duration::from_secs(30),
        select_peer(&socket, ufrag, pwd, &a),
    );
    tokio::pin!(probing);
    let peer = loop {
        tokio::select! {
            result = &mut probing => break result.context("Phaze candidate probing timed out")??,
            event = signaling.next() => crate::signaling::apply(event, sink)?,
        }
    };
    sink.stage("stun_authenticated");
    // The authenticated answer assigns the ID used by host guest and controller
    // messages. The client-chosen CID is only the initiating half of the DTLS CID.
    let guest_id = a.cid;
    let cid = ((own_cid as u64) << 32 | guest_id as u64)
        .to_le_bytes()
        .to_vec();
    let config = Config::builder()
        .rng(Arc::new(purecrypto::rng::OsRng))
        .dtls()
        .versions(ProtocolVersion::DTLSv1_2, ProtocolVersion::DTLSv1_2)
        .cipher_suites(&[0xc02c, 0xc02b])
        // Phaze 0.13.2 omits EMS in its observed ServerHello. This experimental adapter allows legacy DTLS 1.2, still offers EMS and pins
        // the peer certificate to authenticated signaling before sending data.
        .require_extended_master_secret(false)
        .identity(vec![identity.der], SigningKey::Ecdsa(identity.key))
        .verify_certificates(false)
        .connection_id(cid)
        .max_record_size(1232)
        .build();
    // Phaze uses an authenticated-signaling DER fingerprint, not a public CA name.
    // Never send hello/request until that fingerprint has been checked below.
    let mut c = Connection::client(&config)
        .map_err(|_| anyhow::anyhow!("Cannot initialize Rust DTLS client"))?;
    let start = Instant::now();
    let mut buf = vec![0; 65536];
    let mut tick = tokio::time::interval(Duration::from_millis(4));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    sink.stage("dtls_handshaking");
    c.handshake()
        .map_err(|_| anyhow::anyhow!("DTLS initial handshake error"))?;
    flush(&mut c, &socket, peer).await?;
    while !c.is_handshake_complete() {
        ensure!(
            start.elapsed() < Duration::from_secs(25),
            "DTLS handshake timeout"
        );
        tokio::select! {
            event = signaling.next() => crate::signaling::apply(event, sink)?,
            _=tick.tick()=>{
                if c.next_timeout().is_some_and(|t|start.elapsed()>=t) {
                    c.on_timeout(start.elapsed());
                }
            },
            r=socket.recv_from(&mut buf)=>{
                let(n,src)=match r {
                    Ok(v)=>v,
                    Err(err) if unreachable(&err)=>continue,
                    Err(_)=>bail!("Phaze UDP handshake receive failed"),
                };
                let Some(src)=socket.endpoint(src) else { continue };
                if n>=8 && buf[4..8]==0x2112a442u32.to_be_bytes() {
                    handle_stun(&socket,&buf[..n],src,ufrag,pwd,&a).await?;
                    continue;
                }
                if src!=peer {continue;}
                c.set_now(start.elapsed());
                c.feed(&buf[..n]).map_err(|_|anyhow::anyhow!("DTLS peer record rejected"))?;
                c.handshake().map_err(|_|anyhow::anyhow!("DTLS handshake failed"))?;
            }
        }
        flush(&mut c, &socket, peer).await?;
    }
    let cert = c
        .peer_certificates()
        .first()
        .context("DTLS peer provided no certificate")?;
    ensure!(
        hex(&Sha256::digest(cert)) == a.cert_hash.to_ascii_lowercase(),
        "DTLS peer fingerprint does not match authenticated answer"
    );
    sink.stage("dtls_authenticated");

    let mut reliable = wire::Reliable::default();
    let mut audio = crate::audio::Audio::default();
    let mut cursors = crate::cursor::Cursors::default();
    let (hid_mouse, hid_keyboard) = sink.usb_hid_devices();
    let usb_diagnostics = sink.usb_probe_enabled();
    let mut usb_probe = (hid_mouse || hid_keyboard || usb_diagnostics)
        .then(|| crate::usb_probe::Probe::new(hid_mouse, hid_keyboard));
    let mut usb_controller = None;
    if usb_probe.is_some() {
        sink.usb_probe_event("started", None, 0);
    }
    let display_layout = sink.display_layout();
    let refresh_probe = crate::display_refresh::Probe::from_environment(display_layout)?;
    if display_layout.enabled {
        sink.stage("requesting_client_display_layout");
    }
    for p in reliable.frame(&wire::hello_with_refresh(
        sink.raw_audio(),
        display_layout,
        refresh_probe,
    ))? {
        send(&mut c, &p)?;
    }
    let transmission_started = Instant::now();
    flush(&mut c, &socket, peer).await?;
    reliable.transmitted(transmission_started);
    refresh_probe.hello_sent(display_layout, sink);
    sink.stage("waiting_outputs");
    let mut requested = false;
    let app_started = Instant::now();
    let mut video_received = false;
    let mut last_heartbeat = Instant::now();
    let mut heartbeat_received = false;
    let mut heartbeat_timer = tokio::time::interval(crate::liveness::PEER_HEARTBEAT);
    heartbeat_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut selected_output = None;
    let mut display_header_probe = display_layout
        .requests(1)
        .then(wire::DisplayHeaderProbe::default);
    let mut parallel_display_probe = (display_layout.requests(1)
        && !hid_mouse
        && !hid_keyboard
        && std::env::var_os("EVOPARSEQ_PHAZE_VERIFY_PARALLEL").is_some_and(|value| value == "1"))
    .then(parallel_display_probe::Probe::default);
    let mut input = InputBatch::default();
    let mut displays = DisplayRoutes::default();
    let mut controls = Vec::new();
    let mut deferred_motion = None;
    let mut outputs_available = Vec::new();
    let (mut received, mut sent) = (0u64, 0u64);
    let mut reported = Instant::now();
    let mut arrival = reported;
    let mut bandwidth_reported = false;
    let mut receive_progress = crate::dtls_records::ReceiveProgress::default();
    loop {
        if last_heartbeat.elapsed() >= crate::liveness::PEER_TIMEOUT {
            sink.network_event(&receive_progress.event(Instant::now()));
            sink.network_event(&crate::NetworkEvent::PeerHeartbeatTimeout {
                heartbeat_age_ms: last_heartbeat.elapsed().as_millis() as u64,
                pending_commands: reliable.pending().count(),
            });
            release_and_close(&mut c, &mut reliable, &socket, peer, usb_probe.as_mut()).await;
            bail!("Phaze peer heartbeat timed out");
        }
        if !video_received && app_started.elapsed() >= Duration::from_secs(20) {
            // The host owns session-created displays. Close the authenticated
            // session even if the first display or video was never ready.
            release_and_close(&mut c, &mut reliable, &socket, peer, usb_probe.as_mut()).await;
            if !requested {
                bail!("Phaze host did not report an active display");
            }
            bail!("Phaze first video timed out");
        }
        let mut datagram_len = 0;
        let mut alternate_source = false;
        let mut stream_request = None;
        let mut recovery_output = None;
        let mut first_bandwidth_feedback = None;
        let mut controls_sent = 0;
        tokio::select! {
            event = signaling.next() => {
                if let Err(error) = crate::signaling::apply(event, sink) {
                    release_and_close(&mut c, &mut reliable, &socket, peer, usb_probe.as_mut()).await;
                    return Err(error);
                }
            }
            _=heartbeat_timer.tick()=>{
                c.send(&wire::HEARTBEAT).map_err(|_|anyhow::anyhow!("Phaze heartbeat send failed"))?;
            },
            _=tick.tick()=>{
                if c.next_timeout().is_some_and(|t|start.elapsed()>=t){c.on_timeout(start.elapsed());}
                input.clear();
                let running=sink.poll(selected_output,&mut input,&mut controls);
                if !matches!(running,Ok(true)) {
                    release_and_close(&mut c,&mut reliable,&socket,peer,usb_probe.as_mut()).await;
                    return running.map(|_|());
                }
                let recovering = selected_output.is_some()
                    && reliable.pending().count() < 62
                    && sink.take_video_recovery();
                let update = sink.stream_request();
                let request = update.or_else(|| {
                    selected_output.filter(|_| recovering).map(|output| (output, sink.video_config()))
                });
                if reliable.pending().count() < 48 && parallel_display_probe.as_ref().is_none_or(|probe| !probe.active()) {
                    if let Some(command) = sink.display_command() {
                        displays.command(command, selected_output, &outputs_available, sink, |message| {
                            for packet in reliable.frame(message)? {
                                send(&mut c, &packet)?;
                            }
                            Ok(())
                        })?;
                    }
                }
                if let Some(probe) = parallel_display_probe.as_mut() {
                    let action = probe.poll(
                        Instant::now(),
                        selected_output,
                        &outputs_available,
                        video_received && !displays.routed_video && reliable.pending().count() < 48,
                        request.is_some(),
                    )?;
                    match action {
                        Some(parallel_display_probe::Action::Start(message)) => {
                            for packet in reliable.frame(&message)? {
                                send(&mut c, &packet)?;
                            }
                            sink.parallel_display_probe("started");
                        }
                        Some(parallel_display_probe::Action::Stop(message, interrupted)) => {
                            for packet in reliable.frame(&message)? {
                                send(&mut c, &packet)?;
                            }
                            if interrupted {
                                sink.parallel_display_probe("interrupted");
                            }
                        }
                        Some(parallel_display_probe::Action::Status(status)) => {
                            sink.parallel_display_probe(status);
                        }
                        None => {}
                    }
                }
                if let Some((output,config))=request {
                    ensure!(outputs_available.iter().any(|o: &wire::Output| o.id==output && o.active), "Phaze display is unavailable");
                    displays.promote(output, sink);
                    let changing_output = selected_output != Some(output);
                    if changing_output {
                        deferred_motion = None;
                        sink.cursor_mode(false, true);
                    }
                    let (stop, start) = wire::video_request(selected_output, output, config, recovering)?;
                    for command in stop.as_ref().map(<[u8; 5]>::as_slice).into_iter().chain([start.as_slice()]) {
                        for p in reliable.frame(command)? { send(&mut c,&p)?; }
                    }
                    selected_output=Some(output);
                    stream_request=update;
                    recovery_output = recovering.then_some(output);
                }
                if let Some(output)=selected_output {
                    // A newer position supersedes a deferred position. A release
                    // clears it, so it cannot move the pointer after focus loss.
                    let deferred = deferred_motion.take().filter(|_| {
                        !input.items.first().is_some_and(|(_, event)| {
                            event.is_absolute_motion() || *event == crate::Input::Release
                        })
                    });
                    let mut commands = deferred.into_iter().chain(input.items.drain(..)).peekable();
                    while let Some((target, command)) = commands.next() {
                        let Some(target) = displays.input_target(output, target, command) else { continue };
                        if usb_probe.as_mut().is_some_and(|usb| usb.input(command)) { continue; }
                        let outstanding = reliable.pending().count();
                        // Preserve room for button and key transitions when the
                        // peer is slow to acknowledge a burst of positions.
                        if outstanding >= 48 && command.is_absolute_motion() && commands.peek().is_none() {
                            deferred_motion = Some((Some(target), command));
                            break;
                        }
                        if outstanding >= 63 {
                            release_and_close(&mut c,&mut reliable,&socket,peer,usb_probe.as_mut()).await;
                            sink.network_event(&receive_progress.event(Instant::now()));
                            bail!("Phaze input acknowledgment window exhausted; reconnect to continue");
                        }
                        for p in reliable.frame(&command.encode(target))? { send(&mut c,&p)?; }
                    }
                }
                for control in &controls {
                    let Some(frame) = control.encode().filter(|frame| reliable.fits(frame.len(), 48)) else {
                        break;
                    };
                    for packet in reliable.frame(&frame)? {
                        send(&mut c, &packet)?;
                    }
                    controls_sent += 1;
                }
            },
            r=socket.recv_from(&mut buf)=>{
                let(n,src)=match r {
                    Ok(v)=>v,
                    Err(err) if unreachable(&err)=>continue,
                    Err(_)=>bail!("Phaze UDP receive failed")
                };
                let Some(src)=socket.endpoint(src) else { continue };
                arrival=Instant::now();
                receive_progress.datagrams += 1;
                receive_progress.last_datagram = Some(arrival);
                if !crate::dtls_records::admits_source(&buf[..n], src == peer, c.local_connection_id()) {
                    receive_progress.rejected_sources += 1;
                    continue;
                }
                alternate_source = src != peer;
                if n>=8 && buf[4..8]==0x2112a442u32.to_be_bytes() {
                    handle_stun(&socket,&buf[..n],src,ufrag,pwd,&a).await?;
                    continue
                }
                received=received.saturating_add(n as u64);
                c.set_now(start.elapsed());
                datagram_len = n;
            }
        }
        let mut records = crate::dtls_records::Records::new(
            &buf[..datagram_len],
            c.local_connection_id().map_or(0, <[u8]>::len),
        );
        loop {
            let record = records.next();
            if let Some(record) = record {
                // An admitted datagram can mix multiple record types/CIDs.
                // Only this association's protected records may cross the
                // alternate-source boundary; CID remains just demultiplexing.
                if alternate_source
                    && !crate::dtls_records::admits_source(record, false, c.local_connection_id())
                {
                    receive_progress.rejected_sources += 1;
                    continue;
                }
                receive_progress.records += 1;
                receive_progress.last_record = Some(arrival);
                c.feed(record)
                    .map_err(|_| anyhow::anyhow!("Phaze DTLS record rejected"))?;
            }
            let b = c
                .recv()
                .map_err(|_| anyhow::anyhow!("Phaze DTLS read failed"))?;
            if b.is_empty() {
                if record.is_some() {
                    continue;
                }
                break;
            }
            receive_progress.decrypted_messages += 1;
            receive_progress.last_decrypted = Some(arrival);
            receive_progress.alternate_source_messages += u64::from(alternate_source);
            let payload = match wire::envelope(&b) {
                Some(wire::Envelope::Heartbeat) => {
                    last_heartbeat = Instant::now();
                    if !heartbeat_received {
                        heartbeat_received = true;
                        sink.stage("peer_heartbeat_received");
                    }
                    continue;
                }
                Some(wire::Envelope::Close(reason)) => {
                    sink.network_event(&receive_progress.event(Instant::now()));
                    sink.network_event(&crate::NetworkEvent::PeerClosed {
                        reason,
                        heartbeat_age_ms: last_heartbeat.elapsed().as_millis() as u64,
                        pending_commands: reliable.pending().count(),
                    });
                    bail!("Phaze host closed the connection ({reason:?})");
                }
                Some(wire::Envelope::Reliable(payload)) => payload,
                None => continue,
            };
            let (frames, ack) = reliable.receive_at(payload, arrival)?;
            if let Some(ack) = ack {
                send(&mut c, &ack)?;
                if !bandwidth_reported && first_bandwidth_feedback.is_none() {
                    first_bandwidth_feedback = wire::ack_bandwidth(&ack);
                }
            }
            for frame in &frames {
                match frame.first() {
                    Some(1) if frame.len() == 5 => sink.host_flags(wire::be(frame, 1)),
                    Some(2) => {
                        let outputs = wire::outputs(&frame[1..])?;
                        crate::display_refresh::outputs_received(&outputs, sink);
                        sink.outputs(&outputs);
                        if !requested {
                            // A headless host can publish the list before it
                            // has finished applying the display layout.
                            if let Some(output) = startup_output(&outputs) {
                                let config = sink.video_config();
                                for p in reliable.frame(&config.request(output)?)? {
                                    send(&mut c, &p)?;
                                }
                                selected_output = Some(output);
                                requested = true;
                                stream_request = Some((output, config));
                                sink.stage("video_requested");
                            }
                        }
                        displays.advertised(&outputs, sink);
                        outputs_available = outputs;
                    }
                    Some(5) if requested => {
                        let bytes = wire::encoded(&frame[1..])?;
                        if let (false, Some(output), Some(probe)) = (
                            bytes.is_empty(),
                            selected_output,
                            display_header_probe.as_mut(),
                        ) {
                            if let Some(mask) = probe.observe(output, &frame[1..]) {
                                sink.display_video_header_observed(output, mask);
                            }
                        }
                        if let Some(probe) = parallel_display_probe
                            .as_mut()
                            .filter(|_| !displays.routed_video)
                        {
                            let (keep, status) = probe.video(
                                &frame[1..],
                                selected_output,
                                !bytes.is_empty(),
                                Instant::now(),
                            );
                            if let Some(status) = status {
                                sink.parallel_display_probe(status);
                            }
                            if !keep {
                                continue;
                            }
                        }
                        video_received |=
                            displays.video(selected_output, &frame[1..], bytes, sink)?;
                    }
                    Some(6) => displays.cursor(selected_output, &frame[1..], sink),
                    Some(7) => {
                        let (codec, pcm, payload_bytes) = audio.decode(&frame[1..])?;
                        sink.audio(pcm, codec, payload_bytes)?;
                    }
                    Some(12 | 19) => {
                        if let Some(image) = cursors.receive(frame) {
                            sink.cursor_image(image);
                        }
                    }
                    Some(14) => match crate::control::decode(&frame[1..]) {
                        Some(crate::control::HostControl::Clipboard(text)) => {
                            sink.clipboard_text(text)
                        }
                        Some(crate::control::HostControl::Peers(state)) => {
                            if let (Some(probe), Some(guests), None) =
                                (&mut usb_probe, &state.guests, usb_controller)
                            {
                                probe.control(
                                    guests
                                        .iter()
                                        .any(|guest| guest.id == guest_id && guest.has_control),
                                );
                            }
                            sink.peer_state(guest_id, state)
                        }
                        Some(crate::control::HostControl::Removed(code)) => {
                            bail!("Phaze host ended the session (reason {code})");
                        }
                        None => {}
                    },
                    Some(15) => {
                        if let Some(probe) = &mut usb_probe {
                            if probe
                                .receive(&frame[1..], |kind, len| {
                                    if usb_diagnostics || !matches!(kind, 10 | 18) {
                                        sink.usb_probe_event("message", Some(kind), len);
                                    }
                                })
                                .is_err()
                            {
                                probe.disable();
                                sink.usb_probe_event("invalid_framing", None, frame.len() - 1);
                            }
                        }
                    }
                    Some(16) if frame.len() == 2 => {
                        if let Some(probe) = &mut usb_probe {
                            probe.link_state(frame[1]);
                            sink.usb_probe_event("link_state", Some(frame[1]), 1);
                        }
                    }
                    Some(17) if frame.len() == 5 => {
                        let controller = wire::be(frame, 1);
                        if let Some(probe) = &mut usb_probe {
                            usb_controller = Some(controller);
                            let granted = controller == guest_id;
                            probe.control(granted);
                            let event = if granted {
                                "control_granted"
                            } else {
                                "control_not_granted"
                            };
                            sink.usb_probe_event(event, None, 0);
                        }
                        sink.controller(controller);
                    }
                    _ => {}
                }
            }
            reliable.recycle_received(frames);
        }
        if let Some(probe) = &mut usb_probe {
            let reply = crate::usb_probe::LINK_REPLY;
            if probe.wants_reply() && reliable.fits(reply.len(), 48) {
                for packet in reliable.frame(reply)? {
                    send(&mut c, &packet)?;
                }
                probe.replied();
                sink.usb_probe_event("link_reply_queued", Some(reply[1]), 1);
            }
            // Both USB management responses fit one reliable packet each.
            if reliable.fits(1, 48) {
                if let Some(hello) = probe.take_hello() {
                    for packet in reliable.frame(&hello)? {
                        send(&mut c, &packet)?;
                    }
                    sink.usb_probe_event("hello_queued", Some(1), 130);
                }
            }
            if reliable.fits(1, 48) {
                if let Some(pong) = probe.take_pong() {
                    for packet in reliable.frame(&pong)? {
                        send(&mut c, &packet)?;
                    }
                    if usb_diagnostics {
                        sink.usb_probe_event("pong_queued", Some(11), 0);
                    }
                }
            }
            for _ in 0..4 {
                if !reliable.fits(1, 48) {
                    break;
                }
                let Some((frame, initial_device)) = probe.next_device_frame() else {
                    break;
                };
                for packet in reliable.frame(&frame)? {
                    send(&mut c, &packet)?;
                }
                if let Some(id) = initial_device {
                    sink.usb_probe_event("neutral_report_queued", Some(id as u8), frame.len() - 46);
                }
            }
        }
        if reliable.pending().count() < 48 && cursors.take_refresh_request() {
            for packet in reliable.frame(&[20])? {
                send(&mut c, &packet)?;
            }
        }
        if let Err(error) = reliable.retry_due(Instant::now(), |packet| send(&mut c, packet)) {
            sink.network_event(&receive_progress.event(Instant::now()));
            sink.network_event(&crate::NetworkEvent::CommandRetryFailed {
                heartbeat_age_ms: last_heartbeat.elapsed().as_millis() as u64,
                pending_commands: reliable.pending().count(),
            });
            release_and_close(&mut c, &mut reliable, &socket, peer, usb_probe.as_mut()).await;
            return Err(error);
        }
        let transmission_started = Instant::now();
        sent = sent.saturating_add(flush(&mut c, &socket, peer).await?);
        reliable.transmitted(transmission_started);
        for (index, control) in controls.drain(..).enumerate() {
            sink.control_sent(&control, index < controls_sent);
        }
        if let Some((lower_rate, upper_rate)) = first_bandwidth_feedback {
            bandwidth_reported = true;
            sink.bandwidth_feedback_started(lower_rate, upper_rate);
        }
        if let Some((output, config)) = stream_request {
            sink.stream_request_sent(output, config);
        }
        if let Some(output) = recovery_output {
            sink.video_recovery_sent(output);
        }
        if reported.elapsed() >= Duration::from_millis(500) {
            let now = Instant::now();
            sink.rtt(reliable.rtt(now));
            sink.input_delivery(reliable.input_delivery(now));
            sink.fec_delivery(reliable.fec_delivery());
            sink.traffic(received, sent);
            reported = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Generated identities and local peers only; exercises the production
    /// STUN -> pinned DTLS -> heartbeat/close path, not a second policy model.
    #[tokio::test]
    async fn encrypted_peer_lifetime_is_independent_of_signaling_recovery() -> Result<()> {
        struct ReportedSource {
            socket: UdpSocket,
            selected: SocketAddr,
            alternate: Arc<std::sync::atomic::AtomicBool>,
        }
        impl crate::Datagram for ReportedSource {
            fn candidates(&self) -> std::io::Result<Vec<SocketAddr>> {
                crate::Datagram::candidates(&self.socket)
            }
            fn endpoint(&self, address: SocketAddr) -> Option<SocketAddr> {
                crate::Datagram::endpoint(&self.socket, address)
            }
            async fn send_to(&self, bytes: &[u8], peer: SocketAddr) -> std::io::Result<usize> {
                assert_eq!(
                    dual_endpoint(peer),
                    dual_endpoint(self.selected),
                    "receipt must not redirect the selected sending route"
                );
                self.socket.send_to(bytes, peer).await
            }
            async fn recv_from(&self, bytes: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
                let (mut len, from) = self.socket.recv_from(bytes).await?;
                let from = if self.alternate.load(std::sync::atomic::Ordering::Relaxed)
                    && bytes.first() == Some(&25)
                {
                    // Place the non-CID record before the protected close:
                    // close dispatch returns immediately, so a trailing record
                    // would never exercise the per-record rejection branch.
                    bytes.copy_within(..len, 13);
                    bytes[..13].fill(0);
                    bytes[..3].copy_from_slice(&[22, 0xfe, 0xfd]);
                    len += 13;
                    SocketAddr::from(([127, 0, 0, 2], 9))
                } else {
                    from
                };
                Ok((len, from))
            }
        }
        struct Client {
            alternate: Arc<std::sync::atomic::AtomicBool>,
            alternate_enabled: bool,
            ready: Arc<tokio::sync::Notify>,
            lost: Arc<tokio::sync::Notify>,
            events: Vec<serde_json::Value>,
            authenticated: bool,
            fec: Option<crate::FecDelivery>,
        }
        impl Sink for Client {
            fn fec_delivery(&mut self, delivery: crate::FecDelivery) {
                self.fec = Some(delivery);
            }
            fn stage(&mut self, stage: &'static str) {
                self.authenticated |= stage == "dtls_authenticated";
                if stage == "waiting_outputs" {
                    self.alternate
                        .store(self.alternate_enabled, std::sync::atomic::Ordering::Relaxed);
                    self.ready.notify_one();
                }
            }
            fn network_event(&mut self, event: &crate::NetworkEvent) {
                if matches!(event, crate::NetworkEvent::SignalingLost { .. }) {
                    self.lost.notify_one();
                }
                self.events.push(serde_json::to_value(event).unwrap());
            }
            fn outputs(&mut self, _: &[wire::Output]) {}
            fn video(&mut self, _: &[u8], _: bool) -> Result<()> {
                Ok(())
            }
            fn audio(&mut self, _: &[i16], _: crate::AudioCodec, _: usize) -> Result<()> {
                Ok(())
            }
            fn poll(
                &mut self,
                _: Option<u32>,
                _: &mut InputBatch,
                _: &mut Vec<crate::ClientControl>,
            ) -> Result<bool> {
                Ok(true)
            }
        }
        for mode in [
            "fec_recovery",
            "remote_close",
            "alternate_source_close",
            "heartbeat_timeout",
            "signal_stop",
        ] {
            let client_identity = Identity::generate()?;
            let server_identity = Identity::generate()?;
            let fingerprint = server_identity.fingerprint.clone();
            let mut roots = purecrypto::tls::RootCertStore::new();
            roots
                .add_der(client_identity.der.clone())
                .map_err(|e| anyhow::anyhow!("Fixture root: {e:?}"))?;
            let config = Config::builder()
                .rng(Arc::new(purecrypto::rng::OsRng))
                .dtls()
                .versions(ProtocolVersion::DTLSv1_2, ProtocolVersion::DTLSv1_2)
                .cipher_suites(&[0xc02c])
                .verify_certificates(false)
                .require_extended_master_secret(false)
                .connection_id(((1u64 << 32) | 2).to_le_bytes().to_vec())
                .cookie_secret([7; 32])
                .peer_address(b"synthetic-peer".to_vec())
                .identity(
                    vec![server_identity.der],
                    SigningKey::Ecdsa(server_identity.key),
                )
                .client_auth(purecrypto::tls::ClientAuth::new(roots, true))
                .build();
            let mut server = Connection::server(&config)
                .map_err(|e| anyhow::anyhow!("Fixture server: {e:?}"))?;
            let socket = UdpSocket::bind("127.0.0.1:0").await?;
            let address = socket.local_addr()?;
            let answer = Answer {
                ufrag: "host".into(),
                pwd: zeroize::Zeroizing::new("host-fixture".into()),
                cert_hash: fingerprint,
                cid: 2,
                candidates: vec![crate::Candidate {
                    addr: "127.0.0.1".into(),
                    port: address.port(),
                }],
            };
            let ready = Arc::new(tokio::sync::Notify::new());
            let lost = Arc::new(tokio::sync::Notify::new());
            let alternate = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let carrier = ReportedSource {
                socket: local_socket()?,
                selected: address,
                alternate: alternate.clone(),
            };
            let mut client = Client {
                alternate,
                alternate_enabled: mode == "alternate_source_close",
                ready: ready.clone(),
                lost: lost.clone(),
                events: vec![],
                authenticated: false,
                fec: None,
            };
            let signaling = futures_util::stream::once(async move {
                ready.notified().await;
                crate::signaling::Event::Network(crate::NetworkEvent::SignalingLost {
                    cause: "fixture",
                    close_code: None,
                })
            })
            .chain(futures_util::stream::unfold((), move |()| async move {
                if mode == "signal_stop" {
                    None
                } else {
                    std::future::pending::<Option<(crate::signaling::Event, ())>>().await
                }
            }));
            let peer = async {
                let mut bytes = vec![0; 65536];
                let mut reliable = wire::Reliable::default();
                let mut hello = false;
                let mut fec_verified = false;
                loop {
                    let (len, from) = socket.recv_from(&mut bytes).await?;
                    if len >= 20 && bytes[4..8] == 0x2112a442u32.to_be_bytes() {
                        check_stun(&bytes[..len], "client-fixture")?;
                        socket
                            .send_to(
                                &reply_stun(
                                    bytes[8..20].try_into().unwrap(),
                                    from,
                                    "host-fixture",
                                )?,
                                from,
                            )
                            .await?;
                        continue;
                    }
                    for record in crate::dtls_records::Records::new(&bytes[..len], 8) {
                        server
                            .feed(record)
                            .map_err(|e| anyhow::anyhow!("Fixture feed: {e:?}"))?;
                        if !server.is_handshake_complete() {
                            server
                                .handshake()
                                .map_err(|e| anyhow::anyhow!("Fixture handshake: {e:?}"))?;
                        }
                        if server.is_handshake_complete() {
                            loop {
                                let message = server
                                    .recv()
                                    .map_err(|e| anyhow::anyhow!("Fixture read: {e:?}"))?;
                                if message.is_empty() {
                                    break;
                                }
                                match wire::envelope(&message) {
                                    Some(wire::Envelope::Close(_)) => {
                                        return Ok::<_, anyhow::Error>(())
                                    }
                                    Some(wire::Envelope::Reliable(payload)) => {
                                        if mode == "fec_recovery"
                                            && hello
                                            && matches!(payload.first(), Some(2..=4))
                                        {
                                            ensure!(payload.len() >= 18);
                                            if u64::from_le_bytes(
                                                payload[10..18].try_into().unwrap(),
                                            ) == 6
                                            {
                                                fec_verified = true;
                                                tokio::time::sleep(Duration::from_millis(600))
                                                    .await;
                                                server.send(&[0xcd, 1, 2]).map_err(|e| {
                                                    anyhow::anyhow!("Fixture close: {e:?}")
                                                })?;
                                            }
                                            continue;
                                        }
                                        if !hello {
                                            // Independent native-0.15 boundary check; do not
                                            // let a mirrored Reliable encoder hide a regression.
                                            ensure!(payload.len() >= 15 && payload[0] == 1);
                                            ensure!(payload[2..10] == [0; 8]);
                                            ensure!(payload[10..12] == [1, 0]);
                                            ensure!(payload[14] == 18);
                                        }
                                        let (_, ack) =
                                            reliable.receive_at(payload, Instant::now())?;
                                        if let Some(ack) = ack {
                                            if !hello {
                                                // Hand-built current stock timing ACK, including
                                                // three new cumulative loss words, over real DTLS.
                                                let mut native = vec![4, 0];
                                                for word in [0u64, 1, 0, 1] {
                                                    native.extend(word.to_le_bytes());
                                                }
                                                native.extend(1_000_000.0f64.to_le_bytes());
                                                native.extend(2_000_000.0f64.to_le_bytes());
                                                for word in [1u32, 0, 0] {
                                                    native.extend(word.to_le_bytes());
                                                }
                                                send(&mut server, &native)?;
                                            } else {
                                                send(&mut server, &ack)?;
                                            }
                                        }
                                        if !hello {
                                            hello = true;
                                            lost.notified().await;
                                            if mode == "fec_recovery" {
                                                // Independent native-layout packets over pinned DTLS.
                                                // Sequences 2 and 3 never arrive as ordinary data.
                                                for seq in [0u64, 1, 4, 5] {
                                                    let mut native = vec![1, 0];
                                                    native.extend(seq.to_le_bytes());
                                                    native.extend([1, 0, 15, 0, 0xf0 + seq as u8]);
                                                    send(&mut server, &native)?;
                                                }
                                                send(
                                                    &mut server,
                                                    &[
                                                        7, 49, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 15, 0,
                                                        0xf6,
                                                    ],
                                                )?;
                                                send(
                                                    &mut server,
                                                    &[
                                                        7, 49, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 15, 0,
                                                        0xf5,
                                                    ],
                                                )?;
                                            }

                                            if matches!(
                                                mode,
                                                "remote_close" | "alternate_source_close"
                                            ) {
                                                server.send(&[0xcd, 1, 2]).map_err(|e| {
                                                    anyhow::anyhow!("Fixture close: {e:?}")
                                                })?;
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    // Coalesce records deliberately: the receiver must retain
                    // each authenticated message boundary, including close.
                    let mut datagram = Vec::new();
                    loop {
                        let packet = server
                            .pop()
                            .map_err(|e| anyhow::anyhow!("Fixture pop: {e:?}"))?;
                        if packet.is_empty() {
                            break;
                        }
                        datagram.extend(packet);
                    }
                    if !datagram.is_empty() {
                        socket.send_to(&datagram, from).await?;
                    }
                    if hello
                        && (matches!(mode, "remote_close" | "alternate_source_close")
                            || fec_verified)
                    {
                        return Ok(());
                    }
                }
            };
            let (result, server_result) = tokio::time::timeout(Duration::from_secs(10), async {
                tokio::join!(
                    async {
                        let result = Box::pin(run(
                            carrier,
                            client_identity,
                            1,
                            "client",
                            "client-fixture",
                            (answer, signaling),
                            &mut client,
                        ))
                        .await;
                        if let Err(error) = &result {
                            eprintln!("{mode} client: {error:#}");
                        }
                        result
                    },
                    async {
                        let result = Box::pin(peer).await;
                        if let Err(error) = &result {
                            eprintln!("{mode} server: {error:#}");
                        }
                        result
                    }
                )
            })
            .await
            .with_context(|| {
                format!(
                    "{mode}: authenticated={}, events={:?}",
                    client.authenticated, client.events
                )
            })?;
            server_result?;
            let error = result.unwrap_err();
            assert!(client.authenticated);
            assert!(client.events.iter().any(|e| e["event"] == "signaling_lost"));
            if mode == "alternate_source_close" {
                assert!(client
                    .events
                    .iter()
                    .any(|e| e["event"] == "peer_receive_progress"
                        && e["alternate_source_messages"].as_u64().unwrap() > 0
                        && e["rejected_sources"].as_u64().unwrap() > 0));
            }
            if mode == "fec_recovery" {
                assert_eq!(client.fec.unwrap().recovered, 2);
            }
            match mode {
                "fec_recovery" | "remote_close" | "alternate_source_close" => assert!(client
                    .events
                    .iter()
                    .any(|e| e["event"] == "peer_closed" && e["reason"] == "remote_timeout")),
                "heartbeat_timeout" => assert!(client
                    .events
                    .iter()
                    .any(|e| e["event"] == "peer_heartbeat_timeout"
                        && e["heartbeat_age_ms"].as_u64().unwrap() >= 5000)),
                _ => assert!(error.to_string().contains("signaling monitor stopped")),
            }
        }
        Ok(())
    }

    #[test]
    fn desktop_display_routes_keep_video_cursor_and_input_on_their_outputs() -> Result<()> {
        #[derive(Default)]
        struct Client {
            lost: Vec<u32>,
            primary_video: Vec<(Vec<u8>, bool)>,
            secondary_video: Vec<(u32, Vec<u8>, bool)>,
            cursor: Vec<(Option<u32>, bool, bool)>,
        }

        impl Sink for Client {
            fn stage(&mut self, _: &'static str) {}
            fn outputs(&mut self, _: &[wire::Output]) {}
            fn secondary_lost(&mut self, output: u32) {
                self.lost.push(output);
            }
            fn secondary_video(&mut self, id: u32, encoded: &[u8], reset: bool) {
                self.secondary_video.push((id, encoded.into(), reset));
            }
            fn secondary_cursor_mode(&mut self, id: u32, relative: bool, visible: bool) {
                self.cursor.push((Some(id), relative, visible));
            }
            fn cursor_mode(&mut self, relative: bool, visible: bool) {
                self.cursor.push((None, relative, visible));
            }
            fn video(&mut self, encoded: &[u8], reset: bool) -> Result<()> {
                self.primary_video.push((encoded.into(), reset));
                Ok(())
            }
            fn audio(&mut self, _: &[i16], _: crate::AudioCodec, _: usize) -> Result<()> {
                Ok(())
            }
            fn poll(
                &mut self,
                _: Option<u32>,
                _: &mut InputBatch,
                _: &mut Vec<crate::ClientControl>,
            ) -> Result<bool> {
                Ok(true)
            }
        }

        let primary = Some(7);
        let config = crate::VideoConfig::default();
        let mut routes = DisplayRoutes::default();
        let mut client = Client::default();
        let targets = [7, 17, 9, 22, 50].map(|id| wire::Output {
            physical_size: Default::default(),
            refresh_fields: Default::default(),
            id,
            name: String::new(),
            width: 1920,
            height: 1080,
            active: true,
            primary: id == 7,
        });
        let [mut first, mut second] = [[0; 13]; 2];
        first[..4].copy_from_slice(&7u32.to_be_bytes());
        second[..4].copy_from_slice(&17u32.to_be_bytes());
        second[11] = 1;

        assert!(routes.video(primary, &first, b"one", &mut client)?);
        assert!(!routes.video(primary, &first, b"", &mut client)?);
        client.primary_video.clear();
        for id in [7, 8] {
            routes.command(
                DisplayCommand::Open(id, config),
                primary,
                &targets,
                &mut client,
                |_| anyhow::bail!("Unexpected start"),
            )?;
        }
        for id in [17, 9, 22] {
            routes.command(
                DisplayCommand::Open(id, config),
                primary,
                &targets,
                &mut client,
                |message| {
                    assert_eq!(message[0], 3);
                    assert_eq!(wire::be(message, 1), id);
                    Ok(())
                },
            )?;
        }
        routes.command(
            DisplayCommand::Open(50, config),
            primary,
            &targets,
            &mut client,
            |_| anyhow::bail!("No fourth secondary slot"),
        )?;
        assert_eq!(client.lost, [7, 8, 50]);
        assert!(!routes.video(primary, &second, b"two", &mut client)?);
        assert!(routes.video(primary, &first, b"one", &mut client)?);
        assert_eq!(client.primary_video, [(b"one".to_vec(), false)]);
        assert_eq!(client.secondary_video, [(17, b"two".to_vec(), true)]);

        first[4] = 2;
        second[4] = 1;
        routes.cursor(primary, &first, &mut client);
        routes.cursor(primary, &[0], &mut client);
        routes.cursor(primary, &second, &mut client);
        assert_eq!(
            client.cursor,
            [(None, false, false), (Some(17), true, true)]
        );

        let motion = crate::Input::Motion {
            x: 4,
            y: 5,
            relative: false,
        };
        assert_eq!(routes.input_target(7, None, motion), Some(7));
        assert_eq!(routes.input_target(7, Some(17), motion), Some(17));
        assert_eq!(routes.input_target(7, Some(8), motion), None);
        assert_eq!(
            routes.input_target(7, Some(8), crate::Input::Release),
            Some(8)
        );
        routes.command(
            DisplayCommand::Close(17),
            primary,
            &targets,
            &mut client,
            |message| {
                assert_eq!(message, wire::stop_video(17));
                Ok(())
            },
        )?;
        routes.command(
            DisplayCommand::Close(17),
            primary,
            &targets,
            &mut client,
            |_| anyhow::bail!("Output is already closed"),
        )?;
        assert!(!routes.video(primary, &second, b"late packet", &mut client)?);
        routes.cursor(primary, &second, &mut client);
        assert_eq!(client.secondary_video.len(), 1);
        assert_eq!(client.cursor.len(), 2);
        routes.command(
            DisplayCommand::Open(17, config),
            primary,
            &targets,
            &mut client,
            |_| Ok(()),
        )?;
        second[4] = 0;
        routes.cursor(primary, &second, &mut client);
        assert_eq!(client.cursor.last(), Some(&(Some(17), false, true)));
        first[4] = 2;
        routes.cursor(primary, &first, &mut client);
        assert_eq!(
            client.cursor.last(),
            Some(&(None, false, true)),
            "a late hide from the departed output must not hide the captured pointer"
        );
        second[4] = 2;
        routes.cursor(primary, &second, &mut client);
        assert_eq!(
            client.cursor.last(),
            Some(&(Some(17), false, false)),
            "the current output can deliberately hide its cursor"
        );
        first[4] = 0;
        routes.cursor(primary, &first, &mut client);
        assert_eq!(client.cursor.last(), Some(&(None, false, true)));
        assert!(client.cursor.contains(&(Some(17), false, true)));
        second[4] = 2;
        routes.cursor(primary, &second, &mut client);
        assert_eq!(client.cursor.last(), Some(&(Some(17), false, true)));
        second[4] = 3;
        routes.cursor(primary, &second, &mut client);
        assert_eq!(
            client.cursor.last(),
            Some(&(Some(17), true, false)),
            "relative input retains the host's hidden cursor"
        );
        second[4] = 0;
        routes.cursor(primary, &second, &mut client);
        assert_eq!(routes.visible_cursor, Some(17));
        routes.command(
            DisplayCommand::Close(17),
            primary,
            &targets,
            &mut client,
            |_| Ok(()),
        )?;
        first[4] = 2;
        // Closing the output that owned the visible cursor must retire that
        // ownership, so a later absolute hide from the primary stays a hide.
        routes.cursor(primary, &first, &mut client);
        assert_eq!(
            client.cursor.last(),
            Some(&(None, false, false)),
            "closing the cursor-owning output restores primary hides"
        );
        routes.promote(9, &mut client);
        routes.promote(50, &mut client);
        routes.advertised(&targets[..2], &mut client);
        assert_eq!(client.lost, [7, 8, 50, 9, 22]);
        assert_eq!(routes.input_target(9, None, motion), Some(9));
        assert_eq!(routes.input_target(9, Some(22), motion), None);
        Ok(())
    }

    #[test]
    fn startup_waits_for_an_active_output_and_prefers_the_primary() {
        let output = |id, active, primary| wire::Output {
            physical_size: Default::default(),
            refresh_fields: Default::default(),
            id,
            name: String::new(),
            width: 1920,
            height: 1200,
            active,
            primary,
        };
        assert_eq!(startup_output(&[]), None);
        assert_eq!(startup_output(&[output(1, false, true)]), None);
        assert_eq!(
            startup_output(&[output(1, false, true), output(2, true, false)]),
            Some(2)
        );
        assert_eq!(
            startup_output(&[output(2, true, false), output(3, true, true)]),
            Some(3)
        );
    }

    #[test]
    fn stun_requires_integrity_and_fingerprint() -> Result<()> {
        let mut packet = header(1, [3; 12]);
        attr(&mut packet, 6, b"fixture:user");
        finish_stun(&mut packet, "fixture-key")?;
        assert_eq!(
            check_stun(&packet, "fixture-key")?,
            Some(&b"fixture:user"[..])
        );
        assert!(check_stun(&packet, "wrong-key").is_err());
        packet[24] ^= 1;
        assert!(check_stun(&packet, "fixture-key").is_err());
        Ok(())
    }
    #[test]
    fn dtls_loopback_test() -> Result<()> {
        let (mut c, mut s) = authenticated_dtls_pair()?;
        c.send(&wire::HEARTBEAT)
            .map_err(|e| anyhow::anyhow!("Loopback send: {e:?}"))?;
        for p in outbound_batches(&mut c)? {
            s.feed(&p)
                .map_err(|e| anyhow::anyhow!("Loopback data: {e:?}"))?;
        }
        ensure!(
            s.recv()
                .map_err(|e| anyhow::anyhow!("Loopback recv: {e:?}"))?
                == wire::HEARTBEAT,
            "Encrypted CID data roundtrip test"
        );
        Ok(())
    }

    #[test]
    fn encrypted_mixed_input_retains_message_boundaries_and_needs_no_retry() -> Result<()> {
        use crate::Input;
        for reordered in [false, true] {
            let (mut client, mut peer) = authenticated_dtls_pair()?;
            let mut sender = wire::Reliable::default();
            let mut receiver = wire::Reliable::default();
            let mut expected = Vec::new();
            // More than one MTU, interleaved devices and outputs, including
            // repeated downs, relative deltas, button transitions and release.
            for output in [7, 9, 7, 9, 7, 9] {
                for input in [
                    Input::Key {
                        usage: 26,
                        scan: 17,
                        modifiers: 0,
                        down: true,
                    },
                    Input::Motion {
                        x: 3,
                        y: -2,
                        relative: true,
                    },
                    Input::Key {
                        usage: 26,
                        scan: 17,
                        modifiers: 0,
                        down: true,
                    },
                    Input::Button {
                        button: 1,
                        x: 400,
                        y: 200,
                        down: true,
                    },
                    Input::Motion {
                        x: -4,
                        y: 5,
                        relative: true,
                    },
                    Input::Button {
                        button: 1,
                        x: 400,
                        y: 200,
                        down: false,
                    },
                    Input::Key {
                        usage: 26,
                        scan: 17,
                        modifiers: 0,
                        down: false,
                    },
                    Input::Release,
                ] {
                    let frame = input.encode(output);
                    for packet in sender.frame(&frame)? {
                        send(&mut client, &packet)?;
                    }
                    expected.push(frame);
                }
                client
                    .send(&wire::HEARTBEAT)
                    .map_err(|e| anyhow::anyhow!("Fixture heartbeat: {e:?}"))?;
            }
            let mut packets = outbound_batches(&mut client)?;
            if reordered {
                packets.reverse();
            }
            let now = Instant::now();
            sender.transmitted(now);
            let mut delivered = Vec::new();
            let mut heartbeats = 0;
            for packet in packets {
                // Consume each public feed/recv datagram once, as a peer is
                // allowed to do. Do not repair our sender in the test receiver.
                peer.feed(&packet)
                    .map_err(|e| anyhow::anyhow!("Peer feed: {e:?}"))?;
                let message = peer
                    .recv()
                    .map_err(|e| anyhow::anyhow!("Peer read: {e:?}"))?;
                match wire::envelope(&message) {
                    Some(wire::Envelope::Heartbeat) => heartbeats += 1,
                    Some(wire::Envelope::Reliable(payload)) => {
                        let (frames, ack) = receiver.receive_at(payload, now)?;
                        delivered.extend(frames);
                        if let Some(ack) = ack {
                            send(&mut peer, &ack)?;
                        }
                    }
                    _ => anyhow::bail!("Unexpected input fixture envelope"),
                }
            }
            assert_eq!(
                delivered, expected,
                "mixed input must arrive intact and in order"
            );
            assert_eq!(heartbeats, 6, "heartbeats must not hide an input command");
            for packet in outbound_batches(&mut peer)? {
                client
                    .feed(&packet)
                    .map_err(|e| anyhow::anyhow!("ACK feed: {e:?}"))?;
                let message = client
                    .recv()
                    .map_err(|e| anyhow::anyhow!("ACK read: {e:?}"))?;
                let Some(wire::Envelope::Reliable(payload)) = wire::envelope(&message) else {
                    anyhow::bail!("Missing fixture ACK");
                };
                sender.receive_at(payload, now)?;
            }
            assert_eq!(sender.pending().count(), 0);
            let mut retries = 0;
            sender.retry_due(now + Duration::from_secs(1), |_| {
                retries += 1;
                Ok(())
            })?;
            assert_eq!(retries, 0, "simultaneous input must not need a repair send");
            let delivery = sender.input_delivery(now);
            assert_eq!(delivery.sent, expected.len() as u64);
            assert_eq!(delivery.acknowledged, delivery.sent);
            assert_eq!(delivery.retransmitted, 0);
        }
        Ok(())
    }

    #[test]
    fn alternate_source_cid_records_still_require_aead_and_replay_checks() -> Result<()> {
        let (mut client, mut peer) = authenticated_dtls_pair()?;
        peer.send(&wire::HEARTBEAT)
            .map_err(|e| anyhow::anyhow!("Fixture send: {e:?}"))?;
        let packet = peer
            .pop()
            .map_err(|e| anyhow::anyhow!("Fixture pop: {e:?}"))?;
        assert!(crate::dtls_records::admits_source(
            &packet,
            false,
            client.local_connection_id()
        ));
        let mut forged = packet.clone();
        *forged.last_mut().unwrap() ^= 0x80;
        client
            .feed(&forged)
            .map_err(|e| anyhow::anyhow!("Fixture forged feed: {e:?}"))?;
        assert!(
            client.recv().unwrap().is_empty(),
            "a visible CID must not authenticate a forged record"
        );
        client.feed(&packet).unwrap();
        assert_eq!(client.recv().unwrap(), wire::HEARTBEAT);
        client.feed(&packet).unwrap();
        assert!(
            client.recv().unwrap().is_empty(),
            "replay must not refresh application liveness"
        );
        Ok(())
    }

    fn authenticated_dtls_pair() -> Result<(Connection, Connection)> {
        legacy_server_hello_test()?;
        let client = Identity::generate()?;
        let server = Identity::generate()?;
        let expected = server.fingerprint.clone();
        let client_expected = client.fingerprint.clone();
        let cid = vec![1, 2, 3, 4, 5, 6, 7, 8];
        let base = || {
            Config::builder()
                .rng(Arc::new(purecrypto::rng::OsRng))
                .dtls()
                .versions(ProtocolVersion::DTLSv1_2, ProtocolVersion::DTLSv1_2)
                .cipher_suites(&[0xc02c])
                .verify_certificates(false)
                .connection_id(cid.clone())
        };
        let mut client_roots = purecrypto::tls::RootCertStore::new();
        client_roots
            .add_der(client.der.clone())
            .map_err(|e| anyhow::anyhow!("Loopback trust root: {e:?}"))?;
        let cc = base()
            .require_extended_master_secret(false)
            .identity(vec![client.der], SigningKey::Ecdsa(client.key))
            .build();
        let mut cookie = [0u8; 32];
        getrandom::fill(&mut cookie).map_err(|_| anyhow::anyhow!("OS randomness unavailable"))?;
        let sc = base()
            .cookie_secret(cookie)
            .peer_address(b"loopback-fixture".to_vec())
            .identity(vec![server.der], SigningKey::Ecdsa(server.key))
            .client_auth(purecrypto::tls::ClientAuth::new(client_roots, true))
            .build();
        let mut c = Connection::client(&cc)
            .map_err(|e| anyhow::anyhow!("Loopback client configuration: {e:?}"))?;
        let mut s = Connection::server(&sc)
            .map_err(|e| anyhow::anyhow!("Loopback server configuration: {e:?}"))?;
        c.handshake()
            .map_err(|e| anyhow::anyhow!("Loopback start: {e:?}"))?;
        for _ in 0..40 {
            for p in outbound_batches(&mut c)? {
                ensure!(
                    datagram_cid(&p).as_ref().map(|v| v.as_slice()) == Some(cid.as_slice()),
                    "Every client handshake datagram must be routable by the installed host"
                );
                if p.len() > 13 && p[0] == 22 && p[13] == 1 {
                    ensure!(
                        routing_cid(&p).as_ref().map(|v| v.as_slice()) == Some(cid.as_slice()),
                        "ClientHello not routable by installed Phaze host CID parser"
                    );
                }

                s.feed(&p)
                    .map_err(|e| anyhow::anyhow!("Loopback server feed: {e:?}"))?;
                s.handshake()
                    .map_err(|e| anyhow::anyhow!("Loopback server handshake: {e:?}"))?;
            }
            for _ in 0..20 {
                let p = s
                    .pop()
                    .map_err(|e| anyhow::anyhow!("Loopback pop: {e:?}"))?;
                if p.is_empty() {
                    break;
                }

                c.feed(&p)
                    .map_err(|e| anyhow::anyhow!("Loopback client feed: {e:?}"))?;
                c.handshake()
                    .map_err(|e| anyhow::anyhow!("Loopback client handshake: {e:?}"))?;
            }
            if c.is_handshake_complete() && s.is_handshake_complete() {
                break;
            }
        }
        ensure!(
            c.is_handshake_complete() && s.is_handshake_complete(),
            "Loopback did not complete"
        );
        ensure!(
            c.negotiated_cipher_suite() == Some(0xc02c),
            "Wrong loopback suite"
        );
        ensure!(
            c.local_connection_id() == Some(cid.as_slice())
                && c.peer_connection_id() == Some(cid.as_slice()),
            "CID negotiation failed"
        );
        ensure!(
            hex(&Sha256::digest(&c.peer_certificates()[0])) == expected,
            "Server fingerprint test"
        );
        ensure!(
            hex(&Sha256::digest(&s.peer_certificates()[0])) == client_expected,
            "Client fingerprint test"
        );
        Ok((c, s))
    }

    fn legacy_server_hello_test() -> Result<()> {
        // Synthetic, unauthenticated ServerHello only: acceptance is not a
        // completed or authenticated handshake. No live packet is rewritten.
        let mut body = vec![0xfe, 0xfd];
        body.extend([0u8; 32]);
        body.extend([0, 0xc0, 0x2c, 0, 0, 0]); // empty SID/extensions, c02c, null compression
        let mut handshake = vec![
            2,
            0,
            0,
            body.len() as u8,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            body.len() as u8,
        ];
        handshake.extend(body);
        let mut packet = vec![22, 0xfe, 0xfd, 0, 0, 0, 0, 0, 0, 0, 0];
        packet.extend((handshake.len() as u16).to_be_bytes());
        packet.extend(handshake);
        for require_ems in [true, false] {
            let config = Config::builder()
                .rng(Arc::new(purecrypto::rng::OsRng))
                .dtls()
                .versions(ProtocolVersion::DTLSv1_2, ProtocolVersion::DTLSv1_2)
                .cipher_suites(&[0xc02c])
                .require_extended_master_secret(require_ems)
                .verify_certificates(false)
                .build();
            let mut client = Connection::client(&config)
                .map_err(|_| anyhow::anyhow!("Synthetic EMS client configuration"))?;
            client
                .handshake()
                .map_err(|_| anyhow::anyhow!("Synthetic EMS start"))?;
            client
                .feed(&packet)
                .map_err(|_| anyhow::anyhow!("Synthetic EMS feed"))?;
            ensure!(
                client.negotiated_cipher_suite() == if require_ems { None } else { Some(0xc02c) },
                "Missing EMS must explain strict ServerHello rejection"
            );
            ensure!(
                !client.is_handshake_complete() && client.peer_certificates().is_empty(),
                "Synthetic ServerHello must not authenticate a peer"
            );
        }
        Ok(())
    }
    #[tokio::test]
    async fn probing_io_failures_allow_initial_fallback_without_authentication_downgrade(
    ) -> Result<()> {
        struct Broken {
            send: bool,
        }
        impl crate::Datagram for Broken {
            fn candidates(&self) -> std::io::Result<Vec<SocketAddr>> {
                Ok(vec![])
            }
            fn endpoint(&self, a: SocketAddr) -> Option<SocketAddr> {
                Some(a)
            }
            async fn send_to(&self, b: &[u8], _: SocketAddr) -> std::io::Result<usize> {
                if self.send {
                    Err(std::io::ErrorKind::PermissionDenied.into())
                } else {
                    Ok(b.len())
                }
            }
            async fn recv_from(&self, _: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
                if self.send {
                    std::future::pending().await
                } else {
                    Err(std::io::ErrorKind::ConnectionAborted.into())
                }
            }
        }
        let answer = Answer {
            ufrag: "host".into(),
            pwd: zeroize::Zeroizing::new("fixture-secret".into()),
            cert_hash: "0".repeat(64),
            cid: 1,
            candidates: vec![super::super::Candidate {
                addr: "127.0.0.1".into(),
                port: 9,
            }],
        };
        for send in [false, true] {
            let error = select_peer(&Broken { send }, "client", "client-secret", &answer)
                .await
                .unwrap_err();
            assert!(error.is::<crate::route::CandidateUnavailable>());
            assert!(error.to_string().contains(if send {
                "send failed"
            } else {
                "receive failed"
            }));
        }
        Ok(())
    }
    #[tokio::test]
    async fn candidate_failure_is_typed_before_any_dtls_session() -> Result<()> {
        let socket = local_socket()?;
        let blackhole = UdpSocket::bind("127.0.0.1:0").await?;
        let mut answer = Answer {
            ufrag: "host".into(),
            pwd: zeroize::Zeroizing::new("fixture-secret".into()),
            cert_hash: "0".repeat(64),
            cid: 1,
            candidates: vec![],
        };
        let error = select_peer(&socket, "client", "client-secret", &answer)
            .await
            .unwrap_err();
        assert!(error.is::<crate::route::CandidateUnavailable>());
        answer.candidates.push(super::super::Candidate {
            addr: "127.0.0.1".into(),
            port: blackhole.local_addr()?.port(),
        });
        let error = select_peer(&socket, "client", "client-secret", &answer)
            .await
            .unwrap_err();
        assert!(error.is::<crate::route::CandidateUnavailable>());
        assert!(error.to_string().contains("No authenticated STUN response"));
        Ok(())
    }
    #[tokio::test]
    async fn authenticated_stun_learns_a_peer_reflexive_nat_port() -> Result<()> {
        let socket = local_socket()?;
        let client = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), socket.local_addr()?.port());
        let unused = UdpSocket::bind("127.0.0.1:0").await?;
        let server = UdpSocket::bind("127.0.0.1:0").await?;
        let actual = server.local_addr()?;
        let answer = Answer {
            ufrag: "host".into(),
            pwd: zeroize::Zeroizing::new("host-fixture-secret".into()),
            cert_hash: "0".repeat(64),
            cid: 1,
            candidates: vec![super::super::Candidate {
                addr: "127.0.0.1".into(),
                port: unused.local_addr()?.port(),
            }],
        };
        let peer = async {
            let mut request = header(1, [7; 12]);
            attr(&mut request, 6, b"host:client");
            finish_stun(&mut request, "host-fixture-secret")?;
            server.send_to(&request, client).await?;
            let mut bytes = [0; 2048];
            loop {
                let (n, from) = server.recv_from(&mut bytes).await?;
                if bytes[..2] == [0, 1] {
                    assert_eq!(
                        check_stun(&bytes[..n], "client-fixture-secret")?,
                        Some(b"client:host".as_slice())
                    );
                    let id = bytes[8..20].try_into().unwrap();
                    server
                        .send_to(&reply_stun(id, from, "host-fixture-secret")?, from)
                        .await?;
                    break;
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        let (selected, ()) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::try_join!(
                select_peer(&socket, "client", "client-fixture-secret", &answer),
                peer
            )
        })
        .await??;
        assert_eq!(selected, dual_endpoint(actual));
        Ok(())
    }
}
