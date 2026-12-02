//! IOCP deadline adapter, adapted from MIT lowlat da1c774.
//! Uses documented native wait-completion APIs, with the old timeout fallback.

use core::ffi::c_void;
use std::sync::{Once, OnceLock};
use std::time::Instant;

use lowlat_common::dynlib::Library;
use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_ALL, GetLastError, HANDLE, NTSTATUS, STATUS_CANCELLED, STATUS_PENDING,
    STATUS_SUCCESS,
};
use windows_sys::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, SetWaitableTimer,
    TIMER_ALL_ACCESS,
};

use super::KEY_DEADLINE;
use crate::wait::Wait;

/// How far past the deadline the port's own timeout is set while the timer
/// is armed: two of the system's default ticks, since that timeout may end a
/// tick early. It ends the wait only if the timer's entry never comes.
const BACKSTOP_MS: u32 = 32;

type Create = unsafe extern "system" fn(*mut HANDLE, u32, *const c_void) -> NTSTATUS;
type Associate = unsafe extern "system" fn(
    HANDLE,
    HANDLE,
    HANDLE,
    *const c_void,
    *const c_void,
    NTSTATUS,
    usize,
    *mut u8,
) -> NTSTATUS;
type Cancel = unsafe extern "system" fn(HANDLE, u8) -> NTSTATUS;

/// The packet's three calls, and the library they came from, kept together.
struct Api {
    create: Create,
    associate: Associate,
    cancel: Cancel,
    _library: Library,
}

/// The calls, resolved once per process, or `None` where any is missing.
fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        let library = Library::open_system(c"ntdll.dll")?;
        // SAFETY: each type is the call's signature and calling convention as
        // the native layer defines it, and each pointer is kept beside the
        // library it came from.
        unsafe {
            Some(Api {
                create: library.symbol(c"NtCreateWaitCompletionPacket")?,
                associate: library.symbol(c"NtAssociateWaitCompletionPacket")?,
                cancel: library.symbol(c"NtCancelWaitCompletionPacket")?,
                _library: library,
            })
        }
    })
    .as_ref()
}

/// A call that failed, and what it said.
type Failed = (&'static str, i32);

/// What arming left the wait to do.
enum Armed {
    /// The entry will come when the timer fires.
    Tied,
    /// The timer had fired by the time it was tied: its entry is on the port.
    Due,
    /// The entry before could not be taken back and is on its way.
    Unsettled,
}

/// The timer, its packet, and whether the packet's entry is still to be seen.
struct Timer {
    api: &'static Api,
    timer: HANDLE,
    packet: HANDLE,
    /// The packet is tied to the timer: its entry is still to come, or sits
    /// on the port unseen.
    tied: bool,
    /// No sooner than this does the timer fire. Past it, the entry may be on
    /// the port.
    due: Instant,
}

impl Timer {
    fn new() -> Option<Self> {
        let api = api()?;
        // SAFETY: an unnamed timer with default security, ours alone.
        let timer = unsafe {
            CreateWaitableTimerExW(
                core::ptr::null(),
                core::ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        };
        if timer.is_null() {
            return None;
        }
        let mut packet: HANDLE = core::ptr::null_mut();
        // SAFETY: writes one handle; no attributes are named.
        let status = unsafe { (api.create)(&raw mut packet, GENERIC_ALL, core::ptr::null()) };
        if status != STATUS_SUCCESS || packet.is_null() {
            // SAFETY: the timer made above, closed once.
            unsafe { CloseHandle(timer) };
            return None;
        }
        Some(Self {
            api,
            timer,
            packet,
            tied: false,
            due: Instant::now(),
        })
    }

    /// Set the timer `timeout_ms` from now and see it tied to `port`.
    fn arm(&mut self, port: HANDLE, wait: Wait) -> Result<Armed, Failed> {
        let now = Instant::now();
        if self.tied && now >= self.due {
            // SAFETY: our own packet; the flag takes back an entry already
            // queued, as well as a tie not yet fired.
            match unsafe { (self.api.cancel)(self.packet, 1) } {
                // Taken back, or nothing was tied after all.
                STATUS_SUCCESS | STATUS_CANCELLED => self.tied = false,
                // Being queued as we asked: it arrives, and this wait takes
                // the port's own timeout.
                STATUS_PENDING => return Ok(Armed::Unsettled),
                status => return Err(("cancel", status)),
            }
        }
        let due = wait.relative_ticks();
        // SAFETY: our own timer, a due time that outlives the call, and no
        // completion routine.
        let set =
            unsafe { SetWaitableTimer(self.timer, &raw const due, 0, None, core::ptr::null(), 0) };
        if set == 0 {
            // SAFETY: reads the calling thread's last error.
            let code = unsafe { GetLastError() };
            return Err(("set", i32::try_from(code).unwrap_or(i32::MAX)));
        }
        // Read before the set, so the timer is never due sooner than this.
        self.due = now + wait.duration();
        if self.tied {
            // The tie follows the timer to its new time.
            return Ok(Armed::Tied);
        }
        let mut fired: u8 = 0;
        // SAFETY: our own packet and timer, the loop's port, and one byte to
        // write; the key is a number, never dereferenced.
        let status = unsafe {
            (self.api.associate)(
                self.packet,
                port,
                self.timer,
                core::ptr::without_provenance(KEY_DEADLINE),
                core::ptr::null(),
                STATUS_SUCCESS,
                0,
                &raw mut fired,
            )
        };
        if status != STATUS_SUCCESS {
            return Err(("tie", status));
        }
        // Fired already or not, the entry is queued once: now, or when it does.
        self.tied = true;
        Ok(if fired == 0 { Armed::Tied } else { Armed::Due })
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        // SAFETY: our own packet and timer, each closed once; the cancel
        // takes back an entry the loop will not be there to see.
        unsafe {
            if self.tied {
                (self.api.cancel)(self.packet, 1);
            }
            CloseHandle(self.packet);
            CloseHandle(self.timer);
        }
    }
}

/// The loop's deadline, armed by each wait that blocks.
///
/// Dropped before the port it ties its timer to.
pub(super) struct Deadline {
    /// `None` where the system has no such timer or no way to tie one to a
    /// port: the port's own timeout then. Boxed, once at setup, so the loop's
    /// storage is no larger for it than a pointer.
    timer: Option<Box<Timer>>,
}

impl core::fmt::Debug for Deadline {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Deadline")
            .field("timed", &self.timer.is_some())
            .field("tied", &self.timer.as_ref().is_some_and(|timer| timer.tied))
            .finish()
    }
}

// SAFETY: the timer and the packet are process-wide kernel objects, not
// thread-affine, and they are used only by the thread that runs the loop.
unsafe impl Send for Deadline {}

impl Deadline {
    /// Never fails: without the timer the port's own timeout stands, said
    /// once per process.
    pub(super) fn new() -> Self {
        let timer = Timer::new().map(Box::new);
        if timer.is_none() {
            static SAID: Once = Once::new();
            SAID.call_once(|| {
                lowlat_common::log_warn!(
                    "net: no high-resolution timer for the loop, its waits end on the system tick"
                );
            });
        }
        Self { timer }
    }

    /// Arm the deadline `timeout_ms` from now on `port`, and say how long the
    /// port's own wait may then run, in its milliseconds.
    ///
    /// Never shorter than the loop's shortest wait. With the timer armed the
    /// port's timeout is a backstop past the deadline; without it, it is the
    /// deadline, rounded up to the port's unit.
    pub(super) fn arm(&mut self, port: HANDLE, wait: Wait) -> u32 {
        let whole = wait.millis();
        let Some(timer) = self.timer.as_mut() else {
            return whole;
        };
        match timer.arm(port, wait) {
            Ok(Armed::Tied) => whole.saturating_add(BACKSTOP_MS),
            Ok(Armed::Due) => 0,
            Ok(Armed::Unsettled) => whole,
            Err((call, code)) => {
                // Nothing a session should end over: the port's own timeout
                // takes over for the rest of this loop's life.
                lowlat_common::log_warn!(
                    "net: the loop's timer failed, call={} code={:#x}; its waits end on the system tick",
                    call,
                    code
                );
                self.timer = None;
                whole
            }
        }
    }

    /// The deadline's entry came off the port: the packet is free to be tied
    /// again.
    pub(super) fn fired(&mut self) {
        if let Some(timer) = self.timer.as_mut() {
            timer.tied = false;
        }
    }

    /// Whether the deadline is a timer here, rather than the port's timeout.
    #[cfg(test)]
    pub(super) fn timed(&self) -> bool {
        self.timer.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::GetHandleInformation;
    use windows_sys::Win32::System::IO::{GetQueuedCompletionStatusEx, OVERLAPPED_ENTRY};

    fn take(wake: &super::super::wake::Wake) -> OVERLAPPED_ENTRY {
        let mut entry = OVERLAPPED_ENTRY::default();
        let mut count = 0;
        // SAFETY: this test owns the port; one initialized output entry/count.
        assert_ne!(
            unsafe { GetQueuedCompletionStatusEx(wake.port(), &mut entry, 1, &mut count, 2000, 0) },
            0
        );
        assert_eq!(count, 1);
        assert_eq!(entry.lpCompletionKey, KEY_DEADLINE);
        entry
    }

    #[test]
    fn native_timer_rearms_delivers_only_a_deadline_and_releases_both_handles() {
        let wake = super::super::wake::Wake::new().unwrap();
        let mut deadline = Deadline::new();
        assert!(
            deadline.timed(),
            "supported Windows CI must exercise the native path"
        );
        let timer = deadline.timer.as_ref().unwrap().timer;
        let packet = deadline.timer.as_ref().unwrap().packet;
        let mut flags = 0;
        assert_ne!(unsafe { GetHandleInformation(timer, &mut flags) }, 0);
        assert_ne!(unsafe { GetHandleInformation(packet, &mut flags) }, 0);
        assert_eq!(
            deadline.arm(wake.port(), Wait::stream(Duration::from_millis(20))),
            52
        );
        assert_eq!(
            deadline.arm(wake.port(), Wait::stream(Duration::from_millis(40))),
            72
        );
        take(&wake);
        deadline.fired();
        assert!(!deadline.timer.as_ref().unwrap().tied);
        assert_eq!(
            deadline.arm(wake.port(), Wait::stream(Duration::from_millis(2))),
            34
        );
        take(&wake);
        deadline.fired();
        drop(deadline);
        assert_eq!(unsafe { GetHandleInformation(timer, &mut flags) }, 0);
        assert_eq!(unsafe { GetHandleInformation(packet, &mut flags) }, 0);
    }

    #[test]
    fn a_failed_native_tie_retires_the_timer_and_retains_the_original_timeout() {
        let mut deadline = Deadline::new();
        assert!(deadline.timed());
        assert_eq!(
            deadline.arm(
                core::ptr::null_mut(),
                Wait::stream(Duration::from_micros(1500))
            ),
            2
        );
        assert!(!deadline.timed());
        deadline.fired();
        assert_eq!(
            deadline.arm(core::ptr::null_mut(), Wait::stream(Duration::ZERO)),
            0
        );
        assert_eq!(deadline.arm(core::ptr::null_mut(), Wait::udp(30.25)), 31);
    }

    #[test]
    fn cancelling_an_expired_tie_or_dropping_an_armed_timer_never_leaves_a_data_completion() {
        let wake = super::super::wake::Wake::new().unwrap();
        for expired in [false, true] {
            let mut deadline = Deadline::new();
            deadline.arm(wake.port(), Wait::stream(Duration::from_millis(2)));
            if expired {
                std::thread::sleep(Duration::from_millis(10));
            }
            // Expired entries are cancelled before reusing the packet; the
            // documented pending-cancel race instead keeps the old wait path.
            let wait = deadline.arm(wake.port(), Wait::stream(Duration::from_millis(2)));
            assert!(wait <= 34);
            take(&wake);
            deadline.fired();
            deadline.arm(wake.port(), Wait::stream(Duration::from_secs(1)));
            drop(deadline);
        }
        let mut entry = OVERLAPPED_ENTRY::default();
        let mut count = 0;
        assert_eq!(
            unsafe { GetQueuedCompletionStatusEx(wake.port(), &mut entry, 1, &mut count, 0, 0) },
            0
        );
    }
}
