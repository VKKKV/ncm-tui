use std::{
    collections::HashSet,
    ffi::OsString,
    io::{self, Read},
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;

use super::{Backend, Error, Reply, Request, json};
use crate::model::{Album, BackendStatus, Playlist, Track};

const STATE_TIMEOUT: Duration = Duration::from_secs(4);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const BULK_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_OUTPUT: usize = 8 * 1024 * 1024;

pub struct NcmCli {
    binary: OsString,
    user_input: bool,
    unsupported: HashSet<&'static str>,
    all_search: HashSet<&'static str>,
    no_intent: HashSet<&'static str>,
    #[cfg(test)]
    test: tests::Options,
}

impl NcmCli {
    pub fn new(binary: OsString, user_input: bool) -> Self {
        Self {
            binary,
            user_input,
            unsupported: HashSet::new(),
            all_search: HashSet::new(),
            no_intent: HashSet::new(),
            #[cfg(test)]
            test: tests::Options::default(),
        }
    }

    fn capture(&self, args: &[&str], operation: &str, deadline: Instant) -> Result<Output, Error> {
        let timeout = || Error::Timeout(operation.to_owned());
        if Instant::now() >= deadline {
            return Err(timeout());
        }
        let (mut stdout, child_stdout) = output_stream().map_err(Error::Process)?;
        let (mut stderr, child_stderr) = output_stream().map_err(Error::Process)?;
        let mut command = Command::new(&self.binary);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(child_stdout)
            .stderr(child_stderr);
        #[cfg(test)]
        self.test.prepare(&mut command);
        let mut child = command.spawn().map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                Error::Setup(format!(
                    "ncm-cli executable not found ({})",
                    self.binary.to_string_lossy()
                ))
            } else {
                Error::Process(err)
            }
        })?;
        drop(command);

        // Drain both streams while the child runs. A playback daemon that inherits a
        // descriptor must not keep the worker waiting for EOF after the CLI exits.
        let result = (|| {
            let mut out = Vec::new();
            let mut err = Vec::new();
            loop {
                let status = child.try_wait().map_err(Error::Process)?;
                drain(&mut stdout, &mut out, deadline, &timeout)?;
                drain(&mut stderr, &mut err, deadline, &timeout)?;
                if let Some(status) = status {
                    return Ok(Output { status, out, err });
                }
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(timeout());
                }
                thread::sleep(left.min(Duration::from_millis(5)));
            }
        })();
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    }

    fn invoke(
        &mut self,
        operation: &'static str,
        args: &[&str],
        intent: Option<&str>,
        deadline: Instant,
    ) -> Result<Value, Failure> {
        let mut argv = vec!["--output", "json"];
        argv.extend_from_slice(args);
        if self.user_input
            && let Some(intent) = intent
            && !self.no_intent.contains(operation)
        {
            let len = argv.len();
            argv.extend(["--userInput", intent]);
            match self.capture(&argv, operation, deadline)?.json(operation) {
                Err(Failure::UnknownUserInput(_)) => {
                    self.no_intent.insert(operation);
                    argv.truncate(len);
                }
                result => return result,
            }
        }
        let output = self.capture(&argv, operation, deadline)?;
        output.json(operation)
    }

    fn probe(&mut self, deadline: Instant) -> Result<BackendStatus, Error> {
        let version = self.capture(&["--version"], "--version", deadline)?;
        if !version.status.success() {
            return Err(version.failure("--version").into_error("--version"));
        }
        if version.out.iter().all(u8::is_ascii_whitespace) {
            return Err(Error::InvalidResponse("missing ncm-cli version".to_owned()));
        }
        let login = self
            .invoke("login --check", &["login", "--check"], None, deadline)
            .map_err(|failure| failure.into_error("login --check"))?;
        let flag = |value: &Value| {
            value.as_bool().or_else(|| {
                ["loggedIn", "isLoggedIn", "authenticated", "logged_in"]
                    .iter()
                    .find_map(|key| value.get(key).and_then(json::boolean))
            })
        };
        let logged_in = flag(&login).or_else(|| login.get("data").and_then(flag));
        if logged_in == Some(false) {
            return Err(Error::Setup("Not logged in to ncm-cli".to_owned()));
        }
        if logged_in != Some(true)
            && !["success", "ok"]
                .iter()
                .any(|key| login.get(key).and_then(json::boolean) == Some(true))
        {
            return Err(Error::InvalidResponse(
                "login --check did not report whether you are logged in".to_owned(),
            ));
        }
        Ok(BackendStatus::Ready)
    }

    fn read_search(
        &mut self,
        query: &str,
        playlist: bool,
        deadline: Instant,
    ) -> Result<(Value, bool), Error> {
        let (kind, operation, intent) = if playlist {
            ("playlist", "search playlist", "Search playlists")
        } else {
            ("song", "search song", "Search songs")
        };
        if self.unsupported.contains(operation) {
            return Err(Error::Unsupported(operation.to_owned()));
        }
        let mut args = vec!["search", kind, "--keyword", query];
        if !playlist {
            args.extend(["--limit", "20"]);
        }
        if !self.all_search.contains(operation) {
            match self.invoke(operation, &args, Some(intent), deadline) {
                Ok(value) => return Ok((value, false)),
                Err(Failure::Unknown) => {}
                Err(failure) => return Err(failure.into_error(operation)),
            }
        }
        // The bundled `play --help` documents a combined search in both 0.1.6 and 0.1.7.
        match self.invoke(
            "search all",
            &["search", "all", "--keyword", query],
            Some(intent),
            deadline,
        ) {
            Ok(value) => {
                self.all_search.insert(operation);
                Ok((value, true))
            }
            Err(failure) => Err(self.record_failure(operation, failure)),
        }
    }

    fn saved_albums(&mut self, deadline: Instant) -> Result<Value, Error> {
        let candidates: [(&'static str, &[&str]); 3] = [
            ("album collected", &["album", "collected"]),
            ("user albums", &["user", "albums"]),
            ("album list", &["album", "list"]),
        ];
        for (operation, args) in candidates {
            match self.request(operation, args, Some("List saved albums"), deadline) {
                Ok(value) => return Ok(value),
                Err(Error::Unsupported(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Err(Error::Unsupported(
            "album collected (saved albums)".to_owned(),
        ))
    }

    fn playlist_tracks(&mut self, list: &Playlist, deadline: Instant) -> Result<Vec<Track>, Error> {
        if list.id.is_empty() {
            return Err(Error::InvalidRequest("Missing playlist ID".to_owned()));
        }
        match self.request(
            "playlist tracks",
            &["playlist", "tracks", "--playlistId", &list.id],
            Some("List playlist tracks"),
            deadline,
        ) {
            Ok(value) => json::tracks(&value),
            Err(Error::Unsupported(_)) => json::tracks(&self.request(
                "playlist get",
                &["playlist", "get", "--playlistId", &list.id],
                Some("List playlist tracks"),
                deadline,
            )?),
            Err(error) => Err(error),
        }
    }

    fn album_tracks(&mut self, album: &Album, deadline: Instant) -> Result<Vec<Track>, Error> {
        let album = self.resolve_album(album, deadline)?;
        match self.request(
            "album tracks",
            &["album", "tracks", "--albumId", &album.id],
            Some("List album tracks"),
            deadline,
        ) {
            Ok(value) => json::tracks(&value),
            Err(Error::Unsupported(_)) => json::tracks(&self.request(
                "album get",
                &["album", "get", "--albumId", &album.id],
                Some("List album tracks"),
                deadline,
            )?),
            Err(error) => Err(error),
        }
    }

    fn resolve_album(&mut self, album: &Album, deadline: Instant) -> Result<Album, Error> {
        if !album.id.is_empty() {
            return Ok(album.clone());
        }
        if album.title.is_empty() {
            return Err(Error::InvalidRequest(
                "Current track has no album information".to_owned(),
            ));
        }
        let query = if album.artist.is_empty() {
            album.title.clone()
        } else {
            format!("{} {}", album.title, album.artist)
        };
        let value = self.request(
            "search album",
            &["search", "album", "--keyword", &query],
            Some("Find current track album"),
            deadline,
        )?;
        let albums = json::albums(&value)?;
        let found = albums
            .iter()
            .find(|candidate| {
                candidate.title.eq_ignore_ascii_case(&album.title)
                    && (album.artist.is_empty()
                        || candidate.artist.eq_ignore_ascii_case(&album.artist))
            })
            .or_else(|| {
                albums
                    .iter()
                    .find(|candidate| candidate.title.eq_ignore_ascii_case(&album.title))
            })
            .or_else(|| albums.first())
            .cloned()
            .ok_or_else(|| Error::InvalidResponse(format!("No album found for {}", album.title)))?;
        Ok(found)
    }

    fn favorite_album(&mut self, album: &Album, deadline: Instant) -> Result<(), Error> {
        let album = self.resolve_album(album, deadline)?;
        let candidates: [(&'static str, &[&str]); 4] = [
            (
                "album subscribe",
                &["album", "subscribe", "--albumId", &album.id],
            ),
            (
                "album collect",
                &["album", "collect", "--albumId", &album.id],
            ),
            ("album like", &["album", "like", "--albumId", &album.id]),
            (
                "album favorite",
                &["album", "favorite", "--albumId", &album.id],
            ),
        ];
        for (operation, args) in candidates {
            match self.request(operation, args, Some("Favorite album"), deadline) {
                Ok(_) => return Ok(()),
                Err(Error::Unsupported(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Err(Error::Unsupported(
            "album subscribe (favorite album)".to_owned(),
        ))
    }

    fn set_sequential_mode(&mut self, deadline: Instant) -> Result<(), Error> {
        let candidates: &[(&'static str, &[&str])] = &[
            ("mode list", &["mode", "list"]),
            ("mode order", &["mode", "order"]),
            ("mode sequential", &["mode", "sequential"]),
        ];
        for (operation, args) in candidates {
            match self.request(operation, args, None, deadline) {
                Ok(_) => return Ok(()),
                Err(Error::Unsupported(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Err(Error::Unsupported(
            "mode list (required for sequential playback)".to_owned(),
        ))
    }

    fn soft_sequential_mode(&mut self, deadline: Instant) -> Result<(), Error> {
        match self.set_sequential_mode(deadline) {
            Ok(()) | Err(Error::Unsupported(_)) => Ok(()),
            Err(error @ Error::Setup(_)) => Err(error),
            Err(_) => Ok(()),
        }
    }

    fn clear_queue(&mut self, deadline: Instant) -> Result<(), Error> {
        self.request("queue clear", &["queue", "clear"], None, deadline)
            .map(|_| ())
    }

    fn queue_add(&mut self, track: &Track, deadline: Instant) -> Result<(), Error> {
        let args = with_ids(vec!["queue", "add"], &track.id, &track.original_id)?;
        self.request("queue add", &args, None, deadline).map(|_| ())
    }

    fn play_track(&mut self, track: &Track, deadline: Instant) -> Result<(), Error> {
        if track.id.is_empty() || !track.playable {
            return Err(Error::InvalidRequest(
                "This track is unavailable".to_owned(),
            ));
        }
        let args = with_ids(vec!["play", "--song"], &track.id, &track.original_id)?;
        self.request("play song", &args, None, deadline).map(|_| ())
    }

    fn replace_queue(&mut self, tracks: &[Track], deadline: Instant) -> Result<(), Error> {
        self.clear_queue(deadline)?;
        for track in tracks {
            self.queue_add(track, deadline)?;
        }
        Ok(())
    }

    fn play_standalone(&mut self, track: &Track, deadline: Instant) -> Result<(), Error> {
        if let Err(error) = self.clear_queue(deadline)
            && matches!(error, Error::Setup(_))
        {
            return Err(error);
        }
        self.play_track(track, deadline)
    }

    fn start_daily(&mut self, tracks: &[Track], deadline: Instant) -> Result<(), Error> {
        let tracks = tracks
            .iter()
            .filter(|track| track.playable && !track.id.is_empty())
            .cloned()
            .collect::<Vec<_>>();
        let Some(first) = tracks.first() else {
            return Err(Error::InvalidResponse(
                "No playable daily recommendations".to_owned(),
            ));
        };
        self.soft_sequential_mode(deadline)?;
        if let Err(error) = self.replace_queue(&tracks, deadline) {
            let _ = self.clear_queue(deadline);
            return Err(error);
        }
        self.play_track(first, deadline)
    }

    fn start_playlist(&mut self, list: &Playlist, deadline: Instant) -> Result<(), Error> {
        let tracks = self.playlist_tracks(list, deadline)?;
        let Some(first) = tracks
            .iter()
            .find(|track| track.playable && !track.id.is_empty())
            .cloned()
        else {
            return Err(Error::InvalidResponse(
                "No playable tracks in this playlist".to_owned(),
            ));
        };
        let args = with_ids(vec!["play", "--playlist"], &list.id, &list.original_id)?;
        self.soft_sequential_mode(deadline)?;
        self.request("play playlist", &args, None, deadline)?;
        self.play_track(&first, deadline)
    }

    fn start_album(&mut self, album: &Album, deadline: Instant) -> Result<(), Error> {
        let tracks = self.album_tracks(album, deadline)?;
        let tracks = tracks
            .into_iter()
            .filter(|track| track.playable && !track.id.is_empty())
            .collect::<Vec<_>>();
        let Some(first) = tracks.first() else {
            return Err(Error::InvalidResponse(
                "No playable tracks in this album".to_owned(),
            ));
        };
        self.soft_sequential_mode(deadline)?;
        if let Err(error) = self.replace_queue(&tracks, deadline) {
            let _ = self.clear_queue(deadline);
            return Err(error);
        }
        self.play_track(first, deadline)
    }

    fn record_failure(&mut self, operation: &'static str, failure: Failure) -> Error {
        if matches!(failure, Failure::Unknown) {
            self.unsupported.insert(operation);
        }
        failure.into_error(operation)
    }

    fn request(
        &mut self,
        operation: &'static str,
        args: &[&str],
        intent: Option<&str>,
        deadline: Instant,
    ) -> Result<Value, Error> {
        if self.unsupported.contains(operation) {
            return Err(Error::Unsupported(operation.to_owned()));
        }
        self.invoke(operation, args, intent, deadline)
            .map_err(|failure| self.record_failure(operation, failure))
    }
}

impl Backend for NcmCli {
    fn call(&mut self, request: &Request) -> Result<Reply, Error> {
        let timeout = match request {
            Request::State => STATE_TIMEOUT,
            Request::StartDaily(_) | Request::StartPlaylist(_) | Request::StartAlbum(_) => {
                BULK_TIMEOUT
            }
            _ => COMMAND_TIMEOUT,
        };
        #[cfg(test)]
        let timeout = self.test.timeout.unwrap_or(timeout);
        let deadline = Instant::now() + timeout;
        use Request::*;
        let (operation, args) = match request {
            Probe => {
                return Ok(Reply::Status(match self.probe(deadline) {
                    Ok(status) => status,
                    Err(Error::Setup(message)) => BackendStatus::Setup(message),
                    Err(err) => BackendStatus::Error(err.to_string()),
                }));
            }
            State => {
                return json::playback(&self.request("state", &["state"], None, deadline)?)
                    .map(Reply::State);
            }
            Search(query) => {
                let (result, mixed) = self.read_search(query, false, deadline)?;
                return (if mixed {
                    json::mixed_tracks(&result)
                } else {
                    json::tracks(&result)
                })
                .map(Reply::Tracks);
            }
            SearchPlaylist(query) => {
                let (result, mixed) = self.read_search(query, true, deadline)?;
                return json::playlists(&result, false, mixed).map(Reply::Playlists);
            }
            Daily => {
                return json::tracks(&self.request(
                    "recommend daily",
                    &["recommend", "daily"],
                    Some("Daily recommendations"),
                    deadline,
                )?)
                .map(Reply::Tracks);
            }
            Favorites => {
                return json::playlists(
                    &self.request(
                        "user favorite",
                        &["user", "favorite"],
                        Some("Find favorite playlist"),
                        deadline,
                    )?,
                    true,
                    false,
                )
                .map(Reply::Playlists);
            }
            SavedPlaylists => {
                return json::playlists(
                    &self.request(
                        "playlist collected",
                        &["playlist", "collected"],
                        Some("List saved playlists"),
                        deadline,
                    )?,
                    false,
                    false,
                )
                .map(Reply::Playlists);
            }
            SavedAlbums => return json::albums(&self.saved_albums(deadline)?).map(Reply::Albums),
            StartDaily(tracks) => {
                return self.start_daily(tracks, deadline).map(|_| Reply::Ack);
            }
            StartPlaylist(list) => {
                return self.start_playlist(list, deadline).map(|_| Reply::Ack);
            }
            StartAlbum(album) => {
                return self.start_album(album, deadline).map(|_| Reply::Ack);
            }
            PlaylistTracks(list) => {
                return self.playlist_tracks(list, deadline).map(Reply::Tracks);
            }
            PlayStandalone(track) => {
                return self.play_standalone(track, deadline).map(|_| Reply::Ack);
            }
            AlbumTracks(album) => {
                return self.album_tracks(album, deadline).map(Reply::Tracks);
            }
            FavoriteAlbum(album) => {
                return self.favorite_album(album, deadline).map(|_| Reply::Ack);
            }
            Lyrics(id) => {
                return json::lyrics(&self.request(
                    "song lyric",
                    &["song", "lyric", "--songId", id],
                    Some("Show song lyrics"),
                    deadline,
                )?)
                .map(Reply::Lyrics);
            }
            Queue => {
                let value = self.request("queue", &["queue"], None, deadline)?;
                if payload_message(&value).is_some_and(|s| {
                    s == "播放队列为空" || s.eq_ignore_ascii_case("queue is empty")
                }) {
                    return Ok(Reply::Tracks(Vec::new()));
                }
                return json::tracks(&value).map(Reply::Tracks);
            }
            Play(track) | Add(track) => {
                if !track.playable {
                    return Err(Error::InvalidRequest(
                        "This track is unavailable".to_owned(),
                    ));
                }
                let (operation, args) = if matches!(request, Play(_)) {
                    ("play song", vec!["play", "--song"])
                } else {
                    ("queue add", vec!["queue", "add"])
                };
                (operation, with_ids(args, &track.id, &track.original_id)?)
            }
            // Static playback commands do not declare --userInput in the published CLI.
            Pause => ("pause", vec!["pause"]),
            Resume => ("resume", vec!["resume"]),
            Next => ("next", vec!["next"]),
            Prev => ("prev", vec!["prev"]),
            Seek(seconds) => {
                if !seconds.is_finite() || *seconds < 0.0 {
                    return Err(Error::InvalidRequest(
                        "Seek position must be a nonnegative number of seconds".to_owned(),
                    ));
                }
                return self
                    .request("seek", &["seek", &seconds.to_string()], None, deadline)
                    .map(|_| Reply::Ack);
            }
            Volume(volume) => {
                return self
                    .request(
                        "volume",
                        &["volume", &(*volume).min(100).to_string()],
                        None,
                        deadline,
                    )
                    .map(|_| Reply::Ack);
            }
            Clear => ("queue clear", vec!["queue", "clear"]),
        };
        self.request(operation, &args, None, deadline)
            .map(|_| Reply::Ack)
    }
}

fn with_ids<'a>(
    mut args: Vec<&'a str>,
    id: &'a str,
    original: &'a str,
) -> Result<Vec<&'a str>, Error> {
    if id.is_empty() {
        return Err(Error::InvalidRequest(
            "Missing ncm-cli resource ID".to_owned(),
        ));
    }
    args.extend(["--encrypted-id", id]);
    if !original.is_empty() {
        args.extend(["--original-id", original]);
    }
    Ok(args)
}

fn output_stream() -> io::Result<(UnixStream, Stdio)> {
    let (reader, writer) = UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    Ok((reader, Stdio::from(OwnedFd::from(writer))))
}

fn drain(
    stream: &mut UnixStream,
    data: &mut Vec<u8>,
    deadline: Instant,
    timeout: &impl Fn() -> Error,
) -> Result<(), Error> {
    let mut buf = [0; 8192];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => data.extend_from_slice(&buf[..n]),
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(Error::Process(err)),
        }
        if data.len() > MAX_OUTPUT {
            return Err(Error::InvalidResponse(
                "output exceeded size limit".to_owned(),
            ));
        }
        if Instant::now() >= deadline {
            return Err(timeout());
        }
    }
}

struct Output {
    status: ExitStatus,
    out: Vec<u8>,
    err: Vec<u8>,
}

enum Failure {
    Unknown,
    UnknownUserInput(Error),
    Other(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

impl Failure {
    fn into_error(self, operation: &str) -> Error {
        match self {
            Self::Unknown => Error::Unsupported(operation.to_owned()),
            Self::Other(error) | Self::UnknownUserInput(error) => error,
        }
    }
}

fn payload_message(value: &Value) -> Option<&str> {
    ["message", "msg", "errorMessage", "error"]
        .iter()
        .find_map(|key| {
            let found = value.get(key)?;
            found.as_str().or_else(|| found.get("message")?.as_str())
        })
}

fn setup_error(message: &str) -> Option<Error> {
    let lower = message.to_ascii_lowercase();
    let has = |parts: &[&str]| parts.iter().any(|part| lower.contains(part));
    if has(&[
        "ncm-cli configure",
        "api key 未设置",
        "private_key 未设置",
        "未配置",
        "not configured",
        "unconfigured",
        "missing configuration",
        "missing credentials",
        "api key is missing",
        "no api key",
        "api key is not set",
        "api key not set",
        "api key required",
    ]) {
        Some(Error::Setup(
            "ncm-cli needs API credentials. Run ncm-cli configure".to_owned(),
        ))
    } else if has(&[
        "未登录",
        "请先登录",
        "未授权",
        "登录已过期",
        "not logged in",
        "login required",
        "please log in",
        "unauthorized",
        "authentication required",
        "not authenticated",
        "token expired",
    ]) {
        Some(Error::Setup(
            "ncm-cli needs login. Run ncm-cli login --background".to_owned(),
        ))
    } else {
        None
    }
}

fn unknown_command(message: &str) -> bool {
    message.lines().any(|line| {
        let line = line.trim().to_ascii_lowercase();
        let line = line.strip_prefix("error: ").unwrap_or(&line);
        [
            "unknown command",
            "unknown subcommand",
            "unrecognized command",
        ]
        .iter()
        .any(|prefix| {
            line.strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', ':']))
        })
    })
}

fn unknown_user_input(message: &str) -> bool {
    message.lines().any(|line| {
        let line = line.trim();
        let line = line.strip_prefix("error: ").unwrap_or(line);
        ["unknown option", "unrecognized option"]
            .iter()
            .any(|prefix| {
                line.strip_prefix(prefix).is_some_and(|rest| {
                    let flag = rest.trim_start_matches([' ', ':']).trim_end();
                    matches!(flag, "--userInput" | "'--userInput'" | "\"--userInput\"")
                })
            })
    })
}

fn failure(message: &str, default: impl FnOnce() -> Error) -> Failure {
    if let Some(error) = setup_error(message) {
        error.into()
    } else if unknown_command(message) {
        Failure::Unknown
    } else if unknown_user_input(message) {
        Failure::UnknownUserInput(default())
    } else {
        default().into()
    }
}

impl Output {
    fn failure(&self, operation: &str) -> Failure {
        let stderr = String::from_utf8_lossy(&self.err);
        let stdout = String::from_utf8_lossy(&self.out);
        let primary = stderr
            .lines()
            .chain(stdout.lines())
            .find(|s| !s.trim().is_empty());
        let message = format!("{stderr}\n{stdout}");
        failure(&message, || {
            Error::Exit(match primary {
                Some(line) => format!(
                    "{operation} ({}): {}",
                    self.status,
                    line.trim().chars().take(360).collect::<String>()
                ),
                None => format!("{operation} ({})", self.status),
            })
        })
    }

    fn json(&self, operation: &str) -> Result<Value, Failure> {
        let parsed = serde_json::from_slice::<Value>(&self.out);
        if !self.status.success() {
            if let Ok(value) = &parsed
                && let Some(problem) = payload_failure(value, operation)
            {
                return Err(problem);
            }
            return Err(self.failure(operation));
        }
        let mut value = parsed.map_err(|err| {
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&self.err),
                String::from_utf8_lossy(&self.out)
            );
            failure(&text, || {
                Error::InvalidResponse(format!("{operation}: {err}"))
            })
        })?;
        if let Some(problem) = payload_failure(&value, operation) {
            return Err(problem);
        }
        if value.get("data").is_some()
            && (value.get("ok").is_some()
                || value.get("success").is_some()
                || value.get("code").is_some())
        {
            value = value["data"].take();
            if let Some(problem) = payload_failure(&value, operation) {
                return Err(problem);
            }
        }
        Ok(value)
    }
}

fn payload_failure(value: &Value, operation: &str) -> Option<Failure> {
    let code = value
        .get("code")
        .and_then(|code| code.as_i64().or_else(|| code.as_str()?.parse().ok()));
    if code == Some(401) {
        return Some(
            Error::Setup("ncm-cli needs login. Run ncm-cli login --background".to_owned()).into(),
        );
    }
    let rejected = ["ok", "success"]
        .iter()
        .any(|key| value.get(key).and_then(json::boolean) == Some(false))
        || code.is_some_and(|code| code != 200 && code != 0);
    if let Some(message) = payload_message(value) {
        if let Some(error) = setup_error(message) {
            return Some(error.into());
        }
        if code.is_none() && unknown_command(message) {
            return Some(Failure::Unknown);
        }
        if code.is_none() && rejected && unknown_user_input(message) {
            return Some(Failure::UnknownUserInput(Error::Exit(format!(
                "{operation}: ncm-cli rejected --userInput"
            ))));
        }
        if rejected {
            return Some(
                Error::Exit(format!(
                    "{operation}: {}",
                    message.trim().chars().take(360).collect::<String>()
                ))
                .into(),
            );
        }
    }
    rejected.then(|| Error::Exit(format!("{operation} failed (code {code:?})")).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::DirBuilderExt,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    #[derive(Default)]
    pub(super) struct Options {
        pub(super) timeout: Option<Duration>,
        mode: Option<&'static str>,
        log: Option<PathBuf>,
    }

    impl Options {
        pub(super) fn prepare(&self, command: &mut Command) {
            command
                .env_remove("NCM_FAKE_MODE")
                .env_remove("NCM_FAKE_ARGV_LOG");
            if let Some(log) = &self.log {
                command.env("NCM_FAKE_ARGV_LOG", log);
            }
            if let Some(mode) = self.mode {
                command.env("NCM_FAKE_MODE", mode);
            }
        }
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            loop {
                let name = format!(
                    "ncm-backend-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                );
                // Without explicit TMPDIR, keep test writes in the project directory.
                let base = std::env::var_os("TMPDIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
                let path = base.join(name);
                match fs::DirBuilder::new().mode(0o700).create(&path) {
                    Ok(()) => return Self(path),
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(err) => panic!("create isolated test directory: {err}"),
                }
            }
        }

        fn read_argv(&self) -> Vec<Vec<String>> {
            let log = fs::read_to_string(self.0.join("argv.jsonl")).unwrap();
            log.lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fake(dir: &TestDir, mode: &'static str, user_input: bool) -> NcmCli {
        let source = PathBuf::from(file!());
        let root = if source.is_absolute() {
            source.ancestors().nth(3).unwrap().to_owned()
        } else {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        };
        let mut cli = NcmCli::new(
            root.join("tests/fake-bin/ncm-cli").into_os_string(),
            user_input,
        );
        cli.test.log = Some(dir.0.join("argv.jsonl"));
        cli.test.mode = Some(mode);
        cli
    }

    fn assert_ack(cli: &mut NcmCli, request: Request) {
        assert!(matches!(cli.call(&request).unwrap(), Reply::Ack));
    }

    #[test]
    fn exercises_every_command_and_preserves_literal_argv() {
        use Request::*;
        let dir = TestDir::new();
        let mut cli = fake(&dir, "", true);
        assert!(matches!(
            cli.call(&Probe).unwrap(),
            Reply::Status(BackendStatus::Ready)
        ));
        assert_eq!(
            dir.read_argv(),
            [
                vec!["--version"],
                vec!["--output", "json", "login", "--check"]
            ]
        );
        let Reply::State(state) = cli.call(&State).unwrap() else {
            panic!("state")
        };
        assert!(state.playing);
        assert_eq!(
            (
                state.position,
                state.volume,
                state.queue_index,
                state.queue_len
            ),
            (84.5, 83, Some(1), Some(3))
        );
        let track = state.track.unwrap();
        assert_eq!(track.title, "晴天");
        assert_eq!(track.duration, 269.9);
        assert!(track.id.is_empty() && track.cover.is_none());

        let query = "周杰伦 ; $(literal) ' / & --option";
        let Reply::Tracks(songs) = cli.call(&Search(query.into())).unwrap() else {
            panic!("songs")
        };
        let first = &songs[0];
        assert_eq!(first.id, "song-a");
        assert_eq!(first.original_id, "123456789012345678901");
        assert_eq!(first.artist, "周杰伦 / 客座歌手");
        assert_eq!(first.album, "叶惠美");
        assert_eq!(
            first.cover.as_deref(),
            Some("https://example.test/album.jpg")
        );
        assert_eq!(first.duration, 269.947);
        assert_eq!(
            songs.iter().map(|s| s.playable).collect::<Vec<_>>(),
            [true, false, true, false, false]
        );
        assert!(
            matches!(cli.call(&Search("empty".into())).unwrap(), Reply::Tracks(tracks) if tracks.is_empty())
        );
        let Reply::Playlists(lists) = cli.call(&SearchPlaylist(query.into())).unwrap() else {
            panic!("playlists")
        };
        assert_eq!(
            (&*lists[0].id, &*lists[0].original_id, &*lists[0].title),
            ("list-a", "42", "我的歌单")
        );
        assert_eq!(
            lists[0].cover.as_deref(),
            Some("https://example.test/playlist.jpg")
        );
        assert_ack(&mut cli, Play(first.clone()));
        for request in [
            Pause,
            Resume,
            Next,
            Prev,
            Seek(12.5),
            Volume(55),
            Add(first.clone()),
            Clear,
        ] {
            assert_ack(&mut cli, request);
        }
        assert!(
            matches!(cli.call(&Queue).unwrap(), Reply::Tracks(tracks) if tracks.len() == 1 && tracks[0].title == "晴天 - 周杰伦" && !tracks[0].playable)
        );
        assert!(
            matches!(cli.call(&Daily).unwrap(), Reply::Tracks(tracks) if tracks[0].title == "日推")
        );
        assert!(
            matches!(cli.call(&Favorites).unwrap(), Reply::Playlists(lists) if lists[0].id == "42")
        );
        let Reply::Lyrics(lines) = cli.call(&Lyrics(first.id.clone())).unwrap() else {
            panic!("lyrics")
        };
        assert_eq!(
            lines
                .iter()
                .map(|line| (line.at, line.text.as_str()))
                .collect::<Vec<_>>(),
            [(1.5, "你好"), (4.0, "你好"), (10.25, "晚点见")]
        );
        assert_eq!(
            &dir.read_argv()[2..],
            [
                vec!["state"],
                vec![
                    "search",
                    "song",
                    "--keyword",
                    query,
                    "--limit",
                    "20",
                    "--userInput",
                    "Search songs"
                ],
                vec![
                    "search",
                    "song",
                    "--keyword",
                    "empty",
                    "--limit",
                    "20",
                    "--userInput",
                    "Search songs"
                ],
                vec![
                    "search",
                    "playlist",
                    "--keyword",
                    query,
                    "--userInput",
                    "Search playlists"
                ],
                vec![
                    "play",
                    "--song",
                    "--encrypted-id",
                    "song-a",
                    "--original-id",
                    "123456789012345678901"
                ],
                vec!["pause"],
                vec!["resume"],
                vec!["next"],
                vec!["prev"],
                vec!["seek", "12.5"],
                vec!["volume", "55"],
                vec![
                    "queue",
                    "add",
                    "--encrypted-id",
                    "song-a",
                    "--original-id",
                    "123456789012345678901"
                ],
                vec!["queue", "clear"],
                vec!["queue"],
                vec!["recommend", "daily", "--userInput", "Daily recommendations"],
                vec!["user", "favorite", "--userInput", "Find favorite playlist"],
                vec![
                    "song",
                    "lyric",
                    "--songId",
                    "song-a",
                    "--userInput",
                    "Show song lyrics"
                ],
            ]
            .map(|tail| [vec!["--output", "json"], tail].concat())
        );
        assert!(matches!(
            cli.call(&Play(songs[1].clone())),
            Err(Error::InvalidRequest(_))
        ));
        assert!(matches!(
            cli.call(&Seek(f64::NAN)),
            Err(Error::InvalidRequest(_))
        ));
        assert_eq!(dir.read_argv().len(), 19);
    }

    #[test]
    fn playback_rules_rebuild_or_load_queues_and_set_modes() {
        use Request::*;
        let dir = TestDir::new();
        let mut cli = fake(&dir, "", true);
        let Reply::Tracks(daily) = cli.call(&Daily).unwrap() else {
            panic!("daily")
        };
        let Reply::Playlists(favorites) = cli.call(&Favorites).unwrap() else {
            panic!("favorites")
        };
        let Reply::Playlists(saved) = cli.call(&SavedPlaylists).unwrap() else {
            panic!("saved playlists")
        };
        let Reply::Albums(albums) = cli.call(&SavedAlbums).unwrap() else {
            panic!("saved albums")
        };
        assert_eq!(saved[0].id, "list-a");
        assert_eq!(albums[0].id, "album-a");
        assert_eq!(albums[0].artist, "周杰伦");

        assert_ack(&mut cli, StartDaily(daily));
        assert_ack(&mut cli, StartPlaylist(favorites[0].clone()));
        assert_ack(&mut cli, StartAlbum(albums[0].clone()));

        let argv = dir.read_argv();
        let tail = |args: &[&str]| {
            [
                vec!["--output".to_owned(), "json".to_owned()],
                args.iter().map(|s| (*s).to_owned()).collect(),
            ]
            .concat()
        };
        let expected = [
            tail(&["mode", "list"]),
            tail(&["queue", "clear"]),
            tail(&["queue", "add", "--encrypted-id", "daily"]),
            tail(&["queue", "add", "--encrypted-id", "daily-2"]),
            tail(&["play", "--song", "--encrypted-id", "daily"]),
            tail(&[
                "playlist",
                "tracks",
                "--playlistId",
                "42",
                "--userInput",
                "List playlist tracks",
            ]),
            tail(&["mode", "list"]),
            tail(&["play", "--playlist", "--encrypted-id", "42"]),
            tail(&[
                "play",
                "--song",
                "--encrypted-id",
                "p1",
                "--original-id",
                "101",
            ]),
            tail(&[
                "album",
                "tracks",
                "--albumId",
                "album-a",
                "--userInput",
                "List album tracks",
            ]),
            tail(&["mode", "list"]),
            tail(&["queue", "clear"]),
            tail(&[
                "queue",
                "add",
                "--encrypted-id",
                "a1",
                "--original-id",
                "201",
            ]),
            tail(&[
                "queue",
                "add",
                "--encrypted-id",
                "a2",
                "--original-id",
                "202",
            ]),
            tail(&[
                "play",
                "--song",
                "--encrypted-id",
                "a1",
                "--original-id",
                "201",
            ]),
        ];
        assert_eq!(&argv[argv.len() - expected.len()..], expected);
    }

    #[test]
    fn album_tracks_and_favorite_resolve_a_missing_album_id() {
        use Request::*;
        let dir = TestDir::new();
        let mut cli = fake(&dir, "", true);
        let album = Album {
            id: String::new(),
            title: "叶惠美".into(),
            artist: "周杰伦".into(),
            ..Album::default()
        };
        let Reply::Tracks(tracks) = cli.call(&AlbumTracks(album.clone())).unwrap() else {
            panic!("album tracks")
        };
        assert_eq!(tracks[0].title, "专辑一");
        assert_ack(&mut cli, FavoriteAlbum(album));
        let argv = dir.read_argv();
        for expected in [
            vec![
                "search",
                "album",
                "--keyword",
                "叶惠美 周杰伦",
                "--userInput",
                "Find current track album",
            ],
            vec![
                "album",
                "tracks",
                "--albumId",
                "album-a",
                "--userInput",
                "List album tracks",
            ],
            vec![
                "album",
                "subscribe",
                "--albumId",
                "album-a",
                "--userInput",
                "Favorite album",
            ],
        ] {
            assert!(
                argv.iter().any(|args| args[2..] == expected),
                "missing {expected:?} in {argv:?}"
            );
        }
    }

    #[test]
    fn standalone_playback_clears_the_queue_first() {
        use Request::*;
        let dir = TestDir::new();
        let mut cli = fake(&dir, "", false);
        let Reply::Tracks(tracks) = cli.call(&Daily).unwrap() else {
            panic!("daily")
        };
        assert_ack(&mut cli, PlayStandalone(tracks[0].clone()));
        let argv = dir.read_argv();
        assert_eq!(
            argv[argv.len() - 2..],
            [
                vec!["--output", "json", "queue", "clear"],
                vec![
                    "--output",
                    "json",
                    "play",
                    "--song",
                    "--encrypted-id",
                    "daily"
                ]
            ]
        );
    }

    #[test]
    fn saved_albums_fall_back_to_user_albums() {
        let dir = TestDir::new();
        let mut cli = fake(&dir, "album-fallback", true);
        let Reply::Albums(albums) = cli.call(&Request::SavedAlbums).unwrap() else {
            panic!("albums")
        };
        assert_eq!(albums[0].id, "album-a");
        assert!(
            dir.read_argv()
                .iter()
                .any(|args| args[2..] == ["user", "albums", "--userInput", "List saved albums"])
        );
    }

    #[test]
    fn optional_capabilities_are_discovered_and_cached_independently() {
        use Request::*;
        let dir = TestDir::new();
        let mut cli = fake(&dir, "unsupported", false);
        assert!(matches!(
            cli.call(&Probe).unwrap(),
            Reply::Status(BackendStatus::Ready)
        ));
        assert_eq!(dir.read_argv().len(), 2);
        for (request, expected) in [
            (Daily, "recommend daily"),
            (Favorites, "user favorite"),
            (SearchPlaylist("test".into()), "search playlist"),
        ] {
            for _ in 0..2 {
                assert!(
                    matches!(cli.call(&request), Err(Error::Unsupported(operation)) if operation == expected)
                );
            }
        }
        assert!(matches!(
            cli.call(&Search("晴天".into())).unwrap(),
            Reply::Tracks(_)
        ));
        assert!(matches!(cli.call(&State).unwrap(), Reply::State(_)));
        let argv = dir.read_argv();
        assert_eq!(argv.len(), 8);
        assert_eq!(
            &argv[6],
            &[
                "--output",
                "json",
                "search",
                "song",
                "--keyword",
                "晴天",
                "--limit",
                "20"
            ]
        );
    }

    #[test]
    fn combined_search_fallback_is_reused_per_operation() {
        use Request::*;
        let dir = TestDir::new();
        let mut cli = fake(&dir, "search-fallback", false);
        for _ in 0..2 {
            assert!(
                matches!(cli.call(&Search("test".into())).unwrap(), Reply::Tracks(tracks) if tracks.len() == 1 && tracks[0].title == "Fallback song")
            );
            assert!(
                matches!(cli.call(&SearchPlaylist("test".into())).unwrap(), Reply::Playlists(lists) if lists.len() == 1 && lists[0].id == "list-a")
            );
        }
        let argv = dir.read_argv();
        assert_eq!(
            argv.iter().map(|args| args[3].as_str()).collect::<Vec<_>>(),
            ["song", "all", "playlist", "all", "all", "all"]
        );
    }

    #[test]
    fn transient_failure_is_retried() {
        let dir = TestDir::new();
        let mut cli = fake(&dir, "lists-transient", false);
        for _ in 0..2 {
            assert!(
                matches!(cli.call(&Request::Daily), Err(Error::Exit(message)) if message.contains("network temporarily unreachable"))
            );
        }
        assert_eq!(dir.read_argv().len(), 2);
    }

    #[test]
    fn retries_explicit_intent_rejection_once_and_caches_per_subcommand() {
        let dir = TestDir::new();
        let mut cli = fake(&dir, "intent-rejected", true);
        let songs = Request::Search("test".into());
        let playlists = Request::SearchPlaylist("test".into());
        assert!(matches!(cli.call(&songs).unwrap(), Reply::Tracks(_)));
        assert!(matches!(cli.call(&songs).unwrap(), Reply::Tracks(_)));
        assert!(matches!(cli.call(&playlists).unwrap(), Reply::Playlists(_)));
        let song = vec![
            "--output",
            "json",
            "search",
            "song",
            "--keyword",
            "test",
            "--limit",
            "20",
        ];
        assert_eq!(
            dir.read_argv(),
            [
                [song.clone(), vec!["--userInput", "Search songs"]].concat(),
                song.clone(),
                song.clone(),
                vec![
                    "--output",
                    "json",
                    "search",
                    "playlist",
                    "--keyword",
                    "test",
                    "--userInput",
                    "Search playlists"
                ],
            ]
        );

        let off_dir = TestDir::new();
        let mut off = fake(&off_dir, "intent-rejected", false);
        assert!(matches!(off.call(&songs).unwrap(), Reply::Tracks(_)));
        assert_eq!(off_dir.read_argv(), [song]);
    }

    #[test]
    fn does_not_retry_other_options_business_errors_or_transport_errors() {
        let songs = Request::Search("test".into());
        for (mode, attempts) in [
            ("intent-other-option", 1),
            ("intent-generic-option", 1),
            ("intent-business-error", 1),
            ("intent-transport-error", 1),
            ("intent-always-rejected", 2),
        ] {
            let dir = TestDir::new();
            let mut cli = fake(&dir, mode, true);
            assert!(matches!(cli.call(&songs), Err(Error::Exit(_))), "{mode}");
            let log = dir.read_argv();
            assert_eq!(log.len(), attempts, "{mode}");
            assert_eq!(&log[0][8..], &["--userInput", "Search songs"]);
            if attempts == 2 {
                assert_eq!(log[1], log[0][..8]);
            }
        }
    }

    #[test]
    fn lyrics_use_original_layouts_and_fall_back_to_translation() {
        let dir = TestDir::new();
        let mut cli = fake(&dir, "", false);
        for (id, expected) in [
            ("flat", (2.5, "Flat original")),
            ("object", (3.5, "Object original")),
            ("translation", (4.5, "Translation only")),
            ("translation-only", (5.5, "Standalone translation")),
        ] {
            let Reply::Lyrics(lines) = cli.call(&Request::Lyrics(id.into())).unwrap() else {
                panic!("lyrics")
            };
            assert_eq!(lines.len(), 1, "{id}");
            assert_eq!((lines[0].at, lines[0].text.as_str()), expected);
        }
    }

    #[test]
    fn setup_errors_surface_in_probe_and_before_or_after_login() {
        let dir = TestDir::new();
        let mut missing = NcmCli::new(dir.0.join("missing-cli").into_os_string(), false);
        assert!(
            matches!(missing.call(&Request::Probe).unwrap(), Reply::Status(BackendStatus::Setup(message)) if message.contains("executable not found"))
        );
        for mode in ["config", "login", "logged-out-flag"] {
            let mut cli = fake(&dir, mode, false);
            assert!(matches!(
                cli.call(&Request::Probe).unwrap(),
                Reply::Status(BackendStatus::Setup(_))
            ));
        }
        for mode in ["state-auth", "state-config"] {
            let mut cli = fake(&dir, mode, false);
            assert!(matches!(
                cli.call(&Request::Probe).unwrap(),
                Reply::Status(BackendStatus::Ready)
            ));
            assert!(matches!(cli.call(&Request::State), Err(Error::Setup(_))));
        }
        let mut cli = fake(&dir, "login-nested", false);
        assert!(matches!(
            cli.call(&Request::Probe).unwrap(),
            Reply::Status(BackendStatus::Ready)
        ));
    }

    #[test]
    fn normalizes_empty_playback_and_one_based_position() {
        let dir = TestDir::new();
        let mut cli = fake(&dir, "stopped", false);
        assert!(
            matches!(cli.call(&Request::State).unwrap(), Reply::State(state) if !state.playing && state.queue_index.is_none() && state.queue_len == Some(0) && state.track.is_none())
        );
        cli.test.mode = Some("empty-queue");
        assert!(
            matches!(cli.call(&Request::Queue).unwrap(), Reply::Tracks(tracks) if tracks.is_empty())
        );
        cli.test.mode = Some("state-one-based");
        assert!(
            matches!(cli.call(&Request::State).unwrap(), Reply::State(state) if state.queue_index == Some(1) && state.position == 2.5 && state.track.as_ref().is_some_and(|track| track.id == "song-a"))
        );
    }

    #[test]
    fn errors_on_malformed_output_bad_schema_nonzero_exit_and_timeout() {
        let dir = TestDir::new();
        let mut cli = fake(&dir, "malformed", false);
        assert!(matches!(
            cli.call(&Request::State),
            Err(Error::InvalidResponse(_))
        ));
        cli.test.mode = Some("wrong-schema");
        assert!(matches!(
            cli.call(&Request::State),
            Err(Error::InvalidResponse(_))
        ));
        cli.test.mode = Some("exit");
        assert!(
            matches!(cli.call(&Request::State), Err(Error::Exit(text)) if text.contains("player daemon failure") && text.contains('7'))
        );
        cli.test.mode = Some("timeout");
        cli.test.timeout = Some(Duration::from_millis(200));
        let start = Instant::now();
        assert!(
            matches!(cli.call(&Request::State), Err(Error::Timeout(command)) if command == "state")
        );
        assert!(start.elapsed() < Duration::from_secs(3));
    }
}
