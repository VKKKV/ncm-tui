mod cover;
mod lists;
mod now;
mod status;
mod tabs;
mod theme;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::Block;

use crate::cover::Art;
use crate::keymap::KeymapHelp;
use crate::model::{BackendStatus, Lyric, Playback};

pub struct View<'a> {
    pub tab: usize,
    pub rail_selection: usize,
    pub rail_focused: bool,
    pub mode: &'a str,
    pub editor: Option<(&'a str, usize)>,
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
    pub lists_title: Option<&'a str>,
    pub lists_hint: Option<&'a str>,
    pub album_art: Option<&'a Art>,
    pub playlist_art: Option<&'a Art>,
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
const HORIZONTAL: u16 = 80;
const NOW_HEADER: u16 = 6;
const LIST_HEADER: u16 = NOW_HEADER + 1;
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
    fn new(area: Rect) -> Self {
        let (top, rest) = take_rows(area, u16::from(area.height > 1));
        let (rule, rest) = take_rows(rest, u16::from(area.height >= 6));
        let (body, bottom) = take_rows(rest, rest.height.saturating_sub(1));
        let (rail, main) = if area.width < HORIZONTAL {
            take_rows(body, 1)
        } else {
            take_cols(body, 22)
        };
        let cover_width = if area.width >= WIDE { 34 } else { 0 };
        let (main, covers) = take_cols(main, main.width - cover_width);
        let (_, main) = take_cols(main, u16::from(main.width >= 10));
        let (center, _) = take_cols(main, main.width - u16::from(main.width >= 10));
        Self {
            top,
            rule,
            rail,
            center,
            covers,
            bottom,
        }
    }

    fn help_sections(&self) -> (Rect, Rect, u16) {
        center_sections(self.center, false, false)
    }
}

fn center_sections(area: Rect, inline_cover: bool, list: bool) -> (Rect, Rect, u16) {
    let cover = if inline_cover && area.width >= 8 {
        let available = area.height.saturating_sub(if list {
            LIST_HEADER + 3
        } else {
            NOW_HEADER + 2
        });
        if available >= 3 {
            available.min(INLINE_COVER)
        } else {
            0
        }
    } else {
        0
    };
    let height = area.height - cover;
    let header = if list {
        (height / 2).max(LIST_HEADER).min(height.saturating_sub(2))
    } else {
        NOW_HEADER.min(height)
    };
    let (context, content) = take_rows(area, header + cover);
    (context, content, cover)
}

/// Number of visible result rows on a list tab.
pub fn page_size(height: u16, width: u16) -> usize {
    if width == 0 {
        return 0;
    }
    let screen = Screen::new(Rect::new(0, 0, width, height));
    let (_, body, _) = center_sections(screen.center, width < WIDE, true);
    usize::from(body.height.saturating_sub(1))
}

/// Last scroll offset for the Help body at the current terminal size.
pub(crate) fn help_max_offset(help: &KeymapHelp, height: u16, width: u16) -> usize {
    let screen = Screen::new(Rect::new(0, 0, width, height));
    let (_, body, _) = screen.help_sections();
    if body.is_empty() {
        return 0;
    }
    lists::Help::new(help, body.width).max_offset(body.height)
}

/// Number of visible text rows on the Help tab.
pub(crate) fn help_page_size(height: u16, width: u16) -> usize {
    let screen = Screen::new(Rect::new(0, 0, width, height));
    let (_, body, _) = screen.help_sections();
    if body.is_empty() {
        return 0;
    }
    usize::from(body.height)
}

pub fn draw(frame: &mut Frame, view: &View<'_>) {
    let area = frame.area();
    if area.is_empty() {
        return;
    }
    let screen = Screen::new(area);
    frame.render_widget(Block::default().style(Style::new().bg(theme::BG)), area);
    status::top(frame, screen.top, view.status);
    frame.render_widget(theme::rule(screen.rule.width), screen.rule);
    tabs::draw(frame, screen.rail, view, area.width < HORIZONTAL);
    cover::sidebar(frame, screen.covers, view);
    status::bottom(frame, screen.bottom, view);

    if view.show_setup || (view.tab != 4 && matches!(view.status, BackendStatus::Setup(_))) {
        lists::setup(frame, screen.center, view);
        return;
    }
    let (context, content, cover_height) = if view.tab == 4 {
        screen.help_sections()
    } else {
        center_sections(screen.center, area.width < WIDE, matches!(view.tab, 1..=3))
    };
    now::header(frame, context, view, cover_height);
    match view.tab {
        0 => now::body(frame, content, view),
        4 => lists::help(frame, content, view),
        _ => lists::draw(frame, content, view),
    }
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

#[cfg(test)]
mod tests;
