# ncm-tui — design brief

A terminal NetEase Cloud Music client with a Vim-shaped interaction model, backed by the
official `ncm-cli` (`@music163/ncm-cli`). The visual language follows the k174.dev blog:
near-black field, one red accent, mono type, thin rules, right-aligned rail rows with a
short stub, no card chrome, no rounded boxes.

## Non-goals

- Do not implement playback, audio decoding, or API signing. `ncm-cli` owns all of that.
- Do not copy or wrap `ncm-cli tui`; that TUI has its own fixed arrow-key map.
- No web UI, no Electron, no MPRIS in the MVP.
- No writes to the user's home directory during development or tests.

## Required backend

`ncm-cli` is an external process, not a library.

- Binary lookup: `--ncm-cli <path>` > `NCM_CLI_BIN` > `ncm-cli` on `PATH`.
- Always request machine output: `ncm-cli --output json <command>`.
- Commands used by the MVP:
  - `state`
  - `search song --keyword <q> --limit <n>`
  - `search playlist --keyword <q>` (Lists tab)
  - `play --song --encrypted-id <id> --original-id <id>`
  - `play --playlist --encrypted-id <id> --original-id <id>`
  - `pause`, `resume`, `next`, `prev`, `seek <seconds>`, `volume <0-100>`
  - `queue`, `queue add --encrypted-id <id> --original-id <id>`, `queue clear`
  - `song lyric --songId <encrypted-id>`
  - `recommend daily`
  - `user favorite`
  - `playlist collected`, `playlist tracks --playlistId <id>`
  - `album collected` (fallbacks: `user albums`, `album list`), `album tracks --albumId <id>`
  - `search album --keyword <q>` when playback state has no album ID
  - `album subscribe|collect|like|favorite --albumId <id>` for favoriting an album
  - `mode list` (optional dynamic command; queue order is the fallback)
  - `playlist tracks` feeds the local liked-shuffle session; `album tracks` feeds the sequential album queue
  - `login --check`
- Non-playback commands may require `--userInput "<short intent>"`; make this a
  compatibility switch, default on for search/recommend/user/playlist queries. On explicit
  rejection of `--userInput`, retry once without it and remember the rejection.
- Accept direct JSON and wrappers such as `{ "ok": true, "data": ... }` or
  `{ "data": { "loggedIn": true } }` for login checks.
- Parse tolerantly: recursive key lookup for `name`/`title`/`songName`,
  `artists`, `albumName`, `coverImgUrl`/`picUrl`, `duration`,
  `encryptedId`/`id`, `originalId`, `visible`, `plLevel`, `freeTrailFlag`.
- If `ncm-cli` is absent, unconfigured, or not logged in, the TUI must show a readable
  setup panel, not a panic or a blank screen. `:setup` and `:login` print the exact
  shell commands; the TUI never runs an interactive login itself.

Setup reference (document in README):

```sh
npm install -g @music163/ncm-cli
ncm-cli configure
ncm-cli login --background
```

Linux local playback uses `mpv`; desktop-client (`orpheus`) playback is not a Linux path.

## Screen geometry

Minimum useful size: 100×30. At 120×36 the layout is:

```text
keys  j/k row  h/l pane  / search  ? all                         ncm-cli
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
- On startup, probe `ncm-cli --version`, `login --check`, and `state`; populate a
  `BackendStatus` used by the setup panel and statusline.

## Project shape

```text
src/
  main.rs           args, terminal setup, event loop
  app.rs            app state, tab/view state, actions
  backend/
    mod.rs          trait + types
    ncm_cli.rs      process adapter, JSON normalization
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
4. Real mode shells out to `ncm-cli --output json` and does not require any unofficial
   API. Without a configured `ncm-cli`, it shows the setup panel and still runs.
5. No panic on missing covers, malformed JSON, backend timeout, or terminal resize.
6. README documents install, `ncm-cli` setup, keys, architecture, and the
   `--demo`/`--ncm-cli` flags.
