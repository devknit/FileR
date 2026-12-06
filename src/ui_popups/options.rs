//! The options palette, and those it opens: the keys of the commands,
//! the shell extensions to ignore.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Opt {
    Language,
    FontSize,
    InspectorFontSize,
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
const OPTS: [Opt; 39] = [
    Opt::Language,
    Opt::FontSize,
    Opt::InspectorFontSize,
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

const CLICK_SELECT: [ClickSelect; 2] = [ClickSelect::Name, ClickSelect::Row];

fn click_select_key(c: ClickSelect) -> &'static str {
    match c {
        ClickSelect::Name => "opt.click_select.name",
        ClickSelect::Row => "opt.click_select.row",
    }
}

const THUMBS: [crate::settings::Thumbnails; 3] =
    [crate::settings::Thumbnails::Always, crate::settings::Thumbnails::LocalDisk, crate::settings::Thumbnails::Never];

fn thumbs_key(t: crate::settings::Thumbnails) -> &'static str {
    match t {
        crate::settings::Thumbnails::Always => "opt.thumbnails.always",
        crate::settings::Thumbnails::LocalDisk => "opt.thumbnails.local",
        crate::settings::Thumbnails::Never => "opt.thumbnails.never",
    }
}

const RECENTS: [crate::settings::StoreRecents; 3] =
    [crate::settings::StoreRecents::Persistent, crate::settings::StoreRecents::Session, crate::settings::StoreRecents::Off];

fn recents_key(t: crate::settings::StoreRecents) -> &'static str {
    match t {
        crate::settings::StoreRecents::Persistent => "opt.store_recents.persistent",
        crate::settings::StoreRecents::Session => "opt.store_recents.session",
        crate::settings::StoreRecents::Off => "opt.store_recents.off",
    }
}

const NEW_WINDOW: [NewWindowShow; 2] = [NewWindowShow::ThisPc, NewWindowShow::Home];

fn new_window_key(t: NewWindowShow) -> &'static str {
    match t {
        NewWindowShow::ThisPc => "place.this_pc",
        NewWindowShow::Home => "opt.location.home",
    }
}

fn opt_key(o: Opt) -> &'static str {
    match o {
        Opt::Language => "opt.language",
        Opt::FontSize => "opt.font_size",
        Opt::InspectorFontSize => "opt.inspector_font_size",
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

impl App {
    // ------------------------------------------------------------ options

    fn option_row(&self, o: Opt) -> PRow {
        let o_ = &self.opts;
        let onoff = RowRight::Switch;
        let right = match o {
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
            Opt::Animations => onoff(o_.animations),
            Opt::ShowTooltips => onoff(o_.show_tooltips),
            Opt::Overscroll => onoff(o_.overscroll),
            Opt::ReverseScroll => onoff(o_.reverse_scroll),
            Opt::SmoothScroll => onoff(o_.smooth_scroll),
            Opt::SidebarSmoothScroll => onoff(o_.sidebar_smooth_scroll),
            Opt::RoundCorners => onoff(o_.round_corners),
            Opt::FollowSystem => onoff(o_.follow_system_theme),
            Opt::ColorScheme => RowRight::Choice(crate::scheme::display_name(&o_.color_scheme)),
            Opt::AlternatingRows => onoff(o_.alternating_rows),
            Opt::InactiveDim => RowRight::Slider(o_.inactive_dim),
            Opt::ShowExtensions => onoff(o_.show_extensions),
            Opt::ShowHidden => onoff(o_.show_hidden),
            Opt::ShowSystem => onoff(o_.show_system),
            Opt::Breadcrumbs => onoff(o_.path_breadcrumbs),
            Opt::FolderSizes => onoff(o_.folder_sizes),
            Opt::Thumbnails => RowRight::Choice(tr(thumbs_key(o_.thumbnails))),
            Opt::CacheSize => RowRight::Stepper(format!("{} MiB", o_.cache_mb)),
            Opt::StoreRecents => RowRight::Choice(tr(recents_key(o_.store_recents))),
            Opt::SelectionBoxes => onoff(o_.show_selection_boxes),
            Opt::SingleClick => onoff(o_.single_click_open),
            Opt::SidebarSingleClick => onoff(o_.sidebar_single_click_open),
            Opt::DoubleClickParent => onoff(o_.double_click_parent),
            Opt::ClickSelect => RowRight::Choice(tr(click_select_key(o_.click_select))),
            Opt::CharKey => RowRight::Choice(tr(match o_.char_key_action {
                CharKeyAction::TypeInFilter => "opt.char_key.filter",
                CharKeyAction::JumpToName => "opt.char_key.jump",
                CharKeyAction::Ignore => "opt.char_key.ignore",
            })),
            Opt::NewTab => RowRight::Choice(tr(match o_.new_tab_show {
                NewTabShow::Current => "opt.location.current",
                NewTabShow::Home => "opt.location.home",
                NewTabShow::ThisPc => "place.this_pc",
            })),
            Opt::NewWindow => RowRight::Choice(tr(new_window_key(o_.new_window_show))),
            Opt::Startup => RowRight::Choice(tr(match o_.startup {
                Startup::LastSession => "opt.location.last_session",
                Startup::Home => "opt.location.home",
                Startup::ThisPc => "place.this_pc",
            })),
            Opt::ExplorerMenu => onoff(o_.explorer_menu),
            Opt::ConfirmDelete => onoff(o_.confirm_delete),
            Opt::CheckUpdates => onoff(o_.check_updates),
            Opt::KeyBindings => RowRight::Choice(match o_.key_bindings.len() {
                0 => tr("keys.default"),
                n => trf("keys.count", &[("count", &n)]),
            }),
            Opt::IgnoredExtensions => RowRight::Choice(match o_.ignored_shell_extensions.len() {
                0 => tr("ignored.none"),
                n => trf("ignored.count", &[("count", &n)]),
            }),
            Opt::LocaleFolder | Opt::ThemeFolder => RowRight::Choice(tr("opt.open")),
        };
        PRow {
            title: tr(opt_key(o)),
            desc: Some(tr(&format!("{}.desc", opt_key(o)))),
            right,
            ..Default::default()
        }
    }

    fn change_option(&mut self, o: Opt, dir: i32, value: Option<f32>) {
        let d = if dir == 0 { 1 } else { dir };
        let o_ = &mut self.opts;
        match o {
            Opt::Language => {
                let mut codes: Vec<String> = vec!["auto".into()];
                codes.extend(i18n::languages().into_iter().map(|(c, _)| c));
                let at = codes.iter().position(|c| *c == o_.language);
                o_.language = codes[step_choice(codes.len(), at, d)].clone();
                i18n::set_language(&o_.language);
            }
            Opt::FontSize => o_.font_size = (o_.font_size + d as f32).clamp(7.0, 20.0),
            Opt::InspectorFontSize => o_.inspector_font_size = (o_.inspector_font_size + d as f32).clamp(7.0, 24.0),
            Opt::Spacing => o_.spacing = value.unwrap_or((o_.spacing + 0.1 * d as f32).clamp(0.0, 1.0)),
            Opt::InactiveDim => o_.inactive_dim = value.unwrap_or((o_.inactive_dim + 0.1 * d as f32).clamp(0.0, 1.0)),
            Opt::RoundCorners => o_.round_corners = !o_.round_corners,
            Opt::Animations => o_.animations = !o_.animations,
            Opt::ShowTooltips => o_.show_tooltips = !o_.show_tooltips,
            Opt::Overscroll => o_.overscroll = !o_.overscroll,
            Opt::ReverseScroll => o_.reverse_scroll = !o_.reverse_scroll,
            Opt::SmoothScroll => o_.smooth_scroll = !o_.smooth_scroll,
            Opt::SidebarSmoothScroll => o_.sidebar_smooth_scroll = !o_.sidebar_smooth_scroll,
            Opt::FollowSystem => o_.follow_system_theme = !o_.follow_system_theme,
            Opt::ColorScheme => {
                let all = crate::scheme::list();
                let at = all.iter().position(|a| a.0.eq_ignore_ascii_case(&o_.color_scheme));
                o_.color_scheme = all[step_choice(all.len(), at, d)].0.clone();
            }
            Opt::AlternatingRows => o_.alternating_rows = !o_.alternating_rows,
            Opt::ShowExtensions => o_.show_extensions = !o_.show_extensions,
            Opt::ShowHidden => o_.show_hidden = !o_.show_hidden,
            Opt::ShowSystem => o_.show_system = !o_.show_system,
            Opt::Breadcrumbs => o_.path_breadcrumbs = !o_.path_breadcrumbs,
            Opt::FolderSizes => {
                o_.folder_sizes = !o_.folder_sizes;
                self.stats.clear();
            }
            Opt::Thumbnails => o_.thumbnails = next_choice(&THUMBS, o_.thumbnails, d),
            Opt::StoreRecents => o_.store_recents = next_choice(&RECENTS, o_.store_recents, d),
            Opt::CacheSize => {
                // Doubling or halving, within the bounds.
                let v = if d > 0 { o_.cache_mb.saturating_mul(2) } else { o_.cache_mb / 2 };
                o_.cache_mb = v.clamp(crate::settings::CACHE_MB_MIN, crate::settings::CACHE_MB_MAX);
            }
            Opt::SelectionBoxes => o_.show_selection_boxes = !o_.show_selection_boxes,
            Opt::SingleClick => o_.single_click_open = !o_.single_click_open,
            Opt::SidebarSingleClick => o_.sidebar_single_click_open = !o_.sidebar_single_click_open,
            Opt::DoubleClickParent => o_.double_click_parent = !o_.double_click_parent,
            Opt::ClickSelect => o_.click_select = next_choice(&CLICK_SELECT, o_.click_select, d),
            Opt::CharKey => {
                let all = [CharKeyAction::TypeInFilter, CharKeyAction::JumpToName, CharKeyAction::Ignore];
                o_.char_key_action = next_choice(&all, o_.char_key_action, d);
            }
            Opt::NewTab => {
                let all = [NewTabShow::Current, NewTabShow::Home, NewTabShow::ThisPc];
                o_.new_tab_show = next_choice(&all, o_.new_tab_show, d);
            }
            Opt::NewWindow => o_.new_window_show = next_choice(&NEW_WINDOW, o_.new_window_show, d),
            Opt::Startup => {
                let all = [Startup::LastSession, Startup::Home, Startup::ThisPc];
                o_.startup = next_choice(&all, o_.startup, d);
            }
            Opt::ExplorerMenu => o_.explorer_menu = !o_.explorer_menu,
            Opt::ConfirmDelete => o_.confirm_delete = !o_.confirm_delete,
            Opt::CheckUpdates => o_.check_updates = !o_.check_updates,
            Opt::KeyBindings | Opt::IgnoredExtensions => {}
            Opt::LocaleFolder => self.exec(Cmd::OpenConfigFolder),
            Opt::ThemeFolder => {
                if let Some(d) = crate::settings::config_dir() {
                    let dir = d.join("themes");
                    crate::scheme::prepare_folder(&dir);
                    crate::platform::open_in_explorer(&dir);
                }
            }
        }
    }

    /// Choices of an option shown as a dropdown: (label, selected, color sample).
    fn opt_choices(&self, o: Opt) -> Option<Vec<(String, bool, Option<Color32>)>> {
        let o_ = &self.opts;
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
            Opt::CharKey => [
                (CharKeyAction::TypeInFilter, "opt.char_key.filter"),
                (CharKeyAction::JumpToName, "opt.char_key.jump"),
                (CharKeyAction::Ignore, "opt.char_key.ignore"),
            ]
            .into_iter()
            .map(|(a, k)| (tr(k), a == o_.char_key_action, None))
            .collect(),
            Opt::Thumbnails => THUMBS.iter().map(|a| (tr(thumbs_key(*a)), *a == o_.thumbnails, None)).collect(),
            Opt::ClickSelect => CLICK_SELECT.iter().map(|a| (tr(click_select_key(*a)), *a == o_.click_select, None)).collect(),
            Opt::StoreRecents => RECENTS.iter().map(|a| (tr(recents_key(*a)), *a == o_.store_recents, None)).collect(),
            Opt::NewTab => [
                (NewTabShow::Current, "opt.location.current"),
                (NewTabShow::Home, "opt.location.home"),
                (NewTabShow::ThisPc, "place.this_pc"),
            ]
            .into_iter()
            .map(|(a, k)| (tr(k), a == o_.new_tab_show, None))
            .collect(),
            Opt::NewWindow => NEW_WINDOW.iter().map(|a| (tr(new_window_key(*a)), *a == o_.new_window_show, None)).collect(),
            Opt::Startup => [
                (Startup::LastSession, "opt.location.last_session"),
                (Startup::Home, "opt.location.home"),
                (Startup::ThisPc, "place.this_pc"),
            ]
            .into_iter()
            .map(|(a, k)| (tr(k), a == o_.startup, None))
            .collect(),
            _ => return None,
        })
    }

    fn set_choice(&mut self, o: Opt, i: usize) {
        let o_ = &mut self.opts;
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
            Opt::CharKey => {
                o_.char_key_action = [CharKeyAction::TypeInFilter, CharKeyAction::JumpToName, CharKeyAction::Ignore][i.min(2)]
            }
            Opt::NewTab => o_.new_tab_show = [NewTabShow::Current, NewTabShow::Home, NewTabShow::ThisPc][i.min(2)],
            Opt::Thumbnails => o_.thumbnails = THUMBS[i.min(2)],
            Opt::ClickSelect => o_.click_select = CLICK_SELECT[i.min(CLICK_SELECT.len() - 1)],
            Opt::StoreRecents => o_.store_recents = RECENTS[i.min(2)],
            Opt::NewWindow => o_.new_window_show = NEW_WINDOW[i.min(NEW_WINDOW.len() - 1)],
            Opt::Startup => o_.startup = [Startup::LastSession, Startup::Home, Startup::ThisPc][i.min(2)],
            _ => {}
        }
    }

    fn opt_is_default(&self, o: Opt) -> bool {
        let d = crate::settings::Options::default();
        let o_ = &self.opts;
        let near = |a: f32, b: f32| (a - b).abs() < 0.005;
        match o {
            Opt::Language => o_.language == d.language,
            Opt::FontSize => near(o_.font_size, d.font_size),
            Opt::InspectorFontSize => near(o_.inspector_font_size, d.inspector_font_size),
            Opt::Spacing => near(o_.spacing, d.spacing),
            Opt::Animations => o_.animations == d.animations,
            Opt::RoundCorners => o_.round_corners == d.round_corners,
            Opt::FollowSystem => o_.follow_system_theme == d.follow_system_theme,
            Opt::ColorScheme => o_.color_scheme == d.color_scheme,
            Opt::AlternatingRows => o_.alternating_rows == d.alternating_rows,
            Opt::InactiveDim => near(o_.inactive_dim, d.inactive_dim),
            Opt::ShowExtensions => o_.show_extensions == d.show_extensions,
            Opt::ShowHidden => o_.show_hidden == d.show_hidden,
            Opt::ShowSystem => o_.show_system == d.show_system,
            Opt::Breadcrumbs => o_.path_breadcrumbs == d.path_breadcrumbs,
            Opt::ShowTooltips => o_.show_tooltips == d.show_tooltips,
            Opt::FolderSizes => o_.folder_sizes == d.folder_sizes,
            Opt::Thumbnails => o_.thumbnails == d.thumbnails,
            Opt::CacheSize => o_.cache_mb == d.cache_mb,
            Opt::StoreRecents => o_.store_recents == d.store_recents,
            Opt::SelectionBoxes => o_.show_selection_boxes == d.show_selection_boxes,
            Opt::SingleClick => o_.single_click_open == d.single_click_open,
            Opt::SidebarSingleClick => o_.sidebar_single_click_open == d.sidebar_single_click_open,
            Opt::DoubleClickParent => o_.double_click_parent == d.double_click_parent,
            Opt::ClickSelect => o_.click_select == d.click_select,
            Opt::Overscroll => o_.overscroll == d.overscroll,
            Opt::ReverseScroll => o_.reverse_scroll == d.reverse_scroll,
            Opt::SmoothScroll => o_.smooth_scroll == d.smooth_scroll,
            Opt::SidebarSmoothScroll => o_.sidebar_smooth_scroll == d.sidebar_smooth_scroll,
            Opt::CharKey => o_.char_key_action == d.char_key_action,
            Opt::NewTab => o_.new_tab_show == d.new_tab_show,
            Opt::NewWindow => o_.new_window_show == d.new_window_show,
            Opt::Startup => o_.startup == d.startup,
            Opt::ExplorerMenu => o_.explorer_menu == d.explorer_menu,
            Opt::ConfirmDelete => o_.confirm_delete == d.confirm_delete,
            Opt::CheckUpdates => o_.check_updates == d.check_updates,
            Opt::KeyBindings => o_.key_bindings.is_empty(),
            Opt::IgnoredExtensions => o_.ignored_shell_extensions.is_empty(),
            Opt::LocaleFolder | Opt::ThemeFolder => true,
        }
    }

    fn reset_opt(&mut self, o: Opt) {
        let d = crate::settings::Options::default();
        let o_ = &mut self.opts;
        match o {
            Opt::Language => {
                o_.language = d.language;
                i18n::set_language(&o_.language);
            }
            Opt::FontSize => o_.font_size = d.font_size,
            Opt::InspectorFontSize => o_.inspector_font_size = d.inspector_font_size,
            Opt::Spacing => o_.spacing = d.spacing,
            Opt::Animations => o_.animations = d.animations,
            Opt::RoundCorners => o_.round_corners = d.round_corners,
            Opt::FollowSystem => o_.follow_system_theme = d.follow_system_theme,
            Opt::ColorScheme => o_.color_scheme = d.color_scheme.clone(),
            Opt::AlternatingRows => o_.alternating_rows = d.alternating_rows,
            Opt::InactiveDim => o_.inactive_dim = d.inactive_dim,
            Opt::ShowExtensions => o_.show_extensions = d.show_extensions,
            Opt::ShowHidden => o_.show_hidden = d.show_hidden,
            Opt::ShowSystem => o_.show_system = d.show_system,
            Opt::Breadcrumbs => o_.path_breadcrumbs = d.path_breadcrumbs,
            Opt::ShowTooltips => o_.show_tooltips = d.show_tooltips,
            Opt::FolderSizes => {
                o_.folder_sizes = d.folder_sizes;
                self.stats.clear();
            }
            Opt::Thumbnails => o_.thumbnails = d.thumbnails,
            Opt::CacheSize => o_.cache_mb = d.cache_mb,
            Opt::StoreRecents => o_.store_recents = d.store_recents,
            Opt::SelectionBoxes => o_.show_selection_boxes = d.show_selection_boxes,
            Opt::SingleClick => o_.single_click_open = d.single_click_open,
            Opt::SidebarSingleClick => o_.sidebar_single_click_open = d.sidebar_single_click_open,
            Opt::DoubleClickParent => o_.double_click_parent = d.double_click_parent,
            Opt::ClickSelect => o_.click_select = d.click_select,
            Opt::Overscroll => o_.overscroll = d.overscroll,
            Opt::ReverseScroll => o_.reverse_scroll = d.reverse_scroll,
            Opt::SmoothScroll => o_.smooth_scroll = d.smooth_scroll,
            Opt::SidebarSmoothScroll => o_.sidebar_smooth_scroll = d.sidebar_smooth_scroll,
            Opt::CharKey => o_.char_key_action = d.char_key_action,
            Opt::NewTab => o_.new_tab_show = d.new_tab_show,
            Opt::NewWindow => o_.new_window_show = d.new_window_show,
            Opt::Startup => o_.startup = d.startup,
            Opt::ExplorerMenu => o_.explorer_menu = d.explorer_menu,
            Opt::ConfirmDelete => o_.confirm_delete = d.confirm_delete,
            Opt::CheckUpdates => o_.check_updates = d.check_updates,
            Opt::KeyBindings => o_.key_bindings.clear(),
            Opt::IgnoredExtensions => {
                if !o_.ignored_shell_extensions.is_empty() {
                    o_.ignored_shell_extensions.clear();
                    self.toast(tr("ignored.restart"), false);
                }
            }
            Opt::LocaleFolder | Opt::ThemeFolder => {}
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
        let is_listed = |name: &str| listed.iter().any(|l| l.eq_ignore_ascii_case(name));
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
