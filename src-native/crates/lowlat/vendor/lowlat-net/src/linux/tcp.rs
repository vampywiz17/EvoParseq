//! Nonblocking TCP and the existing eventfd wake, in one native poll wait.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd};
use std::time::Duration;

use super::socket::to_storage;
use super::wake::{Wake, WakeHandle};
use crate::tcp::{Ready, normalize};

#[derive(Debug)]
pub(crate) struct Tcp {
    socket: TcpStream,
    wake: Wake,
    write_progress: bool,
    wait: super::wait::Poll,
}

impl Tcp {
    pub(crate) fn qos(&self, requested: bool) -> evoparseq_socket_qos::Flow {
        evoparseq_socket_qos::Flow::new(&self.socket, requested, "BUD")
    }

    pub(crate) fn start(server: SocketAddr) -> io::Result<Self> {
        // SAFETY: constant stream type/flags; successful ownership is immediately
        // transferred to TcpStream, including every subsequent error path.
        let raw = unsafe {
            libc::socket(
                libc::AF_INET6,
                libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                libc::IPPROTO_TCP,
            )
        };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a fresh descriptor owned once by this object.
        let socket = unsafe { TcpStream::from_raw_fd(raw) };
        let dual_stack: libc::c_int = 0;
        // SAFETY: a live socket and a correctly sized integer option.
        if unsafe {
            libc::setsockopt(
                raw,
                libc::IPPROTO_IPV6,
                libc::IPV6_V6ONLY,
                core::ptr::addr_of!(dual_stack).cast(),
                super::socket::socklen(core::mem::size_of_val(&dual_stack)),
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        let (addr, len) = to_storage(server);
        // SAFETY: the native address remains live for the nonblocking call;
        // connect captures it before returning.
        if unsafe { libc::connect(raw, core::ptr::addr_of!(addr).cast(), len) } < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EINPROGRESS) {
                return Err(error);
            }
        }
        Ok(Self {
            socket,
            wake: Wake::new()?,
            write_progress: false,
            wait: super::wait::Poll::default(),
        })
    }

    pub(crate) fn notify_handle(&self) -> io::Result<WakeHandle> {
        self.wake.handle()
    }

    pub(crate) fn poll(&mut self, timeout: Duration, write: bool) -> io::Result<Ready> {
        let mut fds = [
            libc::pollfd {
                fd: self.socket.as_raw_fd(),
                events: libc::POLLIN | if write { libc::POLLOUT } else { 0 },
                revents: 0,
            },
            libc::pollfd {
                fd: self.wake.raw(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let count = self.wait.wait(&mut fds, crate::wait::Wait::stream(timeout));
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        let [socket, wake] = fds;
        if wake.revents != 0 {
            // The outer Notify retains the application token. Consume only the
            // kernel wake here, so setup cannot swallow later cancellation.
            self.wake.take()?;
        }
        Ok(Ready {
            readable: socket.revents & (libc::POLLIN | libc::POLLHUP) != 0,
            writable: socket.revents & libc::POLLOUT != 0,
            error: socket.revents & (libc::POLLERR | libc::POLLNVAL) != 0,
        })
    }

    pub(crate) fn take_error(&self) -> io::Result<Option<io::Error>> {
        self.socket.take_error()
    }
    pub(crate) fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.socket.peer_addr().map(normalize)
    }
    pub(crate) fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr().map(normalize)
    }
    pub(crate) fn set_nodelay(&self, enabled: bool) -> io::Result<()> {
        self.socket.set_nodelay(enabled)
    }
    #[cfg(test)]
    pub(crate) fn nodelay(&self) -> io::Result<bool> {
        self.socket.nodelay()
    }
    pub(crate) fn pending_write(&self) -> bool {
        false
    }
    pub(crate) fn take_write_progress(&mut self) -> bool {
        core::mem::take(&mut self.write_progress)
    }
}

impl Read for Tcp {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.socket.read(bytes)
    }
}
impl Write for Tcp {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.socket.write(bytes)?;
        self.write_progress |= count != 0;
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
