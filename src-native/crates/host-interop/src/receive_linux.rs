//! Documented Linux/Android SO_TIMESTAMPNS_NEW receive metadata. This is a
//! software socket timestamp, not NIC timing or evidence of network capacity.
use crate::ReceiveTime;
use std::{
    io,
    mem::{size_of, size_of_val},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    os::fd::AsRawFd,
    time::Instant,
};
use tokio::{io::Interest, net::UdpSocket};

// Linux UAPI asm/socket.h; libc does not export NEW on every Linux target.
#[cfg(any(target_arch = "sparc", target_arch = "sparc64"))]
const TIMESTAMP_NS_NEW: libc::c_int = 0x0042;
#[cfg(not(any(target_arch = "sparc", target_arch = "sparc64")))]
const TIMESTAMP_NS_NEW: libc::c_int = 64;

pub(crate) fn enable(socket: &UdpSocket) {
    let enabled: libc::c_int = 1;
    // SAFETY: live borrowed descriptor and initialized option value of the
    // declared size. Failure only disables metadata; the socket remains usable.
    unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            TIMESTAMP_NS_NEW,
            std::ptr::from_ref(&enabled).cast(),
            size_of_val(&enabled) as libc::socklen_t,
        );
    }
}

pub(crate) async fn receive(
    socket: &UdpSocket,
    data: &mut [u8],
) -> io::Result<(usize, SocketAddr, ReceiveTime)> {
    socket
        .async_io(Interest::READABLE, || {
            receive_ready(socket.as_raw_fd(), data)
        })
        .await
}

fn receive_ready(fd: libc::c_int, data: &mut [u8]) -> io::Result<(usize, SocketAddr, ReceiveTime)> {
    let mut control = [0usize; 16];
    // SAFETY: these C output structures permit an all-zero initial value.
    let mut address: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    let mut buffer = libc::iovec {
        iov_base: data.as_mut_ptr().cast(),
        iov_len: data.len(),
    };
    message.msg_name = std::ptr::from_mut(&mut address).cast();
    message.msg_namelen = size_of_val(&address) as libc::socklen_t;
    message.msg_iov = &mut buffer;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = size_of_val(&control);
    // SAFETY: writable, aligned buffers live for this nonblocking syscall.
    let len = unsafe { libc::recvmsg(fd, &mut message, 0) };
    let application = Instant::now();
    if len < 0 {
        return Err(io::Error::last_os_error());
    }
    if message.msg_flags & libc::MSG_TRUNC != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Truncated UDP datagram",
        ));
    }
    let peer = sender(&address, message.msg_namelen)?;
    let used = (message.msg_controllen as usize).min(size_of_val(&control));
    // SAFETY: initialized backing array; used is bounded by its allocated size.
    let ancillary = unsafe { std::slice::from_raw_parts(control.as_ptr().cast::<u8>(), used) };
    let kernel_ns = if message.msg_flags & libc::MSG_CTRUNC == 0 {
        timestamp(ancillary)
    } else {
        None
    };
    Ok((
        len as usize,
        peer,
        ReceiveTime {
            application,
            kernel_ns,
        },
    ))
}

fn sender(address: &libc::sockaddr_storage, length: libc::socklen_t) -> io::Result<SocketAddr> {
    match libc::c_int::from(address.ss_family) {
        libc::AF_INET if length as usize >= size_of::<libc::sockaddr_in>() => {
            // SAFETY: family/length checked; storage has sufficient alignment.
            let a = unsafe { *std::ptr::from_ref(address).cast::<libc::sockaddr_in>() };
            Ok((
                Ipv4Addr::from(a.sin_addr.s_addr.to_ne_bytes()),
                u16::from_be(a.sin_port),
            )
                .into())
        }
        libc::AF_INET6 if length as usize >= size_of::<libc::sockaddr_in6>() => {
            // SAFETY: family/length checked; storage has sufficient alignment.
            let a = unsafe { *std::ptr::from_ref(address).cast::<libc::sockaddr_in6>() };
            Ok(SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::from(a.sin6_addr.s6_addr),
                u16::from_be(a.sin6_port),
                u32::from_be(a.sin6_flowinfo),
                a.sin6_scope_id,
            )))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid UDP sender address",
        )),
    }
}

fn timestamp(mut bytes: &[u8]) -> Option<u64> {
    // CMSG_LEN(0) includes native header alignment on both Android ABIs.
    let header_len = unsafe { libc::CMSG_LEN(0) } as usize;
    while bytes.len() >= header_len {
        // SAFETY: the complete header is within bytes, which may be unaligned.
        let header = unsafe { bytes.as_ptr().cast::<libc::cmsghdr>().read_unaligned() };
        let len = header.cmsg_len as usize;
        if len < header_len || len > bytes.len() {
            return None;
        }
        if header.cmsg_level == libc::SOL_SOCKET && header.cmsg_type == TIMESTAMP_NS_NEW {
            let body = bytes
                .get(header_len..header_len + 16)
                .filter(|_| len >= header_len + 16)?;
            let seconds = i64::from_ne_bytes(body[..8].try_into().ok()?);
            let nanos = i64::from_ne_bytes(body[8..].try_into().ok()?);
            if seconds < 0 || !(0..1_000_000_000).contains(&nanos) {
                return None;
            }
            return (seconds as u64)
                .checked_mul(1_000_000_000)?
                .checked_add(nanos as u64);
        }
        let align = size_of::<usize>();
        let next = len.checked_add(align - 1)? & !(align - 1);
        bytes = bytes.get(next..)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(seconds: i64, nanos: i64) -> Vec<u8> {
        let mut words = [0usize; 8];
        let size = unsafe { libc::CMSG_LEN(16) } as usize;
        let header = libc::cmsghdr {
            cmsg_len: size as _,
            cmsg_level: libc::SOL_SOCKET,
            cmsg_type: TIMESTAMP_NS_NEW,
        };
        // SAFETY: initialized storage large enough for header and time64 payload.
        unsafe {
            words.as_mut_ptr().cast::<libc::cmsghdr>().write(header);
            let bytes = std::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), size);
            let start = libc::CMSG_LEN(0) as usize;
            bytes[start..start + 8].copy_from_slice(&seconds.to_ne_bytes());
            bytes[start + 8..start + 16].copy_from_slice(&nanos.to_ne_bytes());
            bytes.to_vec()
        }
    }

    #[test]
    fn time64_metadata_is_bounded_and_validated() {
        assert_eq!(
            timestamp(&control(2_200_000_000, 123)),
            Some(2_200_000_000_000_000_123)
        );
        for (s, n) in [(-1, 0), (0, -1), (0, 1_000_000_000), (i64::MAX, 0)] {
            assert_eq!(timestamp(&control(s, n)), None);
        }
        let bytes = control(123, 456);
        for n in 0..bytes.len() {
            assert_eq!(timestamp(&bytes[..n]), None);
        }
        let mut malformed = bytes.clone();
        malformed[..size_of::<usize>()].fill(0xff);
        assert_eq!(timestamp(&malformed), None);
        malformed[..size_of::<usize>()].fill(0);
        assert_eq!(timestamp(&malformed), None);

        let mut unrelated = control(1, 2);
        // SAFETY: complete header within initialized test storage; unaligned write.
        unsafe {
            let pointer = unrelated.as_mut_ptr().cast::<libc::cmsghdr>();
            let mut header = pointer.read_unaligned();
            header.cmsg_type = 0;
            pointer.write_unaligned(header);
        }
        assert_eq!(timestamp(&unrelated), None);
        let alignment = size_of::<usize>();
        unrelated.resize((unrelated.len() + alignment - 1) & !(alignment - 1), 0);
        unrelated.extend_from_slice(&bytes);
        assert_eq!(timestamp(&unrelated), Some(123_000_000_456));
    }

    #[tokio::test]
    async fn malformed_sender_and_socket_errors_do_not_create_metadata() -> io::Result<()> {
        // SAFETY: all-zero is a valid initialized sockaddr_storage.
        let mut address: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
        assert!(sender(&address, 0).is_err());
        address.ss_family = libc::AF_INET as _;
        assert!(sender(&address, 1).is_err());
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let mut bytes = [0; 1];
        assert_eq!(
            receive_ready(socket.as_raw_fd(), &mut bytes)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        socket.send_to(b"too long", socket.local_addr()?).await?;
        socket.readable().await?;
        assert_eq!(
            receive_ready(socket.as_raw_fd(), &mut bytes)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        Ok(())
    }

    #[tokio::test]
    async fn queued_udp_preserves_kernel_time_and_payload_on_both_families() -> io::Result<()> {
        for bind in ["127.0.0.1:0", "[::1]:0"] {
            let receiver = UdpSocket::bind(bind).await?;
            let sender = UdpSocket::bind(bind).await?;
            enable(&receiver);
            sender.send_to(b"one", receiver.local_addr()?).await?;
            receiver.readable().await?;
            // Delay the consumer after arrival, without changing packet timing.
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            let before = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let mut buffer = [0; 16];
            let (n, peer, time) = receive(&receiver, &mut buffer).await?;
            assert_eq!(&buffer[..n], b"one");
            assert_eq!(peer, sender.local_addr()?);
            assert!(
                u128::from(
                    time.kernel_ns
                        .expect("CI kernel supports SO_TIMESTAMPNS_NEW")
                ) <= before
            );
            let plain = UdpSocket::bind(bind).await?;
            sender.send_to(b"two", plain.local_addr()?).await?;
            let (n, _, time) = receive(&plain, &mut buffer).await?;
            assert_eq!(&buffer[..n], b"two");
            assert!(time.kernel_ns.is_none());
        }
        Ok(())
    }
}
