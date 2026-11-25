use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

use super::{Row, View, draw, page_size};
use crate::model::{BackendStatus, Lyric, Playback, SETUP_COMMANDS, Track};

fn view(playback: &Playback) -> View<'_> {
    View {
        tab: 0,
        rail_selection: 0,
        rail_focused: false,
        mode: "NORMAL",
        editor: None,
        status: &BackendStatus::Demo,
        playback,
        elapsed: 84.0,
        lyrics: &[],
        rows: &[],
        selected: 0,
        query: "",
        notice: None,
        message: None,
        pending: false,
        playlist_title: None,
        album_art: None,
        playlist_art: None,
        confirm_clear: false,
        show_setup: false,
    }
}

fn snapshot(width: u16, height: u16, view: &View<'_>) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| draw(frame, view)).unwrap();
    terminal.backend().buffer().clone()
}

fn line(buffer: &Buffer, y: u16, start: u16, width: u16) -> String {
    (start..start + width)
        .map(|x| buffer[(x, y)].symbol())
        .collect()
}

#[test]
fn wide_frame_shows_playback_and_repeatable_truecolor_covers() {
    let playback = Playback {
        track: Some(Track {
            title: "晴天".into(),
            artist: "周杰倫".into(),
            album: "葉惠美".into(),
            duration: 267.0,
            playable: true,
            ..Track::default()
        }),
        playing: true,
        volume: 100,
        queue_index: Some(2),
        queue_len: Some(12),
        ..Playback::default()
    };
    let lyrics = [
        Lyric {
            at: 50.0,
            text: "Current lyric".into(),
        },
        Lyric {
            at: 100.0,
            text: "Next lyric".into(),
        },
    ];
    let mut view = view(&playback);
    view.lyrics = &lyrics;
    view.playlist_title = Some("Favorites");
    view.pending = true;
    let screen = snapshot(120, 36, &view);
    assert!(line(&screen, 0, 0, 120).starts_with("KEYS"));
    assert!(line(&screen, 0, 0, 120).ends_with("● ncm-cli"));
    assert!(line(&screen, 2, 0, 22).contains("now ──"));
    assert!(line(&screen, 2, 22, 64).contains("NOW PLAYING"));
    assert!(line(&screen, 3, 22, 64).contains("晴"));
    assert!(line(&screen, 6, 22, 64).contains("━"));
    assert!(line(&screen, 8, 22, 64).contains("Current lyric"));
    assert!(line(&screen, 9, 22, 64).contains("Next lyric"));
    assert!(screen[(23, 8)].modifier.contains(Modifier::BOLD));
    assert!(!screen[(23, 9)].modifier.contains(Modifier::BOLD));
    assert!(line(&screen, 2, 86, 34).starts_with("ALBUM"));
    assert!(line(&screen, 20, 86, 34).starts_with("PLAYLIST"));
    for y in [4, 22] {
        let cell = &screen[(87, y)];
        assert_eq!(cell.symbol(), "▀");
        assert!(matches!(
            (cell.fg, cell.bg),
            (Color::Rgb(..), Color::Rgb(..))
        ));
    }
    assert!(
        line(&screen, 35, 0, 120)
            .contains("NORMAL  ● demo  …  playing  03/12  1:24/4:27  100%  ? help")
    );
    assert_eq!(screen, snapshot(120, 36, &view));
}

#[test]
fn list_paging_matches_rendered_rows_and_preserves_query_on_error() {
    let playback = Playback::default();
    let rows: Vec<_> = (0..40)
        .map(|i| Row {
            title: format!("Song {i:02}"),
            detail: "Artist · Album".into(),
            duration: Some(90.0),
            playable: i != 39,
            current: i == 38,
        })
        .collect();
    let mut view = view(&playback);
    view.tab = 1;
    view.rows = &rows;
    view.selected = 39;
    view.query = "jay";
    view.notice = Some("Search timed out");
    for (width, height) in [(120, 36), (80, 24), (79, 24)] {
        let screen = snapshot(width, height, &view);
        let text: Vec<_> = (0..height).map(|y| line(&screen, y, 0, width)).collect();
        assert_eq!(
            text.iter().filter(|l| l.contains("Song ")).count(),
            page_size(height, width)
        );
        assert!(text.iter().any(|l| l.contains("›× Song 39")));
        assert!(text.iter().any(|l| l.contains("SEARCH  / jay")));
        assert!(text.iter().any(|l| l.contains("Search timed out")));
        assert_eq!(text.iter().any(|l| l.contains("PLAYLIST")), width >= 100);
        if width < 100 {
            assert!(text.iter().any(|l| l.contains('▀')));
        }
    }
}

#[test]
fn tiny_frame_clips_content_and_keeps_utf8_editor_cursor_in_bounds() {
    let playback = Playback::default();
    let mut view = view(&playback);
    let buffer = "很長的查詢abc";
    view.mode = "SEARCH";
    view.editor = Some((buffer, buffer.len()));
    let mut terminal = Terminal::new(TestBackend::new(8, 4)).unwrap();
    terminal.draw(|frame| draw(frame, &view)).unwrap();
    assert!(line(terminal.backend().buffer(), 3, 0, 8).starts_with("/"));
    assert!(line(terminal.backend().buffer(), 3, 0, 8).contains("abc"));
    assert_eq!(terminal.get_cursor_position().unwrap(), (6, 3).into());
    for (width, height) in [(1, 1), (2, 2), (0, 0)] {
        for tab in 0..5 {
            view.tab = tab;
            snapshot(width, height, &view);
        }
    }
}

#[test]
fn lists_wraps_combined_empty_notices_without_hiding_the_query() {
    let playback = Playback::default();
    let mut view = view(&playback);
    view.tab = 3;
    view.query = "jazz";
    view.notice = Some("No daily recommendations · No favorite playlist · No matching playlists");
    for (width, height) in [(120, 36), (80, 24)] {
        let screen = snapshot(width, height, &view);
        let center_width = if width >= 100 { 62 } else { 56 };
        let text = (0..height)
            .map(|y| line(&screen, y, 23, center_width))
            .collect::<Vec<_>>()
            .join(" ");
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(text.contains("No daily recommendations"));
        assert!(text.contains("No favorite playlist"));
        assert!(text.contains("No matching playlists"));
        assert!(text.contains("LISTS / jazz"));
    }
}

#[test]
fn help_and_setup_show_commands_and_confirm_prompts() {
    let playback = Playback::default();
    let mut view = view(&playback);
    view.tab = 4;
    let text = |view: &View<'_>| {
        let screen = snapshot(120, 36, view);
        (0..36)
            .map(|y| line(&screen, y, 0, 120))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let help = text(&view);
    for entry in [
        "Left/Right",
        ":seek <seconds>",
        ":playlist <query>",
        "playlist in Lists",
    ] {
        assert!(help.contains(entry), "missing {entry}");
    }
    let status = BackendStatus::Setup("ncm-cli is missing".into());
    view.status = &status;
    let help_while_unconfigured = text(&view);
    assert!(help_while_unconfigured.contains("KEYMAP"));
    assert!(help_while_unconfigured.contains("ncm-cli is missing"));
    view.tab = 0;
    view.confirm_clear = true;
    let setup = text(&view);
    for command in SETUP_COMMANDS {
        assert!(help.contains(command), "help missing {command}\n{help}");
        assert!(setup.contains(command), "setup missing {command}");
    }
    assert!(setup.contains("ncm-cli is missing"));
    assert!(setup.contains("Clear queue?"));
}

#[test]
fn transient_backend_error_keeps_the_active_tab_visible() {
    let playback = Playback::default();
    let mut view = view(&playback);
    let status = BackendStatus::Error("state timed out".into());
    view.status = &status;
    view.tab = 2;
    let screen = snapshot(120, 36, &view);
    assert!(line(&screen, 7, 23, 62).starts_with("state timed out"));
    assert_eq!(screen[(23, 7)].fg, Color::Rgb(255, 62, 62));
    assert!(line(&screen, 19, 23, 62).contains("Queue is empty"));

    view.show_setup = true;
    let screen = snapshot(120, 36, &view);
    assert!(line(&screen, 2, 23, 62).starts_with("NCM-CLI SETUP"));
}
