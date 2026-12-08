//! Frames asked for what is due at a time to come.

use std::time::Duration;

/// How much later than the time something is due its frame is asked for.
/// egui asks for a frame asked for in a while a frame's time
/// (`predicted_dt`) early: drawn before what it is for is due, that frame
/// would ask for the next in less than a frame's time, which egui asks for
/// at once, and so frame after frame until it is due (#547).
pub const FRAME_LATE: Duration = Duration::from_millis(50);

/// The delay to ask for a frame in for what is due in `wait`: the frame
/// comes once it is due, not before.
pub fn once_due(wait: Duration) -> Duration {
    wait + FRAME_LATE
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame asked for what is due comes once it is due as egui asks for
    /// it (a frame's time early), not before, and not much later.
    #[test]
    fn a_frame_asked_for_what_is_due_comes_once_it_is_due() {
        let ctx = egui::Context::default();
        // The frames egui asks for at once as it starts drawn first.
        for _ in 0..5 {
            let _ = ctx.run(egui::RawInput::default(), |_| {});
        }
        for ms in [1, 10, 16, 17, 150, 200, 300, 500, 1000] {
            let wait = Duration::from_millis(ms);
            let out = ctx.run(egui::RawInput::default(), |ctx| ctx.request_repaint_after(once_due(wait)));
            let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            assert!(delay >= wait && delay <= wait + FRAME_LATE, "due in {wait:?}, the next frame is asked for in {delay:?}");
        }
    }
}
