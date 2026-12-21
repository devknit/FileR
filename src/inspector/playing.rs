//! A video shown, played (#641): a bar under it plays, pauses and stops it,
//! goes elsewhere in it and sets its sound; its frames are shown in place
//! of its still (see `render::play`). Its player is started once it is
//! played, and let go of once another file is shown, it is stopped, or it
//! stayed paused a while.

use super::*;
use crate::render::play::{self, Player, State, Stop, Told};
use std::time::{Duration, Instant};

/// The height of the bar under a video.
pub(super) const BAR: f32 = 34.0;

/// How long a video paused keeps its player (and its memory): let go of
/// then, its last frame still shown, it plays again from where it was.
const IDLE: Duration = Duration::from_secs(60);

/// How often where the position is dragged to is told (to a key frame
/// near it; exactly once it is let go of).
const SEEK_EVERY: Duration = Duration::from_millis(100);

/// How long the size a video is shown at stays the same before its frames
/// are asked at it: not at each step of a zoom.
const RESIZE_AFTER: Duration = Duration::from_millis(150);

/// The side of the bar's buttons, and the width of its volume.
const BUTTON: f32 = 28.0;
const VOLUME_W: f32 = 64.0;

/// How far in from its ends a track's line is (its knob within it).
const TRACK_INSET: f32 = 7.0;

#[derive(Default)]
pub(super) struct Playing {
    player: Option<Player>,
    /// Its last frame, shown in place of the still.
    texture: Option<TextureHandle>,
    /// Where it is and what it has, as its player last said (kept once it
    /// is let go of).
    state: State,
    /// Played, as asked (before its player says so).
    play: bool,
    /// The size its frames were asked at; another wanted, since when.
    asked: [u32; 2],
    want: Option<([u32; 2], Instant)>,
    /// Where the position is dragged to, and when that was last told.
    dragged: Option<f64>,
    seek_told: Option<Instant>,
    /// Paused since when (its player let go of after `IDLE`).
    paused: Option<Instant>,
    /// Why it could not be played.
    failed: Option<String>,
    /// Where the bar's play, stop, position, mute and volume were drawn.
    #[cfg(test)]
    bar: Vec<Rect>,
}

/// What the bar was asked to do.
enum Act {
    Toggle,
    Stop,
    /// To there, in seconds (exactly, or near: while dragged).
    Seek(f64, bool),
    Volume(f32),
    Muted(bool),
}

impl Inspector {
    /// The video shown, as it was drawn: if a video is.
    pub(super) fn video_part(&self) -> Option<Part> {
        self.source.as_ref().and_then(|s| s.part.clone()).filter(|p| p.doc.kind() == crate::render::Kind::Video)
    }

    /// Takes what the player of the video shown said: its last frame,
    /// where it is, why it stopped. Lets go of it once it stayed paused
    /// `IDLE`.
    pub(super) fn take_played(&mut self, ctx: &egui::Context) {
        let memory = self.memory;
        let Some(pl) = self.playing.as_mut() else { return };
        let Some(player) = &pl.player else { return };
        if let Some(frame) = player.frame() {
            match &mut pl.texture {
                Some(t) => t.set(frame.image, TextureOptions::LINEAR),
                None => pl.texture = Some(ctx.load_texture("insp_video", frame.image, TextureOptions::LINEAR)),
            }
        }
        let was = pl.state;
        if let Some(state) = player.state() {
            pl.state = state;
        }
        if pl.state.ended && !was.ended {
            pl.play = false;
        }
        if let Some(stop) = player.stopped() {
            pl.failed = Some(stopped(&stop, memory));
            pl.player = None;
            pl.play = false;
            return;
        }
        if pl.play || pl.dragged.is_some() {
            pl.paused = None;
            return;
        }
        let since = *pl.paused.get_or_insert_with(Instant::now);
        match IDLE.checked_sub(since.elapsed()).filter(|left| !left.is_zero()) {
            Some(left) => ctx.request_repaint_after(crate::repaint::once_due(left)),
            None => pl.player = None,
        }
    }

    /// The last frame of the video shown, shown in place of its still.
    pub(super) fn played_frame(&self) -> Option<egui::TextureId> {
        self.playing.as_ref().and_then(|p| p.texture.as_ref()).map(|t| t.id())
    }

    /// The size of the frames of the video shown (`part`), as it is shown.
    fn frame_wanted(&self, ctx: &egui::Context, part: &Part) -> [u32; 2] {
        let shown = self.image_at.map_or(Vec2::new(part.full[0], part.full[1]), |(r, _, _)| r.size()) * ctx.pixels_per_point();
        play::frame_size(part.full, [shown.x, shown.y])
    }

    /// Asks the player for frames of the size the video is shown at, once
    /// it stayed so `RESIZE_AFTER`.
    pub(super) fn resize_played(&mut self, ctx: &egui::Context, part: &Part) {
        let want = self.frame_wanted(ctx, part);
        let Some(pl) = self.playing.as_mut() else { return };
        let Some(player) = &pl.player else { return };
        if want == pl.asked {
            pl.want = None;
            return;
        }
        let now = Instant::now();
        let since = match pl.want {
            Some((w, since)) if w == want => since,
            _ => now,
        };
        pl.want = Some((want, since));
        let waited = now - since;
        if waited < RESIZE_AFTER {
            ctx.request_repaint_after(crate::repaint::once_due(RESIZE_AFTER - waited));
            return;
        }
        player.tell(Told::Size(want));
        pl.asked = want;
        pl.want = None;
    }

    /// Starts playing the video shown (`part`) from `at` seconds: playing
    /// if `play`, else showing the frame there.
    fn start_playing(&mut self, ctx: &egui::Context, part: &Part, at: f64, play: bool) {
        let size = self.frame_wanted(ctx, part);
        let memory = self.memory;
        let pl = self.playing.get_or_insert_with(Default::default);
        match Player::start(&part.doc, memory, size, at, play, ctx, &[]) {
            Ok(player) => {
                pl.player = Some(player);
                pl.play = play;
                pl.failed = None;
                pl.asked = size;
                pl.want = None;
                pl.paused = None;
                pl.state = State { at, ended: false, ..pl.state };
            }
            Err(why) => {
                pl.failed = Some(stopped(&Stop::Failure(why), memory));
                pl.play = false;
            }
        }
    }

    fn toggle_play(&mut self, ctx: &egui::Context, part: &Part) {
        let pl = self.playing.get_or_insert_with(Default::default);
        match &pl.player {
            Some(player) if pl.play => {
                player.tell(Told::Pause);
                pl.play = false;
            }
            // Played to its end, it plays from its start.
            Some(player) => {
                player.tell(Told::Play);
                pl.play = true;
            }
            None => {
                let s = pl.state;
                let at = if s.ended || (s.duration > 0.0 && s.at >= s.duration) { 0.0 } else { s.at };
                self.start_playing(ctx, part, at, true);
            }
        }
    }

    fn seek_played(&mut self, ctx: &egui::Context, part: &Part, at: f64, exact: bool) {
        let pl = self.playing.get_or_insert_with(Default::default);
        pl.dragged = (!exact).then_some(at);
        let Some(player) = &pl.player else {
            // Shown there, paused.
            self.start_playing(ctx, part, at, false);
            if let Some(pl) = self.playing.as_mut() {
                pl.dragged = (!exact).then_some(at);
                pl.seek_told = Some(Instant::now());
            }
            return;
        };
        if exact || pl.seek_told.is_none_or(|t| t.elapsed() >= SEEK_EVERY) {
            player.tell(Told::Seek { at, exact });
            pl.seek_told = (!exact).then(Instant::now);
        }
        if exact {
            pl.state = State { at, ended: false, ..pl.state };
        }
    }

    /// The bar under the video shown (`part`), in `bar`.
    pub(super) fn video_bar(&mut self, ui: &mut Ui, f: &mut View, bar: Rect, part: &Part) {
        let p = f.p;
        let round = widgets::is_round();
        let ctx = ui.ctx().clone();
        ui.painter().rect_filled(bar, 0.0, p.bg);
        let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(Vec2::new(6.0, 3.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        bui.spacing_mut().item_spacing.x = 2.0;
        let pl = self.playing.get_or_insert_with(Default::default);
        let s = pl.state;
        let duration = if s.duration > 0.0 { s.duration } else { part.duration };
        let at = pl.dragged.unwrap_or(s.at).clamp(0.0, duration.max(0.0));
        let pointer_x = || ctx.input(|i| i.pointer.interact_pos()).map(|p| p.x);
        let mut act = None;
        let (g, tip) = if pl.play { (glyph::PAUSE, "inspector.pause") } else { (glyph::PLAY, "inspector.play") };
        let play_button = icon_button(&mut bui, p, g, BUTTON, true, false, round).on_hover_text(tr(tip));
        if play_button.clicked() {
            act = Some(Act::Toggle);
        }
        let stoppable = pl.player.is_some() || pl.texture.is_some();
        let stop_button = icon_button(&mut bui, p, glyph::STOP, BUTTON, stoppable, false, round).on_hover_text(tr("inspector.stop"));
        if stop_button.clicked() {
            act = Some(Act::Stop);
        }
        let font = FontId::proportional(12.0);
        let time = format!("{} / {}", clock(at), crate::video::duration_shown((duration * 1e7) as u64));
        let time_w = bui.painter().layout_no_wrap(time.clone(), font.clone(), p.text_dim).size().x;
        bui.add_space(6.0);
        let track_w = (bui.available_width() - time_w - BUTTON - VOLUME_W - 24.0).max(TRACK_INSET * 4.0);
        let (track, track_resp) = bui.allocate_exact_size(Vec2::new(track_w, BUTTON), Sense::click_and_drag());
        let frac = if duration > 0.0 { (at / duration) as f32 } else { 0.0 };
        paint_track(&bui, p, track, frac, track_resp.hovered() || track_resp.dragged());
        if duration > 0.0 {
            let there = |x: f32| f64::from(along(track, x)) * duration;
            if let Some(x) = pointer_x() {
                if track_resp.drag_stopped() || track_resp.clicked() {
                    act = Some(Act::Seek(there(x), true));
                } else if track_resp.is_pointer_button_down_on() {
                    act = Some(Act::Seek(there(x), false));
                }
            }
        }
        bui.add_space(8.0);
        let (time_rect, _) = bui.allocate_exact_size(Vec2::new(time_w, BUTTON), Sense::hover());
        bui.painter().text(time_rect.left_center(), Align2::LEFT_CENTER, time, font, p.text_dim);
        bui.add_space(8.0);
        let (volume, muted) = play::volume();
        let silent = muted || volume <= 0.0;
        let (g, tip) = if silent { (glyph::MUTE, "inspector.unmute") } else { (glyph::VOLUME, "inspector.mute") };
        let mute_button = icon_button(&mut bui, p, g, BUTTON, true, false, round).on_hover_text(tr(tip));
        if mute_button.clicked() {
            act = Some(Act::Muted(!muted));
        }
        let (volume_rect, volume_resp) = bui.allocate_exact_size(Vec2::new(VOLUME_W, BUTTON), Sense::click_and_drag());
        paint_track(&bui, p, volume_rect, if muted { 0.0 } else { volume }, volume_resp.hovered() || volume_resp.dragged());
        let volume_resp = volume_resp.on_hover_text(format!("{} {}%", tr("inspector.volume"), (volume * 100.0).round()));
        if volume_resp.is_pointer_button_down_on() || volume_resp.clicked() || volume_resp.drag_stopped() {
            if let Some(x) = pointer_x() {
                act = Some(Act::Volume(along(volume_rect, x)));
            }
        }
        #[cfg(test)]
        {
            pl.bar = vec![play_button.rect, stop_button.rect, track, mute_button.rect, volume_rect];
        }
        if let Some(why) = &pl.failed {
            f.status.push(why.clone());
        }
        let tell = |pl: &Playing, t: Told| {
            if let Some(player) = &pl.player {
                player.tell(t);
            }
        };
        match act {
            Some(Act::Toggle) => self.toggle_play(&ctx, part),
            // Its player let go of: its still shown, from its start.
            Some(Act::Stop) => self.playing = None,
            Some(Act::Seek(at, exact)) => self.seek_played(&ctx, part, at, exact),
            Some(Act::Volume(v)) => {
                play::set_volume(v, false);
                tell(pl, Told::Volume(v));
                tell(pl, Told::Muted(false));
            }
            Some(Act::Muted(m)) => {
                play::set_volume(volume, m);
                tell(pl, Told::Muted(m));
            }
            None => {}
        }
    }

    /// Of the video shown, played: whether it is asked to play, the size of
    /// the frame shown, where its player said it is, why it stopped, and its
    /// player's process.
    #[cfg(test)]
    pub fn played(&self) -> Option<(bool, Option<[usize; 2]>, State, Option<String>, Option<u32>)> {
        let pl = self.playing.as_ref()?;
        Some((pl.play, pl.texture.as_ref().map(|t| t.size()), pl.state, pl.failed.clone(), pl.player.as_ref().and_then(|p| p.pid())))
    }

    /// Where the bar under the video shown last drew its play, stop,
    /// position, mute and volume.
    #[cfg(test)]
    pub fn video_bar_at(&self) -> Option<Vec<Rect>> {
        self.playing.as_ref().map(|p| p.bar.clone()).filter(|b| !b.is_empty())
    }
}

/// Where `x` is along the line of the track `rect`, from 0 to 1.
fn along(rect: Rect, x: f32) -> f32 {
    ((x - rect.left() - TRACK_INSET) / (rect.width() - TRACK_INSET * 2.0).max(1.0)).clamp(0.0, 1.0)
}

/// A track (the position, the volume) in `rect`, `frac` of it filled.
fn paint_track(ui: &Ui, p: &Palette, rect: Rect, frac: f32, hot: bool) {
    let y = rect.center().y;
    let line = Rect::from_min_max(Pos2::new(rect.left() + TRACK_INSET, y - 2.0), Pos2::new(rect.right() - TRACK_INSET, y + 2.0));
    ui.painter().rect_filled(line, 2.0, p.border);
    let x = line.left() + line.width() * frac.clamp(0.0, 1.0);
    ui.painter().rect_filled(Rect::from_min_max(line.min, Pos2::new(x, line.max.y)), 2.0, p.accent);
    ui.painter().circle_filled(Pos2::new(x, y), if hot { 7.0 } else { 5.5 }, p.accent);
}

/// Where a video is, as the bar says it: its seconds past.
fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0).floor() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Why a video stopped, in words.
fn stopped(stop: &Stop, memory: usize) -> String {
    use crate::render::{Failure, Flaw};
    let why = match stop {
        Stop::Flaw(Flaw::Unread) => tr("inspector.thumbnail_unread"),
        Stop::Flaw(Flaw::Unsupported) => tr("inspector.play_unsupported"),
        Stop::Flaw(_) => tr("inspector.play_broken"),
        Stop::Failure(Failure::OutOfMemory) => trf("inspector.thumbnail_out_of_memory", &[("limit", &mib_of(memory))]),
        Stop::Failure(Failure::TooHeavy | Failure::TooSlow) => tr("inspector.play_too_heavy"),
        Stop::Failure(Failure::NoWorker(error)) => trf("inspector.play_no_worker", &[("error", error)]),
        Stop::Failure(Failure::OtherVersion) => tr("inspector.play_after_restart"),
    };
    trf("inspector.play_stopped", &[("why", &why)])
}
