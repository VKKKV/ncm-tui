use std::{
    env, fs, io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use chrono::Local;

/// Tracks whether the daily recommendation has already been force-started today.
///
/// This is runtime state under `$XDG_STATE_HOME/ncm-tui`, not a user-editable
/// settings file. If it cannot be written, playback still proceeds and the next
/// launch retries the daily start.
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = env::temp_dir().join(format!(
                "ncm-daily-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn arms_once_per_calendar_day_and_recovers_from_bad_markers() {
        let dir = TempDir::new();
        let path = dir.0.join("nested/last-daily");
        let mut gate = DailyGate::at(path.clone(), "2026-11-25".into());
        assert!(gate.should_play());
        gate.mark().unwrap();
        assert!(!DailyGate::at(path.clone(), "2026-11-25".into()).should_play());
        assert!(DailyGate::at(path.clone(), "2026-11-26".into()).should_play());

        fs::write(&path, "not-a-date\n").unwrap();
        assert!(DailyGate::at(path, "2026-11-26".into()).should_play());
    }

    #[test]
    fn mark_cleans_up_temporary_file_when_rename_fails() {
        let dir = TempDir::new();
        let target_dir = dir.0.join("existing-dir");
        fs::create_dir(&target_dir).unwrap();
        let mut gate = DailyGate::at(target_dir, "2026-11-26".into());
        assert!(gate.mark().is_err());
        let leftover: Vec<_> = fs::read_dir(&dir.0)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".last-daily.")
            })
            .collect();
        assert!(leftover.is_empty());
        assert!(gate.should_play());
    }
}
