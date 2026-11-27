//! Inspector: a per-panel side view previewing the item under the cursor.

use crate::fsutil::{self, Entry};
use crate::i18n::{tr, trf};
use crate::theme::{glyph, mono_font, Palette};
use crate::widgets::{self, icon_button, paint_glyph};
use egui::{Align2, Color32, ColorImage, FontId, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Ui, Vec2};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

const IMAGE_LIMIT: u64 = 96 * 1024 * 1024;

enum Content {
    Empty,
    Text {
        lines: Vec<String>,
        encoding: &'static str,
        truncated: bool,
    },
    Image,
    Folder(Vec<Entry>),
    Binary,
    Error(String),
}

pub enum Event {
    None,
    Close,
    ToggleLayout,
}

pub struct Inspector {
    /// Inspector below the list instead of to the right.
    pub below: bool,
    path: Option<PathBuf>,
    content: Content,
    image: Option<TextureHandle>,
    image_size: [usize; 2],
    image_rx: Option<Receiver<Option<ColorImage>>>,
    fit: bool,
    zoom: f32,
    pub line_numbers: bool,
    pub wrap: bool,
    filter: String,
}

impl Inspector {
    pub fn new(below: bool) -> Self {
        Self {
            below,
            path: None,
            content: Content::Empty,
            image: None,
            image_size: [0, 0],
            image_rx: None,
            fit: true,
            zoom: 1.0,
            line_numbers: true,
            wrap: false,
            filter: String::new(),
        }
    }

    fn load(&mut self, ctx: &egui::Context, e: Option<&Entry>) {
        self.image = None;
        self.image_rx = None;
        self.filter.clear();
        self.fit = true;
        self.content = match e {
            None => Content::Empty,
            Some(e) if e.is_dir => match fsutil::read_dir(&e.path) {
                Ok(mut list) => {
                    list.retain(|x| !x.hidden);
                    list.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| fsutil::natural_cmp(&a.name, &b.name)));
                    Content::Folder(list)
                }
                Err(err) => Content::Error(err.to_string()),
            },
            Some(e) if fsutil::is_image(e) && e.size <= IMAGE_LIMIT => {
                let (tx, rx) = channel();
                let path = e.path.clone();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let img = image::open(&path).ok().map(|i| {
                        let rgba = i.to_rgba8();
                        ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw())
                    });
                    let _ = tx.send(img);
                    ctx.request_repaint();
                });
                self.image_rx = Some(rx);
                Content::Image
            }
            Some(e) => match crate::textload::load_text(&e.path) {
                Ok(Some((text, truncated, encoding))) => Content::Text {
                    lines: text.lines().map(|l| l.replace('\t', "    ")).collect(),
                    encoding,
                    truncated,
                },
                Ok(None) => Content::Binary,
                Err(err) => Content::Error(err.to_string()),
            },
        };
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        rect: Rect,
        entry: Option<&Entry>,
        font_pt: f32,
        round: bool,
        icons: &mut crate::icons::IconCache,
    ) -> Event {
        let path = entry.map(|e| e.path.clone());
        if path != self.path {
            self.path = path;
            self.load(ui.ctx(), entry);
        }
        if let Some(rx) = &self.image_rx {
            if let Ok(img) = rx.try_recv() {
                self.image_rx = None;
                match img {
                    Some(img) => {
                        self.image_size = img.size;
                        self.image = Some(ui.ctx().load_texture("inspector", img, TextureOptions::LINEAR));
                    }
                    None => self.content = Content::Binary,
                }
            }
        }

        let mut ev = Event::None;
        ui.painter().rect_filled(rect, 0.0, p.bg);
        let header = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 30.0));
        let body = Rect::from_min_max(Pos2::new(rect.left(), header.bottom()), Pos2::new(rect.right(), rect.bottom() - 34.0));
        let footer = Rect::from_min_max(Pos2::new(rect.left(), body.bottom()), rect.max);

        // Header: close, layout toggle, view tools, path
        let mut hui = ui.new_child(egui::UiBuilder::new().max_rect(header.shrink2(Vec2::new(6.0, 2.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        if icon_button(&mut hui, p, glyph::CLOSE, 26.0, true, false, round).on_hover_text(tr("inspector.close")).clicked() {
            ev = Event::Close;
        }
        hui.add_space(6.0);
        if icon_button(&mut hui, p, glyph::SPLIT_RIGHT, 26.0, true, !self.below, round)
            .on_hover_text(tr("inspector.right"))
            .clicked()
            && self.below
        {
            ev = Event::ToggleLayout;
        }
        if icon_button(&mut hui, p, glyph::LIST, 26.0, true, self.below, round)
            .on_hover_text(tr("inspector.below"))
            .clicked()
            && !self.below
        {
            ev = Event::ToggleLayout;
        }
        hui.add_space(8.0);
        match &self.content {
            Content::Text { .. } => {
                if icon_button(&mut hui, p, glyph::LIST, 26.0, true, self.line_numbers, round)
                    .on_hover_text(tr("inspector.line_numbers"))
                    .clicked()
                {
                    self.line_numbers = !self.line_numbers;
                }
                if icon_button(&mut hui, p, glyph::RETURN, 26.0, true, self.wrap, round)
                    .on_hover_text(tr("inspector.wrap"))
                    .clicked()
                {
                    self.wrap = !self.wrap;
                }
            }
            Content::Image => {
                if icon_button(&mut hui, p, glyph::ZOOM_FIT, 26.0, true, self.fit, round)
                    .on_hover_text(tr("inspector.fit"))
                    .clicked()
                {
                    self.fit = true;
                }
                if icon_button(&mut hui, p, glyph::ONE_TO_ONE, 26.0, true, !self.fit && (self.zoom - 1.0).abs() < 0.001, round)
                    .on_hover_text(tr("inspector.actual_size"))
                    .clicked()
                {
                    self.fit = false;
                    self.zoom = 1.0;
                }
            }
            _ => {}
        }
        if let Some(e) = entry {
            let name_w = (header.right() - hui.cursor().left() - 12.0).max(10.0);
            let r = Rect::from_min_size(Pos2::new(header.right() - name_w - 8.0, header.top()), Vec2::new(name_w, header.height()));
            widgets::paint_truncated(ui, r, widgets::simple_job(&e.name, FontId::proportional(12.0), p.text), true);
        }

        let font_px = font_pt * 96.0 / 72.0;
        let mono = mono_font(font_px);
        let mut status: Vec<String> = Vec::new();
        let mut zoom_label: Option<String> = None;
        let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)));
        bui.set_clip_rect(body);
        match &self.content {
            Content::Empty => {
                bui.painter().text(body.center(), Align2::CENTER_CENTER, tr("inspector.none"), FontId::proportional(12.0), p.text_dim);
            }
            Content::Error(err) => {
                bui.painter().text(body.center(), Align2::CENTER_CENTER, err, FontId::proportional(12.0), p.danger);
            }
            Content::Binary => {
                if let Some(e) = entry {
                    if let Some(t) = icons.entry_thumb(e, 256) {
                        let side = body.width().min(body.height()).min(256.0) * 0.8;
                        let r = Rect::from_center_size(body.center(), Vec2::splat(side));
                        bui.painter().image(t, r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    }
                    status.push(fsutil::type_label(e));
                    status.push(fsutil::format_size(e.size));
                }
            }
            Content::Folder(list) => {
                let row_h = font_px + 12.0;
                egui::ScrollArea::vertical().id_salt("insp_folder").auto_shrink([false, false]).show_rows(&mut bui, row_h, list.len(), |ui, range| {
                    for e in &list[range] {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
                        if let Some(t) = icons.entry_icon(e, 32) {
                            let ir = Rect::from_center_size(Pos2::new(r.left() + 18.0, r.center().y), Vec2::splat(16.0));
                            ui.painter().image(t, ir, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                        }
                        ui.painter().text(Pos2::new(r.left() + 34.0, r.center().y), Align2::LEFT_CENTER, &e.name, FontId::proportional(font_px), p.text);
                    }
                });
                status.push(trf("inspector.items", &[("count", &list.len())]));
            }
            Content::Text { lines, encoding, truncated } => {
                let q = self.filter.to_lowercase();
                let shown: Vec<(usize, &String)> = lines
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| q.is_empty() || l.to_lowercase().contains(&q))
                    .collect();
                let gutter = if self.line_numbers {
                    let digits = lines.len().max(1).to_string().len() as f32;
                    digits * font_px * 0.62 + 22.0
                } else {
                    10.0
                };
                let row_h = font_px + 4.0;
                let wrap = self.wrap;
                let ln = self.line_numbers;
                if wrap {
                    egui::ScrollArea::vertical().id_salt("insp_text").auto_shrink([false, false]).show(&mut bui, |ui| {
                        for (n, l) in &shown {
                            ui.horizontal_top(|ui| {
                                let (r, _) = ui.allocate_exact_size(Vec2::new(gutter, row_h), Sense::hover());
                                if ln {
                                    ui.painter().text(Pos2::new(r.right() - 10.0, r.center().y), Align2::RIGHT_CENTER, (n + 1).to_string(), mono.clone(), p.text_dim);
                                }
                                ui.add(egui::Label::new(egui::RichText::new(l.as_str()).font(mono.clone()).color(p.text)).wrap());
                            });
                        }
                    });
                } else {
                    egui::ScrollArea::both().id_salt("insp_text").auto_shrink([false, false]).show_rows(&mut bui, row_h, shown.len(), |ui, range| {
                        for (n, l) in &shown[range] {
                            let galley = ui.painter().layout_no_wrap(l.to_string(), mono.clone(), p.text);
                            let (r, _) = ui.allocate_exact_size(Vec2::new(gutter + galley.size().x + 20.0, row_h), Sense::hover());
                            if ln {
                                ui.painter().text(Pos2::new(r.left() + gutter - 10.0, r.center().y), Align2::RIGHT_CENTER, (n + 1).to_string(), mono.clone(), p.text_dim);
                            }
                            ui.painter().galley(Pos2::new(r.left() + gutter, r.center().y - galley.size().y / 2.0), galley, p.text);
                        }
                    });
                }
                status.push(encoding.to_string());
                status.push(trf("inspector.lines", &[("count", &lines.len())]));
                if *truncated {
                    status.push(tr("inspector.truncated"));
                }
            }
            Content::Image => {
                paint_checker(&bui, body, p);
                if let Some(tex) = &self.image {
                    let [w, h] = self.image_size;
                    let (w, h) = (w as f32, h as f32);
                    let fit_zoom = (body.width() / w).min(body.height() / h).min(1.0);
                    let scroll = bui.ctx().input(|i| if i.modifiers.ctrl { i.raw_scroll_delta.y } else { 0.0 });
                    if scroll != 0.0 && bui.rect_contains_pointer(body) {
                        let base = if self.fit { fit_zoom } else { self.zoom };
                        self.zoom = (base * if scroll > 0.0 { 1.15 } else { 1.0 / 1.15 }).clamp(0.02, 32.0);
                        self.fit = false;
                    }
                    let z = if self.fit { fit_zoom } else { self.zoom };
                    let size = Vec2::new(w * z, h * z);
                    egui::ScrollArea::both().id_salt("insp_img").auto_shrink([false, false]).show(&mut bui, |ui| {
                        let avail = ui.available_size();
                        let (r, _) = ui.allocate_exact_size(size.max(avail), Sense::hover());
                        let img_rect = Rect::from_center_size(r.center(), size);
                        ui.painter().image(tex.id(), img_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    });
                    status.push(format!("{} × {}", w as u32, h as u32));
                    zoom_label = Some(format!("{}%", (z * 100.0).round() as u32));
                } else {
                    bui.painter().text(body.center(), Align2::CENTER_CENTER, tr("status.loading"), FontId::proportional(12.0), p.text_dim);
                }
            }
        }

        // Footer
        ui.painter().rect_filled(footer, 0.0, p.bg);
        let mut fui = ui.new_child(egui::UiBuilder::new().max_rect(footer.shrink2(Vec2::new(8.0, 4.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        if matches!(self.content, Content::Text { .. }) {
            let line_count = if let Content::Text { lines, .. } = &self.content { lines.len() } else { 0 };
            let fr = fui.allocate_exact_size(Vec2::new((footer.width() * 0.45).min(240.0), 26.0), Sense::hover()).0;
            fui.painter().rect_filled(fr, widgets::radius(round, 5), p.chrome);
            paint_glyph(&fui, Pos2::new(fr.left() + 14.0, fr.center().y), glyph::SEARCH, 12.0, p.text_dim);
            let mut child = fui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(Pos2::new(fr.left() + 26.0, fr.top() + 4.0), fr.max - Vec2::new(4.0, 2.0))));
            child.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .frame(false)
                    .hint_text(egui::RichText::new(trf("inspector.filter_lines", &[("count", &line_count)])).color(p.text_dim))
                    .desired_width(fr.width() - 34.0),
            );
        }
        fui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(z) = &zoom_label {
                let (r, _) = ui.allocate_exact_size(Vec2::new(44.0, 24.0), Sense::hover());
                ui.painter().rect_filled(r, widgets::radius(round, 4), p.accent);
                ui.painter().text(r.center(), Align2::CENTER_CENTER, z, FontId::proportional(12.0), Color32::WHITE);
            }
            for s in status.iter().rev() {
                ui.label(egui::RichText::new(s).color(p.text));
                ui.add_space(6.0);
            }
        });
        ui.painter().vline(rect.left(), rect.y_range(), Stroke::new(1.0_f32, p.chrome));
        ev
    }
}

fn paint_checker(ui: &Ui, rect: Rect, p: &Palette) {
    let s = 24.0;
    let a = p.bg;
    let b = p.chrome;
    ui.painter().rect_filled(rect, 0.0, a);
    let cols = (rect.width() / s).ceil() as i32;
    let rows = (rect.height() / s).ceil() as i32;
    for y in 0..rows {
        for x in 0..cols {
            if (x + y) % 2 == 0 {
                continue;
            }
            let r = Rect::from_min_size(rect.min + Vec2::new(x as f32 * s, y as f32 * s), Vec2::splat(s)).intersect(rect);
            ui.painter().rect_filled(r, 0.0, b);
        }
    }
}
