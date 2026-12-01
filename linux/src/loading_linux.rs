//! egui adapter: only the local startup UI is repainted, never decoded pixels.
use eframe::egui;
pub fn show(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    logo: &egui::TextureHandle,
    playback: &crate::playback::Playback,
    ready: bool,
) {
    let Some(frame) = playback.loading_frame(ready) else {
        return;
    };
    let center = ui.max_rect().center();
    let side = crate::stream_loading::SIZE * frame.scale;
    egui::Image::new((logo.id(), egui::vec2(side, side)))
        .rotate(frame.angle, egui::Vec2::splat(0.5))
        .paint_at(
            ui,
            egui::Rect::from_center_size(center, egui::vec2(side, side)),
        );
    ui.painter().text(
        center + egui::vec2(0., crate::stream_loading::TEXT_OFFSET),
        egui::Align2::CENTER_TOP,
        frame.text,
        egui::FontId::proportional(crate::stream_loading::FONT_SIZE),
        egui::Color32::WHITE,
    );
    if frame.animated {
        ctx.request_repaint_after(std::time::Duration::from_millis(
            crate::stream_loading::FRAME_MS,
        ));
    }
}
