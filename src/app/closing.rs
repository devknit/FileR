//! Closing windows: the requests gathered, each window closed, or FileR
//! quit.

use super::*;

impl App {
    /// Closes the windows asked to close: all of them at once quits, saving
    /// every window for the next start; otherwise each closes on its own.
    pub(super) fn take_close_requests(&mut self, ctx: &Context) {
        let Some(since) = self.pending_since else { return };
        if since.elapsed() < CLOSE_GATHER {
            ctx.request_repaint_after(CLOSE_GATHER.saturating_sub(since.elapsed()));
            return;
        }
        self.pending_since = None;
        let asked = std::mem::take(&mut self.pending_closes);
        let open: Vec<egui::ViewportId> = self.wins.list.iter().filter(|w| !w.closing).map(|w| w.vid).collect();
        if open.len() > 1 && open.iter().all(|v| asked.contains(v)) {
            self.overlay.close_prompt = None;
            self.quit(ctx);
            return;
        }
        for vid in asked {
            self.close_one(ctx, vid);
        }
    }

    /// Closes one window as asked by its close button.
    fn close_one(&mut self, ctx: &Context, vid: egui::ViewportId) {
        self.activate(0);
        let Some(i) = self.wins.list.iter().position(|w| w.vid == vid && !w.closing) else { return };
        if self.wins.list.len() > 1 && self.in_window(i, |a| a.window_locked()) {
            // Its locked tabs would be lost: ask first.
            if self.overlay.close_prompt.is_none() {
                self.overlay.close_prompt = Some(vid);
                ctx.request_repaint_of(vid);
            }
        } else if i != 0 {
            self.wins.list[i].closing = true;
        } else if self.wins.list.len() > 1 {
            // Another window lives on: the main window takes it over.
            self.adopt_window(ctx, self.wins.list.len() - 1);
        } else {
            self.quit(ctx);
        }
    }

    /// Saves every window and ends FileR.
    pub fn quit(&mut self, ctx: &Context) {
        self.save_all();
        self.quitting = true;
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
    }
}
