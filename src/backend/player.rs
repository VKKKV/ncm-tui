use std::{
    env,
    fs::{self, DirBuilder},
    io::{BufRead, BufReader, Write},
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
    request_id: u64,
    volume: u8,
}

impl Default for Mpv {
    fn default() -> Self {
        Self {
            child: None,
            reader: None,
            socket: socket_path(),
            request_id: 0,
            volume: 100,
        }
    }
}

impl Mpv {
    pub fn new() -> Self {
        Self::default()
    }

    fn ensure(&mut self) -> Result<(), Error> {
        if let Some(child) = &mut self.child
            && child.try_wait().map_err(Error::Process)?.is_none()
            && self.reader.is_some()
        {
            return Ok(());
        }
        self.shutdown();
        let parent = self
            .socket
            .parent()
            .ok_or_else(|| Error::Process(std::io::Error::other("mpv socket has no parent")))?;
        let mut builder = DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(parent).map_err(Error::Process)?;
        let _ = fs::remove_file(&self.socket);
        let binary = env::var_os("NCM_TUI_MPV").unwrap_or_else(|| "mpv".into());
        let mut command = Command::new(binary);
        command
            .args([
                "--no-video",
                "--no-terminal",
                "--force-window=no",
                "--idle=yes",
                "--keep-open=no",
                "--really-quiet",
                "--volume=100",
            ])
            .arg(format!("--input-ipc-server={}", self.socket.display()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if env::var_os("NCM_TUI_MPV_AO").is_some_and(|value| value == "null") {
            command.arg("--ao=null");
        }
        let mut child = command.spawn().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Error::Setup("mpv executable not found on PATH".to_owned())
            } else {
                Error::Process(error)
            }
        })?;
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        let stream = loop {
            match UnixStream::connect(&self.socket) {
                Ok(stream) => break stream,
                Err(error) if Instant::now() < deadline => {
                    if let Some(status) = child.try_wait().map_err(Error::Process)? {
                        return Err(Error::Exit(format!("mpv exited while starting ({status})")));
                    }
                    let _ = error;
                    thread::sleep(Duration::from_millis(20));
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Error::Process(error));
                }
            }
        };
        stream
            .set_read_timeout(Some(IO_TIMEOUT))
            .map_err(Error::Process)?;
        stream
            .set_write_timeout(Some(IO_TIMEOUT))
            .map_err(Error::Process)?;
        self.child = Some(child);
        self.reader = Some(BufReader::new(stream));
        self.set_volume(self.volume)?;
        Ok(())
    }

    fn command(&mut self, command: Vec<Value>) -> Result<Value, Error> {
        self.ensure()?;
        self.request_id = self.request_id.wrapping_add(1);
        let id = self.request_id;
        let encoded = json!({"command": command, "request_id": id}).to_string();
        let reader = self
            .reader
            .as_mut()
            .ok_or_else(|| Error::Exit("mpv IPC is not connected".to_owned()))?;
        reader
            .get_mut()
            .write_all(encoded.as_bytes())
            .and_then(|()| reader.get_mut().write_all(b"\n"))
            .map_err(Error::Process)?;
        let mut line = String::new();
        loop {
            line.clear();
            let read = reader.read_line(&mut line).map_err(Error::Process)?;
            if read == 0 {
                return Err(Error::Exit("mpv closed its IPC socket".to_owned()));
            }
            let value: Value = serde_json::from_str(line.trim()).map_err(|error| {
                Error::InvalidResponse(format!("mpv sent invalid JSON: {error}"))
            })?;
            if value.get("request_id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            let error = value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            if error != "success" {
                return Err(Error::Exit(format!("mpv command failed: {error}")));
            }
            return Ok(value.get("data").cloned().unwrap_or(Value::Null));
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
            .map_err(|error| Error::Exit(format!("mpv loadfile: {error}")))?;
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
