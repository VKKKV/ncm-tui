mod cover;
mod lists;
mod now;
mod status;
mod tabs;
mod theme;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::Block;
use ratatui_image::picker::Picker;

use crate::cover::Art;
use crate::keymap::KeymapHelp;
use crate::model::{BackendStatus, Lyric, Playback};

pub struct View<'a> {
    pub tab: usize,
    pub rail_selection: usize,
    pub rail_focused: bool,
    pub mode: &'a str,
    pub editor: Option<(&'a str, usize)>,
    pub showcmd: Option<String>,
    pub status: &'a BackendStatus,
    pub playback: &'a Playback,
    pub elapsed: f64,
    pub lyrics: &'a [Lyric],
    pub rows: &'a [Row],
    pub selected: usize,
    pub query: &'a str,
    pub notice: Option<&'a str>,
    pub message: Option<&'a str>,
    pub pending: bool,
    pub buffering: bool,
    pub playlist_title: Option<&'a str>,
    pub playlist_label: &'a str,
    pub album_title: Option<&'a str>,
    pub lists_title: Option<&'a str>,
    pub lists_hint: Option<&'a str>,
    pub album_art: Option<&'a Art>,
    pub playlist_art: Option<&'a Art>,
    pub image_picker: Option<&'a Picker>,
    pub confirm_clear: bool,
    pub show_setup: bool,
    pub vim_keymap: &'a KeymapHelp,
    pub help_offset: usize,
}

#[derive(Clone)]
pub struct Row {
    pub title: String,
    pub detail: String,
    pub duration: Option<f64>,
    pub playable: bool,
    pub current: bool,
}

const WIDE: u16 = 100;

const COMPACT: u16 = 86;
const HORIZONTAL: u16 = 80;
const WIDE_COVER: u16 = 34;
const COMPACT_COVER: u16 = 20;
const NOW_HEADER: u16 = 7;
const LIST_HEADER: u16 = NOW_HEADER;
const INLINE_COVER: u16 = 12;

struct Screen {
    top: Rect,
    rule: Rect,
    rail: Rect,
    center: Rect,
    covers: Rect,
    bottom: Rect,
}

impl Screen {
    fn new(area: Rect, show_covers: bool) -> Self {
        let (top, rest) = take_rows(area, u16::from(area.height > 1));
        let (rule, rest) = take_rows(rest, u16::from(area.height >= 6));
        let (body, bottom) = take_rows(rest, rest.height.saturating_sub(1));
        let (rail, main) = if area.width < HORIZONTAL {
            take_rows(body, 1)
        } else {
            take_cols(body, 22)
        };
        let cover_width = if !show_covers {
            0
        } else if area.width >= WIDE {
            WIDE_COVER
        } else if area.width >= COMPACT {
            COMPACT_COVER
        } else {
            0
        };
        let (main, covers) = take_cols(main, main.width.saturating_sub(cover_width));
        let pad = u16::from(main.width >= 10);
        let (_, main) = take_cols(main, pad);
        let (center, _) = take_cols(main, main.width.saturating_sub(pad));
        Self {
            top,
            rule,
            rail,
            center,
            covers,
            bottom,
        }
    }
}

fn center_sections(
    area: Rect,
    inline_cover: bool,
    list: bool,
    has_track: bool,
    feedback: bool,
) -> (Rect, Rect, u16) {
    let cover = if inline_cover && has_track && !list && area.width >= 8 {
        let available = area.height.saturating_sub(NOW_HEADER + 2);
        let max_cover = area.height.saturating_sub(NOW_HEADER + 6);
        if max_cover >= 3 {
            available.min(INLINE_COVER).min(max_cover)
        } else {
            0
        }
    } else {
        0
    };
    let height = area.height.saturating_sub(cover);
    let header = if list { LIST_HEADER } else { NOW_HEADER };
    let header = header.saturating_sub(u16::from(!feedback)).min(height);
    let (context, content) = take_rows(area, header + cover);
    (context, content, cover)
}

pub fn page_size(height: u16, width: u16) -> usize {
    if width == 0 {
        return 0;
    }
    let screen = Screen::new(Rect::new(0, 0, width, height), true);
    let (_, body, _) = center_sections(screen.center, screen.covers.is_empty(), true, false, true);
    usize::from(body.height.saturating_sub(1))
}

pub(crate) fn help_max_offset(help: &KeymapHelp, height: u16, width: u16) -> usize {
    let screen = Screen::new(Rect::new(0, 0, width, height), false);
    if screen.center.is_empty() {
        return 0;
    }
    lists::Help::new(help, screen.center.width).max_offset(screen.center.height)
}

pub(crate) fn help_page_size(height: u16, width: u16) -> usize {
    let screen = Screen::new(Rect::new(0, 0, width, height), false);
    usize::from(screen.center.height)
}

pub fn draw(frame: &mut Frame, view: &View<'_>) {
    let area = frame.area();
    if area.is_empty() {
        return;
    }
    let show_setup =
        view.show_setup || (view.tab != 5 && matches!(view.status, BackendStatus::Setup(_)));
    let screen = Screen::new(area, show_setup || view.tab != 5);
    frame.render_widget(Block::default().style(Style::new().bg(theme::BG)), area);
    status::top(frame, screen.top, view.status);
    let mut rule = theme::rule(screen.rule.width);
    if view.mode.eq_ignore_ascii_case("MUSIC") {
        rule.style = theme::RED;
    }
    frame.render_widget(rule, screen.rule);
    tabs::draw(frame, screen.rail, view, area.width < HORIZONTAL);
    cover::sidebar(frame, screen.covers, area.width >= WIDE, view);
    status::bottom(frame, screen.bottom, view);

    if show_setup {
        lists::setup(frame, screen.center, view);
        return;
    }
    if view.tab == 5 {
        let content = help_status(frame, screen.center, view);
        lists::help(frame, content, view);
        return;
    }
    let feedback = matches!(
        view.status,
        BackendStatus::Error(_) | BackendStatus::Setup(_)
    ) || view.message.is_some()
        || (view.tab == 0 && view.notice.is_some());
    let (context, content, cover_height) = center_sections(
        screen.center,
        screen.covers.is_empty(),
        matches!(view.tab, 1..=4),
        view.playback.track.is_some(),
        feedback,
    );
    now::header(
        frame,
        context,
        view,
        cover_height,
        matches!(view.tab, 1..=4),
    );
    match view.tab {
        0 => now::body(frame, content, view),
        _ => lists::draw(frame, content, view),
    }
}

fn help_status(frame: &mut Frame, mut area: Rect, view: &View<'_>) -> Rect {
    if let BackendStatus::Setup(reason) | BackendStatus::Error(reason) = view.status {
        let (banner, rest) = take_rows(area, 1);
        frame.render_widget(Line::styled(theme::clean(reason), theme::RED), banner);
        area = rest;
    }
    if let Some(notice) = view.notice {
        let (banner, rest) = take_rows(area, 1);
        frame.render_widget(Line::styled(theme::clean(notice), theme::RED), banner);
        area = rest;
    } else if let Some(message) = view.message {
        let (banner, rest) = take_rows(area, 1);
        frame.render_widget(Line::styled(theme::clean(message), theme::MUTED), banner);
        area = rest;
    }
    area
}

fn take_rows(area: Rect, rows: u16) -> (Rect, Rect) {
    let height = rows.min(area.height);
    (
        Rect::new(area.x, area.y, area.width, height),
        Rect::new(area.x, area.y + height, area.width, area.height - height),
    )
}

fn take_cols(area: Rect, cols: u16) -> (Rect, Rect) {
    let width = cols.min(area.width);
    (
        Rect::new(area.x, area.y, width, area.height),
        Rect::new(area.x + width, area.y, area.width - width, area.height),
    )
}

fn row(area: Rect, offset: u16) -> Rect {
    let (_, remaining) = take_rows(area, offset);
    take_rows(remaining, 1).0
}
