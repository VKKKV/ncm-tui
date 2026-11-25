# ncm-tui

A Vim-style terminal client for NetEase Cloud Music. The Now, Search, Queue,
Lists, and Help tabs share a playback header. A truecolor terminal at 120×36
shows the full tab rail and both covers. Smaller windows reflow the layout.

## Run the demo

```sh
cargo run -- --demo
```

The demo uses in-process fixtures and procedural covers. It simulates playback,
search, queue changes, recommendations, and favorites without playing audio,
launching `ncm-cli`, or accessing the network.

## Set up real playback

Use Rust with Cargo, a truecolor terminal, Node.js 18+, an API application from
NetEase Cloud Music Open Platform, and `mpv` for Linux playback. Install and
configure the official CLI, then complete the QR login in your terminal.

```sh
npm install -g @music163/ncm-cli
ncm-cli configure
ncm-cli login --background
ncm-cli --output json login --check
cargo run --release
```

`configure` is the interactive wizard; it is not a separate requirement from
having an API key. For non-interactive setup, use the equivalent commands:

```sh
ncm-cli config set appId <AppID>
ncm-cli config set privateKey <PrivateKey>
ncm-cli config set player mpv
ncm-cli login --background
```

The AppID and PrivateKey still come from the NetEase Cloud Music Open Platform;
there is no documented way to use the official CLI without them. If a user already
configured `ncm-cli`, skip `configure` and just verify `login --check`.

For Linux, select `mpv` when configuring `ncm-cli`. The TUI checks login status
and displays setup commands. Perform configuration and login in a separate shell,
then press `r` to retry the checks.

`--ncm-cli /path/to/ncm-cli` overrides `NCM_CLI_BIN`, which overrides the
`ncm-cli` executable on `PATH`. If a command explicitly rejects `--userInput`,
the adapter retries once without it and remembers the rejection for the rest of
that run. `--no-user-input` disables the flag up front. `cargo build --release`
creates `target/release/ncm-tui`.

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
omits the album ID, the app looks it up through `search album` using the album
name and artist before requesting `album tracks`.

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
| Daily recommendations                            | sequential, then liked playlist shuffle |
| Liked playlist (`user favorite`)                 | shuffle                                 |
| Saved playlists (`playlist collected`)           | sequential                              |
| Saved albums (`album collected`, with fallbacks) | sequential                              |

Saved albums fall back to `user albums` and `album list` when
`album collected` is unavailable. Sequential sources call `mode list` when the
installed command tree provides it; queue order and `play --playlist` still
provide sequential behavior when it does not.

The liked playlist is shuffled in the TUI rather than delegated to a
`ncm-cli` mode command. The app fetches the playlist tracks, clears the queue,
plays one random track, and picks another random track when the current one
ends. This keeps shuffle independent of optional CLI commands. Pressing a
different track or starting another source cancels the local shuffle session.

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

## Backend compatibility and timing

The real adapter uses the official CLI's JSON output. Its command tree can vary
with the release and installation. If the CLI rejects an optional Lists command,
Lists reports the missing capability and supported actions remain available.
`ncm-cli commands` shows the actual command tree. See [NetEase/skills #15][issue].
Album favoriting tries `album subscribe`, `album collect`, `album like`, and
`album favorite` in order; if the installed command tree has none of them, the
TUI reports the missing capability instead of pretending the album was saved.

Some CLI versions expose only titles or display labels in `state` and `queue`.
After playing a Search result, the TUI retains that track's metadata for the
matching playback state. A queue row without a song ID stays visible and dimmed.
Use `[` / `]` to navigate playback or Search to play a specific result. Lyrics
require a track ID. The TUI keeps the layout visible when an ID is missing.

The UI runs independently of CLI calls and image requests. Idle state polling
runs every 1.75 s, with an immediate state request after playback actions. The
UI draws interpolated progress about every 250 ms. It requests lyrics on track
changes and fetches covers on URL changes, reusing URLs from song results when
state omits them. While a cover loads, or if a URL is missing or fails, the cover
panel draws deterministic procedural art with truecolor half-blocks.

The CLI, account authorization, playback, and real cover/audio availability need
an end-to-end check on a configured host. Local adapter tests use the fixtures and
an executable CLI double. The demo smoke test uses a real terminal PTY.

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
[issue]: https://github.com/NetEase/skills/issues/15
