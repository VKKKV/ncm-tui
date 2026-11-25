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
    input::{Action, Input},
    model::{BackendStatus, Lyric, Playback, Playlist, Track},
    ui::{self, Row, View},
};

const POLL: Duration = Duration::from_millis(1750);
const MAX_PENDING: usize = 32;
const SEARCH: usize = 1;
const QUEUE: usize = 2;
const LISTS: usize = 3;

struct Work {
    request: Request,
    generation: u64,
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
    playlists: Vec<Playlist>,
    lists_opened: bool,
    rows: [Vec<Row>; 5],
    query: String,
    playlist_query: String,
    generation: u64,
    playlist_generation: u64,
    notices: [Option<String>; 5],
    list_errors: [Option<String>; 3],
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
    pub fn new(mut backend: Box<dyn Backend>, demo: bool) -> io::Result<Self> {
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
            input: Input::default(),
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
            playlists: Vec::new(),
            lists_opened: false,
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
            playlist_title: self.cover_playlist().map(|list| list.title.as_str()),
            album_art: self.album.art.as_deref(),
            playlist_art: self.playlist.art.as_deref(),
            confirm_clear: self.input.confirming(),
            show_setup: self.setup,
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
        let action = self.input.tick();
        if action != Action::None {
            self.action(action, 1);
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

    pub fn key(&mut self, key: KeyEvent, (width, height): (u16, u16)) {
        let action = self.input.key(key);
        self.action(action, ui::page_size(height, width));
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
            | Request::Favorites => {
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
                Request::Daily | Request::Favorites | Request::SearchPlaylist(_)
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
            (Daily, Ok(Reply::Tracks(tracks))) => {
                self.remember_tracks(&tracks);
                self.daily = tracks;
                self.list_notice(
                    0,
                    self.daily
                        .is_empty()
                        .then_some("No daily recommendations".into()),
                );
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
                self.update_rows();
            }
            (SearchPlaylist(_), Ok(Reply::Playlists(lists))) => {
                self.playlists = lists;
                self.list_notice(
                    2,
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
            (PlayPlaylist(_) | Next | Prev, Ok(Reply::Ack)) => {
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
            self.playlists.clear();
            self.known_songs.clear();
            self.last_played = None;
            self.update_rows();
            return;
        }
        let text = error.to_string();
        match request {
            Request::Probe | Request::State => self.status = BackendStatus::Error(text),
            Request::Search(_) => self.notices[SEARCH] = Some(text),
            Request::Queue => self.notices[QUEUE] = Some(text),
            Request::Daily => self.list_notice(0, Some(format!("Daily: {text}"))),
            Request::Favorites => self.list_notice(1, Some(format!("Favorites: {text}"))),
            Request::SearchPlaylist(_) => self.list_notice(2, Some(format!("Playlists: {text}"))),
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
        self.update_rows();
    }

    fn cover_playlist(&self) -> Option<&Playlist> {
        (self.tab == LISTS)
            .then(|| self.selected[LISTS].checked_sub(self.daily.len()))
            .flatten()
            .and_then(|index| self.favorites.iter().chain(&self.playlists).nth(index))
            .or_else(|| self.favorites.first())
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
        let url = self.cover_playlist().and_then(|list| list.cover.clone());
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
        self.rows[LISTS] = self
            .daily
            .iter()
            .map(song_row)
            .chain(
                self.favorites
                    .iter()
                    .map(|list| playlist_row(list, "Favorite playlist"))
                    .chain(
                        self.playlists
                            .iter()
                            .map(|list| playlist_row(list, "Playlist")),
                    ),
            )
            .collect();
        for (selection, rows) in self.selected.iter_mut().zip(&self.rows) {
            *selection = (*selection).min(rows.len().saturating_sub(1));
        }
        self.update_art();
    }

    fn load_lists(&mut self) {
        self.lists_opened = true;
        self.enqueue(Request::Daily, 0);
        self.enqueue(Request::Favorites, 0);
    }

    fn switch_tab(&mut self, tab: usize) {
        self.tab = tab;
        self.rail = tab;
        self.rail_focused = false;
        self.setup = false;
        if tab == QUEUE {
            self.enqueue(Request::Queue, 0);
        }
        if tab == LISTS && !self.lists_opened {
            self.load_lists();
        }
        self.update_art();
    }

    fn move_selection(&mut self, offset: i32) {
        if self.rail_focused {
            self.rail = shifted(self.rail, offset, 5);
        } else {
            let index = self.tab;
            self.selected[index] = shifted(self.selected[index], offset, self.rows[index].len());
            self.update_art();
        }
    }

    fn action(&mut self, action: Action, page: usize) {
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
                self.move_selection(delta.saturating_mul((page / 2).max(1) as i32))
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
        }
        if matches!(self.status, BackendStatus::Setup(_)) {
            self.jobs
                .retain(|job| matches!(job.request, Request::Probe));
        }
    }

    fn play_selection(&mut self, append: bool) {
        let index = self.selected[self.tab];
        let track = match self.tab {
            SEARCH => self.songs.get(index),
            0 | QUEUE => self.queue.get(index),
            LISTS => self.daily.get(index),
            _ => None,
        };
        if let Some(track) = track {
            if track.playable {
                let track = track.clone();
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
        } else if self.tab == LISTS
            && !append
            && let Some(list) = index
                .checked_sub(self.daily.len())
                .and_then(|i| self.favorites.iter().chain(&self.playlists).nth(i))
                .cloned()
        {
            self.enqueue(Request::PlayPlaylist(list), 0);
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
                if self.tab == 0 && self.playback.track.is_some() {
                    self.enqueue(Request::Resume, 0);
                } else {
                    self.play_selection(false);
                }
            }
            "pause" => self.enqueue(Request::Pause, 0),
            "next" => self.enqueue(Request::Next, 0),
            "prev" => self.enqueue(Request::Prev, 0),
            "vol" => match arg.parse() {
                Ok(value) => self.volume(value),
                Err(_) => self.message = Some("Usage: :vol 0–100".into()),
            },
            "seek" => match arg.parse() {
                Ok(value) => self.seek(value),
                Err(_) => self.message = Some("Usage: :seek <seconds>".into()),
            },
            "search" if !arg.is_empty() => self.search(arg.into(), false),
            "playlist" if !arg.is_empty() => self.search(arg.into(), true),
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

fn playlist_row(list: &Playlist, kind: &str) -> Row {
    Row {
        title: list.title.clone(),
        detail: kind.into(),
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
    fn progress_advances_only_while_playing_and_stops_at_duration() {
        let mut app = App::new(Box::new(Demo::default()), true).unwrap();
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
        let mut app = App::new(Box::new(Demo::default()), true).unwrap();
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
        let mut app = App::new(Box::new(Demo::default()), true).unwrap();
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
}
