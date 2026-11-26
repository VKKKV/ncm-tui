# ncm-tui

A Vim-style terminal client for NetEase Cloud Music. The Now, Search, Queue,
Lists, and Help tabs share a playback header. A truecolor terminal at 120×36
shows the full tab rail and both covers. Smaller windows reflow the layout.

## Run the demo

```sh
cargo run -- --demo
```

The demo uses in-process fixtures and procedural covers. It simulates playback,
search, queue changes, recommendations, and favorites without playing audio or
accessing the network.

## Set up real playback

Requirements: Rust with Cargo, a truecolor terminal, `mpv`, and network access
to NetEase Cloud Music. Node.js is not required.

```sh
cargo build --release
./target/release/ncm-tui --login
./target/release/ncm-tui
```

`--login` prints a QR code. Scan it with the NetEase Cloud Music app; the session
cookie is written to `$XDG_STATE_HOME/ncm-tui/cookie` (default
`~/.local/state/ncm-tui/cookie`) with mode 0600. The TUI does not ask for an API
key or run an interactive credential wizard.

If CNMPlayer already has a valid session, import it explicitly:

```sh
./target/release/ncm-tui --import-session ~/.config/cnmplayer/auth/session.toml
```

The importer accepts CNMPlayer's `cookie = "..."` TOML line or a plain cookie
file, requires `MUSIC_U`, and writes only the session cookie to the same 0600
state file. It does not read CNMPlayer's configuration on every launch.

Without a saved login the TUI still starts in anonymous mode: search, daily
recommendations, lyrics, album/playlist reads, and playback URLs work. Liked
songs, saved playlists, saved albums, and account-specific daily recommendations
require the QR login. `NCM_COOKIE` can supply an existing cookie string when a
state file is not wanted.

The backend is [`ncm-api-rs`](https://github.com/SPlayer-Dev/ncm-api-rs), an
unofficial Rust implementation of the NetEase web API. It owns metadata and
authentication; `mpv` owns decoding and audio output. It does not require
the official Open Platform API key.

Unofficial APIs can change without notice. Use them for personal, lawful access
only, and do not enable unblock/circumvention features.

## Default keys

| Keys                                            | Action                                                                |
| ----------------------------------------------- | --------------------------------------------------------------------- |
| `gt` / `gT`, `Tab` / `Shift+Tab`, `1`–`5`       | Cycle tabs or jump directly                                           |
| `h` / `l`, `j` / `k`, `Enter`                   | Focus rail/main, move selection, open or play                         |
| `g` / `G`, `Ctrl+u` / `Ctrl+d`                  | First/last row, half-page up/down                                     |
| `/`, `:`, `Esc`                                 | Search, command line, cancel                                          |
| `Space`, `[` / `]`, `+` / `-`, `Left` / `Right` | Pause/resume, previous/next, volume, seek 5 s                         |
| `i` / `a`                                        | Enter MUSIC control mode                                           |
| `h`/`l`, `j`/`k`, arrows (MUSIC)                 | Previous/next, volume down/up; `H`/`L` seek −/+; `Esc` exits         |
| `Ctrl+a`, `x`, `y` / `Enter`, `n` / `Esc`        | Append song, prompt for clearing queue, confirm or cancel             |
| `d`, `u`                                        | Refresh daily recommendations and favorites in Lists                  |
| `A`, `f`, `Esc`                                 | Open current track's album, favorite the open album, leave album view |
| `r`, `?`, `q`                                   | Refresh, Help, quit                                                   |

`g` waits for `t` or `T` for one sequence timeout before jumping to the first row. To use a row
count that starts with `1`–`5`, prefix it with `0` (`03j` moves three rows).

`MUSIC` is the control mode, entered with `i` or `a` and left with `Esc`. While
it is active, `h`/`Left` and `l`/`Right` move to the previous/next track,
`j`/`Down` and `k`/`Up` change volume, `Space` toggles playback, and `H`/`L`
seek by −/+ 5 seconds. Normal-mode append moved to `Ctrl+a`. Search and command
editing remain on `/` and `:`.

In Lists, `/` searches playlists. Elsewhere it searches songs. Press `Enter` on
an available song or playlist to play it. A dimmed song is unavailable.

Playback pauses automatically when the reported position stops advancing for
five seconds while the backend says it is playing, or when `state` requests time
out. The status line shows `buffering`; the TUI waits four seconds, probes with
`resume`, and clears the buffer state once the position advances. Manual
play/pause, next/previous, seek, or starting another track cancels the automatic
buffer state.

`A` opens the current song's album as a song list in Lists. The album view uses
the album cover in the right panel; `f` favorites the open album and `Esc`
returns to the saved-list view. `:album` does the same as `A`. If playback state
omits the album ID, the backend resolves it with a cloudsearch album lookup
before requesting album tracks.

Commands include `:q`, `:tab <1–5>`, `:play`, `:pause`, `:next`, `:prev`,
`:vol <0–100>`, `:seek <seconds>`, `:search <query>`, `:playlist <query>`,
`:daily`, `:liked`, `:library`, `:album`, `:login`, `:setup`, and `:refresh`.

## Daily and collection playback rules

On the first launch of a local calendar day, the TUI forces the daily
recommendations into sequential order, rebuilds the playback queue with all
daily tracks, and starts the first one. When the last daily track finishes, it
switches to the user's liked playlist in shuffle mode. The "first launch today"
marker lives under `$XDG_STATE_HOME/ncm-tui/last-daily` (default
`~/.local/state/ncm-tui/last-daily`). It is runtime state, not a settings file;
the TUI still has no user-editable configuration.

Playback rules for lists are fixed:

| Source                                           | Mode                                    |
| ------------------------------------------------ | --------------------------------------- |
| Daily recommendations       | sequential, then liked playlist shuffle |
| Liked Songs                 | shuffle                                 |
| Saved playlists             | sequential                              |
| Saved albums                | sequential                              |

Sequential sources use the backend queue order. The liked playlist is shuffled
locally in the TUI: the app fetches the liked tracks, clears the queue, plays
one random track, and picks another random track when the current one ends.
Pressing a different track or starting another source cancels the local shuffle
session.

The daily-to-liked handoff watches the final daily track. It does not trigger
when an earlier daily track ends. A manual track change during the daily queue
cancels the handoff; the next launch will not force daily again on the same day
because the marker is written when the daily playback starts.

## Vim keymap bridge

At startup the TUI discovers the active user configuration instead of assuming
one fixed path:

1. `$HOME/.vimrc`, then `$HOME/.vim/vimrc`
2. `$MYVIMRC` when set
3. `${XDG_CONFIG_HOME:-$HOME/.config}/vim/vimrc`
4. `${XDG_CONFIG_HOME:-$HOME/.config}/${NVIM_APPNAME:-nvim}/init.vim`
5. `${XDG_CONFIG_HOME:-$HOME/.config}/${NVIM_APPNAME:-nvim}/init.lua`

When the selected editor's config exists and its executable is on `PATH`, the
TUI runs one headless query for that editor after startup. It reads the
actual normal-mode maps and the effective `timeoutlen`/`mapleader`, so maps
created by sourced files or plugin `config` functions are included. The query
has a 3-second timeout; if the editor is unavailable, the static parser is the
fallback. This runs the user's editor configuration, so plugin startup side
effects are the same as starting that editor normally. Set
`NCM_TUI_NO_VIM_RUNTIME=1` to force the static read-only parser. The selected
editor's runtime query is the only runtime query; there is no Vim/Neovim
merge when Neovim config is present.

If a Neovim config exists, it is the only config source: `.vimrc` and the Vim
runtime are ignored, and `init.lua` wins over `init.vim`. Without a Neovim
config, the TUI uses `.vimrc`/Vim config and the Vim runtime. Later supported
bindings replace earlier bindings with the same normalized keys.
`mapleader`, `maplocalleader`, and `timeoutlen` from the selected runtime are
authoritative. Static maps can inherit movement, half-page scrolling, tabs,
left/right focus, search, the command line, quit, and Help. For example, a Vim
`<Leader>tn` map to `:tabn<CR>` cycles tabs, and `<C-d>zz` keeps half-page
down. Function or expression mappings, buffer-local mappings, and RHS commands
without a TUI equivalent are skipped. The default bindings stay available
unless a supported user map replaces them. Help reports ignored mappings
separately from parse warnings. See [the supported syntax and actions][vim].

The default sequence timeout is 300 ms. A configured `timeoutlen` is clamped
to 50–1000 ms. With a Space leader, pressing Space alone toggles playback
after the timeout if it starts a longer binding. Without a longer match, the
toggle is immediate. Browse the loaded paths, effective timeout, and imported
bindings in Help with `j` and `k`. `vim runtime` or `nvim runtime` appears as
the source when the corresponding headless query succeeded. Restart the TUI to
reload the files or runtime maps.

## Backend and playback

`ncm-api-rs` supplies search, daily recommendations, liked songs, playlists,
albums, lyrics, and stream URLs. It is pinned to `0.1.0`; the legacy
`song_url` endpoint is used because `song_url_v1` currently fails with
`Invalid parameter` in this setup. Playback is owned by the TUI through
`mpv`'s JSON IPC socket. The selected track's URL is resolved on demand, so
starting a queue does not resolve every track in advance. `mpv` is launched
headless with `--no-video`, `--audio-display=no`, `--load-scripts=no`, and
`--force-window=no`, so user visualizer scripts do not open a separate window.

Without a login, account-bound lists are empty. After `--login`, the app reads
the account ID from the session and exposes the liked playlist as `Liked Songs`
in Lists. The local shuffle and daily-to-liked handoff remain in the TUI; they
are not delegated to an external mode command.

The UI runs independently of API calls and image requests. Idle state polling
runs every 1.75 s, with an immediate state request after playback actions. The
UI draws interpolated progress about every 250 ms. It requests lyrics on track
changes and fetches covers on URL changes. While a cover loads, or if a URL is
missing or fails, the cover panel draws deterministic procedural art with
truecolor half-blocks.

The backend probes the saved session on startup. A missing or invalid session
falls back to an anonymous device token. `mpv` is launched lazily on the first
playback request; if it is missing, the status line reports the setup error.

The API and media availability still need an end-to-end check with a real
account. Local adapter tests use fakes and fixtures; the demo smoke test uses a
real terminal PTY.

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
python3 tests/smoke_pty.py target/release/ncm-tui
python3 tests/smoke_vim_keys.py target/release/ncm-tui
```

The smoke script requires Python 3 and `tmux`. See [the design contract][design]
for the screen layout and command surface.

[design]: docs/DESIGN.md
[vim]: docs/VIM-KEYMAP.md
