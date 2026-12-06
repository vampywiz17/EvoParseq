//! Datagram carrier boundary: TURN transports the same authenticated Phaze
//! packets. The embedding client owns allocation, permissions and renewal.
use std::{future::Future, io, net::SocketAddr, time::Instant};

/// Local receive metadata, never trusted as proof of routing or peer identity.
/// The optional Linux software timestamp uses realtime, not the peer's clock.
#[derive(Clone, Copy, Debug)]
pub struct ReceiveTime {
    pub(crate) application: Instant,
    pub(crate) kernel_ns: Option<u64>,
}
impl ReceiveTime {
    pub fn application(at: Instant) -> Self {
        Self {
            application: at,
            kernel_ns: None,
        }
    }
}

impl From<Instant> for ReceiveTime {
    fn from(at: Instant) -> Self {
        Self::application(at)
    }
}

pub(crate) fn enable_receive_time(socket: &tokio::net::UdpSocket) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    super::receive_linux::enable(socket);
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let _ = socket;
}

pub(crate) async fn receive_udp(
    socket: &tokio::net::UdpSocket,
    data: &mut [u8],
) -> io::Result<(usize, SocketAddr, ReceiveTime)> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        super::receive_linux::receive(socket, data).await
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let (n, peer) = socket.recv_from(data).await?;
        Ok((n, peer, ReceiveTime::application(Instant::now())))
    }
}

pub trait Datagram: Sync {
    fn candidates(&self) -> io::Result<Vec<SocketAddr>>;
    /// Ask the native host to send its short-TTL NAT-opening probe to the
    /// advertised address. Local-interface candidates do not need this.
    fn candidate_short_ttl(&self) -> bool {
        false
    }
    /// Canonical socket-family representation; None means unsupported family.
    fn endpoint(&self, address: SocketAddr) -> Option<SocketAddr>;
    fn send_to(
        &self,
        data: &[u8],
        peer: SocketAddr,
    ) -> impl Future<Output = io::Result<usize>> + Send;
    fn recv_from(
        &self,
        data: &mut [u8],
    ) -> impl Future<Output = io::Result<(usize, SocketAddr)>> + Send;

    /// Default for carriers without native timing support. RTT, authentication
    /// and liveness continue to use their separate monotonic application clock.
    fn recv_from_timed(
        &self,
        data: &mut [u8],
    ) -> impl Future<Output = io::Result<(usize, SocketAddr, ReceiveTime)>> + Send {
        async {
            let (n, peer) = self.recv_from(data).await?;
            Ok((n, peer, ReceiveTime::application(Instant::now())))
        }
    }
}

impl Datagram for tokio::net::UdpSocket {
    fn candidates(&self) -> io::Result<Vec<SocketAddr>> {
        super::transport::local_candidates(self.local_addr()?.port()).map_err(io::Error::other)
    }
    fn endpoint(&self, address: SocketAddr) -> Option<SocketAddr> {
        Some(super::transport::dual_endpoint(address))
    }
    async fn send_to(&self, data: &[u8], peer: SocketAddr) -> io::Result<usize> {
        self.send_to(data, peer).await
    }
    async fn recv_from(&self, data: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        self.recv_from(data).await
    }
    async fn recv_from_timed(
        &self,
        data: &mut [u8],
    ) -> io::Result<(usize, SocketAddr, ReceiveTime)> {
        receive_udp(self, data).await
    }
}
