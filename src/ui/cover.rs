use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::text::{Line, Span};
use ratatui_image::picker::Picker;

use super::take_rows;
use super::theme::MUTED;
use crate::cover::Art;

pub(super) fn panel(
    frame: &mut Frame,
    area: Rect,
    label: &str,
    loading: bool,
    art: Option<&Art>,
    seed: &str,
    picker: Option<&Picker>,
) {
    let max_height = (area.width / 2).min(18);
    let image_height = area.height.saturating_sub(1).min(max_height);
    let image_width = area.width.min(image_height.saturating_mul(2));
    if image_height < 2 || image_width < 2 || area.height < 3 {
        return;
    }
    let height = image_height + 1;
    let y = area.y + area.height.saturating_sub(height) / 2;
    let x = area.x + area.width.saturating_sub(image_width) / 2;
    let heading = Rect::new(area.x, y, area.width, 1);
    let body = Rect::new(x, y + 1, image_width, image_height);
    let heading_line = if loading {
        Line::from(vec![Span::styled(label, MUTED), Span::styled(" …", MUTED)])
    } else {
        Line::styled(label, MUTED)
    };
    frame.render_widget(heading_line, heading);
    picture(frame, body, art, seed, picker);
}

pub(super) fn picture(
    frame: &mut Frame,
    area: Rect,
    art: Option<&Art>,
    seed: &str,
    picker: Option<&Picker>,
) {
    let max_height = (area.width / 2).min(18);
    let height = area.height.min(max_height);
    let width = area.width.min(height.saturating_mul(2));
    if width < 2 || height < 2 {
        return;
    }
    let inner = Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    );

    if let Some(art) = art
        && art.render(frame, inner, picker)
    {
        return;
    }

    let hash = seed.bytes().fold(0x811c9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x01000193)
    });
    let width = u32::from(inner.width);
    let height = 2 * u32::from(inner.height);
    for dy in 0..inner.height {
        for dx in 0..inner.width {
            let pixel = |y| {
                let x = u32::from(dx);
                let [r, g, b] = match art {
                    Some(art) => art.sample(x, y, width, height),
                    None => procedural(hash, x * 64 / width, y * 64 / height),
                };
                Color::Rgb(r, g, b)
            };
            let y = 2 * u32::from(dy);
            if let Some(cell) = frame.buffer_mut().cell_mut((inner.x + dx, inner.y + dy)) {
                cell.set_symbol("▀").set_fg(pixel(y)).set_bg(pixel(y + 1));
            }
        }
    }
}

pub(super) fn sidebar(frame: &mut Frame, area: Rect, wide: bool, view: &super::View<'_>) {
    if area.width < 3 || area.height < 4 {
        return;
    }
    if view.playback.track.is_none() && view.album_title.is_none() {
        return;
    }
    let title = view.album_title.unwrap_or_else(|| {
        view.playback
            .track
            .as_ref()
            .map_or("Nothing playing", |track| track.title.as_str())
    });
    let show_playlist =
        wide && view.playlist_title.is_some() && view.playlist_art.is_some() && area.height >= 9;
    if show_playlist {
        let album_height = area.height.saturating_sub(1) / 2;
        let (album, rest) = take_rows(area, album_height);
        let (_, playlist) = take_rows(rest, 1);
        panel(
            frame,
            album,
            "ALBUM",
            view.album_loading,
            view.album_art,
            title,
            view.image_picker,
        );
        panel(
            frame,
            playlist,
            view.playlist_label,
            view.playlist_loading,
            view.playlist_art,
            view.playlist_title.unwrap_or("Playlist"),
            view.image_picker,
        );
    } else {
        panel(
            frame,
            area,
            "ALBUM",
            view.album_loading,
            view.album_art,
            title,
            view.image_picker,
        );
    }
}

fn procedural(seed: u32, x: u32, y: u32) -> [u8; 3] {
    let dx = x.abs_diff(19 + (seed & 15));
    let dy = y.abs_diff(19 + ((seed >> 4) & 15));
    let rings = (dx * dx + dy * dy) / 38;
    let stripe = (x + y * (1 + ((seed >> 8) & 3))) / 9;
    let light = ((rings * 3) % 41 + (stripe % 4) * 9 + (63 - y) / 2) as u8;
    [
        30 + (seed >> 16 & 95) as u8 + light,
        22 + (seed >> 24 & 63) as u8 + light / 2,
        35 + (seed >> 9 & 95) as u8 + light,
    ]
}
