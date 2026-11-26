# ncm-tui — design brief

A terminal NetEase Cloud Music client with a Vim-shaped interaction model, backed by
`ncm-api-rs` for metadata/auth and `mpv` for playback. The visual language follows the k174.dev blog:
near-black field, one red accent, mono type, thin rules, right-aligned rail rows with a
short stub, no card chrome, no rounded boxes.

## Non-goals

- Do not implement audio decoding or output; `mpv` owns playback through its JSON IPC socket.
- No web UI, no Electron, no MPRIS in the MVP.
- No writes to the user's home directory during development or tests.
- Do not require the official Open Platform API key.

## Required backend

The backend is `ncm-api-rs`, an unofficial Rust implementation of the NetEase
web API, plus a local `mpv` process.

- Load the session from `NCM_COOKIE` or `$XDG_STATE_HOME/ncm-tui/cookie`
  (default `~/.local/state/ncm-tui/cookie`), mode 0600.
- `ncm-tui --login` prints a QR code and polls the login status. On success it
  writes the session cookie; the TUI itself does not run an interactive login.
- `ncm-tui --import-session <path>` imports a CNMPlayer `session.toml`
  (`cookie = "..."`) or a plain cookie file. Import is explicit; the backend
  does not read another application's config on every launch.
- Without a session, register an anonymous device token. Search, daily
  recommendations, lyrics, reads, and stream URLs remain available; account
  lists are empty until login.
- API mapping:
  - `cloudsearch` for songs, playlists, and albums
  - `recommend_songs` for daily
  - `likelist` plus `song_detail` for Liked Songs
  - `user_playlist` for saved playlists
  - `album_sublist` and `album_sub` for saved albums and favoriting
  - `playlist_track_all` for playlist tracks
  - `album` for album tracks
  - `lyric` for lyrics
  - `song_url` for stream URLs; `song_url_v1` currently fails in this setup
    and must not be the only path
- Resolve a missing album ID with a `cloudsearch` album lookup before requesting
  album tracks or favoriting.
- Parse responses through the shared tolerant normalizer: recursive key lookup
  for `name`/`title`/`songName`, `artists`, `albumName`,
  `coverImgUrl`/`picUrl`, `duration`, `id`, `visible`, `plLevel`, and
  `freeTrailFlag`.
- If `mpv` is absent, report a readable setup error and keep the UI alive.
  `:setup` and `:login` show the setup panel; they do not start a login.
- Pin `ncm-api-rs`; it is an unofficial dependency and may break when NetEase
  changes its API.

Setup reference (document in README):

```sh
cargo build --release
./target/release/ncm-tui --login
./target/release/ncm-tui
```

`mpv` is the only external playback process. It is launched headless with
`--no-video`, `--audio-display=no`, `--load-scripts=no`, and
`--force-window=no`, so a user's mpv visualizer scripts cannot create a
separate window. Linux audio uses its normal output; tests can use
`NCM_TUI_MPV_AO=null` to avoid sound.

## Screen geometry

Minimum useful size: 100×30. At 120×36 the layout is:

```text
keys  j/k row  h/l pane  / search  ? all                         ncm-api
──────────────────────────────────────────────────────────────────────────
 1 now            NOW PLAYING                         ALBUM
 2 search         晴天                                ┌──────────┐
 3 queue            周杰伦 · 叶惠美 · 2003             │  cover   │
 4 lists                                              └──────────┘
 5 help             ━━━━━━━━━━━╸────────────  1:24     PLAYLIST
                    lyrics line                         ┌──────────┐
                    next lyric line                     │  cover   │
                                                       └──────────┘
NORMAL  playing  03/12  1:24/4:27  100%  ? help
```

- Left rail: 22 cells. Vertical tabs, right-aligned labels, number gutter on the left.
  Active row: label red. Inactive: muted grey. No trailing rule or stub.
- Center: flexible, min 40 cells. One column, no border. `NOW PLAYING` micro-label in
  uppercase muted mono, then track title, artist · album, a thin progress rule, and
  lyrics (current line bright, neighbours muted). Search/Queue/Lists/Help replace the
  lower half with their list; the header keeps the current track context.
- Right: 34 cells. `ALBUM` micro-label, cover, `PLAYLIST` micro-label, cover. Covers are
  drawn as truecolor half-blocks (`▀`, foreground = top pixel, background = bottom
  pixel). If a cover URL is missing or still loading, draw a deterministic procedural
  cover from a hash of the title/playlist name; never leave the panel empty.
- Top keybar: 1 row, muted uppercase, keycaps with a thin border (use `[j]` style if
  box-drawing keycaps get noisy). Right side shows the backend name only; setup and
  error states replace the name with their status text.
- Bottom statusline: `NORMAL`/`MUSIC`/`SEARCH`/`COMMAND` mode, queue position, elapsed/total,
  volume, `? help`. Backend health stays in the top bar, not duplicated here. Use red
  only for the active mode and errors.

Responsive rule: below 100 columns hide the right cover panel and move a 12-row cover
under the title; below 80 columns use a single column with a horizontal tab row. The
MVP must not panic at 80×24; exact narrow layout is secondary to 120×36.

## Palette and type

- background `#060606`, text `#ededed`, muted `#7d7d7d`, rule `#2a2a2a`,
  accent `#ff3e3e`, dim accent `#8f2b2b`.
- Terminal mono only. No font files.
- Micro-labels: uppercase, letter-spaced with spaces if needed, muted.
- Use bold rather than background fills for emphasis. One red accent per view.
- Thin rules (`─`, `━`) instead of borders. Cover frames are the only box-like surface,
  and they use a 1-cell rule, not a heavy border.

## Tabs and keys

Tabs: `now`, `search`, `queue`, `lists`, `help`.

- `gt` / `gT`: next / previous tab (Vim tab semantics).
- `1`…`5`: jump to tab. `Tab` / `Shift+Tab` also cycle.
- `h` / `l`: move focus between the left rail and the main pane; when the rail is
  focused, `j`/`k` move the tab selection and `Enter` opens it. When the main pane is
  focused, `j`/`k` move the list selection. This keeps `h`/`l` spatial without stealing
  `gt`/`gT`.
- `j`/`k`: list selection; `g`/`G`: first/last.
- `Ctrl+u` / `Ctrl+d`: half-page.
- `/`: search input; `Enter` submits; `Esc` cancels.
- `:`: command line. MVP commands: `:q`, `:tab <n>`, `:play`, `:pause`, `:next`,
  `:prev`, `:vol <n>`, `:search <q>`, `:login`, `:setup`, `:refresh`.
- `Space`: play/pause. `[` / `]`: previous/next track. `+` / `-`: volume.
- `Enter`: play selected song / open selected list.
- `Ctrl+a`: append selected song to the queue. `x`: clear queue with a confirm prompt.
- `r`: refresh current view. `?`: help tab. `q`: quit.
- `i`/`a`: enter `MUSIC` control mode. `Esc` returns to normal. In `MUSIC`,
  arrows and `h`/`j`/`k`/`l` control playback (`h`/`l` previous/next,
  `j`/`k` volume), `Space` toggles playback, and `H`/`L` seek −/+ 5 s.
- Search/command modes capture text; `Esc` returns to normal. No insert mode beyond
  these two line editors.

## Views

- `now`: current track, artist/album, progress, current lyric + next line. If stopped,
  show a quiet “nothing playing” state and the last known queue.
- `search`: query line, result rows (`title`, `artist`, `album`, duration, playable
  marker). `Enter` plays; `Ctrl+a` queues; unavailable rows are dim and not playable.
- `queue`: queue rows with current marker; `x` clears after a confirm.
- `lists`: daily recommendation tracks, the liked playlist, saved playlists, saved
  albums, and search playlists. `u` refreshes favorites, `d` refreshes daily. Selecting
  the liked playlist starts a local shuffle session (one track at a time, random next);
  saved playlists/albums start sequential; the selected playlist or album feeds the
  right cover panel. `A` opens the current track's album as a track list; `f` favorites
  that album and `Esc` returns to the saved-list view.
- Automatic buffering: when a playing track's reported position stays unchanged for
  five seconds, or a `state` poll fails transiently, the TUI sends `pause`, marks the
  status line `buffering`, and retries with `resume` every four seconds. It clears the
  buffer state when the reported position advances; manual playback, seek, next/prev,
  or a new selection cancels it.
- First launch each local day forces daily playback in sequential order. When the final
  daily track ends, the app starts the liked playlist in shuffle mode. The daily marker
  is runtime state under `$XDG_STATE_HOME/ncm-tui`, not a settings file.
- `help`: keymap and setup commands, in two columns.

## Async and failure behavior

- Poll `state` every 1.75 s in a background task and refresh immediately after playback
  actions. Interpolate the playback position in the UI every 250 ms.
- Search, queue, lyrics, and cover requests run in the background. Show a subtle `…` in
  the statusline. Fetch lyrics on track changes and reuse cover art by URL. When state
  omits the cover URL, use song results or the procedural fallback.
- Detect missing optional Lists commands at runtime. Explain the unavailable action in
  Lists and keep the core tabs available.
- Every backend call has a timeout (state 4 s, others 15 s) and a typed error surface.
- A failed cover fetch falls back to procedural art; a failed search shows the error in
  the list, not a modal.
- On startup, probe the saved ncm-api session (or register an anonymous device)
  and `state`; populate a `BackendStatus` used by the setup panel and statusline.

## Project shape

```text
src/
  main.rs           args, terminal setup, event loop
  app.rs            app state, tab/view state, actions
  backend/
    mod.rs          trait + types
    ncm_api.rs      ncm-api-rs adapter, session, queue, playback
    player.rs       mpv JSON IPC adapter
    demo.rs         fixture backend for --demo
  model.rs          Track, Playlist, Album, Queue, Lyric, BackendStatus
  ui/
    mod.rs          frame layout
    theme.rs        palette/constants
    tabs.rs         left rail
    now.rs          center now-playing
    lists.rs        search/queue/lists/help
    cover.rs        half-block cover + procedural fallback
    status.rs       top keybar + bottom statusline
  input.rs          keymap, modes, counts, gt/gT
  cover.rs          image fetch/decode/resize, cache
tests/              fixture parsing, keymap, layout snapshots
fixtures/           JSON samples for demo/tests
```

## MVP acceptance

1. `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` pass.
2. `cargo run -- --demo` renders 120×36 with left tabs, center title/progress/lyrics,
   right album + playlist covers, top keybar, bottom statusline. Quit with `q`.
3. In a PTY at 120×36, pressing `gt` changes tab; `2` opens search; typing a query and
   `Enter` runs the demo search; `Enter` on a result changes the now-playing track;
   `Space` toggles pause; `?` opens help; `q` exits cleanly.
4. Real mode uses `ncm-api-rs` and `mpv`; no official API key is required. Without a saved session it falls back to anonymous mode;
   without `mpv`, it shows the setup panel and keeps the UI alive.
5. No panic on missing covers, malformed JSON, backend timeout, or terminal resize.
6. README documents install, `--login`, keys, architecture, and the `--demo` flag.
