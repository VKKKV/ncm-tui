use std::{
    env, fs,
    io::{self, BufRead, BufReader, Write},
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::app::App;
use crate::input::Action;
use crate::mpris;

const MAX_COMMAND: usize = 8192;
const SETTLE: Duration = Duration::from_millis(1500);
const CLIENT_TIMEOUT: Duration = Duration::from_secs(2);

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
        .set_read_timeout(Some(Duration::from_secs(30)))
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

pub(crate) fn run(mut app: App, no_mpris: bool) -> Result<(), String> {
    let stop = crate::shutdown_signal().map_err(|error| format!("headless signals: {error}"))?;
    let path = socket_path();
    let listener = bind(&path)?;
    let _guard = SocketGuard(path.clone());
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("headless socket: {error}"))?;
    app.resize(120, 36);
    let mut media = (!no_mpris)
        .then(|| mpris::Service::start(&app, false))
        .flatten();
    eprintln!("ncm-tui headless: {}", path.display());
    let (tx, rx) = mpsc::channel::<(UnixStream, String)>();
    while !app.is_quit() && !stop.load(std::sync::atomic::Ordering::Relaxed) {
        if let Some(media) = &media {
            media.drain(&mut app);
            if app.is_quit() {
                break;
            }
        }
        let now = Instant::now();
        app.tick(now);
        if let Some(media) = &mut media {
            media.publish(app.media_snapshot(now), now);
        }
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    let tx2 = tx.clone();
                    thread::spawn(move || {
                        if let Err(error) = read_command(stream, tx2) {
                            eprintln!("ncm-tui headless client: {error}");
                        }
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(format!("headless socket: {error}")),
            }
        }
        while let Ok((mut stream, command)) = rx.try_recv() {
            let response = dispatch(&mut app, &command);
            match serde_json::to_string(&response) {
                Ok(encoded) => {
                    let _ = stream.write_all(format!("{encoded}\n").as_bytes());
                    let _ = stream.flush();
                }
                Err(error) => eprintln!("ncm-tui headless JSON: {error}"),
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

fn read_command(stream: UnixStream, tx: mpsc::Sender<(UnixStream, String)>) -> Result<(), String> {
    stream
        .set_read_timeout(Some(CLIENT_TIMEOUT))
        .map_err(|error| format!("headless socket: {error}"))?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) | Err(_) => {
            let mut stream = reader.into_inner();
            let encoded = serde_json::to_string(&error("command timed out or was incomplete"))
                .unwrap_or_default();
            let _ = stream.write_all(format!("{encoded}\n").as_bytes());
            let _ = stream.flush();
            return Ok(());
        }
        Ok(_) => {}
    }
    let command = line.trim_end_matches(['\r', '\n']).to_owned();
    if command.len() >= MAX_COMMAND {
        let mut stream = reader.into_inner();
        let encoded = serde_json::to_string(&error("command is too long")).unwrap_or_default();
        let _ = stream.write_all(format!("{encoded}\n").as_bytes());
        let _ = stream.flush();
        return Ok(());
    }
    let stream = reader.into_inner();
    tx.send((stream, command))
        .map_err(|_| "headless: main loop is gone".to_owned())
}

fn dispatch(app: &mut App, line: &str) -> Value {
    let line = line.replace('\u{1f}', " ");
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
            | "pause"
            | "toggle",
    );
    if !app.is_ready() && !read_only {
        return error("backend is not ready; use status or refresh");
    }
    app.clear_error();
    let result = match verb.as_str() {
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
            if let Some(rest) = argument.strip_prefix("album ") {
                let Ok(index) = rest.trim().parse::<usize>() else {
                    return error("usage: add album <index>");
                };
                app.action(Action::Back);
                app.command("tab 5");
                settle(app);
                if index >= row_count(app) {
                    return error("album index is out of range");
                }
                app.select(index);
                app.action(Action::Add);
                settle(app);
                status(app)
            } else if let Some(rest) = argument.strip_prefix("playlist ") {
                match rest.trim().parse::<usize>() {
                    Ok(index) => {
                        app.command("tab 4");
                        settle(app);
                        if index >= row_count(app) {
                            return error("playlist index is out of range");
                        }
                        app.select(index);
                    }
                    Err(_) => {
                        app.command(&format!("playlist {rest}"));
                        settle(app);
                        app.select(0);
                    }
                }
                app.action(Action::Add);
                settle(app);
                status(app)
            } else {
                app.action(Action::Add);
                settle(app);
                status(app)
            }
        }
        "remove" => {
            app.command("tab 3");
            if !argument.is_empty() {
                let Ok(index) = argument.parse::<usize>() else {
                    return error("usage: remove [index]");
                };
                if index >= queue_len(app) {
                    return error("queue index is out of range");
                }
                app.select(index);
            }
            app.action(Action::Remove);
            settle(app);
            list(app)
        }
        "move" => {
            let mut parts = argument.split_whitespace();
            let (Some(from), Some(to), None) = (parts.next(), parts.next(), parts.next()) else {
                return error("usage: move <from> <to>");
            };
            let (Ok(from), Ok(to)) = (from.parse::<usize>(), to.parse::<usize>()) else {
                return error("usage: move <from> <to>");
            };
            let len = queue_len(app);
            if from >= len || to >= len {
                return error("queue index is out of range");
            }
            app.command("tab 3");
            app.select(from);
            app.action(Action::ShiftQueue(to as i32 - from as i32));
            settle(app);
            list(app)
        }
        "queue-up" => {
            app.command("tab 3");
            app.action(Action::ShiftQueue(-1));
            settle(app);
            list(app)
        }
        "queue-down" => {
            app.command("tab 3");
            app.action(Action::ShiftQueue(1));
            settle(app);
            list(app)
        }
        "current" => {
            app.action(Action::Current);
            status(app)
        }
        "favorite" => {
            app.action(Action::Favorite);
            settle(app);
            status(app)
        }
        "back" => {
            app.action(Action::Back);
            settle(app);
            list(app)
        }
        "next-match" => {
            app.action(Action::NextMatch);
            list(app)
        }
        "prev-match" => {
            app.action(Action::PrevMatch);
            list(app)
        }
        "goto" => {
            let Ok(index) = argument.parse::<usize>() else {
                return error("usage: goto <zero-based-index>");
            };
            if index >= row_count(app) {
                return error("row index is out of range");
            }
            app.action(Action::Goto(index));
            list(app)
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
            if argument == "current" {
                app.command("album current");
            } else if argument.is_empty() {
                app.command("album");
            } else {
                return error("usage: album [current]");
            }
            settle(app);
            status(app)
        }
        "refresh" => {
            app.command("refresh");
            settle(app);
            status(app)
        }
        "library" => {
            app.command("library");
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
    };
    finish(app, result)
}

fn finish(app: &App, value: Value) -> Value {
    match app.last_error() {
        Some(error) => json!({"ok": false, "error": error}),
        None => value,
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

fn queue_len(app: &App) -> usize {
    app.view(Instant::now()).playback.queue_len.unwrap_or(0)
}

fn row_count(app: &App) -> usize {
    app.view(Instant::now()).rows.len()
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
                "liked": row.liked,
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
            "like | favorite | clear",
            "add [album <index> | playlist <query|index>]",
            "remove [index] | move <from> <to> | queue-up | queue-down",
            "search <query>",
            "playlist <query>",
            "daily | liked | album [current] | refresh",
            "library (alias: playlists) | queue | playlists | albums | now",
            "tab <1-6>",
            "select <index> | goto <index> | current | open (alias: enter) | back",
            "up | down | first | last | next-match | prev-match",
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
