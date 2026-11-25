# Vim keymap bridge

The TUI must take its normal-mode keymap from the user's existing Vim/Neovim
configuration. It must not create a config file, write settings, or grow a settings
screen. Configuration discovery follows the active environment rather than a
hardcoded `nvim` path.

## Sources

Discover these files in order, if present:

1. `$HOME/.vimrc`, then `$HOME/.vim/vimrc`
2. `$MYVIMRC` when set
3. `${XDG_CONFIG_HOME:-$HOME/.config}/vim/vimrc`
4. `${XDG_CONFIG_HOME:-$HOME/.config}/${NVIM_APPNAME:-nvim}/init.vim`
5. `${XDG_CONFIG_HOME:-$HOME/.config}/${NVIM_APPNAME:-nvim}/init.lua`

Selection is exclusive: if a Neovim config exists at the `NVIM_APPNAME` path,
it is the only source and `.vimrc` is ignored. Within Neovim, `init.lua` wins
over `init.vim`. Only when no Neovim config exists does the TUI read Vim
configuration. Later selected source entries override earlier entries for the
same key sequence and for `mapleader` / `timeoutlen`.

After the static pass, run exactly one query for the selected editor when its
config file exists and its executable is on `PATH`:

```text
vim -es -Nu <vimrc> -i NONE -n -c '<query>' -c 'qa!'
nvim --headless -c '<query>' -c 'qa!'
```

The Vim query uses `maplist()`; the Neovim query uses
`vim.api.nvim_get_keymap("n")`. The selected runtime returns normal-mode maps
with static RHS strings, plus the effective `timeoutlen` and `mapleader`. This
follows sourced files and plugin `config` functions. It executes the selected
editor configuration, with the same plugin startup side effects as opening
that editor; keep a 3-second timeout and fall back to the static parser if it
fails. Set `NCM_TUI_NO_VIM_RUNTIME=1` to skip the runtime query. The TUI itself
writes no files and does not pass a shell.

Static parsing does not scan `lua/**` or plugin directories. Missing entry files
are normal. Help counts unreadable or malformed inputs, unknown key notation, and
limit violations as warnings. Unsupported mappings are counted separately as
ignored. Successful runtime queries appear in Help as `vim runtime` and
`nvim runtime`.

Cap each file at 2 MiB and the total number of parsed mappings at 500.

## What to parse

### Vimscript

Normal-mode mapping commands only:

- `map`, `nmap`, `nnoremap`, `noremap` (normal part; not `map!`)
- Ignore `xnoremap`, `vnoremap`, `snoremap`, `onoremap`, `inoremap`, `cnoremap`,
  `tnoremap`, `lnoremap`, `noremap!`, etc.

Strip mapping attributes: `<silent>`, `<script>`, `<nowait>`, `<unique>`. Skip a
mapping with `<buffer>` or `<expr>` (the RHS is not a static command). LHS may use
`<Leader>`, `<LocalLeader>`, `<C-x>`, `<S-x>`, `<A-x>`, `<M-x>`, `<CR>`, `<Esc>`,
`<Tab>`, `<S-Tab>`, `<Space>`, `<lt>`, `<Bslash>`, `<Bar>`, arrows, function keys.
RHS must be a static string; skip `:call`, `<SID>`, `<Plug>`, `<SNR>` mappings.

### Lua

Parse static `vim.keymap.set(...)` and `vim.api.nvim_set_keymap(...)` calls.
Support aliases assigned to either function, e.g.:

```lua
local map = vim.keymap.set
local km = vim.api.nvim_set_keymap
map("n", "<leader>q", "<cmd>q<cr>", { desc = "Quit" })
```

- Modes: `"n"` / `"normal"` or a table containing `"n"` / `"normal"`.
  Skip modes that do not include normal mode. Skip `"!"`.
- Skip `opts.buffer = true` and `opts.expr = true`.
- RHS must be a Lua string literal. A function RHS is ignored; do not try to
  interpret the function body.
- Support single/double quoted strings and long-bracket strings. Handle escaped
  quotes; do not mistake commas inside strings/tables/functions for argument
  separators.
- `vim.g.mapleader` and `vim.g.maplocalleader` set the leader values. `mapleader`
  from `.vimrc` (`let mapleader=" "` / `let g:mapleader=" "`) is also supported.
  Default leader is `\`.
- `set timeoutlen=N` and `vim.opt.timeoutlen = N` / `vim.o.timeoutlen = N` set the
  sequence timeout. Last value wins. Clamp to 50..1000 ms; default 300 ms.
- Do not evaluate variables, concatenation, `require`, or function calls.

## Key normalization

Represent a normalized key as `(KeyCode, KeyModifiers)`. A binding is a sequence
of 1..8 normalized keys. Normalize consistently so parsed LHS and crossterm events
compare equal:

- ASCII uppercase letter: lowercase char + SHIFT.
- ASCII lowercase letter with SHIFT: lowercase char + SHIFT.
- `<S-Tab>` -> BackTab (or Tab + SHIFT canonicalized consistently).
- `<CR>`/`<Enter>` -> Enter; `<Esc>` -> Esc; `<Space>` -> Char(' ').
- `<C-d>` -> Char('d') + CONTROL; `<C-Up>` -> Up + CONTROL.
- `?`, `:`, `!`, `|` etc. are printable chars; ignore implicit SHIFT on them.
- `<Leader>` expands to the current leader sequence (usually one key).
- Unknown `<...>` notation: ignore the whole mapping, record a warning.

## RHS to TUI action

Only recognize commands with a TUI analogue. Strip `<cmd>`/`<Cmd>`, leading `:`,
and trailing `<CR>`/`<cr>`; allow an optional trailing `zz`, `zv`, or `z.` for
movement commands. Then recognize:

| Vim RHS | TUI action |
| --- | --- |
| `j`, `gj`, `<Down>` | move down |
| `k`, `gk`, `<Up>` | move up |
| `gg` | first |
| `G` | last |
| `<C-d>` | half page down |
| `<C-u>` | half page up |
| `gt`, `:tabnext`, `:tabn`, `<cmd>tabnext<cr>` | next tab |
| `gT`, `:tabprevious`, `:tabp`, `:tabprev` | previous tab |
| `:tabnext N`, `:tabn N`, `Ngt` | jump to tab N (1-based, 1..5) |
| `:wincmd h`, `<C-w>h` | focus left rail |
| `:wincmd l`, `<C-w>l` | focus main pane |
| `/` | open search |
| `:` | open command line |
| `:q`, `:quit`, `:qa`, `:qall`, `<cmd>q<cr>` | quit |
| `?` | help |

Do not map bare `q` (Vim records a macro), `n`/`N` (search next/prev), buffer,
window-resize, plugin, comment, diagnostic, or file commands: the TUI has no
equivalent. Do not invent music-specific mappings from `desc` text.

## Binding merge rules

1. Start from the current defaults (`gt`, `gT`, `1`..`5`, `j`/`k`, `h`/`l`,
   `g`/`G`, `C-u`/`C-d`, `/`, `:`, `Space`, `[`/`]`, `+`/`-`, `q`, `?`, etc.).
2. Add every recognized static user binding, then the selected editor's
   runtime bindings.
3. If a user binding has exactly the same LHS as a default:
   - same action: no change;
   - different action: the user binding replaces the default (explicit Vim map
     wins).
4. If a user binding is a prefix or extension of another binding, keep both and use
   sequence matching with the Vim `timeoutlen`.
5. Do not remove a default merely because the user mapped that key to an
   unrecognized command. The TUI would become inoperable; record it as ignored.

Example from the current user config:

```vim
let mapleader=" "
nnoremap <silent> <Leader>tn :tabn<CR>
nnoremap <silent> <Leader>tp :tabp<CR>
nnoremap <silent> <Leader>q  :q<CR>
nnoremap <silent> <Leader>h  :wincmd h<CR>
nnoremap <silent> <Leader>l  :wincmd l<CR>
```

```lua
vim.g.mapleader = " "
vim.opt.timeoutlen = 200
local map = vim.keymap.set
map("n", "<C-d>", "<C-d>zz")
map("n", "<C-u>", "<C-u>zz")
map("n", "<leader>q", "<cmd>q<cr>")
```

Resulting additions: `Space t n` = next tab, `Space t p` = previous tab,
`Space q` = quit, `Space h` = focus rail, `Space l` = focus main. `gt`/`gT`
remain. `Space` alone remains play/pause after the 200 ms ambiguity timeout.

## Input state machine

Replace the ad-hoc `g` deadline with a general sequence matcher. It must coexist
with counts and the four input modes.

- Normal mode: a key starts/extends a pending sequence. If the sequence is an exact
  binding and not a prefix of a longer binding, execute immediately. If it is a
  prefix, wait for the next key or `timeoutlen`. On timeout, execute the exact
  binding if there is one; otherwise discard.
- If a longer candidate does not match, execute the exact shorter binding (if any)
  and then process the new key as a fresh sequence. Do not drop keys silently.
- Counts: preserve current behavior. `1`..`5` jump directly to tabs; counts for
  movement/half-page start with `6`..`9` or a leading `0` (`03j`). Apply counts to
  move/half-page actions only.
- Search (`/`), command (`:`), confirm (`y`/`n`) and editor modes consume keys
  exactly as today; Vim sequences must not fire inside a text editor.
- `Space` is both the default play/pause and the leader for `Space t n` etc. The
  exact action is delayed only while a longer sequence is possible.

## Help display

Add a read-only `VIM KEYMAP` block to the Help tab (no controls, no editing):

- loaded source paths, home abbreviated with `~`;
- `timeout N ms`;
- only the user-derived bindings, formatted as e.g. `tab next  space t n`;
- `defaults` / `no config found` when nothing was parsed;
- warning and ignored counts when either is nonzero.

Do not add a Settings tab, a config file, or keymap editing. Restarting the TUI
is the way to reload Vim config.

## Acceptance

1. Parser unit tests for Vimscript + Lua fixtures, leader expansion, attributes,
   buffer/expr/function skip, mode tables, alias calls, timeoutlen, duplicate
   override.
2. Key notation tests: `G`, `T`, `?`, `<C-d>`, `<S-Tab>`, `<CR>`, `<Space>`,
   multi-key leader sequences.
3. Matcher tests: `gt`, `gT`, `Space t n`, `Space t p`, `Space` alone timeout,
   count + movement, unmatched longer candidate, editor isolation.
4. Integration test with a temp `HOME` containing the example `.vimrc` and
   `init.lua`; assert the effective bindings and Help summary.
5. PTY smoke with the temp config: `Space t n` opens Search, `Space t p` returns
   Now, `gt` still works, `Space` alone pauses after timeout, `Space q` exits 0.
6. Existing 30 tests, `cargo fmt --check`, `cargo clippy --all-targets -- -D
   warnings`, `cargo build --release`, and the original demo PTY smoke still pass.
7. No new config file, no settings screen, no writes to `$HOME` except reading the
   three config files.
