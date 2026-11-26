use std::{
    collections::{HashMap, VecDeque},
    io,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use crossterm::event::KeyEvent;

use ratatui_image::picker::Picker;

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
const PLAYLISTS: usize = 3;
const ALBUMS: usize = 4;
const HELP: usize = 5;
const TAB_COUNT: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListEntry {
    Daily(usize),
    Favorite(usize),
    SavedPlaylist(usize),
    SearchPlaylist(usize),
}

struct Work {
    request: Request,
    generation: u64,
}

struct ShuffleSession {
    playlist: Playlist,
    tracks: Vec<Track>,
    expected: Option<Track>,
    last_index: Option<usize>,
    seen: bool,
    grace: Option<Instant>,
    ticket: u64,
}

enum PlaybackFlow {
    Idle,
    LoadingDaily {
        auto: bool,
        ticket: u64,
    },
    StartingDaily {
        auto: bool,
        tracks: Vec<Track>,
        ticket: u64,
    },
    StartingPlaylist {
        ticket: u64,
    },
    DailyChain {
        last: Option<Track>,
        seen: bool,
        last_seen: bool,
        grace: Option<Instant>,
    },
    LoadingLikedList {
        ticket: u64,
    },
    LoadingLikedTracks {
        playlist: Playlist,
        ticket: u64,
    },
    Shuffle(ShuffleSession),
}

struct AlbumView {
    album: Album,
    tracks: Vec<Track>,
    loading: bool,
    generation: u64,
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
    send: Option<mpsc::Sender<String>>,
    recv: mpsc::Receiver<(String, Option<Arc<Art>>)>,
    busy: bool,
}

impl ArtSlot {
    fn new() -> io::Result<Self> {
        let (send, requests) = mpsc::channel::<String>();
        let (answers, recv) = mpsc::channel();
        thread::Builder::new().name("cover".into()).spawn(move || {
            let mut cache: VecDeque<(String, Arc<Art>)> = VecDeque::new();
            while let Ok(url) = requests.recv() {
                let result = if let Some(i) = cache.iter().position(|entry| entry.0 == url) {
                    cache.remove(i).map(|entry| entry.1)
                } else {
                    cover::fetch(&url).ok().map(Arc::new)
                };
                if let Some(art) = &result {
                    cache.push_front((url.clone(), Arc::clone(art)));
                    cache.truncate(24);
                }
                if answers.send((url, result)).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self {
            url: None,
            art: None,
            send: Some(send),
            recv,
            busy: false,
        })
    }

    fn select(&mut self, url: Option<&str>) {
        let url = url.map(str::trim).filter(|u| !u.is_empty());
        if self.url.as_deref() != url {
            self.url = url.map(str::to_owned);
            self.art = None;
            self.start();
        }
    }

    fn start(&mut self) {
        if !self.busy
            && let Some(url) = &self.url
            && let Some(send) = &self.send
        {
            self.busy = send.send(url.clone()).is_ok();
            if !self.busy {
                self.send = None;
            }
        }
    }

    fn tick(&mut self) -> bool {
        match self.recv.try_recv() {
            Ok((url, art)) => {
                self.busy = false;
                if self.url.as_ref() == Some(&url) {
                    self.art = art;
                } else {
                    self.start();
                }
                true
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.send = None;
                std::mem::take(&mut self.busy)
            }
            Err(mpsc::TryRecvError::Empty) => false,
        }
    }
}

impl Drop for ArtSlot {
    fn drop(&mut self) {
        self.send.take();
    }
}

pub type BackendFactory = Box<dyn FnMut() -> Result<Box<dyn Backend>, Error>>;

pub struct App {
    tab: usize,
    rail: usize,
    rail_focused: bool,
    selected: [usize; TAB_COUNT],
    input: Input,
    help_offset: usize,
    viewport: (u16, u16),
    pub quit: bool,
    status: BackendStatus,
    probed: bool,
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
    daily_autoplay: bool,
    daily_autoplay_done: bool,
    flow: PlaybackFlow,
    flow_ticket: u64,
    playlist_source: Option<Playlist>,
    buffer: BufferState,
    progress: Option<ProgressSample>,
    rows: [Vec<Row>; TAB_COUNT],
    query: String,
    playlist_query: String,
    last_jump: Option<String>,
    generation: u64,
    playlist_generation: u64,
    album_generation: u64,
    notices: [Option<String>; TAB_COUNT],
    list_errors: [Option<String>; 5],
    message: Option<String>,
    known_songs: HashMap<String, Track>,
    last_played: Option<Track>,
    album: ArtSlot,
    playlist: ArtSlot,
    image_picker: Option<Picker>,
    jobs: VecDeque<Work>,
    in_flight: bool,
    in_flight_toggle: bool,
    desired_paused: Option<bool>,
    send: Option<mpsc::Sender<Work>>,
    recv: mpsc::Receiver<BackendReply>,
    worker: Option<thread::JoinHandle<()>>,
    factory: Option<BackendFactory>,
    next_poll: Instant,
}

type WorkerParts = (
    mpsc::Sender<Work>,
    mpsc::Receiver<BackendReply>,
    thread::JoinHandle<()>,
);

fn spawn_worker(mut backend: Box<dyn Backend>) -> io::Result<WorkerParts> {
    let (send, requests) = mpsc::channel::<Work>();
    let (answers, recv) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("ncm-api".into())
        .spawn(move || {
            while let Ok(work) = requests.recv() {
                let result = backend.call(&work.request);
                if answers.send((work, result)).is_err() {
                    break;
                }
            }
            drop(backend);
        })?;
    Ok((send, recv, worker))
}

impl App {
    #[cfg(test)]
    pub fn new(backend: Box<dyn Backend>, keymap: Keymap) -> io::Result<Self> {
        Self::with_factory(backend, None, keymap)
    }

    pub fn with_factory(
        backend: Box<dyn Backend>,
        factory: Option<BackendFactory>,
        keymap: Keymap,
    ) -> io::Result<Self> {
        let (send, recv, worker) = spawn_worker(backend)?;
        let now = Instant::now();
        let mut app = Self {
            tab: 0,
            rail: 0,
            rail_focused: false,
            selected: [0; TAB_COUNT],
            input: Input::new(keymap),
            help_offset: 0,
            viewport: (120, 36),
            quit: false,
            status: BackendStatus::Checking,
            probed: false,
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
            daily_autoplay: true,
            daily_autoplay_done: false,
            flow: PlaybackFlow::Idle,
            flow_ticket: 0,
            playlist_source: None,
            buffer: BufferState::Idle,
            progress: None,
            rows: Default::default(),
            query: String::new(),
            playlist_query: String::new(),
            last_jump: None,
            generation: 0,
            playlist_generation: 0,
            album_generation: 0,
            notices: Default::default(),
            list_errors: Default::default(),
            message: None,
            known_songs: HashMap::new(),
            last_played: None,
            album: ArtSlot::new()?,
            playlist: ArtSlot::new()?,
            image_picker: None,
            jobs: VecDeque::new(),
            in_flight: false,
            in_flight_toggle: false,
            desired_paused: None,
            send: Some(send),
            recv,
            worker: Some(worker),
            factory,
            next_poll: now + POLL,
        };
        app.enqueue(Request::Probe, 0);
        Ok(app)
    }

    pub fn set_image_picker(&mut self, picker: Picker) {
        self.image_picker = Some(picker);
    }

    pub fn view(&self, now: Instant) -> View<'_> {
        let row_tab = if self.tab == 0 { QUEUE } else { self.tab };
        let rows = self.rows.get(row_tab).map_or(&[][..], Vec::as_slice);
        let notice = self.notices.get(self.tab).and_then(Option::as_deref);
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
            rows,
            selected: self.selected[self.tab],
            query: if self.tab == PLAYLISTS {
                &self.playlist_query
            } else if self.tab == SEARCH {
                &self.query
            } else {
                ""
            },
            showcmd: self.input.showcmd(),
            notice,
            message: self.message.as_deref(),
            pending: self.in_flight
                || !self.jobs.is_empty()
                || self.album.busy
                || self.playlist.busy,
            buffering: !matches!(self.buffer, BufferState::Idle),
            playlist_title: self.playlist_context().map(|list| list.title.as_str()),
            playlist_label: "PLAYLIST",
            album_title: self.album_title(),
            lists_title: self
                .album_view
                .as_ref()
                .map(|view| view.album.title.as_str()),
            lists_hint: self.album_view.as_ref().map(|view| {
                if view.loading {
                    "loading… · F favorite · Esc back"
                } else {
                    "F favorite · Esc back"
                }
            }),
            album_art: self.album.art.as_deref(),
            playlist_art: self.playlist_context().and(self.playlist.art.as_deref()),
            image_picker: self.image_picker.as_ref(),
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
            Err(mpsc::TryRecvError::Disconnected) => {
                if self.in_flight || self.send.is_some() {
                    self.disconnect_worker();
                    dirty = true;
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if !self.in_flight && self.send.is_some() {
            let work = self.jobs.pop_front().or_else(|| {
                (now >= self.next_poll
                    && self.probed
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
                let is_toggle = matches!(work.request, Request::Pause | Request::Resume);
                if self
                    .send
                    .as_ref()
                    .is_some_and(|send| send.send(work).is_ok())
                {
                    self.in_flight = true;
                    self.in_flight_toggle = is_toggle;
                } else {
                    self.next_poll = now + POLL;
                    self.disconnect_worker();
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

    pub(crate) fn is_quit(&self) -> bool {
        self.quit
    }

    pub(crate) fn is_ready(&self) -> bool {
        matches!(self.status, BackendStatus::Ready)
    }

    pub(crate) fn disable_daily_autoplay(&mut self) {
        self.daily_autoplay = false;
    }

    pub(crate) fn busy(&self) -> bool {
        self.in_flight || !self.jobs.is_empty()
    }

    pub(crate) fn select(&mut self, index: usize) {
        self.rail_focused = false;
        let row_tab = if self.tab == 0 { QUEUE } else { self.tab };
        self.selected[self.tab] = index.min(self.rows[row_tab].len().saturating_sub(1));
        self.update_art();
    }

    fn cancel_flow(&mut self) {
        self.flow = PlaybackFlow::Idle;
        self.flow_ticket = self.flow_ticket.wrapping_add(1);
    }

    fn enter_setup(&mut self, reason: String) {
        self.status = BackendStatus::Setup(reason);
        self.probed = false;
        self.desired_paused = None;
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
        self.cancel_flow();
        self.playlist_source = None;
        self.buffer = BufferState::Idle;
        self.progress = None;
        self.update_rows();
    }

    fn worker_stopped_message(&self) -> &'static str {
        if self.factory.is_some() {
            "Backend worker stopped — press r to restart or q to quit"
        } else {
            "Backend worker stopped (fatal) — press q to quit"
        }
    }

    fn disconnect_worker(&mut self) {
        self.in_flight = false;
        self.in_flight_toggle = false;
        self.desired_paused = None;
        self.send = None;
        self.jobs.clear();
        self.probed = false;
        if let Some(worker) = self.worker.take()
            && worker.is_finished()
        {
            let _ = worker.join();
        }
        let message = self.worker_stopped_message();
        self.status = BackendStatus::Error(message.into());
        self.message = Some(message.into());
    }

    fn restart_worker(&mut self) -> bool {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let Some(factory) = self.factory.as_mut() else {
            let message = self.worker_stopped_message();
            self.status = BackendStatus::Error(message.into());
            self.message = Some(message.into());
            return false;
        };
        let backend = match factory() {
            Ok(backend) => backend,
            Err(error) => {
                let message = format!("Backend restart failed: {error}");
                self.status = BackendStatus::Error(message.clone());
                self.message = Some(message);
                return false;
            }
        };
        match spawn_worker(backend) {
            Ok((send, recv, worker)) => {
                self.send = Some(send);
                self.recv = recv;
                self.worker = Some(worker);
                self.in_flight = false;
                self.in_flight_toggle = false;
                self.desired_paused = None;
                self.probed = false;
                self.status = BackendStatus::Checking;
                self.message = Some("Restarting backend worker…".into());
                true
            }
            Err(error) => {
                let message = format!("Backend restart failed: {error}");
                self.status = BackendStatus::Error(message.clone());
                self.message = Some(message);
                false
            }
        }
    }

    fn enqueue(&mut self, request: Request, generation: u64) -> bool {
        if self.send.is_none() {
            self.message = Some(self.worker_stopped_message().into());
            return false;
        }
        match &request {
            Request::FavoriteAlbum(album) => {
                self.jobs.retain(|job| {
                    !matches!(
                        &job.request,
                        Request::FavoriteAlbum(existing)
                            if (!album.id.is_empty() && existing.id == album.id)
                                || (album.id.is_empty()
                                    && existing.id.is_empty()
                                    && existing.title == album.title)
                    )
                });
            }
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
            | Request::AlbumTracks(_) => {
                let kind = std::mem::discriminant(&request);
                self.jobs
                    .retain(|job| std::mem::discriminant(&job.request) != kind);
            }
            _ => {}
        }
        if self.jobs.len() >= MAX_PENDING {
            self.message = Some("Backend busy. Try again shortly.".into());
            return false;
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
        true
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
        let generation = work.generation;
        if matches!(request, Pause | Resume) {
            self.in_flight_toggle = false;
        }
        if (matches!(request, Search(_)) && generation != self.generation)
            || (matches!(request, SearchPlaylist(_)) && generation != self.playlist_generation)
            || matches!(&request, Lyrics(id) if self.playback.track.as_ref().is_none_or(|track| track.like_id() != id))
        {
            return;
        }
        match (request, result) {
            (Probe, Ok(Reply::Status(status))) => {
                if let BackendStatus::Setup(reason) = status {
                    self.enter_setup(reason);
                } else {
                    self.status = status;
                    self.probed = true;
                    self.setup = false;
                    self.refresh_state();
                    self.enqueue(Queue, 0);
                    if matches!(self.tab, PLAYLISTS | ALBUMS) {
                        self.load_lists();
                    }
                    self.maybe_autoplay_daily();
                }
            }
            (State, Ok(Reply::State(state))) => self.update_playback(state, now),
            (Search(_), Ok(Reply::Tracks(tracks))) => {
                self.remember_tracks(&tracks);
                self.songs = tracks;
                self.notices[SEARCH] = self.songs.is_empty().then_some("No matching songs".into());
                self.update_rows();
            }
            (Queue, Ok(Reply::Tracks(tracks))) => {
                self.remember_tracks(&tracks);
                self.queue = tracks;
                self.notices[QUEUE] = None;
                self.update_rows();
            }
            (PlaylistTracks(_), Ok(Reply::Tracks(tracks))) => {
                self.remember_tracks(&tracks);
                if let PlaybackFlow::LoadingLikedTracks { playlist, ticket } = &self.flow
                    && generation == *ticket
                {
                    let playlist = playlist.clone();
                    self.begin_shuffle(playlist, tracks, now, generation);
                }
            }
            (AlbumTracks(_), Ok(Reply::Tracks(tracks))) => {
                self.remember_tracks(&tracks);
                let resolved_id = tracks
                    .iter()
                    .find(|track| !track.album_id.is_empty())
                    .map(|track| track.album_id.clone());
                let (album_id, resolved_cover) = if let Some(view) = self
                    .album_view
                    .as_ref()
                    .filter(|view| view.generation == generation)
                {
                    let mut album = view.album.clone();
                    if album.id.is_empty()
                        && let Some(id) = &resolved_id
                    {
                        album.id.clone_from(id);
                    }
                    let cover = self.resolve_album_cover(&album, Some(&tracks));
                    (album.id, cover)
                } else {
                    (String::new(), None)
                };
                if let Some(view) = self
                    .album_view
                    .as_mut()
                    .filter(|view| view.generation == generation)
                {
                    if view.album.id.is_empty()
                        && let Some(id) = resolved_id
                    {
                        view.album.id = id;
                    }
                    if non_empty_cover(view.album.cover.as_deref()).is_none()
                        && resolved_cover.is_some()
                    {
                        view.album.cover.clone_from(&resolved_cover);
                    }
                    view.tracks = tracks;
                    view.loading = false;
                    if !album_id.is_empty() && resolved_cover.is_some() {
                        for saved in &mut self.saved_albums {
                            if saved.id == album_id
                                && non_empty_cover(saved.cover.as_deref()).is_none()
                            {
                                saved.cover.clone_from(&resolved_cover);
                            }
                        }
                    }
                    self.message = None;
                    self.update_rows();
                }
            }
            (FavoriteAlbum(mut album), Ok(Reply::Ack)) => {
                if let Some(view) = self
                    .album_view
                    .as_ref()
                    .filter(|view| view.generation == generation)
                {
                    if album.id.is_empty() {
                        album.id.clone_from(&view.album.id);
                    }
                    if album.title.is_empty() {
                        album.title.clone_from(&view.album.title);
                    }
                    if non_empty_cover(album.cover.as_deref()).is_none() {
                        album.cover.clone_from(&view.album.cover);
                    }
                }
                if non_empty_cover(album.cover.as_deref()).is_none() {
                    album.cover = self.resolve_album_cover(&album, None);
                }
                if album.id.is_empty() {
                    self.message = Some("Album ID unresolved; refreshing saved albums".into());
                    self.enqueue(Request::SavedAlbums, 0);
                } else {
                    if !self.saved_albums.iter().any(|saved| saved.id == album.id) {
                        self.saved_albums.push(album);
                    }
                    self.message = Some("Album added to saved albums".into());
                    self.update_rows();
                }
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
                if let PlaybackFlow::LoadingDaily { auto, ticket } = self.flow
                    && generation == ticket
                {
                    if !self.daily.is_empty() {
                        let started = self.daily.clone();
                        self.flow = PlaybackFlow::StartingDaily {
                            auto,
                            tracks: started.clone(),
                            ticket,
                        };
                        self.enqueue(Request::StartDaily(started), ticket);
                    } else {
                        self.flow = PlaybackFlow::Idle;
                        if auto {
                            self.message = Some("Daily recommendations are empty".into());
                        }
                    }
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
                if let PlaybackFlow::LoadingLikedList { ticket } = self.flow
                    && generation == ticket
                {
                    if let Some(list) = self.favorites.first().cloned() {
                        self.flow = PlaybackFlow::LoadingLikedTracks {
                            playlist: list.clone(),
                            ticket,
                        };
                        self.enqueue(Request::PlaylistTracks(list), ticket);
                    } else {
                        self.flow = PlaybackFlow::Idle;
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
            (SavedAlbums, Ok(Reply::Albums(mut albums))) => {
                for album in &mut albums {
                    if non_empty_cover(album.cover.as_deref()).is_none() {
                        album.cover = self.resolve_album_cover(album, None);
                    }
                }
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
                self.set_playlist_source(None);
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (StartDaily(started), Ok(Reply::Ack)) => {
                if let PlaybackFlow::StartingDaily {
                    auto,
                    tracks,
                    ticket,
                } = &self.flow
                    && generation == *ticket
                {
                    let auto = *auto;
                    if auto {
                        let source = if !started.is_empty() {
                            &started
                        } else if !tracks.is_empty() {
                            tracks
                        } else {
                            &self.daily
                        };
                        let last = source
                            .iter()
                            .rev()
                            .find(|track| track.playable && !track.id.is_empty())
                            .cloned();
                        self.flow = PlaybackFlow::DailyChain {
                            last,
                            seen: false,
                            last_seen: false,
                            grace: Some(now + Duration::from_secs(6)),
                        };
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
                        self.flow = PlaybackFlow::Idle;
                        self.message = Some("Daily recommendations started sequentially".into());
                    }
                }
                self.last_played = None;
                self.set_playlist_source(None);
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (StartPlaylist(list), Ok(Reply::Ack)) => {
                if matches!(
                    self.flow,
                    PlaybackFlow::StartingPlaylist { ticket } if generation == ticket
                ) {
                    self.flow = PlaybackFlow::Idle;
                    self.set_playlist_source(Some(list));
                }
                self.message = Some("Playlist started in sequential mode".into());
                self.last_played = None;
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (Like(id, liked), Ok(Reply::Ack)) => {
                if self
                    .playback
                    .track
                    .as_ref()
                    .is_some_and(|track| track.like_id() == id)
                {
                    self.playback.liked = Some(liked);
                }
                self.message = Some(if liked {
                    "Added to liked songs".into()
                } else {
                    "Removed from liked songs".into()
                });
            }
            (StartAlbum(_), Ok(Reply::Ack)) => {
                self.message = Some("Album started in sequential mode".into());
                self.last_played = None;
                self.set_playlist_source(None);
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (PlayStandalone(_), Ok(Reply::Ack)) => {
                if let PlaybackFlow::Shuffle(session) = &mut self.flow
                    && session.ticket == generation
                {
                    session.grace = Some(now + Duration::from_secs(6));
                    let list = session.playlist.clone();
                    self.set_playlist_source(Some(list));
                } else {
                    self.set_playlist_source(None);
                }
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (Next(_) | Prev(_), Ok(Reply::Ack)) => {
                self.last_played = None;
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (Clear, Ok(Reply::Ack)) => {
                self.set_playlist_source(None);
                self.message = Some("Queue updated".into());
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (
                Add(_) | Remove(_) | Move(_, _) | AppendPlaylist(_) | AppendAlbum(_),
                Ok(Reply::Ack),
            ) => {
                self.message = Some("Queue updated".into());
                self.refresh_state();
                self.enqueue(Queue, 0);
            }
            (ToggleLike(_), Ok(Reply::Ack)) => {
                self.refresh_state();
                self.message = Some("Like updated".into());
            }
            (request, Err(error)) => self.failure(&request, generation, error, now),
            _ => self.message = Some("Unexpected backend reply".into()),
        }
    }

    fn failure(&mut self, request: &Request, generation: u64, error: Error, now: Instant) {
        if let Error::Setup(reason) = error {
            self.enter_setup(reason);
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
                    self.pause_for_buffer(now, "Network stall detected: paused for buffering");
                }
                self.status = BackendStatus::Error(text);
            }
            Request::Search(_) => self.notices[SEARCH] = Some(text),
            Request::Queue => self.notices[QUEUE] = Some(text),
            Request::Daily => {
                if matches!(
                    self.flow,
                    PlaybackFlow::LoadingDaily { ticket, .. } if generation == ticket
                ) {
                    self.flow = PlaybackFlow::Idle;
                }
                self.list_notice(0, Some(format!("Daily: {text}")));
            }
            Request::Favorites => {
                if matches!(
                    self.flow,
                    PlaybackFlow::LoadingLikedList { ticket } if generation == ticket
                ) {
                    self.flow = PlaybackFlow::Idle;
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
                if matches!(
                    self.flow,
                    PlaybackFlow::StartingDaily { ticket, .. } if generation == ticket
                ) {
                    self.flow = PlaybackFlow::Idle;
                }
                self.message = Some(format!("Daily: {text}"));
            }
            Request::StartPlaylist(_) => {
                if matches!(
                    self.flow,
                    PlaybackFlow::StartingPlaylist { ticket } if generation == ticket
                ) {
                    self.flow = PlaybackFlow::Idle;
                }
                self.message = Some(text);
            }
            Request::PlaylistTracks(_) => {
                if matches!(
                    self.flow,
                    PlaybackFlow::LoadingLikedTracks { ticket, .. } if generation == ticket
                ) {
                    self.flow = PlaybackFlow::Idle;
                }
                self.message = Some(format!("Liked playlist: {text}"));
            }
            Request::PlayStandalone(_) => {
                if matches!(
                    &self.flow,
                    PlaybackFlow::Shuffle(session) if session.ticket == generation
                ) {
                    self.flow = PlaybackFlow::Idle;
                    if self.playback.track.is_none() {
                        self.set_playlist_source(None);
                    }
                }
                self.message = Some(text);
            }
            Request::AlbumTracks(_) => {
                if let Some(view) = self
                    .album_view
                    .as_mut()
                    .filter(|view| view.generation == generation)
                {
                    view.loading = false;
                    self.update_rows();
                    self.message = Some(format!("Album: {text}"));
                }
            }
            Request::FavoriteAlbum(_) => {
                self.message = Some(format!("Favorite album: {text}"));
            }
            Request::Like(id, liked) => {
                if self
                    .playback
                    .track
                    .as_ref()
                    .is_some_and(|track| track.like_id() == id)
                {
                    self.playback.liked = Some(!liked);
                }
                self.message = Some(format!("Like: {text}"));
            }
            Request::Pause | Request::Resume => {
                if !self.has_pending_toggle() {
                    self.desired_paused = None;
                }
                self.message = Some(text);
            }
            Request::Move(from, to) => {
                if self.selected[QUEUE] == *to {
                    self.selected[QUEUE] = (*from).min(self.queue.len().saturating_sub(1));
                }
                self.message = Some(text);
            }
            Request::Lyrics(_) => self.message = Some(format!("Lyrics: {text}")),
            _ => self.message = Some(text),
        }
    }

    fn list_notice(&mut self, index: usize, notice: Option<String>) {
        self.list_errors[index] = notice;
        let tab = if index == 3 { ALBUMS } else { PLAYLISTS };
        let slots: &[usize] = if tab == ALBUMS { &[3] } else { &[0, 1, 2, 4] };
        let line = slots
            .iter()
            .filter_map(|slot| self.list_errors[*slot].as_deref())
            .collect::<Vec<_>>()
            .join(" · ");
        self.notices[tab] = (!line.is_empty()).then_some(line);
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
                if track.original_id.is_empty() {
                    track.original_id.clone_from(&known.original_id);
                }
                if track.artist.is_empty() {
                    track.artist.clone_from(&known.artist);
                }
                if track.album.is_empty() {
                    track.album.clone_from(&known.album);
                }
                if track.album_id.is_empty() {
                    track.album_id.clone_from(&known.album_id);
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
            self.cancel_buffering();
            self.progress = None;
            self.lyrics.clear();
            self.jobs
                .retain(|job| !matches!(job.request, Request::Lyrics(_)));
            if let Some(track) = playback
                .track
                .as_ref()
                .filter(|track| !track.like_id().is_empty())
            {
                self.enqueue(Request::Lyrics(track.like_id().to_owned()), 0);
            }
        }
        if changed_track || self.playback.queue_len != playback.queue_len {
            self.enqueue(Request::Queue, 0);
        }
        if self.probed
            && matches!(
                self.status,
                BackendStatus::Error(_) | BackendStatus::Checking
            )
        {
            self.status = BackendStatus::Ready;
        }
        if !self.has_pending_toggle() {
            self.desired_paused = None;
        }
        self.playback = playback;
        self.sampled = now;
        self.observe_progress(now);
        self.update_daily_chain(now);
        self.update_shuffle_session(now);
        self.update_rows();
    }

    fn update_daily_chain(&mut self, now: Instant) {
        let PlaybackFlow::DailyChain {
            last,
            seen,
            last_seen,
            grace,
        } = &mut self.flow
        else {
            return;
        };
        let Some(track) = self.playback.track.as_ref() else {
            if *last_seen || (*seen && self.playback.queue_len == Some(0)) {
                self.finish_daily_chain();
            } else if grace.is_some_and(|until| now >= until) {
                self.flow = PlaybackFlow::Idle;
            }
            return;
        };
        let is_daily = self.daily.iter().any(|daily| same_track(daily, track));
        if is_daily {
            *seen = true;
            *grace = None;
            if last.as_ref().is_some_and(|last| same_track(last, track)) {
                *last_seen = true;
            }
        } else if !*seen && grace.is_some_and(|until| now < until) {
            return;
        } else {
            self.flow = PlaybackFlow::Idle;
            return;
        }
        let last_playing = *last_seen && last.as_ref().is_some_and(|last| same_track(last, track));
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
        self.message = Some("Daily finished. Starting liked playlist in shuffle mode.".into());
        self.play_liked();
    }

    fn playlist_len(&self) -> usize {
        self.daily.len() + self.favorites.len() + self.saved_playlists.len() + self.playlists.len()
    }

    fn playlist_entry(&self, index: usize) -> Option<ListEntry> {
        let mut start = 0;
        for (len, entry) in [
            (self.daily.len(), ListEntry::Daily as fn(usize) -> _),
            (self.favorites.len(), ListEntry::Favorite),
            (self.saved_playlists.len(), ListEntry::SavedPlaylist),
            (self.playlists.len(), ListEntry::SearchPlaylist),
        ] {
            if index < start + len {
                return Some(entry(index - start));
            }
            start += len;
        }
        None
    }

    fn set_playlist_source(&mut self, playlist: Option<Playlist>) {
        if self.playlist_source != playlist {
            self.playlist_source = playlist;
            self.update_rows();
        }
    }

    fn active_playing_playlist(&self) -> Option<&Playlist> {
        self.playback.track.as_ref()?;
        self.playlist_source.as_ref()
    }

    fn active_playlist_id(&self) -> Option<&str> {
        self.active_playing_playlist()
            .map(|list| list.id.as_str())
            .filter(|id| !id.is_empty())
    }

    fn playlist_context(&self) -> Option<&Playlist> {
        if self.tab == PLAYLISTS {
            return self
                .playlist_entry(self.selected[PLAYLISTS])
                .and_then(|entry| match entry {
                    ListEntry::Favorite(index) => self.favorites.get(index),
                    ListEntry::SavedPlaylist(index) => self.saved_playlists.get(index),
                    ListEntry::SearchPlaylist(index) => self.playlists.get(index),
                    ListEntry::Daily(_) => self.active_playing_playlist(),
                })
                .or_else(|| self.active_playing_playlist());
        }
        if matches!(self.tab, 0..=2) {
            return self.active_playing_playlist();
        }
        None
    }

    fn resolve_track_cover(&self, track: &Track) -> Option<String> {
        non_empty_cover(track.cover.as_deref())
            .map(str::to_owned)
            .or_else(|| {
                self.known_songs
                    .get(&track.id)
                    .and_then(|known| non_empty_cover(known.cover.as_deref()))
                    .map(str::to_owned)
            })
            .or_else(|| {
                if track.album_id.is_empty() {
                    return None;
                }
                self.album_view
                    .as_ref()
                    .filter(|view| view.album.id == track.album_id)
                    .and_then(|view| non_empty_cover(view.album.cover.as_deref()))
                    .or_else(|| {
                        self.saved_albums
                            .iter()
                            .find(|album| album.id == track.album_id)
                            .and_then(|album| non_empty_cover(album.cover.as_deref()))
                    })
                    .or_else(|| {
                        self.known_songs
                            .values()
                            .filter(|known| known.album_id == track.album_id)
                            .find_map(|known| non_empty_cover(known.cover.as_deref()))
                    })
                    .map(str::to_owned)
            })
    }

    fn resolve_album_cover(&self, album: &Album, tracks: Option<&[Track]>) -> Option<String> {
        if let Some(cover) = non_empty_cover(album.cover.as_deref()) {
            return Some(cover.to_owned());
        }
        if let Some(tracks) = tracks
            && let Some(cover) = tracks.iter().find_map(|track| {
                non_empty_cover(track.cover.as_deref()).or_else(|| {
                    self.known_songs
                        .get(&track.id)
                        .and_then(|known| non_empty_cover(known.cover.as_deref()))
                })
            })
        {
            return Some(cover.to_owned());
        }
        if !album.id.is_empty() {
            return self
                .saved_albums
                .iter()
                .find(|saved| saved.id == album.id)
                .and_then(|saved| non_empty_cover(saved.cover.as_deref()))
                .or_else(|| {
                    self.known_songs
                        .values()
                        .filter(|known| known.album_id == album.id)
                        .find_map(|known| non_empty_cover(known.cover.as_deref()))
                })
                .map(str::to_owned);
        }
        if !album.title.is_empty() {
            return self
                .saved_albums
                .iter()
                .find(|saved| {
                    saved.title.eq_ignore_ascii_case(&album.title)
                        && (album.artist.is_empty()
                            || saved.artist.eq_ignore_ascii_case(&album.artist))
                })
                .and_then(|saved| non_empty_cover(saved.cover.as_deref()))
                .map(str::to_owned);
        }
        None
    }

    fn album_title(&self) -> Option<&str> {
        if self.tab == ALBUMS {
            self.album_view
                .as_ref()
                .map(|view| view.album.title.as_str())
                .or_else(|| {
                    self.saved_albums
                        .get(self.selected[ALBUMS])
                        .map(|album| album.title.as_str())
                })
                .or(Some("Albums"))
        } else {
            self.playback
                .track
                .as_ref()
                .map(|track| track.title.as_str())
        }
    }

    fn album_cover(&self) -> Option<String> {
        if self.tab == ALBUMS {
            if let Some(view) = self.album_view.as_ref() {
                return self.resolve_album_cover(&view.album, Some(&view.tracks));
            }
            return self
                .saved_albums
                .get(self.selected[ALBUMS])
                .and_then(|album| self.resolve_album_cover(album, None));
        }
        self.playback
            .track
            .as_ref()
            .and_then(|track| self.resolve_track_cover(track))
    }

    fn update_art(&mut self) {
        let album_url = self.album_cover();
        self.album.select(album_url.as_deref());
        let playlist_url = self
            .playlist_context()
            .and_then(|list| non_empty_cover(list.cover.as_deref()))
            .map(str::to_owned);
        self.playlist.select(playlist_url.as_deref());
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
        let active_playlist = self.active_playlist_id().map(str::to_owned);
        let mark_playlist = |list: &Playlist, kind: &str| {
            let mut row = playlist_row(list, kind);
            row.current =
                !list.id.is_empty() && active_playlist.as_deref() == Some(list.id.as_str());
            row
        };
        let mut playlist_rows = Vec::with_capacity(self.playlist_len());
        for index in 0..self.playlist_len() {
            let row = match self.playlist_entry(index) {
                Some(ListEntry::Daily(index)) => self.daily.get(index).map(|track| {
                    let mut row = song_row(track);
                    row.current = self
                        .playback
                        .track
                        .as_ref()
                        .is_some_and(|current| same_track(track, current));
                    row
                }),
                Some(ListEntry::Favorite(index)) => self
                    .favorites
                    .get(index)
                    .map(|list| mark_playlist(list, "Liked playlist · random")),
                Some(ListEntry::SavedPlaylist(index)) => self
                    .saved_playlists
                    .get(index)
                    .map(|list| mark_playlist(list, "Saved playlist · sequential")),
                Some(ListEntry::SearchPlaylist(index)) => self
                    .playlists
                    .get(index)
                    .map(|list| mark_playlist(list, "Playlist · sequential")),
                None => None,
            };
            if let Some(row) = row {
                playlist_rows.push(row);
            }
        }
        self.rows[PLAYLISTS] = playlist_rows;
        self.rows[ALBUMS] = if let Some(view) = self.album_view.as_ref() {
            view.tracks.iter().map(song_row).collect()
        } else {
            self.saved_albums.iter().map(album_row).collect()
        };
        self.selected[0] = self.selected[0].min(self.rows[QUEUE].len().saturating_sub(1));
        for index in [SEARCH, QUEUE, PLAYLISTS, ALBUMS] {
            self.selected[index] =
                self.selected[index].min(self.rows[index].len().saturating_sub(1));
        }
        self.update_art();
    }

    fn maybe_autoplay_daily(&mut self) {
        if !self.daily_autoplay
            || self.daily_autoplay_done
            || !self.daily_gate.should_play()
            || !matches!(self.status, BackendStatus::Ready)
        {
            return;
        }
        self.daily_autoplay_done = true;
        self.flow_ticket = self.flow_ticket.wrapping_add(1);
        let ticket = self.flow_ticket;
        self.flow = PlaybackFlow::LoadingDaily { auto: true, ticket };
        self.enqueue(Request::Daily, ticket);
    }

    fn play_daily(&mut self) {
        self.cancel_buffering();
        self.progress = None;
        self.flow_ticket = self.flow_ticket.wrapping_add(1);
        let ticket = self.flow_ticket;
        if self.daily.is_empty() {
            self.flow = PlaybackFlow::LoadingDaily {
                auto: false,
                ticket,
            };
            self.enqueue(Request::Daily, ticket);
        } else {
            let tracks = self.daily.clone();
            self.flow = PlaybackFlow::StartingDaily {
                auto: false,
                tracks: tracks.clone(),
                ticket,
            };
            self.enqueue(Request::StartDaily(tracks), ticket);
        }
    }

    fn play_liked(&mut self) {
        if let Some(list) = self.favorites.first().cloned() {
            self.start_liked_playlist(list);
        } else {
            self.cancel_buffering();
            self.progress = None;
            self.flow_ticket = self.flow_ticket.wrapping_add(1);
            let ticket = self.flow_ticket;
            self.flow = PlaybackFlow::LoadingLikedList { ticket };
            self.enqueue(Request::Favorites, ticket);
        }
    }

    fn start_liked_playlist(&mut self, list: Playlist) {
        self.cancel_buffering();
        self.progress = None;
        self.flow_ticket = self.flow_ticket.wrapping_add(1);
        let ticket = self.flow_ticket;
        self.flow = PlaybackFlow::LoadingLikedTracks {
            playlist: list.clone(),
            ticket,
        };
        self.enqueue(Request::PlaylistTracks(list), ticket);
    }

    fn start_playlist(&mut self, list: Playlist) {
        self.cancel_buffering();
        self.progress = None;
        self.cancel_flow();
        let ticket = self.flow_ticket;
        self.flow = PlaybackFlow::StartingPlaylist { ticket };
        self.enqueue(Request::StartPlaylist(list), ticket);
    }

    fn append_or_start_playlist(&mut self, list: Playlist, append: bool) {
        if append {
            self.message = Some(format!("Appending playlist: {}", list.title));
            self.enqueue(Request::AppendPlaylist(list), 0);
        } else if list.id == "liked" {
            self.start_liked_playlist(list);
        } else {
            self.start_playlist(list);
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
        let cover = self.resolve_track_cover(&track);
        let album = Album {
            id: track.album_id.clone(),
            title: track.album.clone(),
            artist: track.artist.clone(),
            cover,
        };
        self.open_album(album);
    }

    fn open_album(&mut self, mut album: Album) {
        if non_empty_cover(album.cover.as_deref()).is_none() {
            album.cover = self.resolve_album_cover(&album, None);
        }
        self.album_generation = self.album_generation.wrapping_add(1);
        let generation = self.album_generation;
        self.album_view = Some(AlbumView {
            album: album.clone(),
            tracks: Vec::new(),
            loading: true,
            generation,
        });
        self.selected[ALBUMS] = 0;
        self.switch_tab(ALBUMS);
        self.update_rows();
        self.message = Some(format!("Loading album: {}", album.title));
        self.enqueue(Request::AlbumTracks(album), generation);
    }

    fn close_album_view(&mut self) {
        if self.album_view.take().is_some() {
            self.selected[ALBUMS] = 0;
            if !self.lists_opened {
                self.load_lists();
            } else {
                self.update_rows();
                self.update_art();
            }
        }
    }

    fn toggle_like(&mut self) {
        let Some(track) = self.playback.track.clone() else {
            self.message = Some("Nothing is playing".into());
            return;
        };
        if track.like_id().is_empty() {
            self.message = Some("Current track has no ID".into());
            return;
        }
        let liked = !self.playback.liked.unwrap_or(false);
        self.playback.liked = Some(liked);
        self.message = Some(if liked {
            "Adding to liked songs…".into()
        } else {
            "Removing from liked songs…".into()
        });
        self.enqueue(Request::Like(track.like_id().to_owned(), liked), 0);
    }

    fn begin_shuffle(&mut self, playlist: Playlist, tracks: Vec<Track>, now: Instant, ticket: u64) {
        let tracks = tracks
            .into_iter()
            .filter(|track| track.playable && !track.id.is_empty())
            .collect::<Vec<_>>();
        if tracks.is_empty() {
            self.flow = PlaybackFlow::Idle;
            self.message = Some("Liked playlist has no playable tracks".into());
            return;
        }
        self.flow = PlaybackFlow::Shuffle(ShuffleSession {
            playlist,
            tracks,
            expected: None,
            last_index: None,
            seen: false,
            grace: None,
            ticket,
        });
        self.message = Some("Liked playlist started in shuffle mode".into());
        self.next_shuffle_track(now);
    }

    fn next_shuffle_track(&mut self, now: Instant) {
        let PlaybackFlow::Shuffle(session) = &mut self.flow else {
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
        let ticket = session.ticket;
        self.enqueue(Request::PlayStandalone(track), ticket);
    }

    fn update_shuffle_session(&mut self, now: Instant) {
        let PlaybackFlow::Shuffle(session) = &mut self.flow else {
            return;
        };
        let expected = session.expected.clone();
        let seen = session.seen;
        let grace = session.grace;
        let Some(track) = self.playback.track.clone() else {
            if seen {
                self.next_shuffle_track(now);
            } else if grace.is_some_and(|until| now >= until) {
                self.flow = PlaybackFlow::Idle;
            }
            return;
        };
        let matches = expected
            .as_ref()
            .is_some_and(|expected| same_track(expected, &track));
        if matches {
            session.seen = true;
            session.grace = None;
            if !self.playback.playing
                && track.duration > 0.0
                && self.playback.position >= (track.duration - 0.75).max(0.0)
            {
                self.next_shuffle_track(now);
            }
        } else if seen || grace.is_none_or(|until| now >= until) {
            self.flow = PlaybackFlow::Idle;
        }
    }

    fn load_lists(&mut self) {
        self.lists_opened = true;
        self.enqueue(Request::Daily, self.flow_ticket);
        self.enqueue(Request::Favorites, self.flow_ticket);
        self.enqueue(Request::SavedPlaylists, 0);
        self.enqueue(Request::SavedAlbums, 0);
    }

    fn switch_tab(&mut self, tab: usize) {
        self.tab = tab;
        self.rail = tab;
        self.rail_focused = false;
        if tab == HELP && self.help_offset != 0 {
            self.help_offset = self.help_offset.min(self.help_max_offset());
        }
        if tab == QUEUE {
            self.enqueue(Request::Queue, 0);
        }
        if matches!(tab, PLAYLISTS | ALBUMS) && !self.lists_opened {
            self.load_lists();
        }
        self.update_rows();
    }

    fn help_max_offset(&self) -> usize {
        let (width, height) = self.viewport;
        ui::help_max_offset(self.input.help(), height, width)
    }

    fn move_selection(&mut self, offset: i32) {
        if self.rail_focused {
            self.rail = shifted(self.rail, offset, TAB_COUNT);
        } else if self.tab == HELP {
            self.help_offset = self
                .help_offset
                .saturating_add_signed(offset as isize)
                .min(self.help_max_offset());
        } else {
            let index = self.tab;
            let row_tab = if index == 0 { QUEUE } else { index };
            self.selected[index] = shifted(self.selected[index], offset, self.rows[row_tab].len());
            self.update_art();
        }
    }

    pub(crate) fn action(&mut self, action: Action) {
        if matches!(self.status, BackendStatus::Setup(_)) {
            let allowed = match &action {
                Action::None
                | Action::Quit
                | Action::Tab(_)
                | Action::Cycle(_)
                | Action::FocusRail
                | Action::FocusMain
                | Action::Move(_)
                | Action::First
                | Action::Last
                | Action::HalfPage(_)
                | Action::Refresh
                | Action::Back => true,
                Action::Enter => self.rail_focused,
                Action::Command(cmd) => {
                    let verb = cmd
                        .trim()
                        .split_once(char::is_whitespace)
                        .map_or(cmd.trim(), |(v, _)| v);
                    matches!(verb, "" | "q" | "tab" | "login" | "setup" | "refresh")
                }
                _ => false,
            };
            if !allowed {
                self.message = Some("Complete setup first, then press r to retry".into());
                return;
            }
        }
        if matches!(
            action,
            Action::Toggle
                | Action::Next(_)
                | Action::Prev(_)
                | Action::AdjustSeek(_)
                | Action::Enter
        ) {
            self.cancel_buffering();
        }
        if action != Action::None {
            self.message = None;
        }
        match action {
            Action::None => {}
            Action::Quit => self.quit = true,
            Action::Tab(tab) if tab < TAB_COUNT => self.switch_tab(tab),
            Action::Tab(_) => {}
            Action::Cycle(delta) => self.switch_tab(
                (self.tab as i32 + delta.rem_euclid(TAB_COUNT as i32)).rem_euclid(TAB_COUNT as i32)
                    as usize,
            ),
            Action::FocusRail => {
                self.rail_focused = true;
                self.rail = self.tab;
            }
            Action::FocusMain => self.rail_focused = false,
            Action::Move(delta) => self.move_selection(delta),
            Action::First => self.move_selection(i32::MIN),
            Action::Last => self.move_selection(i32::MAX),
            Action::Goto(index) => self.goto_row(index),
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
            Action::Search(query) => self.jump(query),
            Action::Command(command) => self.command(&command),
            Action::Toggle => self.toggle_playback(),
            Action::Next(_) if matches!(self.flow, PlaybackFlow::Shuffle(_)) => {
                self.desired_paused = None;
                self.progress = None;
                self.next_shuffle_track(Instant::now());
            }
            Action::Next(count) => {
                self.desired_paused = None;
                self.progress = None;
                self.enqueue(Request::Next(count.max(1) as u32), 0);
            }
            Action::Prev(count) => {
                self.desired_paused = None;
                self.progress = None;
                self.enqueue(Request::Prev(count.max(1) as u32), 0);
            }
            Action::AdjustVolume(delta) => self.adjust_volume(delta),
            Action::AdjustSeek(delta) => {
                self.seek(self.position(Instant::now()) + f64::from(delta))
            }
            Action::Add => self.play_selection(true),
            Action::Clear => {
                self.desired_paused = None;
                self.cancel_buffering();
                self.progress = None;
                self.cancel_flow();
                self.set_playlist_source(None);
                self.enqueue(Request::Clear, 0);
            }
            Action::Refresh => self.refresh(),
            Action::Favorites if self.tab == PLAYLISTS => {
                self.enqueue(Request::Favorites, self.flow_ticket);
            }
            Action::Daily if self.tab == PLAYLISTS => {
                self.enqueue(Request::Daily, self.flow_ticket);
            }
            Action::Favorites | Action::Daily => {}
            Action::Album if self.tab == ALBUMS && self.album_view.is_none() => {
                if let Some(album) = self.saved_albums.get(self.selected[ALBUMS]).cloned() {
                    self.open_album(album);
                } else {
                    self.open_current_album();
                }
            }
            Action::Album => self.open_selected_album(),
            Action::Favorite => self.favorite_selected_album(),
            Action::Like => self.like_selected(),
            Action::Current => self.jump_current(),
            Action::NextMatch => self.repeat_jump(1),
            Action::PrevMatch => self.repeat_jump(-1),
            Action::Remove => self.remove_queue_selection(),
            Action::ShiftQueue(delta) => self.shift_queue_selection(delta),
            Action::Back => {
                if self.setup {
                    self.setup = false;
                } else {
                    self.close_album_view();
                }
            }
        }
    }

    fn play_selection(&mut self, append: bool) {
        let index = self.selected[self.tab];
        if self.tab == ALBUMS
            && let Some(view) = self.album_view.as_ref()
        {
            if let Some(track) = view.tracks.get(index).cloned() {
                self.start_track(track, append);
            } else if append {
                self.message = Some("Select a song to append to the queue".into());
            }
            return;
        }
        if self.tab == ALBUMS
            && let Some(album) = self.saved_albums.get(index).cloned()
        {
            if append {
                self.message = Some(format!("Appending album: {}", album.title));
                self.enqueue(Request::AppendAlbum(album), 0);
                return;
            }
            self.cancel_buffering();
            self.progress = None;
            self.cancel_flow();
            self.enqueue(Request::StartAlbum(album), 0);
            return;
        }
        if self.tab == PLAYLISTS
            && let Some(entry) = self.playlist_entry(index)
        {
            match entry {
                ListEntry::Daily(index) => {
                    if let Some(track) = self.daily.get(index).cloned() {
                        self.start_track(track, append);
                    }
                }
                ListEntry::Favorite(index) => {
                    if let Some(list) = self.favorites.get(index).cloned() {
                        self.append_or_start_playlist(list, append);
                    }
                }
                ListEntry::SavedPlaylist(index) => {
                    if let Some(list) = self.saved_playlists.get(index).cloned() {
                        self.append_or_start_playlist(list, append);
                    }
                }
                ListEntry::SearchPlaylist(index) => {
                    if let Some(list) = self.playlists.get(index).cloned() {
                        self.append_or_start_playlist(list, append);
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
            if !append {
                self.desired_paused = None;
                self.progress = None;
                self.cancel_flow();
            }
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

    fn has_pending_toggle(&self) -> bool {
        self.in_flight_toggle
            || self
                .jobs
                .iter()
                .any(|job| matches!(job.request, Request::Pause | Request::Resume))
    }

    fn toggle_playback(&mut self) {
        let currently_paused = self.desired_paused.unwrap_or(!self.playback.playing);
        self.set_paused(!currently_paused);
    }

    fn set_paused(&mut self, paused: bool) {
        self.jobs
            .retain(|job| !matches!(job.request, Request::Pause | Request::Resume));
        let request = if paused {
            Request::Pause
        } else {
            Request::Resume
        };
        self.enqueue(request, 0);
        if self
            .jobs
            .iter()
            .any(|job| matches!(job.request, Request::Pause | Request::Resume))
        {
            self.desired_paused = Some(paused);
        }
    }

    fn volume(&mut self, value: i32) {
        self.enqueue(Request::Volume(value.clamp(0, 100) as u8), 0);
    }

    fn adjust_volume(&mut self, delta: i32) {
        let previous = self.jobs.back().and_then(|job| match job.request {
            Request::Volume(value) => Some(value),
            _ => None,
        });
        if previous.is_some() {
            self.jobs.pop_back();
        }
        self.volume(i32::from(previous.unwrap_or(self.playback.volume)).saturating_add(delta));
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
            self.progress = None;
            self.enqueue(Request::Seek(seconds), 0);
        } else {
            self.message = Some("Seek needs seconds".into());
        }
    }

    fn jump(&mut self, query: String) {
        let query = query.trim();
        if query.is_empty() {
            return;
        }
        if self.tab == SEARCH {
            self.search(query.into(), false);
            return;
        }
        if self.tab == 0 {
            let needle = query.to_lowercase();
            if let Some(line) = self
                .lyrics
                .iter()
                .find(|line| line.text.to_lowercase().contains(&needle))
            {
                let at = line.at;
                let text = line.text.clone();
                self.seek(at);
                self.last_jump = Some(needle);
                self.message = Some(format!("Jump lyric: {text}"));
            } else {
                self.message = Some(format!("No lyric match: {query}"));
            }
            return;
        }
        let tab = match self.tab {
            QUEUE | PLAYLISTS | ALBUMS => self.tab,
            _ => {
                self.message = Some("Jump needs a list view".into());
                return;
            }
        };
        let needle = query.to_lowercase();
        let found = self.rows[tab].iter().position(|row| {
            row.title.to_lowercase().contains(&needle)
                || row.detail.to_lowercase().contains(&needle)
        });
        if let Some(index) = found {
            let title = self.rows[tab][index].title.clone();
            self.switch_tab(tab);
            self.selected[tab] = index;
            self.last_jump = Some(needle);
            self.update_art();
            self.message = Some(format!("Jump: {title}"));
        } else {
            self.message = Some(format!("No match: {query}"));
        }
    }

    fn repeat_jump(&mut self, direction: i32) {
        let Some(needle) = self.last_jump.clone() else {
            self.message = Some("No previous jump: use / first".into());
            return;
        };
        if self.tab == 0 {
            let position = self.position(Instant::now());
            let found = if direction > 0 {
                self.lyrics
                    .iter()
                    .find(|line| line.at > position && line.text.to_lowercase().contains(&needle))
                    .map(|line| line.at)
            } else {
                self.lyrics
                    .iter()
                    .rev()
                    .find(|line| line.at < position && line.text.to_lowercase().contains(&needle))
                    .map(|line| line.at)
            };
            if let Some(at) = found {
                self.seek(at);
                self.message = Some(format!("Jump lyric {direction:+}: {needle}"));
            } else {
                self.message = Some(format!("No more lyric matches: {needle}"));
            }
            return;
        }
        let tab = match self.tab {
            QUEUE | PLAYLISTS | ALBUMS => self.tab,
            _ => {
                self.message = Some("Jump needs a list view".into());
                return;
            }
        };
        let matches: Vec<usize> = self.rows[tab]
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                row.title.to_lowercase().contains(&needle)
                    || row.detail.to_lowercase().contains(&needle)
            })
            .map(|(index, _)| index)
            .collect();
        if matches.is_empty() {
            self.message = Some(format!("No match: {needle}"));
            return;
        }
        let current = self.selected[tab].min(self.rows[tab].len().saturating_sub(1));
        let index = if direction > 0 {
            matches
                .iter()
                .copied()
                .find(|index| *index > current)
                .unwrap_or(matches[0])
        } else {
            matches
                .iter()
                .copied()
                .rev()
                .find(|index| *index < current)
                .unwrap_or_else(|| matches[matches.len() - 1])
        };
        self.selected[tab] = index;
        self.update_art();
        self.message = Some(format!("Jump: {}", self.rows[tab][index].title));
    }

    fn goto_row(&mut self, index: usize) {
        if self.rail_focused {
            self.rail = index.min(TAB_COUNT - 1);
            return;
        }
        if self.tab == HELP {
            self.help_offset = index.min(self.help_max_offset());
            return;
        }
        let row_tab = if self.tab == 0 { QUEUE } else { self.tab };
        let last = self.rows[row_tab].len().saturating_sub(1);
        self.selected[self.tab] = index.min(last);
        self.update_art();
    }

    fn jump_current(&mut self) {
        let row_tab = if self.tab == 0 { QUEUE } else { self.tab };
        let Some(index) = self.rows[row_tab].iter().position(|row| row.current) else {
            self.message = Some("No playing row on this tab".into());
            return;
        };
        if self.tab == 0 {
            self.switch_tab(QUEUE);
        }
        self.selected[row_tab] = index.min(self.rows[row_tab].len().saturating_sub(1));
        self.update_art();
        self.message = Some("Jumped to playing row".into());
    }

    fn selected_track(&self) -> Option<&Track> {
        let index = self.selected[self.tab];
        match self.tab {
            SEARCH => self.songs.get(index),
            QUEUE => self.queue.get(index),
            ALBUMS => self
                .album_view
                .as_ref()
                .and_then(|view| view.tracks.get(index)),
            PLAYLISTS => match self.playlist_entry(index) {
                Some(ListEntry::Daily(index)) => self.daily.get(index),
                _ => None,
            },
            _ => None,
        }
    }

    fn open_selected_album(&mut self) {
        if self.tab == ALBUMS
            && self.album_view.is_none()
            && let Some(album) = self.saved_albums.get(self.selected[ALBUMS]).cloned()
        {
            self.open_album(album);
            return;
        }
        let Some(track) = self.selected_track().cloned() else {
            self.open_current_album();
            return;
        };
        if track.album_id.is_empty() && track.album.is_empty() {
            self.open_current_album();
            return;
        }
        self.open_album(Album {
            id: track.album_id,
            title: track.album,
            artist: track.artist,
            cover: track.cover,
        });
    }

    fn like_selected(&mut self) {
        let track = self.selected_track().cloned();
        if let Some(track) = track {
            if self
                .playback
                .track
                .as_ref()
                .is_some_and(|current| current.like_id() == track.like_id())
            {
                self.toggle_like();
                return;
            }
            if track.like_id().is_empty() {
                self.message = Some("Selected track has no ID".into());
                return;
            }
            self.message = Some(format!("Toggling like: {}", track.title));
            self.enqueue(Request::ToggleLike(track.like_id().to_owned()), 0);
            return;
        }
        self.toggle_like();
    }

    fn favorite_selected_album(&mut self) {
        if let Some(view) = self.album_view.as_ref() {
            let album = view.album.clone();
            let generation = view.generation;
            self.enqueue(Request::FavoriteAlbum(album), generation);
            self.message = Some("Saving album…".into());
            return;
        }
        if self.tab == ALBUMS
            && let Some(album) = self.saved_albums.get(self.selected[ALBUMS]).cloned()
        {
            self.enqueue(Request::FavoriteAlbum(album), 0);
            self.message = Some("Saving album…".into());
            return;
        }
        self.message = Some("Open an album first: A".into());
    }

    fn remove_queue_selection(&mut self) {
        if self.tab != QUEUE {
            self.message = Some("Queue remove is only available on the queue".into());
            return;
        }
        if self.queue.is_empty() {
            self.message = Some("Queue is empty".into());
            return;
        }
        let index = self.selected[QUEUE].min(self.queue.len() - 1);
        if self.enqueue(Request::Remove(index), 0) {
            self.message = Some(format!("Removing queue item {}", index + 1));
        }
    }

    fn shift_queue_selection(&mut self, delta: i32) {
        if self.tab != QUEUE {
            self.message = Some("Queue move is only available on the queue".into());
            return;
        }
        if self.queue.is_empty() || delta == 0 {
            return;
        }
        let from = self.selected[QUEUE].min(self.queue.len() - 1);
        let to = from
            .saturating_add_signed(delta as isize)
            .min(self.queue.len() - 1);
        if from == to {
            return;
        }
        if self.enqueue(Request::Move(from, to), 0) {
            self.selected[QUEUE] = to;
            self.message = Some(format!("Moved queue item {} → {}", from + 1, to + 1));
        }
    }

    fn search(&mut self, query: String, playlist: bool) {
        let query = query.trim();
        if query.is_empty() {
            return;
        }
        self.switch_tab(if playlist { PLAYLISTS } else { SEARCH });
        self.selected[self.tab] = 0;
        if playlist {
            self.album_view = None;
            self.playlist_query = query.into();
            self.playlist_generation = self.playlist_generation.wrapping_add(1);
            self.playlists.clear();
            self.list_notice(4, None);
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
        if self.send.is_none() && !self.restart_worker() {
            return;
        }
        if !self.probed
            || matches!(
                self.status,
                BackendStatus::Setup(_) | BackendStatus::Checking
            )
        {
            self.enqueue(Request::Probe, 0);
            return;
        }
        self.setup = false;
        self.refresh_state();
        match self.tab {
            0 | QUEUE => {
                self.enqueue(Request::Queue, 0);
            }
            SEARCH if !self.query.is_empty() => self.search(self.query.clone(), false),
            PLAYLISTS => {
                self.load_lists();
                if !self.playlist_query.is_empty() {
                    self.playlist_generation = self.playlist_generation.wrapping_add(1);
                    self.list_notice(4, None);
                    self.enqueue(
                        Request::SearchPlaylist(self.playlist_query.clone()),
                        self.playlist_generation,
                    );
                }
            }
            ALBUMS => {
                if let Some(view) = self.album_view.as_mut() {
                    view.loading = true;
                    let album = view.album.clone();
                    let generation = view.generation;
                    self.enqueue(Request::AlbumTracks(album), generation);
                } else {
                    self.enqueue(Request::SavedAlbums, 0);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn command(&mut self, line: &str) {
        let line = line.trim();
        let (verb, arg) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let arg = arg.trim();
        match verb {
            "" => {}
            "q" | "quit" | "qa" | "qall" => self.quit = true,
            "tab" => match arg.parse::<usize>() {
                Ok(n @ 1..=6) => self.switch_tab(n - 1),
                _ => self.message = Some("Usage: :tab 1–6".into()),
            },
            "now" => self.switch_tab(0),
            "queue" => self.switch_tab(QUEUE),
            "search" if arg.is_empty() => self.switch_tab(SEARCH),
            "search" => self.search(arg.into(), false),
            "playlist" if arg.is_empty() => self.switch_tab(PLAYLISTS),
            "playlist" => self.search(arg.into(), true),
            "playlists" | "lists" => self.switch_tab(PLAYLISTS),
            "albums" => self.switch_tab(ALBUMS),
            "help" => self.switch_tab(HELP),
            "back" => {
                if self.setup {
                    self.setup = false;
                } else {
                    self.close_album_view();
                }
            }
            "play" => {
                self.cancel_buffering();
                if self.playback.track.is_some() {
                    self.set_paused(false);
                } else {
                    self.desired_paused = None;
                    self.play_selection(false);
                }
            }
            "pause" => {
                self.cancel_buffering();
                self.set_paused(true);
            }
            "next" => {
                let count = arg.parse::<u32>().unwrap_or(1).max(1);
                self.desired_paused = None;
                self.cancel_buffering();
                self.progress = None;
                if matches!(self.flow, PlaybackFlow::Shuffle(_)) {
                    self.next_shuffle_track(Instant::now());
                } else {
                    self.enqueue(Request::Next(count), 0);
                }
            }
            "prev" => {
                let count = arg.parse::<u32>().unwrap_or(1).max(1);
                self.desired_paused = None;
                self.cancel_buffering();
                self.progress = None;
                self.enqueue(Request::Prev(count), 0);
            }
            "vol" => {
                let relative = if let Some(rest) = arg.strip_prefix('+') {
                    rest.parse::<i32>().ok()
                } else if let Some(rest) = arg.strip_prefix('-') {
                    rest.parse::<i32>().ok().map(|n| -n)
                } else {
                    None
                };
                if arg.starts_with(['+', '-']) {
                    match relative {
                        Some(delta) => self.adjust_volume(delta),
                        None => self.message = Some("Usage: :vol +5 | :vol -5".into()),
                    }
                } else {
                    match arg.parse::<i32>() {
                        Ok(value) => self.volume(value),
                        Err(_) => {
                            self.message = Some("Usage: :vol 0–100 | :vol +5 | :vol -5".into())
                        }
                    }
                }
            }
            "seek" => {
                let current = self.position(Instant::now());
                let parsed = if let Some(rest) = arg.strip_prefix('+') {
                    rest.parse::<f64>().ok().map(|n| current + n)
                } else if let Some(rest) = arg.strip_prefix('-') {
                    rest.parse::<f64>().ok().map(|n| current - n)
                } else {
                    arg.parse::<f64>().ok()
                };
                match parsed {
                    Some(value) => {
                        self.cancel_buffering();
                        self.seek(value);
                    }
                    None => self.message = Some("Usage: :seek <seconds> | :seek +10".into()),
                }
            }
            "add" => self.play_selection(true),
            "clear" => {
                self.cancel_buffering();
                self.progress = None;
                self.cancel_flow();
                self.set_playlist_source(None);
                self.enqueue(Request::Clear, 0);
            }
            "like" => self.like_selected(),
            "fav" | "favorite" => self.favorite_selected_album(),
            "daily" => self.play_daily(),
            "liked" => self.play_liked(),
            "library" => self.load_lists(),
            "album" => self.open_selected_album(),
            "login" | "setup" => self.setup = true,
            "refresh" => self.refresh(),
            _ => self.message = Some(format!("Unknown or incomplete command: :{verb}")),
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.send.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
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

fn non_empty_cover(cover: Option<&str>) -> Option<&str> {
    cover.map(str::trim).filter(|url| !url.is_empty())
}

fn same_track(left: &Track, right: &Track) -> bool {
    if !left.id.is_empty() && !right.id.is_empty() {
        left.id == right.id
    } else {
        !left.title.is_empty() && left.title == right.title
    }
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

    struct TestBackend;

    impl Backend for TestBackend {
        fn call(&mut self, request: &Request) -> Result<Reply, Error> {
            Ok(match request {
                Request::Probe => Reply::Status(BackendStatus::Ready),
                Request::State => Reply::State(Playback::default()),
                Request::Queue => Reply::Tracks(Vec::new()),
                _ => Reply::Ack,
            })
        }
    }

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
        let mut app = App::new(Box::new(TestBackend), Keymap::new(config, Some(&home.0))).unwrap();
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
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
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
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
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
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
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

        app.jobs.clear();
        app.update_playback(
            Playback {
                track: Some(Track {
                    id: "encrypted-a".into(),
                    original_id: "186016".into(),
                    ..Track::default()
                }),
                ..Playback::default()
            },
            now + POLL * 2,
        );
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(&job.request, Request::Lyrics(id) if id == "186016"))
        );
        app.complete(
            Work {
                request: Request::Lyrics("186016".into()),
                generation: 0,
            },
            Ok(Reply::Lyrics(vec![Lyric {
                at: 1.0,
                text: "numeric lyric".into(),
            }])),
            now + POLL * 2,
        );
        assert_eq!(app.lyrics.len(), 1);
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
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        app.status = BackendStatus::Ready;
        app.daily_gate = DailyGate::at(marker.clone(), "2026-11-25".into());
        app.maybe_autoplay_daily();
        assert!(matches!(
            app.flow,
            PlaybackFlow::LoadingDaily { auto: true, .. }
        ));
        let daily_work = app
            .jobs
            .iter()
            .find(|job| matches!(job.request, Request::Daily))
            .map(|job| job.generation)
            .expect("queued Daily");

        let tracks = vec![Track {
            id: "daily-a".into(),
            title: "Daily A".into(),
            playable: true,
            ..Track::default()
        }];
        app.complete(
            Work {
                request: Request::Daily,
                generation: daily_work,
            },
            Ok(Reply::Tracks(tracks)),
            Instant::now(),
        );
        assert!(matches!(
            app.flow,
            PlaybackFlow::StartingDaily { auto: true, .. }
        ));
        let start_gen = app
            .jobs
            .iter()
            .find(|job| matches!(job.request, Request::StartDaily(_)))
            .map(|job| job.generation)
            .expect("queued StartDaily");
        app.complete(
            Work {
                request: Request::StartDaily(Vec::new()),
                generation: start_gen,
            },
            Ok(Reply::Ack),
            Instant::now(),
        );
        assert!(!app.daily_gate.should_play());
        assert!(marker.exists());
        assert!(matches!(
            &app.flow,
            PlaybackFlow::DailyChain { last: Some(_), .. }
        ));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn finished_daily_chain_starts_liked_playlist_in_shuffle_mode() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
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
        app.flow = PlaybackFlow::DailyChain {
            last: Some(daily.clone()),
            seen: true,
            last_seen: true,
            grace: None,
        };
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
        let playlist_gen = app
            .jobs
            .iter()
            .find(|job| matches!(job.request, Request::PlaylistTracks(_)))
            .map(|job| job.generation)
            .expect("queued PlaylistTracks");
        assert!(matches!(
            app.flow,
            PlaybackFlow::LoadingLikedTracks { ticket, .. } if ticket == playlist_gen
        ));
        app.complete(
            Work {
                request: Request::PlaylistTracks(Playlist::default()),
                generation: playlist_gen,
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
        let expected = match &app.flow {
            PlaybackFlow::Shuffle(session) => session.expected.clone().unwrap(),
            _ => panic!("expected shuffle flow"),
        };
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::PlayStandalone(_)))
        );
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

        app.flow = PlaybackFlow::DailyChain {
            last: None,
            seen: true,
            last_seen: false,
            grace: None,
        };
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
        assert!(matches!(app.flow, PlaybackFlow::Idle));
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
        app.flow = PlaybackFlow::DailyChain {
            last: Some(last),
            seen: true,
            last_seen: false,
            grace: None,
        };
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
        assert!(matches!(app.flow, PlaybackFlow::DailyChain { .. }));
        assert!(
            !app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::PlaylistTracks(_)))
        );
    }

    #[test]
    fn like_toggles_current_track_and_only_accepts_its_reply() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        app.playback.track = Some(Track {
            id: "song".into(),
            original_id: "123".into(),
            title: "Song".into(),
            playable: true,
            ..Track::default()
        });
        app.playback.liked = Some(false);
        app.jobs.clear();

        app.action(Action::Like);
        assert_eq!(app.playback.liked, Some(true));
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Like(ref id, true) if id == "123"))
        );

        app.complete(
            Work {
                request: Request::Like("123".into(), true),
                generation: 0,
            },
            Ok(Reply::Ack),
            Instant::now(),
        );
        assert_eq!(app.playback.liked, Some(true));
        assert_eq!(app.message.as_deref(), Some("Added to liked songs"));

        app.jobs.clear();
        app.action(Action::Like);
        assert_eq!(app.playback.liked, Some(false));
        app.complete(
            Work {
                request: Request::Like("123".into(), false),
                generation: 0,
            },
            Err(Error::InvalidResponse("reset".into())),
            Instant::now(),
        );
        assert_eq!(app.playback.liked, Some(true));
        assert!(app.message.as_deref().unwrap_or_default().contains("Like:"));
    }

    #[test]
    fn slash_jumps_lyrics_on_now_and_lists_on_other_tabs() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        app.playback.track = Some(Track {
            id: "song".into(),
            title: "Song".into(),
            duration: 180.0,
            playable: true,
            ..Track::default()
        });
        app.lyrics = vec![Lyric {
            at: 42.0,
            text: "the line to find".into(),
        }];
        app.jobs.clear();
        app.action(Action::Search("line".into()));
        assert_eq!(app.tab, 0);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Seek(seconds) if seconds == 42.0))
        );
        assert!(
            app.message
                .as_deref()
                .unwrap_or_default()
                .contains("Jump lyric")
        );
    }

    #[test]
    fn slash_jumps_current_list_and_keeps_song_search_on_the_search_tab() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        app.queue = vec![
            Track {
                id: "one".into(),
                title: "First".into(),
                playable: true,
                ..Track::default()
            },
            Track {
                id: "two".into(),
                title: "Second".into(),
                playable: true,
                ..Track::default()
            },
        ];
        app.tab = QUEUE;
        app.update_rows();
        app.selected[QUEUE] = 0;
        app.jobs.clear();
        app.action(Action::Search("second".into()));
        assert_eq!(app.tab, QUEUE);
        assert_eq!(app.selected[QUEUE], 1);
        assert!(
            !app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Search(_)))
        );

        app.tab = SEARCH;
        app.songs = vec![Track {
            id: "song".into(),
            title: "Song".into(),
            playable: true,
            ..Track::default()
        }];
        app.update_rows();
        app.jobs.clear();
        app.action(Action::Search("song".into()));
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Search(_)))
        );
    }

    #[test]
    fn lists_sections_map_to_forced_playback_requests() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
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
        assert_eq!(app.playlist_len(), 4);
        assert_eq!(app.playlist_entry(0), Some(ListEntry::Daily(0)));
        assert_eq!(app.playlist_entry(1), Some(ListEntry::Favorite(0)));
        assert_eq!(app.playlist_entry(2), Some(ListEntry::SavedPlaylist(0)));
        assert_eq!(app.playlist_entry(3), Some(ListEntry::SearchPlaylist(0)));
        assert!(app.rows[PLAYLISTS][1].detail.contains("random"));
        assert!(app.rows[PLAYLISTS][2].detail.contains("sequential"));
        assert!(app.rows[PLAYLISTS][3].detail.contains("sequential"));
        assert_eq!(app.rows[ALBUMS].len(), 1);

        app.tab = PLAYLISTS;
        app.selected[PLAYLISTS] = 1;
        app.play_selection(false);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::PlaylistTracks(_)))
        );
        app.jobs.clear();
        app.selected[PLAYLISTS] = 2;
        app.play_selection(false);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::StartPlaylist(_)))
        );
        app.jobs.clear();
        app.selected[PLAYLISTS] = 3;
        app.play_selection(false);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::StartPlaylist(_)))
        );
        app.jobs.clear();
        app.tab = ALBUMS;
        app.selected[ALBUMS] = 0;
        app.play_selection(false);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::StartAlbum(_)))
        );
    }

    #[test]
    fn current_album_opens_tracks_and_can_be_favorited() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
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
        let album_gen = {
            let view = app.album_view.as_ref().expect("album view");
            assert_eq!(view.album.title, "Album");
            assert!(view.loading);
            assert!(app.rows[PLAYLISTS].is_empty());
            view.generation
        };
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
                generation: album_gen,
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
        assert_eq!(app.rows[ALBUMS].len(), 1);

        app.jobs.clear();
        app.favorite_selected_album();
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
                generation: album_gen,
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
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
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
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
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
        app.failure(
            &Request::State,
            0,
            Error::Timeout("state".into()),
            Instant::now(),
        );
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

        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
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
                .any(|job| matches!(job.request, Request::Prev(_)))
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

    #[test]
    fn clear_and_stop_cancel_daily_chain_shuffle_and_buffering() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        let now = Instant::now();
        let track = Track {
            id: "day-1".into(),
            title: "Day 1".into(),
            duration: 120.0,
            playable: true,
            ..Track::default()
        };
        app.daily = vec![track.clone()];
        app.favorites = vec![Playlist {
            id: "liked".into(),
            title: "Liked".into(),
            ..Playlist::default()
        }];
        app.flow = PlaybackFlow::DailyChain {
            last: Some(track.clone()),
            seen: true,
            last_seen: false,
            grace: None,
        };
        app.playback = Playback {
            track: Some(track.clone()),
            playing: true,
            position: 10.0,
            queue_len: Some(1),
            ..Playback::default()
        };
        app.buffer = BufferState::Paused {
            retry_at: now + BUFFER_RETRY,
            position: 10.0,
        };

        app.jobs.clear();
        app.action(Action::Clear);
        assert!(matches!(app.flow, PlaybackFlow::Idle));
        assert!(matches!(app.buffer, BufferState::Idle));
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Clear))
        );

        app.jobs.clear();
        app.update_playback(
            Playback {
                track: None,
                queue_len: Some(0),
                ..Playback::default()
            },
            now + Duration::from_secs(1),
        );
        assert!(matches!(app.flow, PlaybackFlow::Idle));
        assert!(
            !app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::PlaylistTracks(_)))
        );

        // Stopping playback (Some -> None) cancels active buffering even without Clear.
        app.update_playback(
            Playback {
                track: Some(track),
                playing: true,
                position: 5.0,
                ..Playback::default()
            },
            now + Duration::from_secs(2),
        );
        app.buffer = BufferState::Probing {
            deadline: now + Duration::from_secs(8),
            position: 5.0,
        };
        app.update_playback(Playback::default(), now + Duration::from_secs(3));
        assert!(matches!(app.buffer, BufferState::Idle));
    }

    #[test]
    fn stale_flow_and_album_replies_are_ignored_and_shuffle_handles_next_and_error() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        let now = Instant::now();
        app.command("daily");
        let stale_daily_gen = match app.flow {
            PlaybackFlow::LoadingDaily { ticket, .. } => ticket,
            _ => panic!("expected loading daily"),
        };
        // User plays a search track before Daily returns, cancelling the daily flow.
        app.start_track(
            Track {
                id: "manual".into(),
                title: "Manual".into(),
                playable: true,
                ..Track::default()
            },
            false,
        );
        assert!(matches!(app.flow, PlaybackFlow::Idle));
        app.jobs.clear();
        app.complete(
            Work {
                request: Request::Daily,
                generation: stale_daily_gen,
            },
            Ok(Reply::Tracks(vec![Track {
                id: "day".into(),
                title: "Day".into(),
                playable: true,
                ..Track::default()
            }])),
            now,
        );
        assert!(!app.daily.is_empty());
        assert!(
            !app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::StartDaily(_)))
        );

        // Stale AlbumTracks / FavoriteAlbum from an earlier album cannot corrupt a newer album view.
        app.playback.track = Some(Track {
            id: "s1".into(),
            title: "S1".into(),
            album: "Same Title".into(),
            album_id: String::new(),
            playable: true,
            ..Track::default()
        });
        app.open_current_album();
        let gen_a = app.album_view.as_ref().unwrap().generation;
        assert_eq!(
            app.view(now).lists_hint,
            Some("loading… · F favorite · Esc back")
        );
        app.favorite_selected_album();
        app.close_album_view();
        app.playback.track = Some(Track {
            id: "s2".into(),
            title: "S2".into(),
            album: "Same Title".into(),
            album_id: "album-b".into(),
            playable: true,
            ..Track::default()
        });
        app.open_current_album();
        app.favorite_selected_album();
        assert_eq!(
            app.jobs
                .iter()
                .filter(|job| matches!(job.request, Request::FavoriteAlbum(_)))
                .count(),
            2
        );
        let gen_b = app.album_view.as_ref().unwrap().generation;
        assert_ne!(gen_a, gen_b);
        app.complete(
            Work {
                request: Request::AlbumTracks(Album {
                    id: String::new(),
                    title: "Same Title".into(),
                    ..Album::default()
                }),
                generation: gen_a,
            },
            Ok(Reply::Tracks(vec![Track {
                id: "wrong".into(),
                title: "Wrong".into(),
                album_id: "album-a".into(),
                playable: true,
                ..Track::default()
            }])),
            now,
        );
        assert!(app.album_view.as_ref().unwrap().loading);
        assert!(app.album_view.as_ref().unwrap().tracks.is_empty());
        app.jobs.clear();
        app.complete(
            Work {
                request: Request::FavoriteAlbum(Album {
                    id: String::new(),
                    title: "Same Title".into(),
                    ..Album::default()
                }),
                generation: gen_a,
            },
            Ok(Reply::Ack),
            now,
        );
        assert!(
            !app.saved_albums
                .iter()
                .any(|album| album.id == "album-b" || album.id.is_empty())
        );
        assert_ne!(app.message.as_deref(), Some("Album added to saved albums"));
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::SavedAlbums))
        );

        // `:next` advances shuffle and PlayStandalone failure stops shuffle cleanly.
        app.begin_shuffle(
            Playlist {
                id: "liked".into(),
                title: "Liked".into(),
                ..Playlist::default()
            },
            vec![Track {
                id: "liked-1".into(),
                title: "Liked 1".into(),
                playable: true,
                ..Track::default()
            }],
            now,
            99,
        );
        app.jobs.clear();
        app.command("next");
        let play_gen = app
            .jobs
            .iter()
            .find(|job| matches!(job.request, Request::PlayStandalone(_)))
            .map(|job| job.generation)
            .expect(":next should queue PlayStandalone in shuffle");
        app.failure(
            &Request::PlayStandalone(Track::default()),
            play_gen,
            Error::InvalidResponse("No playback URL".into()),
            now,
        );
        assert!(matches!(app.flow, PlaybackFlow::Idle));
    }

    #[test]
    fn startup_probe_error_persists_until_reprobed_and_playlist_search_clears_slot_4() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        let now = Instant::now();
        app.failure(&Request::Probe, 0, Error::Timeout("probe".into()), now);
        assert!(matches!(app.status, BackendStatus::Error(_)));
        assert!(!app.probed);

        // Even if State poll timing passes, tick must not poll State or flip Error -> Ready before Probe succeeds.
        app.jobs.clear();
        app.next_poll = now;
        app.tick(now + POLL);
        assert!(
            !app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::State))
        );
        app.update_playback(Playback::default(), now + POLL);
        assert!(matches!(app.status, BackendStatus::Error(_)));

        // Pressing refresh retries Probe.
        app.action(Action::Refresh);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Probe))
        );

        // Playlist search clears slot 4 (SearchPlaylist) without wiping slot 2 (SavedPlaylists),
        // and closes any open album view.
        app.list_notice(2, Some("Saved playlists: failed".into()));
        app.list_notice(4, Some("No matching playlists".into()));
        app.album_view = Some(AlbumView {
            album: Album::default(),
            tracks: Vec::new(),
            loading: false,
            generation: 1,
        });
        app.search("chill".into(), true);
        assert!(app.album_view.is_none());
        assert_eq!(
            app.list_errors[2].as_deref(),
            Some("Saved playlists: failed")
        );
        assert_eq!(app.list_errors[4], None);
    }

    #[test]
    fn dropping_app_waits_for_backend_worker_cleanup() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct FlagBackend(Arc<AtomicBool>);
        impl Backend for FlagBackend {
            fn call(&mut self, request: &Request) -> Result<Reply, Error> {
                match request {
                    Request::Probe => Ok(Reply::Status(BackendStatus::Ready)),
                    _ => Ok(Reply::Ack),
                }
            }
        }
        impl Drop for FlagBackend {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let dropped = Arc::new(AtomicBool::new(false));
        let app = App::new(
            Box::new(FlagBackend(Arc::clone(&dropped))),
            Keymap::default(),
        )
        .unwrap();
        drop(app);
        assert!(dropped.load(Ordering::SeqCst));

        // Even when the backend takes longer than 250ms, Drop joins and waits for cleanup.
        struct SlowBackend {
            entered: Arc<AtomicBool>,
            finished: Arc<AtomicBool>,
            dropped: Arc<AtomicBool>,
        }
        impl Backend for SlowBackend {
            fn call(&mut self, request: &Request) -> Result<Reply, Error> {
                match request {
                    Request::Probe => {
                        self.entered.store(true, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(350));
                        self.finished.store(true, Ordering::SeqCst);
                        Ok(Reply::Status(BackendStatus::Ready))
                    }
                    _ => Ok(Reply::Ack),
                }
            }
        }
        impl Drop for SlowBackend {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
            }
        }

        let entered = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let slow_dropped = Arc::new(AtomicBool::new(false));
        let mut slow_app = App::new(
            Box::new(SlowBackend {
                entered: Arc::clone(&entered),
                finished: Arc::clone(&finished),
                dropped: Arc::clone(&slow_dropped),
            }),
            Keymap::default(),
        )
        .unwrap();
        slow_app.tick(Instant::now());
        let deadline = Instant::now() + Duration::from_secs(2);
        while !entered.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
        drop(slow_app);
        assert!(finished.load(Ordering::SeqCst));
        assert!(slow_dropped.load(Ordering::SeqCst));
    }

    #[test]
    fn setup_resets_state_blocks_playback_actions_and_esc_closes_setup_overlay() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        app.daily = vec![Track {
            id: "day".into(),
            title: "Day".into(),
            playable: true,
            ..Track::default()
        }];
        app.flow = PlaybackFlow::LoadingDaily {
            auto: true,
            ticket: 7,
        };
        app.album_view = Some(AlbumView {
            album: Album::default(),
            tracks: Vec::new(),
            loading: true,
            generation: 1,
        });
        app.complete(
            Work {
                request: Request::Probe,
                generation: 0,
            },
            Ok(Reply::Status(BackendStatus::Setup("mpv missing".into()))),
            Instant::now(),
        );
        assert!(matches!(app.status, BackendStatus::Setup(_)));
        assert!(matches!(app.flow, PlaybackFlow::Idle));
        assert!(app.album_view.is_none());
        assert!(app.daily.is_empty());

        app.jobs.clear();
        app.command("setup");
        assert!(app.setup);
        app.action(Action::Tab(HELP));
        assert_eq!(app.tab, HELP);
        assert!(app.setup);
        app.action(Action::Cycle(1));
        assert_eq!(app.tab, 0);
        assert!(app.setup);
        app.action(Action::Toggle);
        app.action(Action::Album);
        assert!(app.jobs.is_empty());
        assert!(app.album_view.is_none());
        app.action(Action::Refresh);
        assert!(app.setup);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Probe))
        );
        app.complete(
            Work {
                request: Request::Probe,
                generation: 0,
            },
            Ok(Reply::Status(BackendStatus::Ready)),
            Instant::now(),
        );
        assert!(!app.setup);
        app.command("setup");
        assert!(app.setup);
        app.action(Action::Back);
        assert!(!app.setup);

        // ArtSlot disconnect clears busy indicator.
        let (send, recv) = mpsc::channel();
        drop(send);
        let mut slot = ArtSlot {
            url: Some("https://example.test/cover.jpg".into()),
            art: None,
            send: None,
            recv,
            busy: true,
        };
        assert!(slot.tick());
        assert!(!slot.busy);
    }

    #[test]
    fn albums_tab_uses_selected_or_open_album_cover_and_backfills_from_tracks() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        let now = Instant::now();
        app.playback.track = Some(Track {
            id: "playing-id".into(),
            title: "Playing Song".into(),
            album: "Playing Album".into(),
            album_id: "playing-alb".into(),
            cover: Some("https://example.test/playing.jpg".into()),
            playable: true,
            ..Track::default()
        });
        app.update_art();
        assert_eq!(
            app.album.url.as_deref(),
            Some("https://example.test/playing.jpg")
        );

        app.saved_albums = vec![
            Album {
                id: "alb-1".into(),
                title: "First Album".into(),
                artist: "Artist A".into(),
                cover: Some("https://example.test/alb1.jpg".into()),
            },
            Album {
                id: "alb-2".into(),
                title: "Second Album".into(),
                artist: "Artist B".into(),
                cover: None,
            },
        ];
        app.switch_tab(ALBUMS);
        assert_eq!(
            app.album.url.as_deref(),
            Some("https://example.test/alb1.jpg")
        );
        assert_eq!(app.view(now).album_title, Some("First Album"));
        assert_eq!(app.playlist.url, None);

        // Moving selection to album lacking metadata cover resolves from known_songs if present.
        app.remember_tracks(&[Track {
            id: "alb2-song".into(),
            title: "Alb2 Song".into(),
            album_id: "alb-2".into(),
            cover: Some("https://example.test/alb2-from-track.jpg".into()),
            playable: true,
            ..Track::default()
        }]);
        app.select(1);
        assert_eq!(
            app.album.url.as_deref(),
            Some("https://example.test/alb2-from-track.jpg")
        );
        assert_eq!(app.view(now).album_title, Some("Second Album"));

        // Opening an album without cover resolves cover once AlbumTracks returns tracks with covers.
        app.saved_albums[1].cover = None;
        app.known_songs.clear();
        app.open_album(Album {
            id: "alb-3".into(),
            title: "Open Album".into(),
            artist: "Artist C".into(),
            cover: Some("   ".into()),
        });
        let gen3 = app.album_view.as_ref().unwrap().generation;
        assert_eq!(app.album.url, None);
        app.complete(
            Work {
                request: Request::AlbumTracks(Album::default()),
                generation: gen3,
            },
            Ok(Reply::Tracks(vec![Track {
                id: "t3".into(),
                title: "T3".into(),
                album_id: "alb-3".into(),
                cover: Some("https://example.test/alb3.jpg".into()),
                playable: true,
                ..Track::default()
            }])),
            now,
        );
        assert_eq!(
            app.album_view.as_ref().unwrap().album.cover.as_deref(),
            Some("https://example.test/alb3.jpg")
        );
        assert_eq!(
            app.album.url.as_deref(),
            Some("https://example.test/alb3.jpg")
        );

        // Leaving Albums tab restores currently playing track's album cover.
        app.switch_tab(0);
        assert_eq!(
            app.album.url.as_deref(),
            Some("https://example.test/playing.jpg")
        );
    }

    #[test]
    fn playlists_tab_marks_current_song_and_active_playlist_without_stale_state() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        let now = Instant::now();
        let daily_track = Track {
            id: "day-1".into(),
            title: "Daily Song".into(),
            playable: true,
            ..Track::default()
        };
        let liked = Playlist {
            id: "liked".into(),
            title: "Liked Songs".into(),
            cover: None,
        };
        let saved = Playlist {
            id: "saved-1".into(),
            title: "Saved Mix".into(),
            cover: Some("https://example.test/saved.jpg".into()),
        };
        let search = Playlist {
            id: "search-1".into(),
            title: "Search Mix".into(),
            cover: Some("https://example.test/search.jpg".into()),
        };
        app.daily = vec![daily_track.clone()];
        app.favorites = vec![liked.clone()];
        app.saved_playlists = vec![saved.clone()];
        app.playlists = vec![search.clone()];
        app.switch_tab(PLAYLISTS);

        // Before playback has a track, nothing is marked current.
        assert!(app.rows[PLAYLISTS].iter().all(|row| !row.current));

        // Playing a saved playlist waits for StartPlaylist Ack and an active playback track.
        app.select(2);
        app.play_selection(false);
        assert!(app.rows[PLAYLISTS].iter().all(|row| !row.current));
        let start_ticket = match app.flow {
            PlaybackFlow::StartingPlaylist { ticket } => ticket,
            _ => panic!("expected StartingPlaylist"),
        };
        app.complete(
            Work {
                request: Request::StartPlaylist(saved.clone()),
                generation: start_ticket,
            },
            Ok(Reply::Ack),
            now,
        );
        // Still no playback track yet -> marker waits for active track.
        assert!(app.rows[PLAYLISTS].iter().all(|row| !row.current));

        // A transient empty State response must not discard the pending playlist source.
        app.update_playback(Playback::default(), now);
        assert!(app.rows[PLAYLISTS].iter().all(|row| !row.current));

        app.update_playback(
            Playback {
                track: Some(Track {
                    id: "p-track-1".into(),
                    title: "Playlist Song".into(),
                    playable: true,
                    ..Track::default()
                }),
                playing: true,
                ..Playback::default()
            },
            now,
        );
        assert!(!app.rows[PLAYLISTS][0].current);
        assert!(!app.rows[PLAYLISTS][1].current);
        assert!(app.rows[PLAYLISTS][2].current);
        assert!(!app.rows[PLAYLISTS][3].current);

        // A failed start of another playlist keeps the active one and never marks the failed one.
        app.select(3);
        app.play_selection(false);
        let failed_ticket = match app.flow {
            PlaybackFlow::StartingPlaylist { ticket } => ticket,
            _ => panic!("expected StartingPlaylist"),
        };
        app.failure(
            &Request::StartPlaylist(search),
            failed_ticket,
            Error::InvalidResponse("No playable tracks".into()),
            now,
        );
        assert!(app.rows[PLAYLISTS][2].current);
        assert!(!app.rows[PLAYLISTS][3].current);

        // Manual track playback (e.g., Daily song) clears playlist source and marks the daily track row.
        app.complete(
            Work {
                request: Request::Play(daily_track.clone()),
                generation: 0,
            },
            Ok(Reply::Ack),
            now,
        );
        app.update_playback(
            Playback {
                track: Some(daily_track),
                playing: true,
                ..Playback::default()
            },
            now,
        );
        assert!(app.rows[PLAYLISTS][0].current);
        assert!(!app.rows[PLAYLISTS][2].current);

        // Starting Liked shuffle marks Liked only after PlayStandalone succeeds.
        app.select(1);
        app.play_selection(false);
        let liked_ticket = match app.flow {
            PlaybackFlow::LoadingLikedTracks { ticket, .. } => ticket,
            _ => panic!("expected LoadingLikedTracks"),
        };
        let liked_track = Track {
            id: "liked-1".into(),
            title: "Liked 1".into(),
            playable: true,
            ..Track::default()
        };
        app.complete(
            Work {
                request: Request::PlaylistTracks(liked),
                generation: liked_ticket,
            },
            Ok(Reply::Tracks(vec![liked_track.clone()])),
            now,
        );
        assert!(!app.rows[PLAYLISTS][1].current);
        app.complete(
            Work {
                request: Request::PlayStandalone(liked_track.clone()),
                generation: liked_ticket,
            },
            Ok(Reply::Ack),
            now,
        );
        app.update_playback(
            Playback {
                track: Some(liked_track),
                playing: true,
                ..Playback::default()
            },
            now,
        );
        assert!(!app.rows[PLAYLISTS][0].current);
        assert!(app.rows[PLAYLISTS][1].current);

        // Clearing queue removes all markers immediately.
        app.action(Action::Clear);
        assert!(app.rows[PLAYLISTS].iter().all(|row| !row.current));
    }

    fn track(id: &str, title: &str) -> Track {
        Track {
            id: id.into(),
            original_id: id.into(),
            title: title.into(),
            artist: "Artist".into(),
            album: format!("{title} Album"),
            album_id: format!("album-{id}"),
            playable: true,
            ..Track::default()
        }
    }

    #[test]
    fn selected_rows_drive_like_and_album_actions() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        app.switch_tab(SEARCH);
        app.songs = vec![track("one", "One"), track("two", "Two")];
        app.playback.track = Some(app.songs[0].clone());
        app.playback.liked = Some(true);
        app.selected[SEARCH] = 1;
        app.update_rows();
        app.jobs.clear();

        app.action(Action::Like);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(&job.request, Request::ToggleLike(id) if id == "two"))
        );
        assert_eq!(app.playback.liked, Some(true));

        app.jobs.clear();
        app.action(Action::Album);
        assert!(app.jobs.iter().any(
            |job| matches!(&job.request, Request::AlbumTracks(album) if album.id == "album-two")
        ));
        assert_eq!(
            app.album_view
                .as_ref()
                .map(|view| view.album.title.as_str()),
            Some("Two Album")
        );
    }

    #[test]
    fn queue_remove_move_and_collection_append_emit_requests() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        app.switch_tab(QUEUE);
        app.queue = vec![track("a", "A"), track("b", "B"), track("c", "C")];
        app.update_rows();
        app.selected[QUEUE] = 1;
        app.jobs.clear();

        app.action(Action::Remove);
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Remove(1)))
        );

        app.jobs.clear();
        app.selected[QUEUE] = 2;
        app.action(Action::ShiftQueue(-1));
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Move(2, 1)))
        );
        assert_eq!(app.selected[QUEUE], 1);

        app.switch_tab(ALBUMS);
        app.saved_albums = vec![Album {
            id: "album-seven".into(),
            title: "Seven".into(),
            artist: "Artist".into(),
            cover: None,
        }];
        app.update_rows();
        app.selected[ALBUMS] = 0;
        app.jobs.clear();
        app.action(Action::Add);
        assert!(app.jobs.iter().any(
            |job| matches!(&job.request, Request::AppendAlbum(album) if album.id == "album-seven")
        ));
    }

    #[test]
    fn repeat_jump_cycles_matches_and_current_jumps_to_playing_row() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        app.switch_tab(QUEUE);
        app.queue = vec![
            track("a", "One"),
            track("b", "Two"),
            track("c", "Three"),
            track("d", "Two Again"),
        ];
        app.update_rows();
        app.selected[QUEUE] = 0;
        app.action(Action::Search("two".into()));
        assert_eq!(app.selected[QUEUE], 1);
        app.action(Action::NextMatch);
        assert_eq!(app.selected[QUEUE], 3);
        app.action(Action::NextMatch);
        assert_eq!(app.selected[QUEUE], 1);
        app.action(Action::PrevMatch);
        assert_eq!(app.selected[QUEUE], 3);

        app.playback.queue_index = Some(2);
        app.update_rows();
        app.action(Action::Current);
        assert_eq!(app.selected[QUEUE], 2);
    }

    #[test]
    fn commands_accept_quit_aliases_and_relative_volume_and_seek() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        app.playback.volume = 40;
        app.playback.track = Some(track("a", "A"));
        app.jobs.clear();

        app.command("vol +5");
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Volume(45)))
        );
        app.command("vol -20");
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Volume(25)))
        );
        app.command("seek +10");
        assert!(
            app.jobs
                .iter()
                .any(|job| matches!(job.request, Request::Seek(seconds) if (seconds - 10.0).abs() < f64::EPSILON))
        );
        app.command("quit");
        assert!(app.quit);
    }

    #[test]
    fn double_toggle_while_playing_coalesces_to_resume_even_with_pause_in_flight() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        app.playback.playing = true;
        app.jobs.clear();

        // Two rapid toggles before tick: replaces Pause with a single Resume.
        app.action(Action::Toggle);
        app.action(Action::Toggle);
        let toggles: Vec<&Request> = app
            .jobs
            .iter()
            .filter(|job| matches!(job.request, Request::Pause | Request::Resume))
            .map(|job| &job.request)
            .collect();
        assert_eq!(toggles.len(), 1);
        assert!(matches!(toggles[0], Request::Resume));

        // Reset: first toggle is popped/in-flight while playback.playing is still stale (true).
        app.desired_paused = None;
        app.jobs.clear();
        app.action(Action::Toggle);
        assert!(matches!(
            app.jobs.front().map(|j| &j.request),
            Some(Request::Pause)
        ));
        let sent = app.jobs.pop_front().unwrap();
        app.in_flight = true;
        app.in_flight_toggle = true;
        app.action(Action::Toggle);
        let queued: Vec<&Request> = app
            .jobs
            .iter()
            .filter(|job| matches!(job.request, Request::Pause | Request::Resume))
            .map(|job| &job.request)
            .collect();
        assert_eq!(queued.len(), 1);
        assert!(matches!(queued[0], Request::Resume));
        // Completing the in-flight Pause does not drop desired_paused while Resume is queued.
        app.in_flight = false;
        app.complete(sent, Ok(Reply::Ack), Instant::now());
        assert_eq!(app.desired_paused, Some(false));
    }

    #[test]
    fn move_does_not_advance_cursor_when_pending_queue_is_full_and_rolls_back_on_error() {
        let mut app = App::new(Box::new(TestBackend), Keymap::default()).unwrap();
        app.switch_tab(QUEUE);
        app.queue = vec![track("a", "A"), track("b", "B"), track("c", "C")];
        app.update_rows();
        app.selected[QUEUE] = 0;
        app.jobs.clear();
        for i in 0..MAX_PENDING {
            assert!(app.enqueue(Request::Add(track(&format!("x{i}"), "X")), 0));
        }
        assert_eq!(app.jobs.len(), MAX_PENDING);

        app.action(Action::ShiftQueue(1));
        assert_eq!(app.selected[QUEUE], 0);
        assert_eq!(
            app.message.as_deref(),
            Some("Backend busy. Try again shortly.")
        );

        app.jobs.clear();
        app.action(Action::ShiftQueue(1));
        assert_eq!(app.selected[QUEUE], 1);
        let work = app.jobs.pop_back().unwrap();
        app.complete(
            work,
            Err(Error::InvalidRequest("Move failed".into())),
            Instant::now(),
        );
        assert_eq!(app.selected[QUEUE], 0);
        assert_eq!(app.message.as_deref(), Some("Move failed"));
    }

    #[test]
    fn panicked_worker_reports_fatal_without_factory_and_recovers_on_refresh_with_factory() {
        struct PanicOnSearchBackend;
        impl Backend for PanicOnSearchBackend {
            fn call(&mut self, request: &Request) -> Result<Reply, Error> {
                match request {
                    Request::Probe => Ok(Reply::Status(BackendStatus::Ready)),
                    Request::Search(_) => panic!("simulated worker panic"),
                    _ => Ok(Reply::Ack),
                }
            }
        }

        // Without factory: enters fatal error state and refuses to swallow new jobs.
        let mut fatal = App::new(Box::new(PanicOnSearchBackend), Keymap::default()).unwrap();
        fatal.search("trigger".into(), false);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && fatal.send.is_some() {
            fatal.tick(Instant::now());
            thread::sleep(Duration::from_millis(5));
        }
        assert!(fatal.send.is_none());
        assert!(matches!(&fatal.status, BackendStatus::Error(msg) if msg.contains("fatal")));
        fatal.action(Action::Refresh);
        assert!(fatal.jobs.is_empty());
        assert!(matches!(
            fatal.message.as_deref(),
            Some(msg) if msg.contains("fatal")
        ));

        // With factory: refresh respawns worker and recovers to Ready.
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let make_backend = {
            let attempts = Arc::clone(&attempts);
            move || -> Result<Box<dyn Backend>, Error> {
                let n = attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n == 0 {
                    Ok(Box::new(PanicOnSearchBackend))
                } else {
                    Ok(Box::new(TestBackend))
                }
            }
        };
        let factory = make_backend;
        let initial = factory().unwrap();
        let mut app =
            App::with_factory(initial, Some(Box::new(factory)), Keymap::default()).unwrap();
        app.search("trigger".into(), false);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && app.send.is_some() {
            app.tick(Instant::now());
            thread::sleep(Duration::from_millis(5));
        }
        assert!(app.send.is_none());
        assert!(matches!(&app.status, BackendStatus::Error(msg) if msg.contains("restart")));

        app.action(Action::Refresh);
        assert!(app.send.is_some());
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !matches!(app.status, BackendStatus::Ready) {
            app.tick(Instant::now());
            thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(app.status, BackendStatus::Ready));
    }
}
