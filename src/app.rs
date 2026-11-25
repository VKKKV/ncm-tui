use std::{
    collections::{HashMap, VecDeque},
    io,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use crossterm::event::KeyEvent;

use crate::{
    backend::{Backend, Error, Reply, Request},
    cover::{self, Art},
    daily::DailyGate,
    input::{Action, Input},
    keymap::Keymap,
    model::{Album, BackendStatus, Lyric, Playback, Playlist, Track},
    ui::{self, Row, View},
};

const POLL: Duration = Duration::from_millis(1750);
const STALL_AFTER: Duration = Duration::from_secs(5);
const BUFFER_RETRY: Duration = Duration::from_secs(4);
const RESUME_GRACE: Duration = Duration::from_secs(6);
const MAX_PENDING: usize = 32;
const SEARCH: usize = 1;
const QUEUE: usize = 2;
const LISTS: usize = 3;
const HELP: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListEntry {
    Daily(usize),
    Favorite(usize),
    SavedPlaylist(usize),
    SavedAlbum(usize),
    SearchPlaylist(usize),
}

#[derive(Clone, Copy)]
enum CoverItem<'a> {
    Playlist(&'a Playlist),
    Album(&'a Album),
}

impl<'a> CoverItem<'a> {
    fn title(self) -> &'a str {
        match self {
            Self::Playlist(list) => &list.title,
            Self::Album(album) => &album.title,
        }
    }

    fn cover(self) -> Option<&'a str> {
        match self {
            Self::Playlist(list) => list.cover.as_deref(),
            Self::Album(album) => album.cover.as_deref(),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Playlist(_) => "PLAYLIST",
            Self::Album(_) => "ALBUM",
        }
    }
}

struct Work {
    request: Request,
    generation: u64,
}

struct ShuffleSession {
    tracks: Vec<Track>,
    expected: Option<Track>,
    last_index: Option<usize>,
    seen: bool,
    grace: Option<Instant>,
}

struct AlbumView {
    album: Album,
    tracks: Vec<Track>,
    loading: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum BufferState {
    Idle,
    Paused { retry_at: Instant, position: f64 },
    Probing { deadline: Instant, position: f64 },
}

#[derive(Clone, Copy, Debug)]
struct ProgressSample {
    position: f64,
    at: Instant,
}

type BackendReply = (Work, Result<Reply, Error>);

struct ArtSlot {
    url: Option<String>,
    art: Option<Arc<Art>>,
    send: mpsc::Sender<String>,
    recv: mpsc::Receiver<(String, Option<Arc<Art>>)>,
    busy: bool,
}

impl ArtSlot {
    fn new() -> io::Result<Self> {
        let (send, requests) = mpsc::channel::<String>();
        let (answers, recv) = mpsc::channel();
        thread::Builder::new().name("cover".into()).spawn(move || {
            let mut cache: VecDeque<(String, Option<Arc<Art>>)> = VecDeque::new();
            while let Ok(url) = requests.recv() {
                let result = if let Some(i) = cache.iter().position(|entry| entry.0 == url) {
                    cache.remove(i).expect("position is in cache").1
                } else {
                    cover::fetch(&url).ok().map(Arc::new)
                };
                cache.push_front((url.clone(), result.clone()));
                cache.truncate(24);
                if answers.send((url, result)).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self {
            url: None,
            art: None,
            send,
            recv,
            busy: false,
        })
    }

    fn select(&mut self, url: Option<&str>) {
        if self.url.as_deref() != url {
            self.url = url.map(str::to_owned);
            self.art = None;
            self.start();
        }
    }

    fn start(&mut self) {
        if !self.busy
            && let Some(url) = &self.url
        {
            self.busy = self.send.send(url.clone()).is_ok();
        }
    }

    fn tick(&mut self) -> bool {
        if let Ok((url, art)) = self.recv.try_recv() {
            self.busy = false;
            if self.url.as_ref() == Some(&url) {
                self.art = art;
            } else {
                self.start();
            }
            return true;
        }
        false
    }
}

pub struct App {
    tab: usize,
    rail: usize,
    rail_focused: bool,
    selected: [usize; 5],
    input: Input,
    help_offset: usize,
    viewport: (u16, u16),
    pub quit: bool,
    status: BackendStatus,
    demo: bool,
    setup: bool,
    playback: Playback,
    sampled: Instant,
    lyrics: Vec<Lyric>,
    songs: Vec<Track>,
    queue: Vec<Track>,
    daily: Vec<Track>,
    favorites: Vec<Playlist>,
    saved_playlists: Vec<Playlist>,
    saved_albums: Vec<Album>,
    album_view: Option<AlbumView>,
    playlists: Vec<Playlist>,
    lists_opened: bool,
    daily_gate: DailyGate,
    daily_autoplay_done: bool,
    daily_autoplay_waiting: bool,
    daily_play_after_load: bool,
    daily_start_is_auto: bool,
    liked_play_after_load: bool,
    liked_tracks_waiting: bool,
    shuffle: Option<ShuffleSession>,
    daily_chain_active: bool,
    daily_chain_seen: bool,
    daily_chain_last_seen: bool,
    daily_last: Option<Track>,
    daily_chain_grace: Option<Instant>,
    buffer: BufferState,
    progress: Option<ProgressSample>,
    rows: [Vec<Row>; 5],
    query: String,
    playlist_query: String,
    generation: u64,
    playlist_generation: u64,
    notices: [Option<String>; 5],
    list_errors: [Option<String>; 5],
    message: Option<String>,
    known_songs: HashMap<String, Track>,
    last_played: Option<Track>,
    album: ArtSlot,
    playlist: ArtSlot,
    jobs: VecDeque<Work>,
    in_flight: bool,
    send: mpsc::Sender<Work>,
    recv: mpsc::Receiver<BackendReply>,
    next_poll: Instant,
}

impl App {
    pub fn new(mut backend: Box<dyn Backend>, demo: bool, keymap: Keymap) -> io::Result<Self> {
        let (send, requests) = mpsc::channel::<Work>();
        let (answers, recv) = mpsc::channel();
        thread::Builder::new()
            .name("ncm-cli".into())
            .spawn(move || {
                while let Ok(work) = requests.recv() {
                    let result = backend.call(&work.request);
                    if answers.send((work, result)).is_err() {
                        break;
                    }
                }
            })?;
        let now = Instant::now();
        let mut app = Self {
            tab: 0,
            rail: 0,
            rail_focused: false,
            selected: [0; 5],
            input: Input::new(keymap),
            help_offset: 0,
            viewport: (120, 36),
            quit: false,
            status: BackendStatus::Checking,
            demo,
            setup: false,
            playback: Playback::default(),
            sampled: now,
            lyrics: Vec::new(),
            songs: Vec::new(),
            queue: Vec::new(),
            daily: Vec::new(),
            favorites: Vec::new(),
            saved_playlists: Vec::new(),
            saved_albums: Vec::new(),
            album_view: None,
            playlists: Vec::new(),
            lists_opened: false,
            daily_gate: DailyGate::from_env(),
            daily_autoplay_done: false,
            daily_autoplay_waiting: false,
            daily_play_after_load: false,
            daily_start_is_auto: false,
            liked_play_after_load: false,
            liked_tracks_waiting: false,
            shuffle: None,
            daily_chain_active: false,
            daily_chain_seen: false,
            daily_chain_last_seen: false,
            daily_last: None,
            daily_chain_grace: None,
            buffer: BufferState::Idle,
            progress: None,
            rows: Default::default(),
            query: String::new(),
            playlist_query: String::new(),
            generation: 0,
            playlist_generation: 0,
            notices: Default::default(),
            list_errors: Default::default(),
            message: None,
            known_songs: HashMap::new(),
            last_played: None,
            album: ArtSlot::new()?,
            playlist: ArtSlot::new()?,
            jobs: VecDeque::new(),
            in_flight: false,
            send,
            recv,
            next_poll: now + POLL,
        };
        app.enqueue(Request::Probe, 0);
        Ok(app)
    }

    pub fn view(&self, now: Instant) -> View<'_> {
        View {
            tab: self.tab,
            rail_selection: self.rail,
            rail_focused: self.rail_focused,
            mode: self.input.mode(),
            editor: self.input.editor(),
            status: &self.status,
            playback: &self.playback,
            elapsed: self.position(now),
            lyrics: &self.lyrics,
            rows: &self.rows[self.tab],
            selected: self.selected[self.tab],
            query: if self.tab == LISTS {
                &self.playlist_query
            } else {
                &self.query
            },
            notice: self.notices[self.tab].as_deref(),
            message: self.message.as_deref(),
            pending: self.in_flight
                || !self.jobs.is_empty()
                || self.album.busy
                || self.playlist.busy,
            buffering: !matches!(self.buffer, BufferState::Idle),
            playlist_title: self.cover_item().map(CoverItem::title),
            playlist_label: self.cover_item().map_or("PLAYLIST", CoverItem::label),
            lists_title: self
                .album_view
                .as_ref()
                .map(|view| view.album.title.as_str()),
            lists_hint: self.album_view.as_ref().map(|_| "f favorite · Esc back"),
            album_art: self.album.art.as_deref(),
            playlist_art: self.playlist.art.as_deref(),
            confirm_clear: self.input.confirming(),
            show_setup: self.setup,
            vim_keymap: self.input.help(),
            help_offset: self.help_offset,
        }
    }

    fn position(&self, now: Instant) -> f64 {
        let ahead = if self.playback.playing {
            now.saturating_duration_since(self.sampled).as_secs_f64()
        } else {
            0.0
        };
        let position = (self.playback.position + ahead).max(0.0);
        match self.playback.track.as_ref().map(|track| track.duration) {
            Some(duration) if duration > 0.0 => position.min(duration),
            _ => position,
        }
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        let mut dirty = self.album.tick() | self.playlist.tick();
        if self.check_buffering(now) {
            dirty = true;
        }
        if self
            .input
            .deadline()
            .is_some_and(|deadline| now >= deadline)
        {
            let action = self.input.tick_at(now);
            self.action(action);
            dirty = true;
        }
        match self.recv.try_recv() {
            Ok((work, result)) => {
                self.in_flight = false;
                self.complete(work, result, now);
                dirty = true;
            }
            Err(mpsc::TryRecvError::Disconnected) if self.in_flight => {
                self.in_flight = false;
                self.jobs.clear();
                self.status = BackendStatus::Error("Backend worker disconnected".into());
                dirty = true;
            }
            _ => {}
        }
        if !self.in_flight {
            let work = self.jobs.pop_front().or_else(|| {
                (now >= self.next_poll
                    && !matches!(
                        self.status,
                        BackendStatus::Setup(_) | BackendStatus::Checking
                    ))
                .then_some(Work {
                    request: Request::State,
                    generation: 0,
                })
            });
            if let Some(work) = work {
                if matches!(work.request, Request::State) {
                    self.next_poll = now + POLL;
                }
                self.in_flight = self.send.send(work).is_ok();
                if !self.in_flight {
                    self.next_poll = now + POLL;
                    self.status = BackendStatus::Error("Backend worker disconnected".into());
                }
                dirty = true;
            }
        }
        dirty
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        self.viewport = (width, height);
        if self.tab == HELP {
            self.help_offset = self.help_offset.min(self.help_max_offset());
        }
    }

    pub fn input_deadline(&self) -> Option<Instant> {
        self.input.deadline()
    }

    pub fn key(&mut self, key: KeyEvent) {
        for action in self.input.dispatch_at(key, Instant::now()) {
            self.action(action);
        }
    }

    pub fn paste(&mut self, text: &str) {
        self.input.paste(text);
    }

    fn enqueue(&mut self, request: Request, generation: u64) {
        match request {
            Request::Probe
            | Request::State
            | Request::Search(_)
            | Request::SearchPlaylist(_)
            | Request::Queue
            | Request::Lyrics(_)
            | Request::Daily
            | Request::Favorites
            | Request::SavedPlaylists
            | Request::SavedAlbums
            | Request::PlaylistTracks(_)
            | Request::AlbumTracks(_)
            | Request::FavoriteAlbum(_) => {
                let kind = std::mem::discriminant(&request);
                self.jobs
                    .retain(|job| std::mem::discriminant(&job.request) != kind);
            }
            _ => {}
        }
        if self.jobs.len() >= MAX_PENDING {
            self.message = Some("Backend busy. Try again shortly.".into());
            return;
        }
        let optional = |request: &Request| {
            matches!(
                request,
                Request::Daily
                    | Request::Favorites
                    | Request::SavedPlaylists
                    | Request::SavedAlbums
                    | Request::PlaylistTracks(_)
                    | Request::AlbumTracks(_)
                    | Request::SearchPlaylist(_)
            )
        };
        let work = Work {
            request,
            generation,
        };
        if !optional(&work.request)
            && let Some(index) = self.jobs.iter().position(|job| optional(&job.request))
        {
            self.jobs.insert(index, work);
        } else {
            self.jobs.push_back(work);
        }
    }

    fn refresh_state(&mut self) {
        self.jobs
            .retain(|job| !matches!(job.request, Request::State));
        self.jobs.push_front(Work {
            request: Request::State,
            generation: 0,
        });
    }

    fn complete(&mut self, work: Work, result: Result<Reply, Error>, now: Instant) {
        use Request::*;
        let request = work.request;
        if (matches!(request, Search(_)) && work.generation != self.generation)
            || (matches!(request, SearchPlaylist(_)) && work.generation != self.playlist_generation)
            || matches!(&request, Lyrics(id) if self.playback.track.as_ref().is_none_or(|track| &track.id != id))
        {
            return;
        }
        match (request, result) {
            (Probe, Ok(Reply::Status(status))) => {
                self.status = status;
                if matches!(self.status, BackendStatus::Setup(_)) {
                    self.jobs.clear();
                    self.lists_opened = false;
                } else {
                    self.refresh_state();
                    self.enqueue(Queue, 0);
                    if self.tab == LISTS {
                        self.load_lists();
                    }
                    self.maybe_autoplay_daily();
                }
            }
            (State, Ok(Reply::State(state))) => self.update_playback(state, now),
            (Search(_), Ok(Reply::Tracks(tracks))) => {
                self.remember_tracks(&tracks);
                self.songs = tracks;
                if self.songs.is_empty() {
                    self.notices[SEARCH] = Some("No matching songs".into());
                }
                self.update_rows();
            }
            (Queue, Ok(Reply::Tracks(tracks))) => {
                self.queue = tracks;
                self.notices[QUEUE] = None;
                self.update_rows();
            }
            (PlaylistTracks(_), Ok(Reply::Tracks(tracks))) => {
                if std::mem::take(&mut self.liked_tracks_waiting) {
                    self.begin_shuffle(tracks, now);
                }
            }
            (AlbumTracks(requested), Ok(Reply::Tracks(tracks))) => {
                let current = self.album_view.as_ref().is_some_and(|view| {
                    (!requested.id.is_empty() && view.album.id == requested.id)
                        || (!requested.title.is_empty() && view.album.title == requested.title)
                });
                if current {
                    if let Some(view) = self.album_view.as_mut() {
                        if view.album.id.is_empty()
                            && let Some(id) = tracks
                                .iter()
                                .find(|track| !track.album_id.is_empty())
                                .map(|track| track.album_id.clone())
                        {
                            view.album.id = id;
                        }
                        view.tracks = tracks;
                        view.loading = false;
                    }
                    self.message = None;
                    self.update_rows();
                    self.update_art();
                }
            }
            (FavoriteAlbum(mut album), Ok(Reply::Ack)) => {
                if album.id.is_empty()
                    && let Some(view) = self.album_view.as_mut()
                {
                    album.id.clone_from(&view.album.id);
                    if album.title.is_empty() {
                        album.title.clone_from(&view.album.title);
                    }
                }
                if !self.saved_albums.iter().any(|saved| saved.id == album.id) {
                    self.saved_albums.push(album);
                }
                self.message = Some("Album added to saved albums".into());
                self.update_rows();
            }
            (Daily, Ok(Reply::Tracks(tracks))) => {
                self.remember_tracks(&tracks);
                self.daily = tracks;
                self.list_notice(
                    0,
                    self.daily
                        .is_empty()
                        .then_some("No daily recommendations".into()),
                );
                let autoplay = self.daily_autoplay_waiting;
                let manual = self.daily_play_after_load;
                self.daily_autoplay_waiting = false;
                self.daily_play_after_load = false;
                if (autoplay || manual) && !self.daily.is_empty() {
                    self.daily_start_is_auto = autoplay;
                    self.enqueue(Request::StartDaily(self.daily.clone()), 0);
                } else if autoplay {
                    self.message = Some("Daily recommendations are empty".into());
                }
                self.update_rows();
            }
            (Favorites, Ok(Reply::Playlists(lists))) => {
                self.favorites = lists;
                self.list_notice(
                    1,
                    self.favorites
                        .is_empty()
                        .then_some("No favorite playlist".into()),
                );
                let start = std::mem::take(&mut self.liked_play_after_load);
                if start {
                    if let Some(list) = self.favorites.first().cloned() {
                        self.liked_tracks_waiting = true;
                        self.enqueue(Request::PlaylistTracks(list), 0);
                    } else {
                        self.message = Some("Liked playlist is empty or unavailable".into());
                    }
                }
                self.update_rows();
            }
            (SavedPlaylists, Ok(Reply::Playlists(lists))) => {
                self.saved_playlists = lists;
                self.list_notice(
                    2,
                    self.saved_playlists
                        .is_empty()
                        .then_some("No saved playlists".into()),
                );
                self.update_rows();
            }
            (SavedAlbums, Ok(Reply::Albums(albums))) => {
                self.saved_albums = albums;
                self.list_notice(
                    3,
                    self.saved_albums
                        .is_empty()
                        .then_some("No saved albums".into()),
                );
                self.update_rows();
            }
            (SearchPlaylist(_), Ok(Reply::Playlists(lists))) => {
                self.playlists = lists;
                self.list_notice(
                    4,
                    self.playlists
                        .is_empty()
                        .then_some("No matching playlists".into()),
                );
                self.update_rows();
            }
            (Lyrics(_), Ok(Reply::Lyrics(lyrics))) => self.lyrics = lyrics,
            (Pause | Resume | Seek(_) | Volume(_), Ok(Reply::Ack)) => self.refresh_state(),
            (Play(track), Ok(Reply::Ack)) => {
                self.last_played = Some(track);
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (StartDaily(_), Ok(Reply::Ack)) => {
                let automatic = std::mem::take(&mut self.daily_start_is_auto);
                if automatic {
                    self.daily_chain_active = true;
                    self.daily_chain_seen = false;
                    self.daily_chain_last_seen = false;
                    self.daily_last = self
                        .daily
                        .iter()
                        .rev()
                        .find(|track| track.playable && !track.id.is_empty())
                        .cloned();
                    self.daily_chain_grace = Some(now + Duration::from_secs(6));
                    match self.daily_gate.mark() {
                        Ok(()) => {
                            self.message = Some(format!(
                                "Daily recommendations started sequentially ({})",
                                self.daily_gate.today()
                            ));
                        }
                        Err(error) => {
                            self.message = Some(format!(
                                "Daily started, but the {} marker could not be saved: {error}",
                                self.daily_gate.today()
                            ));
                        }
                    }
                } else {
                    self.message = Some("Daily recommendations started sequentially".into());
                }
                self.last_played = None;
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (StartPlaylist(_), Ok(Reply::Ack)) => {
                self.message = Some("Playlist started in sequential mode".into());
                self.last_played = None;
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (StartAlbum(_), Ok(Reply::Ack)) => {
                self.message = Some("Album started in sequential mode".into());
                self.last_played = None;
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (PlayStandalone(_), Ok(Reply::Ack)) => {
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (Next | Prev, Ok(Reply::Ack)) => {
                self.last_played = None;
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (Add(_) | Clear, Ok(Reply::Ack)) => {
                self.message = Some("Queue updated".into());
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (request, Err(error)) => self.failure(&request, error),
            _ => self.message = Some("Unexpected backend reply".into()),
        }
    }

    fn failure(&mut self, request: &Request, error: Error) {
        if let Error::Setup(reason) = error {
            self.status = BackendStatus::Setup(reason);
            self.jobs.clear();
            self.lists_opened = false;
            self.playback = Playback::default();
            self.lyrics.clear();
            self.songs.clear();
            self.queue.clear();
            self.daily.clear();
            self.favorites.clear();
            self.saved_playlists.clear();
            self.saved_albums.clear();
            self.album_view = None;
            self.playlists.clear();
            self.known_songs.clear();
            self.last_played = None;
            self.daily_autoplay_waiting = false;
            self.daily_play_after_load = false;
            self.daily_start_is_auto = false;
            self.liked_play_after_load = false;
            self.liked_tracks_waiting = false;
            self.shuffle = None;
            self.daily_chain_active = false;
            self.daily_chain_grace = None;
            self.buffer = BufferState::Idle;
            self.progress = None;
            self.update_rows();
            return;
        }
        let text = error.to_string();
        match request {
            Request::Probe => self.status = BackendStatus::Error(text),
            Request::State => {
                let transient = matches!(
                    &error,
                    Error::Timeout(_)
                        | Error::Process(_)
                        | Error::Exit(_)
                        | Error::InvalidResponse(_)
                );
                if transient && self.playback.playing && matches!(self.buffer, BufferState::Idle) {
                    self.pause_for_buffer(
                        Instant::now(),
                        "Network stall detected: paused for buffering",
                    );
                }
                self.status = BackendStatus::Error(text);
            }
            Request::Search(_) => self.notices[SEARCH] = Some(text),
            Request::Queue => self.notices[QUEUE] = Some(text),
            Request::Daily => {
                self.daily_autoplay_waiting = false;
                self.daily_play_after_load = false;
                self.list_notice(0, Some(format!("Daily: {text}")));
            }
            Request::Favorites => {
                let wanted = std::mem::take(&mut self.liked_play_after_load);
                if wanted {
                    self.message = Some(format!("Liked playlist: {text}"));
                }
                self.list_notice(1, Some(format!("Favorites: {text}")));
            }
            Request::SavedPlaylists => {
                self.list_notice(2, Some(format!("Saved playlists: {text}")))
            }
            Request::SavedAlbums => self.list_notice(3, Some(format!("Saved albums: {text}"))),
            Request::SearchPlaylist(_) => self.list_notice(4, Some(format!("Playlists: {text}"))),
            Request::StartDaily(_) => {
                self.daily_start_is_auto = false;
                self.daily_chain_active = false;
                self.daily_chain_grace = None;
                self.message = Some(format!("Daily: {text}"));
            }
            Request::PlaylistTracks(_) => {
                self.liked_tracks_waiting = false;
                self.message = Some(format!("Liked playlist: {text}"));
            }
            Request::AlbumTracks(_) => {
                if let Some(view) = self.album_view.as_mut() {
                    view.loading = false;
                }
                self.message = Some(format!("Album: {text}"));
            }
            Request::FavoriteAlbum(_) => {
                self.message = Some(format!("Favorite album: {text}"));
            }
            Request::Lyrics(_) => self.message = Some(format!("Lyrics: {text}")),
            _ => self.message = Some(text),
        }
    }

    fn list_notice(&mut self, index: usize, notice: Option<String>) {
        self.list_errors[index] = notice;
        let line = self
            .list_errors
            .iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>()
            .join(" · ");
        self.notices[LISTS] = (!line.is_empty()).then_some(line);
    }

    fn remember_tracks(&mut self, tracks: &[Track]) {
        for track in tracks.iter().filter(|track| !track.id.is_empty()) {
            if self.known_songs.len() >= 512 && !self.known_songs.contains_key(&track.id) {
                self.known_songs.clear();
            }
            let mut metadata = track.clone();
            if metadata.cover.is_none()
                && let Some(prior) = self.known_songs.get(&track.id)
            {
                metadata.cover.clone_from(&prior.cover);
            }
            self.known_songs.insert(track.id.clone(), metadata);
        }
        self.update_art();
    }

    fn update_playback(&mut self, mut playback: Playback, now: Instant) {
        if let Some(track) = &mut playback.track {
            let known = if track.id.is_empty() {
                self.last_played.as_ref().filter(|known| {
                    track.title == known.title
                        || track
                            .title
                            .strip_prefix(&known.title)
                            .and_then(|suffix| suffix.strip_prefix(" - "))
                            == Some(known.artist.as_str())
                })
            } else {
                self.known_songs.get(&track.id)
            };
            if let Some(known) = known {
                if track.id.is_empty() {
                    track.id.clone_from(&known.id);
                }
                if track.artist.is_empty() {
                    track.artist.clone_from(&known.artist);
                }
                if track.album.is_empty() {
                    track.album.clone_from(&known.album);
                }
                if track.cover.is_none() {
                    track.cover.clone_from(&known.cover);
                }
                if track.duration <= 0.0 {
                    track.duration = known.duration;
                }
            } else {
                self.last_played = None;
            }
        } else {
            self.last_played = None;
        }
        let changed_track = match (&self.playback.track, &playback.track) {
            (Some(old), Some(new)) if old.id.is_empty() && new.id.is_empty() => {
                old.title != new.title
            }
            (Some(old), Some(new)) => old.id != new.id,
            (old, new) => old.is_some() != new.is_some(),
        };
        if changed_track {
            if playback.track.is_some() {
                self.cancel_buffering();
            }
            self.lyrics.clear();
            self.jobs
                .retain(|job| !matches!(job.request, Request::Lyrics(_)));
            if let Some(track) = playback.track.as_ref().filter(|track| !track.id.is_empty()) {
                self.enqueue(Request::Lyrics(track.id.clone()), 0);
            }
        }
        if changed_track || self.playback.queue_len != playback.queue_len {
            self.enqueue(Request::Queue, 0);
        }
        if !self.demo
            && matches!(
                self.status,
                BackendStatus::Error(_) | BackendStatus::Checking
            )
        {
            self.status = BackendStatus::Ready;
        }
        self.playback = playback;
        self.sampled = now;
        self.observe_progress(now);
        self.update_daily_chain(now);
        self.update_shuffle_session(now);
        self.update_rows();
    }

    fn update_daily_chain(&mut self, now: Instant) {
        if !self.daily_chain_active {
            return;
        }
        let track = self.playback.track.clone();
        let Some(track) = track.as_ref() else {
            if self.daily_chain_last_seen
                || (self.daily_chain_seen && self.playback.queue_len == Some(0))
            {
                self.finish_daily_chain();
            } else if self.daily_chain_grace.is_some_and(|until| now >= until) {
                self.daily_chain_active = false;
                self.daily_chain_grace = None;
            }
            return;
        };
        let is_daily = self.daily.iter().any(|daily| same_track(daily, track));
        if is_daily {
            self.daily_chain_seen = true;
            self.daily_chain_grace = None;
            if self
                .daily_last
                .as_ref()
                .is_some_and(|last| same_track(last, track))
            {
                self.daily_chain_last_seen = true;
            }
        } else if !self.daily_chain_seen && self.daily_chain_grace.is_some_and(|until| now < until)
        {
            return;
        } else {
            self.daily_chain_active = false;
            self.daily_chain_grace = None;
            return;
        }
        let last_playing = self.daily_chain_last_seen
            && self
                .daily_last
                .as_ref()
                .is_some_and(|last| same_track(last, track));
        if last_playing
            && !self.playback.playing
            && track.duration > 0.0
            && self.playback.position >= (track.duration - 0.75).max(0.0)
        {
            self.finish_daily_chain();
        }
    }

    fn observe_progress(&mut self, now: Instant) {
        if !matches!(self.buffer, BufferState::Idle)
            || !self.playback.playing
            || self.playback.track.is_none()
            || self.near_end()
        {
            if !self.playback.playing {
                self.progress = None;
            }
            return;
        }
        let position = self.playback.position;
        match self.progress {
            None => self.progress = Some(ProgressSample { position, at: now }),
            Some(sample) if (position - sample.position).abs() > 0.25 => {
                self.progress = Some(ProgressSample { position, at: now });
            }
            Some(sample) if now.saturating_duration_since(sample.at) >= STALL_AFTER => {
                self.pause_for_buffer(now, "Network stall detected: paused for buffering");
            }
            _ => {}
        }
    }

    fn check_buffering(&mut self, now: Instant) -> bool {
        match self.buffer {
            BufferState::Idle => {
                if self.playback.playing
                    && !self.near_end()
                    && self.progress.is_some_and(|sample| {
                        now.saturating_duration_since(sample.at) >= STALL_AFTER
                    })
                {
                    self.pause_for_buffer(now, "Network stall detected: paused for buffering");
                    true
                } else {
                    false
                }
            }
            BufferState::Paused { retry_at, position } => {
                if now >= retry_at {
                    self.buffer = BufferState::Probing {
                        deadline: now + RESUME_GRACE,
                        position,
                    };
                    self.enqueue(Request::Resume, 0);
                    self.message = Some("Probing network after buffer…".into());
                    true
                } else {
                    false
                }
            }
            BufferState::Probing { deadline, position } => {
                if self.playback.playing && self.playback.position > position + 0.25 {
                    self.buffer = BufferState::Idle;
                    self.progress = Some(ProgressSample {
                        position: self.playback.position,
                        at: now,
                    });
                    self.message = Some("Playback resumed".into());
                    true
                } else if now >= deadline {
                    self.pause_for_buffer(now, "Still buffering: paused again");
                    true
                } else {
                    false
                }
            }
        }
    }

    fn pause_for_buffer(&mut self, now: Instant, message: &str) {
        self.buffer = BufferState::Paused {
            retry_at: now + BUFFER_RETRY,
            position: self.playback.position,
        };
        self.progress = None;
        self.enqueue(Request::Pause, 0);
        self.message = Some(message.into());
    }

    fn cancel_buffering(&mut self) {
        if !matches!(self.buffer, BufferState::Idle) {
            self.buffer = BufferState::Idle;
            self.progress = None;
        }
    }

    fn near_end(&self) -> bool {
        self.playback.track.as_ref().is_some_and(|track| {
            track.duration > 0.0 && self.playback.position >= track.duration - 1.0
        })
    }

    fn finish_daily_chain(&mut self) {
        self.daily_chain_active = false;
        self.daily_chain_grace = None;
        self.message = Some("Daily finished. Starting liked playlist in shuffle mode.".into());
        self.play_liked();
    }

    fn list_len(&self) -> usize {
        self.daily.len()
            + self.favorites.len()
            + self.saved_playlists.len()
            + self.saved_albums.len()
            + self.playlists.len()
    }

    fn list_entry(&self, index: usize) -> Option<ListEntry> {
        let mut start = 0;
        for (len, entry) in [
            (self.daily.len(), ListEntry::Daily as fn(usize) -> _),
            (self.favorites.len(), ListEntry::Favorite),
            (self.saved_playlists.len(), ListEntry::SavedPlaylist),
            (self.saved_albums.len(), ListEntry::SavedAlbum),
            (self.playlists.len(), ListEntry::SearchPlaylist),
        ] {
            if index < start + len {
                return Some(entry(index - start));
            }
            start += len;
        }
        None
    }

    fn cover_item(&self) -> Option<CoverItem<'_>> {
        if let Some(view) = self.album_view.as_ref() {
            return Some(CoverItem::Album(&view.album));
        }
        (self.tab == LISTS)
            .then(|| self.list_entry(self.selected[LISTS]))
            .flatten()
            .and_then(|entry| match entry {
                ListEntry::Favorite(index) => self.favorites.get(index).map(CoverItem::Playlist),
                ListEntry::SavedPlaylist(index) => {
                    self.saved_playlists.get(index).map(CoverItem::Playlist)
                }
                ListEntry::SearchPlaylist(index) => {
                    self.playlists.get(index).map(CoverItem::Playlist)
                }
                ListEntry::SavedAlbum(index) => self.saved_albums.get(index).map(CoverItem::Album),
                ListEntry::Daily(_) => None,
            })
            .or_else(|| self.favorites.first().map(CoverItem::Playlist))
    }

    fn update_art(&mut self) {
        if self.demo {
            return;
        }
        let url = self.playback.track.as_ref().and_then(|track| {
            track.cover.as_deref().or_else(|| {
                self.known_songs
                    .get(&track.id)
                    .and_then(|known| known.cover.as_deref())
            })
        });
        self.album.select(url);
        let url = self
            .cover_item()
            .and_then(CoverItem::cover)
            .map(str::to_owned);
        self.playlist.select(url.as_deref());
    }

    fn update_rows(&mut self) {
        self.rows[SEARCH] = self.songs.iter().map(song_row).collect();
        self.rows[QUEUE] =
            self.queue
                .iter()
                .enumerate()
                .map(|(index, track)| {
                    let mut row = song_row(track);
                    row.current = self.playback.queue_index.map_or_else(
                        || {
                            self.playback.track.as_ref().is_some_and(|current| {
                                !current.id.is_empty() && current.id == track.id
                            })
                        },
                        |current| index == current,
                    );
                    row
                })
                .collect();
        let (now, other) = self.rows.split_at_mut(1);
        now[0].clone_from(&other[QUEUE - 1]);
        let list_rows = if let Some(view) = self.album_view.as_ref() {
            view.tracks.iter().map(song_row).collect()
        } else {
            let mut rows = Vec::with_capacity(self.list_len());
            for index in 0..self.list_len() {
                let row = match self.list_entry(index) {
                    Some(ListEntry::Daily(index)) => self.daily.get(index).map(song_row),
                    Some(ListEntry::Favorite(index)) => self
                        .favorites
                        .get(index)
                        .map(|list| playlist_row(list, "Liked playlist · random")),
                    Some(ListEntry::SavedPlaylist(index)) => self
                        .saved_playlists
                        .get(index)
                        .map(|list| playlist_row(list, "Saved playlist · sequential")),
                    Some(ListEntry::SavedAlbum(index)) => {
                        self.saved_albums.get(index).map(album_row)
                    }
                    Some(ListEntry::SearchPlaylist(index)) => self
                        .playlists
                        .get(index)
                        .map(|list| playlist_row(list, "Playlist · sequential")),
                    None => None,
                };
                if let Some(row) = row {
                    rows.push(row);
                }
            }
            rows
        };
        self.rows[LISTS] = list_rows;
        for (selection, rows) in self.selected.iter_mut().zip(&self.rows) {
            *selection = (*selection).min(rows.len().saturating_sub(1));
        }
        self.update_art();
    }

    fn maybe_autoplay_daily(&mut self) {
        if self.demo
            || self.daily_autoplay_done
            || !self.daily_gate.should_play()
            || !matches!(self.status, BackendStatus::Ready)
        {
            return;
        }
        self.daily_autoplay_done = true;
        self.daily_autoplay_waiting = true;
        self.enqueue(Request::Daily, 0);
    }

    fn play_daily(&mut self) {
        self.cancel_buffering();
        if self.daily.is_empty() {
            self.daily_play_after_load = true;
            self.enqueue(Request::Daily, 0);
        } else {
            self.daily_start_is_auto = false;
            self.enqueue(Request::StartDaily(self.daily.clone()), 0);
        }
    }

    fn play_liked(&mut self) {
        self.cancel_buffering();
        if let Some(list) = self.favorites.first().cloned() {
            self.liked_tracks_waiting = true;
            self.enqueue(Request::PlaylistTracks(list), 0);
        } else {
            self.liked_play_after_load = true;
            self.enqueue(Request::Favorites, 0);
        }
    }

    fn open_current_album(&mut self) {
        let Some(track) = self.playback.track.clone() else {
            self.message = Some("Nothing is playing".into());
            return;
        };
        if track.album.is_empty() {
            self.message = Some("Current track has no album information".into());
            return;
        }
        let album = Album {
            id: track.album_id.clone(),
            title: track.album.clone(),
            artist: track.artist.clone(),
            cover: track.cover.clone(),
        };
        self.album_view = Some(AlbumView {
            album: album.clone(),
            tracks: Vec::new(),
            loading: true,
        });
        self.switch_tab(LISTS);
        self.message = Some(format!("Loading album: {}", album.title));
        self.enqueue(Request::AlbumTracks(album), 0);
    }

    fn close_album_view(&mut self) {
        if self.album_view.take().is_some() {
            self.selected[LISTS] = 0;
            if !self.lists_opened {
                self.load_lists();
            } else {
                self.update_rows();
                self.update_art();
            }
        }
    }

    fn favorite_open_album(&mut self) {
        let Some(view) = self.album_view.as_ref() else {
            self.message = Some("Open an album first: A".into());
            return;
        };
        let album = view.album.clone();
        self.enqueue(Request::FavoriteAlbum(album), 0);
        self.message = Some("Saving album…".into());
    }

    fn begin_shuffle(&mut self, tracks: Vec<Track>, now: Instant) {
        let tracks = tracks
            .into_iter()
            .filter(|track| track.playable && !track.id.is_empty())
            .collect::<Vec<_>>();
        if tracks.is_empty() {
            self.message = Some("Liked playlist has no playable tracks".into());
            return;
        }
        self.shuffle = Some(ShuffleSession {
            tracks,
            expected: None,
            last_index: None,
            seen: false,
            grace: None,
        });
        self.message = Some("Liked playlist started in shuffle mode".into());
        self.next_shuffle_track(now);
    }

    fn next_shuffle_track(&mut self, now: Instant) {
        let Some(session) = self.shuffle.as_mut() else {
            return;
        };
        if session.tracks.is_empty() {
            return;
        }
        let index = random_index(session.tracks.len(), session.last_index);
        let track = session.tracks[index].clone();
        session.expected = Some(track.clone());
        session.last_index = Some(index);
        session.seen = false;
        session.grace = Some(now + Duration::from_secs(6));
        self.enqueue(Request::PlayStandalone(track), 0);
    }

    fn update_shuffle_session(&mut self, now: Instant) {
        let Some(session) = self.shuffle.as_ref() else {
            return;
        };
        let expected = session.expected.clone();
        let seen = session.seen;
        let grace = session.grace;
        let Some(track) = self.playback.track.clone() else {
            if seen {
                self.next_shuffle_track(now);
            } else if grace.is_some_and(|until| now >= until) {
                self.shuffle = None;
            }
            return;
        };
        let matches = expected
            .as_ref()
            .is_some_and(|expected| same_track(expected, &track));
        if matches {
            if let Some(session) = self.shuffle.as_mut() {
                session.seen = true;
                session.grace = None;
            }
            if !self.playback.playing
                && track.duration > 0.0
                && self.playback.position >= (track.duration - 0.75).max(0.0)
            {
                self.next_shuffle_track(now);
            }
        } else if seen || grace.is_none_or(|until| now >= until) {
            self.shuffle = None;
        }
    }

    fn load_lists(&mut self) {
        self.lists_opened = true;
        self.enqueue(Request::Daily, 0);
        self.enqueue(Request::Favorites, 0);
        self.enqueue(Request::SavedPlaylists, 0);
        self.enqueue(Request::SavedAlbums, 0);
    }

    fn switch_tab(&mut self, tab: usize) {
        self.tab = tab;
        self.rail = tab;
        self.rail_focused = false;
        self.setup = false;
        if tab == HELP && self.help_offset != 0 {
            self.help_offset = self.help_offset.min(self.help_max_offset());
        }
        if tab == QUEUE {
            self.enqueue(Request::Queue, 0);
        }
        if tab == LISTS && !self.lists_opened {
            self.load_lists();
        }
        self.update_art();
    }

    fn help_max_offset(&self) -> usize {
        let (width, height) = self.viewport;
        ui::help_max_offset(self.input.help(), height, width)
    }

    fn move_selection(&mut self, offset: i32) {
        if self.rail_focused {
            self.rail = shifted(self.rail, offset, 5);
        } else if self.tab == HELP {
            self.help_offset = self
                .help_offset
                .saturating_add_signed(offset as isize)
                .min(self.help_max_offset());
        } else {
            let index = self.tab;
            self.selected[index] = shifted(self.selected[index], offset, self.rows[index].len());
            self.update_art();
        }
    }

    fn action(&mut self, action: Action) {
        if matches!(
            action,
            Action::Toggle | Action::Next | Action::Prev | Action::AdjustSeek(_) | Action::Enter
        ) {
            self.cancel_buffering();
        }
        if action != Action::None {
            self.message = None;
        }
        match action {
            Action::None => {}
            Action::Quit => self.quit = true,
            Action::Tab(tab) if tab < 5 => self.switch_tab(tab),
            Action::Tab(_) => {}
            Action::Cycle(delta) => {
                self.switch_tab((self.tab as i32 + delta.rem_euclid(5)).rem_euclid(5) as usize)
            }
            Action::FocusRail => {
                self.rail_focused = true;
                self.rail = self.tab;
            }
            Action::FocusMain => self.rail_focused = false,
            Action::Move(delta) => self.move_selection(delta),
            Action::First => self.move_selection(i32::MIN),
            Action::Last => self.move_selection(i32::MAX),
            Action::HalfPage(delta) => {
                let (width, height) = self.viewport;
                let page = if self.tab == HELP {
                    ui::help_page_size(height, width)
                } else {
                    ui::page_size(height, width)
                };
                self.move_selection(delta.saturating_mul((page / 2).max(1) as i32));
            }
            Action::Enter if self.rail_focused => self.switch_tab(self.rail),
            Action::Enter => self.play_selection(false),
            Action::Search(query) => self.search(query, self.tab == LISTS),
            Action::Command(command) => self.command(&command),
            Action::Toggle => self.enqueue(
                if self.playback.playing {
                    Request::Pause
                } else {
                    Request::Resume
                },
                0,
            ),
            Action::Next if self.shuffle.is_some() => self.next_shuffle_track(Instant::now()),
            Action::Next => self.enqueue(Request::Next, 0),
            Action::Prev => self.enqueue(Request::Prev, 0),
            Action::AdjustVolume(delta) => {
                let previous = self.jobs.back().and_then(|job| {
                    if let Request::Volume(value) = job.request {
                        Some(value)
                    } else {
                        None
                    }
                });
                if previous.is_some() {
                    self.jobs.pop_back();
                }
                self.volume(
                    i32::from(previous.unwrap_or(self.playback.volume)).saturating_add(delta),
                );
            }
            Action::AdjustSeek(delta) => {
                self.seek(self.position(Instant::now()) + f64::from(delta))
            }
            Action::Add => self.play_selection(true),
            Action::Clear => self.enqueue(Request::Clear, 0),
            Action::Refresh => self.refresh(),
            Action::Favorites if self.tab == LISTS => self.enqueue(Request::Favorites, 0),
            Action::Daily if self.tab == LISTS => self.enqueue(Request::Daily, 0),
            Action::Favorites | Action::Daily => {}
            Action::Album => self.open_current_album(),
            Action::Favorite => self.favorite_open_album(),
            Action::Back => self.close_album_view(),
        }
        if matches!(self.status, BackendStatus::Setup(_)) {
            self.jobs
                .retain(|job| matches!(job.request, Request::Probe));
        }
    }

    fn play_selection(&mut self, append: bool) {
        let index = self.selected[self.tab];
        if self.tab == LISTS
            && let Some(view) = self.album_view.as_ref()
        {
            if append {
                self.message = Some("Select a song to append to the queue".into());
                return;
            }
            if let Some(track) = view.tracks.get(index).cloned() {
                self.start_track(track, false);
            }
            return;
        }
        if self.tab == LISTS
            && let Some(entry) = self.list_entry(index)
        {
            if append {
                self.message = Some("Select a song to append to the queue".into());
                return;
            }
            match entry {
                ListEntry::Daily(index) => {
                    if let Some(track) = self.daily.get(index).cloned() {
                        self.start_track(track, false);
                    }
                }
                ListEntry::Favorite(index) => {
                    if let Some(list) = self.favorites.get(index).cloned() {
                        self.liked_tracks_waiting = true;
                        self.enqueue(Request::PlaylistTracks(list), 0);
                    }
                }
                ListEntry::SavedPlaylist(index) => {
                    if let Some(list) = self.saved_playlists.get(index).cloned() {
                        self.enqueue(Request::StartPlaylist(list), 0);
                    }
                }
                ListEntry::SavedAlbum(index) => {
                    if let Some(album) = self.saved_albums.get(index).cloned() {
                        self.enqueue(Request::StartAlbum(album), 0);
                    }
                }
                ListEntry::SearchPlaylist(index) => {
                    if let Some(list) = self.playlists.get(index).cloned() {
                        self.enqueue(Request::StartPlaylist(list), 0);
                    }
                }
            }
            return;
        }
        let track = match self.tab {
            SEARCH => self.songs.get(index),
            0 | QUEUE => self.queue.get(index),
            _ => None,
        };
        if let Some(track) = track {
            self.start_track(track.clone(), append);
        }
    }

    fn start_track(&mut self, track: Track, append: bool) {
        self.cancel_buffering();
        if track.playable {
            self.enqueue(
                if append {
                    Request::Add(track)
                } else {
                    Request::Play(track)
                },
                0,
            );
        } else {
            self.message = Some("Selected song is unavailable".into());
        }
    }

    fn volume(&mut self, value: i32) {
        self.enqueue(Request::Volume(value.clamp(0, 100) as u8), 0);
    }

    fn seek(&mut self, seconds: f64) {
        if seconds.is_finite() {
            let mut seconds = seconds.max(0.0);
            if let Some(duration) = self
                .playback
                .track
                .as_ref()
                .map(|track| track.duration)
                .filter(|d| *d > 0.0)
            {
                seconds = seconds.min(duration);
            }
            self.enqueue(Request::Seek(seconds), 0);
        } else {
            self.message = Some("Seek needs seconds".into());
        }
    }

    fn search(&mut self, query: String, playlist: bool) {
        let query = query.trim();
        if query.is_empty() {
            return;
        }
        self.switch_tab(if playlist { LISTS } else { SEARCH });
        self.selected[self.tab] = 0;
        if playlist {
            self.playlist_query = query.into();
            self.playlist_generation = self.playlist_generation.wrapping_add(1);
            self.playlists.clear();
            self.list_notice(2, None);
            self.enqueue(
                Request::SearchPlaylist(query.into()),
                self.playlist_generation,
            );
        } else {
            self.query = query.into();
            self.generation = self.generation.wrapping_add(1);
            self.songs.clear();
            self.notices[SEARCH] = None;
            self.enqueue(Request::Search(query.into()), self.generation);
        }
        self.update_rows();
    }

    fn refresh(&mut self) {
        self.setup = false;
        if matches!(
            self.status,
            BackendStatus::Setup(_) | BackendStatus::Checking
        ) {
            self.enqueue(Request::Probe, 0);
            return;
        }
        self.refresh_state();
        match self.tab {
            0 | QUEUE => self.enqueue(Request::Queue, 0),
            SEARCH if !self.query.is_empty() => self.search(self.query.clone(), false),
            LISTS => {
                self.load_lists();
                if !self.playlist_query.is_empty() {
                    self.enqueue(
                        Request::SearchPlaylist(self.playlist_query.clone()),
                        self.playlist_generation,
                    );
                }
            }
            _ => {}
        }
    }

    fn command(&mut self, line: &str) {
        let line = line.trim();
        let (verb, arg) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let arg = arg.trim();
        match verb {
            "" => {}
            "q" => self.quit = true,
            "tab" => match arg.parse::<usize>() {
                Ok(n @ 1..=5) => self.switch_tab(n - 1),
                _ => self.message = Some("Usage: :tab 1–5".into()),
            },
            "play" => {
                self.cancel_buffering();
                if self.tab == 0 && self.playback.track.is_some() {
                    self.enqueue(Request::Resume, 0);
                } else {
                    self.play_selection(false);
                }
            }
            "pause" => {
                self.cancel_buffering();
                self.enqueue(Request::Pause, 0);
            }
            "next" => {
                self.cancel_buffering();
                self.enqueue(Request::Next, 0);
            }
            "prev" => {
                self.cancel_buffering();
                self.enqueue(Request::Prev, 0);
            }
            "vol" => match arg.parse() {
                Ok(value) => self.volume(value),
                Err(_) => self.message = Some("Usage: :vol 0–100".into()),
            },
            "seek" => match arg.parse() {
                Ok(value) => {
                    self.cancel_buffering();
                    self.seek(value);
                }
                Err(_) => self.message = Some("Usage: :seek <seconds>".into()),
            },
            "search" if !arg.is_empty() => self.search(arg.into(), false),
            "playlist" if !arg.is_empty() => self.search(arg.into(), true),
            "daily" => self.play_daily(),
            "liked" => self.play_liked(),
            "library" => self.load_lists(),
            "album" => self.open_current_album(),
            "login" | "setup" => self.setup = true,
            "refresh" => self.refresh(),
            _ => self.message = Some(format!("Unknown or incomplete command: :{verb}")),
        }
    }
}

fn shifted(index: usize, delta: i32, len: usize) -> usize {
    index
        .saturating_add_signed(delta as isize)
        .min(len.saturating_sub(1))
}

fn song_row(track: &Track) -> Row {
    Row {
        title: track.title.clone(),
        detail: [&track.artist, &track.album]
            .into_iter()
            .filter(|text| !text.is_empty())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" · "),
        duration: (track.duration > 0.0).then_some(track.duration),
        playable: track.playable,
        current: false,
    }
}

fn same_track(left: &Track, right: &Track) -> bool {
    (!left.id.is_empty() && left.id == right.id)
        || (!left.title.is_empty() && left.title == right.title)
}

fn random_index(len: usize, avoid: Option<usize>) -> usize {
    if len <= 1 {
        return 0;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos() as u64);
    let mut index = (nanos ^ (nanos >> 17) ^ u64::from(std::process::id())) as usize % len;
    if Some(index) == avoid {
        index = (index + 1) % len;
    }
    index
}

fn playlist_row(list: &Playlist, kind: &str) -> Row {
    Row {
        title: list.title.clone(),
        detail: kind.into(),
        duration: None,
        playable: true,
        current: false,
    }
}

fn album_row(album: &Album) -> Row {
    let mode = "Saved album · sequential";
    let detail = if album.artist.is_empty() {
        mode.to_owned()
    } else {
        format!("{} · {mode}", album.artist)
    };
    Row {
        title: album.title.clone(),
        detail,
        duration: None,
        playable: true,
        current: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::demo::Demo;

    #[test]
    fn config_loads_and_drives_tabs_and_help() {
        use crate::vim_config::VimConfig;
        use crossterm::event::{KeyCode, KeyModifiers};
        use std::{
            fs,
            path::PathBuf,
            sync::atomic::{AtomicUsize, Ordering},
        };

        static NEXT: AtomicUsize = AtomicUsize::new(0);
        struct TempHome(PathBuf);
        impl Drop for TempHome {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!(
            "ncm-vim-home-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let home = TempHome(dir);
        let nvim = home.0.join(".config/nvim");
        fs::create_dir_all(&nvim).unwrap();
        fs::write(
            home.0.join(".vimrc"),
            "let mapleader = ' '\nset timeoutlen=400\nnnoremap <Leader>bad :tabn<CR>\n",
        )
        .unwrap();
        fs::write(nvim.join("init.vim"), "nmap <Leader>bad :tabp<CR>\n").unwrap();
        fs::write(
            nvim.join("init.lua"),
            "vim.g.mapleader = ' '\nvim.opt.timeoutlen = 200\nlocal map = vim.keymap.set\nmap('n', '<Leader>tn', '<cmd>tabnext<cr>')\nmap('n', '<Leader>tp', '<cmd>tabprevious<cr>')\nmap('n', '<Leader>q', '<cmd>quit<cr>')\nmap('n', '<Leader>h', '<cmd>wincmd h<cr>')\nmap('n', 'j', 'n')\nmap('n', '<C-d>', '<C-d>zz')\n",
        )
        .unwrap();
        let config = VimConfig::load(Some(&home.0), None);
        let mut app = App::new(
            Box::new(Demo::default()),
            true,
            Keymap::new(config, Some(&home.0)),
        )
        .unwrap();
        let keys = |app: &mut App, keys: &str| {
            for ch in keys.chars() {
                app.key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
            }
        };
        keys(&mut app, " tn");
        assert_eq!(app.tab, SEARCH);
        keys(&mut app, " tp");
        assert_eq!(app.tab, 0);
        keys(&mut app, " h");
        assert!(app.rail_focused);
        keys(&mut app, "j");
        assert_eq!(
            app.rail, 1,
            "an unsupported RHS must leave the default intact"
        );
        keys(&mut app, "?");
        let view = app.view(Instant::now());
        assert_eq!(view.tab, HELP);
        assert_eq!(view.vim_keymap.timeout_ms, 200);
        assert_eq!(view.vim_keymap.sources, ["~/.config/nvim/init.lua"]);
        assert_eq!(view.vim_keymap.warnings, 0);
        assert_eq!(view.vim_keymap.ignored, 1);
        for (action, key) in [
            ("tab next", "space t n"),
            ("quit", "space q"),
            ("half page down", "ctrl-d"),
        ] {
            assert!(
                view.vim_keymap
                    .bindings
                    .iter()
                    .any(|(a, k)| a == action && k == key)
            );
        }
        keys(&mut app, " q");
        assert!(app.quit);
    }

    #[test]
    fn progress_advances_only_while_playing_and_stops_at_duration() {
        let mut app = App::new(Box::new(Demo::default()), true, Keymap::default()).unwrap();
        let now = Instant::now();
        app.update_playback(
            Playback {
                track: Some(Track {
                    id: "one".into(),
                    duration: 8.0,
                    ..Track::default()
                }),
                position: 5.0,
                playing: true,
                ..Playback::default()
            },
            now,
        );
        assert_eq!(app.position(now + Duration::from_millis(250)), 5.25);
        assert_eq!(app.position(now + Duration::from_secs(10)), 8.0);
        app.playback.playing = false;
        assert_eq!(app.position(now + Duration::from_secs(10)), 5.0);
    }

    #[test]
    fn title_only_state_recovers_metadata_for_the_track_just_played() {
        let mut app = App::new(Box::new(Demo::default()), true, Keymap::default()).unwrap();
        let now = Instant::now();
        let played = Track {
            id: "song-id".into(),
            title: "Title".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            cover: Some("https://example.test/cover.jpg".into()),
            ..Track::default()
        };
        app.complete(
            Work {
                request: Request::Play(played),
                generation: 0,
            },
            Ok(Reply::Ack),
            now,
        );
        let state = |title: &str| Playback {
            track: Some(Track {
                title: title.into(),
                ..Track::default()
            }),
            playing: true,
            ..Playback::default()
        };
        app.update_playback(state("Title - Artist"), now);
        let track = app.playback.track.as_ref().unwrap();
        assert_eq!(track.id, "song-id");
        assert_eq!(track.album, "Album");
        assert_eq!(
            track.cover.as_deref(),
            Some("https://example.test/cover.jpg")
        );
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(&job.request, Request::Lyrics(id) if id == "song-id"))
        );
        app.update_playback(state("Other track"), now + POLL);
        assert!(app.playback.track.as_ref().unwrap().id.is_empty());
        assert!(app.last_played.is_none());
    }

    #[test]
    fn lyrics_follow_track_changes_and_ignore_old_replies() {
        let mut app = App::new(Box::new(Demo::default()), true, Keymap::default()).unwrap();
        let now = Instant::now();
        let state = |id: &str| Playback {
            track: Some(Track {
                id: id.into(),
                ..Track::default()
            }),
            ..Playback::default()
        };
        app.update_playback(state("one"), now);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(&job.request, Request::Lyrics(id) if id == "one"))
        );
        app.jobs.clear();
        app.update_playback(state("one"), now + POLL);
        assert!(app.jobs.is_empty());
        app.update_playback(state("two"), now + POLL);
        app.complete(
            Work {
                request: Request::Lyrics("one".into()),
                generation: 0,
            },
            Ok(Reply::Lyrics(vec![Lyric {
                at: 0.0,
                text: "outdated".into(),
            }])),
            now,
        );
        assert!(app.lyrics.is_empty());
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(&job.request, Request::Lyrics(id) if id == "two"))
        );
    }

    #[test]
    fn first_launch_daily_autoplays_sequentially_and_marks_the_day() {
        use crate::daily::DailyGate;
        use std::fs;

        let dir = std::env::temp_dir().join(format!(
            "ncm-daily-app-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let marker = dir.join("last-daily");
        let mut app = App::new(Box::new(Demo::default()), false, Keymap::default()).unwrap();
        app.status = BackendStatus::Ready;
        app.daily_gate = DailyGate::at(marker.clone(), "2026-11-25".into());
        app.maybe_autoplay_daily();
        assert!(app.daily_autoplay_waiting);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Daily))
        );

        let tracks = vec![Track {
            id: "daily-a".into(),
            title: "Daily A".into(),
            playable: true,
            ..Track::default()
        }];
        app.complete(
            Work {
                request: Request::Daily,
                generation: 0,
            },
            Ok(Reply::Tracks(tracks)),
            Instant::now(),
        );
        assert!(app.daily_start_is_auto);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::StartDaily(_)))
        );
        app.complete(
            Work {
                request: Request::StartDaily(Vec::new()),
                generation: 0,
            },
            Ok(Reply::Ack),
            Instant::now(),
        );
        assert!(!app.daily_gate.should_play());
        assert!(marker.exists());
        assert!(app.daily_chain_active);
        assert!(app.daily_last.is_some());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn finished_daily_chain_starts_liked_playlist_in_shuffle_mode() {
        let mut app = App::new(Box::new(Demo::default()), true, Keymap::default()).unwrap();
        let daily = Track {
            id: "daily-a".into(),
            title: "Daily A".into(),
            duration: 180.0,
            playable: true,
            ..Track::default()
        };
        app.daily = vec![daily.clone()];
        app.favorites = vec![Playlist {
            id: "liked".into(),
            title: "Liked".into(),
            ..Playlist::default()
        }];
        app.daily_chain_active = true;
        app.daily_chain_seen = true;
        app.daily_last = Some(daily.clone());
        app.daily_chain_last_seen = true;
        app.jobs.clear();
        app.update_playback(
            Playback {
                track: Some(daily),
                position: 180.0,
                playing: false,
                ..Playback::default()
            },
            Instant::now(),
        );
        assert!(!app.daily_chain_active);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::PlaylistTracks(_)))
        );
        assert!(app.liked_tracks_waiting);
        app.complete(
            Work {
                request: Request::PlaylistTracks(Playlist::default()),
                generation: 0,
            },
            Ok(Reply::Tracks(vec![Track {
                id: "liked-a".into(),
                title: "Liked A".into(),
                duration: 120.0,
                playable: true,
                ..Track::default()
            }])),
            Instant::now(),
        );
        assert!(app.shuffle.is_some());
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::PlayStandalone(_)))
        );
        let expected = app.shuffle.as_ref().unwrap().expected.clone().unwrap();
        app.jobs.clear();
        app.update_playback(
            Playback {
                track: Some(expected),
                position: 120.0,
                playing: false,
                ..Playback::default()
            },
            Instant::now() + Duration::from_secs(10),
        );
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::PlayStandalone(_)))
        );

        app.daily_chain_active = true;
        app.daily_chain_seen = true;
        app.jobs.clear();
        app.update_playback(
            Playback {
                track: Some(Track {
                    id: "other".into(),
                    title: "Other".into(),
                    duration: 180.0,
                    ..Track::default()
                }),
                position: 10.0,
                playing: true,
                ..Playback::default()
            },
            Instant::now(),
        );
        assert!(!app.daily_chain_active);
        assert!(
            !app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::PlaylistTracks(_)))
        );

        let first = Track {
            id: "daily-1".into(),
            title: "Daily 1".into(),
            duration: 100.0,
            playable: true,
            ..Track::default()
        };
        let last = Track {
            id: "daily-2".into(),
            title: "Daily 2".into(),
            duration: 100.0,
            playable: true,
            ..Track::default()
        };
        app.daily = vec![first.clone(), last.clone()];
        app.daily_last = Some(last);
        app.daily_chain_active = true;
        app.daily_chain_seen = true;
        app.daily_chain_last_seen = false;
        app.jobs.clear();
        app.update_playback(
            Playback {
                track: Some(first),
                position: 100.0,
                playing: false,
                ..Playback::default()
            },
            Instant::now(),
        );
        assert!(app.daily_chain_active);
        assert!(
            !app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::PlaylistTracks(_)))
        );
    }

    #[test]
    fn lists_sections_map_to_forced_playback_requests() {
        let mut app = App::new(Box::new(Demo::default()), true, Keymap::default()).unwrap();
        app.daily = vec![Track {
            id: "day".into(),
            title: "Day".into(),
            playable: true,
            ..Track::default()
        }];
        app.favorites = vec![Playlist {
            id: "liked".into(),
            title: "Liked".into(),
            ..Playlist::default()
        }];
        app.saved_playlists = vec![Playlist {
            id: "saved".into(),
            title: "Saved".into(),
            ..Playlist::default()
        }];
        app.saved_albums = vec![Album {
            id: "album".into(),
            title: "Album".into(),
            artist: "Artist".into(),
            ..Album::default()
        }];
        app.playlists = vec![Playlist {
            id: "search".into(),
            title: "Search".into(),
            ..Playlist::default()
        }];
        app.update_rows();
        assert_eq!(app.list_len(), 5);
        assert_eq!(app.list_entry(0), Some(ListEntry::Daily(0)));
        assert_eq!(app.list_entry(1), Some(ListEntry::Favorite(0)));
        assert_eq!(app.list_entry(2), Some(ListEntry::SavedPlaylist(0)));
        assert_eq!(app.list_entry(3), Some(ListEntry::SavedAlbum(0)));
        assert_eq!(app.list_entry(4), Some(ListEntry::SearchPlaylist(0)));
        assert!(app.rows[LISTS][1].detail.contains("random"));
        assert!(app.rows[LISTS][2].detail.contains("sequential"));
        assert!(app.rows[LISTS][3].detail.contains("sequential"));

        app.tab = LISTS;
        app.selected[LISTS] = 1;
        app.play_selection(false);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::PlaylistTracks(_)))
        );
        app.jobs.clear();
        app.selected[LISTS] = 2;
        app.play_selection(false);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::StartPlaylist(_)))
        );
        app.jobs.clear();
        app.selected[LISTS] = 3;
        app.play_selection(false);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::StartAlbum(_)))
        );
    }

    #[test]
    fn current_album_opens_tracks_and_can_be_favorited() {
        let mut app = App::new(Box::new(Demo::default()), true, Keymap::default()).unwrap();
        app.playback.track = Some(Track {
            id: "song".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            album_id: String::new(),
            cover: Some("https://example.test/cover.jpg".into()),
            ..Track::default()
        });
        app.jobs.clear();
        app.open_current_album();
        let view = app.album_view.as_ref().expect("album view");
        assert_eq!(view.album.title, "Album");
        assert!(view.loading);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::AlbumTracks(_)))
        );

        app.complete(
            Work {
                request: Request::AlbumTracks(Album {
                    id: String::new(),
                    title: "Album".into(),
                    ..Album::default()
                }),
                generation: 0,
            },
            Ok(Reply::Tracks(vec![Track {
                id: "album-song".into(),
                title: "Album Song".into(),
                album_id: "album-a".into(),
                playable: true,
                ..Track::default()
            }])),
            Instant::now(),
        );
        let view = app.album_view.as_ref().expect("album view");
        assert_eq!(view.album.id, "album-a");
        assert_eq!(view.tracks.len(), 1);
        assert!(!view.loading);
        assert_eq!(app.rows[LISTS].len(), 1);

        app.jobs.clear();
        app.favorite_open_album();
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::FavoriteAlbum(_)))
        );
        app.complete(
            Work {
                request: Request::FavoriteAlbum(Album {
                    id: "album-a".into(),
                    title: "Album".into(),
                    ..Album::default()
                }),
                generation: 0,
            },
            Ok(Reply::Ack),
            Instant::now(),
        );
        assert!(app.saved_albums.iter().any(|album| album.id == "album-a"));

        app.close_album_view();
        assert!(app.album_view.is_none());
    }

    #[test]
    fn stalled_progress_pauses_for_buffering_and_resumes_after_recovery() {
        let mut app = App::new(Box::new(Demo::default()), true, Keymap::default()).unwrap();
        let now = Instant::now();
        let track = Track {
            id: "song".into(),
            title: "Song".into(),
            duration: 180.0,
            playable: true,
            ..Track::default()
        };
        app.playback = Playback {
            track: Some(track.clone()),
            playing: true,
            position: 10.0,
            ..Playback::default()
        };
        app.sampled = now;
        app.progress = Some(ProgressSample {
            position: 10.0,
            at: now,
        });
        app.jobs.clear();
        app.update_playback(
            Playback {
                track: Some(track.clone()),
                playing: true,
                position: 10.0,
                ..Playback::default()
            },
            now + STALL_AFTER,
        );
        assert!(matches!(app.buffer, BufferState::Paused { .. }));
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Pause))
        );

        app.jobs.clear();
        assert!(app.check_buffering(now + STALL_AFTER + BUFFER_RETRY));
        assert!(matches!(app.buffer, BufferState::Probing { .. }));
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Resume))
        );

        app.update_playback(
            Playback {
                track: Some(track),
                playing: true,
                position: 11.0,
                ..Playback::default()
            },
            now + STALL_AFTER + BUFFER_RETRY + Duration::from_secs(2),
        );
        app.tick(now + STALL_AFTER + BUFFER_RETRY + Duration::from_secs(2));
        assert!(matches!(app.buffer, BufferState::Idle));
        assert_eq!(app.message.as_deref(), Some("Playback resumed"));
    }

    #[test]
    fn transient_state_failure_pauses_playing_audio() {
        let mut app = App::new(Box::new(Demo::default()), true, Keymap::default()).unwrap();
        app.playback = Playback {
            track: Some(Track {
                id: "song".into(),
                title: "Song".into(),
                duration: 180.0,
                playable: true,
                ..Track::default()
            }),
            playing: true,
            position: 30.0,
            ..Playback::default()
        };
        app.jobs.clear();
        app.failure(&Request::State, Error::Timeout("state".into()));
        assert!(matches!(app.buffer, BufferState::Paused { .. }));
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Pause))
        );
        assert!(app.message.is_some());
    }

    #[test]
    fn music_mode_routes_direction_keys_to_playback_and_esc_returns() {
        use crossterm::event::{KeyCode, KeyModifiers};

        let mut app = App::new(Box::new(Demo::default()), true, Keymap::default()).unwrap();
        let key = |app: &mut App, code| {
            app.key(KeyEvent::new(code, KeyModifiers::NONE));
        };
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(app.view(Instant::now()).mode, "MUSIC");
        app.jobs.clear();
        key(&mut app, KeyCode::Char('h'));
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Prev))
        );
        app.jobs.clear();
        key(&mut app, KeyCode::Char('k'));
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Volume(volume) if volume > 0))
        );
        key(&mut app, KeyCode::Esc);
        assert_eq!(app.view(Instant::now()).mode, "NORMAL");
    }
}
