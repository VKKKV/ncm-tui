# ncm-tui State Machine Audit

Baseline: `6f6bef9` (`main`)

Sections 1–4 describe the baseline audit at that revision. Section 5 lists the
fixes applied on top of it; a defect named above is still present only if
Section 5 does not resolve it or explain why it is intentional.

## 1. State Machine Inventory

| Name | Location | States | Carriers | Explicitness | Concrete Defect |
| --- | --- | --- | --- | --- | --- |
| Terminal screen guard | `src/main.rs:65-86` | `RawAltScreenEntered`, `Restored` | `Screen` RAII unit struct, terminal raw mode, alternate screen, bracketed paste | `explicit` | no defect |
| Main UI event & redraw loop | `src/main.rs:88-127` | `Drawing`, `Polling`, `Exiting` | `dirty: bool`, `draw_at: Instant`, `app.quit: bool`, `app.input_deadline()` | `semi-explicit` | no defect |
| Input mode & key sequence matcher | `src/input.rs:38-342`, `src/keymap.rs:265-322` | `Mode::Normal`, `Mode::Confirm`, `Mode::Music`, `Mode::Editing(Editor)`, plus Normal sub-states (`idle`, `count`, `pending` prefix) | `mode: Mode`, `count: Option<i32>`, `pending: KeySeq`, `shorter: Option<BindingAction>`, `deadline: Option<Instant>` | `semi-explicit` | no defect |
| Vim config discovery, parsing & runtime query | `src/vim_config.rs:24-67`, `102-236`, `265-523`, `914-1025` | `NvimLua` / `NvimVim` / `VimFallback` selection, static parser (`functions` depth, `vim_heredoc`, `lua_tokens` stack, `aliases`, `leader`/`localleader`/`timeout_ms`), `RuntimeQuery` subprocess | `Parser`, `VimConfig`, `leader`/`localleader`, `functions: usize`, `aliases: HashSet<&str>`, `child: Child` in `query_output` | `semi-explicit` | `query_output` waits for child exit before draining `stdout` (`src/vim_config.rs:150-168`), risking pipe-buffer stall up to `RUNTIME_TIMEOUT` if output >64 KiB; `Parser::lua` (`src/vim_config.rs:974`) consumes `count_mapping()` even when `tokens[after].close` is `None`. |
| Daily first-run gate | `src/daily.rs:14-69` | `Armed` (`armed = true`), `Marked` (`armed = false`, persisted date marker) | `DailyGate { path, today, armed }`, file `$XDG_STATE_HOME/ncm-tui/last-daily` | `explicit` | `DailyGate::mark` (`src/daily.rs:53-65`) leaves `.last-daily.<pid>.tmp` behind if writing or renaming fails. |
| Navigation, tab/rail focus, setup & album overlay | `src/app.rs:170-180`, `190-192`, `303-342`, `1083-1179`, `1216-1261`, `1341-1459`, `1561-1665`, `src/ui/mod.rs:167-182` | `tab` (`0..5`), `rail_focused` (`false`/`true`), `setup` overlay, `album_view` (`None` / `Loading` / `Loaded`), `lists_opened` | `tab`, `rail`, `rail_focused`, `setup`, `album_view: Option<AlbumView>`, `album_view.loading`, `lists_opened`, `selected[5]`, `rows[5]`, `notices[5]`, `list_errors[5]` | `cross-module` | (1) `open_current_album` (`src/app.rs:1231-1239`) and `failure(AlbumTracks)` (`src/app.rs:793-798`) do not call `update_rows()`, leaving old list rows visible under the `ALBUM` header; (2) `AlbumTracks` correlates by `id \|\| title` (`src/app.rs:536-539`) and `FavoriteAlbum` borrows `album_view.album.id` without a generation ticket (`src/app.rs:558-566`), allowing cross-album ID corruption or inserting `id: ""` into `saved_albums`; (3) `search(query, true)` clears `list_notice(2, None)` instead of slot `4` (`src/app.rs:1572`) and leaves `album_view` open; (4) `refresh()` in `LISTS` ignores open `album_view` (`src/app.rs:1600-1608`); (5) `AlbumView.loading` is never surfaced in `View`; (6) `Action::Back` (`src/app.rs:1454`) does not close `self.setup`. |
| Backend readiness & probe lifecycle | `src/app.rs:178-179`, `299`, `386-408`, `502-514`, `715-763`, `892-899`, `1456-1459`, `1589-1595` | `Checking`, `Ready` (probed), `Demo`, `Setup(reason)`, `Error(startup_probe)` vs `Error(transient_state)` | `status: BackendStatus`, `demo: bool`, `lists_opened: bool`, `jobs: VecDeque<Work>`, `in_flight: bool` | `semi-explicit` | (1) Startup `Probe` failure sets `BackendStatus::Error`, yet `tick()` (`src/app.rs:387-396`) still polls `State` 1.75s later (`Mpv` succeeds without network), and `update_playback()` (`src/app.rs:892-899`) falsely flips `Error -> Ready` with uninitialized `NcmApi` and skipped `maybe_autoplay_daily()`; (2) `refresh()` (`src/app.rs:1589`) does not re-run `Probe` when startup `Probe` failed with `Error`; (3) `Probe => Ok(Status(Setup))` (`src/app.rs:504-506`) does not reset `App` state like `failure(Error::Setup)` (`src/app.rs:716-743`); (4) `action()` while in `Setup` mutates state before stripping non-`Probe` jobs (`src/app.rs:1456-1459`). |
| Daily autoplay, daily-to-liked handoff & local shuffle | `src/app.rs:74-80`, `193-205`, `530-534`, `573-612`, `650-683`, `766-792`, `908-955`, `1051-1056`, `1181-1214`, `1263-1331`, `1425`, `1636-1639` | `Idle`, `LoadingDaily(auto)`, `StartingDaily(auto)`, `DailyChain`, `LoadingLikedList`, `LoadingLikedTracks`, `Shuffle` | `daily_gate`, `daily_autoplay_done`, `daily_autoplay_waiting`, `daily_play_after_load`, `daily_start_is_auto`, `liked_play_after_load`, `liked_tracks_waiting`, `shuffle`, `daily_chain_active`, `daily_chain_seen`, `daily_chain_last_seen`, `daily_last`, `daily_chain_grace` | `implicit` | (1) `Clear` (`x -> y`) empties the queue (`track: None, queue_len: Some(0)`), which triggers `finish_daily_chain()` (`src/app.rs:914-917`) or `next_shuffle_track()` (`src/app.rs:1306-1308`), restarting playback right after queue clear; (2) No flow generation ticket or cancellation on manual `Play`/`StartPlaylist`/`StartAlbum`/`Clear`, letting stale `Daily`/`StartDaily`/`Favorites`/`PlaylistTracks`/`PlayStandalone` replies hijack newer playback; (3) `:next` (`src/app.rs:1638`) ignores `shuffle` unlike `Action::Next`; (4) `failure(PlayStandalone)` (`src/app.rs:789-804`) does not stop `Shuffle`, causing repeated retries on 1-track lists; (5) `StartDaily` computes `daily_last` from `self.daily` instead of started tracks (`src/app.rs:656-661`). |
| Network stall / automatic buffering recovery | `src/app.rs:88-99`, `206-207`, `359-361`, `748-763`, `878-881`, `957-1049`, `1379-1384`, `1524`, `1625`, `1633`, `1637`, `1641`, `1650` | `BufferState::Idle`, `BufferState::Paused { retry_at, position }`, `BufferState::Probing { deadline, position }` | `buffer: BufferState`, `progress: Option<ProgressSample>`, `playback.playing`, `playback.position`, `playback.track` | `semi-explicit` | (1) When `playback.track` transitions from `Some` to `None` (stopped), `update_playback` (`src/app.rs:879`) skips `cancel_buffering()` (`if playback.track.is_some()`), leaving `Paused`/`Probing` looping forever while stopped; (2) `Action::Clear`, `StartPlaylist`, and `StartAlbum` do not cancel buffering; (3) `failure(Request::State)` (`src/app.rs:758`) uses `Instant::now()` instead of `now`. |
| Search, queue, lyrics & metadata recovery | `src/app.rs:183-185`, `209-217`, `495-529`, `643-649`, `819-906`, `1123-1143`, `1561-1585` | Search (`generation`), Playlist search (`playlist_generation`), Lyrics (`track.id`), `known_songs` cache, `last_played` fallback | `query`, `playlist_query`, `generation`, `playlist_generation`, `songs`, `queue`, `rows[5]`, `notices[5]`, `known_songs`, `last_played` | `semi-explicit` | `rows[0]` duplicates `rows[QUEUE]` (`src/app.rs:1142-1143`); `search(..., false)` completion relies on `search()` having cleared `notices[SEARCH]`; `last_played` metadata merge skips `album_id` (`src/app.rs:850-864`). |
| Backend worker queue & shutdown | `src/app.rs:69-72`, `220-240`, `371-409`, `433-490` | `Idle`, `InFlight`, `Disconnected` | `in_flight: bool`, `jobs: VecDeque<Work>`, `send`, `recv`, `next_poll`, detached `"ncm-api"` worker thread | `cross-module` | (1) `"ncm-api"` `JoinHandle` is dropped on spawn (`src/app.rs:231-240`), so quitting can exit `main()` before `NcmApi`/`Mpv::drop` shuts down `mpv` and deletes `mpv-<pid>.sock`; (2) `send` failure (`src/app.rs:401-405`) does not clear `jobs` or disable polling; (3) `enqueue` deduplicates `FavoriteAlbum` by discriminant (`src/app.rs:447`), dropping earlier album favorites when queued together. |
| Cover art fetch slots (`album`, `playlist`) | `src/app.rs:103-167`, `218-219`, `358`, `1104-1121`, `src/cover.rs:30-69` | `Empty`, `Loading` (`busy: true`), `Loaded`, `Fallback` | `ArtSlot { url, art, busy, send, recv }`, `"cover"` worker thread with 24-entry LRU | `semi-explicit` | `ArtSlot::tick` (`src/app.rs:155-166`) does not handle `TryRecvError::Disconnected`, leaving `busy = true` (and status `…`) permanently stuck if the cover thread exits. |
| NcmApi auth session & playback queue | `src/backend/ncm_api.rs:58-276`, `278-565` | Auth: `Unprobed`, `User(uid)`, `Anonymous`; Playback: `Stopped`, `Playing/Paused` | `LiveApi { client, cookie }`, `NcmApi { queue, index, current, volume, user_id, loaded_at }` | `cross-module` | (1) `LiveApi::probe` treats timeouts/errors as `Ok(None)` and `register_anonymous` wipes `self.cookie = None` and `self.client` before the anonymous request succeeds (`src/backend/ncm_api.rs:145-166`), permanently losing the saved session on transient offline startup; (2) `NcmApi::state()` (`src/backend/ncm_api.rs:368-395`) never clears `current`/`index` when `audio.idle && next_index().is_none()`, staying stuck in `paused` at `0:00` and breaking `DailyChain`/`Shuffle` handoff in real playback; (3) Unplayable/missing-URL `next` track loops endlessly on `State` polls; (4) `start_queue`, `PlayStandalone`, and `Play` mutate `queue`/`index`/`current` before `stream_url` + `player.play` succeed; (5) `NcmApi::volume` and `NcmApi::current` duplicate `Mpv.volume` and `queue[index]`; (6) `Pause`/`Resume`/`Seek` spawn `mpv` when nothing is loaded. |
| mpv subprocess & JSON IPC lifecycle | `src/backend/player.rs:38-292` | `Disconnected`, `Starting`, `Connected`, `Shutdown` | `child: Option<Child>`, `reader: Option<BufReader<UnixStream>>`, `socket: PathBuf`, `request_id: u64`, `volume: u8` | `implicit` | (1) `Mpv::play` (`src/backend/player.rs:210-211`) converts `Error::Setup` (missing `mpv`) into `Error::Exit`, disabling the setup screen; (2) `Mpv::command` transport/timeout/EOF/JSON errors (`src/backend/player.rs:144-170`) do not call `self.shutdown()`, leaving broken `reader` and `child` attached across subsequent polls; (3) `Mpv::ensure` startup errors (`src/backend/player.rs:110-132`) leak zombie/live `child` and stale `socket` files; (4) `Mpv::stop()` (`src/backend/player.rs:238-240`) spawns `mpv` when already disconnected; (5) Event-skip loop has no overall deadline; `request_id` can wrap to `0`. |
| Demo simulation backend | `src/backend/demo.rs:8-198` | `Playing`, `Paused`, `Stopped` | `queue: Vec<Track>`, `state: Playback`, `updated: Instant` | `semi-explicit` | `PlayStandalone` (`src/backend/demo.rs:183-187`) does not reject unplayable/empty-id tracks; `state.queue_len` caches `queue.len()`. |
| JSON normalization & metadata fallback | `src/backend/json.rs:6-334`, `src/model.rs:1-43` | ID precedence (`encrypted -> id -> original`), duration ms/s threshold, playability flags, lyric fallback | `Track { id, original_id, ... }`, `json::playlists(value, favorites, mixed_search)` | `implicit` | `Track::original_id` duplicates numeric `id` and is never read; `json::playlists` carries unused `favorites` and `mixed_search` flags. |
| UI layout overlays & focus rendering | `src/ui/mod.rs:17-44`, `167-182`, `src/ui/lists.rs:14-45`, `67-88`, `src/ui/status.rs:43-136`, `src/ui/tabs.rs:11-48` | Center: `Setup` / `Help` / `Now` / `Album` / `Lists`; Bottom: `Confirm` / `Editor` / `Status`; Right: `Art` / `Procedural` | `View<'a>` (`show_setup`, `status`, `tab`, `rail_focused`, `confirm_clear`, `editor`, `mode`, `buffering`, `lists_title`, `notice`, `message`) | `cross-module` | `ui/status.rs:99` re-parses `view.mode` string (`"search"`) to select `/` vs `:`; `ui/lists.rs:68` hides `›` selection marker on `tab == 0` even when `LAST KNOWN QUEUE` is selectable; `AlbumView.loading` is not shown. |

## 2. Same Fact Represented by Multiple Carriers (Baseline)

1. **Audio volume**: `Mpv.volume` (`src/backend/player.rs:43`) is the real owner (via `AudioState.volume`), while `NcmApi.volume` (`src/backend/ncm_api.rs:284, 553`) is a write-only duplicate that is never read.
2. **Current track in `NcmApi`**: `NcmApi.current: Option<Track>` (`src/backend/ncm_api.rs:283`) duplicates `self.queue.get(self.index)` (`src/backend/ncm_api.rs:281-282`), permitting divergence on partial failures and track completion.
3. **Demo queue length**: `Demo.state.queue_len` (`src/backend/demo.rs:14, 195`) caches `Demo.queue.len()`.
4. **Now vs Queue row vectors**: `App.rows[0]` (`src/app.rs:1142-1143`) clones `App.rows[QUEUE]` (`rows[2]`) purely for `rows[self.tab]` indexing.
5. **Lists error/empty notices**: `App.list_errors: [Option<String>; 5]` (`src/app.rs:214`) is joined into `App.notices[LISTS]` (`src/app.rs:807-816`); `search(..., true)` wrote to `list_errors[2]` instead of `list_errors[4]`.
6. **Daily / Liked / Shuffle playback lifecycle**: Spread across 12 fields (`daily_autoplay_done`, `daily_autoplay_waiting`, `daily_play_after_load`, `daily_start_is_auto`, `liked_play_after_load`, `liked_tracks_waiting`, `shuffle`, `daily_chain_active`, `daily_chain_seen`, `daily_chain_last_seen`, `daily_last`, `daily_chain_grace` at `src/app.rs:194-205`), with `daily_last` duplicating the final playable entry of `daily`.
7. **Selected rail tab**: `App.rail` (`src/app.rs:171`) duplicates `App.tab` (`src/app.rs:170`) whenever `rail_focused == false`.
8. **Editor kind (Search vs Command)**: `Editor.search: bool` (`src/input.rs:48`) is converted to `"SEARCH"`/`"COMMAND"` by `Input::mode()` (`src/input.rs:133-134`), then string-matched back in `ui/status.rs:99`.
9. **Setup screen visibility**: Driven by both `App.setup: bool` (`src/app.rs:180`) and `BackendStatus::Setup(_)` (`src/ui/mod.rs:167`).
10. **Track ID vs original ID**: `Track::original_id` (`src/model.rs:4`) duplicates numeric `Track::id` (`src/backend/json.rs:69-81`) and is never read.

## 3. Signals/Events with Mismatched Sender and Receiver (Baseline)

1. **Sender without receiver — `AlbumView::loading`** (`src/app.rs:85, 551, 795, 1234`): written on start/complete/failure, never read in `App::view` or `src/ui/*.rs` (only checked in unit tests).
2. **Sender without receiver — `Track::original_id`** (`src/model.rs:4`, `src/backend/json.rs:73-80, 97, 118`): populated during JSON normalization and tests, never read anywhere.
3. **Sender without receiver — `NcmApi::volume`** (`src/backend/ncm_api.rs:284, 553`): updated on `Request::Volume`, never read anywhere.
4. **Unused array slots — `App::selected[HELP]` (`selected[4]`), `App::rows[HELP]` (`rows[4]`), `App::notices[0]`, `App::notices[HELP]`** (`src/app.rs:173, 208, 213`): allocated in tab-indexed arrays; `HELP` uses `help_offset` instead of `selected[4]`/`rows[4]`, and `notices[0]`/`notices[4]` are never written.
5. **Receiver without sender — `json::playlists(value, favorites, mixed_search)`** (`src/backend/json.rs:208-233`): `favorites == true` and `mixed_search == true` branches have zero callers (`(false, false)` everywhere).
6. **Receiver without sender — `Probe => Ok(Reply::Status(BackendStatus::Setup(_)))`** (`src/app.rs:504-506`): `NcmApi::probe` and `Demo::probe` never return `Ok(Reply::Status(BackendStatus::Setup(_)))`; setup errors arrive as `Err(Error::Setup(_))`.
7. **Missing error receiver — `Request::PlayStandalone(_)` in `App::failure`** (`src/app.rs:746-804`): sent by `next_shuffle_track`, falls into generic `_ =>` without stopping `ShuffleSession`.
8. **Missing disconnect receiver — `ArtSlot::tick` (`src/app.rs:155-166`) & `App::tick` send failure (`src/app.rs:401-405`)**: `ArtSlot::tick` ignores `TryRecvError::Disconnected`; `App::tick` does not clear `jobs` or stop polling on `send` failure.

## 4. Timers, Deadlines, Child Processes, and Generation Tickets Lacking Cleanup or Correlation (Baseline)

1. **`"ncm-api"` worker thread & `mpv` child shutdown (`src/app.rs:231-240`, `src/backend/player.rs:275-279`)**: `JoinHandle` is dropped on spawn; `App` has no `Drop` coordination to let the worker drop `NcmApi`/`Mpv` before `main()` exits, risking orphaned `mpv` processes and leaked `mpv-<pid>.sock`.
2. **`Mpv::ensure` startup error paths (`src/backend/player.rs:105-133`)**: `try_wait()?` errors and `set_read_timeout`/`set_write_timeout` errors drop `child` without `kill()`/`wait()`, and early-exit/timeout/timeout-config/`set_volume` failures leave `self.socket` on disk.
3. **`Mpv::command` transport/framing failures (`src/backend/player.rs:135-171`)**: `write_all` errors, `read_line` errors/timeouts, EOF (`read == 0`), and invalid JSON leave `self.child` and broken `self.reader` alive instead of calling `self.shutdown()`; event-skipping loop lacks an overall deadline; `request_id` can wrap to `0`.
4. **`Mpv::stop` when idle (`src/backend/player.rs:238-240`)**: Calls `ensure()`, spawning a fresh `mpv` child process when none was running.
5. **`vim_config::query_output` subprocess (`src/vim_config.rs:142-171`)**: Drains `stdout` only after child exits, risking a pipe stall until `RUNTIME_TIMEOUT` (3 s) if output exceeds pipe buffer size; calls `child.wait()` twice on normal completion.
6. **Uncorrelated `App` async requests (`src/app.rs:495-572`, `793-801`, `1238`, `1259`)**:
   - `AlbumTracks` correlates by `id || title` (unsafe across same-title albums or reopened views) and does no correlation on `failure`.
   - `FavoriteAlbum` has no generation ticket and mutates `album.id` from whatever `album_view` is currently open.
   - `Daily`, `StartDaily`, `Favorites`, `PlaylistTracks`, and `PlayStandalone` use `generation: 0` with no flow cancellation ticket.
7. **`BufferState` & `ProgressSample` timers (`src/app.rs:88-99`, `878-881`, `957-1043`)**: Not cleared when track changes to `None` (`stopped`) or on `Clear`/`StartPlaylist`/`StartAlbum`; `failure(State)` uses `Instant::now()` instead of `now`.
8. **`DailyChain` & `ShuffleSession` grace timers (`src/app.rs:74-80`, `205`, `908-955`, `1283-1331`)**: Not cancelled on `Clear`, `StartPlaylist`, `StartAlbum`, or manual `Play`.
9. **`DailyGate::mark` temporary file (`src/daily.rs:53-65`)**: `.last-daily.<pid>.tmp` is not removed if write/sync/rename fails.
10. **`App::next_poll` (`src/app.rs:224, 387-405`)**: Schedules `Request::State` even before startup `Probe` succeeds (`BackendStatus::Error`) or after worker disconnect.

## 5. Fixes Applied and Tests Added

### Fixes Applied

1. **Consolidated daily/liked/shuffle lifecycle into explicit `PlaybackFlow` with ticket correlation**:
   - Replaced the 12 overlapping boolean/option fields with `PlaybackFlow` (`src/app.rs:84-108`), `cancel_flow` (`src/app.rs:494-497`), and `flow_ticket` (`src/app.rs:242`).
   - Cancelled active/pending flow on `Action::Clear`, `start_track(..., false)`, `StartPlaylist`, `StartAlbum`, and `enter_setup` (`src/app.rs:499-520`, `1641-1646`, `1702-1726`, `1739-1756`).
   - Added ticket checks on `Daily`, `StartDaily`, `Favorites`, `PlaylistTracks`, and `PlayStandalone` completions and failures (`src/app.rs:627-634`, `685-727`, `754-799`, `880-930`).
   - Computed `daily_last` from the started `StartDaily` track snapshot (`src/app.rs:754-774`) and routed `:next` through `next_shuffle_track` when `PlaybackFlow::Shuffle` is active (`src/app.rs:1867-1875`).
2. **Album overlay generation correlation, row refresh, unresolved-ID handling, and playlist search fix**:
   - Added `generation: u64` to `AlbumView` (`src/app.rs:110-115`) and `album_generation` on `App` (`src/app.rs:250`); correlated `AlbumTracks` and `FavoriteAlbum` replies and failures by generation (`src/app.rs:635-680`, `931-945`, `1364-1416`).
   - Prevented `FavoriteAlbum` from dropping distinct albums in `enqueue` (`src/app.rs:522-537`); when `album.id` remains empty (no matching `AlbumView`), `FavoriteAlbum` refreshes `SavedAlbums` and reports `"Album ID unresolved; refreshing saved albums"` instead of falsely reporting `"Album added to saved albums"` (`src/app.rs:661-684`).
   - Updated `open_current_album` to reset `selected[LISTS]` and call `update_rows()`, surfaced `view.loading` via `lists_hint` (`src/app.rs:378-384`), refreshed open `AlbumTracks` in `refresh()` (`src/app.rs:1825-1840`), cleared `list_notice(4, None)` and closed `album_view` in `search(..., true)` (`src/app.rs:1782-1798`), and kept `self.setup` open across `switch_tab` (`Tab`/`Cycle`), closing it explicitly only on `Action::Back`, non-`Setup` `refresh()`, or successful `Probe` (`src/app.rs:604-618`, `1497-1511`, `1655-1661`, `1809-1819`).
3. **Buffering cancellation, startup probe readiness, Setup guard, and duplicate carrier removal**:
   - Removed the `if playback.track.is_some()` guard in `update_playback` (`src/app.rs:1021-1033`) so stopping playback cancels `BufferState` and clears `ProgressSample`; cancelled buffering on `Clear`, `StartPlaylist`, `StartAlbum`, and passed `now` to `failure` (`src/app.rs:854-877`).
   - Added `probed: bool` (`src/app.rs:224`, `441`, `604-618`, `1037-1043`, `1810-1819`) so startup `Probe` errors are not overwritten by `State` polls and `refresh()` re-runs `Probe`; unified `Setup` reset via `enter_setup` and guarded backend-mutating actions while in `BackendStatus::Setup` (`src/app.rs:1534-1561`).
   - Removed duplicate `rows[0]` cloning and unused `notices[0]`/`notices[4]` (`src/app.rs:248`, `251`, `345-347`, `1256-1315`, `1520-1532`), and wired `remember_tracks` on `Queue`, `PlaylistTracks`, and `AlbumTracks` plus `album_id` merge in `last_played` (`src/app.rs:626`, `632`, `641`, `998-1000`).
4. **Worker thread shutdown and cover disconnect handling**:
   - Added `worker_done` synchronization and `Drop for App` (`src/app.rs:262-282`, `1907-1915`) so quitting waits briefly for `"ncm-api"` to drop `NcmApi`/`Mpv` and clean up `mpv` and its socket; handled `TryRecvError::Disconnected` and `send` failure in `App::tick` and `ArtSlot::tick` (`src/app.rs:188-212`, `407-463`).
5. **`mpv` child, socket, and `Error::Setup` lifecycle (`src/backend/player.rs`)**:
   - Preserved `Error::Setup` (and non-`Exit` errors) in `Mpv::play` (`src/backend/player.rs:263-269`).
   - Fixed `Mpv::ensure` (`src/backend/player.rs:79-168`) to call `self.shutdown()` on `child.try_wait()` error and on every `connect_and_init` failure after tracking `self.child`.
   - Cleaned up `child`, `reader`, and `socket` via `shutdown()` on IPC transport, EOF, timeout, or JSON framing errors in `command`/`send_and_recv` (`src/backend/player.rs:170-226`), skipped `0` for `request_id`, added `COMMAND_TIMEOUT`, and made `stop()` a clean no-op when disconnected (`src/backend/player.rs:295-301`).
6. **`NcmApi` auth preservation, end-of-queue idle transition, and carrier cleanup (`src/backend/ncm_api.rs`)**:
   - Added `classify_probe` (`src/backend/ncm_api.rs:140-160`, `180-189`) so `LiveApi::probe` only falls back to anonymous on confirmed unauthenticated responses (`NcmError::AuthRequired`, `code == 301`, or `code == 200` with no `user_id`) and propagates timeouts, `NcmError::Http`, `NcmError::RateLimited`, and non-200 server errors while preserving `self.cookie`/`self.client`; updated `LiveApi::register_anonymous` (`src/backend/ncm_api.rs:167-178`) to replace `self.client`/`self.cookie` only on success.
   - Removed duplicate `NcmApi::volume` and `NcmApi::current` (`src/backend/ncm_api.rs:300-342`); made `start_queue`, `PlayStandalone`, and `Play` atomic via `load_track` (`src/backend/ncm_api.rs:352-389`, `515-551`); skipped spawning `mpv` on `Pause`/`Resume`/`Seek` when nothing is playing (`src/backend/ncm_api.rs:552-581`).
   - Updated `NcmApi::state` (`src/backend/ncm_api.rs:395-433`) to skip unplayable/missing-URL next tracks and clear `self.index`/`self.loaded_at` (`track: None`, stopped) when `audio.idle` at queue end after `LOAD_GRACE`.
7. **Vim config runtime subprocess draining and mapping budget (`src/vim_config.rs`)**:
   - Updated `query_output` / `query_output_with_timeout` (`src/vim_config.rs:142-176`) to drain `stdout` concurrently in a reader thread, avoid double `wait()`, and `kill()` + `wait()` + `join()` on timeout.
   - Updated `Parser::lua` (`src/vim_config.rs:974-988`) to verify `tokens[after].close` before consuming `count_mapping()` budget.
8. **Demo, JSON, model, and daily gate cleanups**:
   - Replaced `Demo.state: Playback` duplicate `queue_len`/`track` carriers with `queue_index`/`playing`/`position`/`volume` and computed `Demo::playback` (`src/backend/demo.rs:8-63`), and validated playability in `Demo` `PlayStandalone` (`src/backend/demo.rs:188-197`).
   - Removed `.last-daily.<pid>.tmp` on failure in `DailyGate::mark` (`src/daily.rs:46-73`).
   - Removed unread `Track::original_id` (`src/model.rs:2-11`) and unused `json::playlists` flags (`src/backend/json.rs:208-219`).

### Intentionally Preserved Items (No Behavioral Defect)

- `ui/status.rs:99` (`mode.eq_ignore_ascii_case("search")`): preserved so `ui::View` keeps its `&'a str` `mode` field used directly by `ui/tests.rs` without adding a redundant field to `View`.
- `ui/lists.rs:68` (`view.tab != 0` suppressing `›` on `Now`): intentional per `docs/DESIGN.md` ("quiet 'nothing playing' state" for the last-known-queue fallback).
- `Probe => Ok(Reply::Status(BackendStatus::Setup(_)))` branch (`src/app.rs:604`): kept for defensive parity with `Error::Setup` across `Backend` implementations/fakes.
- `App.selected[HELP]` / `App.notices[0]` (`src/app.rs:219, 251`): kept as fixed tab-indexed array slots (`HELP` scrolls via `help_offset`; `Now` has no list notice).
- `write_cookie` temporary file handling (`src/backend/ncm_api.rs:750-763`): untouched per the rule against modifying credential/cookie file behavior.

### Tests Added

- `src/app.rs:2664-3034`:
  - `clear_and_stop_cancel_daily_chain_shuffle_and_buffering`
  - `stale_flow_and_album_replies_are_ignored_and_shuffle_handles_next_and_error` (also verifies non-success status when unresolved `FavoriteAlbum` has no matching `AlbumView`)
  - `startup_probe_error_persists_until_reprobed_and_playlist_search_clears_slot_4`
  - `dropping_app_waits_for_backend_worker_cleanup`
  - `setup_resets_state_blocks_playback_actions_and_esc_closes_setup_overlay` (also verifies `Tab`/`Cycle` keep `setup` visible during `BackendStatus::Setup` until `Back` or successful `Probe`)
- `src/backend/player.rs:384-497`:
  - `missing_mpv_preserves_setup_error_and_stop_is_noop_when_disconnected`
  - `command_correlates_request_ids_and_cleans_up_on_socket_eof`
  - `ensure_cleans_up_child_and_socket_on_early_exit`
  - `ensure_cleans_up_child_and_socket_when_connect_init_fails`
- `src/backend/ncm_api.rs:997-1131`:
  - `idle_after_load_grace_skips_unplayable_and_stops_at_queue_end`
  - `failed_start_or_play_keeps_previous_queue_and_preserves_setup_error`
  - `probe_errors_do_not_downgrade_to_anonymous_and_classify_probe_distinguishes_auth` (covers `classify_probe` across `AuthRequired`, `code=200` with/without user, `code=502`, `RateLimited`, `Api`, `Timeout`, `Elapsed`, plus `NcmApi::probe` via `FakeApi`; live HTTP `register_anonymous` requires a real network/account)
- `src/vim_config.rs:1275-1304`:
  - `unclosed_lua_call_does_not_consume_mapping_budget`
  - `query_output_drains_large_stdout_without_deadlock_and_kills_on_timeout`
- `src/backend/demo.rs:240-251`: `PlayStandalone` unplayable track rejection and dynamic `queue_len` verification in `demo_starts_playing_and_search_plays_second_track`
- `src/backend/json.rs:325-351`: `parses_track_ids_and_playlists_from_fixtures`
- `src/daily.rs:128-142`: `mark_cleans_up_temporary_file_when_rename_fails`

## RESULT

- Audited 17 state machines across `src/main.rs`, `src/input.rs`, `src/keymap.rs`, `src/vim_config.rs`, `src/daily.rs`, `src/app.rs`, `src/cover.rs`, `src/model.rs`, `src/backend/*.rs`, and `src/ui/*.rs`.
- Resolved all confirmed state-machine, carrier-duplication, subprocess/socket/thread cleanup, and async correlation defects across `App`, `NcmApi`, `Mpv`, `Demo`, `VimConfig`, `DailyGate`, `json`, and `model`, and explicitly justified the remaining non-defect UI/boundary items.
- Verification run after final edits:
  - `cargo fmt --check`: pass
  - `cargo test`: 68 passed, 0 failed
  - `cargo clippy --all-targets -- -D warnings`: pass (0 warnings)
  - `cargo build --release`: pass
  - `python3 tests/smoke_pty.py target/release/ncm-tui`: pass (all 10 PTY checks)
  - `python3 tests/smoke_vim_keys.py target/release/ncm-tui`: pass (all 8 PTY checks)

