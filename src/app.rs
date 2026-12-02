use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use ratatui_image::picker::Picker;

use crate::{
    backend::{Backend, Error, PlaybackSnapshot, Reply, Request},
    clipboard,
    cover::{Art, CoverHub},
    daily::DailyGate,
    input::{Action, Input},
    keymap::{Keymap, normalize},
    model::{Album, BackendStatus, Lyric, Playback, Playlist, Track},
    mpris::MediaSnapshot,
    session::{self, Session},
    ui::{self, FocusedTrack, Row, TrackOverlay, View},
};

const POLL: Duration = Duration::from_millis(1750);
const SESSION_DEBOUNCE: Duration = Duration::from_secs(2);
const SPINNER_DELAY: Duration = Duration::from_millis(250);
const SPINNER_STEP: Duration = Duration::from_millis(100);
const SPINNER_FRAMES: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const STALL_AFTER: Duration = Duration::from_secs(5);
const BUFFER_RETRY: Duration = Duration::from_secs(4);
const BUFFER_TOGGLE: u64 = 1;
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
    epoch: u64,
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
    error: Option<String>,
    generation: u64,
}

struct InfoOverlay {
    track: Track,
    source: String,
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

#[derive(Default)]
struct ArtSlot {
    url: Option<String>,
    art: Option<Arc<Art>>,
    loading: bool,
}

impl ArtSlot {
    fn select(&mut self, url: Option<&str>, hub: &CoverHub) {
        let url = url.map(str::trim).filter(|u| !u.is_empty());
        if self.url.as_deref() == url {
            if let Some(url) = url
                && self.art.is_none()
                && !self.loading
            {
                if let Some(art) = hub.request(url, true) {
                    self.art = Some(art);
                } else {
                    self.loading = true;
                }
            }
            return;
        }
        self.url = url.map(str::to_owned);
        match url {
            None => {
                self.art = None;
                self.loading = false;
            }
            Some(url) => {
                if let Some(art) = hub.request(url, true) {
                    self.art = Some(art);
                    self.loading = false;
                } else {
                    self.loading = true;
                }
            }
        }
    }

    fn complete(&mut self, url: &str, ok: bool, hub: &CoverHub) -> bool {
        if self.url.as_deref() != Some(url) {
            return false;
        }
        self.loading = false;
        self.art = if ok { hub.get(url) } else { None };
        true
    }
}

pub type BackendFactory = Box<dyn FnMut() -> Result<Box<dyn Backend>, Error>>;

struct PlaybackState {
    snapshot: Playback,
    sampled: Instant,
    queue: Vec<Track>,
    playlist_source: Option<Playlist>,
    media_transition: bool,
    seek_pending: bool,
    seek_serial: u64,
}

impl PlaybackState {
    fn session_snapshot(&self, now: Instant, desired_volume: Option<u8>) -> Session {
        let index = self
            .snapshot
            .queue_index
            .filter(|&index| index < self.queue.len());
        let position = if self.snapshot.track.is_some() && index.is_some() {
            self.position(now)
        } else {
            0.0
        };
        Session {
            version: session::VERSION,
            queue: self.queue.clone(),
            index,
            position,
            volume: desired_volume.unwrap_or(self.snapshot.volume).min(100),
            playlist_source: self.playlist_source.clone(),
        }
    }

    fn position(&self, now: Instant) -> f64 {
        let ahead = if self.snapshot.playing {
            now.saturating_duration_since(self.sampled).as_secs_f64()
        } else {
            0.0
        };
        let position = (self.snapshot.position + ahead).max(0.0);
        match self.snapshot.track.as_ref().map(|track| track.duration) {
            Some(duration) if duration > 0.0 => position.min(duration),
            _ => position,
        }
    }
}

struct LibraryState {
    daily: Vec<Track>,
    favorites: Vec<Playlist>,
    saved_playlists: Vec<Playlist>,
    saved_albums: Vec<Album>,
    album_view: Option<AlbumView>,
    playlists: Vec<Playlist>,
    lists_opened: bool,
    playlist_query: String,
    playlist_generation: u64,
    album_generation: u64,
    list_errors: [Option<String>; 5],
}

impl LibraryState {
    fn playlist_len(&self) -> usize {
        self.daily.len() + self.favorites.len() + self.saved_playlists.len() + self.playlists.len()
    }
}

impl LibraryState {
    fn playlist_entry(&self, index: usize) -> Option<ListEntry> {
        type Entry = (usize, fn(usize) -> ListEntry);
        let order: [Entry; 4] = if self.playlist_query.is_empty() {
            [
                (self.daily.len(), ListEntry::Daily),
                (self.favorites.len(), ListEntry::Favorite),
                (self.saved_playlists.len(), ListEntry::SavedPlaylist),
                (self.playlists.len(), ListEntry::SearchPlaylist),
            ]
        } else {
            [
                (self.playlists.len(), ListEntry::SearchPlaylist),
                (self.daily.len(), ListEntry::Daily),
                (self.favorites.len(), ListEntry::Favorite),
                (self.saved_playlists.len(), ListEntry::SavedPlaylist),
            ]
        };
        let mut start = 0;
        for (len, entry) in order {
            if index < start + len {
                return Some(entry(index - start));
            }
            start += len;
        }
        None
    }
}

struct SessionState {
    path: PathBuf,
    resume_enabled: bool,
    pending_restore: Option<Session>,
    ready: bool,
    superseded: bool,
    save_at: Option<Instant>,
    notice: Option<String>,
    last_saved: Option<Session>,
}

impl SessionState {
    fn load() -> Self {
        let path = session::path();
        let (pending_restore, notice, last_saved) = match session::load(&path) {
            Ok(Some(session)) => (Some(session.clone()), None, Some(session)),
            Ok(None) => (None, None, None),
            Err(error) => (None, Some(error), None),
        };
        Self {
            path,
            resume_enabled: true,
            pending_restore,
            ready: false,
            superseded: false,
            save_at: None,
            notice,
            last_saved,
        }
    }

    fn due(&self, now: Instant) -> bool {
        self.ready && self.save_at.is_some_and(|save_at| now >= save_at)
    }

    fn mark_dirty(&mut self, now: Instant) {
        if self.ready {
            self.save_at.get_or_insert(now + SESSION_DEBOUNCE);
        }
    }

    fn flush(&mut self, snapshot: impl FnOnce() -> Session) {
        self.save_at = None;
        if !self.ready {
            return;
        }
        let snapshot = snapshot();
        if snapshot.queue.is_empty() && self.last_saved.is_none() {
            return;
        }
        if self.last_saved.as_ref() == Some(&snapshot) {
            return;
        }
        if session::save(&self.path, &snapshot).is_ok() {
            self.last_saved = Some(snapshot);
        }
    }
}

pub struct App {
    library: LibraryState,
    playing: PlaybackState,
    tab: usize,
    zen: bool,
    zen_cover: bool,
    rail: usize,
    rail_focused: bool,
    selected: [usize; TAB_COUNT],
    input: Input,
    help_offset: usize,
    help_return: usize,
    viewport: (u16, u16),
    pub quit: bool,
    session: SessionState,
    status: BackendStatus,
    probed: bool,
    setup: bool,
    lyrics: Vec<Lyric>,
    songs: Vec<Track>,
    daily_gate: DailyGate,
    daily_autoplay: bool,
    daily_autoplay_done: bool,
    flow: PlaybackFlow,
    flow_ticket: u64,
    buffer: BufferState,
    progress: Option<ProgressSample>,
    rows: [Vec<Row>; TAB_COUNT],
    query: String,
    last_jump: Option<String>,
    generation: u64,
    epoch: u64,
    notices: [Option<String>; TAB_COUNT],
    message: Option<String>,
    last_error: Option<String>,
    known_songs: HashMap<String, Track>,
    liked_ids: HashSet<String>,
    liked_loaded: bool,
    info_overlay: Option<InfoOverlay>,
    last_played: Option<Track>,
    covers: CoverHub,
    album: ArtSlot,
    playlist: ArtSlot,
    overlay_art: ArtSlot,
    image_picker: Option<Picker>,
    jobs: VecDeque<Work>,
    in_flight: bool,
    in_flight_poll: bool,
    loading_media: bool,
    in_flight_toggle: bool,
    activity_since: Option<Instant>,
    spinner_frame: Option<usize>,
    desired_paused: Option<bool>,
    desired_volume: Option<u8>,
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
    pub fn with_factory(
        backend: Box<dyn Backend>,
        factory: Option<BackendFactory>,
        keymap: Keymap,
    ) -> io::Result<Self> {
        let (send, recv, worker) = spawn_worker(backend)?;
        let now = Instant::now();
        let session = SessionState::load();
        let mut app = Self {
            library: LibraryState {
                daily: Vec::new(),
                favorites: Vec::new(),
                saved_playlists: Vec::new(),
                saved_albums: Vec::new(),
                album_view: None,
                playlists: Vec::new(),
                lists_opened: false,
                playlist_query: String::new(),
                playlist_generation: 0,
                album_generation: 0,
                list_errors: Default::default(),
            },
            playing: PlaybackState {
                snapshot: Playback::default(),
                sampled: now,
                queue: Vec::new(),
                playlist_source: None,
                media_transition: false,
                seek_pending: false,
                seek_serial: 0,
            },
            tab: 0,
            zen: false,
            zen_cover: false,
            rail: 0,
            rail_focused: false,
            selected: [0; TAB_COUNT],
            input: Input::new(keymap),
            help_offset: 0,
            help_return: 0,
            viewport: (120, 36),
            quit: false,
            status: BackendStatus::Checking,
            probed: false,
            setup: false,
            lyrics: Vec::new(),
            songs: Vec::new(),
            daily_gate: DailyGate::from_env(),
            daily_autoplay: true,
            daily_autoplay_done: false,
            session,
            flow: PlaybackFlow::Idle,
            flow_ticket: 0,
            buffer: BufferState::Idle,
            progress: None,
            rows: Default::default(),
            query: String::new(),
            last_jump: None,
            generation: 0,
            epoch: 0,
            notices: Default::default(),
            message: None,
            last_error: None,
            known_songs: HashMap::new(),
            liked_ids: HashSet::new(),
            liked_loaded: false,
            info_overlay: None,
            last_played: None,
            covers: CoverHub::new()?,
            album: ArtSlot::default(),
            playlist: ArtSlot::default(),
            overlay_art: ArtSlot::default(),
            image_picker: None,
            jobs: VecDeque::new(),
            in_flight: false,
            in_flight_poll: false,
            loading_media: false,
            in_flight_toggle: false,
            activity_since: None,
            spinner_frame: None,
            desired_paused: None,
            desired_volume: None,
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

    pub(crate) fn media_snapshot(&self, now: Instant) -> MediaSnapshot {
        let queue_len = self.playing.queue.len();
        let index = self.playing.snapshot.queue_index;
        let shuffled = matches!(self.flow, PlaybackFlow::Shuffle(_));
        MediaSnapshot {
            track: self.playing.snapshot.track.clone(),
            playing: self.playing.snapshot.playing,
            position: self.playing.position(now),
            volume: self.desired_volume.unwrap_or(self.playing.snapshot.volume),
            can_go_next: shuffled || index.is_some_and(|index| index + 1 < queue_len),
            can_go_previous: shuffled || index.is_some_and(|index| index > 0),
            seek_serial: self.playing.seek_serial,
        }
    }

    pub(crate) fn media_seek_track(&self) -> Option<&Track> {
        if self.send.is_none()
            || self.in_flight
            || self.playing.media_transition
            || self.jobs.iter().any(|job| changes_media(&job.request))
        {
            return None;
        }
        self.playing.snapshot.track.as_ref()
    }

    pub(crate) fn media_skip(&mut self, forward: bool, preserve_pause: bool) {
        let paused = preserve_pause
            && self
                .desired_paused
                .unwrap_or(!self.playing.snapshot.playing);
        self.progress = None;
        self.cancel_buffering();
        if forward && matches!(self.flow, PlaybackFlow::Shuffle(_)) {
            self.next_shuffle_track(Instant::now(), paused);
        } else {
            let request = if forward {
                Request::Next(1, paused)
            } else {
                Request::Prev(1, paused)
            };
            self.enqueue(request, 0);
        }
        self.desired_paused = paused.then_some(true);
    }

    pub fn view(&self, now: Instant) -> View<'_> {
        let row_tab = if self.tab == 0 { QUEUE } else { self.tab };
        let rows = self.rows.get(row_tab).map_or(&[][..], Vec::as_slice);
        let notice = self.notices.get(self.tab).and_then(Option::as_deref);
        let zen_view = self.zen
            && self.tab != HELP
            && !self.setup
            && !matches!(self.status, BackendStatus::Setup(_));
        View {
            tab: self.tab,
            zen: self.zen,
            zen_cover: self.zen_cover,
            rail_selection: self.rail,
            rail_focused: self.rail_focused,
            mode: if zen_view && self.input.mode() == "NORMAL" {
                "ZEN"
            } else {
                self.input.mode()
            },
            editor: self.input.editor(),
            status: &self.status,
            playback: &self.playing.snapshot,
            elapsed: self.playing.position(now),
            lyrics: &self.lyrics,
            rows,
            selected: self.selected[self.tab],
            query: if self.tab == PLAYLISTS {
                &self.library.playlist_query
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
                || self.album.loading
                || self.playlist.loading
                || self.overlay_art.loading,
            spinner: self.spinner_frame.map(|index| SPINNER_FRAMES[index]),
            buffering: !matches!(self.buffer, BufferState::Idle),
            loading_media: self.loading_media,
            playlist_title: self.playlist_context().map(|list| list.title.as_str()),
            playlist_label: "PLAYLIST",
            album_title: self.album_title(),
            lists_title: self.library.album_view.as_ref().map(|view| {
                if view.album.title.is_empty() {
                    "Album"
                } else {
                    view.album.title.as_str()
                }
            }),
            lists_hint: self.library.album_view.as_ref().map(|view| {
                if view.loading {
                    "loading… · F favorite · Esc back"
                } else if view.error.is_some() {
                    "load failed · r retry · Esc back"
                } else {
                    "F favorite · Esc back"
                }
            }),
            album_art: self.album.art.as_deref(),
            playlist_art: self.playlist_context().and(self.playlist.art.as_deref()),
            album_loading: self.album.loading,
            playlist_loading: self.playlist_context().is_some() && self.playlist.loading,
            image_picker: self.image_picker.as_ref(),
            confirm_clear: self.input.confirming(),
            show_setup: self.setup,
            vim_keymap: self.input.help(),
            help_offset: self.help_offset,
            focused_track: self.focused_track_view(),
            track_overlay: self.track_overlay_view(),
        }
    }

    fn focused_track_view(&self) -> Option<FocusedTrack<'_>> {
        if !matches!(self.tab, SEARCH | QUEUE | PLAYLISTS | ALBUMS) {
            return None;
        }
        let track = self.selected_track()?;
        Some(FocusedTrack {
            title: &track.title,
            artist: &track.artist,
            album: &track.album,
            duration: track.duration,
            playable: track.playable,
        })
    }

    fn track_overlay_view(&self) -> Option<TrackOverlay<'_>> {
        let overlay = self.info_overlay.as_ref()?;
        let cover_url = self.resolve_track_cover(&overlay.track);
        let art = self.overlay_art.art.as_deref().or_else(|| {
            cover_url.as_deref().and_then(|url| {
                if self.album.url.as_deref() == Some(url) {
                    self.album.art.as_deref()
                } else if self.playlist.url.as_deref() == Some(url) {
                    self.playlist.art.as_deref()
                } else {
                    None
                }
            })
        });
        Some(TrackOverlay {
            title: &overlay.track.title,
            artist: &overlay.track.artist,
            album: &overlay.track.album,
            duration: overlay.track.duration,
            playable: overlay.track.playable,
            liked: self.track_liked_state(&overlay.track),
            source: &overlay.source,
            quality: self.playing.snapshot.quality.as_ref().filter(|_| {
                self.playing
                    .snapshot
                    .track
                    .as_ref()
                    .is_some_and(|track| track.id == overlay.track.id)
            }),
            art,
        })
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        let mut dirty = false;
        for (url, ok) in self.covers.poll() {
            dirty |= self.album.complete(&url, ok, &self.covers);
            dirty |= self.playlist.complete(&url, ok, &self.covers);
            dirty |= self.overlay_art.complete(&url, ok, &self.covers);
        }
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
                self.in_flight_poll = false;
                self.loading_media = false;
                self.in_flight_toggle = false;
                if work.epoch == self.epoch {
                    self.complete(work, result, now);
                }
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
            let mut is_poll = false;
            let work = self.jobs.pop_front().or_else(|| {
                let poll = now >= self.next_poll
                    && self.probed
                    && !matches!(
                        self.status,
                        BackendStatus::Setup(_) | BackendStatus::Checking
                    );
                is_poll = poll;
                poll.then_some(Work {
                    request: Request::State,
                    generation: 0,
                    epoch: self.epoch,
                })
            });
            if let Some(work) = work {
                if matches!(work.request, Request::State) {
                    self.next_poll = now + POLL;
                }
                let is_toggle = matches!(work.request, Request::Pause | Request::Resume);
                let loads_media = work.request.loads_media();
                let changes_media = changes_media(&work.request);
                if self
                    .send
                    .as_ref()
                    .is_some_and(|send| send.send(work).is_ok())
                {
                    self.in_flight = true;
                    self.in_flight_poll = is_poll;
                    self.loading_media = loads_media;
                    self.playing.media_transition |= changes_media;
                    self.in_flight_toggle = is_toggle;
                } else {
                    self.next_poll = now + POLL;
                    self.disconnect_worker();
                }
                if !is_poll {
                    dirty = true;
                }
            }
        }
        let working = (self.in_flight && !self.in_flight_poll)
            || !self.jobs.is_empty()
            || self.album.loading
            || self.playlist.loading
            || self.overlay_art.loading;
        let next_frame = if working {
            let since = *self.activity_since.get_or_insert(now);
            let elapsed = now.saturating_duration_since(since);
            (elapsed >= SPINNER_DELAY).then(|| {
                ((elapsed - SPINNER_DELAY).as_millis() / SPINNER_STEP.as_millis()) as usize
                    % SPINNER_FRAMES.len()
            })
        } else {
            self.activity_since = None;
            None
        };
        if next_frame != self.spinner_frame {
            self.spinner_frame = next_frame;
            dirty = true;
        }
        if self.session.due(now) {
            self.session
                .flush(|| self.playing.session_snapshot(now, self.desired_volume));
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

    fn is_zen_active(&self) -> bool {
        self.zen
            && self.tab != HELP
            && !self.setup
            && !matches!(self.status, BackendStatus::Setup(_))
            && self.info_overlay.is_none()
            && self.input.editor().is_none()
            && !self.input.confirming()
    }

    fn zen_key_action(&self, key: KeyEvent) -> Option<Action> {
        match normalize(key.code, key.modifiers) {
            (KeyCode::Char(':'), KeyModifiers::NONE) => None,
            (KeyCode::Char(' '), KeyModifiers::NONE) => Some(Action::Toggle),
            (KeyCode::Char('h'), KeyModifiers::NONE)
            | (KeyCode::Char('['), KeyModifiers::NONE)
            | (KeyCode::Left, _) => Some(Action::Prev(1)),
            (KeyCode::Char('l'), KeyModifiers::NONE)
            | (KeyCode::Char(']'), KeyModifiers::NONE)
            | (KeyCode::Right, _) => Some(Action::Next(1)),
            (KeyCode::Char('j'), KeyModifiers::NONE)
            | (KeyCode::Char('-'), KeyModifiers::NONE)
            | (KeyCode::Down, _) => Some(Action::AdjustVolume(-5)),
            (KeyCode::Char('k'), KeyModifiers::NONE)
            | (KeyCode::Char('+'), KeyModifiers::NONE)
            | (KeyCode::Char('='), KeyModifiers::NONE)
            | (KeyCode::Up, _) => Some(Action::AdjustVolume(5)),
            (KeyCode::Char('h'), KeyModifiers::SHIFT) => Some(Action::AdjustSeek(-5)),
            (KeyCode::Char('l'), KeyModifiers::SHIFT) => Some(Action::AdjustSeek(5)),
            (KeyCode::Tab, KeyModifiers::NONE) => Some(Action::ZenFace),
            (KeyCode::Char('z'), KeyModifiers::NONE) | (KeyCode::Esc, KeyModifiers::NONE) => {
                Some(Action::Back)
            }
            (KeyCode::Char('?'), KeyModifiers::NONE) => Some(Action::Tab(HELP)),
            (KeyCode::Char('v'), KeyModifiers::NONE) => Some(Action::Info),
            (KeyCode::Char('y'), KeyModifiers::NONE) => Some(Action::Copy),
            (KeyCode::Char('y'), KeyModifiers::SHIFT) => Some(Action::CopyDetails),
            (KeyCode::Char('f'), KeyModifiers::NONE) => Some(Action::Like),
            (KeyCode::Char('r'), KeyModifiers::NONE) => Some(Action::Refresh),
            (KeyCode::Char('q'), KeyModifiers::NONE) => Some(Action::Quit),
            _ => Some(Action::None),
        }
    }

    pub fn key(&mut self, key: KeyEvent) {
        if self.is_zen_active() {
            if key.kind == KeyEventKind::Release {
                return;
            }
            if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                self.action(Action::Quit);
                return;
            }
            if let Some(action) = self.zen_key_action(key) {
                self.action(action);
                return;
            }
        }
        if self.tab == HELP
            && self.input.editor().is_none()
            && key.code == KeyCode::Char('q')
            && key.modifiers == KeyModifiers::NONE
        {
            if self.input.confirming() {
                self.input.cancel();
                return;
            }
            self.input.cancel();
            self.action(Action::Back);
            return;
        }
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

    pub(crate) fn disable_resume(&mut self) {
        self.session.resume_enabled = false;
        self.session.pending_restore = None;
        self.session.notice = None;
    }

    pub(crate) fn busy(&self) -> bool {
        self.in_flight || !self.jobs.is_empty()
    }

    pub(crate) fn clear_error(&mut self) {
        self.last_error = None;
    }

    pub(crate) fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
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
        self.epoch = self.epoch.wrapping_add(1);
        self.zen = false;
        self.zen_cover = false;
        self.status = BackendStatus::Setup(reason);
        self.probed = false;
        self.session.ready = false;
        self.session.save_at = None;
        self.desired_paused = None;
        self.desired_volume = None;
        self.activity_since = None;
        self.spinner_frame = None;
        self.jobs.clear();
        self.library.lists_opened = false;
        self.playing.snapshot = Playback::default();
        self.playing.media_transition = false;
        self.playing.seek_pending = false;
        self.lyrics.clear();
        self.songs.clear();
        self.playing.queue.clear();
        self.library.daily.clear();
        self.library.favorites.clear();
        self.library.saved_playlists.clear();
        self.library.saved_albums.clear();
        self.library.album_view = None;
        self.library.playlists.clear();
        self.known_songs.clear();
        self.liked_ids.clear();
        self.liked_loaded = false;
        self.info_overlay = None;
        self.last_played = None;
        self.cancel_flow();
        self.playing.playlist_source = None;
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
        self.in_flight_poll = false;
        self.loading_media = false;
        self.in_flight_toggle = false;
        self.playing.media_transition = false;
        self.playing.seek_pending = false;
        self.activity_since = None;
        self.spinner_frame = None;
        self.desired_paused = None;
        self.desired_volume = None;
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
                self.in_flight_poll = false;
                self.in_flight_toggle = false;
                self.activity_since = None;
                self.spinner_frame = None;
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
            | Request::LikedIds
            | Request::RestoreSession(_)
            | Request::Search(_)
            | Request::SearchPlaylist(_)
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
        if matches!(
            request,
            Request::Play(_)
                | Request::StartDaily(_)
                | Request::StartPlaylist(_)
                | Request::StartAlbum(_)
                | Request::PlayStandalone(..)
                | Request::Add(_)
                | Request::Clear
                | Request::AppendPlaylist(_)
                | Request::AppendAlbum(_)
        ) {
            self.session.superseded = true;
            self.session.pending_restore = None;
            self.session.ready = true;
            self.jobs
                .retain(|job| !matches!(job.request, Request::RestoreSession(_)));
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
            epoch: self.epoch,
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
            epoch: self.epoch,
        });
    }

    fn complete(&mut self, work: Work, result: Result<Reply, Error>, now: Instant) {
        use Request::*;
        let request = work.request;
        let generation = work.generation;
        if (matches!(request, Search(_)) && generation != self.generation)
            || (matches!(request, SearchPlaylist(_))
                && generation != self.library.playlist_generation)
            || matches!(&request, Lyrics(id) if self.playing.snapshot.track.as_ref().is_none_or(|track| track.like_id() != id))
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
                    if self.session.resume_enabled
                        && !self.session.superseded
                        && let Some(session) = self.session.pending_restore.take()
                    {
                        self.daily_autoplay_done = true;
                        self.enqueue(RestoreSession(session), 0);
                    } else {
                        self.session.ready = true;
                        if let Some(msg) = self.session.notice.take() {
                            self.message = Some(msg);
                        }
                        self.maybe_autoplay_daily();
                    }
                    self.refresh_state();
                    self.enqueue(LikedIds, 0);
                    if matches!(self.tab, PLAYLISTS | ALBUMS) {
                        self.load_lists();
                    }
                }
            }
            (RestoreSession(session), Ok(Reply::State(state))) => {
                if !self.session.superseded {
                    self.playing.playlist_source = session.playlist_source;
                    self.session.ready = true;
                    self.update_snapshot(*state, now);
                    self.session.save_at = None;
                    self.message = Some(if self.playing.snapshot.track.is_some() {
                        "Resumed last session · Space to play".into()
                    } else {
                        "Resumed last queue".into()
                    });
                }
            }
            (State, Ok(Reply::State(state))) => self.update_snapshot(*state, now),
            (Search(_), Ok(Reply::Tracks(tracks))) => {
                self.remember_tracks(&tracks);
                self.songs = tracks;
                self.notices[SEARCH] = self.songs.is_empty().then_some("No matching songs".into());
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
                    .library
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
                    .library
                    .album_view
                    .as_mut()
                    .filter(|view| view.generation == generation)
                {
                    if view.album.id.is_empty()
                        && let Some(id) = resolved_id
                    {
                        view.album.id = id;
                    }
                    if view.album.title.is_empty()
                        && let Some(title) = tracks
                            .iter()
                            .find(|track| !track.album.is_empty())
                            .map(|track| track.album.clone())
                    {
                        view.album.title = title;
                    }
                    if non_empty_cover(view.album.cover.as_deref()).is_none()
                        && resolved_cover.is_some()
                    {
                        view.album.cover.clone_from(&resolved_cover);
                    }
                    view.tracks = tracks;
                    view.loading = false;
                    view.error = None;
                    if !album_id.is_empty() && resolved_cover.is_some() {
                        for saved in &mut self.library.saved_albums {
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
                    .library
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
                    self.message = Some("Album saved; refreshing saved albums".into());
                    self.enqueue(Request::SavedAlbums, 0);
                } else {
                    if !self
                        .library
                        .saved_albums
                        .iter()
                        .any(|saved| saved.id == album.id)
                    {
                        self.library.saved_albums.push(album);
                    }
                    self.message = Some("Album added to saved albums".into());
                    self.update_rows();
                }
            }
            (Daily, Ok(Reply::Tracks(tracks))) => {
                self.remember_tracks(&tracks);
                self.library.daily = tracks;
                self.list_notice(
                    0,
                    self.library
                        .daily
                        .is_empty()
                        .then_some("No daily recommendations".into()),
                );
                if let PlaybackFlow::LoadingDaily { auto, ticket } = self.flow
                    && generation == ticket
                {
                    if !self.library.daily.is_empty() {
                        let started = self.library.daily.clone();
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
                self.library.favorites = lists;
                self.list_notice(
                    1,
                    self.library
                        .favorites
                        .is_empty()
                        .then_some("No favorite playlist".into()),
                );
                if let PlaybackFlow::LoadingLikedList { ticket } = self.flow
                    && generation == ticket
                {
                    if let Some(list) = self.library.favorites.first().cloned() {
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
                self.library.saved_playlists = lists;
                self.list_notice(
                    2,
                    self.library
                        .saved_playlists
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
                self.library.saved_albums = albums;
                self.list_notice(
                    3,
                    self.library
                        .saved_albums
                        .is_empty()
                        .then_some("No saved albums".into()),
                );
                self.update_rows();
            }
            (SearchPlaylist(_), Ok(Reply::Playlists(lists))) => {
                self.library.playlists = lists;
                self.list_notice(
                    4,
                    self.library
                        .playlists
                        .is_empty()
                        .then_some("No matching playlists".into()),
                );
                self.update_rows();
            }
            (Lyrics(_), Ok(Reply::Lyrics(lyrics))) => self.lyrics = lyrics,
            (Volume(volume), Ok(Reply::Ack)) => {
                self.playing.snapshot.volume = volume;
                self.finish_volume();
                self.refresh_state();
            }
            (Seek(_), Ok(Reply::Ack)) => {
                self.playing.seek_pending = true;
                self.refresh_state();
            }
            (Pause | Resume, Ok(Reply::Ack)) => self.refresh_state(),
            (Play(track), Ok(Reply::Ack)) => {
                self.cancel_buffering();
                self.last_played = Some(track);
                self.set_playlist_source(None);
                self.refresh_state();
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
                            &self.library.daily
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
            }
            (Like(id, liked), Ok(Reply::Ack)) => {
                if !self.has_pending_like(&id) {
                    self.apply_liked_id(&id, liked);
                    if self
                        .playing
                        .snapshot
                        .track
                        .as_ref()
                        .is_some_and(|track| track.like_id() == id)
                    {
                        self.playing.snapshot.liked = Some(liked);
                    }
                    self.update_rows();
                }
                self.message = Some(if liked {
                    "Added to liked songs".into()
                } else {
                    "Removed from liked songs".into()
                });
            }
            (LikedIds, Ok(Reply::LikedIds(Some(ids)))) => {
                self.liked_ids = ids;
                self.liked_loaded = true;
                for job in &self.jobs {
                    if let Request::Like(id, liked) = &job.request {
                        if *liked {
                            self.liked_ids.insert(id.clone());
                        } else {
                            self.liked_ids.remove(id);
                        }
                    }
                }
                if let Some(track) = self.playing.snapshot.track.as_ref()
                    && !track.like_id().is_empty()
                {
                    self.playing.snapshot.liked = Some(self.liked_ids.contains(track.like_id()));
                }
                self.update_rows();
            }
            (LikedIds, Ok(Reply::LikedIds(None))) => {
                self.liked_ids.clear();
                self.liked_loaded = false;
                self.update_rows();
            }
            (StartAlbum(_), Ok(Reply::Ack)) => {
                self.message = Some("Album started in sequential mode".into());
                self.last_played = None;
                self.set_playlist_source(None);
                self.refresh_state();
            }
            (PlayStandalone(..), Ok(Reply::Ack)) => {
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
            }
            (Next(..) | Prev(..), Ok(Reply::Ack)) => {
                self.last_played = None;
                self.refresh_state();
            }
            (Clear, Ok(Reply::Ack)) => {
                self.set_playlist_source(None);
                self.message = Some("Queue updated".into());
                self.refresh_state();
            }
            (
                Add(_) | Remove(_) | Move(_, _) | AppendPlaylist(_) | AppendAlbum(_),
                Ok(Reply::Ack),
            ) => {
                self.message = Some("Queue updated".into());
                self.refresh_state();
            }
            (ToggleLike(_), Ok(Reply::Liked(id, liked))) => {
                self.apply_liked_id(&id, liked);
                if self
                    .playing
                    .snapshot
                    .track
                    .as_ref()
                    .is_some_and(|track| track.like_id() == id)
                {
                    self.playing.snapshot.liked = Some(liked);
                }
                self.update_rows();
                self.message = Some(if liked {
                    "Added to liked songs".into()
                } else {
                    "Removed from liked songs".into()
                });
            }
            (request, Err(error)) => self.failure(&request, generation, error, now),
            _ => {
                self.last_error = Some("Unexpected backend reply".into());
                self.message = Some("Unexpected backend reply".into());
            }
        }
    }

    fn failure(&mut self, request: &Request, generation: u64, error: Error, now: Instant) {
        let text = error.to_string();
        if !matches!(request, Request::State) {
            self.last_error = Some(text.clone());
        }
        if let Error::Setup(reason) = error {
            self.enter_setup(reason);
            return;
        }
        if matches!(
            request,
            Request::Play(_)
                | Request::PlayStandalone(..)
                | Request::StartDaily(_)
                | Request::StartPlaylist(_)
                | Request::StartAlbum(_)
                | Request::Next(..)
                | Request::Prev(..)
                | Request::Remove(_)
                | Request::Clear
        ) {
            self.refresh_state();
        }
        match request {
            Request::Probe => self.status = BackendStatus::Error(text),
            Request::RestoreSession(_) => {
                self.session.ready = true;
                self.refresh_state();
                self.message = Some(format!("Session resume failed: {text}"));
            }
            Request::State => {
                self.playing.seek_pending = false;
                let transient = matches!(
                    &error,
                    Error::Timeout(_)
                        | Error::Process(_)
                        | Error::Exit(_)
                        | Error::InvalidResponse(_)
                );
                if transient
                    && self.playing.snapshot.playing
                    && matches!(self.buffer, BufferState::Idle)
                {
                    self.pause_for_buffer(now, "Network stall detected: paused for buffering");
                }
                self.status = BackendStatus::Error(text);
            }
            Request::Search(_) => self.notices[SEARCH] = Some(text),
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
            Request::PlayStandalone(..) => {
                if matches!(
                    &self.flow,
                    PlaybackFlow::Shuffle(session) if session.ticket == generation
                ) {
                    self.flow = PlaybackFlow::Idle;
                    if self.playing.snapshot.track.is_none() {
                        self.set_playlist_source(None);
                    }
                }
                self.message = Some(text);
            }
            Request::AlbumTracks(_) => {
                if let Some(view) = self
                    .library
                    .album_view
                    .as_mut()
                    .filter(|view| view.generation == generation)
                {
                    view.loading = false;
                    view.error = Some(text.clone());
                    self.update_rows();
                    self.message = Some(format!("Album: {text}"));
                }
            }
            Request::FavoriteAlbum(_) => {
                self.message = Some(format!("Favorite album: {text}"));
            }
            Request::Like(id, liked) => {
                if !self.has_pending_like(id) {
                    if *liked {
                        self.liked_ids.remove(id);
                    } else if self.liked_loaded {
                        self.liked_ids.insert(id.clone());
                    }
                    if self
                        .playing
                        .snapshot
                        .track
                        .as_ref()
                        .is_some_and(|track| track.like_id() == id)
                        && self.playing.snapshot.liked == Some(*liked)
                    {
                        self.playing.snapshot.liked = Some(!liked);
                    }
                    self.update_rows();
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
                    self.selected[QUEUE] = (*from).min(self.playing.queue.len().saturating_sub(1));
                }
                self.message = Some(text);
            }
            Request::Lyrics(_) => self.message = Some(format!("Lyrics: {text}")),
            Request::Volume(_) => {
                self.finish_volume();
                self.message = Some(text);
            }
            _ => self.message = Some(text),
        }
    }

    fn list_notice(&mut self, index: usize, notice: Option<String>) {
        self.library.list_errors[index] = notice;
        let tab = if index == 3 { ALBUMS } else { PLAYLISTS };
        let slots: &[usize] = if tab == ALBUMS { &[3] } else { &[0, 1, 2, 4] };
        let line = slots
            .iter()
            .filter_map(|slot| self.library.list_errors[*slot].as_deref())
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

    fn update_snapshot(&mut self, snapshot: PlaybackSnapshot, now: Instant) {
        self.playing.media_transition = false;
        let PlaybackSnapshot {
            playback,
            queue,
            disconnected,
        } = snapshot;
        if self.playing.queue != queue {
            self.remember_tracks(&queue);
            self.playing.queue = queue;
            self.session.mark_dirty(now);
        }
        self.update_playback(playback, now);
        if disconnected {
            self.status = BackendStatus::Error("mpv disconnected".into());
        }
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
        let changed_track = match (&self.playing.snapshot.track, &playback.track) {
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
        if let (Some(track), Some(liked)) = (&playback.track, playback.liked)
            && !track.like_id().is_empty()
        {
            if let Some(pending) = self.pending_like(track.like_id()) {
                playback.liked = Some(pending);
            } else if self.liked_loaded {
                self.apply_liked_id(track.like_id(), liked);
            }
        }
        let changed_index = self.playing.snapshot.queue_index != playback.queue_index;
        let changed_volume = self.playing.snapshot.volume != playback.volume;
        if std::mem::take(&mut self.playing.seek_pending)
            && !changed_track
            && playback.track.is_some()
        {
            self.playing.seek_serial = self.playing.seek_serial.wrapping_add(1);
        }
        self.playing.snapshot = playback;
        self.playing.sampled = now;
        self.observe_progress(now);
        self.update_daily_chain(now);
        self.update_shuffle_session(now);
        self.update_rows();
        self.prefetch_upcoming_covers();
        if changed_track || changed_index || changed_volume {
            self.session.mark_dirty(now);
        }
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
        let Some(track) = self.playing.snapshot.track.as_ref() else {
            if *last_seen || (*seen && self.playing.snapshot.queue_len == Some(0)) {
                self.finish_daily_chain();
            } else if grace.is_some_and(|until| now >= until) {
                self.flow = PlaybackFlow::Idle;
            }
            return;
        };
        let is_daily = self
            .library
            .daily
            .iter()
            .any(|daily| same_track(daily, track));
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
            && !self.playing.snapshot.playing
            && track.duration > 0.0
            && self.playing.snapshot.position >= (track.duration - 0.75).max(0.0)
        {
            self.finish_daily_chain();
        }
    }

    fn observe_progress(&mut self, now: Instant) {
        if !matches!(self.buffer, BufferState::Idle)
            || !self.playing.snapshot.playing
            || self.playing.snapshot.track.is_none()
            || self.near_end()
        {
            if !self.playing.snapshot.playing {
                self.progress = None;
            }
            return;
        }
        let position = self.playing.snapshot.position;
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
            BufferState::Idle => false,
            BufferState::Paused { retry_at, position } => {
                if now >= retry_at {
                    self.buffer = BufferState::Probing {
                        deadline: now + RESUME_GRACE,
                        position,
                    };
                    self.enqueue(Request::Resume, BUFFER_TOGGLE);
                    self.message = Some("Probing network after buffer…".into());
                    true
                } else {
                    false
                }
            }
            BufferState::Probing { deadline, position } => {
                if self.playing.snapshot.playing && self.playing.snapshot.position > position + 0.25
                {
                    self.buffer = BufferState::Idle;
                    self.progress = Some(ProgressSample {
                        position: self.playing.snapshot.position,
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
            position: self.playing.snapshot.position,
        };
        self.progress = None;
        self.enqueue(Request::Pause, BUFFER_TOGGLE);
        self.message = Some(message.into());
    }

    fn cancel_buffering(&mut self) {
        self.buffer = BufferState::Idle;
        self.progress = None;
        self.jobs.retain(|job| {
            job.generation != BUFFER_TOGGLE
                || !matches!(job.request, Request::Pause | Request::Resume)
        });
    }

    fn near_end(&self) -> bool {
        self.playing.snapshot.track.as_ref().is_some_and(|track| {
            track.duration > 0.0 && self.playing.snapshot.position >= track.duration - 1.0
        })
    }

    fn finish_daily_chain(&mut self) {
        self.message = Some("Daily finished. Starting liked playlist in shuffle mode.".into());
        self.play_liked();
    }

    fn set_playlist_source(&mut self, playlist: Option<Playlist>) {
        if self.playing.playlist_source != playlist {
            self.playing.playlist_source = playlist;
            self.update_rows();
            self.session.mark_dirty(Instant::now());
        }
    }

    fn active_playing_playlist(&self) -> Option<&Playlist> {
        self.playing.snapshot.track.as_ref()?;
        self.playing.playlist_source.as_ref()
    }

    fn active_playlist_id(&self) -> Option<&str> {
        self.active_playing_playlist()
            .map(|list| list.id.as_str())
            .filter(|id| !id.is_empty())
    }

    fn playlist_context(&self) -> Option<&Playlist> {
        if self.tab == PLAYLISTS {
            return self
                .library
                .playlist_entry(self.selected[PLAYLISTS])
                .and_then(|entry| match entry {
                    ListEntry::Favorite(index) => self.library.favorites.get(index),
                    ListEntry::SavedPlaylist(index) => self.library.saved_playlists.get(index),
                    ListEntry::SearchPlaylist(index) => self.library.playlists.get(index),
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
                self.library
                    .album_view
                    .as_ref()
                    .filter(|view| view.album.id == track.album_id)
                    .and_then(|view| non_empty_cover(view.album.cover.as_deref()))
                    .or_else(|| {
                        self.library
                            .saved_albums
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
                .library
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
                .library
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
        if self.tab == ALBUMS && !self.zen {
            self.library
                .album_view
                .as_ref()
                .map(|view| view.album.title.as_str())
                .or_else(|| {
                    self.library
                        .saved_albums
                        .get(self.selected[ALBUMS])
                        .map(|album| album.title.as_str())
                })
        } else {
            self.playing
                .snapshot
                .track
                .as_ref()
                .map(|track| track.title.as_str())
        }
    }

    fn album_cover(&self) -> Option<String> {
        if self.tab == ALBUMS && !self.zen {
            if let Some(view) = self.library.album_view.as_ref() {
                return self.resolve_album_cover(&view.album, Some(&view.tracks));
            }
            return self
                .library
                .saved_albums
                .get(self.selected[ALBUMS])
                .and_then(|album| self.resolve_album_cover(album, None));
        }
        self.playing
            .snapshot
            .track
            .as_ref()
            .and_then(|track| self.resolve_track_cover(track))
    }

    fn update_art(&mut self) {
        let album_url = self.album_cover();
        self.album.select(album_url.as_deref(), &self.covers);
        let playlist_url = self
            .playlist_context()
            .and_then(|list| non_empty_cover(list.cover.as_deref()))
            .map(str::to_owned);
        self.playlist.select(playlist_url.as_deref(), &self.covers);
        let overlay_url = self
            .info_overlay
            .as_ref()
            .and_then(|overlay| self.resolve_track_cover(&overlay.track));
        self.overlay_art
            .select(overlay_url.as_deref(), &self.covers);
    }

    fn prefetch_upcoming_covers(&self) {
        let start = self
            .playing
            .snapshot
            .queue_index
            .or_else(|| {
                self.playing.snapshot.track.as_ref().and_then(|current| {
                    self.playing
                        .queue
                        .iter()
                        .position(|track| same_track(track, current))
                })
            })
            .unwrap_or(0);
        let mut seen_albums = HashSet::new();
        let mut seen_urls = HashSet::new();
        let current = self.playing.snapshot.track.iter();
        let upcoming = self.playing.queue.iter().skip(start).take(4);
        for track in current.chain(upcoming) {
            if !track.album_id.is_empty() && !seen_albums.insert(track.album_id.as_str()) {
                continue;
            }
            let Some(url) = self.resolve_track_cover(track) else {
                continue;
            };
            if seen_urls.insert(url.clone()) {
                let _ = self.covers.request(&url, false);
            }
        }
    }

    fn update_rows(&mut self) {
        let current = self.playing.snapshot.track.clone();
        self.rows[SEARCH] = self
            .songs
            .iter()
            .map(|song| {
                let mut row = song_row(song, self.is_liked(song));
                row.current = current
                    .as_ref()
                    .is_some_and(|playing| same_track(song, playing));
                row
            })
            .collect();
        self.rows[QUEUE] =
            self.playing
                .queue
                .iter()
                .enumerate()
                .map(|(index, track)| {
                    let mut row = song_row(track, self.is_liked(track));
                    row.current = self.playing.snapshot.queue_index.map_or_else(
                        || {
                            self.playing.snapshot.track.as_ref().is_some_and(|current| {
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
        let mut playlist_rows = Vec::with_capacity(self.library.playlist_len());
        for index in 0..self.library.playlist_len() {
            let row = match self.library.playlist_entry(index) {
                Some(ListEntry::Daily(index)) => self.library.daily.get(index).map(|track| {
                    let mut row = song_row(track, self.is_liked(track));
                    row.current = self
                        .playing
                        .snapshot
                        .track
                        .as_ref()
                        .is_some_and(|current| same_track(track, current));
                    row
                }),
                Some(ListEntry::Favorite(index)) => self
                    .library
                    .favorites
                    .get(index)
                    .map(|list| mark_playlist(list, "Liked playlist · random")),
                Some(ListEntry::SavedPlaylist(index)) => self
                    .library
                    .saved_playlists
                    .get(index)
                    .map(|list| mark_playlist(list, "Saved playlist · sequential")),
                Some(ListEntry::SearchPlaylist(index)) => self
                    .library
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
        self.rows[ALBUMS] = if let Some(view) = self.library.album_view.as_ref() {
            view.tracks
                .iter()
                .map(|track| {
                    let mut row = song_row(track, self.is_liked(track));
                    row.current = current
                        .as_ref()
                        .is_some_and(|playing| same_track(track, playing));
                    row
                })
                .collect()
        } else {
            self.library.saved_albums.iter().map(album_row).collect()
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
            || self.session.pending_restore.is_some()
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
        if self.library.daily.is_empty() {
            self.flow = PlaybackFlow::LoadingDaily {
                auto: false,
                ticket,
            };
            self.enqueue(Request::Daily, ticket);
        } else {
            let tracks = self.library.daily.clone();
            self.flow = PlaybackFlow::StartingDaily {
                auto: false,
                tracks: tracks.clone(),
                ticket,
            };
            self.enqueue(Request::StartDaily(tracks), ticket);
        }
    }

    fn play_liked(&mut self) {
        if let Some(list) = self.library.favorites.first().cloned() {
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
        let Some(track) = self.playing.snapshot.track.clone() else {
            self.message = Some("Nothing is playing".into());
            return;
        };
        if track.album_id.is_empty() && track.album.is_empty() {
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
        self.library.album_generation = self.library.album_generation.wrapping_add(1);
        let generation = self.library.album_generation;
        self.library.album_view = Some(AlbumView {
            album: album.clone(),
            tracks: Vec::new(),
            loading: true,
            error: None,
            generation,
        });
        self.selected[ALBUMS] = 0;
        self.switch_tab(ALBUMS);
        self.update_rows();
        let title = if album.title.is_empty() {
            "Album"
        } else {
            album.title.as_str()
        };
        self.message = Some(format!("Loading album: {title}"));
        self.enqueue(Request::AlbumTracks(album), generation);
    }

    fn close_album_view(&mut self) {
        if self.library.album_view.take().is_some() {
            self.selected[ALBUMS] = 0;
            if !self.library.lists_opened {
                self.load_lists();
            } else {
                self.update_rows();
                self.update_art();
            }
        }
    }

    fn is_liked(&self, track: &Track) -> Option<bool> {
        (self.liked_loaded && !track.like_id().is_empty())
            .then(|| self.liked_ids.contains(track.like_id()))
    }

    fn track_liked_state(&self, track: &Track) -> Option<bool> {
        if track.like_id().is_empty() {
            return None;
        }
        if self
            .playing
            .snapshot
            .track
            .as_ref()
            .is_some_and(|playing| playing.like_id() == track.like_id())
            && self.playing.snapshot.liked.is_some()
        {
            return self.playing.snapshot.liked;
        }
        self.is_liked(track)
    }

    fn apply_liked_id(&mut self, id: &str, liked: bool) {
        if liked {
            self.liked_ids.insert(id.to_owned());
        } else {
            self.liked_ids.remove(id);
        }
    }

    fn has_pending_like(&self, id: &str) -> bool {
        self.jobs
            .iter()
            .any(|job| matches!(&job.request, Request::Like(other, _) if other == id))
    }

    fn pending_like(&self, id: &str) -> Option<bool> {
        self.jobs.iter().rev().find_map(|job| match &job.request {
            Request::Like(other, liked) if other == id => Some(*liked),
            _ => None,
        })
    }

    fn set_track_like(&mut self, track: &Track, liked: bool) {
        let id = track.like_id().to_owned();
        if self.liked_loaded {
            self.apply_liked_id(&id, liked);
        }
        if self
            .playing
            .snapshot
            .track
            .as_ref()
            .is_some_and(|current| current.like_id() == id)
        {
            self.playing.snapshot.liked = Some(liked);
        }
        self.update_rows();
        self.message = Some(if liked {
            "Adding to liked songs…".into()
        } else {
            "Removing from liked songs…".into()
        });
        self.enqueue(Request::Like(id, liked), 0);
    }

    fn toggle_like(&mut self) {
        let Some(track) = self.playing.snapshot.track.clone() else {
            self.message = Some("Nothing is playing".into());
            return;
        };
        if track.like_id().is_empty() {
            self.message = Some("Current track has no ID".into());
            return;
        }
        let liked = !self.track_liked_state(&track).unwrap_or(false);
        self.set_track_like(&track, liked);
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
        self.next_shuffle_track(now, false);
    }

    fn next_shuffle_track(&mut self, now: Instant, paused: bool) {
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
        self.enqueue(Request::PlayStandalone(track, paused), ticket);
    }

    fn update_shuffle_session(&mut self, now: Instant) {
        let PlaybackFlow::Shuffle(session) = &mut self.flow else {
            return;
        };
        let expected = session.expected.clone();
        let seen = session.seen;
        let grace = session.grace;
        let Some(track) = self.playing.snapshot.track.clone() else {
            if seen {
                self.next_shuffle_track(now, false);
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
            if !self.playing.snapshot.playing
                && track.duration > 0.0
                && self.playing.snapshot.position >= (track.duration - 0.75).max(0.0)
            {
                self.next_shuffle_track(now, false);
            }
        } else if seen {
            self.next_shuffle_track(now, false);
        } else if grace.is_none_or(|until| now >= until) {
            self.flow = PlaybackFlow::Idle;
        }
    }

    fn load_lists(&mut self) {
        self.library.lists_opened = true;
        self.enqueue(Request::Daily, self.flow_ticket);
        self.enqueue(Request::Favorites, self.flow_ticket);
        self.enqueue(Request::SavedPlaylists, 0);
        self.enqueue(Request::SavedAlbums, 0);
    }

    fn switch_tab(&mut self, tab: usize) {
        let previous = self.tab;
        self.info_overlay = None;
        self.tab = tab;
        if tab != HELP && previous != HELP {
            self.zen = false;
        }
        if tab == HELP && previous != HELP {
            self.help_return = previous;
        }
        self.rail = tab;
        self.rail_focused = false;
        if tab == HELP && self.help_offset != 0 {
            self.help_offset = self.help_offset.min(self.help_max_offset());
        }
        if matches!(tab, PLAYLISTS | ALBUMS) && !self.library.lists_opened {
            self.load_lists();
        }
        self.update_rows();
    }

    fn help_max_offset(&self) -> usize {
        let (width, height) = self.viewport;
        ui::help_max_offset(
            self.input.help(),
            height,
            width,
            &self.status,
            self.notices[HELP].as_deref(),
            self.message.as_deref(),
        )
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
        if self.setup || matches!(self.status, BackendStatus::Setup(_)) {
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
        if matches!(
            action,
            Action::Tab(_)
                | Action::Cycle(_)
                | Action::Enter
                | Action::Command(_)
                | Action::Search(_)
        ) {
            self.info_overlay = None;
        }
        if self.info_overlay.is_some()
            && matches!(
                action,
                Action::Move(_)
                    | Action::First
                    | Action::Last
                    | Action::Goto(_)
                    | Action::HalfPage(_)
                    | Action::FocusRail
                    | Action::FocusMain
            )
        {
            return;
        }
        match action {
            Action::None => {}
            Action::Quit => self.quit_app(),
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
                    ui::help_page_size(
                        height,
                        width,
                        &self.status,
                        self.notices[HELP].as_deref(),
                        self.message.as_deref(),
                    )
                } else {
                    let notice = if self.tab == 0 {
                        None
                    } else {
                        self.notices[self.tab].as_deref()
                    };
                    let has_focus_line = matches!(self.tab, SEARCH | QUEUE | PLAYLISTS | ALBUMS)
                        && self.selected_track().is_some();
                    ui::page_size(height, width, notice, has_focus_line)
                };
                self.move_selection(delta.saturating_mul((page / 2).max(1) as i32));
            }
            Action::Enter if self.rail_focused => self.switch_tab(self.rail),
            Action::Enter => self.play_selection(false),
            Action::Search(query) => self.jump(query),
            Action::Command(command) => self.command(&command),
            Action::Zen => self.set_zen(!self.zen),
            Action::EnterZen => self.set_zen(true),
            Action::ZenFace => {
                if self.zen {
                    self.zen_cover = !self.zen_cover;
                }
            }
            Action::Toggle => self.toggle_playback(),
            Action::Next(_) if matches!(self.flow, PlaybackFlow::Shuffle(_)) => {
                self.desired_paused = None;
                self.progress = None;
                self.next_shuffle_track(Instant::now(), false);
            }
            Action::Next(count) => {
                self.desired_paused = None;
                self.progress = None;
                self.enqueue(Request::Next(count.max(1) as u32, false), 0);
            }
            Action::Prev(count) => {
                self.desired_paused = None;
                self.progress = None;
                self.enqueue(Request::Prev(count.max(1) as u32, false), 0);
            }
            Action::AdjustVolume(delta) => self.adjust_volume(delta),
            Action::AdjustSeek(delta) => {
                self.seek(self.playing.position(Instant::now()) + f64::from(delta))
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
            Action::Album if self.tab == ALBUMS && self.library.album_view.is_none() => {
                if let Some(album) = self
                    .library
                    .saved_albums
                    .get(self.selected[ALBUMS])
                    .cloned()
                {
                    self.open_album(album);
                } else {
                    self.open_current_album();
                }
            }
            Action::Album => self.open_selected_album(),
            Action::CurrentAlbum => self.open_current_album(),
            Action::Info => self.toggle_info_overlay(),
            Action::Copy => self.copy_selected(false),
            Action::CopyDetails => self.copy_selected(true),
            Action::Favorite => self.favorite_selected_album(),
            Action::Like => self.like_selected(),
            Action::Current => self.jump_current(),
            Action::NextMatch => self.repeat_jump(1),
            Action::PrevMatch => self.repeat_jump(-1),
            Action::Remove => self.remove_queue_selection(),
            Action::ShiftQueue(delta) => self.shift_queue_selection(delta),
            Action::Back => {
                if self.info_overlay.take().is_some() {
                    self.update_art();
                    return;
                }
                if self.tab == HELP {
                    let tab = self.help_return;
                    self.switch_tab(tab);
                } else if self.setup {
                    self.setup = false;
                } else if self.zen {
                    self.set_zen(false);
                } else {
                    self.close_album_view();
                }
            }
        }
    }

    fn set_zen(&mut self, active: bool) {
        if self.zen == active {
            return;
        }
        self.zen = active;
        if active {
            self.zen_cover = false;
        }
        self.info_overlay = None;
        self.input.cancel();
        if active && self.tab == HELP {
            self.tab = self.help_return;
            self.rail = self.tab;
        }
        self.update_art();
    }

    fn play_selection(&mut self, append: bool) {
        let index = self.selected[self.tab];
        if self.tab == ALBUMS
            && let Some(view) = self.library.album_view.as_ref()
        {
            if let Some(track) = view.tracks.get(index).cloned() {
                self.start_track(track, append);
            } else if append {
                self.message = Some("Select a song to append to the queue".into());
            }
            return;
        }
        if self.tab == ALBUMS
            && let Some(album) = self.library.saved_albums.get(index).cloned()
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
            && let Some(entry) = self.library.playlist_entry(index)
        {
            match entry {
                ListEntry::Daily(index) => {
                    if let Some(track) = self.library.daily.get(index).cloned() {
                        self.start_track(track, append);
                    }
                }
                ListEntry::Favorite(index) => {
                    if let Some(list) = self.library.favorites.get(index).cloned() {
                        self.append_or_start_playlist(list, append);
                    }
                }
                ListEntry::SavedPlaylist(index) => {
                    if let Some(list) = self.library.saved_playlists.get(index).cloned() {
                        self.append_or_start_playlist(list, append);
                    }
                }
                ListEntry::SearchPlaylist(index) => {
                    if let Some(list) = self.library.playlists.get(index).cloned() {
                        self.append_or_start_playlist(list, append);
                    }
                }
            }
            return;
        }
        let track = match self.tab {
            SEARCH => self.songs.get(index),
            0 | QUEUE => self.playing.queue.get(index),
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
        let currently_paused = self
            .desired_paused
            .unwrap_or(!self.playing.snapshot.playing);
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
        let value = value.clamp(0, 100) as u8;
        self.desired_volume = Some(value);
        if !self.enqueue(Request::Volume(value), 0) {
            self.desired_volume = None;
        }
        self.session.mark_dirty(Instant::now());
    }

    fn finish_volume(&mut self) {
        if self
            .jobs
            .iter()
            .any(|job| matches!(job.request, Request::Volume(_)))
        {
            return;
        }
        self.desired_volume = None;
    }

    fn adjust_volume(&mut self, delta: i32) {
        let previous = self
            .jobs
            .back()
            .and_then(|job| match job.request {
                Request::Volume(value) => Some(value),
                _ => None,
            })
            .or(self.desired_volume);
        if previous.is_some()
            && self
                .jobs
                .back()
                .is_some_and(|job| matches!(job.request, Request::Volume(_)))
        {
            self.jobs.pop_back();
        }
        self.volume(
            i32::from(previous.unwrap_or(self.playing.snapshot.volume)).saturating_add(delta),
        );
    }

    fn seek(&mut self, seconds: f64) {
        if seconds.is_finite() {
            let mut seconds = seconds.max(0.0);
            if let Some(duration) = self
                .playing
                .snapshot
                .track
                .as_ref()
                .map(|track| track.duration)
                .filter(|d| *d > 0.0)
            {
                seconds = seconds.min(duration);
            }
            self.progress = None;
            self.playing.snapshot.position = seconds;
            self.playing.sampled = Instant::now();
            self.enqueue(Request::Seek(seconds), 0);
            self.session.mark_dirty(self.playing.sampled);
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
            let position = self.playing.position(Instant::now());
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
            QUEUE | SEARCH | PLAYLISTS | ALBUMS => self.tab,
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
            QUEUE => self.playing.queue.get(index),
            ALBUMS => self
                .library
                .album_view
                .as_ref()
                .and_then(|view| view.tracks.get(index)),
            PLAYLISTS => match self.library.playlist_entry(index) {
                Some(ListEntry::Daily(index)) => self.library.daily.get(index),
                _ => None,
            },
            _ => None,
        }
    }

    fn open_selected_album(&mut self) {
        if self.tab == ALBUMS
            && self.library.album_view.is_none()
            && let Some(album) = self
                .library
                .saved_albums
                .get(self.selected[ALBUMS])
                .cloned()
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

    fn selected_track_source(&self) -> String {
        match self.tab {
            SEARCH if self.query.is_empty() => "Search".into(),
            SEARCH => format!("Search: {}", self.query),
            QUEUE => "Queue".into(),
            PLAYLISTS => "Daily Recommendations".into(),
            ALBUMS => self.library.album_view.as_ref().map_or_else(
                || "Album".into(),
                |view| {
                    if view.album.title.is_empty() {
                        "Album".into()
                    } else {
                        format!("Album: {}", view.album.title)
                    }
                },
            ),
            _ => "Now Playing".into(),
        }
    }

    fn toggle_info_overlay(&mut self) {
        if self.info_overlay.take().is_some() {
            self.update_art();
            return;
        }
        if matches!(self.tab, SEARCH | QUEUE | PLAYLISTS | ALBUMS)
            && !self.zen
            && let Some(track) = self.selected_track().cloned()
        {
            self.info_overlay = Some(InfoOverlay {
                track,
                source: self.selected_track_source(),
            });
            self.update_art();
            return;
        }
        if let Some(track) = self.playing.snapshot.track.clone() {
            let source = self.active_playing_playlist().map_or_else(
                || "Now Playing".into(),
                |list| format!("Now Playing · {}", list.title),
            );
            self.info_overlay = Some(InfoOverlay { track, source });
            self.update_art();
            return;
        }
        self.message = Some("No track selected".into());
    }

    fn like_selected(&mut self) {
        let track = self
            .info_overlay
            .as_ref()
            .map(|overlay| overlay.track.clone())
            .or_else(|| {
                (!self.zen)
                    .then(|| self.selected_track().cloned())
                    .flatten()
            });
        if let Some(track) = track {
            if track.like_id().is_empty() {
                self.message = Some("Selected track has no ID".into());
                return;
            }
            if let Some(was_liked) = self.track_liked_state(&track) {
                self.set_track_like(&track, !was_liked);
            } else {
                self.message = Some(format!("Toggling like: {}", track.title));
                self.enqueue(Request::ToggleLike(track.like_id().to_owned()), 0);
            }
            return;
        }
        self.toggle_like();
    }

    fn copy_selected(&mut self, details: bool) {
        let track = self
            .info_overlay
            .as_ref()
            .map(|overlay| overlay.track.clone())
            .or_else(|| {
                (!self.zen)
                    .then(|| self.selected_track().cloned())
                    .flatten()
            })
            .or_else(|| self.playing.snapshot.track.clone());
        let Some(track) = track else {
            self.message = Some("No track selected".into());
            return;
        };
        let text = if details {
            track.share_details()
        } else {
            track.share_line()
        };
        if text.is_empty() {
            self.message = Some("Track has no metadata to copy".into());
            return;
        }
        let copied = clipboard::copy(&text);
        let summary = track.share_line();
        self.message = Some(match copied {
            Err(error) => format!("Copy failed: {error}"),
            Ok(()) if summary.is_empty() => "Copied song info".into(),
            Ok(()) if details => format!("Copied details: {summary}"),
            Ok(()) => format!("Copied: {summary}"),
        });
    }

    fn favorite_selected_album(&mut self) {
        if let Some(view) = self.library.album_view.as_ref() {
            let album = view.album.clone();
            let generation = view.generation;
            self.enqueue(Request::FavoriteAlbum(album), generation);
            self.message = Some("Saving album…".into());
            return;
        }
        if self.tab == ALBUMS
            && let Some(album) = self
                .library
                .saved_albums
                .get(self.selected[ALBUMS])
                .cloned()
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
        if self.playing.queue.is_empty() {
            self.message = Some("Queue is empty".into());
            return;
        }
        let index = self.selected[QUEUE].min(self.playing.queue.len() - 1);
        if self.enqueue(Request::Remove(index), 0) {
            self.message = Some(format!("Removing queue item {}", index + 1));
        }
    }

    fn shift_queue_selection(&mut self, delta: i32) {
        if self.tab != QUEUE {
            self.message = Some("Queue move is only available on the queue".into());
            return;
        }
        if self.playing.queue.is_empty() || delta == 0 {
            return;
        }
        let from = self.selected[QUEUE].min(self.playing.queue.len() - 1);
        let to = from
            .saturating_add_signed(delta as isize)
            .min(self.playing.queue.len() - 1);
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
        self.last_jump = Some(query.to_lowercase());
        if playlist {
            self.library.album_view = None;
            self.library.playlist_query = query.into();
            self.library.playlist_generation = self.library.playlist_generation.wrapping_add(1);
            self.library.playlists.clear();
            self.list_notice(4, None);
            self.enqueue(
                Request::SearchPlaylist(query.into()),
                self.library.playlist_generation,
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
            SEARCH if !self.query.is_empty() => self.search(self.query.clone(), false),
            PLAYLISTS => {
                self.load_lists();
                if !self.library.playlist_query.is_empty() {
                    self.library.playlist_generation =
                        self.library.playlist_generation.wrapping_add(1);
                    self.list_notice(4, None);
                    self.enqueue(
                        Request::SearchPlaylist(self.library.playlist_query.clone()),
                        self.library.playlist_generation,
                    );
                }
            }
            ALBUMS => {
                if let Some(view) = self.library.album_view.as_mut() {
                    view.loading = true;
                    view.error = None;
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
            "q" | "quit" | "qa" | "qall" => self.quit_app(),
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
                if self.playing.snapshot.track.is_some() {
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
                    self.next_shuffle_track(Instant::now(), false);
                } else {
                    self.enqueue(Request::Next(count, false), 0);
                }
            }
            "prev" => {
                let count = arg.parse::<u32>().unwrap_or(1).max(1);
                self.desired_paused = None;
                self.cancel_buffering();
                self.progress = None;
                self.enqueue(Request::Prev(count, false), 0);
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
                let current = self.playing.position(Instant::now());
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
            "album" if arg == "current" => self.open_current_album(),
            "album" if arg.is_empty() => self.open_selected_album(),
            "album" => self.message = Some("Usage: :album [current]".into()),
            "login" | "setup" => self.setup = true,
            "zen" => self.set_zen(!self.zen),
            "refresh" => self.refresh(),
            _ => self.message = Some(format!("Unknown or incomplete command: :{verb}")),
        }
    }

    fn quit_app(&mut self) {
        let now = Instant::now();
        self.session
            .flush(|| self.playing.session_snapshot(now, self.desired_volume));
        self.quit = true;
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let now = Instant::now();
        self.session
            .flush(|| self.playing.session_snapshot(now, self.desired_volume));
        self.send.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn changes_media(request: &Request) -> bool {
    request.loads_media() || matches!(request, Request::Clear | Request::Remove(_))
}

fn shifted(index: usize, delta: i32, len: usize) -> usize {
    index
        .saturating_add_signed(delta as isize)
        .min(len.saturating_sub(1))
}

fn song_row(track: &Track, liked: Option<bool>) -> Row {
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
        liked,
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
        liked: None,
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
        liked: None,
    }
}
