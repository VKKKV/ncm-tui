use std::{
    env, fs, io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::model::{Playlist, Track};

pub const VERSION: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub version: u32,
    pub queue: Vec<Track>,
    pub index: Option<usize>,
    pub position: f64,
    pub volume: u8,
    pub playlist_source: Option<Playlist>,
}

pub fn path() -> PathBuf {
    let base = env::var_os("XDG_STATE_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|path| !path.is_empty())
                .map(|home| PathBuf::from(home).join(".local/state"))
        })
        .unwrap_or_else(|| env::temp_dir().join("ncm-tui-state"));
    base.join("ncm-tui/session.json")
}

pub fn load(path: &Path) -> Result<Option<Session>, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Could not read saved session: {error}")),
    };
    let mut session: Session = serde_json::from_str(&text)
        .map_err(|error| format!("Saved session is invalid: {error}"))?;
    if session.version != VERSION {
        return Err(format!("Unsupported session version: {}", session.version));
    }
    if session.queue.is_empty() {
        return Ok(None);
    }
    session.index = session.index.filter(|&index| index < session.queue.len());
    if !session.position.is_finite() || session.position < 0.0 || session.index.is_none() {
        session.position = 0.0;
    }
    session.volume = session.volume.min(100);
    Ok(Some(session))
}

pub fn save(path: &Path, session: &Session) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let encoded = serde_json::to_vec(session)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let temporary = parent.join(format!(".session.{}.tmp", std::process::id()));
    let write_result = (|| -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        io::Write::write_all(&mut file, &encoded)?;
        io::Write::write_all(&mut file, b"\n")?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    write_result
}
