"""Exercise the compiled demo at a real 120×36 PTY using tmux and Python 3."""

import argparse
from pathlib import Path
import shlex
import subprocess
import tempfile
import time


def smoke(binary, output):
    with tempfile.TemporaryDirectory(prefix="ncm-pty.") as tmp:
        scratch = Path(tmp)
        socket = scratch / "tmux.sock"
        config = scratch / "tmux.conf"
        config.write_text("set-option -g default-shell /bin/sh\n")
        status = scratch / "status"
        trace = ["PTY 120×36, TERM=tmux-256color"]

        def tmux(*args):
            result = subprocess.run(
                ["tmux", "-S", str(socket), "-f", str(config), *args],
                check=True, capture_output=True, text=True,
            )
            return result.stdout

        def capture():
            return tmux("capture-pane", "-p", "-t", "smoke:0.0")

        def expect(label, condition):
            screen = ""
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                screen = capture()
                if condition(screen):
                    trace.append(f"\n=== {label} ===\n{screen.rstrip()}")
                    print(f"PASS {label}")
                    return
                time.sleep(0.05)
            trace.append(f"\n=== FAILED {label} ===\n{screen.rstrip()}")
            raise AssertionError(f"{label}\n{screen}")

        def keys(*keys):
            tmux("send-keys", "-t", "smoke:0.0", *keys)

        try:
            # Keep a gate ahead of the application until tmux has the requested size.
            start = scratch / "start"
            home = scratch / "home"
            home.mkdir()
            command = (
                f"while ! test -e {shlex.quote(str(start))}; do sleep 0.05; done; "
                f"env -u XDG_CONFIG_HOME NCM_TUI_NO_VIM_RUNTIME=1 HOME={shlex.quote(str(home))} "
                f"TERM=tmux-256color {shlex.quote(str(binary))} --demo; "
                f"printf '%s\\n' \"$?\" > {shlex.quote(str(status))}"
            )
            tmux("new-session", "-d", "-s", "smoke", "-x", "120", "-y", "36", command)
            tmux("set-option", "-t", "smoke", "remain-on-exit", "on")
            assert tmux("display-message", "-p", "-t", "smoke:0.0", "#{pane_width}x#{pane_height}").strip() == "120x36"
            start.touch()
            expect("startup, rail/center/album/playlist", lambda s: all(x in s for x in (
                "search", "NOW PLAYING", "晴天", "ALBUM", "PLAYLIST", "▀", "NORMAL", "playing",
            )))
            def search_view(s):
                return any(line.lstrip().startswith("SEARCH ") for line in s.splitlines()[2:])

            keys("g", "t")
            expect("gt enters Search", search_view)
            keys("1")
            expect("1 returns to Now", lambda s: not search_view(s) and "光落在旧唱片上" in s)
            keys("2")
            expect("2 enters Search", search_view)
            keys("/")
            title = "稻香"
            tmux("send-keys", "-t", "smoke:0.0", "-l", title)
            keys("Enter")
            expect("search shows result", lambda s: any(line.lstrip().startswith("›") and title in line for line in s.splitlines()[8:34]))
            keys("Enter")
            expect("Enter plays result", lambda s: any(title in line for line in s.splitlines()[2:6]))
            keys("Space")
            expect("Space pauses", lambda s: "paused" in s.lower())
            keys("?")
            expect("? opens Help", lambda s: "npm install -g @music163/ncm-cli" in s and "gt / gT" in s)
            tmux("resize-window", "-t", "smoke:0", "-x", "80", "-y", "24")
            expect("resize to 80×24 redraws Help", lambda s: len(s.splitlines()) == 24 and "NORMAL" in s)
            keys("q")
            deadline = time.monotonic() + 5
            while not status.exists() and time.monotonic() < deadline:
                time.sleep(0.05)
            assert status.read_text().strip() == "0"
            trace.append("\nPASS q exits with status 0")
            print(trace[-1].strip())
        finally:
            subprocess.run(["tmux", "-S", str(socket), "kill-server"], capture_output=True)
            if output:
                output.write_text("\n".join(trace) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    smoke(args.binary.resolve(strict=True), args.output)
