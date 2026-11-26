use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Wrap};

use super::theme::{BOLD, FOCUS_BG, MUTED, RED, TEXT, clean, fit, time, wrap_text};
use super::{FocusedTrack, View, row, take_cols, take_rows};
use crate::keymap::KeymapHelp;
use crate::model::{BackendStatus, SETUP_COMMANDS};

pub(super) fn draw(frame: &mut Frame, area: Rect, view: &View<'_>) {
    let (header, mut items) = take_rows(area, 1);
    let album_view = view.lists_title;
    let (label, hint, empty) = match view.tab {
        1 => ("SEARCH", "[/] search songs", "No results"),
        2 => ("QUEUE", "[x] clear", "Queue is empty"),
        3 => (
            "PLAYLISTS",
            if area.width < 48 {
                "[d] daily  [u] favorites  Enter"
            } else {
                "[d] daily  [u] favorites  Enter play"
            },
            "No playlists or daily recommendations",
        ),
        4 if album_view.is_some() => (
            "ALBUM",
            view.lists_hint.unwrap_or("F favorite · Esc back"),
            "No album tracks",
        ),
        4 => (
            "ALBUMS",
            "Enter play  [A] open  [r] refresh",
            "No saved albums",
        ),
        _ => ("", "", "No results"),
    };
    let mut spans = vec![Span::styled(label, BOLD), Span::raw("  ")];
    let empty = if view.tab == 4 && view.lists_hint.is_some_and(|hint| hint.contains("loading")) {
        "Loading album…"
    } else if view.tab == 4
        && view
            .lists_hint
            .is_some_and(|hint| hint.contains("load failed"))
    {
        "Failed to load album"
    } else {
        empty
    };
    if view.tab == 4 && album_view.is_some() {
        spans.push(Span::styled(clean(album_view.unwrap_or_default()), TEXT));
        spans.push(Span::styled("  ", MUTED));
        spans.push(Span::styled(hint, MUTED));
    } else if matches!(view.tab, 1 | 3) && !view.query.is_empty() {
        spans.push(Span::styled("/ ", MUTED));
        spans.push(Span::styled(clean(view.query), TEXT));
    } else {
        spans.push(Span::styled(hint, MUTED));
    }
    frame.render_widget(Line::from(spans), header);
    if let Some(focused) = &view.focused_track {
        let (detail_area, rest) = take_rows(items, 1);
        items = rest;
        focused_detail(frame, detail_area, focused);
    }
    if let Some(notice) = view.notice {
        let wrapped = wrap_text(notice, area.width);
        let height = (wrapped.len() as u16).min(items.height);
        let (banner, rest) = take_rows(items, height);
        for (offset, line) in wrapped
            .into_iter()
            .take(usize::from(banner.height))
            .enumerate()
        {
            frame.render_widget(Line::styled(line, RED), row(banner, offset as u16));
        }
        items = rest;
    }
    if view.notice.is_none() || !view.rows.is_empty() {
        rows(frame, items, view, empty);
    }
}

fn focused_detail(frame: &mut Frame, area: Rect, track: &FocusedTrack<'_>) {
    if area.is_empty() {
        return;
    }
    let width = usize::from(area.width);
    let dur = time(track.duration);
    let status = if track.playable {
        "playable"
    } else {
        "unavailable"
    };
    let status_style = if track.playable { MUTED } else { RED };
    let mut left_parts = Vec::new();
    if !track.title.is_empty() {
        left_parts.push(clean(track.title).into_owned());
    }
    if !track.artist.is_empty() {
        left_parts.push(clean(track.artist).into_owned());
    }
    if !track.album.is_empty() {
        left_parts.push(clean(track.album).into_owned());
    }
    let left_raw = left_parts.join(" · ");
    let right_raw = format!("{dur} · {status}");
    let right_width = Span::raw(&right_raw).width();
    let heart_width = if track.liked.is_some() { 2 } else { 0 };
    if width < right_width + heart_width + 6 {
        let mut full = String::new();
        if let Some(liked) = track.liked {
            full.push(if liked { '♥' } else { '♡' });
            full.push(' ');
        }
        if !left_raw.is_empty() {
            full.push_str(&left_raw);
            full.push_str(" · ");
        }
        full.push_str(&right_raw);
        frame.render_widget(Line::styled(fit(&full, width).into_owned(), MUTED), area);
        return;
    }
    let mut spans = Vec::new();
    if let Some(liked) = track.liked {
        let (heart, style) = if liked { ("♥", RED) } else { ("♡", MUTED) };
        spans.push(Span::styled(heart, style));
        spans.push(Span::raw(" "));
    }
    let left_budget = width.saturating_sub(right_width + heart_width + 2);
    let left_text = fit(&left_raw, left_budget).into_owned();
    let left_used = Span::raw(&left_text).width();
    let gap = width.saturating_sub(heart_width + left_used + right_width);
    spans.push(Span::styled(left_text, TEXT));
    spans.push(Span::raw(" ".repeat(gap)));
    spans.push(Span::styled(format!("{dur} · "), MUTED));
    spans.push(Span::styled(status, status_style));
    frame.render_widget(Line::from(spans), area);
}

pub(super) fn rows(frame: &mut Frame, area: Rect, view: &View<'_>, empty: &str) {
    if area.is_empty() {
        return;
    }
    if view.rows.is_empty() {
        frame.render_widget(Line::styled(empty, MUTED), row(area, 0));
        return;
    }
    let selected = view.selected.min(view.rows.len() - 1);
    let height = usize::from(area.height);
    let start = selected
        .saturating_sub(height / 2)
        .min(view.rows.len().saturating_sub(height));
    let columns = area.width;
    let has_heart = columns >= 16 && view.rows.iter().any(|item| item.liked.is_some());
    let has_duration = view.rows.iter().any(|item| item.duration.is_some());
    let duration_width = if columns >= 20 && has_duration { 7 } else { 0 };
    let detail_width = if columns >= 32 {
        (columns - duration_width) / 2
    } else {
        0
    };
    for (i, item) in view.rows.iter().skip(start).take(height).enumerate() {
        let focused = start + i == selected
            && !view.rail_focused
            && (view.tab != 0 || view.playback.track.is_none());
        let row_area = row(area, i as u16);
        let style = if !item.playable {
            MUTED
        } else if focused || item.current {
            BOLD
        } else {
            TEXT
        };
        let style = if focused && !item.playable {
            style.add_modifier(Modifier::BOLD)
        } else {
            style
        };
        if focused {
            frame.render_widget(Block::default().style(Style::new().bg(FOCUS_BG)), row_area);
        }
        let marker = if focused { "▌" } else { " " };
        let marker_style = if focused { RED } else { style };
        let state = if item.current {
            "▶"
        } else if !item.playable {
            "×"
        } else {
            " "
        };
        let (title, rest) = take_cols(row_area, columns - detail_width - duration_width);
        let (detail, duration) = take_cols(rest, detail_width);
        let (marker_col, title_rest) = take_cols(title, 1);
        let (state_col, title_rest) = take_cols(title_rest, 1);
        let (heart_col, title_rest) = if has_heart {
            take_cols(title_rest, 1)
        } else {
            (Rect::default(), title_rest)
        };
        let (_, title_text) = take_cols(title_rest, 1);
        let secondary = if focused {
            MUTED.add_modifier(Modifier::BOLD)
        } else {
            MUTED
        };
        let title_gap = usize::from(detail_width > 0);
        let title_max = usize::from(title_text.width).saturating_sub(title_gap);
        let detail_gap = usize::from(
            duration_width > 0
                && item.duration.is_some_and(|seconds| {
                    time(seconds).chars().count() >= usize::from(duration_width)
                }),
        );
        let detail_max = usize::from(detail.width).saturating_sub(detail_gap);
        frame.render_widget(Line::styled(marker, marker_style), marker_col);
        frame.render_widget(Line::styled(state, style), state_col);
        if has_heart {
            let (heart, heart_style) = match item.liked {
                Some(true) => ("♥", RED),
                _ => (" ", style),
            };
            frame.render_widget(Line::styled(heart, heart_style), heart_col);
        }
        frame.render_widget(Line::styled(fit(&item.title, title_max), style), title_text);
        frame.render_widget(
            Line::styled(fit(&item.detail, detail_max), secondary),
            detail,
        );
        if let Some(seconds) = item.duration {
            frame.render_widget(
                Line::styled(time(seconds), secondary).alignment(Alignment::Right),
                duration,
            );
        }
    }
}

pub(super) fn setup(frame: &mut Frame, area: Rect, view: &View<'_>) {
    let (heading, rest) = take_rows(area, 1);
    frame.render_widget(Line::styled("NCM-API SETUP", BOLD), heading);
    let (commands, notes) = take_rows(rest, SETUP_COMMANDS.len() as u16);
    render_commands(frame, commands);
    let reason = match view.status {
        BackendStatus::Setup(reason) | BackendStatus::Error(reason) => Some(reason.as_str()),
        _ => None,
    };
    let mut lines = Vec::new();
    if let Some(reason) = reason {
        lines.push(Line::styled(clean(reason), RED));
    }
    lines.push(Line::styled(
        "Run these in your shell, then press r to retry.",
        MUTED,
    ));
    lines.push(Line::styled(
        "Login uses a QR code. mpv is required for playback.",
        MUTED,
    ));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), notes);
}

const KEYMAP: &[&str] = &[
    "TABS    gt/gT · {n}gt · 1–5 · ?",
    "FOCUS   h rail · l main",
    "MOVE    j/k · gg/G · {n}gg/G · Ctrl-u/d",
    "JUMP    / then n/N · g. playing row",
    "OPEN    Enter · v info · A album · gA playing album · Esc back",
    "SEARCH  / jump lyrics/list · 2 songs",
    "PLAY    Space · [ ] · ←/→ · +/− · {n}",
    "MUSIC   i/a enter · h/l prev/next · j/k volume · H/L seek · Space play · Esc exit",
    "LISTS   d daily · u favorites · r refresh · f like · F album",
    "QUEUE   Ctrl-a append · D remove · J/K move · x clear",
    "EDITOR  Ctrl-u/w/a/e/k · Up/Down · Tab · Esc cancel · Ctrl-c quit",
];

const COMMANDS: &[&str] = &[
    ":q :quit :qa :tab <n> :refresh",
    ":play :pause :next [n] :prev [n]",
    ":seek <s>|+s|-s  :vol <n>|+n|-n",
    ":search <q>  :playlist <query>  :album [current]",
    ":daily :liked :library :add :clear :like :fav",
    ":now :queue :lists :albums :help :back",
    ":setup :login",
];

pub(super) fn help(frame: &mut Frame, area: Rect, view: &View<'_>) {
    if area.is_empty() {
        return;
    }
    let help = Help::new(view.vim_keymap, area.width);
    let offset = view.help_offset.min(help.max_offset(area.height));
    for (x, width, lines) in help.columns {
        let column = Rect::new(area.x + x, area.y, width, area.height);
        for (y, line) in lines
            .into_iter()
            .skip(offset)
            .take(usize::from(area.height))
            .enumerate()
        {
            frame.render_widget(line, row(column, y as u16));
        }
    }
}

pub(super) struct Help<'a> {
    columns: Vec<(u16, u16, Vec<Line<'a>>)>,
}

impl<'a> Help<'a> {
    pub(super) fn new(keymap: &'a KeymapHelp, width: u16) -> Self {
        let mut keys = vec![Line::styled("KEYMAP", BOLD)];
        keys.extend(KEYMAP.iter().map(|&key| Line::styled(key, TEXT)));

        let mut commands = vec![Line::styled("COMMANDS", BOLD)];
        commands.extend(COMMANDS.iter().map(|&command| Line::styled(command, TEXT)));

        let mut setup = vec![Line::styled("SETUP", BOLD)];
        setup.extend(SETUP_COMMANDS.map(|command| Line::styled(command, TEXT)));

        let mut vim = vec![Line::styled("VIM KEYMAP", BOLD)];
        vim.extend(
            keymap
                .sources
                .iter()
                .map(|path| Line::styled(clean(path), TEXT)),
        );
        vim.push(Line::styled(
            format!("timeout {} ms", keymap.timeout_ms),
            MUTED,
        ));
        if keymap.sources.is_empty() {
            vim.push(Line::styled("defaults / no config found", MUTED));
        } else if keymap.bindings.is_empty() {
            vim.push(Line::styled("defaults", MUTED));
        }
        vim.extend(
            keymap
                .bindings
                .iter()
                .map(|(action, keys)| Line::styled(format!("{action}  {keys}"), TEXT)),
        );
        if keymap.warnings != 0 || keymap.ignored != 0 {
            vim.push(Line::styled(
                format!("{} warnings · {} ignored", keymap.warnings, keymap.ignored),
                MUTED,
            ));
        }

        let columns = if width >= 72 {
            let setup_width = width / 2;
            let keys_width = width - setup_width - 1;
            let mut right = commands;
            right.push(Line::default());
            right.extend(setup);
            right.push(Line::default());
            right.extend(vim);
            vec![
                (0, keys_width, wrap_rows(keys, keys_width)),
                (keys_width + 1, setup_width, wrap_rows(right, setup_width)),
            ]
        } else {
            let mut lines = keys;
            lines.extend(commands);
            lines.extend(setup);
            lines.extend(vim);
            vec![(0, width, wrap_rows(lines, width))]
        };
        Self { columns }
    }

    pub(super) fn max_offset(&self, height: u16) -> usize {
        self.columns
            .iter()
            .map(|(_, _, lines)| lines.len().saturating_sub(usize::from(height)))
            .max()
            .unwrap_or(0)
    }
}

pub(super) fn wrap_rows(lines: Vec<Line<'_>>, width: u16) -> Vec<Line<'_>> {
    let mut rows = Vec::new();
    let width = usize::from(width);
    for line in lines {
        if width == 0 {
            rows.push(Line::styled(String::new(), line.style));
            continue;
        }
        if line.width() <= width {
            rows.push(line);
            continue;
        }
        let graphemes: Vec<(&str, usize)> = line
            .styled_graphemes(Style::default())
            .filter_map(|grapheme| {
                let size = Span::raw(grapheme.symbol).width();
                (size <= width).then_some((grapheme.symbol, size))
            })
            .collect();
        let source: String = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        let head: String = source.chars().take(8).collect();
        let indent = if width > 8
            && head.chars().count() == 8
            && head.ends_with(' ')
            && head.starts_with(|c: char| c.is_ascii_uppercase())
        {
            8
        } else {
            0
        };
        let mut start = 0;
        let mut first = true;
        while start < graphemes.len() {
            let limit = if first {
                width
            } else {
                width.saturating_sub(indent)
            };
            let mut end = start;
            let mut cells = 0;
            while end < graphemes.len() {
                let size = graphemes[end].1;
                if cells + size > limit {
                    break;
                }
                cells += size;
                end += 1;
            }
            if end == start {
                end = start + 1;
            }
            if end == graphemes.len() {
                let mut row = join_graphemes(&graphemes[start..end], line.style);
                if !first && indent > 0 {
                    row.spans
                        .insert(0, Span::styled(" ".repeat(indent), line.style));
                }
                rows.push(row);
                break;
            }
            let (slice_end, next_start) = find_wrap_break(&graphemes, start, end);
            let mut row = join_graphemes(&graphemes[start..slice_end], line.style);
            if !first && indent > 0 {
                row.spans
                    .insert(0, Span::styled(" ".repeat(indent), line.style));
            }
            rows.push(row);
            start = if next_start <= start {
                end.max(start + 1)
            } else {
                next_start
            };
            first = false;
        }
    }
    rows
}

fn find_wrap_break(graphemes: &[(&str, usize)], start: usize, end: usize) -> (usize, usize) {
    let skip_spaces = |mut idx: usize| {
        while idx < graphemes.len() && graphemes[idx].0 == " " {
            idx += 1;
        }
        idx
    };
    for idx in (start + 1..=end).rev() {
        if graphemes[idx - 1].0 == "·" {
            return (idx, skip_spaces(idx));
        }
    }
    let break_at_space = |space_idx: usize| -> Option<(usize, usize)> {
        let next = skip_spaces(space_idx + 1);
        if next < graphemes.len() && graphemes[next].0 == "·" {
            return None;
        }
        let mut slice_end = space_idx;
        while slice_end > start && graphemes[slice_end - 1].0 == " " {
            slice_end -= 1;
        }
        (slice_end > start).then_some((slice_end, next))
    };
    let is_boundary_space = |space_idx: usize| {
        let next = skip_spaces(space_idx + 1);
        (next < graphemes.len() && graphemes[next].0 == ":")
            || (space_idx > start && graphemes[space_idx - 1].0 == " ")
    };
    let search_space = |predicate: &dyn Fn(usize) -> bool| -> Option<(usize, usize)> {
        if graphemes[end].0 == " "
            && predicate(end)
            && let Some(found) = break_at_space(end)
        {
            return Some(found);
        }
        for idx in (start + 1..=end).rev() {
            if graphemes[idx - 1].0 == " "
                && predicate(idx - 1)
                && let Some(found) = break_at_space(idx - 1)
            {
                return Some(found);
            }
        }
        None
    };
    search_space(&is_boundary_space)
        .or_else(|| search_space(&|_| true))
        .unwrap_or((end, end))
}

fn join_graphemes(graphemes: &[(&str, usize)], style: Style) -> Line<'static> {
    let text: String = graphemes.iter().map(|(sym, _)| *sym).collect();
    Line::styled(text, style)
}

fn render_commands(frame: &mut Frame, area: Rect) {
    for (i, command) in SETUP_COMMANDS.iter().enumerate() {
        frame.render_widget(Line::styled(*command, TEXT), row(area, i as u16));
    }
}
