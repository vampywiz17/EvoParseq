# Lowlat native wait precision

Only the optional lowlat adapter changes. WebRTC and Phaze transports, BUD
ACK/NACK/retransmission intervals, route selection and TURN write deadlines are
unchanged. The UDP shell retains its one-millisecond minimum; immediate stream
probes stay immediate. No thread, spinning loop or periodic tick is added.

Shared Rust converts the requested wait to precise durations and rounds up only
at an API boundary that needs coarser units. Windows uses a high-resolution
waitable timer associated with the existing IOCP. A distinct completion key (4,
separate from TCP key 3) carries no pointer or application wake. Unsupported or
failed timer setup retains the original IOCP timeout. Timers/packets retire
before their owning completion port. No process-wide timer-resolution or power
throttling setting is changed.

Linux and Android reuse one Rust ppoll adapter over the existing socket/eventfd
set. ENOSYS permanently retains poll for that instance; other errors and EINTR
keep the existing UDP/stream handling. A timespec requests finer precision; it
does not guarantee real-time scheduling or a performance improvement.

CI executes the shared unit tests and real native readiness/timer/fallback and
handle-lifetime tests on Linux and Windows, with measured Sonar coverage. The
normal Android build compiles the same Linux adapter. Live Android scheduling
and device power behavior require validation on the TV; no emulator result
establishes that behavior. Compare requested versus elapsed waits externally in
isolated fixtures, along with wake count and CPU use, before claiming a benefit.

Windows timer adapter derives from MIT lowlat da1c774766a2ed7d7e2605faefbd3181c2af91b0;
original copyright/license remain in the vendored package. Application-owned
shared units, Linux/Android ppoll and the existing TCP integration remain local.

Supported API references:
- https://learn.microsoft.com/en-us/windows/win32/devnotes/ntcreatewaitcompletionpacket
- https://learn.microsoft.com/en-us/windows/win32/devnotes/ntassociatewaitcompletionpacket
- https://learn.microsoft.com/en-us/windows/win32/devnotes/ntcancelwaitcompletionpacket
- https://android.googlesource.com/platform/bionic/+/main/libc/include/poll.h
- https://man7.org/linux/man-pages/man2/poll.2.html
