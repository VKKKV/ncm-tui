mod cover;
mod lists;
mod now;
mod overlay;
mod status;
mod tabs;
mod theme;
mod zen;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Wrap};
use ratatui_image::picker::Picker;

use crate::cover::Art;
use crate::keymap::KeymapHelp;
use crate::model::{AudioQuality, BackendStatus, Lyric, Playback};

pub struct View<'a> {
    pub tab: usize,
    pub zen: bool,
    pub zen_cover: bool,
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
    pub spinner: Option<char>,
    pub buffering: bool,
    pub loading_media: bool,
    pub playlist_title: Option<&'a str>,
    pub playlist_label: &'a str,
    pub album_title: Option<&'a str>,
    pub lists_title: Option<&'a str>,
    pub lists_hint: Option<&'a str>,
    pub album_art: Option<&'a Art>,
    pub playlist_art: Option<&'a Art>,
    pub album_loading: bool,
    pub playlist_loading: bool,
    pub image_picker: Option<&'a Picker>,
    pub confirm_clear: bool,
    pub show_setup: bool,
    pub vim_keymap: &'a KeymapHelp,
    pub help_offset: usize,
    pub focused_track: Option<FocusedTrack<'a>>,
    pub track_overlay: Option<TrackOverlay<'a>>,
}

pub struct FocusedTrack<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    pub duration: f64,
    pub playable: bool,
}

pub struct TrackOverlay<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    pub duration: f64,
    pub playable: bool,
    pub liked: Option<bool>,
    pub source: &'a str,
    pub quality: Option<&'a AudioQuality>,
    pub art: Option<&'a Art>,
}

#[derive(Clone)]
pub struct Row {
    pub title: String,
    pub detail: String,
    pub duration: Option<f64>,
    pub playable: bool,
    pub current: bool,
    pub liked: Option<bool>,
}

const WIDE: u16 = 100;
const COMPACT: u16 = 86;
const HORIZONTAL: u16 = 80;
const GUTTER: u16 = 2;
const COLUMN_GAP: u16 = 2;
const RAIL_WIDTH: u16 = 13;
const MIN_CENTER: u16 = 46;
const MAX_COVER: u16 = 34;
const NOW_HEADER: u16 = 7;
const LIST_HEADER: u16 = NOW_HEADER;
const INLINE_COVER: u16 = 12;

struct Screen {
    rule: Rect,
    rail: Rect,
    center: Rect,
    covers: Rect,
    bottom: Rect,
}

impl Screen {
    fn new(area: Rect, show_covers: bool) -> Self {
        let (rule, rest) = take_rows(area, u16::from(area.height >= 5));
        let (body, bottom) = take_rows(rest, rest.height.saturating_sub(1));
        let (rail, center, covers) = if area.width < HORIZONTAL {
            let (rail, main) = take_rows(body, 1);
            let pad = u16::from(main.width >= 10);
            let (_, main) = take_cols(main, pad);
            let (center, _) = take_cols(main, main.width.saturating_sub(pad));
            (rail, center, Rect::default())
        } else if !show_covers {
            let (_, body) = take_cols(body, GUTTER);
            let (body, _) = take_cols(body, body.width.saturating_sub(GUTTER));
            let (rail, rest) = take_cols(body, RAIL_WIDTH);
            let (_, center) = take_cols(rest, COLUMN_GAP);
            (rail, center, Rect::default())
        } else {
            let min_side = GUTTER + RAIL_WIDTH + COLUMN_GAP;
            let max_side = GUTTER + MAX_COVER + COLUMN_GAP;
            let target_center = (body.width / 2).max(MIN_CENTER);
            let right_side =
                (body.width.saturating_sub(target_center) / 2).clamp(min_side, max_side);
            let left_zone_width = GUTTER + RAIL_WIDTH + COLUMN_GAP;
            let (left_zone, rest) = take_cols(body, left_zone_width);
            let (center, right_zone) = take_cols(rest, rest.width.saturating_sub(right_side));
            let (_, left_inner) = take_cols(left_zone, GUTTER);
            let (rail, _) = take_cols(left_inner, RAIL_WIDTH);
            let covers = if area.width >= COMPACT {
                let (_, right_inner) = take_cols(right_zone, COLUMN_GAP);
                let (covers, _) = take_cols(right_inner, right_inner.width.saturating_sub(GUTTER));
                covers
            } else {
                Rect::default()
            };
            (rail, center, covers)
        };
        Self {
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

pub fn page_size(height: u16, width: u16, notice: Option<&str>, has_focus_line: bool) -> usize {
    if width == 0 {
        return 0;
    }
    let screen = Screen::new(Rect::new(0, 0, width, height), true);
    let (_, body, _) = center_sections(screen.center, screen.covers.is_empty(), true, false, true);
    let list_rows = body.height.saturating_sub(1 + u16::from(has_focus_line));
    let notice_rows = notice.map_or(0, |text| {
        theme::wrap_text(text, body.width)
            .len()
            .min(usize::from(list_rows)) as u16
    });
    usize::from(list_rows.saturating_sub(notice_rows))
}

fn help_content_area(
    height: u16,
    width: u16,
    status: &BackendStatus,
    notice: Option<&str>,
    message: Option<&str>,
) -> Rect {
    let screen = Screen::new(Rect::new(0, 0, width, height), false);
    let banner = help_banner_rows(screen.center.width, status, notice, message);
    let (_, content) = take_rows(screen.center, banner);
    content
}

pub(crate) fn help_max_offset(
    help: &KeymapHelp,
    height: u16,
    width: u16,
    status: &BackendStatus,
    notice: Option<&str>,
    message: Option<&str>,
) -> usize {
    let content = help_content_area(height, width, status, notice, message);
    if content.is_empty() {
        return 0;
    }
    lists::Help::new(help, content.width).max_offset(content.height)
}

pub(crate) fn help_page_size(
    height: u16,
    width: u16,
    status: &BackendStatus,
    notice: Option<&str>,
    message: Option<&str>,
) -> usize {
    usize::from(help_content_area(height, width, status, notice, message).height)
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
    frame.render_widget(theme::rule(screen.rule.width), screen.rule);
    status::bottom(frame, screen.bottom, view);

    if show_setup {
        tabs::draw(frame, screen.rail, view, area.width < HORIZONTAL);
        if view.track_overlay.is_none() {
            cover::sidebar(frame, screen.covers, area.width >= WIDE, view);
        }
        lists::setup(frame, screen.center, view);
    } else if view.tab == 5 {
        tabs::draw(frame, screen.rail, view, area.width < HORIZONTAL);
        let content = help_status(frame, screen.center, view);
        lists::help(frame, content, view);
    } else if view.zen {
        let body = Rect::new(
            area.x,
            screen.rule.bottom(),
            area.width,
            screen.bottom.y.saturating_sub(screen.rule.bottom()),
        );
        zen::draw(frame, body, view);
    } else {
        tabs::draw(frame, screen.rail, view, area.width < HORIZONTAL);
        if view.track_overlay.is_none() {
            cover::sidebar(frame, screen.covers, area.width >= WIDE, view);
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
    if let Some(info) = &view.track_overlay {
        overlay::track_info(frame, area, info, view.image_picker);
    }
}

fn help_banners<'a>(
    status: &'a BackendStatus,
    notice: Option<&'a str>,
    message: Option<&'a str>,
) -> [Option<(&'a str, Style)>; 2] {
    let status_banner = match status {
        BackendStatus::Setup(reason) | BackendStatus::Error(reason) => {
            Some((reason.as_str(), theme::RED))
        }
        _ => None,
    };
    let feedback_banner = notice
        .map(|text| (text, theme::RED))
        .or_else(|| message.map(|text| (text, theme::MUTED)));
    [status_banner, feedback_banner]
}

fn help_status(frame: &mut Frame, mut area: Rect, view: &View<'_>) -> Rect {
    for (text, style) in help_banners(view.status, view.notice, view.message)
        .into_iter()
        .flatten()
    {
        let rows = help_banner_height(text, area.width);
        let (banner, rest) = take_rows(area, rows);
        frame.render_widget(
            Paragraph::new(Line::styled(theme::clean(text), style)).wrap(Wrap { trim: true }),
            banner,
        );
        area = rest;
    }
    area
}

fn help_banner_rows(
    width: u16,
    status: &BackendStatus,
    notice: Option<&str>,
    message: Option<&str>,
) -> u16 {
    help_banners(status, notice, message)
        .into_iter()
        .flatten()
        .fold(0u16, |rows, (text, _)| {
            rows.saturating_add(help_banner_height(text, width))
        })
}

fn help_banner_height(text: &str, width: u16) -> u16 {
    if width == 0 {
        return 0;
    }
    let clean = theme::clean(text);
    let width = usize::from(width);
    if Line::raw(clean.as_ref()).width() <= width {
        return 1;
    }
    let mut rows = 1u16;
    let mut line_width = 0usize;
    let mut has_line = false;
    let mut word_width = 0usize;
    let mut ws_width = 0usize;
    let mut prev_non_ws = false;

    for grapheme in Line::raw(clean.as_ref()).styled_graphemes(Style::default()) {
        let is_ws = grapheme.symbol.chars().all(char::is_whitespace);
        let sym_width = Span::raw(grapheme.symbol).width();
        if sym_width > width {
            continue;
        }
        let word_found = prev_non_ws && is_ws;
        let trimmed_overflow = !has_line && word_width + sym_width > width;
        let ws_overflow = !has_line && ws_width + sym_width > width;
        if word_found || trimmed_overflow || ws_overflow {
            if has_line {
                line_width += ws_width;
            }
            line_width += word_width;
            has_line = true;
            ws_width = 0;
            word_width = 0;
        }
        if line_width >= width || (sym_width > 0 && line_width + ws_width + word_width >= width) {
            rows += 1;
            if rows >= 2 {
                return 2;
            }
            let remaining = width.saturating_sub(line_width);
            line_width = 0;
            has_line = false;
            ws_width = ws_width.saturating_sub(remaining);
            if is_ws && ws_width == 0 {
                prev_non_ws = false;
                continue;
            }
        }
        if is_ws {
            ws_width += sym_width;
        } else {
            word_width += sym_width;
        }
        prev_non_ws = !is_ws;
    }
    rows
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
