//! Closing windows: the requests gathered, each window closed, or FileR
//! quit.

use super::*;
use crate::overlay::{CloseAnswer, CloseStage, JobsClose};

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
            self.session_ending = true;
            // Saved with the windows: told at once (see
            // `take_instance_requests`).
            for a in std::mem::take(&mut self.asked_untold) {
                a.done();
            }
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
            // Each window is asked with the others: not again, should FileR
            // stay open (jobs running, see `quit_from`).
            self.overlay.close_prompt = None;
            self.waiting_closes.clear();
            // Asked about the jobs in the window last in front.
            let front = self.wins.last_focused;
            self.quit_from(ctx, front);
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
            // Another window lives on: the main window takes it over (the
            // jobs, FileR's, go on).
            self.adopt_window(ctx, k);
        } else {
            self.quit_from(ctx, vid);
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
    pub(crate) fn end_held_for(&self) -> Option<String> {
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

    /// Saves every window and ends FileR, as `quit_from` the window in
    /// front.
    pub fn quit(&mut self, ctx: &Context) {
        let here = self.here();
        self.quit_from(ctx, here);
    }

    /// Saves every window and ends FileR, asked in window `vid`; with jobs
    /// running, asks there first what to do with them (#553): ended with
    /// FileR, a copy would leave its target half written, of the name it
    /// is to have. Already asked (or waiting for them), the window asking
    /// comes forward (restored if minimized), and nothing more. With no job
    /// running, it closes at once, even while it waits (asked again, by
    /// Restart Manager say): the jobs done with errors, or what one asked
    /// not answered (whether to delete for good what the Recycle Bin
    /// refused: left as it was, nothing begun).
    pub(crate) fn quit_from(&mut self, ctx: &Context, vid: egui::ViewportId) {
        if self.jobs.is_empty() {
            self.overlay.jobs_close = None;
            self.quit_now(ctx);
            return;
        }
        let window = match &self.overlay.jobs_close {
            Some(c) => c.window,
            None => {
                let open = self.wins.list.iter().any(|w| w.vid == vid && !w.closing);
                let window = if open { vid } else { egui::ViewportId::ROOT };
                self.overlay.jobs_close = Some(JobsClose::asked(window));
                window
            }
        };
        self.bring_forward(window);
        ctx.request_repaint_of(window);
    }

    /// Brings window `vid` to the front (restored if minimized): what FileR
    /// closing asks or tells is seen (#553).
    pub(crate) fn bring_forward(&mut self, vid: egui::ViewportId) {
        #[cfg(test)]
        self.brought_forward.push(vid);
        if let Some(i) = self.wins.list.iter().position(|w| w.vid == vid) {
            platform::bring_to_front(self.hwnd_of(i));
        }
    }

    /// Something new begun as FileR closes (a window opened as another
    /// FileR asked, a job started: a drop taken with a dialog open, say):
    /// FileR stays open, as told in window `at`, and the jobs go on (#553).
    /// Waiting for the jobs, it would end what was just begun with it. So
    /// it does once told to end (a job begun after, in any window, on that
    /// frame or the next, the last: files dropped, what was asked of a
    /// drive answered), the close asked of the main window cancelled on
    /// that last frame once every window is drawn (`settle_ending`, #569).
    /// Not when it closes as Windows asked once it said the session ends
    /// (Restart Manager closing its windows): it is to end for Windows,
    /// which waits for it (as Windows shuts down, FileR does not close
    /// itself, ended by Windows). A window asked for meanwhile does not call
    /// it off (see `take_instance_requests`): FileR would stay open with
    /// all its windows, asked to close.
    pub(crate) fn call_off_close(&mut self, at: egui::ViewportId) {
        let ending = self.quitting && !self.quit_called_off && !self.session_ending;
        if self.overlay.jobs_close.take().is_some() || ending {
            self.quit_called_off |= ending;
            self.overlay.toast(tr("close_jobs.called_off"), false, at);
            self.ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }

    /// FileR told to end, once every window is drawn on the main window's
    /// frame (`ctx`: its own): on the frame eframe asks the main window to
    /// close (the last, closing after it), the closing called off since
    /// (`call_off_close`) is cancelled, and FileR goes on, opening the
    /// windows asked for meanwhile, their senders told on the next frame;
    /// not called off, it refuses them, for the other FileRs to open them
    /// themselves once it is gone (#569). Until that frame they wait:
    /// something begun on it may still call the closing off, FileR staying
    /// open then, which takes no more requests once it refused one.
    pub(crate) fn settle_ending(&mut self, ctx: &Context) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        if self.quit_called_off {
            ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::CancelClose);
            self.quit_called_off = false;
            self.quitting = false;
        }
        if self.quitting {
            self.asked_untold.clear();
            self.asked_waiting.clear();
            return;
        }
        let waiting = std::mem::take(&mut self.asked_waiting);
        if waiting.is_empty() {
            return;
        }
        for a in &waiting {
            self.open_as_asked(&a.request);
        }
        self.asked_untold.extend(waiting);
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    /// The answer to the dialog about the jobs running as FileR closes (see
    /// `quit_from`): wait for them, or cancel them, and close; close, they
    /// done with errors; or not close (they go on). Waiting for them (or
    /// for their cleaning up), close now, asked first whether to (#560): a
    /// job that does not end (stuck on a drive) keeps FileR open otherwise.
    /// FileR closes on the main window's next frame once they are done
    /// (`close_after_jobs`), or as closing now, not in the middle of another
    /// window's. Waiting for them, it saves every window now too: ended
    /// meanwhile (forced to), it opens them again.
    pub(crate) fn answer_jobs_close(&mut self, answer: CloseAnswer) {
        let Some(c) = &mut self.overlay.jobs_close else { return };
        match answer {
            CloseAnswer::Wait => c.stage = CloseStage::Waiting,
            CloseAnswer::Cancel => {
                for j in &self.jobs {
                    j.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                c.stage = CloseStage::Cancelling;
            }
            CloseAnswer::Close => {
                c.errors.clear();
                c.stage = CloseStage::Waiting;
            }
            CloseAnswer::Keep => self.overlay.jobs_close = None,
            CloseAnswer::Now => {
                c.now_asked = true;
                c.now_deleting = !self.jobs.is_empty() && self.jobs.iter().all(|j| matches!(j.kind, OpKind::Trash | OpKind::Delete));
            }
            CloseAnswer::Back => c.now_asked = false,
            CloseAnswer::NowConfirmed => {
                // Told to stop: not to begin more as FileR ends (a move
                // removing its sources, the next item deleted), and to let
                // go of what they have open. They are not waited for.
                for j in &self.jobs {
                    j.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                c.now_asked = false;
                c.stage = CloseStage::Ending;
            }
        }
        if matches!(answer, CloseAnswer::Wait | CloseAnswer::Cancel) {
            self.save_all();
        }
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    /// FileR closing once the jobs are done (see `quit_from`): it quits
    /// once none runs and nothing they asked waits for an answer (whether
    /// to delete for good what the Recycle Bin refused, which may start
    /// another job); done with errors, it tells them first and asks again.
    /// Cancelled, it quits once they have cleaned up (a job is done only
    /// then), whatever they left. So it does if they are done as it asks
    /// whether to close now; closing now, it quits whatever runs (#560).
    pub(super) fn close_after_jobs(&mut self) {
        let Some(c) = &mut self.overlay.jobs_close else { return };
        if c.stage != CloseStage::Ending && (!self.jobs.is_empty() || c.stage == CloseStage::Failed) {
            return;
        }
        // Done while asked: nothing is left to ask about.
        if c.stage == CloseStage::Asked {
            c.stage = CloseStage::Waiting;
        }
        if c.stage == CloseStage::Waiting {
            if self.overlay.confirm.is_some() {
                return;
            }
            if !c.errors.is_empty() {
                c.stage = CloseStage::Failed;
                c.now_asked = false;
                let window = c.window;
                self.bring_forward(window);
                self.ctx.request_repaint_of(window);
                return;
            }
        }
        self.overlay.jobs_close = None;
        let ctx = self.ctx.clone();
        self.quit_now(&ctx);
    }

    /// Saves every window and ends FileR, jobs or not.
    fn quit_now(&mut self, ctx: &Context) {
        self.save_all();
        self.quitting = true;
        self.quit_called_off = false;
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
    }
}
