use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::View;
use super::theme::{BOLD, MUTED, RED, TEXT, clean, time};
use crate::model::BackendStatus;

fn backend(status: &BackendStatus) -> (&str, Style) {
    match status {
        BackendStatus::Checking => ("checking", MUTED),
        BackendStatus::Ready => ("ncm-tui", TEXT),
        BackendStatus::Setup(_) => ("setup required", RED),
        BackendStatus::Error(_) => ("backend error", RED),
    }
}

pub(super) fn top(frame: &mut Frame, area: Rect, status: &BackendStatus) {
    let (backend, style) = backend(status);
    frame.render_widget(Line::from(vec![Span::styled(backend, style)]), area);
}

fn mode_style(mode: &str) -> Style {
    match mode {
        "MUSIC" => Style::new()
            .fg(Color::Rgb(6, 6, 6))
            .bg(Color::Rgb(255, 62, 62))
            .add_modifier(Modifier::BOLD),
        "NORMAL" => Style::new()
            .fg(Color::Rgb(237, 237, 237))
            .bg(Color::Rgb(34, 34, 34))
            .add_modifier(Modifier::BOLD),
        _ => Style::new()
            .fg(Color::Rgb(6, 6, 6))
            .bg(Color::Rgb(190, 150, 70))
            .add_modifier(Modifier::BOLD),
    }
}

pub(super) fn bottom(frame: &mut Frame, area: Rect, view: &View<'_>) {
    if view.confirm_clear {
        frame.render_widget(
            Line::styled("Clear queue? [y / Enter] yes  [n / Esc] cancel", RED),
            area,
        );
        return;
    }
    if view.mode.eq_ignore_ascii_case("MUSIC") {
        frame.render_widget(
            Line::styled(
                "MUSIC  h/l prev·next  j/k vol  H/L ±5s  Space play  Esc exit",
                MUTED,
            ),
            area,
        );
        return;
    }
    if let Some((buffer, cursor)) = view.editor {
        editor(frame, area, view.mode, buffer, cursor);
        return;
    }
    let playing = if view.buffering {
        "buffering"
    } else if view.playback.playing {
        "playing"
    } else if view.playback.track.is_some() {
        "paused"
    } else {
        "stopped"
    };
    let state = format!("{playing:<9}");
    let raw_pos = match (view.playback.queue_index, view.playback.queue_len) {
        (Some(i), Some(n)) => format!("{}/{n}", i.saturating_add(1)),
        _ => "––/––".into(),
    };
    let pos_width = raw_pos.chars().count().max(7);
    let position = format!("{raw_pos:>pos_width$}");
    let total = view
        .playback
        .track
        .as_ref()
        .map_or_else(|| "–:––".into(), |t| time(t.duration));
    let elapsed = if view.playback.track.is_some() {
        time(view.elapsed)
    } else {
        "–:––".into()
    };
    let side_width = total.chars().count().max(5);
    let clock_width = side_width * 2 + 1;
    let raw_clock = format!("{elapsed}/{total}");
    let clock = if raw_clock.chars().count() >= clock_width {
        raw_clock
    } else {
        format!("{raw_clock:>clock_width$}")
    };
    let volume = format!("{:>3}%", view.playback.volume);
    let focus = if view.rail_focused {
        "FOCUS rail"
    } else {
        "FOCUS main"
    };
    let raw_mode = clean(view.mode).to_ascii_uppercase();
    let mode_style = mode_style(&raw_mode);
    let mut spinner_buf = [0u8; 4];
    let spinner = view
        .spinner
        .map_or(" ", |ch| ch.encode_utf8(&mut spinner_buf));
    let mut left = vec![
        Span::styled(raw_mode, mode_style),
        Span::raw(" "),
        Span::styled(spinner.to_owned(), TEXT),
    ];
    if let Some(cmd) = view.showcmd.as_deref().map(clean)
        && !cmd.is_empty()
    {
        left.push(Span::raw(" "));
        left.push(Span::styled(cmd.into_owned(), MUTED));
    }
    let left_width: usize = left.iter().map(Span::width).sum();
    let tiers = [
        format!("{state}  {position}  {clock}  {volume}  {focus}  ? help"),
        format!("{state}  {position}  {clock}  {volume}  ? help"),
        format!("{state}  {position}  {clock}  ? help"),
        format!("{state}  {position}  {clock}"),
        format!("{position}  {clock}"),
    ];
    let total_width = usize::from(area.width);
    let reserved_left = left_width.max(17);
    let picked = tiers[..4]
        .iter()
        .find(|text| reserved_left + 2 + Span::raw(text.as_str()).width() <= total_width)
        .or_else(|| {
            tiers
                .iter()
                .find(|text| left_width + 2 + Span::raw(text.as_str()).width() <= total_width)
        })
        .or_else(|| {
            tiers
                .iter()
                .find(|text| left_width + 1 + Span::raw(text.as_str()).width() <= total_width)
        });
    if let Some(right) = picked {
        let right_width = Span::raw(right.as_str()).width();
        let gap = total_width.saturating_sub(left_width + right_width);
        left.push(Span::raw(" ".repeat(gap)));
        left.push(Span::styled(right.clone(), MUTED));
        frame.render_widget(Line::from(left), area);
        return;
    }
    let minimal = &tiers[4];
    let minimal_width = Span::raw(minimal.as_str()).width();
    if minimal_width <= total_width {
        let gap = total_width - minimal_width;
        let line = Line::from(vec![
            Span::raw(" ".repeat(gap)),
            Span::styled(minimal.clone(), MUTED),
        ]);
        frame.render_widget(line, area);
        return;
    }
    let clock_only_width = Span::raw(clock.as_str()).width();
    if clock_only_width <= total_width {
        let gap = total_width - clock_only_width;
        let line = Line::from(vec![Span::raw(" ".repeat(gap)), Span::styled(clock, MUTED)]);
        frame.render_widget(line, area);
        return;
    }
    frame.render_widget(Line::from(left), area);
}

fn editor(frame: &mut Frame, area: Rect, mode: &str, buffer: &str, cursor: usize) {
    let prompt = if mode.eq_ignore_ascii_case("search") {
        "/"
    } else {
        ":"
    };
    let mode_prefix = format!("{mode}  ");
    let show_mode = usize::from(area.width) > Span::raw(&mode_prefix).width() + 4;
    let prefix = if show_mode { mode_prefix.as_str() } else { "" };
    let prefix_width = Span::raw(prefix).width() as u16 + 1;
    let width = usize::from(area.width.saturating_sub(prefix_width));
    let cursor = buffer.floor_char_boundary(cursor.min(buffer.len()));
    let before = clean(&buffer[..cursor]);
    let after = clean(&buffer[cursor..]);
    let mut start = before.len();
    let mut cursor_col = 0;
    if width > 0 {
        for (index, _) in before.char_indices().rev() {
            let columns = Span::raw(&before[index..]).width();
            if columns >= width {
                break;
            }
            start = index;
            cursor_col = columns;
        }
    }
    frame.render_widget(
        Line::from(vec![
            Span::styled(prefix, RED),
            Span::styled(prompt, BOLD),
            Span::styled(&before[start..], TEXT),
            Span::styled(after, TEXT),
        ]),
        area,
    );
    if width > 0 && area.height > 0 {
        frame.set_cursor_position((area.x + prefix_width + cursor_col as u16, area.y));
    }
}
