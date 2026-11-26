use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::app::App;
use crate::input::Action;

const MAX_COMMAND: usize = 8192;
const SETTLE: Duration = Duration::from_millis(1500);
const CLIENT_TIMEOUT: Duration = Duration::from_millis(500);

pub(crate) fn socket_path() -> PathBuf {
    if let Some(path) = env::var_os("NCM_TUI_SOCKET").filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    if let Some(runtime) = env::var_os("XDG_RUNTIME_DIR").filter(|path| !path.is_empty()) {
        return PathBuf::from(runtime).join("ncm-tui.sock");
    }
    let base = env::var_os("XDG_STATE_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|path| !path.is_empty())
                .map(|home| PathBuf::from(home).join(".local/state"))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("ncm-tui/ncm-tui.sock")
}

pub(crate) fn client(command: &str) -> Result<(String, bool), String> {
    if command.contains(['\n', '\r']) {
        return Err("commands must not contain newlines".into());
    }
    let path = socket_path();
    let mut stream = UnixStream::connect(&path).map_err(|error| {
        format!(
            "headless daemon is not running at {} ({error})",
            path.display()
        )
    })?;
    stream
        .set_read_timeout(Some(Duration::from_secs(4)))
        .map_err(|error| format!("headless socket: {error}"))?;
    stream
        .write_all(format!("{command}\n").as_bytes())
        .map_err(|error| format!("headless socket: {error}"))?;
    let mut response = String::new();
    BufReader::new(stream)
        .read_line(&mut response)
        .map_err(|error| format!("headless socket: {error}"))?;
    let response = response.trim_end().to_owned();
    if response.is_empty() {
        return Err("headless daemon returned an empty response".into());
    }
    let ok = serde_json::from_str::<Value>(&response)
        .ok()
        .and_then(|value| value.get("ok").and_then(Value::as_bool))
        .unwrap_or(false);
    Ok((response, ok))
}

pub(crate) fn run(mut app: App) -> Result<(), String> {
    let stop = crate::shutdown_signal().map_err(|error| format!("headless signals: {error}"))?;
    let path = socket_path();
    let listener = bind(&path)?;
    let _guard = SocketGuard(path.clone());
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("headless socket: {error}"))?;
    app.resize(120, 36);
    eprintln!("ncm-tui headless: {}", path.display());
    while !app.is_quit() && !stop.load(std::sync::atomic::Ordering::Relaxed) {
        app.tick(Instant::now());
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    if let Err(error) = handle(stream, &mut app) {
                        eprintln!("ncm-tui headless client: {error}");
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(format!("headless socket: {error}")),
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}

fn bind(path: &Path) -> Result<UnixListener, String> {
    if path.as_os_str().len() > 100 {
        return Err(format!(
            "headless socket path is too long (max 100 bytes): {}",
            path.display()
        ));
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        let existed = parent.exists();
        fs::create_dir_all(parent).map_err(|error| format!("headless socket: {error}"))?;
        if !existed {
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
                .map_err(|error| format!("headless socket: {error}"))?;
        }
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.file_type().is_socket() {
                return Err(format!(
                    "refusing to replace non-socket path: {}",
                    path.display()
                ));
            }
            match UnixStream::connect(path) {
                Ok(_) => {
                    return Err(format!(
                        "headless daemon is already running at {}",
                        path.display()
                    ));
                }
                Err(_) => {
                    fs::remove_file(path).map_err(|error| format!("headless socket: {error}"))?;
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("headless socket: {error}")),
    }
    let listener = UnixListener::bind(path).map_err(|error| format!("headless socket: {error}"))?;
    if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
        let _ = fs::remove_file(path);
        return Err(format!("headless socket: {error}"));
    }
    Ok(listener)
}

fn handle(mut stream: UnixStream, app: &mut App) -> Result<(), String> {
    stream
        .set_nonblocking(true)
        .map_err(|error| format!("headless socket: {error}"))?;
    let deadline = Instant::now() + CLIENT_TIMEOUT;
    let mut buffer = [0u8; 1024];
    let mut raw = Vec::new();
    let mut complete = false;
    while raw.len() < MAX_COMMAND && Instant::now() < deadline {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                raw.extend_from_slice(&buffer[..count]);
                if raw.contains(&b'\n') {
                    complete = true;
                    break;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(error) => return Err(format!("headless socket: {error}")),
        }
    }
    stream
        .set_nonblocking(false)
        .map_err(|error| format!("headless socket: {error}"))?;
    if !complete {
        let response = error("command timed out or was incomplete");
        let encoded =
            serde_json::to_string(&response).map_err(|error| format!("headless JSON: {error}"))?;
        stream
            .write_all(format!("{encoded}\n").as_bytes())
            .map_err(|error| format!("headless socket: {error}"))?;
        return stream
            .flush()
            .map_err(|error| format!("headless socket: {error}"));
    }
    let line = String::from_utf8_lossy(&raw);
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let response = if trimmed.len() >= MAX_COMMAND {
        error("command is too long")
    } else {
        dispatch(app, trimmed)
    };
    let encoded =
        serde_json::to_string(&response).map_err(|error| format!("headless JSON: {error}"))?;
    stream
        .write_all(format!("{encoded}\n").as_bytes())
        .map_err(|error| format!("headless socket: {error}"))?;
    stream
        .flush()
        .map_err(|error| format!("headless socket: {error}"))
}

fn dispatch(app: &mut App, line: &str) -> Value {
    let mut parts = line.splitn(2, char::is_whitespace);
    let verb = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
    let argument = parts.next().unwrap_or_default().trim();
    let read_only = matches!(
        verb.as_str(),
        "help"
            | "status"
            | "list"
            | "rows"
            | "tab"
            | "now"
            | "queue"
            | "playlists"
            | "albums"
            | "quit"
            | "refresh"
    );
    if !app.is_ready() && !read_only {
        return error("backend is not ready; use status or refresh");
    }
    match verb.as_str() {
        "" => error("empty command"),
        "help" => help(),
        "status" => status(app),
        "list" | "rows" => list(app),
        "play" => {
            app.command("play");
            settle(app);
            status(app)
        }
        "pause" => {
            app.command("pause");
            settle(app);
            status(app)
        }
        "toggle" => {
            app.action(Action::Toggle);
            settle(app);
            status(app)
        }
        "next" => {
            app.action(Action::Next(1));
            settle(app);
            status(app)
        }
        "prev" | "previous" => {
            app.action(Action::Prev(1));
            settle(app);
            status(app)
        }
        "volume" | "vol" => {
            let Ok(volume) = argument.parse::<u8>() else {
                return error("usage: volume <0-100>");
            };
            if volume > 100 {
                return error("usage: volume <0-100>");
            }
            app.command(&format!("vol {volume}"));
            settle(app);
            status(app)
        }
        "seek" => {
            let Ok(seconds) = argument.parse::<f64>() else {
                return error("usage: seek <seconds>");
            };
            if !seconds.is_finite() {
                return error("usage: seek <seconds>");
            }
            app.command(&format!("seek {seconds}"));
            settle(app);
            status(app)
        }
        "like" => {
            app.action(Action::Like);
            settle(app);
            status(app)
        }
        "add" => {
            app.action(Action::Add);
            settle(app);
            status(app)
        }
        "clear" => {
            app.action(Action::Clear);
            settle(app);
            status(app)
        }
        "search" => {
            if argument.is_empty() {
                return error("usage: search <query>");
            }
            app.command(&format!("search {argument}"));
            settle(app);
            list(app)
        }
        "playlist" => {
            if argument.is_empty() {
                return error("usage: playlist <query>");
            }
            app.command(&format!("playlist {argument}"));
            settle(app);
            list(app)
        }
        "daily" => {
            app.command("daily");
            settle(app);
            status(app)
        }
        "liked" => {
            app.command("liked");
            settle(app);
            status(app)
        }
        "album" => {
            app.command("album");
            settle(app);
            status(app)
        }
        "refresh" => {
            app.command("refresh");
            settle(app);
            status(app)
        }
        "library" => {
            app.command("tab 4");
            settle(app);
            list(app)
        }
        "tab" => {
            let Ok(tab) = argument.parse::<usize>() else {
                return error("usage: tab <1-6>");
            };
            if !(1..=6).contains(&tab) {
                return error("usage: tab <1-6>");
            }
            app.command(&format!("tab {tab}"));
            settle(app);
            list(app)
        }
        "now" => {
            app.command("tab 1");
            settle(app);
            status(app)
        }
        "queue" => {
            app.command("tab 3");
            settle(app);
            list(app)
        }
        "playlists" => {
            app.command("tab 4");
            settle(app);
            list(app)
        }
        "albums" => {
            app.command("tab 5");
            settle(app);
            list(app)
        }
        "select" => match argument.parse::<usize>() {
            Ok(index) if index < app.view(Instant::now()).rows.len() => {
                app.select(index);
                list(app)
            }
            Ok(_) => error("select index is out of range"),
            Err(_) => error("usage: select <zero-based-index>"),
        },
        "open" | "enter" => {
            app.action(Action::Enter);
            settle(app);
            status(app)
        }
        "up" => {
            app.action(Action::Move(-1));
            list(app)
        }
        "down" => {
            app.action(Action::Move(1));
            list(app)
        }
        "first" => {
            app.action(Action::First);
            list(app)
        }
        "last" => {
            app.action(Action::Last);
            list(app)
        }
        "quit" => {
            app.action(Action::Quit);
            json!({"ok": true, "command": "quit"})
        }
        _ => error("unknown command; use ctl help"),
    }
}

fn settle(app: &mut App) {
    let deadline = Instant::now() + SETTLE;
    while Instant::now() < deadline {
        app.tick(Instant::now());
        if !app.busy() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn status(app: &App) -> Value {
    let view = app.view(Instant::now());
    let backend = match view.status {
        crate::model::BackendStatus::Checking => "checking",
        crate::model::BackendStatus::Ready => "ready",
        crate::model::BackendStatus::Setup(_) => "setup",
        crate::model::BackendStatus::Error(_) => "error",
    };
    let backend_message = match view.status {
        crate::model::BackendStatus::Setup(message)
        | crate::model::BackendStatus::Error(message) => Some(message.as_str()),
        _ => None,
    };
    let track = view.playback.track.as_ref().map(|track| {
        json!({
            "id": track.id,
            "title": track.title,
            "artist": track.artist,
            "album": track.album,
            "album_id": track.album_id,
            "duration": track.duration,
            "cover": track.cover,
            "playable": track.playable,
        })
    });
    json!({
        "ok": true,
        "backend": backend,
        "backend_message": backend_message,
        "tab": view.tab + 1,
        "mode": view.mode,
        "playing": view.playback.playing,
        "position": view.elapsed,
        "duration": view.playback.track.as_ref().map(|track| track.duration),
        "volume": view.playback.volume,
        "liked": view.playback.liked,
        "queue_index": view.playback.queue_index,
        "queue_len": view.playback.queue_len,
        "buffering": view.buffering,
        "pending": view.pending,
        "message": view.message,
        "track": track,
    })
}

fn list(app: &App) -> Value {
    let view = app.view(Instant::now());
    let rows: Vec<_> = view
        .rows
        .iter()
        .map(|row| {
            json!({
                "title": row.title,
                "detail": row.detail,
                "duration": row.duration,
                "playable": row.playable,
                "current": row.current,
            })
        })
        .collect();
    json!({
        "ok": true,
        "tab": view.tab + 1,
        "selected": view.selected,
        "query": view.query,
        "notice": view.notice,
        "pending": view.pending,
        "message": view.message,
        "rows": rows,
    })
}

fn help() -> Value {
    json!({
        "ok": true,
        "commands": [
            "status",
            "list (alias: rows)",
            "play | pause | toggle | next | prev (alias: previous)",
            "volume <0-100> (alias: vol) | seek <seconds>",
            "like | add | clear",
            "search <query>",
            "playlist <query>",
            "daily | liked | album | refresh",
            "library (alias: playlists) | queue | playlists | albums | now",
            "tab <1-6>",
            "select <zero-based-index> | open (alias: enter) | up | down | first | last",
            "quit"
        ]
    })
}

fn error(message: impl Into<String>) -> Value {
    json!({"ok": false, "error": message.into()})
}

struct SocketGuard(PathBuf);

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{Backend, Error, Reply, Request};
    use crate::keymap::Keymap;
    use crate::model::{BackendStatus, Playback};

    struct TestBackend;

    impl Backend for TestBackend {
        fn call(&mut self, request: &Request) -> Result<Reply, Error> {
            match request {
                Request::Probe => Ok(Reply::Status(BackendStatus::Ready)),
                Request::State => Ok(Reply::State(Playback::default())),
                _ => Ok(Reply::Ack),
            }
        }
    }

    #[test]
    fn dispatch_reports_status_and_rejects_unknown_commands() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        let status = dispatch(&mut app, "status");
        assert_eq!(status["ok"], true);
        assert_eq!(dispatch(&mut app, "help")["ok"], true);
        assert_eq!(dispatch(&mut app, "nope")["ok"], false);
        settle(&mut app);
        for command in ["volume abc", "seek nope", "tab 9", "search ", "playlist "] {
            assert_eq!(dispatch(&mut app, command)["ok"], false, "{command}");
        }
    }

    #[test]
    fn bind_refuses_to_replace_a_regular_file() {
        let path =
            std::env::temp_dir().join(format!("ncm-tui-bind-test-{}.sock", std::process::id()));
        let _ = fs::remove_file(&path);
        fs::write(&path, b"sentinel").unwrap();
        let result = bind(&path);
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"sentinel");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn sigterm_stops_headless_and_cleans_up_mpv_and_socket() {
        use crate::backend::player::{Audio, Mpv};
        use std::process::Command;

        if std::env::var_os("NCM_TUI_SIGTERM_CHILD").is_some() {
            struct MpvBackend(Mpv);
            impl Backend for MpvBackend {
                fn call(&mut self, request: &Request) -> Result<Reply, Error> {
                    match request {
                        Request::Probe => {
                            self.0.set_volume(50)?;
                            Ok(Reply::Status(BackendStatus::Ready))
                        }
                        Request::State => Ok(Reply::State(Playback::default())),
                        _ => Ok(Reply::Ack),
                    }
                }
            }

            let mut app = App::new(Box::new(MpvBackend(Mpv::new())), Keymap::default()).unwrap();
            app.disable_daily_autoplay();
            run(app).unwrap();
            return;
        }
        if Command::new("mpv")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_err()
        {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ncm-sigterm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("ncm.sock");
        let exe = std::env::current_exe().unwrap();
        let mut child = Command::new(exe)
            .args([
                "--exact",
                "headless::tests::sigterm_stops_headless_and_cleans_up_mpv_and_socket",
            ])
            .env("NCM_TUI_SIGTERM_CHILD", "1")
            .env("XDG_RUNTIME_DIR", &dir)
            .env("NCM_TUI_SOCKET", &sock)
            .env("NCM_TUI_MPV_AO", "null")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mpv_sock = dir.join("ncm-tui").join(format!("mpv-{}.sock", child.id()));
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && (!sock.exists() || !mpv_sock.exists()) {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(sock.exists(), "headless socket did not appear");
        assert!(mpv_sock.exists(), "mpv socket did not appear");

        let kill_status = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(kill_status.success());

        let exit_deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < exit_deadline, "child ignored SIGTERM");
            thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success(), "child exited with {status}");
        assert!(!sock.exists(), "headless socket remained after SIGTERM");
        assert!(!mpv_sock.exists(), "mpv socket remained after SIGTERM");
        let pgrep = Command::new("pgrep")
            .args(["-f", &mpv_sock.to_string_lossy()])
            .status()
            .unwrap();
        assert!(!pgrep.success(), "mpv process remained after SIGTERM");
        let _ = fs::remove_dir_all(&dir);
    }
}
