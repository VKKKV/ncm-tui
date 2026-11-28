use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::View;
use super::theme::{BOLD, MUTED, RED, TEXT, clean, time};
use crate::model::BackendStatus;

fn mode_style(mode: &str) -> Style {
    match mode {
        "ZEN" => Style::new()
            .fg(Color::Rgb(230, 230, 230))
            .bg(Color::Rgb(60, 60, 60))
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

fn mode_left(mode: &str, spinner: Option<char>) -> Vec<Span<'static>> {
    let raw_mode = clean(mode).to_ascii_uppercase();
    let style = mode_style(&raw_mode);
    let mut spinner_buf = [0u8; 4];
    let spinner = spinner.map_or(" ", |ch| ch.encode_utf8(&mut spinner_buf));
    vec![
        Span::styled(raw_mode, style),
        Span::raw(" "),
        Span::styled(spinner.to_owned(), TEXT),
    ]
}

fn render_bar(frame: &mut Frame, area: Rect, mut left: Vec<Span<'_>>, right: &str) {
    let total_width = usize::from(area.width);
    let left_width: usize = left.iter().map(Span::width).sum();
    let right_width = Span::raw(right).width();
    if left_width + 1 + right_width <= total_width {
        let gap = total_width - left_width - right_width;
        left.push(Span::raw(" ".repeat(gap)));
        left.push(Span::styled(right.to_owned(), MUTED));
        frame.render_widget(Line::from(left), area);
    } else if right_width <= total_width {
        let gap = total_width - right_width;
        frame.render_widget(
            Line::from(vec![
                Span::raw(" ".repeat(gap)),
                Span::styled(right.to_owned(), MUTED),
            ]),
            area,
        );
    } else {
        frame.render_widget(Line::from(left), area);
    }
}

fn zen(frame: &mut Frame, area: Rect, view: &View<'_>) {
    let left = mode_left("ZEN", view.spinner);
    let left_width: usize = left.iter().map(Span::width).sum();
    let total_width = usize::from(area.width);
    let state_tag = match view.status {
        BackendStatus::Checking => Some("checking"),
        BackendStatus::Setup(_) => Some("setup"),
        BackendStatus::Error(_) => Some("error"),
        BackendStatus::Ready => view.loading_media.then_some("loading"),
    };
    let face_hint = if view.zen_cover {
        "Tab lyrics"
    } else {
        "Tab cover"
    };
    let full = format!(
        "h/l prev·next  j/k vol  H/L ±5s  Space play  {face_hint}  v info  y copy  ? help  z/Esc exit"
    );
    let medium = format!("h/l prev·next  j/k vol  H/L ±5s  Space play  {face_hint}  z/Esc exit");
    let hints = [
        full.as_str(),
        medium.as_str(),
        "h/l prev·next  j/k vol  Space play  z/Esc exit",
        "h/l prev·next  Space play  z/Esc exit",
        "Space play  z/Esc exit",
        "z/Esc exit",
    ];
    let with_tag: Vec<String> = hints
        .iter()
        .map(|hint| match state_tag {
            Some(tag) => format!("{tag} · {hint}"),
            None => (*hint).to_owned(),
        })
        .collect();
    let picked = with_tag
        .iter()
        .find(|hint| left_width + 2 + Span::raw(hint.as_str()).width() <= total_width)
        .or_else(|| {
            with_tag
                .iter()
                .find(|hint| left_width + 1 + Span::raw(hint.as_str()).width() <= total_width)
        })
        .map_or("z/Esc exit", String::as_str);
    render_bar(frame, area, left, picked);
}

pub(super) fn bottom(frame: &mut Frame, area: Rect, view: &View<'_>) {
    if view.confirm_clear {
        frame.render_widget(
            Line::styled("Clear queue? [y / Enter] yes  [n / Esc] cancel", RED),
            area,
        );
        return;
    }
    if let Some((buffer, cursor)) = view.editor {
        editor(frame, area, view.mode, buffer, cursor);
        return;
    }
    if view.zen && !view.show_setup && view.tab != 5 {
        zen(frame, area, view);
        return;
    }
    let playing = if view.loading_media {
        "loading"
    } else if view.buffering {
        "buffering"
    } else if view.playback.playing {
        "playing"
    } else if view.playback.track.is_some() {
        "paused"
    } else {
        match view.status {
            BackendStatus::Checking => "checking",
            BackendStatus::Setup(_) => "setup",
            BackendStatus::Error(_) => "error",
            BackendStatus::Ready => "stopped",
        }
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
    let mut left = mode_left(view.mode, view.spinner);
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
    let right = picked.map_or_else(
        || {
            if Span::raw(tiers[4].as_str()).width() <= total_width {
                tiers[4].as_str()
            } else {
                clock.as_str()
            }
        },
        String::as_str,
    );
    render_bar(frame, area, left, right);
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
