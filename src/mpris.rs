use std::{
    env, fs,
    os::unix::fs::FileTypeExt,
    path::PathBuf,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use mpris_server::{Metadata, PlaybackStatus, Player, Time, TrackId};
use tokio::{runtime::Builder, sync::watch, task::LocalSet};

use crate::{app::App, input::Action, model::Track};

pub(crate) enum MediaCommand {
    Toggle,
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    SeekBy(Time),
    SeekTo(TrackId, Time),
    SetVolume(f64),
    Quit,
}

pub(crate) struct MediaSnapshot {
    pub(crate) track: Option<Track>,
    pub(crate) playing: bool,
    pub(crate) position: f64,
    pub(crate) volume: u8,
    pub(crate) can_go_next: bool,
    pub(crate) can_go_previous: bool,
    pub(crate) seek_serial: u64,
}

pub(crate) struct Service {
    updates: watch::Sender<MediaSnapshot>,
    commands: mpsc::Receiver<MediaCommand>,
    published: Instant,
}

impl Service {
    pub(crate) fn start(app: &App, can_quit: bool) -> Option<Self> {
        if !has_session_bus() {
            return None;
        }
        let published = Instant::now();
        let (updates, rx) = watch::channel(app.media_snapshot(published));
        let (tx, commands) = mpsc::channel();
        let (ready, startup) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("ncm-tui-mpris".into())
            .spawn(move || {
                let result = Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| error.to_string())
                    .and_then(|runtime| {
                        LocalSet::new().block_on(&runtime, run(rx, tx, &ready, can_quit))
                    });
                if let Err(error) = result {
                    let _ = ready.send(Err(error));
                }
            });
        let error = match worker {
            Ok(_) => match startup.recv_timeout(Duration::from_millis(2200)) {
                Ok(Ok(())) => {
                    return Some(Self {
                        updates,
                        commands,
                        published,
                    });
                }
                Ok(Err(error)) => error,
                Err(mpsc::RecvTimeoutError::Timeout) => "session bus connection timed out".into(),
                Err(mpsc::RecvTimeoutError::Disconnected) => "worker stopped during startup".into(),
            },
            Err(error) => error.to_string(),
        };
        eprintln!("ncm-tui: desktop media controls (MPRIS) disabled: {error}");
        None
    }

    pub(crate) fn drain(&self, app: &mut App) -> bool {
        let mut dirty = false;
        for command in self.commands.try_iter().take(64) {
            apply(app, command);
            dirty = true;
            if app.is_quit() {
                break;
            }
        }
        dirty
    }

    pub(crate) fn publish(&mut self, snapshot: MediaSnapshot, now: Instant) {
        let changed = {
            let last = self.updates.borrow();
            snapshot.track != last.track
                || snapshot.playing != last.playing
                || snapshot.volume != last.volume
                || snapshot.can_go_next != last.can_go_next
                || snapshot.can_go_previous != last.can_go_previous
                || snapshot.seek_serial != last.seek_serial
        };
        if changed || now.duration_since(self.published) >= Duration::from_millis(500) {
            let _ = self.updates.send(snapshot);
            self.published = now;
        }
    }
}

fn has_session_bus() -> bool {
    env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|address| !address.is_empty())
        || env::var_os("XDG_RUNTIME_DIR")
            .filter(|path| !path.is_empty())
            .is_some_and(|path| {
                fs::metadata(PathBuf::from(path).join("bus"))
                    .is_ok_and(|meta| meta.file_type().is_socket())
            })
}

async fn run(
    mut updates: watch::Receiver<MediaSnapshot>,
    commands: mpsc::Sender<MediaCommand>,
    ready: &mpsc::SyncSender<Result<(), String>>,
    can_quit: bool,
) -> Result<(), String> {
    let (builder, initial_seek_serial) = {
        let snapshot = updates.borrow_and_update();
        let has_track = snapshot.track.is_some();
        let builder = Player::builder("ncm_tui")
            .identity("ncm-tui")
            .can_quit(can_quit)
            .metadata(metadata(snapshot.track.as_ref()))
            .playback_status(playback_status(&snapshot))
            .position(position(&snapshot))
            .volume(f64::from(snapshot.volume) / 100.0)
            .can_go_next(snapshot.can_go_next)
            .can_go_previous(snapshot.can_go_previous)
            .can_play(has_track)
            .can_pause(has_track)
            .can_seek(has_track);
        (builder, snapshot.seek_serial)
    };
    let player = tokio::time::timeout(Duration::from_secs(2), builder.build())
        .await
        .map_err(|_| "session bus connection timed out".to_owned())?
        .map_err(|error| error.to_string())?;
    connect(&player, commands, can_quit);
    let _server = tokio::task::spawn_local(player.run());
    let _ = ready.send(Ok(()));
    let mut seek_serial = initial_seek_serial;
    while updates.changed().await.is_ok() {
        let snapshot = {
            let state = updates.borrow_and_update();
            (
                metadata(state.track.as_ref()),
                playback_status(&state),
                position(&state),
                f64::from(state.volume) / 100.0,
                state.track.is_some(),
                state.can_go_next,
                state.can_go_previous,
                state.seek_serial,
            )
        };
        let (metadata, status, position, volume, has_track, can_go_next, can_go_previous, serial) =
            snapshot;
        let same_track = player.metadata().trackid() == metadata.trackid();
        player.set_position(position);
        let _ = player.set_metadata(metadata).await;
        let _ = player.set_playback_status(status).await;
        let _ = player.set_volume(volume).await;
        let _ = player.set_can_go_next(can_go_next).await;
        let _ = player.set_can_go_previous(can_go_previous).await;
        let _ = player.set_can_play(has_track).await;
        let _ = player.set_can_pause(has_track).await;
        let _ = player.set_can_seek(has_track).await;
        if serial != seek_serial && has_track && same_track {
            let _ = player.seeked(position).await;
        }
        seek_serial = serial;
    }
    Ok(())
}

fn connect(player: &Player, tx: mpsc::Sender<MediaCommand>, can_quit: bool) {
    use MediaCommand::*;

    let send = |command: fn() -> MediaCommand| {
        let tx = tx.clone();
        move |_: &Player| {
            let _ = tx.send(command());
        }
    };
    player.connect_play_pause(send(|| Toggle));
    player.connect_play(send(|| Play));
    player.connect_pause(send(|| Pause));
    player.connect_stop(send(|| Stop));
    player.connect_next(send(|| Next));
    player.connect_previous(send(|| Previous));
    if can_quit {
        player.connect_quit(send(|| Quit));
    }
    let seek = tx.clone();
    player.connect_seek(move |_, offset| {
        let _ = seek.send(SeekBy(offset));
    });
    let set_position = tx.clone();
    player.connect_set_position(move |player, id, position| {
        if *id != TrackId::NO_TRACK
            && position.as_micros() >= 0
            && player.metadata().trackid().as_ref() == Some(id)
        {
            let _ = set_position.send(SeekTo(id.clone(), position));
        }
    });
    player.connect_set_volume(move |_, volume| {
        if volume.is_finite() {
            let _ = tx.send(SetVolume(volume));
        }
    });
}

fn apply(app: &mut App, command: MediaCommand) {
    use MediaCommand::*;

    match command {
        Toggle => app.action(Action::Toggle),
        Play if app.media_seek_track().is_some() => app.command("play"),
        Play => {}
        Pause | Stop => app.command("pause"),
        Next => app.media_skip(true, true),
        Previous => app.media_skip(false, true),
        SeekBy(offset) => {
            if app.media_seek_track().is_none() {
                return;
            }
            let snapshot = app.media_snapshot(Instant::now());
            let Some(track) = snapshot.track.as_ref() else {
                return;
            };
            let target = snapshot.position + seconds(offset);
            if track.duration > 0.0 && target > track.duration {
                app.media_skip(true, true);
            } else {
                app.command(&format!("seek {:+}", seconds(offset)));
            }
        }
        SeekTo(id, position)
            if app.media_seek_track().is_some_and(|track| {
                track_id(track) == id
                    && (track.duration <= 0.0 || position <= micros(track.duration))
            }) =>
        {
            app.command(&format!("seek {}", seconds(position)));
        }
        SeekTo(_, _) => {}
        SetVolume(volume) => {
            let volume = (volume * 100.0).round().clamp(0.0, 100.0) as u8;
            app.command(&format!("vol {volume}"));
        }
        Quit => app.action(Action::Quit),
    }
}

fn playback_status(snapshot: &MediaSnapshot) -> PlaybackStatus {
    if snapshot.track.is_none() {
        PlaybackStatus::Stopped
    } else if snapshot.playing {
        PlaybackStatus::Playing
    } else {
        PlaybackStatus::Paused
    }
}

fn position(snapshot: &MediaSnapshot) -> Time {
    if snapshot.track.is_some() {
        micros(snapshot.position)
    } else {
        Time::ZERO
    }
}

fn micros(seconds: f64) -> Time {
    Time::from_micros((seconds.max(0.0) * 1_000_000.0) as i64)
}

fn seconds(time: Time) -> f64 {
    time.as_micros() as f64 / 1_000_000.0
}

fn track_id(track: &Track) -> TrackId {
    let id = if track.id.is_empty() {
        track.like_id()
    } else {
        track.id.as_str()
    };
    let id: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    let id = if id.is_empty() { "0" } else { &id };
    TrackId::try_from(format!("/com/k174/ncm_tui/track/{id}")).unwrap_or(TrackId::NO_TRACK)
}

fn metadata(track: Option<&Track>) -> Metadata {
    match track {
        Some(track) => {
            let mut metadata = Metadata::builder()
                .trackid(track_id(track))
                .title(&track.title)
                .artist([&track.artist])
                .album(&track.album)
                .length(micros(track.duration));
            if let Some(cover) = track.cover.as_ref().filter(|cover| !cover.is_empty()) {
                metadata = metadata.art_url(cover);
            }
            metadata.build()
        }
        None => Metadata::builder().trackid(TrackId::NO_TRACK).build(),
    }
}
