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
const LOAD_TIMEOUT: Duration = Duration::from_secs(15);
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
    pub disconnected: bool,
}

pub trait Audio: Send {
    fn load(&mut self, url: &str, start: f64, paused: bool) -> Result<(), Error>;
    fn pause(&mut self) -> Result<(), Error>;
    fn resume(&mut self) -> Result<(), Error>;
    fn seek(&mut self, seconds: f64) -> Result<(), Error>;
    fn set_volume(&mut self, volume: u8) -> Result<(), Error>;
    fn stop(&mut self) -> Result<(), Error>;
    fn state(&mut self) -> Result<AudioState, Error>;
}

#[derive(Default)]
struct FileLoad {
    entry: Option<u64>,
    result: Option<Result<(), String>>,
}

impl FileLoad {
    fn observe(&mut self, message: &Value) {
        let entry = message.get("playlist_entry_id").and_then(Value::as_u64);
        match message.get("event").and_then(Value::as_str) {
            Some("start-file") => {
                self.entry = entry;
                self.result = None;
            }
            Some("file-loaded") if self.entry.is_some() => self.result = Some(Ok(())),
            Some("end-file")
                if self.entry.is_some() && self.entry == entry && self.result.is_none() =>
            {
                let reason = message
                    .get("file_error")
                    .or_else(|| message.get("reason"))
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                self.result = Some(Err(reason.to_owned()));
            }
            _ => {}
        }
    }
}

pub struct Mpv {
    child: Option<Child>,
    reader: Option<BufReader<UnixStream>>,
    socket: PathBuf,
    binary: Option<OsString>,
    request_id: u64,
    volume: u8,
    load: FileLoad,
    disconnected: bool,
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
            load: FileLoad::default(),
            disconnected: false,
        }
    }
}

impl Mpv {
    pub fn new() -> Self {
        Self::default()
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
        self.disconnected = false;
        Ok(())
    }

    fn command(&mut self, command: Vec<Value>) -> Result<Value, Error> {
        self.ensure()?;
        self.connected_command(command)
    }

    fn connected_command(&mut self, command: Vec<Value>) -> Result<Value, Error> {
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
        loop {
            if Instant::now() >= deadline {
                return Err(Error::Process(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "mpv IPC response timed out",
                )));
            }
            let value = read_message(reader)?;
            if value.get("request_id").and_then(Value::as_u64) == Some(id) {
                return Ok(value);
            }
            self.load.observe(&value);
        }
    }

    fn wait_for_load(&mut self, response: Value) -> Result<(), Error> {
        let expected = response.get("playlist_entry_id").and_then(Value::as_u64);
        let reader = self
            .reader
            .as_mut()
            .ok_or_else(|| Error::Exit("mpv IPC is not connected".to_owned()))?;
        let deadline = Instant::now() + LOAD_TIMEOUT;
        let result = loop {
            if (expected.is_none() || self.load.entry == expected)
                && let Some(result) = self.load.result.take()
            {
                break result
                    .map_err(|reason| Error::Exit(format!("mpv could not load media: {reason}")));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break Err(Error::Exit("mpv media load timed out".into()));
            }
            reader
                .get_mut()
                .set_read_timeout(Some(remaining))
                .map_err(Error::Process)?;
            match read_message(reader) {
                Ok(value) => self.load.observe(&value),
                Err(error) => break Err(error),
            }
        };
        reader
            .get_mut()
            .set_read_timeout(Some(IO_TIMEOUT))
            .map_err(Error::Process)?;
        result
    }

    fn property(&mut self, name: &str) -> Result<Value, Error> {
        self.connected_command(vec![json!("get_property"), json!(name)])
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
        self.disconnected |= self.child.is_some() || self.reader.is_some();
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
    fn load(&mut self, url: &str, start: f64, paused: bool) -> Result<(), Error> {
        self.ensure()?;
        if paused {
            self.pause()?;
        }
        self.load = FileLoad::default();
        let mut command = vec![json!("loadfile"), json!(url)];
        let mut seek_after_load = false;
        if start > 0.0 {
            command.extend([
                json!("replace"),
                json!(-1),
                json!({ "start": format!("{start:.3}") }),
            ]);
        }
        let response = match self.connected_command(command) {
            Err(Error::Exit(_)) if start > 0.0 && self.reader.is_some() => {
                seek_after_load = true;
                self.connected_command(vec![json!("loadfile"), json!(url)])?
            }
            result => result?,
        };
        let result = self.wait_for_load(response).and_then(|()| {
            if seek_after_load {
                self.seek(start)?;
            }
            self.connected_command(vec![json!("set_property"), json!("pause"), json!(paused)])?;
            Ok(())
        });
        if result.is_err() {
            self.shutdown();
        }
        result
    }

    fn pause(&mut self) -> Result<(), Error> {
        self.connected_command(vec![json!("set_property"), json!("pause"), json!(true)])
            .map(|_| ())
    }

    fn resume(&mut self) -> Result<(), Error> {
        self.connected_command(vec![json!("set_property"), json!("pause"), json!(false)])
            .map(|_| ())
    }

    fn seek(&mut self, seconds: f64) -> Result<(), Error> {
        self.connected_command(vec![json!("seek"), json!(seconds), json!("absolute")])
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
        self.connected_command(vec![json!("stop")]).map(|_| ())
    }

    fn state(&mut self) -> Result<AudioState, Error> {
        if self.reader.is_none() {
            return Ok(AudioState {
                volume: self.volume,
                idle: true,
                disconnected: self.disconnected,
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
            disconnected: false,
        })
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn read_message(reader: &mut BufReader<UnixStream>) -> Result<Value, Error> {
    let mut line = String::new();
    if reader.read_line(&mut line).map_err(Error::Process)? == 0 {
        return Err(Error::Exit("mpv closed its IPC socket".to_owned()));
    }
    serde_json::from_str(line.trim())
        .map_err(|error| Error::InvalidResponse(format!("mpv sent invalid JSON: {error}")))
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
