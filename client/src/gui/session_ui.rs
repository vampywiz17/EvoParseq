//! Session overlay uses the shared Windows positions. Unwired controls disabled.
use super::ui;
pub const OPEN: usize = crate::app_style::session::OPEN_COMMAND;
pub(super) unsafe fn show(window: &std::sync::Arc<crate::window::Window>) {
    let panel = ui::Dialog::session(window.handle(), Some(window.clone()));
    if panel == Some(ui::DISCONNECT) {
        window.request_stop();
    }
}
