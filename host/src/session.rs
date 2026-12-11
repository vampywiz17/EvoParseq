//! Experimental video-only session, separate from all existing client sessions.
use crate::{
    config::Video,
    protocol::{Assembly, Channel, Header, MAX_FRAME},
    recovery::Pacer,
    route::{Attempt, Failure, Mode, Plan},
    signaling::{session_id, Body, Mailbox, Signal},
    transport::{Endpoint, Turn, Unreachable},
};
use anyhow::{anyhow, bail, ensure, Result};
use dtls::conn::DTLSConn;
use nostr::prelude::*;
use serde::Deserialize;
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub identity: PathBuf,
    pub peer: String,
    pub relays: Vec<String>,
    #[serde(default)]
    pub video: Video,
    /// automatic, direct, or relay. Only affects this experimental application.
    pub route: String,
}
impl Settings {
    pub fn read(path: &Path) -> Result<Self> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(16 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 16 * 1024, "settings file too large");
        let settings: Self = serde_json::from_slice(&bytes)?;
        settings.video.validate()?;
        settings.mode()?;
        PublicKey::from_hex(&settings.peer)?;
        ensure!(
            (2..=4).contains(&settings.relays.len()),
            "configure two to four Nostr relays"
        );
        Ok(settings)
    }
    fn mode(&self) -> Result<Mode> {
        match self.route.as_str() {
            "automatic" => Ok(Mode::Automatic),
            "direct" => Ok(Mode::DirectOnly),
            "relay" => Ok(Mode::RelayOnly),
            "turn-udp" => Ok(Mode::TurnUdpOnly),
            "turn-tcp" => Ok(Mode::TurnTcpOnly),
            "turn-tls" => Ok(Mode::TurnTlsOnly),
            _ => bail!("unknown route mode"),
        }
    }
    async fn mailbox(&self) -> Result<Mailbox> {
        Mailbox::connect(
            crate::identity::load(&self.identity)?,
            PublicKey::from_hex(&self.peer)?,
            &self.relays,
        )
        .await
    }
}
fn route_id(attempt: Attempt) -> u8 {
    match attempt {
        Attempt::Direct => 0,
        Attempt::TurnUdp => 1,
        Attempt::TurnTcp => 2,
        Attempt::TurnTls => 3,
    }
}
fn route(value: u8) -> Result<Attempt> {
    match value {
        0 => Ok(Attempt::Direct),
        1 => Ok(Attempt::TurnUdp),
        2 => Ok(Attempt::TurnTcp),
        3 => Ok(Attempt::TurnTls),
        _ => bail!("unknown route"),
    }
}

/// Each attempt has fresh ICE credentials, certificate and session id. No live
/// route switching and no fallback on Nostr or DTLS authentication failure.
pub async fn receive(settings: &Settings, output: &Path) -> Result<()> {
    // create_new prevents overwriting an existing recording. Recording is a
    // deliberate diagnostic command, not the eventual product client GUI.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;
    let mut mailbox = settings.mailbox().await?;
    let mut plan = Plan::new(settings.mode()?, true)?;
    while let Some(attempt) = plan.current() {
        let id = session_id()?;
        mailbox
            .send(&Signal::new(
                id.clone(),
                Body::Connect {
                    route: route_id(attempt),
                    video: settings.video,
                },
            )?)
            .await?;
        let offer = mailbox.receive(Some(&id)).await?;
        if matches!(offer.body, Body::Unavailable) {
            plan.failed(Failure::Unreachable);
            continue;
        }
        let Body::Offer { description, turn } = offer.body else {
            bail!("host rejected the connection attempt");
        };
        let endpoint = Endpoint::new(attempt, turn.as_ref(), false).await?;
        let result=async {
            mailbox.send(&Signal::new(id.clone(),Body::Answer {description:endpoint.description().await?})?).await?;
            let connection=endpoint.establish(&description,true).await?;
            let datagram=crate::negotiation::Hello::implemented().negotiate(&crate::negotiation::Hello::decode(&description.hello)?,crate::negotiation::H264)?.max_datagram;
            plan.selected(attempt)?;
            println!("Authenticated EvoParseq H.264; route={}",endpoint.selected_route().unwrap_or("Unknown"));
            let result=tokio::select! { result=receive_video(&connection,&mut file,datagram)=>result, result=tokio::signal::ctrl_c()=>result.map_err(Into::into) };
            let _=connection.close().await;result
        }.await;
        endpoint.close().await;
        match result {
            Err(error) if error.is::<Unreachable>() => {
                plan.failed(Failure::Unreachable);
            }
            other => return other,
        }
    }
    bail!("no permitted route established an authenticated session")
}
pub async fn serve(settings: &Settings) -> Result<()> {
    let mut mailbox = settings.mailbox().await?;
    let mode = settings.mode()?;
    loop {
        let request = tokio::select! {result=mailbox.receive(None)=>result?,_=tokio::signal::ctrl_c()=>return Ok(())};
        let Body::Connect {
            route: requested,
            video,
        } = request.body
        else {
            continue;
        };
        let attempt = route(requested)?;
        if video.width > settings.video.width
            || video.height > settings.video.height
            || video.fps > settings.video.fps
            || video.bitrate > settings.video.bitrate
        {
            mailbox
                .send(&Signal::new(request.session, Body::Reject)?)
                .await?;
            continue;
        }
        if !Plan::new(mode, true)?.allows(attempt) {
            mailbox
                .send(&Signal::new(request.session, Body::Reject)?)
                .await?;
            continue;
        }
        let turn = if attempt == Attempt::Direct {
            None
        } else {
            match Turn::from_environment() {
                Ok(turn) => Some(turn),
                Err(_) => {
                    mailbox
                        .send(&Signal::new(request.session, Body::Reject)?)
                        .await?;
                    continue;
                }
            }
        };
        let endpoint = Endpoint::new(attempt, turn.as_ref(), false).await?;
        let result=async {
            let description=match endpoint.description().await {
                Ok(description)=>description,
                Err(error) if error.is::<Unreachable>()=>{
                    mailbox.send(&Signal::new(request.session.clone(),Body::Unavailable)?).await?;
                    return Err(error);
                }
                Err(error)=>return Err(error),
            };
            mailbox.send(&Signal::new(request.session.clone(),Body::Offer {description,turn})?).await?;
            let answer=mailbox.receive(Some(&request.session)).await?;
            let Body::Answer {description}=answer.body else {bail!("expected authenticated answer");};
            let connection=endpoint.establish(&description,false).await?;
            let datagram=crate::negotiation::Hello::implemented().negotiate(&crate::negotiation::Hello::decode(&description.hello)?,crate::negotiation::H264)?.max_datagram;
            println!("Authenticated EvoParseq H.264; route={}; carrier={attempt:?}",endpoint.selected_route().unwrap_or("Unknown"));
            let result=tokio::select! {result=send_video(&connection,video,datagram)=>result,result=tokio::signal::ctrl_c()=>result.map_err(Into::into)};
            let _=connection.close().await;result
        }.await;
        endpoint.close().await;
        match result {
            Err(error) if error.is::<Unreachable>() => continue,
            other => return other,
        }
    }
}

struct Worker {
    stop: Arc<AtomicBool>,
    force: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
fn capture(video: Video) -> (Worker, tokio::sync::mpsc::Receiver<Result<Vec<u8>>>) {
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let stop = Arc::new(AtomicBool::new(false));
    let force = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let worker_force = force.clone();
    let thread = std::thread::spawn(move || {
        let result = (|| -> Result<()> {
            let mut capture = crate::windows::Capture::open(video)?;
            while !worker_stop.load(Ordering::Relaxed) {
                if worker_force.swap(false, Ordering::Relaxed) {
                    capture.request_keyframe()?;
                }
                let Some(bytes) = capture.poll_access_unit()? else {
                    continue;
                };
                if tx.blocking_send(Ok(bytes)).is_err() {
                    break;
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            let _ = tx.blocking_send(Err(error));
        }
    });
    (
        Worker {
            stop,
            force,
            thread: Some(thread),
        },
        rx,
    )
}
async fn send_video(connection: &DTLSConn, video: Video, datagram: u16) -> Result<()> {
    let (worker, mut frames) = capture(video);
    let start = Instant::now();
    let mut sequence = 0u32;
    let mut frame = 0u32;
    let mut packet = Vec::with_capacity(1100);
    // Initial operator bitrate + bounded encapsulation allowance. Adaptive
    // bandwidth estimation is not claimed by this first bring-up implementation.
    let mut pacer = Pacer::new(u64::from(video.bitrate).saturating_mul(12) / 10)?;
    let mut feedback = [0u8; 1100];
    let payload_limit = usize::from(datagram) - crate::protocol::HEADER;
    let result=async {
        loop {
            tokio::select! {
                next=frames.recv()=>{
                    let bytes=next.ok_or_else(||anyhow!("capture worker stopped"))??;
                    let keyframe=crate::h264::idr(&bytes)?;
                    let parts=bytes.len().div_ceil(payload_limit);ensure!(bytes.len()<=MAX_FRAME && parts<=crate::protocol::MAX_PARTS,"encoded frame exceeds negotiated fragment budget");
                    let timestamp_us=start.elapsed().as_micros().min(u64::MAX as u128) as u64;
                    for (part,payload) in bytes.chunks(payload_limit).enumerate() {
                        Header {channel:Channel::Video,keyframe,sequence,frame,part:part as u16,parts:parts as u16,timestamp_us,generation:0}.encode(payload,&mut packet)?;
                        let at=pacer.schedule(start.elapsed().as_micros().min(u64::MAX as u128) as u64,packet.len()+64)?;
                        tokio::time::sleep_until(tokio::time::Instant::from_std(start+Duration::from_micros(at))).await;
                        connection.write(&packet,Some(Duration::from_secs(2))).await?;sequence=sequence.wrapping_add(1);
                    }
                    frame=frame.wrapping_add(1);
                }
                received=connection.read(&mut feedback,None)=>{
                    let length=received?;let (header,payload)=Header::decode(&feedback[..length])?;
                    ensure!(header.channel==Channel::Feedback && payload==[1],"unexpected session feedback");
                    worker.force.store(true,Ordering::Relaxed);
                }
            }
        }
    }.await;
    // Drop receiver before joining, releasing a worker blocked on its one-slot
    // channel. Worker Drop alone cannot safely unblock a blocking_send.
    drop(frames);
    drop(worker);
    result
}
async fn receive_video(
    connection: &DTLSConn,
    file: &mut std::fs::File,
    datagram: u16,
) -> Result<()> {
    let start = Instant::now();
    let mut assembly = Assembly::new(100_000)?;
    let mut packet = [0u8; 1100];
    let mut feedback = Vec::with_capacity(33);
    let mut sequence = 0u32;
    let mut last_request = Instant::now() - Duration::from_secs(1);
    loop {
        let length = connection.read(&mut packet, None).await?;
        ensure!(
            length <= usize::from(datagram),
            "peer exceeded negotiated datagram limit"
        );
        let (header, payload) = Header::decode(&packet[..length])?;
        if let Some(frame) = assembly.push(
            header,
            payload,
            start.elapsed().as_micros().min(u64::MAX as u128) as u64,
        )? {
            file.write_all(&frame)?;
        }
        if assembly.needs_keyframe() && last_request.elapsed() >= Duration::from_millis(100) {
            Header {
                channel: Channel::Feedback,
                keyframe: false,
                sequence,
                frame: 0,
                part: 0,
                parts: 1,
                timestamp_us: 0,
                generation: 0,
            }
            .encode(&[1], &mut feedback)?;
            connection
                .write(&feedback, Some(Duration::from_secs(2)))
                .await?;
            sequence = sequence.wrapping_add(1);
            last_request = Instant::now();
        }
    }
}
