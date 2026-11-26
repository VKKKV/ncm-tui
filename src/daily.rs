use std::{
    env, fs, io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use chrono::Local;

#[derive(Debug, Clone)]
pub struct DailyGate {
    path: PathBuf,
    today: String,
    armed: bool,
}

impl DailyGate {
    pub fn from_env() -> Self {
        let path = state_file();
        Self::at(path, Local::now().format("%Y-%m-%d").to_string())
    }

    pub fn at(path: PathBuf, today: String) -> Self {
        let previous = fs::read_to_string(&path)
            .ok()
            .map(|text| text.trim().to_owned());
        Self {
            path,
            armed: previous.as_deref() != Some(today.as_str()),
            today,
        }
    }

    pub fn should_play(&self) -> bool {
        self.armed
    }

    pub fn today(&self) -> &str {
        &self.today
    }

    pub fn mark(&mut self) -> io::Result<()> {
        let parent = self
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let temporary = parent.join(format!(".last-daily.{}.tmp", std::process::id()));
        let write_result = (|| -> io::Result<()> {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&temporary)?;
            io::Write::write_all(&mut file, self.today.as_bytes())?;
            io::Write::write_all(&mut file, b"\n")?;
            file.sync_all()?;
            fs::rename(&temporary, &self.path)
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        write_result?;
        self.armed = false;
        Ok(())
    }
}

fn state_file() -> PathBuf {
    let base = env::var_os("XDG_STATE_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|path| !path.is_empty())
                .map(|home| PathBuf::from(home).join(".local/state"))
        })
        .unwrap_or_else(|| env::temp_dir().join("ncm-tui-state"));
    base.join("ncm-tui/last-daily")
}
