use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui_image::picker::Picker;

use super::theme::{BG, BG_RGB, BOLD, MUTED, RED, TEXT, clean, time};
use super::{TrackOverlay, cover, take_cols, take_rows};

fn dim_channel(channel: u8, base: u8) -> u8 {
    ((u16::from(channel) * 2 + u16::from(base) * 3) / 5) as u8
}

fn dim_color(color: Color) -> Color {
    match color {
        Color::Rgb(r, g, b) => Color::Rgb(
            dim_channel(r, BG_RGB.0),
            dim_channel(g, BG_RGB.1),
            dim_channel(b, BG_RGB.2),
        ),
        other => other,
    }
}

fn dim(frame: &mut Frame, area: Rect) {
    let buf = frame.buffer_mut();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if let Some(cell) = buf.cell_mut((x, y))
                && !cell.skip
            {
                if !matches!(cell.fg, Color::Rgb(..)) {
                    cell.modifier.insert(Modifier::DIM);
                }
                cell.modifier.remove(Modifier::BOLD);
                cell.fg = dim_color(cell.fg);
                cell.bg = dim_color(cell.bg);
            }
        }
    }
}

fn level_name(level: &str) -> &str {
    match level {
        "jymaster" => "Master",
        "hires" => "Hi-Res",
        "lossless" => "Lossless",
        "exhigh" => "Ex-High",
        "higher" => "Higher",
        "standard" => "Standard",
        other => other,
    }
}

fn quality_text(quality: &crate::model::AudioQuality) -> String {
    use crate::model::{QualityLevel, QualityRequest};

    let mut text = match &quality.level {
        QualityLevel::Reported(level) => format!("{} (reported)", clean(level_name(level))),
        QualityLevel::Inferred(level) => format!("{} (inferred)", level_name(level)),
        QualityLevel::Unknown => "Unknown".to_owned(),
    };
    match quality.request {
        QualityRequest::V1(level) => text.push_str(&format!(" · v1 req {}", level_name(level))),
        QualityRequest::Legacy(br) => text.push_str(&format!(" · legacy req {}k", br / 1000)),
    }
    if quality.bitrate > 0 {
        text.push_str(&format!(" · {} kbps", quality.bitrate / 1000));
    }
    if quality.size > 0 {
        text.push_str(&format!(" · {:.1} MB", quality.size as f64 / 1_000_000.0));
    }
    if quality.trial {
        text.push_str(" · trial");
    }
    text
}

pub(super) fn bounds(area: Rect, max_width: u16, max_height: u16) -> Rect {
    let width = max_width.min(area.width.saturating_sub(2));
    let height = max_height.min(area.height.saturating_sub(2));
    Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

pub(super) fn centered(
    frame: &mut Frame,
    area: Rect,
    max_width: u16,
    max_height: u16,
    title: &str,
    footer: &str,
) -> Option<Rect> {
    let rect = bounds(area, max_width, max_height);
    if rect.width < 12 || rect.height < 6 {
        return None;
    }
    dim(frame, area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(MUTED)
        .style(Style::new().bg(BG))
        .title(Line::styled(title.to_owned(), BOLD))
        .title_bottom(Line::styled(footer.to_owned(), MUTED).alignment(Alignment::Right));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.width >= 16 {
        let (_, padded) = take_cols(inner, 1);
        let (padded, _) = take_cols(padded, padded.width.saturating_sub(1));
        Some(padded)
    } else {
        Some(inner)
    }
}

pub(super) fn track_info(
    frame: &mut Frame,
    area: Rect,
    info: &TrackOverlay<'_>,
    picker: Option<&Picker>,
) {
    let Some(inner) = centered(frame, area, 72, 20, " TRACK INFO ", " Esc close ") else {
        return;
    };
    let mut lines = vec![
        Line::styled(clean(info.title).into_owned(), BOLD),
        Line::from(vec![
            Span::styled("Artist   ", MUTED),
            Span::styled(
                if info.artist.is_empty() {
                    "Unknown".to_owned()
                } else {
                    clean(info.artist).into_owned()
                },
                TEXT,
            ),
        ]),
        Line::from(vec![
            Span::styled("Album    ", MUTED),
            Span::styled(
                if info.album.is_empty() {
                    "Unknown".to_owned()
                } else {
                    clean(info.album).into_owned()
                },
                TEXT,
            ),
        ]),
        Line::from(vec![
            Span::styled("Duration ", MUTED),
            Span::styled(time(info.duration), TEXT),
        ]),
        Line::from(vec![
            Span::styled("Source   ", MUTED),
            Span::styled(clean(info.source).into_owned(), TEXT),
        ]),
        Line::from(vec![
            Span::styled("Liked    ", MUTED),
            match info.liked {
                Some(true) => Span::styled("♥ Liked", RED),
                Some(false) => Span::styled("♡ Not liked", MUTED),
                None => Span::styled("Unknown", MUTED),
            },
        ]),
        Line::from(vec![
            Span::styled("Status   ", MUTED),
            if info.playable {
                Span::styled("Playable", TEXT)
            } else {
                Span::styled("Unavailable", RED)
            },
        ]),
        Line::from(vec![
            Span::styled("Quality  ", MUTED),
            match info.quality {
                Some(quality) => Span::styled(quality_text(quality), TEXT),
                None => Span::styled("—", MUTED),
            },
        ]),
    ];
    let seed = if info.album.is_empty() {
        info.title
    } else {
        info.album
    };
    if inner.width >= 44 && inner.height >= 7 {
        let art_height = inner.height.min(11);
        let art_width = (art_height.saturating_mul(2)).min(inner.width / 3 + 4);
        let (art_col, rest) = take_cols(inner, art_width);
        let (_, text_col) = take_cols(rest, 2);
        cover::picture(frame, art_col, info.art, seed, picker);
        if text_col.height > lines.len() as u16 + 1 {
            lines.insert(3, Line::default());
        }
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), text_col);
    } else if inner.height >= 14 {
        let (art_row, rest) = take_rows(inner, 6);
        let (_, text_row) = take_rows(rest, 1);
        cover::picture(frame, art_row, info.art, seed, picker);
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), text_row);
    } else {
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }
}
