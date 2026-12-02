//! One existing poll set, with a precise relative timeout. Also built on Android.
use crate::wait::Wait;

#[derive(Debug)]
pub(super) struct Poll {
    precise: bool,
}
impl Default for Poll {
    fn default() -> Self {
        Self { precise: true }
    }
}
impl Poll {
    pub(super) fn wait(&mut self, fds: &mut [libc::pollfd], wait: Wait) -> i32 {
        if self.precise {
            let duration = wait.duration();
            let timeout = libc::timespec {
                tv_sec: duration.as_secs().try_into().unwrap_or(libc::time_t::MAX),
                // Duration guarantees < 1e9: exactly representable in both
                // Android ARMv7's i32 c_long and 64-bit Linux/Android's i64.
                tv_nsec: duration.subsec_nanos() as libc::c_long,
            };
            // SAFETY: initialized writable descriptors, matching count, a live
            // timespec, and no signal-mask change. No extra fd/thread/timer.
            let result = unsafe {
                libc::ppoll(
                    fds.as_mut_ptr(),
                    fds.len() as libc::nfds_t,
                    &timeout,
                    std::ptr::null(),
                )
            };
            if result >= 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ENOSYS) {
                return result;
            }
            self.precise = false;
        }
        let millis = wait.millis().min(i32::MAX as u32) as i32;
        // SAFETY: same poll set, retained millisecond fallback. Error/EINTR
        // handling remains the caller's existing UDP/stream policy.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, millis) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, os::fd::AsRawFd, os::unix::net::UnixStream, time::Duration};
    #[test]
    fn precise_and_fallback_waits_keep_socket_and_wake_readiness_and_immediate_probes() {
        for precise in [false, true] {
            let mut poll = Poll { precise };
            let (socket, mut peer) = UnixStream::pair().unwrap();
            let (wake, mut notify) = UnixStream::pair().unwrap();
            let mut fds = [
                libc::pollfd {
                    fd: socket.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: wake.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            assert_eq!(poll.wait(&mut fds, Wait::stream(Duration::ZERO)), 0);
            assert_eq!(poll.wait(&mut fds, Wait::udp(1.25)), 0);
            peer.write_all(&[1]).unwrap();
            notify.write_all(&[2]).unwrap();
            assert_eq!(poll.wait(&mut fds, Wait::udp(100.)), 2);
            assert_ne!(fds[0].revents & libc::POLLIN, 0);
            assert_ne!(fds[1].revents & libc::POLLIN, 0);
            drop(peer);
            assert!(poll.wait(&mut fds, Wait::udp(1.)) > 0);
            assert_ne!(fds[0].revents & libc::POLLHUP, 0);
        }
    }
}
