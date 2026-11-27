use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use super::theme::{BOLD, MUTED, RED, RULE, TEXT, clean, fit, rule, time, wrap_text};
use super::{View, cover, now, row, take_cols, take_rows};
use crate::model::BackendStatus;

pub(super) fn draw(frame: &mut Frame, area: Rect, view: &View<'_>) {
    if area.width < 12 || area.height < 4 {
        return;
    }
    let hpad = if area.width >= 100 {
        6
    } else if area.width >= 80 {
        3
    } else {
        1
    };
    let vpad = u16::from(area.height >= 18);
    let (_, inner) = take_cols(area, hpad);
    let (inner, _) = take_cols(inner, inner.width.saturating_sub(hpad));
    let (_, inner) = take_rows(inner, vpad);
    let (canvas, _) = take_rows(inner, inner.height.saturating_sub(vpad));
    if canvas.is_empty() {
        return;
    }

    let Some(track) = view.playback.track.as_ref() else {
        empty_state(frame, canvas, view);
        return;
    };

    if view.zen_cover {
        cover_face(frame, canvas, view, track);
    } else if canvas.width >= 72 && canvas.height >= 14 {
        split_face(frame, canvas, view, track);
    } else {
        stacked_face(frame, canvas, view, track);
    }
}

fn empty_state(frame: &mut Frame, area: Rect, view: &View<'_>) {
    let mut lines = vec![Line::styled("Nothing playing", BOLD).alignment(Alignment::Center)];
    let sub = match view.playback.queue_len {
        Some(len) if len > 0 => format!("Queue has {len} tracks · Space to play · z/Esc to exit"),
        _ => "Queue is empty · z or Esc to exit".to_owned(),
    };
    lines.push(Line::styled(sub, MUTED).alignment(Alignment::Center));
    if let Some((msg, style)) = feedback_line(view) {
        lines.push(Line::default());
        lines.push(Line::styled(clean(msg).into_owned(), style).alignment(Alignment::Center));
    }
    let block_h = (lines.len() as u16).min(area.height);
    let y = area.y + area.height.saturating_sub(block_h) / 2;
    let target = Rect::new(
        area.x,
        y,
        area.width,
        area.height.saturating_sub(y - area.y),
    );
    frame.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true }),
        target,
    );
}

fn cover_face(frame: &mut Frame, canvas: Rect, view: &View<'_>, track: &crate::model::Track) {
    let has_feedback = feedback_line(view).is_some();
    let footer_rows = 6 + u16::from(has_feedback);
    let cover_h = canvas.height.saturating_sub(footer_rows + 1).min(18);
    let total_h = if cover_h >= 3 {
        cover_h + 1 + footer_rows
    } else {
        footer_rows
    };
    let (_, canvas) = take_rows(canvas, canvas.height.saturating_sub(total_h) / 2);
    let (cover_area, rest) = if cover_h >= 3 {
        let (pic, rest) = take_rows(canvas, cover_h);
        let (_, rest) = take_rows(rest, 1);
        (pic, rest)
    } else {
        (Rect::default(), canvas)
    };
    if !cover_area.is_empty() && view.track_overlay.is_none() {
        cover::picture(
            frame,
            cover_area,
            view.album_art,
            &track.title,
            view.image_picker,
        );
    }
    let width = usize::from(rest.width);
    frame.render_widget(
        title_line(track, view.playback.liked, width).alignment(Alignment::Center),
        row(rest, 0),
    );
    frame.render_widget(
        Line::styled(fit(&detail_text(track), width).into_owned(), MUTED)
            .alignment(Alignment::Center),
        row(rest, 1),
    );
    let lyric_text = current_lyric_text(view).unwrap_or("No lyrics available");
    let lyric_style = if view.lyrics.is_empty() { MUTED } else { TEXT };
    frame.render_widget(
        Line::styled(fit(lyric_text, width).into_owned(), lyric_style).alignment(Alignment::Center),
        row(rest, 3),
    );
    progress_line(
        frame,
        row(rest, 4),
        view.elapsed,
        track.duration,
        view.playback.volume,
    );
    if let Some((msg, style)) = feedback_line(view) {
        frame.render_widget(
            Line::styled(fit(msg, width).into_owned(), style).alignment(Alignment::Center),
            row(rest, 5),
        );
    }
}

fn split_face(frame: &mut Frame, canvas: Rect, view: &View<'_>, track: &crate::model::Track) {
    let gap = if canvas.width >= 96 {
        5
    } else if canvas.width >= 82 {
        4
    } else {
        3
    };
    let cover_w = ((canvas.width * 34 / 100) / 2 * 2).clamp(18, 36);
    let (left_col, rest) = take_cols(canvas, cover_w);
    let (_, right_col) = take_cols(rest, gap);

    if view.track_overlay.is_none() {
        cover::picture(
            frame,
            left_col,
            view.album_art,
            &track.title,
            view.image_picker,
        );
    }
    if view.album_loading {
        let max_h = (left_col.width / 2).min(18);
        let pic_h = left_col.height.min(max_h);
        let caption_y = left_col.y + left_col.height.saturating_sub(pic_h) / 2 + pic_h;
        if caption_y < left_col.bottom() {
            frame.render_widget(
                Line::styled("Loading cover…", MUTED).alignment(Alignment::Center),
                Rect::new(left_col.x, caption_y, left_col.width, 1),
            );
        }
    }

    let width = usize::from(right_col.width);
    frame.render_widget(
        title_line(track, view.playback.liked, width),
        row(right_col, 0),
    );
    frame.render_widget(
        Line::styled(fit(&detail_text(track), width).into_owned(), MUTED),
        row(right_col, 1),
    );
    frame.render_widget(rule(right_col.width), row(right_col, 2));
    progress_line(
        frame,
        row(right_col, 3),
        view.elapsed,
        track.duration,
        view.playback.volume,
    );
    let (_, after_progress) = take_rows(right_col, 4);
    let lyrics_area = if let Some((msg, style)) = feedback_line(view) {
        let wrapped = wrap_text(msg, after_progress.width);
        let fb_h = (wrapped.len() as u16).min(2).min(after_progress.height);
        let (fb, rest) = take_rows(after_progress, fb_h);
        for (i, line) in wrapped.into_iter().take(usize::from(fb.height)).enumerate() {
            frame.render_widget(Line::styled(line, style), row(fb, i as u16));
        }
        let (_, lyrics_area) = take_rows(rest, 1);
        lyrics_area
    } else {
        let (_, lyrics_area) = take_rows(after_progress, 1);
        lyrics_area
    };
    now::lyrics(frame, lyrics_area, view);
}

fn stacked_face(frame: &mut Frame, canvas: Rect, view: &View<'_>, track: &crate::model::Track) {
    let width = usize::from(canvas.width);
    frame.render_widget(
        title_line(track, view.playback.liked, width),
        row(canvas, 0),
    );
    frame.render_widget(
        Line::styled(fit(&detail_text(track), width).into_owned(), MUTED),
        row(canvas, 1),
    );
    let (_, mut rest) = take_rows(canvas, 2);
    let cover_h = if canvas.height >= 14 && canvas.width >= 16 {
        canvas.height.saturating_sub(10).clamp(4, 6)
    } else {
        0
    };
    if cover_h > 0 {
        let (pic, after) = take_rows(rest, cover_h);
        rest = after;
        if view.track_overlay.is_none() {
            cover::picture(frame, pic, view.album_art, &track.title, view.image_picker);
        }
    }
    frame.render_widget(rule(rest.width), row(rest, 0));
    progress_line(
        frame,
        row(rest, 1),
        view.elapsed,
        track.duration,
        view.playback.volume,
    );
    let (_, after) = take_rows(rest, 2);
    let lyrics_area = if let Some((msg, style)) = feedback_line(view) {
        let wrapped = wrap_text(msg, after.width);
        let fb_h = (wrapped.len() as u16).min(2).min(after.height);
        let (fb, below) = take_rows(after, fb_h);
        for (i, line) in wrapped.into_iter().take(usize::from(fb.height)).enumerate() {
            frame.render_widget(Line::styled(line, style), row(fb, i as u16));
        }
        below
    } else {
        let (_, below) = take_rows(after, 1);
        below
    };
    now::lyrics(frame, lyrics_area, view);
}

fn title_line(track: &crate::model::Track, liked: Option<bool>, width: usize) -> Line<'static> {
    let mut spans = Vec::new();
    let mut avail = width;
    if let Some(liked) = liked {
        let heart = if liked { "♥" } else { "♡" };
        avail = avail.saturating_sub(Span::raw(heart).width() + 1);
        spans.push(Span::styled(heart, if liked { RED } else { MUTED }));
        spans.push(Span::raw(" "));
    }
    spans.push(Span::styled(fit(&track.title, avail).into_owned(), BOLD));
    Line::from(spans)
}

fn detail_text(track: &crate::model::Track) -> String {
    let mut detail = String::from(clean(&track.artist).as_ref());
    if !track.album.is_empty() {
        if !track.artist.is_empty() {
            detail.push_str(" · ");
        }
        detail.push_str(clean(&track.album).as_ref());
    }
    detail
}

fn progress_line(frame: &mut Frame, area: Rect, elapsed: f64, duration: f64, volume: u8) {
    let width = usize::from(area.width);
    if width == 0 {
        return;
    }
    let clock = format!("{}/{}", time(elapsed), time(duration));
    let vol = format!("VOL {:>3}%", volume);
    let full_suffix = format!("{clock}  {vol}");
    let suffix = if width >= Span::raw(&full_suffix).width() + 6 {
        full_suffix
    } else {
        clock
    };
    let suffix_w = Span::raw(&suffix).width();
    if width <= suffix_w {
        frame.render_widget(Line::styled(fit(&suffix, width).into_owned(), MUTED), area);
        return;
    }
    let bar = width.saturating_sub(suffix_w + 2);
    let fraction = if elapsed.is_finite() && duration.is_finite() && duration > 0.0 {
        (elapsed / duration).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let filled = ((bar as f64) * fraction).floor() as usize;
    let filled = filled.min(bar);
    let tip = if filled > 0 && filled < bar {
        "╸"
    } else {
        ""
    };
    let remainder = bar.saturating_sub(filled + usize::from(!tip.is_empty()));
    let line = Line::from(vec![
        Span::styled("━".repeat(filled), TEXT),
        Span::styled(tip, TEXT),
        Span::styled("─".repeat(remainder), RULE),
        Span::styled(if bar > 0 { "  " } else { "" }, MUTED),
        Span::styled(suffix, MUTED),
    ]);
    frame.render_widget(line, area);
}

fn current_lyric_text<'a>(view: &'a View<'_>) -> Option<&'a str> {
    let next = view
        .lyrics
        .partition_point(|lyric| lyric.at <= view.elapsed);
    next.checked_sub(1)
        .and_then(|idx| view.lyrics.get(idx))
        .map(|lyric| lyric.text.as_str())
        .filter(|text| !text.trim().is_empty())
}

fn feedback_line<'a>(view: &'a View<'_>) -> Option<(&'a str, ratatui::style::Style)> {
    match view.status {
        BackendStatus::Error(reason) | BackendStatus::Setup(reason) => Some((reason.as_str(), RED)),
        _ => view
            .notice
            .map(|text| (text, RED))
            .or_else(|| view.message.map(|text| (text, MUTED))),
    }
}
