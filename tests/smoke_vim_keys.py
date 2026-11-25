"""Exercise the Vim keymap bridge in a 120×36 tmux PTY without launching an editor."""

import argparse
import hashlib
import os
from pathlib import Path
import shlex
import subprocess
import tempfile
import time


VIMRC = '''let mapleader=" "
set timeoutlen=900
nnoremap <silent> <Leader>tn :tabn<CR>
nnoremap <silent> <Leader>tp :tabp<CR>
nnoremap <silent> <Leader>q :q<CR>
'''
LUA = '''vim.g.mapleader = " "
vim.opt.timeoutlen = 500
local map = vim.keymap.set
map("n", "<leader>tn", "<cmd>tabnext<cr>")
map("n", "<leader>tp", "<cmd>tabprevious<cr>")
map("n", "<leader>q", "<cmd>q<cr>")
map("n", "<C-d>", "<C-d>zz")
'''


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else None


def snapshot(directory):
    return {path.relative_to(directory): digest(path) for path in directory.rglob("*")}


def smoke(binary, real_home, output):
    with tempfile.TemporaryDirectory(prefix="vimpty.") as temp:
        scratch = Path(temp)
        socket = scratch / "s"
        config = scratch / "tmux.conf"
        config.write_text("set-option -g default-shell /bin/sh\n")
        status = scratch / "status"
        trace = ["PTY 120×36"]
        paths = ()
        if real_home:
            home = Path(os.environ["HOME"])
            nvim = Path(os.environ.get("XDG_CONFIG_HOME") or home / ".config") / "nvim"
            paths = (home / ".vimrc", nvim / "init.vim", nvim / "init.lua")
            before = [digest(path) for path in paths]
            launch = ["env", "NCM_TUI_NO_VIM_RUNTIME=1", str(binary), "--demo"]
        else:
            home = scratch / "home"
            nvim = home / ".config" / "nvim"
            nvim.mkdir(parents=True)
            (home / ".vimrc").write_text(VIMRC)
            (nvim / "init.lua").write_text(LUA)
            before = snapshot(home)
            launch = [
                "env", "-u", "XDG_CONFIG_HOME", "NCM_TUI_NO_VIM_RUNTIME=1",
                f"HOME={home}", str(binary), "--demo",
            ]

        def tmux(*args):
            return subprocess.run(
                ["tmux", "-S", str(socket), "-f", str(config), *args],
                text=True, capture_output=True, check=True,
            ).stdout

        def pane():
            return tmux("capture-pane", "-p", "-t", "vim:0.0")

        def keys(*args):
            tmux("send-keys", "-t", "vim:0.0", *args)

        def expect(label, condition):
            until = time.monotonic() + 5
            screen = ""
            while time.monotonic() < until:
                screen = pane()
                if condition(screen):
                    trace.append(f"\n=== {label} ===\n{screen.rstrip()}")
                    print(f"PASS {label}")
                    return
                time.sleep(0.02)
            raise AssertionError(f"{label}\n{screen}")

        def search(screen):
            return any(line.lstrip().startswith("SEARCH ") for line in screen.splitlines()[2:])

        try:
            command = f"{shlex.join(launch)}; printf '%s\\n' \"$?\" > {shlex.quote(str(status))}"
            tmux("new-session", "-d", "-s", "vim", "-x", "120", "-y", "36", command)
            size = tmux("display-message", "-p", "-t", "vim:0.0", "#{pane_width}x#{pane_height}")
            assert size.strip() == "120x36", size
            expect("demo ready", lambda screen: "NOW PLAYING" in screen and "playing" in screen and "晴天" in screen)
            if not real_home:
                keys("Space", "t", "n")
                expect("Space t n opens Search", search)
            else:
                keys("g", "t")
                expect("gt opens Search with the selected nvim config", search)
            if not real_home:
                keys("Space", "t", "p")
                expect("Space t p opens Now", lambda screen: not search(screen) and "光落在旧唱片上" in screen)
                keys("g", "t")
                expect("gt still opens Search", search)
                keys("?")
                expect("Help shows the selected nvim source and bindings", lambda screen: all(
                    value in screen for value in ("VIM KEYMAP", "~/.config/nvim/init.lua", "timeout 500 ms", "space t n", "space q")
                ))
                start = time.monotonic()
                keys("Space")
                time.sleep(0.12)
                screen = pane()
                assert time.monotonic() - start < 0.5, "sample missed the configured timeout window"
                assert "playing" in screen and "paused" not in screen, screen
                expect("Space alone pauses after the timeout", lambda screen: "paused" in screen)
                elapsed = time.monotonic() - start
                assert 0.49 <= elapsed < 1.2, elapsed
                print(f"PAUSE observed at {elapsed * 1000:.0f} ms (timeout 500 ms)")
            if real_home:
                keys("?")
                expect("actual Help shows the selected nvim source and bindings", lambda screen: all(
                    value in screen for value in ("VIM KEYMAP", "~/.config/nvim/init.lua", "timeout 200 ms", "space q")
                ))
            keys("Space", "q")
            deadline = time.monotonic() + 5
            while not status.exists() and time.monotonic() < deadline:
                time.sleep(0.02)
            assert status.read_text().strip() == "0"
            print("PASS Space q exits with status 0")
            if real_home:
                assert before == [digest(path) for path in paths]
                print("PASS actual entry files unchanged")
            else:
                assert before == snapshot(home)
                print("PASS temporary HOME unchanged")
        finally:
            subprocess.run(["tmux", "-S", str(socket), "kill-server"], capture_output=True)
            if output:
                output.write_text("\n".join(trace) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--real-home", action="store_true", help="use the actual read-only entry files")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    smoke(args.binary.resolve(strict=True), args.real_home, args.output)
