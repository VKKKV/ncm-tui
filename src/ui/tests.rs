use std::sync::OnceLock;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};

use super::{Row, View, draw, help_max_offset, help_page_size, page_size};
use crate::keymap::KeymapHelp;
use crate::model::{BackendStatus, Lyric, Playback, SETUP_COMMANDS, Track};

fn view(playback: &Playback) -> View<'_> {
    static KEYMAP: OnceLock<KeymapHelp> = OnceLock::new();
    View {
        tab: 0,
        rail_selection: 0,
        rail_focused: false,
        mode: "NORMAL",
        editor: None,
        showcmd: None,
        status: &BackendStatus::Ready,
        playback,
        elapsed: 84.0,
        lyrics: &[],
        rows: &[],
        selected: 0,
        query: "",
        notice: None,
        message: None,
        pending: false,
        buffering: false,
        playlist_title: None,
        playlist_label: "PLAYLIST",
        album_title: None,
        lists_title: None,
        lists_hint: None,
        album_art: None,
        playlist_art: None,
        image_picker: None,
        confirm_clear: false,
        show_setup: false,
        vim_keymap: KEYMAP.get_or_init(KeymapHelp::default),
        help_offset: 0,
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
        liked: Some(true),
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
    // Without fetched playlist art, PLAYLIST panel is hidden and ALBUM expands.
    let without_playlist_art = snapshot(120, 36, &view);
    assert!(line(&without_playlist_art, 2, 86, 34).starts_with("ALBUM"));
    assert!(!(0..36).any(|y| line(&without_playlist_art, y, 86, 34).contains("PLAYLIST")));
    assert_eq!(without_playlist_art[(87, 4)].symbol(), "▀");
    assert_eq!(without_playlist_art[(87, 19)].symbol(), "▀");
    assert_eq!(without_playlist_art[(86, 20)].symbol(), "└");

    let playlist_art = crate::cover::test_art([40, 120, 200]);
    view.playlist_art = Some(&playlist_art);
    let screen = snapshot(120, 36, &view);
    assert!(line(&screen, 0, 0, 120).starts_with("ncm-api"));
    assert!(!line(&screen, 0, 0, 120).contains("KEYS"));
    assert!(line(&screen, 15, 0, 22).contains("now"));
    assert!(!line(&screen, 15, 0, 22).contains("─"));
    assert!(line(&screen, 2, 22, 64).contains("NOW PLAYING"));
    assert!(line(&screen, 3, 22, 64).contains("♥"));
    assert!(line(&screen, 3, 22, 64).contains("晴"));
    assert!(line(&screen, 6, 22, 64).contains("━"));
    assert!(line(&screen, 9, 22, 64).contains("Current lyric"));
    assert!(line(&screen, 10, 22, 64).contains("Next lyric"));
    assert!(screen[(23, 9)].modifier.contains(Modifier::BOLD));
    assert!(!screen[(23, 10)].modifier.contains(Modifier::BOLD));
    assert!(line(&screen, 2, 86, 34).starts_with("ALBUM"));
    assert!(line(&screen, 19, 86, 34).starts_with("PLAYLIST"));
    for y in [4, 22] {
        let cell = &screen[(87, y)];
        assert_eq!(cell.symbol(), "▀");
        assert!(matches!(
            (cell.fg, cell.bg),
            (Color::Rgb(..), Color::Rgb(..))
        ));
    }
    let bottom = line(&screen, 35, 0, 120);
    assert!(bottom.starts_with("NORMAL"));
    assert!(bottom.contains("·"));
    assert!(bottom.contains("playing"));
    assert!(bottom.contains("03/12"));
    assert!(bottom.contains("1:24"));
    assert!(bottom.contains("100%"));
    assert!(bottom.contains("? help"));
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
    let playlist_art = crate::cover::test_art([10, 20, 30]);
    let mut view = view(&playback);
    view.tab = 1;
    view.rows = &rows;
    view.selected = 39;
    view.query = "jay";
    view.notice = Some("Search timed out");
    view.playlist_title = Some("Mix");
    view.playlist_art = Some(&playlist_art);
    for (width, height) in [(120, 36), (90, 24), (80, 24), (79, 24)] {
        let screen = snapshot(width, height, &view);
        let text: Vec<_> = (0..height).map(|y| line(&screen, y, 0, width)).collect();
        assert_eq!(
            text.iter().filter(|l| l.contains("Song ")).count(),
            page_size(height, width)
        );
        assert!(text.iter().any(|l| l.contains("▌× Song 39")));
        assert!(text.iter().any(|l| l.contains("SEARCH  / jay")));
        assert!(text.iter().any(|l| l.contains("Search timed out")));
        assert_eq!(text.iter().any(|l| l.contains("PLAYLIST")), width >= 100);
        assert_eq!(text.iter().any(|l| l.contains("ALBUM")), width >= 86);
        assert_eq!(text.iter().any(|l| l.contains('▀')), width >= 86);
    }
}

#[test]
fn album_context_does_not_leak_into_other_tab_headers() {
    let playback = Playback::default();
    let mut view = view(&playback);
    view.tab = 1;
    view.query = "jazz";
    view.lists_title = Some("An Album");
    view.lists_hint = Some("F favorite");
    let screen = snapshot(120, 36, &view);
    let text = (0..36)
        .map(|y| line(&screen, y, 23, 62))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("SEARCH  / jazz"));
    assert!(!text.contains("An Album"));
}

#[test]
fn navigation_tabs_show_saved_playlists_and_albums() {
    let playback = Playback::default();
    let view = view(&playback);
    let screen = snapshot(120, 36, &view);
    // Six tabs are centered in the 33-row rail: 13 blank rows above and below.
    assert!(line(&screen, 15, 0, 22).contains("now"));
    assert!(!(0..15).any(|y| line(&screen, y, 0, 22).contains("now")));
    assert!(line(&screen, 18, 0, 22).contains("playlists"));
    assert!(line(&screen, 19, 0, 22).contains("albums"));
    assert!(line(&screen, 20, 0, 22).contains("?"));
    assert!(!(21..35).any(|y| line(&screen, y, 0, 22).contains("?")));
}

#[test]
fn rail_and_main_focus_are_visually_distinct() {
    let playback = Playback::default();
    let rows = vec![Row {
        title: "Song 00".into(),
        detail: "Artist · Album".into(),
        duration: Some(90.0),
        playable: true,
        current: false,
    }];
    let mut view = view(&playback);
    view.tab = 1;
    view.rows = &rows;
    view.rail_focused = true;
    view.rail_selection = 1;

    let rail = snapshot(120, 36, &view);
    assert!(line(&rail, 16, 0, 22).contains("▌"));
    assert_eq!(rail[(1, 16)].bg, Color::Rgb(255, 62, 62));
    assert!(line(&rail, 35, 0, 120).contains("FOCUS rail"));

    view.rail_focused = false;
    view.selected = 0;
    let main = snapshot(120, 36, &view);
    assert!(line(&main, 10, 23, 62).contains("▌"));
    assert_eq!(main[(23, 10)].bg, crate::ui::theme::FOCUS_BG);
    assert!(line(&main, 35, 0, 120).contains("FOCUS main"));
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
        for tab in 0..6 {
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
        assert!(text.contains("PLAYLISTS / jazz"));
    }
}

#[test]
fn help_and_setup_show_commands_and_confirm_prompts() {
    let playback = Playback::default();
    let mut view = view(&playback);
    view.tab = 5;
    let text = |view: &View<'_>| {
        let screen = snapshot(120, 36, view);
        (0..36)
            .map(|y| line(&screen, y, 0, 120))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let help = text(&view);
    assert!(!help.contains("NOW PLAYING"));
    assert!(!help.contains("Nothing playing"));
    assert_eq!(
        line(&snapshot(120, 36, &view), 2, 23, 62).trim_end(),
        "KEYMAP"
    );
    for entry in [
        "PLAY",
        ":seek <s>|+s|-s",
        ":playlist <query>",
        "jump lyrics/list",
    ] {
        assert!(help.contains(entry), "missing {entry}");
    }
    let status = BackendStatus::Setup("ncm-api is missing".into());
    view.status = &status;
    let help_while_unconfigured = text(&view);
    assert!(!help_while_unconfigured.contains("NOW PLAYING"));
    assert!(help_while_unconfigured.contains("KEYMAP"));
    assert!(help_while_unconfigured.contains("ncm-api is missing"));
    view.tab = 0;
    view.confirm_clear = true;
    let setup = text(&view);
    for command in SETUP_COMMANDS {
        assert!(help.contains(command), "help missing {command}\n{help}");
        assert!(setup.contains(command), "setup missing {command}");
    }
    assert!(setup.contains("ncm-api is missing"));
    assert!(setup.contains("Clear queue?"));
}

fn help_rows(width: u16, height: u16, view: &mut View<'_>) -> Vec<String> {
    let max = help_max_offset(view.vim_keymap, height, width);
    let x = 23;
    let columns = if width >= 100 { 62 } else { 56 };
    let mut rows = Vec::new();
    for offset in 0..=max {
        view.help_offset = offset;
        let screen = snapshot(width, height, view);
        for y in 2..height - 1 {
            let row = line(&screen, y, x, columns);
            if !rows.contains(&row) {
                rows.push(row);
            }
        }
    }
    view.help_offset = 0;
    rows
}

#[test]
fn help_with_defaults_shows_no_config_and_keeps_narrow_setup_visible() {
    let playback = Playback::default();
    let mut view = view(&playback);
    view.tab = 5;
    let rows = help_rows(120, 36, &mut view);
    for entry in [
        "KEYMAP",
        "COMMANDS",
        "SETUP",
        "VIM KEYMAP",
        "timeout 300 ms",
        "defaults / no config found",
    ] {
        assert!(
            rows.iter().any(|row| row.trim_end() == entry),
            "missing {entry}"
        );
    }
    assert!(rows.iter().any(|row| row.starts_with("TABS")));
    let narrow = help_rows(80, 24, &mut view);
    assert!(narrow.iter().any(|row| row.starts_with("TABS")));
    assert!(narrow.iter().any(|row| row.trim_end() == SETUP_COMMANDS[0]));
    assert!(
        !narrow.iter().any(|row| row.trim_end().ends_with("F a")),
        "80-col help wrapped mid-word: {narrow:?}"
    );
    assert!(
        narrow.iter().any(|row| row.trim_end() == "album"),
        "expected 'album' intact on wrapped line: {narrow:?}"
    );
}

#[test]
fn help_with_vim_config_shows_sources_and_bindings_in_wide_layout() {
    let playback = Playback::default();
    let keymap = KeymapHelp {
        sources: vec!["~/.vimrc".into(), "~/.config/nvim/init.lua".into()],
        timeout_ms: 200,
        bindings: vec![
            ("tab next".into(), "space t n".into()),
            ("tab previous".into(), "space t p".into()),
            ("quit".into(), "space q".into()),
        ],
        warnings: 2,
        ignored: 11,
    };
    let mut view = view(&playback);
    view.tab = 5;
    view.vim_keymap = &keymap;
    let rows = help_rows(120, 36, &mut view);
    for expected in [
        "VIM KEYMAP",
        "~/.vimrc",
        "~/.config/nvim/init.lua",
        "timeout 200 ms",
        "tab next  space t n",
        "tab previous  space t p",
        "quit  space q",
        "2 warnings · 11 ignored",
    ] {
        assert!(
            rows.iter().any(|row| row.trim_end() == expected),
            "missing {expected}"
        );
    }
    assert!(rows.iter().any(|row| row.starts_with("TABS")));
}

#[test]
fn help_scroll_reaches_every_binding_and_clamps_to_last_page() {
    let playback = Playback::default();
    let keymap = KeymapHelp {
        sources: vec!["~/.config/nvim/a-very-long-directory-name/init.lua".into()],
        bindings: (0..40)
            .map(|i| (format!("action {i:02}"), "space a".into()))
            .collect(),
        ..KeymapHelp::default()
    };
    let mut view = view(&playback);
    view.tab = 5;
    view.vim_keymap = &keymap;
    for (width, height) in [(120, 36), (80, 24)] {
        assert_eq!(help_page_size(height, width), usize::from(height - 3));
        let last_offset = help_max_offset(&keymap, height, width);
        assert!(last_offset > 0);
        let rows = help_rows(width, height, &mut view);
        let path = &keymap.sources[0];
        let columns = if width >= 100 { 62 } else { 56 };
        let pieces: Vec<_> = (0..path.len())
            .step_by(usize::from(columns))
            .map(|i| &path[i..(i + usize::from(columns)).min(path.len())])
            .collect();
        let trimmed: Vec<_> = rows.iter().map(|row| row.trim_end()).collect();
        assert!(
            trimmed
                .windows(pieces.len())
                .any(|rows| rows == pieces.as_slice())
        );
        let expected: Vec<_> = (0..40).map(|i| format!("action {i:02}  space a")).collect();
        assert_eq!(
            rows.iter()
                .filter(|row| row.starts_with("action "))
                .map(|row| row.trim_end())
                .collect::<Vec<_>>(),
            expected
        );
        view.help_offset = last_offset;
        let last = snapshot(width, height, &view);
        assert_eq!(
            line(&last, height - 2, 23, columns).trim_end(),
            "action 39  space a"
        );
        view.help_offset = usize::MAX;
        assert_eq!(last, snapshot(width, height, &view));
    }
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
    assert!(line(&screen, 10, 23, 62).contains("Queue is empty"));

    view.show_setup = true;
    let screen = snapshot(120, 36, &view);
    assert!(line(&screen, 2, 23, 62).starts_with("NCM-API SETUP"));
}

#[test]
fn responsive_compact_album_priority_and_tiny_terminals() {
    let playback = Playback {
        track: Some(Track {
            title: "Song".into(),
            artist: "Artist".into(),
            duration: 180.0,
            playable: true,
            ..Track::default()
        }),
        playing: true,
        ..Playback::default()
    };
    let playlist_art = crate::cover::test_art([12, 34, 56]);
    let mut view = view(&playback);
    view.playlist_title = Some("Favorites");
    view.playlist_art = Some(&playlist_art);

    // Compact threshold (86..100): ALBUM takes right-hand priority; PLAYLIST & center inline cover stay hidden.
    for width in [86, 99] {
        let screen = snapshot(width, 28, &view);
        let right_x = width - 20;
        assert!(line(&screen, 2, right_x, 20).starts_with("ALBUM"));
        assert!(!(0..28).any(|y| line(&screen, y, 0, width).contains("PLAYLIST")));
        assert!(
            !(0..28).any(|y| line(&screen, y, 22, right_x - 22).contains('▀')),
            "compact width {width} must not render duplicate inline cover"
        );
    }

    // Below COMPACT (85): right cover area disappears and inline cover appears in center on Now tab.
    let screen_85 = snapshot(85, 28, &view);
    assert!(!(0..28).any(|y| line(&screen_85, y, 0, 85).contains("ALBUM")));
    assert!((0..28).any(|y| line(&screen_85, y, 23, 60).contains('▀')));

    // Tiny terminals must never panic, underflow, or draw orphan cover headings without boxes.
    for (width, height) in [(86, 5), (100, 8), (100, 5), (22, 4), (8, 4)] {
        for tab in 0..6 {
            view.tab = tab;
            let screen = snapshot(width, height, &view);
            if height < 7 {
                assert!(!(0..height).any(|y| line(&screen, y, 0, width).contains("ALBUM")));
            }
            if height <= 8 {
                assert!(!(0..height).any(|y| line(&screen, y, 0, width).contains("PLAYLIST")));
            }
        }
    }
}

#[test]
fn conditional_playlist_panel_and_playlists_playing_markers() {
    let playback = Playback::default();
    let art = crate::cover::test_art([200, 100, 50]);
    let mut view = view(&playback);
    view.tab = 3;
    let rows = vec![
        Row {
            title: "Daily Track".into(),
            detail: "Artist · Album".into(),
            duration: Some(200.0),
            playable: true,
            current: true,
        },
        Row {
            title: "Saved Playlist".into(),
            detail: "Saved playlist · sequential".into(),
            duration: None,
            playable: true,
            current: true,
        },
    ];
    view.rows = &rows;
    view.selected = 1;

    // Title without art -> PLAYLIST hidden.
    view.playlist_title = Some("Saved Playlist");
    view.playlist_art = None;
    let no_art = snapshot(120, 36, &view);
    assert!(!(0..36).any(|y| line(&no_art, y, 86, 34).contains("PLAYLIST")));
    assert!(line(&no_art, 10, 23, 62).contains("▸ Daily Track"));
    assert!(line(&no_art, 11, 23, 62).contains("▌▸ Saved Playlist"));

    // Art without title -> PLAYLIST hidden.
    view.playlist_title = None;
    view.playlist_art = Some(&art);
    let no_title = snapshot(120, 36, &view);
    assert!(!(0..36).any(|y| line(&no_title, y, 86, 34).contains("PLAYLIST")));

    // Both title and art at wide width -> PLAYLIST shown.
    view.playlist_title = Some("Saved Playlist");
    let both = snapshot(120, 36, &view);
    assert!(line(&both, 19, 86, 34).starts_with("PLAYLIST"));
}

#[test]
fn list_rows_truncate_with_ellipsis_and_keep_gap_between_title_and_detail() {
    let playback = Playback::default();
    let rows = vec![
        Row {
            title: "Masked Dancers: Concerto in G Minor, Op. 6, No. 1".into(),
            detail: "The Brave Little Abacus · Saved album · sequential".into(),
            duration: None,
            playable: true,
            current: false,
        },
        Row {
            title: "晴天 (钢琴版) [原唱: 周杰伦]".into(),
            detail: "纪钧瀚 (Bryan Chi) · 钢琴放松曲集".into(),
            duration: Some(270.0),
            playable: true,
            current: false,
        },
        Row {
            title: "123456789012345678901".into(),
            detail: "Exact Boundary".into(),
            duration: Some(90.0),
            playable: true,
            current: false,
        },
    ];
    let mut view = view(&playback);
    view.tab = 1;
    view.rows = &rows;
    view.selected = 0;

    for (width, height, center_x, center_width, title_cols, detail_cols) in
        [(120, 36, 23, 62, 28, 27), (80, 24, 23, 56, 25, 24)]
    {
        let screen = snapshot(width, height, &view);
        let row0 = line(&screen, 10, center_x, center_width);
        let row1 = line(&screen, 11, center_x, center_width);
        let row2 = line(&screen, 12, center_x, center_width);

        // Title never touches detail: the final column of the title region stays blank.
        assert_eq!(screen[(center_x + title_cols - 1, 10)].symbol(), " ");
        assert_eq!(screen[(center_x + title_cols - 1, 11)].symbol(), " ");
        assert_eq!(screen[(center_x + title_cols - 1, 12)].symbol(), " ");

        assert!(row0.contains("… The Brave"), "row0={row0:?}");
        assert!(row0.trim_end().ends_with('…'), "row0={row0:?}");
        assert!(
            line(&screen, 11, center_x, title_cols)
                .trim_end()
                .ends_with('…'),
            "row1={row1:?}"
        );
        assert_eq!(screen[(center_x + title_cols, 11)].symbol(), "纪");
        assert!(
            line(&screen, 11, center_x + title_cols, detail_cols)
                .trim_end()
                .ends_with('…'),
            "row1={row1:?}"
        );
        assert!(row1.trim_end().ends_with("4:30"), "row1={row1:?}");
        if width == 80 {
            assert!(!row2.contains('…'), "exact 21-col fit should not ellipsize");
            assert!(row2.contains("123456789012345678901 Exact Boundary"));
        }
        assert_eq!(
            (0..height)
                .filter(|&y| {
                    let row = line(&screen, y, center_x, center_width);
                    row.contains("Masked") || row.contains('晴') || row.contains("12345")
                })
                .count(),
            3
        );
    }
}

#[test]
fn queue_current_marker_keeps_fixed_title_and_detail_columns() {
    let playback = Playback::default();
    let rows = vec![
        Row {
            title: "Alpha".into(),
            detail: "Artist A".into(),
            duration: Some(90.0),
            playable: true,
            current: false,
        },
        Row {
            title: "Concierto de Aranjuez: II. Adagio".into(),
            detail: "Rodrigo".into(),
            duration: Some(210.0),
            playable: true,
            current: true,
        },
        Row {
            title: "Gamma".into(),
            detail: "Artist C".into(),
            duration: Some(120.0),
            playable: false,
            current: false,
        },
    ];
    let mut view = view(&playback);
    view.tab = 2;
    view.rows = &rows;

    for (width, height, title_cols) in [(120, 36, 28u16), (80, 24, 25u16)] {
        for selected in [0, 1] {
            view.selected = selected;
            let screen = snapshot(width, height, &view);
            // Every row starts its title at center_x + 3 and detail at center_x + title_cols.
            for (idx, expected_first, expected_detail) in
                [(0u16, "A", "A"), (1, "C", "R"), (2, "G", "A")]
            {
                let y = 10 + idx;
                let expected_marker = if usize::from(idx) == selected {
                    "▌"
                } else {
                    " "
                };
                let expected_state = if idx == 1 {
                    "▸"
                } else if idx == 2 {
                    "×"
                } else {
                    " "
                };
                assert_eq!(screen[(23, y)].symbol(), expected_marker);
                assert_eq!(screen[(24, y)].symbol(), expected_state);
                assert_eq!(
                    ratatui::text::Span::raw(screen[(24, y)].symbol()).width(),
                    1
                );
                assert_eq!(screen[(25, y)].symbol(), " ");
                assert_eq!(screen[(26, y)].symbol(), expected_first);
                assert_eq!(screen[(23 + title_cols, y)].symbol(), expected_detail);
            }
        }
    }
}

#[test]
fn help_wrap_prefers_spaces_and_separators_before_hard_break() {
    use ratatui::text::Line;

    let lines = vec![
        Line::raw("LISTS   d daily · u favorites · r refresh · f like · F album"),
        Line::raw("alpha·beta·gamma"),
        Line::raw("superlongunbrokenidentifier"),
    ];
    let wrapped: Vec<String> = super::lists::wrap_rows(lines, 12)
        .into_iter()
        .map(|line| line.to_string())
        .collect();
    assert_eq!(
        wrapped,
        vec![
            "LISTS   d",
            "daily · u",
            "favorites ·",
            "r refresh ·",
            "f like · F",
            "album",
            "alpha·beta·",
            "gamma",
            "superlongunb",
            "rokenidentif",
            "ier",
        ]
    );
}
