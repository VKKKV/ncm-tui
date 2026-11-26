use std::{
    env,
    ffi::OsString,
    fs::{self, DirBuilder},
    io::{self, BufRead, BufReader, Write},
    os::unix::{fs::DirBuilderExt, net::UnixStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use super::Error;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const IO_TIMEOUT: Duration = Duration::from_secs(2);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(4);
const HEADLESS_ARGS: &[&str] = &[
    "--no-video",
    "--no-terminal",
    "--audio-display=no",
    "--load-scripts=no",
    "--force-window=no",
    "--idle=yes",
    "--keep-open=no",
    "--really-quiet",
    "--volume=100",
];

#[derive(Debug, Clone, Default)]
pub struct AudioState {
    pub position: f64,
    pub duration: Option<f64>,
    pub playing: bool,
    pub volume: u8,
    pub idle: bool,
}

pub trait Audio: Send {
    fn play(&mut self, url: &str, start: f64) -> Result<(), Error>;
    fn pause(&mut self) -> Result<(), Error>;
    fn resume(&mut self) -> Result<(), Error>;
    fn seek(&mut self, seconds: f64) -> Result<(), Error>;
    fn set_volume(&mut self, volume: u8) -> Result<(), Error>;
    fn stop(&mut self) -> Result<(), Error>;
    fn state(&mut self) -> Result<AudioState, Error>;
}

pub struct Mpv {
    child: Option<Child>,
    reader: Option<BufReader<UnixStream>>,
    socket: PathBuf,
    binary: Option<OsString>,
    request_id: u64,
    volume: u8,
}

impl Default for Mpv {
    fn default() -> Self {
        Self {
            child: None,
            reader: None,
            socket: socket_path(),
            binary: None,
            request_id: 0,
            volume: 100,
        }
    }
}

impl Mpv {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    fn with_binary_and_socket(binary: OsString, socket: PathBuf) -> Self {
        Self {
            child: None,
            reader: None,
            socket,
            binary: Some(binary),
            request_id: 0,
            volume: 100,
        }
    }

    fn ensure(&mut self) -> Result<(), Error> {
        let alive = match self.child.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(None) => self.reader.is_some(),
                Ok(Some(_)) => false,
                Err(error) => {
                    self.shutdown();
                    return Err(Error::Process(error));
                }
            },
            None => false,
        };
        if alive {
            return Ok(());
        }
        self.shutdown();
        let parent = self
            .socket
            .parent()
            .ok_or_else(|| Error::Process(io::Error::other("mpv socket has no parent")))?;
        let mut builder = DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(parent).map_err(Error::Process)?;
        let _ = fs::remove_file(&self.socket);
        let binary = self
            .binary
            .clone()
            .or_else(|| env::var_os("NCM_TUI_MPV"))
            .unwrap_or_else(|| "mpv".into());
        let mut command = Command::new(binary);
        command
            .args(HEADLESS_ARGS)
            .arg(format!("--input-ipc-server={}", self.socket.display()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if env::var_os("NCM_TUI_MPV_AO").is_some_and(|value| value == "null") {
            command.arg("--ao=null");
        }
        let child = command.spawn().map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                Error::Setup("mpv executable not found on PATH".to_owned())
            } else {
                Error::Process(error)
            }
        })?;
        // Track the spawned child immediately so every startup error path reaps it and removes the socket.
        self.child = Some(child);
        if let Err(error) = self.connect_and_init() {
            self.shutdown();
            return Err(error);
        }
        Ok(())
    }

    fn connect_and_init(&mut self) -> Result<(), Error> {
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        let stream = loop {
            match UnixStream::connect(&self.socket) {
                Ok(stream) => break stream,
                Err(error) if Instant::now() < deadline => {
                    if let Some(child) = self.child.as_mut()
                        && let Some(status) = child.try_wait().map_err(Error::Process)?
                    {
                        return Err(Error::Exit(format!("mpv exited while starting ({status})")));
                    }
                    let _ = error;
                    thread::sleep(Duration::from_millis(20));
                }
                Err(error) => return Err(Error::Process(error)),
            }
        };
        stream
            .set_read_timeout(Some(IO_TIMEOUT))
            .map_err(Error::Process)?;
        stream
            .set_write_timeout(Some(IO_TIMEOUT))
            .map_err(Error::Process)?;
        self.reader = Some(BufReader::new(stream));
        self.set_volume(self.volume)?;
        Ok(())
    }

    fn command(&mut self, command: Vec<Value>) -> Result<Value, Error> {
        self.ensure()?;
        self.request_id = self.request_id.wrapping_add(1).max(1);
        let id = self.request_id;
        let encoded = json!({"command": command, "request_id": id}).to_string();
        match self.send_and_recv(id, &encoded) {
            Ok(reply) => {
                let error = reply
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                if error != "success" {
                    return Err(Error::Exit(format!("mpv command failed: {error}")));
                }
                Ok(reply.get("data").cloned().unwrap_or(Value::Null))
            }
            Err(error) => {
                // Transport, EOF, timeout, or framing errors desync the IPC stream; reset mpv cleanly.
                self.shutdown();
                Err(error)
            }
        }
    }

    fn send_and_recv(&mut self, id: u64, encoded: &str) -> Result<Value, Error> {
        let reader = self
            .reader
            .as_mut()
            .ok_or_else(|| Error::Exit("mpv IPC is not connected".to_owned()))?;
        reader
            .get_mut()
            .write_all(encoded.as_bytes())
            .and_then(|()| reader.get_mut().write_all(b"\n"))
            .map_err(Error::Process)?;
        let deadline = Instant::now() + COMMAND_TIMEOUT;
        let mut line = String::new();
        loop {
            if Instant::now() >= deadline {
                return Err(Error::Process(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "mpv IPC response timed out",
                )));
            }
            line.clear();
            let read = reader.read_line(&mut line).map_err(Error::Process)?;
            if read == 0 {
                return Err(Error::Exit("mpv closed its IPC socket".to_owned()));
            }
            let value: Value = serde_json::from_str(line.trim()).map_err(|error| {
                Error::InvalidResponse(format!("mpv sent invalid JSON: {error}"))
            })?;
            if value.get("request_id").and_then(Value::as_u64) == Some(id) {
                return Ok(value);
            }
        }
    }

    fn property(&mut self, name: &str) -> Result<Value, Error> {
        self.command(vec![json!("get_property"), json!(name)])
    }

    fn optional_property(&mut self, name: &str) -> Result<Option<Value>, Error> {
        match self.property(name) {
            Ok(value) => Ok(Some(value)),
            Err(Error::Exit(message)) if message.contains("property unavailable") => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn set_volume(&mut self, volume: u8) -> Result<(), Error> {
        self.volume = volume.min(100);
        self.command(vec![
            json!("set_property"),
            json!("volume"),
            json!(self.volume),
        ])
        .map(|_| ())
    }

    fn shutdown(&mut self) {
        if let Some(reader) = self.reader.as_mut() {
            let _ = reader.get_mut().write_all(b"{\"command\":[\"quit\"]}\n");
        }
        self.reader = None;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_file(&self.socket);
    }
}

impl Audio for Mpv {
    fn play(&mut self, url: &str, start: f64) -> Result<(), Error> {
        self.command(vec![json!("loadfile"), json!(url)])
            .map_err(|error| match error {
                Error::Exit(message) => Error::Exit(format!("mpv loadfile: {message}")),
                other => other,
            })?;
        self.command(vec![json!("set_property"), json!("pause"), json!(false)])?;
        if start > 0.0 {
            self.command(vec![json!("seek"), json!(start), json!("absolute")])?;
        }
        Ok(())
    }

    fn pause(&mut self) -> Result<(), Error> {
        self.command(vec![json!("set_property"), json!("pause"), json!(true)])
            .map(|_| ())
    }

    fn resume(&mut self) -> Result<(), Error> {
        self.command(vec![json!("set_property"), json!("pause"), json!(false)])
            .map(|_| ())
    }

    fn seek(&mut self, seconds: f64) -> Result<(), Error> {
        self.command(vec![json!("seek"), json!(seconds), json!("absolute")])
            .map(|_| ())
    }

    fn set_volume(&mut self, volume: u8) -> Result<(), Error> {
        self.set_volume(volume)
    }

    fn stop(&mut self) -> Result<(), Error> {
        if self.reader.is_none() {
            self.shutdown();
            return Ok(());
        }
        self.command(vec![json!("stop")]).map(|_| ())
    }

    fn state(&mut self) -> Result<AudioState, Error> {
        if self.reader.is_none() {
            return Ok(AudioState {
                volume: self.volume,
                ..AudioState::default()
            });
        }
        let position = self.optional_property("time-pos")?.and_then(number);
        let duration = self.optional_property("duration")?.and_then(number);
        let pause = self
            .optional_property("pause")?
            .and_then(|value| value.as_bool())
            .unwrap_or(true);
        let idle = self
            .optional_property("idle-active")?
            .and_then(|value| value.as_bool())
            .unwrap_or(true);
        let volume = self
            .optional_property("volume")?
            .and_then(number)
            .unwrap_or(f64::from(self.volume));
        let volume = volume.round().clamp(0.0, 100.0) as u8;
        self.volume = volume;
        Ok(AudioState {
            position: position.unwrap_or_default().max(0.0),
            duration,
            playing: !pause && !idle,
            volume,
            idle,
        })
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn number(value: Value) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite())
}

fn socket_path() -> PathBuf {
    let base = env::var_os("XDG_RUNTIME_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    base.join("ncm-tui")
        .join(format!("mpv-{}.sock", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::net::UnixListener,
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = env::temp_dir().join(format!(
                "ncm-mpv-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn headless_mpv_args_disable_windows_cover_art_and_user_scripts() {
        for required in [
            "--no-video",
            "--audio-display=no",
            "--load-scripts=no",
            "--force-window=no",
        ] {
            assert!(
                HEADLESS_ARGS.contains(&required),
                "missing headless mpv argument: {required}"
            );
        }
    }

    #[test]
    fn missing_mpv_preserves_setup_error_and_stop_is_noop_when_disconnected() {
        let dir = TestDir::new();
        let socket = dir.0.join("mpv.sock");
        let mut mpv = Mpv::with_binary_and_socket(dir.0.join("missing-mpv").into(), socket.clone());
        assert!(mpv.stop().is_ok());
        assert!(mpv.child.is_none());
        assert!(!socket.exists());

        let err = mpv.play("http://example.test/song.mp3", 0.0).unwrap_err();
        assert!(matches!(err, Error::Setup(_)), "unexpected error: {err:?}");
        assert!(mpv.child.is_none());
        assert!(!socket.exists());
    }

    #[test]
    fn command_correlates_request_ids_and_cleans_up_on_socket_eof() {
        let dir = TestDir::new();
        let socket = dir.0.join("mpv.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let handle = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut line = String::new();
            // 1st command: send an unsolicited event before the matching reply.
            reader.read_line(&mut line).unwrap();
            let req: Value = serde_json::from_str(&line).unwrap();
            let id = req["request_id"].as_u64().unwrap();
            conn.write_all(b"{\"event\":\"idle\"}\n").unwrap();
            conn.write_all(
                format!("{{\"request_id\":{id},\"error\":\"property unavailable\"}}\n").as_bytes(),
            )
            .unwrap();
            // 2nd command: reply success.
            line.clear();
            reader.read_line(&mut line).unwrap();
            let req: Value = serde_json::from_str(&line).unwrap();
            let id = req["request_id"].as_u64().unwrap();
            conn.write_all(
                format!("{{\"request_id\":{id},\"error\":\"success\",\"data\":12.5}}\n").as_bytes(),
            )
            .unwrap();
            // 3rd command: close socket to simulate mpv exit / EOF.
            line.clear();
            reader.read_line(&mut line).unwrap();
            drop(conn);
        });

        let stream = UnixStream::connect(&socket).unwrap();
        let child = Command::new("sleep").arg("30").spawn().unwrap();
        let mut mpv = Mpv::with_binary_and_socket("sleep".into(), socket.clone());
        mpv.child = Some(child);
        mpv.reader = Some(BufReader::new(stream));

        assert_eq!(mpv.optional_property("time-pos").unwrap(), None);
        assert!(mpv.reader.is_some());
        assert_eq!(
            mpv.optional_property("time-pos").unwrap(),
            Some(json!(12.5))
        );
        let err = mpv.property("time-pos").unwrap_err();
        assert!(matches!(err, Error::Exit(_)), "unexpected error: {err:?}");
        assert!(mpv.reader.is_none());
        assert!(mpv.child.is_none());
        assert!(!socket.exists());

        let state = mpv.state().unwrap();
        assert!(!state.playing);
        handle.join().unwrap();
    }

    #[test]
    fn ensure_cleans_up_child_and_socket_on_early_exit() {
        let dir = TestDir::new();
        let socket = dir.0.join("mpv.sock");
        let mut mpv = Mpv::with_binary_and_socket("true".into(), socket.clone());
        let err = mpv.pause().unwrap_err();
        assert!(matches!(err, Error::Exit(_)), "unexpected error: {err:?}");
        assert!(mpv.child.is_none());
        assert!(mpv.reader.is_none());
        assert!(!socket.exists());
    }

    #[test]
    fn ensure_cleans_up_child_and_socket_when_connect_init_fails() {
        let dir = TestDir::new();
        let socket = dir.0.join("mpv.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let handle = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let req: Value = serde_json::from_str(&line).unwrap();
            let id = req["request_id"].as_u64().unwrap();
            conn.write_all(
                format!("{{\"request_id\":{id},\"error\":\"volume failed\"}}\n").as_bytes(),
            )
            .unwrap();
        });

        let child = Command::new("sleep").arg("30").spawn().unwrap();
        let mut mpv = Mpv::with_binary_and_socket("sleep".into(), socket.clone());
        mpv.child = Some(child);
        let err = mpv.connect_and_init().unwrap_err();
        assert!(matches!(err, Error::Exit(_)), "unexpected error: {err:?}");
        mpv.shutdown();
        assert!(mpv.child.is_none());
        assert!(mpv.reader.is_none());
        assert!(!socket.exists());
        handle.join().unwrap();
    }
}
