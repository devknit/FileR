//! Closing windows: the requests gathered, each window closed, or FileR
//! quit.

use super::*;

impl App {
    /// Closes the windows asked to close: all of them at once quits, saving
    /// every window for the next start; otherwise each closes on its own.
    /// The session ending, every window is saved first.
    pub(super) fn take_close_requests(&mut self, ctx: &Context) {
        // Windows shutting down or signing out (Restart Manager closing
        // FileR too): saved as at exit, on the frame drawn for it as the
        // window is told; Windows ends FileR itself (#540).
        if crate::event_target::take_session_end() {
            self.save_all();
        }
        // The question shown answered: the next window waiting is asked
        // about (as a request of its own, gathered as any other), one at a
        // time: not while others are being gathered.
        if self.overlay.close_prompt.is_none() && self.pending_closes.is_empty() && self.pending_since.is_none() && !self.waiting_closes.is_empty() {
            let vid = self.waiting_closes.remove(0);
            if !self.pending_closes.contains(&vid) {
                self.pending_closes.push(vid);
            }
            self.pending_since.get_or_insert_with(Instant::now);
        }
        let Some(since) = self.pending_since else { return };
        if since.elapsed() < CLOSE_GATHER {
            ctx.request_repaint_after(crate::repaint::once_due(CLOSE_GATHER.saturating_sub(since.elapsed())));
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
        for &vid in &asked {
            self.close_one(ctx, vid, &asked);
        }
    }

    /// The window the main one takes over when it closes or empties (see
    /// `WinManager::heir`), with those asked to close (`asked`) and those
    /// whose requests are still being gathered leaving: not the one whose
    /// closing is being asked about either (its question would go), unless
    /// no other stays.
    pub(crate) fn heir_window(&self, asked: &[egui::ViewportId]) -> Option<usize> {
        let mut leaving: Vec<egui::ViewportId> = asked.iter().chain(&self.pending_closes).copied().collect();
        let any = self.wins.heir(&leaving);
        leaving.extend(self.overlay.close_prompt);
        self.wins.heir(&leaving).or(any)
    }

    /// Forgets window `vid`'s requests to close, gathered or waiting: the
    /// main window's once it takes another over (they were not for that).
    pub(crate) fn forget_closes_of(&mut self, vid: egui::ViewportId) {
        self.waiting_closes.retain(|v| *v != vid);
        self.pending_closes.retain(|v| *v != vid);
        if self.pending_closes.is_empty() {
            self.pending_since = None;
        }
    }

    /// Window `vid` asked to close (its close button, Alt+F4), as its frame
    /// takes it.
    #[cfg(test)]
    pub fn ask_close(&mut self, vid: egui::ViewportId) {
        if !self.pending_closes.contains(&vid) {
            self.pending_closes.push(vid);
        }
        self.pending_since.get_or_insert_with(std::time::Instant::now);
    }

    /// Closes one window as asked by its close button, `asked` being all the
    /// windows asked to close with it.
    fn close_one(&mut self, ctx: &Context, vid: egui::ViewportId, asked: &[egui::ViewportId]) {
        self.activate(0);
        let Some(i) = self.wins.list.iter().position(|w| w.vid == vid && !w.closing) else { return };
        // Of the others, only those staying count (one asked with it may be
        // closing already, or about to).
        let heir = self.heir_window(asked);
        let others = i != 0 || heir.is_some();
        if others && self.in_window(i, |a| a.window_locked()) {
            // Its locked tabs would be lost: ask first (once another
            // window's question is answered: one at a time).
            match self.overlay.close_prompt {
                None => {
                    self.overlay.close_prompt = Some(vid);
                    ctx.request_repaint_of(vid);
                }
                Some(v) if v != vid && !self.waiting_closes.contains(&vid) => self.waiting_closes.push(vid),
                Some(_) => {}
            }
        } else if i != 0 {
            self.wins.list[i].closing = true;
        } else if let Some(k) = heir {
            // Another window lives on: the main window takes it over.
            self.adopt_window(ctx, k);
        } else {
            self.quit(ctx);
        }
    }

    /// Keeps Windows from shutting down or signing out while a job runs
    /// (Restart Manager from closing FileR too), saying what it does: on
    /// the main window, there as long as FileR is (#543). Once the jobs are
    /// done, it may end again.
    pub(crate) fn hold_session_end(&self) {
        crate::event_target::hold_end(self.hwnd_of(0), self.end_held_for());
    }

    /// What keeps the session from ending: what the jobs running do (one
    /// kind of job, or several); none running, nothing.
    fn end_held_for(&self) -> Option<String> {
        let kind = self.jobs.first()?.kind;
        let key = match kind {
            _ if self.jobs.iter().any(|j| j.kind != kind) => "job.shutdown.several",
            OpKind::Copy => "job.shutdown.copy",
            OpKind::Move => "job.shutdown.move",
            OpKind::Trash => "job.shutdown.trash",
            OpKind::Delete => "job.shutdown.delete",
        };
        Some(tr(key))
    }

    /// Saves every window and ends FileR.
    pub fn quit(&mut self, ctx: &Context) {
        self.save_all();
        self.quitting = true;
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
    }
}
