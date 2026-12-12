//! The options palette, and those it opens: the keys of the commands,
//! the shell extensions to ignore.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Opt {
    Language,
    FontSize,
    InspectorFontSize,
    InspectorGrowsWindow,
    Spacing,
    Animations,
    RoundCorners,
    FollowSystem,
    ColorScheme,
    AlternatingRows,
    InactiveDim,
    ShowExtensions,
    ShowHidden,
    ShowSystem,
    Breadcrumbs,
    FolderSizes,
    Thumbnails,
    CacheSize,
    PreviewMemory,
    StoreRecents,
    SelectionBoxes,
    SingleClick,
    SidebarSingleClick,
    DoubleClickParent,
    ClickSelect,
    ShowTooltips,
    Overscroll,
    ReverseScroll,
    SmoothScroll,
    SidebarSmoothScroll,
    CharKey,
    NewTab,
    NewWindow,
    ExplorerMenu,
    Startup,
    ConfirmDelete,
    CheckUpdates,
    KeyBindings,
    IgnoredExtensions,
    LocaleFolder,
    ThemeFolder,
}

/// In File Pilot's order; Language, Check Updates and the last four are FileR's own.
const OPTS: [Opt; 41] = [
    Opt::Language,
    Opt::FontSize,
    Opt::InspectorFontSize,
    Opt::InspectorGrowsWindow,
    Opt::Spacing,
    Opt::Animations,
    Opt::RoundCorners,
    Opt::FollowSystem,
    Opt::ColorScheme,
    Opt::AlternatingRows,
    Opt::InactiveDim,
    Opt::ShowExtensions,
    Opt::Breadcrumbs,
    Opt::ShowHidden,
    Opt::ShowSystem,
    Opt::ShowTooltips,
    Opt::FolderSizes,
    Opt::Thumbnails,
    Opt::CacheSize,
    Opt::PreviewMemory,
    Opt::StoreRecents,
    Opt::SelectionBoxes,
    Opt::SingleClick,
    Opt::SidebarSingleClick,
    Opt::DoubleClickParent,
    Opt::ClickSelect,
    Opt::Overscroll,
    Opt::ReverseScroll,
    Opt::SmoothScroll,
    Opt::SidebarSmoothScroll,
    Opt::CharKey,
    Opt::Startup,
    Opt::NewTab,
    Opt::NewWindow,
    Opt::ExplorerMenu,
    Opt::ConfirmDelete,
    Opt::CheckUpdates,
    Opt::KeyBindings,
    Opt::IgnoredExtensions,
    Opt::LocaleFolder,
    Opt::ThemeFolder,
];

/// The values of each option chosen from a list, in the order shown, with
/// the keys of their names.
const CLICK_SELECT: [(ClickSelect, &str); 2] = [(ClickSelect::Name, "opt.click_select.name"), (ClickSelect::Row, "opt.click_select.row")];

const THUMBS: [(crate::settings::Thumbnails, &str); 3] = [
    (crate::settings::Thumbnails::Always, "opt.thumbnails.always"),
    (crate::settings::Thumbnails::LocalDisk, "opt.thumbnails.local"),
    (crate::settings::Thumbnails::Never, "opt.thumbnails.never"),
];

const RECENTS: [(crate::settings::StoreRecents, &str); 3] = [
    (crate::settings::StoreRecents::Persistent, "opt.store_recents.persistent"),
    (crate::settings::StoreRecents::Session, "opt.store_recents.session"),
    (crate::settings::StoreRecents::Off, "opt.store_recents.off"),
];

const NEW_WINDOW: [(NewWindowShow, &str); 2] = [(NewWindowShow::ThisPc, "place.this_pc"), (NewWindowShow::Home, "opt.location.home")];

const NEW_TAB: [(NewTabShow, &str); 3] = [
    (NewTabShow::Current, "opt.location.current"),
    (NewTabShow::Home, "opt.location.home"),
    (NewTabShow::ThisPc, "place.this_pc"),
];

const STARTUP: [(Startup, &str); 3] = [
    (Startup::LastSession, "opt.location.last_session"),
    (Startup::Home, "opt.location.home"),
    (Startup::ThisPc, "place.this_pc"),
];

const CHAR_KEY: [(CharKeyAction, &str); 3] = [
    (CharKeyAction::TypeInFilter, "opt.char_key.filter"),
    (CharKeyAction::JumpToName, "opt.char_key.jump"),
    (CharKeyAction::Ignore, "opt.char_key.ignore"),
];

/// The options that are on or off, each with its field of `Options`: what
/// the row shows, what changing and resetting it do, and whether it is at
/// its default all come from here.
macro_rules! flags {
    ($($o:ident => $f:ident),* $(,)?) => {
        /// Whether `o`, an option that is on or off, is on.
        fn flag(o: Opt, opts: &crate::settings::Options) -> Option<bool> {
            match o {
                $(Opt::$o => Some(opts.$f),)*
                _ => None,
            }
        }

        fn flag_mut(o: Opt, opts: &mut crate::settings::Options) -> Option<&mut bool> {
            match o {
                $(Opt::$o => Some(&mut opts.$f),)*
                _ => None,
            }
        }
    };
}

flags! {
    Animations => animations,
    InspectorGrowsWindow => inspector_grows_window,
    ShowTooltips => show_tooltips,
    Overscroll => overscroll,
    ReverseScroll => reverse_scroll,
    SmoothScroll => smooth_scroll,
    SidebarSmoothScroll => sidebar_smooth_scroll,
    RoundCorners => round_corners,
    FollowSystem => follow_system_theme,
    AlternatingRows => alternating_rows,
    ShowExtensions => show_extensions,
    ShowHidden => show_hidden,
    ShowSystem => show_system,
    Breadcrumbs => path_breadcrumbs,
    FolderSizes => folder_sizes,
    SelectionBoxes => show_selection_boxes,
    SingleClick => single_click_open,
    SidebarSingleClick => sidebar_single_click_open,
    DoubleClickParent => double_click_parent,
    ExplorerMenu => explorer_menu,
    ConfirmDelete => confirm_delete,
    CheckUpdates => check_updates,
}

/// The options chosen from a list, each with its field of `Options` and its
/// list (above), as `flags!` does for those on or off.
macro_rules! choices {
    ($($o:ident => $f:ident : $list:ident),* $(,)?) => {
        /// The key of the name of the value of `o`, an option chosen from a
        /// list.
        fn choice_name(o: Opt, opts: &crate::settings::Options) -> Option<&'static str> {
            match o {
                $(Opt::$o => $list.iter().find(|(v, _)| *v == opts.$f).map(|(_, k)| *k),)*
                _ => None,
            }
        }

        /// Every choice of `o`: the key of its name, and whether it is the
        /// value.
        fn choice_list(o: Opt, opts: &crate::settings::Options) -> Option<Vec<(&'static str, bool)>> {
            match o {
                $(Opt::$o => Some($list.iter().map(|(v, k)| (*k, *v == opts.$f)).collect()),)*
                _ => None,
            }
        }

        /// Moves `o` `d` choices on, going round.
        fn step_choice_of(o: Opt, opts: &mut crate::settings::Options, d: i32) -> bool {
            match o {
                $(Opt::$o => {
                    let values: Vec<_> = $list.iter().map(|(v, _)| *v).collect();
                    opts.$f = next_choice(&values, opts.$f, d);
                    true
                })*
                _ => false,
            }
        }

        /// Gives `o` its choice at `i` (the last one past the end).
        fn set_choice_of(o: Opt, opts: &mut crate::settings::Options, i: usize) -> bool {
            match o {
                $(Opt::$o => {
                    opts.$f = $list[i.min($list.len() - 1)].0;
                    true
                })*
                _ => false,
            }
        }

        /// Whether `o` has the value it has in `d`.
        fn choice_is(o: Opt, opts: &crate::settings::Options, d: &crate::settings::Options) -> Option<bool> {
            match o {
                $(Opt::$o => Some(opts.$f == d.$f),)*
                _ => None,
            }
        }

        /// Gives `o` the value it has in `d`.
        fn reset_choice(o: Opt, opts: &mut crate::settings::Options, d: &crate::settings::Options) -> bool {
            match o {
                $(Opt::$o => {
                    opts.$f = d.$f;
                    true
                })*
                _ => false,
            }
        }
    };
}

choices! {
    Thumbnails => thumbnails: THUMBS,
    StoreRecents => store_recents: RECENTS,
    ClickSelect => click_select: CLICK_SELECT,
    CharKey => char_key_action: CHAR_KEY,
    NewTab => new_tab_show: NEW_TAB,
    NewWindow => new_window_show: NEW_WINDOW,
    Startup => startup: STARTUP,
}

fn opt_key(o: Opt) -> &'static str {
    match o {
        Opt::Language => "opt.language",
        Opt::FontSize => "opt.font_size",
        Opt::InspectorFontSize => "opt.inspector_font_size",
        Opt::InspectorGrowsWindow => "opt.inspector_grows_window",
        Opt::Spacing => "opt.spacing",
        Opt::Animations => "opt.animations",
        Opt::ShowTooltips => "opt.show_tooltips",
        Opt::Overscroll => "opt.overscroll",
        Opt::ReverseScroll => "opt.reverse_scroll",
        Opt::SmoothScroll => "opt.smooth_scroll",
        Opt::SidebarSmoothScroll => "opt.sidebar_smooth_scroll",
        Opt::RoundCorners => "opt.round_corners",
        Opt::FollowSystem => "opt.follow_system",
        Opt::ColorScheme => "opt.color_scheme",
        Opt::AlternatingRows => "opt.alternating_rows",
        Opt::InactiveDim => "opt.inactive_dim",
        Opt::ShowExtensions => "opt.show_extensions",
        Opt::ShowHidden => "opt.show_hidden",
        Opt::ShowSystem => "opt.show_system",
        Opt::Breadcrumbs => "opt.breadcrumbs",
        Opt::FolderSizes => "opt.folder_sizes",
        Opt::Thumbnails => "opt.thumbnails",
        Opt::CacheSize => "opt.cache_size",
        Opt::PreviewMemory => "opt.preview_memory",
        Opt::StoreRecents => "opt.store_recents",
        Opt::SelectionBoxes => "opt.selection_boxes",
        Opt::SingleClick => "opt.single_click",
        Opt::SidebarSingleClick => "opt.sidebar_single_click",
        Opt::DoubleClickParent => "opt.double_click_parent",
        Opt::ClickSelect => "opt.click_select",
        Opt::CharKey => "opt.char_key",
        Opt::NewTab => "opt.new_tab",
        Opt::NewWindow => "opt.new_window",
        Opt::ExplorerMenu => "opt.explorer_menu",
        Opt::Startup => "opt.startup",
        Opt::ConfirmDelete => "opt.confirm_delete",
        Opt::CheckUpdates => "opt.check_updates",
        Opt::KeyBindings => "opt.key_bindings",
        Opt::IgnoredExtensions => "opt.ignored_extensions",
        Opt::LocaleFolder => "opt.locale_folder",
        Opt::ThemeFolder => "opt.theme_folder",
    }
}

/// `v` doubled (`d` above 0) or halved, within `min` and `max` (taken
/// within them first).
fn doubled(v: u32, d: i32, min: u32, max: u32) -> u32 {
    let at = v.clamp(min, max);
    let v = if d > 0 { at.saturating_mul(2) } else { at / 2 };
    v.clamp(min, max)
}

impl App {
    // ------------------------------------------------------------ options

    fn option_row(&self, o: Opt) -> PRow {
        let o_ = &self.opts;
        let right = if let Some(on) = flag(o, o_) {
            RowRight::Switch(on)
        } else if let Some(k) = choice_name(o, o_) {
            RowRight::Choice(tr(k))
        } else {
            match o {
                Opt::Language => {
                    let name = if o_.language == "auto" {
                        tr("opt.language_auto")
                    } else {
                        i18n::languages().into_iter().find(|(c, _)| *c == o_.language).map(|(_, n)| n).unwrap_or_else(|| o_.language.clone())
                    };
                    RowRight::Choice(name)
                }
                Opt::FontSize => RowRight::Stepper(format!("{}", o_.font_size)),
                Opt::InspectorFontSize => RowRight::Stepper(format!("{}", o_.inspector_font_size)),
                Opt::Spacing => RowRight::Slider(o_.spacing),
                Opt::ColorScheme => RowRight::Choice(crate::scheme::display_name(&o_.color_scheme)),
                Opt::InactiveDim => RowRight::Slider(o_.inactive_dim),
                Opt::CacheSize => RowRight::Stepper(format!("{} MiB", o_.cache_mb)),
                Opt::PreviewMemory => RowRight::Stepper(crate::settings::mib_text(o_.preview_mb.clamp(crate::settings::PREVIEW_MB_MIN, crate::settings::PREVIEW_MB_MAX))),
                Opt::KeyBindings => RowRight::Choice(match o_.key_bindings.len() {
                    0 => tr("keys.default"),
                    n => trf("keys.count", &[("count", &n)]),
                }),
                Opt::IgnoredExtensions => RowRight::Choice(match self.ignored_dlls().len() {
                    0 => tr("ignored.none"),
                    n => trf("ignored.count", &[("count", &n)]),
                }),
                Opt::LocaleFolder | Opt::ThemeFolder => RowRight::Choice(tr("opt.open")),
                _ => RowRight::None,
            }
        };
        let mut desc = tr(&format!("{}.desc", opt_key(o)));
        // What is counted without being listed is told, first: the
        // description is cut to one line.
        if let (Opt::IgnoredExtensions, Some(name)) = (o, self.ignored_automatically()) {
            desc = format!("{} {desc}", trf("ignored.automatic_note", &[("name", &name)]));
        }
        PRow {
            title: tr(opt_key(o)),
            desc: Some(desc),
            right,
            ..Default::default()
        }
    }

    fn change_option(&mut self, o: Opt, dir: i32, value: Option<f32>) {
        let d = if dir == 0 { 1 } else { dir };
        let o_ = &mut self.opts;
        if let Some(on) = flag_mut(o, o_) {
            *on = !*on;
            if o == Opt::FolderSizes {
                self.stats.clear();
            }
            return;
        }
        if step_choice_of(o, o_, d) {
            return;
        }
        match o {
            Opt::Language => {
                let mut codes: Vec<String> = vec!["auto".into()];
                codes.extend(i18n::languages().into_iter().map(|(c, _)| c));
                let at = codes.iter().position(|c| *c == o_.language);
                o_.language = codes[step_choice(codes.len(), at, d)].clone();
                i18n::set_language(&o_.language);
            }
            Opt::FontSize => o_.font_size = (o_.font_size + d as f32).clamp(*crate::settings::FONT_SIZES.start(), *crate::settings::FONT_SIZES.end()),
            Opt::InspectorFontSize => o_.inspector_font_size = (o_.inspector_font_size + d as f32).clamp(*crate::settings::INSPECTOR_FONT_SIZES.start(), *crate::settings::INSPECTOR_FONT_SIZES.end()),
            Opt::Spacing => o_.spacing = value.unwrap_or((o_.spacing + 0.1 * d as f32).clamp(0.0, 1.0)),
            Opt::InactiveDim => o_.inactive_dim = value.unwrap_or((o_.inactive_dim + 0.1 * d as f32).clamp(0.0, 1.0)),
            Opt::ColorScheme => {
                let all = crate::scheme::list();
                let at = all.iter().position(|a| a.0.eq_ignore_ascii_case(&o_.color_scheme));
                o_.color_scheme = all[step_choice(all.len(), at, d)].0.clone();
            }
            Opt::CacheSize => o_.cache_mb = doubled(o_.cache_mb, d, crate::settings::CACHE_MB_MIN, crate::settings::CACHE_MB_MAX),
            Opt::PreviewMemory => o_.preview_mb = doubled(o_.preview_mb, d, crate::settings::PREVIEW_MB_MIN, crate::settings::PREVIEW_MB_MAX),
            Opt::LocaleFolder => self.exec(Cmd::OpenConfigFolder),
            Opt::ThemeFolder => {
                if let Some(d) = crate::settings::config_dir() {
                    let dir = d.join("themes");
                    crate::scheme::prepare_folder(&dir);
                    let r = crate::platform::open_in_explorer(&dir);
                    self.handed(r);
                }
            }
            _ => {}
        }
    }

    /// Choices of an option shown as a dropdown: (label, selected, color sample).
    fn opt_choices(&self, o: Opt) -> Option<Vec<(String, bool, Option<Color32>)>> {
        let o_ = &self.opts;
        if let Some(list) = choice_list(o, o_) {
            return Some(list.into_iter().map(|(k, on)| (tr(k), on, None)).collect());
        }
        Some(match o {
            Opt::Language => {
                let mut v = vec![(tr("opt.language_auto"), o_.language == "auto", None)];
                v.extend(i18n::languages().into_iter().map(|(c, n)| (n, c == o_.language, None)));
                v
            }
            Opt::ColorScheme => crate::scheme::list()
                .into_iter()
                .map(|(id, name, bg)| (name, id.eq_ignore_ascii_case(&o_.color_scheme), Some(bg)))
                .collect(),
            _ => return None,
        })
    }

    fn set_choice(&mut self, o: Opt, i: usize) {
        let o_ = &mut self.opts;
        if set_choice_of(o, o_, i) {
            return;
        }
        match o {
            Opt::Language => {
                let mut codes: Vec<String> = vec!["auto".into()];
                codes.extend(i18n::languages().into_iter().map(|(c, _)| c));
                if let Some(c) = codes.get(i) {
                    o_.language = c.clone();
                    i18n::set_language(&o_.language);
                }
            }
            Opt::ColorScheme => {
                if let Some((id, _, _)) = crate::scheme::list().into_iter().nth(i) {
                    o_.color_scheme = id;
                }
            }
            _ => {}
        }
    }

    fn opt_is_default(&self, o: Opt) -> bool {
        let d = crate::settings::Options::default();
        let o_ = &self.opts;
        let near = |a: f32, b: f32| (a - b).abs() < 0.005;
        if let Some(on) = flag(o, o_) {
            return Some(on) == flag(o, &d);
        }
        if let Some(same) = choice_is(o, o_, &d) {
            return same;
        }
        match o {
            Opt::Language => o_.language == d.language,
            Opt::FontSize => near(o_.font_size, d.font_size),
            Opt::InspectorFontSize => near(o_.inspector_font_size, d.inspector_font_size),
            Opt::Spacing => near(o_.spacing, d.spacing),
            Opt::ColorScheme => o_.color_scheme == d.color_scheme,
            Opt::InactiveDim => near(o_.inactive_dim, d.inactive_dim),
            Opt::CacheSize => o_.cache_mb == d.cache_mb,
            Opt::PreviewMemory => o_.preview_mb == d.preview_mb,
            Opt::KeyBindings => o_.key_bindings.is_empty(),
            Opt::IgnoredExtensions => o_.ignored_shell_extensions.is_empty() && (!self.work_folders_unused || o_.load_work_folders_extension == d.load_work_folders_extension),
            _ => true,
        }
    }

    fn reset_opt(&mut self, o: Opt) {
        let d = crate::settings::Options::default();
        let o_ = &mut self.opts;
        if let (Some(on), Some(default)) = (flag_mut(o, o_), flag(o, &d)) {
            *on = default;
            if o == Opt::FolderSizes {
                self.stats.clear();
            }
            return;
        }
        if reset_choice(o, o_, &d) {
            return;
        }
        match o {
            Opt::Language => {
                o_.language = d.language;
                i18n::set_language(&o_.language);
            }
            Opt::FontSize => o_.font_size = d.font_size,
            Opt::InspectorFontSize => o_.inspector_font_size = d.inspector_font_size,
            Opt::Spacing => o_.spacing = d.spacing,
            Opt::ColorScheme => o_.color_scheme = d.color_scheme.clone(),
            Opt::InactiveDim => o_.inactive_dim = d.inactive_dim,
            Opt::CacheSize => o_.cache_mb = d.cache_mb,
            Opt::PreviewMemory => o_.preview_mb = d.preview_mb,
            Opt::KeyBindings => o_.key_bindings.clear(),
            Opt::IgnoredExtensions if !o_.ignored_shell_extensions.is_empty() || (self.work_folders_unused && o_.load_work_folders_extension != d.load_work_folders_extension) => {
                o_.ignored_shell_extensions.clear();
                o_.load_work_folders_extension = d.load_work_folders_extension;
                self.toast(tr("ignored.restart"), false);
            }
            _ => {}
        }
    }

    pub(super) fn options_palette(&mut self, ctx: &Context, mut st: palette::PaletteState, choice: Option<(u8, Rect, usize)>) -> Option<Popup> {
        let q = st.query.trim().to_lowercase();
        let mut rows: Rows<Opt> = Rows::default();
        let open_opt = choice.map(|(c, _, _)| OPTS[c as usize]);
        for o in OPTS {
            let mut row = self.option_row(o);
            let hl = match_name(&q, &row.title);
            if q.is_empty() || hl.is_some() || row.desc.as_ref().is_some_and(|d| d.to_lowercase().contains(&q)) {
                row.hl = hl.unwrap_or_default();
                row.reset = !self.opt_is_default(o);
                row.open = open_opt == Some(o);
                rows.push(row, o);
            }
        }
        let footer = vec![
            (vec!["Up", "Down"], tr("hint.navigate")),
            (vec!["Left", "Right"], tr("hint.change")),
            (vec!["Enter"], tr("hint.use")),
            (vec!["Escape"], tr("hint.dismiss")),
        ];
        let mut spec = self.spec("options", tr("palette.options"), footer, true);
        spec.inert = choice.is_some();
        let ev = palette::show(ctx, &self.pal, &mut st, &spec, rows.rows());
        // An open dropdown of choices owns the input.
        if let Some((ci, rect, mut sel)) = choice {
            let o = OPTS[ci as usize];
            let items: Vec<DItem> = self
                .opt_choices(o)
                .unwrap_or_default()
                .into_iter()
                .map(|(label, on, sw)| {
                    let d = DItem::new(label).radio(on);
                    match sw {
                        Some(c) => d.swatch(c),
                        None => d,
                    }
                })
                .collect();
            let pos = rect.left_bottom() + Vec2::new(0.0, 4.0);
            let next = match self.dropdown_ex(ctx, "optchoice", pos, &mut sel, &items, rect.width() + 16.0) {
                DResult::Close => None,
                DResult::Chose(i) => {
                    self.set_choice(o, i);
                    None
                }
                DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some((ci, rect, sel)),
            };
            return Some(Popup::Options { st, choice: next });
        }
        let mut choice = None;
        match ev {
            PEvent::Close => return None,
            PEvent::Activate(i) if rows[i] == Opt::KeyBindings => {
                return Some(Popup::KeyList { st: palette::PaletteState::default() });
            }
            PEvent::Activate(i) if rows[i] == Opt::IgnoredExtensions => {
                return Some(Popup::IgnoredExtensions { st: palette::PaletteState::default(), probed: false });
            }
            PEvent::Activate(i) => {
                let o = rows[i];
                let anchor = st.anchors.iter().find(|(r, _)| *r == i).map(|(_, rect)| *rect);
                match (self.opt_choices(o), anchor) {
                    (Some(list), Some(rect)) => {
                        let sel = list.iter().position(|(_, on, _)| *on).unwrap_or(0);
                        let ci = OPTS.iter().position(|x| *x == o).unwrap_or(0) as u8;
                        choice = Some((ci, rect, sel));
                    }
                    _ => self.change_option(o, 0, None),
                }
            }
            // The folder rows open on Enter alone (the arrows change values).
            PEvent::Left(i) | PEvent::Right(i) if matches!(rows[i], Opt::LocaleFolder | Opt::ThemeFolder) => {}
            PEvent::Left(i) => self.change_option(rows[i], -1, None),
            PEvent::Right(i) => self.change_option(rows[i], 1, None),
            PEvent::SetValue(i, v) => self.change_option(rows[i], 0, Some(v)),
            PEvent::Reset(i) => self.reset_opt(rows[i]),
            _ => {}
        }
        Some(Popup::Options { st, choice })
    }

    /// Every command with its keys: choosing one changes its keys.
    pub(super) fn key_list_palette(&mut self, ctx: &Context, mut st: palette::PaletteState) -> Option<Popup> {
        let q = st.query.trim().to_lowercase();
        let mut rows: Rows<Option<Cmd>> = Rows::default();
        for cat in Cat::ALL {
            let mut header = Some(PRow { header: true, expanded: true, icon: RowIcon::Glyph(cat.glyph()), title: tr(cat.key()), ..Default::default() });
            for info in commands::ALL.iter().filter(|i| i.cat == cat) {
                let title = tr(&format!("cmd.{}", info.id));
                let chips = commands::chips(info.cmd);
                let hl = match_name(&q, &title);
                if !q.is_empty() && hl.is_none() && !chips.iter().any(|c| c.to_lowercase().contains(&q)) {
                    continue;
                }
                // Searching: one list, each row with its category.
                if q.is_empty() {
                    if let Some(h) = header.take() {
                        rows.push(h, None);
                    }
                }
                rows.push(PRow {
                    title,
                    hl: hl.unwrap_or_default(),
                    right: RowRight::Chips(chips),
                    reset: self.opts.key_bindings.contains_key(info.id),
                    indent: if q.is_empty() { 14.0 } else { 0.0 },
                    category: (!q.is_empty()).then(|| (cat.glyph(), tr(cat.key()))),
                    ..Default::default()
                }, Some(info.cmd));
            }
        }
        // Opened: the first command, not its category.
        if !st.opened && q.is_empty() {
            st.select(1);
        }
        let mut spec = self.spec("keylist", tr("keys.list_placeholder"), self.basic_footer(), false);
        spec.title = Some(tr("keys.list_title"));
        match palette::show(ctx, &self.pal, &mut st, &spec, rows.rows()) {
            PEvent::Close => return Some(Popup::Options { st: palette::PaletteState::default(), choice: None }),
            PEvent::Activate(i) => {
                if let Some(Some(cmd)) = rows.get(i) {
                    return Some(Popup::KeyEdit { cmd: *cmd, st: palette::PaletteState::default(), capture: false, pending: None, from_list: true });
                }
            }
            PEvent::Reset(i) => {
                if let Some(Some(cmd)) = rows.get(i) {
                    self.opts.key_bindings.remove(commands::info(*cmd).id);
                    self.save_options();
                }
            }
            _ => {}
        }
        Some(Popup::KeyList { st })
    }

    /// The keys of one command: removing them, adding one (pressed next),
    /// going back to the default ones.
    pub(super) fn key_edit_palette(&mut self, ctx: &Context, cmd: Cmd, mut st: palette::PaletteState, mut capture: bool, mut pending: Option<String>, from_list: bool) -> Option<Popup> {
        enum Target {
            None,
            Remove(String),
            Add,
            Reset,
            Replace,
            Cancel,
        }
        let id = commands::info(cmd).id;
        let back = || {
            if from_list {
                Popup::KeyList { st: palette::PaletteState::default() }
            } else {
                Popup::Commands { st: palette::PaletteState::default(), open_cat: Some(commands::info(cmd).cat) }
            }
        };
        // The row to choose once the rows are made: "Add a key" after one was
        // pressed, "Cancel" when it belongs to another command.
        let mut choose: Option<Target> = None;
        if !st.opened {
            choose = Some(Target::Remove(String::new()));
        }
        if capture {
            if let Some(press) = self.capture_key(ctx) {
                capture = false;
                choose = Some(Target::Add);
                if let Some(b) = press {
                    let k = b.name();
                    if b.types_text() {
                        self.toast(tr("keys.needs_modifier"), true);
                    } else if !commands::keyboard_keys(cmd).contains(&k) {
                        if commands::conflicts(&k, cmd).is_empty() {
                            self.add_key(cmd, &k);
                        } else {
                            pending = Some(k);
                            choose = Some(Target::Cancel);
                        }
                    }
                }
            }
        }
        st.query.clear();
        let mut rows = Rows::default();
        if let Some(k) = &pending {
            let names: Vec<String> = commands::conflicts(k, cmd).into_iter().map(|c| tr(&format!("cmd.{}", commands::info(c).id))).collect();
            rows.push(PRow {
                icon: RowIcon::Glyph(glyph::KEYBOARD),
                title: trf("keys.conflict", &[("key", &commands::chip(k)), ("names", &names.join(" / "))]),
                enabled: false,
                ..Default::default()
            }, Target::None);
            rows.push(PRow { icon: RowIcon::Glyph(glyph::ACCEPT), title: tr("keys.replace"), ..Default::default() }, Target::Replace);
            rows.push(PRow { icon: RowIcon::Glyph(glyph::CLOSE), title: tr("keys.cancel"), ..Default::default() }, Target::Cancel);
        } else if capture {
            rows.push(PRow { icon: RowIcon::Glyph(glyph::KEYBOARD), title: tr("keys.press"), desc: Some(tr("keys.press.desc")), ..Default::default() }, Target::None);
        } else {
            rows.push(PRow { header: true, expanded: true, icon: RowIcon::Glyph(glyph::KEYBOARD), title: tr("keys.assigned"), ..Default::default() }, Target::None);
            let all = commands::keys(cmd);
            for k in &all {
                if commands::is_fixed(k) {
                    rows.push(PRow { title: commands::chip(k), desc: Some(tr("keys.fixed")), enabled: false, indent: 14.0, ..Default::default() }, Target::None);
                } else {
                    let taken = commands::parse_binding(k).is_some_and(|b| b.taken_by_listing());
                    let desc = if taken { format!("{}  |  {}", tr("keys.remove_hint"), tr("keys.taken")) } else { tr("keys.remove_hint") };
                    rows.push(PRow { title: commands::chip(k), desc: Some(desc), action: Some(glyph::CLOSE), indent: 14.0, ..Default::default() }, Target::Remove(k.clone()));
                }
            }
            if all.is_empty() {
                rows.push(PRow { title: tr("keys.none"), enabled: false, indent: 14.0, ..Default::default() }, Target::None);
            }
            rows.push(PRow { icon: RowIcon::Glyph(glyph::ADD), title: tr("keys.add"), desc: Some(tr("keys.add.desc")), ..Default::default() }, Target::Add);
            let defaults: Vec<String> = commands::default_keyboard_keys(cmd).iter().map(|k| commands::chip(k)).collect();
            let defaults = if defaults.is_empty() { tr("keys.none") } else { defaults.join("  ") };
            rows.push(PRow {
                icon: RowIcon::Glyph(glyph::RESET),
                title: tr("keys.reset"),
                desc: Some(trf("keys.reset.desc", &[("keys", &defaults)])),
                enabled: self.opts.key_bindings.contains_key(id),
                ..Default::default()
            }, Target::Reset);
        }
        if let Some(want) = choose {
            let at = rows.position(|t| matches!((t, &want), (Target::Remove(_), Target::Remove(_)) | (Target::Add, Target::Add) | (Target::Cancel, Target::Cancel)));
            let at = at.or_else(|| rows.position(|t| matches!(t, Target::Add)));
            if let Some(at) = at {
                st.select(at);
            }
        }
        let mut spec = self.spec("keyedit", String::new(), self.basic_footer(), false);
        spec.title = Some(trf("keys.title", &[("name", &tr(&format!("cmd.{id}")))]));
        let ev = palette::show(ctx, &self.pal, &mut st, &spec, rows.rows());
        if capture {
            return Some(Popup::KeyEdit { cmd, st, capture, pending, from_list });
        }
        match ev {
            PEvent::Close if pending.is_some() => {
                pending = None;
                st.select(add_row(cmd));
            }
            PEvent::Close | PEvent::Back => return Some(back()),
            PEvent::Activate(i) | PEvent::Action(i) => match rows.get(i) {
                Some(Target::Remove(k)) => {
                    commands::remove_key(&mut self.opts.key_bindings, cmd, k);
                    self.save_options();
                }
                Some(Target::Add) => {
                    capture = true;
                    st.select(0);
                }
                Some(Target::Reset) if self.opts.key_bindings.contains_key(id) => {
                    self.opts.key_bindings.remove(id);
                    self.save_options();
                }
                Some(Target::Replace) => {
                    if let Some(k) = pending.take() {
                        for other in commands::conflicts(&k, cmd) {
                            commands::remove_key(&mut self.opts.key_bindings, other, &k);
                        }
                        self.add_key(cmd, &k);
                    }
                    st.select(add_row(cmd));
                }
                Some(Target::Cancel) => {
                    pending = None;
                    st.select(add_row(cmd));
                }
                _ => {}
            },
            _ => {}
        }
        Some(Popup::KeyEdit { cmd, st, capture, pending, from_list })
    }

    /// Adds a key to a command, saying so when the listing may take it.
    fn add_key(&mut self, cmd: Cmd, k: &str) {
        commands::add_key(&mut self.opts.key_bindings, cmd, k);
        self.save_options();
        if commands::parse_binding(k).is_some_and(|b| b.taken_by_listing()) {
            self.toast(tr("keys.taken"), false);
        }
    }

    /// The key pressed while waiting for one (taken from egui's input):
    /// Some(None) when Escape gave up, None while nothing was pressed.
    fn capture_key(&mut self, ctx: &Context) -> Option<Option<commands::Binding>> {
        let (events, mods) = ctx.input_mut(|i| {
            let events = i.events.clone();
            i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_)));
            (events, i.modifiers)
        });
        let insert = crate::platform::key_down(crate::app::VK_INSERT);
        for ev in events {
            let press = match ev {
                egui::Event::Key { key: Key::Escape, pressed: true, modifiers, .. } if !modifiers.ctrl && !modifiers.alt && !modifiers.shift => return Some(None),
                egui::Event::Key { key, physical_key, pressed: true, repeat: false, modifiers } => commands::Binding::from_press(key, physical_key, modifiers),
                // egui turns these keys into clipboard events.
                egui::Event::Copy => commands::Binding::from_press(if insert { Key::Insert } else { Key::C }, None, mods),
                egui::Event::Cut => commands::Binding::from_press(if crate::platform::key_down(crate::app::VK_DELETE) { Key::Delete } else { Key::X }, None, mods),
                egui::Event::Paste(_) => commands::Binding::from_press(if insert { Key::Insert } else { Key::V }, None, mods),
                _ => None,
            };
            if press.is_some() {
                return Some(press);
            }
        }
        // Without text on the clipboard egui sends nothing for Ctrl+V.
        if (mods.ctrl || mods.command) && crate::platform::key_down(crate::app::VK_V) {
            return Some(commands::Binding::from_press(Key::V, None, mods));
        }
        None
    }

    /// One line on a shell extension DLL: the items it adds to the context
    /// menu (as last seen), its class names and what they are registered for.
    fn ext_desc(&self, d: Option<&crate::shell_block::ExtDll>) -> String {
        use crate::shell_block::Role;
        let Some(d) = d else { return tr("ignored.not_registered") };
        let mut parts = Vec::new();
        let menus: Vec<&crate::shell_block::ExtClass> = d.classes.iter().filter(|c| c.roles.contains(&Role::ContextMenu)).collect();
        if !menus.is_empty() {
            let known: Vec<&Vec<String>> = menus.iter().filter_map(|c| self.state.extension_items.get(&c.clsid)).collect();
            let items: Vec<String> = known.iter().flat_map(|v| v.iter().cloned()).collect();
            if !items.is_empty() {
                parts.push(trf("ignored.items", &[("items", &items.join(", "))]));
            } else if self.ext_probing {
                parts.push(tr("ignored.probing"));
            } else if !known.is_empty() {
                parts.push(tr("ignored.no_items"));
            }
        }
        let first = d.classes.first().map(|c| c.name.clone()).unwrap_or_default();
        parts.push(if d.classes.len() > 1 {
            trf("ignored.more_classes", &[("name", &first), ("count", &(d.classes.len() - 1))])
        } else {
            first
        });
        let roles: std::collections::BTreeSet<Role> = d.classes.iter().flat_map(|c| c.roles.iter().copied()).collect();
        parts.push(roles.iter().map(|r| tr(r.label_key())).collect::<Vec<_>>().join("・"));
        if let Some(folder) = Path::new(&d.path).parent() {
            parts.push(folder.display().to_string());
        }
        parts.join("  |  ")
    }

    /// Edits the shell extensions kept out of FileR (`shell_block`). Each
    /// extension shows what it is registered for and which context menu
    /// items it adds, so one can tell what ignoring it removes.
    pub(super) fn ignored_extensions_palette(&mut self, ctx: &Context, mut st: palette::PaletteState, mut probed: bool) -> Option<Popup> {
        enum Target {
            None,
            Add(String),
            Remove(String),
            /// Loads Work Folders' extension, kept out without being listed.
            Load,
            /// Keeps Work Folders' extension out again where it is unused.
            Automatic,
        }
        self.ensure_ext_scan();
        if !probed && self.ext_scan.is_some() {
            self.probe_extensions();
            probed = true;
        }
        let scan = self.ext_scan.clone();
        let find = |file: &str| scan.as_ref().and_then(|s| s.iter().find(|d| d.file.eq_ignore_ascii_case(file)));
        let q = st.query.trim().to_string();
        let ql = q.to_lowercase();
        let listed = self.opts.ignored_shell_extensions.clone();
        // Work Folders' extension where it is kept out unless loaded (and
        // not listed): whether the options load it. It has a row of its own
        // switching that, and is not offered to be listed.
        let work_folders = crate::shell_block::WORK_FOLDERS;
        let work_folders_loaded = (self.work_folders_unused && !listed.iter().any(|l| l.trim().eq_ignore_ascii_case(work_folders))).then_some(self.opts.load_work_folders_extension);
        let is_listed = |name: &str| listed.iter().map(String::as_str).chain(work_folders_loaded.map(|_| work_folders)).any(|l| l.eq_ignore_ascii_case(name));
        let matches = |d: &crate::shell_block::ExtDll| -> Option<Vec<(usize, usize)>> {
            if let Some(hl) = match_name(&ql, &d.file) {
                return Some(hl);
            }
            d.classes.iter().any(|c| c.name.to_lowercase().contains(&ql)).then(Vec::new)
        };
        let mut rows = Rows::default();
        // A full DLL file name ("Example64.dll") can be added as typed.
        if ql.ends_with(".dll") && !is_listed(&q) && !q.contains(['\\', '/']) {
            rows.push(PRow { icon: RowIcon::Glyph(glyph::ADD), title: trf("ignored.add", &[("name", &q)]), ..Default::default() }, Target::Add(q.clone()));
        }
        rows.push(PRow { header: true, expanded: true, icon: RowIcon::Glyph(glyph::CLOSE), title: tr("ignored.listed"), ..Default::default() }, Target::None);
        for name in &listed {
            if let Some(hl) = match_name(&ql, name) {
                let desc = format!("{}  |  {}", tr("ignored.remove_hint"), self.ext_desc(find(name)));
                rows.push(PRow { icon: RowIcon::Glyph(glyph::EXTENSION), title: name.clone(), hl, desc: Some(desc), indent: 14.0, ..Default::default() }, Target::Remove(name.clone()));
            }
        }
        if let Some(loaded) = work_folders_loaded {
            if let Some(hl) = match_name(&ql, work_folders) {
                let (title, hint, target) = if loaded {
                    ("ignored.loaded", "ignored.loaded_hint", Target::Automatic)
                } else {
                    ("ignored.automatic", "ignored.automatic_hint", Target::Load)
                };
                let desc = format!("{}  |  {}", tr(hint), self.ext_desc(find(work_folders)));
                let title = trf(title, &[("name", &work_folders)]);
                rows.push(PRow { icon: RowIcon::Glyph(glyph::EXTENSION), title, hl, desc: Some(desc), indent: 14.0, ..Default::default() }, target);
            }
        }
        match &scan {
            None => {
                rows.push(PRow { title: tr("ignored.scanning"), enabled: false, indent: 14.0, ..Default::default() }, Target::None);
            }
            Some(all) => {
                use crate::shell_block::Role;
                let sections = [
                    ("ignored.third_party", false),
                    ("ignored.windows", true),
                ];
                for (key, windows) in sections {
                    rows.push(PRow { header: true, expanded: true, icon: RowIcon::Glyph(glyph::EXTENSION), title: tr(key), ..Default::default() }, Target::None);
                    for d in all.iter().filter(|d| d.windows == windows && !is_listed(&d.file)) {
                        // Windows' own extensions are many; only list the menu ones.
                        if windows && !d.classes.iter().any(|c| c.roles.contains(&Role::ContextMenu)) {
                            continue;
                        }
                        let Some(hl) = matches(d) else { continue };
                        rows.push(PRow { icon: RowIcon::Glyph(glyph::ADD), title: d.file.clone(), hl, desc: Some(self.ext_desc(Some(d))), indent: 14.0, ..Default::default() }, Target::Add(d.file.clone()));
                    }
                }
            }
        }
        let mut spec = self.spec("ignored", tr("ignored.placeholder"), self.basic_footer(), false);
        let mut title = trf("ignored.status", &[("count", &crate::shell_block::blocked_classes())]);
        if let Some(name) = &self.ext_sample {
            title.push(' ');
            title.push_str(&trf("ignored.sample", &[("name", name)]));
        }
        spec.title = Some(title);
        match palette::show(ctx, &self.pal, &mut st, &spec, rows.rows()) {
            PEvent::Close => return Some(Popup::Options { st: palette::PaletteState::default(), choice: None }),
            PEvent::Activate(i) => match rows.get(i) {
                Some(Target::Add(name)) => {
                    self.opts.ignored_shell_extensions.push(name.clone());
                    self.save_options();
                    st.query.clear();
                    self.toast(tr("ignored.restart"), false);
                }
                Some(Target::Remove(name)) => {
                    self.opts.ignored_shell_extensions.retain(|l| l != name);
                    self.save_options();
                    self.toast(tr("ignored.restart"), false);
                }
                Some(Target::Load) => {
                    self.opts.load_work_folders_extension = true;
                    self.save_options();
                    self.toast(tr("ignored.restart"), false);
                }
                Some(Target::Automatic) => {
                    self.opts.load_work_folders_extension = false;
                    self.save_options();
                    self.toast(tr("ignored.restart"), false);
                }
                _ => {}
            },
            _ => {}
        }
        Some(Popup::IgnoredExtensions { st, probed })
    }

    /// From a context menu item: finds the shell extension that adds it
    /// (from earlier lookups, or by looking at this menu now) and offers to
    /// ignore it.
    pub(super) fn ignore_item_palette(
        &mut self,
        ctx: &Context,
        mut st: palette::PaletteState,
        label: String,
        target: crate::shell_menu::Target,
        mut probing: bool,
        mut found: Option<Option<String>>,
    ) -> Option<Popup> {
        self.ensure_ext_scan();
        if found.is_none() && self.ext_scan.is_some() {
            if let Some(dll) = self.extension_of_item(&label) {
                found = Some(Some(dll));
            } else if !probing {
                self.probe_target(target.clone());
                probing = true;
            } else if !self.ext_probing {
                found = Some(None);
            }
        }
        let mut rows: Rows<Option<String>> = Rows::default();
        let message = match &found {
            None => trf("ignore_item.finding", &[("label", &label)]),
            Some(None) => trf("ignore_item.not_found", &[("label", &label)]),
            Some(Some(dll)) => trf("ignore_item.found", &[("label", &label), ("dll", dll)]),
        };
        if let Some(Some(dll)) = &found {
            let info = self.ext_scan.as_ref().and_then(|s| s.iter().find(|d| d.file.eq_ignore_ascii_case(dll)).cloned());
            rows.push(PRow {
                icon: RowIcon::Glyph(glyph::BLOCKED),
                title: trf("ignore_item.ignore", &[("dll", dll)]),
                desc: Some(format!("{}  |  {}", tr("ignore_item.ignore_desc"), self.ext_desc(info.as_ref()))),
                ..Default::default()
            }, Some(dll.clone()));
        }
        let last = if matches!(found, Some(None)) { "ignore_item.close" } else { "ignore_item.cancel" };
        rows.push(PRow { icon: RowIcon::Glyph(glyph::CLOSE), title: tr(last), ..Default::default() }, None);
        let mut spec = self.spec("ignore_item", message.clone(), self.basic_footer(), false);
        spec.title = Some(message);
        match palette::show(ctx, &self.pal, &mut st, &spec, rows.rows()) {
            PEvent::Close => return None,
            PEvent::Activate(i) => {
                if let Some(Some(dll)) = rows.get(i) {
                    if !self.opts.ignored_shell_extensions.iter().any(|l| l.eq_ignore_ascii_case(dll)) {
                        self.opts.ignored_shell_extensions.push(dll.clone());
                        self.save_options();
                    }
                    self.toast(tr("ignored.restart"), false);
                }
                return None;
            }
            _ => {}
        }
        if found.is_none() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        Some(Popup::IgnoreItem { st, label, target, probing, found })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Kind {
        /// In `flags!`.
        Flag,
        /// In `choices!`.
        Choice,
        /// Neither: the six functions' own arms.
        Other,
    }

    /// Every option and its kind, in a match with no `_`: an option added to
    /// `Opt` and not here does not compile.
    macro_rules! every_opt {
        ($($o:ident: $k:ident),* $(,)?) => {
            fn kind(o: Opt) -> Kind {
                match o {
                    $(Opt::$o => Kind::$k,)*
                }
            }

            const EVERY_OPT: &[Opt] = &[$(Opt::$o),*];
        };
    }

    every_opt! {
        Language: Other,
        FontSize: Other,
        InspectorFontSize: Other,
        InspectorGrowsWindow: Flag,
        Spacing: Other,
        Animations: Flag,
        RoundCorners: Flag,
        FollowSystem: Flag,
        ColorScheme: Other,
        AlternatingRows: Flag,
        InactiveDim: Other,
        ShowExtensions: Flag,
        ShowHidden: Flag,
        ShowSystem: Flag,
        Breadcrumbs: Flag,
        FolderSizes: Flag,
        Thumbnails: Choice,
        CacheSize: Other,
        PreviewMemory: Other,
        StoreRecents: Choice,
        SelectionBoxes: Flag,
        SingleClick: Flag,
        SidebarSingleClick: Flag,
        DoubleClickParent: Flag,
        ClickSelect: Choice,
        ShowTooltips: Flag,
        Overscroll: Flag,
        ReverseScroll: Flag,
        SmoothScroll: Flag,
        SidebarSmoothScroll: Flag,
        CharKey: Choice,
        NewTab: Choice,
        NewWindow: Choice,
        ExplorerMenu: Flag,
        Startup: Choice,
        ConfirmDelete: Flag,
        CheckUpdates: Flag,
        KeyBindings: Other,
        IgnoredExtensions: Other,
        LocaleFolder: Other,
        ThemeFolder: Other,
    }

    /// Every value of an enum, from a match with no `_`: a value added to the
    /// enum and not here does not compile.
    macro_rules! every_value {
        ($t:ty { $($v:ident),* $(,)? }) => {{
            fn known(v: $t) {
                match v {
                    $(<$t>::$v => (),)*
                }
            }
            let _ = known;
            [$(<$t>::$v),*]
        }};
    }

    /// The sizes stepped through are doubled or halved, within their
    /// bounds (the thumbnails' cache, the memory of a picture drawn, #623).
    #[test]
    fn a_size_steps_by_doubling_within_its_bounds() {
        let preview = |v, d| doubled(v, d, crate::settings::PREVIEW_MB_MIN, crate::settings::PREVIEW_MB_MAX);
        assert_eq!([preview(1024, 1), preview(1024, -1), preview(512, -1), preview(16384, 1), preview(100_000, -1), preview(0, 1)], [2048, 512, 512, 16384, 8192, 1024]);
        let cache = |v, d| doubled(v, d, crate::settings::CACHE_MB_MIN, crate::settings::CACHE_MB_MAX);
        assert_eq!([cache(256, 1), cache(128, -1), cache(4096, 1)], [512, 128, 4096]);
    }

    /// Every option is in the palette once, and is in `flags!`, in
    /// `choices!` or in neither, as `every_opt!` says.
    #[test]
    fn every_option_is_defined_in_one_place() {
        let d = crate::settings::Options::default();
        assert_eq!(OPTS.len(), EVERY_OPT.len());
        for o in EVERY_OPT {
            assert_eq!(OPTS.iter().filter(|p| *p == o).count(), 1, "{o:?}");
            assert_eq!(flag(*o, &d).is_some(), kind(*o) == Kind::Flag, "{o:?}");
            assert_eq!(choice_list(*o, &d).is_some(), kind(*o) == Kind::Choice, "{o:?}");
        }
    }

    /// The list of each option chosen from a list has every value of its
    /// enum, once.
    #[test]
    fn every_value_is_in_its_list() {
        fn same<T: PartialEq + std::fmt::Debug>(list: &[(T, &str)], every: &[T]) {
            assert_eq!(list.len(), every.len(), "{every:?}");
            for v in every {
                assert_eq!(list.iter().filter(|(l, _)| l == v).count(), 1, "{v:?}");
            }
        }
        same(&CLICK_SELECT, &every_value!(ClickSelect { Name, Row }));
        same(&THUMBS, &every_value!(crate::settings::Thumbnails { Always, LocalDisk, Never }));
        same(&RECENTS, &every_value!(crate::settings::StoreRecents { Persistent, Session, Off }));
        same(&NEW_WINDOW, &every_value!(NewWindowShow { ThisPc, Home }));
        same(&NEW_TAB, &every_value!(NewTabShow { Current, Home, ThisPc }));
        same(&STARTUP, &every_value!(Startup { LastSession, Home, ThisPc }));
        same(&CHAR_KEY, &every_value!(CharKeyAction { TypeInFilter, JumpToName, Ignore }));
    }

    /// Changing an option (on or off, or chosen from a list) changes one
    /// field of the options, and resetting it gives the default back.
    #[test]
    fn an_option_changes_one_field_and_resets() {
        let d = crate::settings::Options::default();
        let fields = |o: &crate::settings::Options| match serde_json::to_value(o).unwrap() {
            serde_json::Value::Object(m) => m,
            _ => unreachable!(),
        };
        for o in OPTS {
            let mut changed = d.clone();
            if let Some(on) = flag_mut(o, &mut changed) {
                *on = !*on;
            } else if !step_choice_of(o, &mut changed, 1) {
                continue;
            }
            let (before, after) = (fields(&d), fields(&changed));
            let diff = before.iter().filter(|(k, v)| after.get(k.as_str()) != Some(v)).count();
            assert_eq!(diff, 1, "{o:?}");
            assert_eq!(choice_is(o, &changed, &d), choice_name(o, &d).map(|_| false), "{o:?}");
            let mut back = changed.clone();
            match (flag_mut(o, &mut back), flag(o, &d)) {
                (Some(on), Some(default)) => *on = default,
                _ => assert!(reset_choice(o, &mut back, &d), "{o:?}"),
            }
            assert_eq!(back, d, "{o:?}");
        }
    }
}
