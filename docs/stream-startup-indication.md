# Stream startup indication

Windows, Linux (including additional display windows) and Android TV show the
existing EvoParseq logo in the centre while waiting for initial video. Shared
Rust controls the wording, 96-unit logo size, 4-second rotation, subtle 3-second
pulse and 15 ms requested animation interval (approximately 60 FPS; actual cadence follows OS scheduling). Platform adapters only draw the brand asset.
No decoder surface is read, copied or post-processed for this UI.

Startup ends permanently for that window on Windows' successful Present,
Linux's first queued frame paint, or Android's output release to the codec
Surface. These are each adapter's available evidence, not verified physical
scanout. Renegotiation or a later video interruption must
not restart the startup animation. Existing error/end/cancel paths remove it.
Each new session/window has its own startup state and deadline.

After 120 seconds without initial video the logo becomes stationary and the
shared text explicitly says that video has not started and the connection may
be stalled. Animation wakeups stop. This is a bounded presentation watchdog, not
proof of a network failure: it neither cancels a valid connection nor alters
signaling, direct/relay policy, retries or transport timers. A late first picture
still removes it. Native error UI and Disconnect/window-close remain available.
The deadline is absolute; repeated status messages do not reset it.

Windows uses documented GDI+ high-quality bicubic interpolation, subpixel geometry,
and a private 256 px embedded icon for its local startup logo (no LR_SHARED cache
size substitution). The HICON and decoded image are owned together; both are
retained once, released after initial video, and graphics shutdown is paired with
the existing UI thread/message loop. The preferred mode suppresses the GDI+
notification thread and uses its documented hook on that existing loop. If the
process already uses the normal GDI+ notification mode (or the hook fails), it
releases that initialization lease and retries the supported normal Windows
mode, which may use GDI+'s own native notification helper. There is no new animation
worker or global timer-resolution change. The adapter falls back to a static
DrawIconEx if rotated drawing is unavailable. Temporary GDI objects are restored
and released. Linux uses egui's image transform; Android consumes Rust's pose via
the existing status polling loop (50 ms during animated startup, 500 ms
otherwise), with no separate animation worker or indefinite Compose animation.

Regression coverage exercises motion/geometry, exact deadline and long waits,
late success, cancellation, terminal latching, independent restart, native UI
timer shutdown and offline logo raster rendering. The raster fixture reads only
its synthetic GDI logo canvas, never live video. Linux also checks first-picture
latching and cancellation without a GPU or account.

Live checks:

1. Connect directly: centred slow rotation/pulse, then immediate removal when
   video starts. Resize the waiting window and check centring.
2. Automatic Phaze with unavailable direct UDP and usable configured TURN:
   indication remains during initial route selection and disappears on video.
3. Invalid/unavailable host or relay: existing error/disconnect UI ends animation.
4. Delay video beyond two minutes: stationary logo and explicit stalled message;
   retry/close works, and a late first picture removes the message.
5. Disconnect before video; reconnect; create a secondary display. Each new
   window starts independently. A later interruption after video must not spin.

Documented adapter APIs: https://learn.microsoft.com/en-us/windows/win32/gdiplus/-gdiplus-using-interpolation-mode-to-control-image-quality-during-scaling-use,
https://docs.rs/egui/latest/egui/widgets/struct.Image.html,
https://developer.android.com/develop/ui/compose/graphics/draw/modifiers.

If Windows cannot allocate an animation timer, session creation still continues.
With no guaranteed deadline repaint, the shared model immediately supplies a
stationary animation-unavailable message with explicit stall/retry guidance. The
failure is logged; it never invents a transport failure.


A separate local, windowless USER-timer probe observed median intervals of
61.86 ms (50 ms request), 30.66 ms (16 ms request), and 15.43 ms (15 ms request).
This motivates the 15 ms request without changing system timer resolution;
it measures callback scheduling, not EvoParseq render FPS or scanout.

Desktop redraws use the 15 ms interval. Android's status snapshot/JSON polling
remains independently bounded at 50 ms; it still consumes the same Rust pose
and deadline, with TV presentation following its existing lifecycle boundary.

The raster regression first warms the shared 32/40 px branding-icon cache, then
verifies the startup image is still 256 x 256. The UI runtime guard is bound to
its creating thread; no Send/Sync is implemented for the graphics resources.

A fresh-process regression initializes the standard GDI+ engine first, then
verifies the startup renderer still draws through its normal-mode fallback.
Normal-mode operation is a documented Windows backend choice; it does not add
an application animation worker or change any transport timer.

Windows composes the black background, logo and label in a reusable memory-DC
tile and copies the completed tile with one BitBlt. Startup WM_ERASEBKGND does
not clear the visible tile between frames. Animation invalidates only this
region; the tile is bounded at 640 x 320 pixels, recreated only when its required
size changes, and released after initial video or window shutdown. This buffer
contains only local UI artwork/text, never decoded video. No WS_EX_COMPOSITED
style or extra video copy/conversion is introduced. Allocation/blit failure
stops animation and schedules one static fallback; it cannot start a repaint
loop. Offline regressions compare buffered/unbuffered composition across poses
and resize, verify cache reuse/release and the erase contract.

Memory-DC/BitBlt support: https://learn.microsoft.com/en-us/windows/win32/gdi/memory-device-contexts
