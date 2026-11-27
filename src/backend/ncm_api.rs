use std::{
    collections::HashSet,
    env, fs,
    future::Future,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use ncm_api_rs::{ApiClient, Query, create_client};
use serde_json::{Value, json};
use tokio::{runtime::Runtime, time::timeout};

use super::{
    Backend, Error, Reply, Request, json,
    player::{Audio, Mpv},
};
use crate::model::{Album, BackendStatus, Playback, Playlist, Track};
use crate::session::Session;

const API_TIMEOUT: Duration = Duration::from_secs(20);
const LOAD_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy)]
enum Catalog {
    Songs,
    Playlists,
    Albums,
}

impl Catalog {
    fn kind(self) -> &'static str {
        match self {
            Self::Songs => "1",
            Self::Playlists => "1000",
            Self::Albums => "10",
        }
    }
}

trait MusicApi: Send {
    fn has_cookie(&self) -> bool;
    fn register_anonymous(&mut self) -> Result<(), Error>;
    fn probe(&mut self) -> Result<Option<String>, Error>;
    fn search(&mut self, query: &str, catalog: Catalog) -> Result<Value, Error>;
    fn daily(&mut self) -> Result<Value, Error>;
    fn liked_ids(&mut self, uid: &str) -> Result<Vec<String>, Error>;
    fn tracks(&mut self, ids: &[String]) -> Result<Value, Error>;
    fn playlists(&mut self, uid: &str) -> Result<Value, Error>;
    fn saved_albums(&mut self) -> Result<Value, Error>;
    fn playlist_tracks(&mut self, id: &str) -> Result<Value, Error>;
    fn album_tracks(&mut self, id: &str) -> Result<Value, Error>;
    fn lyrics(&mut self, id: &str) -> Result<Value, Error>;
    fn stream_url(&mut self, id: &str) -> Result<Option<String>, Error>;
    fn subscribe_album(&mut self, id: &str) -> Result<(), Error>;
    fn set_liked(&mut self, uid: &str, id: &str, liked: bool) -> Result<(), Error>;
}

struct LiveApi {
    runtime: Runtime,
    client: ApiClient,
    cookie: Option<String>,
}

impl LiveApi {
    fn new(cookie: Option<String>) -> Result<Self, Error> {
        let runtime =
            Runtime::new().map_err(|error| Error::Setup(format!("ncm-api runtime: {error}")))?;
        let client = create_client(cookie.clone());
        Ok(Self {
            runtime,
            client,
            cookie,
        })
    }

    fn call<T, F>(&self, future: F) -> Result<T, Error>
    where
        F: Future<Output = Result<T, ncm_api_rs::NcmError>>,
    {
        match self
            .runtime
            .block_on(async move { timeout(API_TIMEOUT, future).await })
        {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(Error::InvalidResponse(error.to_string())),
            Err(_) => Err(Error::Timeout("ncm-api".to_owned())),
        }
    }

    fn response(&self, response: ncm_api_rs::ApiResponse) -> Value {
        response.body
    }

    fn login_start(&mut self) -> Result<(String, String), Error> {
        let key = self.call(self.client.login_qr_key(&Query::new()))?;
        let unikey = key
            .body
            .get("unikey")
            .and_then(Value::as_str)
            .or_else(|| {
                key.body
                    .get("data")
                    .and_then(|data| data.get("unikey"))
                    .and_then(Value::as_str)
            })
            .ok_or_else(|| Error::InvalidResponse("ncm-api returned no QR key".into()))?
            .to_owned();
        let created = self.call(
            self.client
                .login_qr_create(&Query::new().param("key", &unikey)),
        )?;
        let url = created
            .body
            .get("data")
            .and_then(|data| data.get("qrurl"))
            .and_then(Value::as_str)
            .ok_or_else(|| Error::InvalidResponse("ncm-api returned no QR URL".into()))?
            .to_owned();
        Ok((unikey, url))
    }

    fn login_poll(&mut self, key: &str) -> Result<(i64, Option<String>), Error> {
        let response = self.call(self.client.login_qr_check(&Query::new().param("key", key)))?;
        let code = response
            .body
            .get("code")
            .and_then(Value::as_i64)
            .unwrap_or_default();
        let cookie = cookie_from_headers(&response.cookie).or_else(|| {
            response
                .body
                .get("cookie")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        Ok((code, cookie))
    }
}

fn classify_probe(
    result: Result<
        Result<ncm_api_rs::ApiResponse, ncm_api_rs::NcmError>,
        tokio::time::error::Elapsed,
    >,
) -> Result<Option<String>, Error> {
    match result {
        Ok(Ok(response)) => match response.body.get("code").and_then(Value::as_i64) {
            Some(301) => Ok(None),
            Some(code) if code != 200 => {
                Err(Error::InvalidResponse(format!("API error (code={code})")))
            }
            _ => Ok(user_id(&response.body).map(|id| id.to_string())),
        },
        Ok(Err(ncm_api_rs::NcmError::AuthRequired(_))) => Ok(None),
        Ok(Err(ncm_api_rs::NcmError::Timeout(_))) | Err(_) => {
            Err(Error::Timeout("ncm-api".to_owned()))
        }
        Ok(Err(error)) => Err(Error::InvalidResponse(error.to_string())),
    }
}

impl MusicApi for LiveApi {
    fn has_cookie(&self) -> bool {
        self.cookie.is_some()
    }

    fn register_anonymous(&mut self) -> Result<(), Error> {
        let mut client = create_client(None);
        let response = self.call(client.register_anonimous(&Query::new()))?;
        if let Some(token) = cookie_value(&response.cookie, "MUSIC_A") {
            client.set_anonymous_token(token);
        }
        self.client = client;
        self.cookie = None;
        Ok(())
    }

    fn probe(&mut self) -> Result<Option<String>, Error> {
        if !self.has_cookie() {
            return Ok(None);
        }
        let query = Query::new();
        let future = self.client.user_account(&query);
        let outcome = self
            .runtime
            .block_on(async move { timeout(API_TIMEOUT, future).await });
        classify_probe(outcome)
    }

    fn search(&mut self, query: &str, catalog: Catalog) -> Result<Value, Error> {
        let query = Query::new()
            .param("keywords", query)
            .param("type", catalog.kind())
            .param("limit", "30");
        self.call(self.client.cloudsearch(&query))
            .map(|response| self.response(response))
    }

    fn daily(&mut self) -> Result<Value, Error> {
        self.call(self.client.recommend_songs(&Query::new()))
            .map(|response| self.response(response))
    }

    fn liked_ids(&mut self, uid: &str) -> Result<Vec<String>, Error> {
        let response = self.call(self.client.likelist(&Query::new().param("uid", uid)))?;
        let ids = response
            .body
            .get("ids")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| {
                        id.as_i64()
                            .map(|id| id.to_string())
                            .or_else(|| id.as_str().map(str::to_owned))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(ids)
    }

    fn tracks(&mut self, ids: &[String]) -> Result<Value, Error> {
        let mut all = Vec::new();
        for chunk in ids.chunks(100) {
            let joined = chunk.join(",");
            let response =
                self.call(self.client.song_detail(&Query::new().param("ids", &joined)))?;
            if let Some(songs) = response.body.get("songs").and_then(Value::as_array) {
                all.extend(songs.iter().cloned());
            }
        }
        Ok(json!({ "songs": all }))
    }

    fn playlists(&mut self, uid: &str) -> Result<Value, Error> {
        self.call(
            self.client.user_playlist(
                &Query::new()
                    .param("uid", uid)
                    .param("limit", "1000")
                    .param("offset", "0"),
            ),
        )
        .map(|response| self.response(response))
    }

    fn saved_albums(&mut self) -> Result<Value, Error> {
        self.call(
            self.client
                .album_sublist(&Query::new().param("limit", "1000").param("offset", "0")),
        )
        .map(|response| self.response(response))
    }

    fn playlist_tracks(&mut self, id: &str) -> Result<Value, Error> {
        self.call(
            self.client.playlist_track_all(
                &Query::new()
                    .param("id", id)
                    .param("limit", "1000")
                    .param("offset", "0"),
            ),
        )
        .map(|response| self.response(response))
    }

    fn album_tracks(&mut self, id: &str) -> Result<Value, Error> {
        self.call(self.client.album(&Query::new().param("id", id)))
            .map(|response| self.response(response))
    }

    fn lyrics(&mut self, id: &str) -> Result<Value, Error> {
        self.call(self.client.lyric(&Query::new().param("id", id)))
            .map(|response| self.response(response))
    }

    fn stream_url(&mut self, id: &str) -> Result<Option<String>, Error> {
        let response = self.call(self.client.song_url(&Query::new().param("id", id)))?;
        Ok(response
            .body
            .get("data")
            .and_then(Value::as_array)
            .and_then(|data| data.first())
            .and_then(|item| item.get("url"))
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
            .map(str::to_owned))
    }

    fn subscribe_album(&mut self, id: &str) -> Result<(), Error> {
        self.call(
            self.client
                .album_sub(&Query::new().param("id", id).param("t", "1")),
        )
        .map(|_| ())
    }
    fn set_liked(&mut self, _uid: &str, id: &str, liked: bool) -> Result<(), Error> {
        let query = Query::new()
            .param("id", id)
            .param("like", if liked { "true" } else { "false" });
        self.call(self.client.like(&query)).map(|_| ())
    }
}

pub struct NcmApi {
    api: Box<dyn MusicApi>,
    player: Box<dyn Audio>,
    queue: Vec<Track>,
    index: Option<usize>,
    user_id: Option<String>,
    liked: HashSet<String>,
    liked_loaded: bool,
    loaded_at: Option<Instant>,
    pending_position: Option<f64>,
}

impl NcmApi {
    pub fn new() -> Result<Self, Error> {
        let cookie = env::var("NCM_COOKIE")
            .ok()
            .filter(|cookie| !cookie.trim().is_empty())
            .or_else(|| fs::read_to_string(cookie_path()).ok());
        let api = LiveApi::new(cookie)?;
        Ok(Self {
            api: Box::new(api),
            player: Box::new(Mpv::new()),
            queue: Vec::new(),
            index: None,
            user_id: None,
            liked: HashSet::new(),
            liked_loaded: false,
            loaded_at: None,
            pending_position: None,
        })
    }

    fn current(&self) -> Option<&Track> {
        self.index.and_then(|index| self.queue.get(index))
    }

    fn probe(&mut self) -> Result<BackendStatus, Error> {
        self.user_id = self.api.probe()?;
        if let Some(uid) = self.user_id.clone() {
            if let Ok(ids) = self.api.liked_ids(&uid) {
                self.liked = ids.into_iter().collect();
                self.liked_loaded = true;
            }
        } else {
            self.api.register_anonymous()?;
        }
        Ok(BackendStatus::Ready)
    }

    fn resolve_stream_url(&mut self, track: &Track) -> Result<String, Error> {
        if !track.playable || track.like_id().is_empty() {
            return Err(Error::InvalidRequest("This track is unavailable".into()));
        }
        let primary = track.like_id();
        let mut url = self.api.stream_url(primary)?;
        if url.is_none() && !track.id.is_empty() && primary != track.id {
            url = self.api.stream_url(&track.id)?;
        }
        url.ok_or_else(|| Error::InvalidResponse("No playback URL".into()))
    }

    fn load_track(&mut self, track: &Track) -> Result<(), Error> {
        let url = self.resolve_stream_url(track)?;
        self.player.play(&url, 0.0)
    }

    fn play_index(&mut self, index: usize) -> Result<(), Error> {
        let track = self
            .queue
            .get(index)
            .ok_or_else(|| Error::InvalidRequest("Queue index is out of range".into()))?
            .clone();
        self.load_track(&track)?;
        self.index = Some(index);
        self.loaded_at = Some(Instant::now());
        self.pending_position = None;
        Ok(())
    }

    fn start_queue(&mut self, tracks: Vec<Track>) -> Result<(), Error> {
        let queue: Vec<_> = tracks
            .into_iter()
            .filter(|track| track.playable && !track.id.is_empty())
            .collect();
        if queue.is_empty() {
            return Err(Error::InvalidResponse("No playable tracks".into()));
        }
        let mut last_error = None;
        for (index, track) in queue.iter().enumerate() {
            match self.load_track(track) {
                Ok(()) => {
                    self.queue = queue;
                    self.index = Some(index);
                    self.loaded_at = Some(Instant::now());
                    self.pending_position = None;
                    return Ok(());
                }
                Err(error @ (Error::InvalidRequest(_) | Error::InvalidResponse(_))) => {
                    last_error = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_error.unwrap_or_else(|| Error::InvalidResponse("No playable tracks".into())))
    }

    fn restore_session(&mut self, session: &Session) -> Result<Playback, Error> {
        self.player.set_volume(session.volume.min(100))?;
        self.queue = session.queue.clone();
        self.index = session.index.filter(|&index| index < self.queue.len());
        self.loaded_at = None;
        self.pending_position = None;
        if let Some(index) = self.index {
            let track = self.queue[index].clone();
            let url = self.resolve_stream_url(&track)?;
            let start = if session.position.is_finite() && session.position > 0.0 {
                session.position
            } else {
                0.0
            };
            self.player.load(&url, start, true)?;
            self.loaded_at = Some(Instant::now());
            self.pending_position = (start > 0.0).then_some(start);
        }
        self.state()
    }

    fn next_index(&self) -> Option<usize> {
        let index = self.index?;
        (index + 1 < self.queue.len()).then_some(index + 1)
    }

    fn append_tracks(&mut self, tracks: Vec<Track>) {
        self.queue.extend(
            tracks
                .into_iter()
                .filter(|track| track.playable && !track.id.is_empty()),
        );
    }

    fn state(&mut self) -> Result<Playback, Error> {
        let mut audio = self.player.state()?;
        if audio.idle
            && self.current().is_some()
            && self
                .loaded_at
                .is_some_and(|loaded| loaded.elapsed() >= LOAD_GRACE)
        {
            let mut advanced = false;
            while let Some(next) = self.next_index() {
                match self.play_index(next) {
                    Ok(()) => {
                        advanced = true;
                        break;
                    }
                    Err(Error::InvalidRequest(_) | Error::InvalidResponse(_)) => {
                        self.index = Some(next);
                    }
                    Err(error) => return Err(error),
                }
            }
            if advanced {
                audio = self.player.state()?;
            } else {
                self.index = None;
                self.loaded_at = None;
            }
        }
        let raw_position = match self.pending_position {
            Some(pos)
                if !audio.playing
                    && !audio.idle
                    && audio.position < 0.5
                    && self.current().is_some() =>
            {
                pos
            }
            Some(_) => {
                self.pending_position = None;
                audio.position
            }
            None => audio.position,
        };
        let position = audio
            .duration
            .map_or(raw_position, |duration| raw_position.min(duration));
        let liked = self
            .liked_loaded
            .then(|| {
                self.current()
                    .map(|track| self.liked.contains(track.like_id()))
            })
            .flatten();
        Ok(Playback {
            track: self.current().cloned(),
            liked,
            playing: audio.playing,
            position,
            volume: audio.volume,
            queue_index: self.index.filter(|index| *index < self.queue.len()),
            queue_len: Some(self.queue.len()),
        })
    }

    fn liked_tracks(&mut self) -> Result<Vec<Track>, Error> {
        let Some(uid) = self.user_id.as_deref() else {
            return Ok(Vec::new());
        };
        let ids = self.api.liked_ids(uid)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        json::tracks(&self.api.tracks(&ids)?)
    }

    fn resolve_album(&mut self, album: &Album) -> Result<Album, Error> {
        if !album.id.is_empty() {
            return Ok(album.clone());
        }
        let query = if album.artist.is_empty() {
            album.title.clone()
        } else {
            format!("{} {}", album.title, album.artist)
        };
        let body = self.api.search(&query, Catalog::Albums)?;
        let albums = json::albums(&body)?;
        albums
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
            .cloned()
            .ok_or_else(|| Error::InvalidResponse(format!("No album found for {}", album.title)))
    }

    fn load_album_tracks(&mut self, album: &Album) -> Result<Vec<Track>, Error> {
        let album = self.resolve_album(album)?;
        let body = self.api.album_tracks(&album.id)?;
        let fallback_cover = json::album_cover(&body).or_else(|| album.cover.clone());
        let mut tracks = json::tracks(&body)?;
        for track in &mut tracks {
            if track.cover.is_none() {
                track.cover.clone_from(&fallback_cover);
            }
            if track.album_id.is_empty() {
                track.album_id.clone_from(&album.id);
            }
            if track.album.is_empty() {
                track.album.clone_from(&album.title);
            }
        }
        Ok(tracks)
    }
}

impl Backend for NcmApi {
    fn call(&mut self, request: &Request) -> Result<Reply, Error> {
        use Request::*;
        match request {
            Probe => self.probe().map(Reply::Status),
            State => self.state().map(|state| Reply::State(Box::new(state))),
            Search(query) => {
                json::tracks(&self.api.search(query, Catalog::Songs)?).map(Reply::Tracks)
            }
            SearchPlaylist(query) => {
                json::playlists(&self.api.search(query, Catalog::Playlists)?).map(Reply::Playlists)
            }
            Daily => json::tracks(&self.api.daily()?).map(Reply::Tracks),
            Favorites => {
                if self.user_id.is_none() {
                    return Ok(Reply::Playlists(Vec::new()));
                }
                Ok(Reply::Playlists(vec![Playlist {
                    id: "liked".into(),
                    title: "Liked Songs".into(),
                    cover: None,
                }]))
            }
            SavedPlaylists => {
                let Some(uid) = self.user_id.as_deref() else {
                    return Ok(Reply::Playlists(Vec::new()));
                };
                json::playlists(&self.api.playlists(uid)?).map(Reply::Playlists)
            }
            SavedAlbums => {
                if self.user_id.is_none() {
                    return Ok(Reply::Albums(Vec::new()));
                }
                let body = self.api.saved_albums()?;
                let albums = body.get("data").cloned().unwrap_or(body);
                json::albums(&albums).map(Reply::Albums)
            }
            Like(id, liked) => {
                let Some(uid) = self.user_id.as_deref() else {
                    return Err(Error::InvalidRequest("Sign in to like songs".into()));
                };
                self.api.set_liked(uid, id, *liked)?;
                if self.liked_loaded {
                    if *liked {
                        self.liked.insert(id.clone());
                    } else {
                        self.liked.remove(id);
                    }
                } else if let Ok(ids) = self.api.liked_ids(uid) {
                    self.liked = ids.into_iter().collect();
                    self.liked_loaded = true;
                }
                Ok(Reply::Ack)
            }
            ToggleLike(id) => {
                let Some(uid) = self.user_id.as_deref() else {
                    return Err(Error::InvalidRequest("Sign in to like songs".into()));
                };
                if !self.liked_loaded {
                    let ids = self.api.liked_ids(uid)?;
                    self.liked = ids.into_iter().collect();
                    self.liked_loaded = true;
                }
                let liked = !self.liked.contains(id);
                self.api.set_liked(uid, id, liked)?;
                if liked {
                    self.liked.insert(id.clone());
                } else {
                    self.liked.remove(id);
                }
                Ok(Reply::Liked(id.clone(), liked))
            }
            LikedIds => {
                if self.user_id.is_none() {
                    return Ok(Reply::LikedIds(None));
                }
                if !self.liked_loaded
                    && let Some(uid) = self.user_id.as_deref()
                    && let Ok(ids) = self.api.liked_ids(uid)
                {
                    self.liked = ids.into_iter().collect();
                    self.liked_loaded = true;
                }
                Ok(Reply::LikedIds(
                    self.liked_loaded.then(|| self.liked.clone()),
                ))
            }
            StartDaily(tracks) => self.start_queue(tracks.clone()).map(|()| Reply::Ack),
            StartPlaylist(list) => {
                if list.id == "liked" {
                    let tracks = self.liked_tracks()?;
                    return self.start_queue(tracks).map(|()| Reply::Ack);
                }
                let tracks = json::tracks(&self.api.playlist_tracks(&list.id)?)?;
                self.start_queue(tracks).map(|()| Reply::Ack)
            }
            StartAlbum(album) => {
                let tracks = self.load_album_tracks(album)?;
                self.start_queue(tracks).map(|()| Reply::Ack)
            }
            AppendPlaylist(list) => {
                let tracks = if list.id == "liked" {
                    self.liked_tracks()?
                } else {
                    json::tracks(&self.api.playlist_tracks(&list.id)?)?
                };
                self.append_tracks(tracks);
                Ok(Reply::Ack)
            }
            AppendAlbum(album) => {
                let album = self.resolve_album(album)?;
                let tracks = self.load_album_tracks(&album)?;
                self.append_tracks(tracks);
                Ok(Reply::Ack)
            }
            PlaylistTracks(list) => {
                if list.id == "liked" {
                    self.liked_tracks().map(Reply::Tracks)
                } else {
                    json::tracks(&self.api.playlist_tracks(&list.id)?).map(Reply::Tracks)
                }
            }
            PlayStandalone(track) => {
                self.load_track(track)?;
                if let Some(index) = self.queue.iter().position(|queued| queued.id == track.id) {
                    self.index = Some(index);
                } else {
                    self.queue.push(track.clone());
                    self.index = Some(self.queue.len() - 1);
                }
                self.loaded_at = Some(Instant::now());
                self.pending_position = None;
                Ok(Reply::Ack)
            }
            AlbumTracks(album) => self.load_album_tracks(album).map(Reply::Tracks),
            FavoriteAlbum(album) => {
                let album = self.resolve_album(album)?;
                self.api.subscribe_album(&album.id).map(|()| Reply::Ack)
            }
            Lyrics(id) => json::lyrics(&self.api.lyrics(id)?).map(Reply::Lyrics),
            Queue => Ok(Reply::Tracks(self.queue.clone())),
            Play(track) => {
                if !track.playable || track.id.is_empty() {
                    return Err(Error::InvalidRequest("This track is unavailable".into()));
                }
                if let Some(index) = self.queue.iter().position(|queued| queued.id == track.id) {
                    self.play_index(index)?;
                } else {
                    self.load_track(track)?;
                    self.queue.push(track.clone());
                    self.index = Some(self.queue.len() - 1);
                    self.loaded_at = Some(Instant::now());
                    self.pending_position = None;
                }
                Ok(Reply::Ack)
            }
            Add(track) => {
                if !track.playable || track.id.is_empty() {
                    return Err(Error::InvalidRequest("This track is unavailable".into()));
                }
                self.queue.push(track.clone());
                Ok(Reply::Ack)
            }
            Remove(index) => {
                if *index >= self.queue.len() {
                    return Err(Error::InvalidRequest("Queue index is out of range".into()));
                }
                let removing_current = self.index == Some(*index);
                self.queue.remove(*index);
                if let Some(current) = self.index {
                    if current > *index {
                        self.index = Some(current - 1);
                    } else if removing_current {
                        if *index < self.queue.len() {
                            if let Err(error) = self.play_index(*index) {
                                self.index = None;
                                self.loaded_at = None;
                                let _ = self.player.stop();
                                return Err(error);
                            }
                        } else {
                            self.index = None;
                            self.loaded_at = None;
                            self.pending_position = None;
                            self.player.stop()?;
                        }
                    }
                }
                Ok(Reply::Ack)
            }
            Move(from, to) => {
                let len = self.queue.len();
                if *from >= len || *to >= len {
                    return Err(Error::InvalidRequest("Queue index is out of range".into()));
                }
                if from != to {
                    let track = self.queue.remove(*from);
                    self.queue.insert(*to, track);
                    match self.index {
                        Some(current) if current == *from => self.index = Some(*to),
                        Some(current) if *from < current && *to >= current => {
                            self.index = Some(current - 1)
                        }
                        Some(current) if *from > current && *to <= current => {
                            self.index = Some(current + 1)
                        }
                        _ => {}
                    }
                }
                Ok(Reply::Ack)
            }
            Pause => {
                if self.current().is_some() {
                    self.player.pause()?;
                }
                Ok(Reply::Ack)
            }
            Resume => {
                if self.current().is_some() {
                    self.player.resume()?;
                }
                Ok(Reply::Ack)
            }
            Next(count) => {
                self.pending_position = None;
                for _ in 0..(*count).max(1) {
                    let Some(index) = self.next_index() else {
                        break;
                    };
                    match self.play_index(index) {
                        Ok(()) => {}
                        Err(Error::InvalidRequest(_) | Error::InvalidResponse(_)) => {
                            self.index = Some(index);
                        }
                        Err(error) => return Err(error),
                    }
                }
                Ok(Reply::Ack)
            }
            Prev(count) => {
                self.pending_position = None;
                for _ in 0..(*count).max(1) {
                    let Some(index) = self.index.and_then(|index| index.checked_sub(1)) else {
                        break;
                    };
                    self.play_index(index)?;
                }
                Ok(Reply::Ack)
            }
            Seek(seconds) => {
                if !seconds.is_finite() || *seconds < 0.0 {
                    return Err(Error::InvalidRequest(
                        "Seek position must be a nonnegative number of seconds".into(),
                    ));
                }
                self.pending_position = None;
                if self.current().is_some() {
                    self.player.seek(*seconds)?;
                }
                Ok(Reply::Ack)
            }
            Volume(volume) => self
                .player
                .set_volume((*volume).min(100))
                .map(|()| Reply::Ack),
            Clear => {
                self.player.stop()?;
                self.queue.clear();
                self.index = None;
                self.loaded_at = None;
                self.pending_position = None;
                Ok(Reply::Ack)
            }
            RestoreSession(session) => self
                .restore_session(session)
                .map(|state| Reply::State(Box::new(state))),
        }
    }
}

fn cookie_from_text(text: &str) -> String {
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "cookie" {
            continue;
        }
        let value = value.trim();
        if let Some(value) = value
            .strip_prefix('"')
            .and_then(|value| value.rsplit_once('"'))
        {
            return value.0.to_owned();
        }
        if let Some(value) = value
            .strip_prefix('\'')
            .and_then(|value| value.rsplit_once('\''))
        {
            return value.0.to_owned();
        }
        return value.to_owned();
    }
    text.trim().to_owned()
}

pub fn import_session(path: &Path) -> Result<(), String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let cookie = cookie_from_text(&text);
    let has_session = cookie.split(';').any(|pair| {
        pair.trim_start()
            .strip_prefix("MUSIC_U=")
            .is_some_and(|value| !value.is_empty())
    });
    if !has_session {
        return Err(format!(
            "{} does not contain a MUSIC_U cookie",
            path.display()
        ));
    }
    write_cookie(&cookie).map_err(|error| format!("could not save session: {error}"))
}

pub fn login() -> Result<(), String> {
    let mut api = LiveApi::new(None).map_err(|error| error.to_string())?;
    let (key, url) = api.login_start().map_err(|error| error.to_string())?;
    let code = qrcode::QrCode::new(url.as_bytes())
        .map_err(|error| format!("could not render login QR: {error}"))?;
    let art = code
        .render::<qrcode::render::unicode::Dense1x2>()
        .quiet_zone(false)
        .build();
    println!("Scan this QR code with the NetEase Cloud Music app:\n");
    println!("{art}\n");
    println!("Waiting for confirmation...");
    loop {
        let (code, cookie) = api.login_poll(&key).map_err(|error| error.to_string())?;
        match code {
            800 => return Err("QR code expired; run ncm-tui --login again".into()),
            801 => {}
            802 => println!("Scanned; confirm the login on your phone..."),
            803 => {
                let Some(cookie) = cookie else {
                    return Err("login succeeded but no session cookie was returned".into());
                };
                write_cookie(&cookie).map_err(|error| error.to_string())?;
                println!("Login saved. Start ncm-tui normally.");
                return Ok(());
            }
            other => println!("login status {other}"),
        }
        thread::sleep(Duration::from_secs(2));
    }
}

fn cookie(value: &[String], name: &str) -> Option<String> {
    value.iter().find_map(|cookie| {
        cookie
            .split(';')
            .next()
            .and_then(|pair| pair.strip_prefix(&format!("{name}=")))
            .map(str::to_owned)
    })
}

fn cookie_value(cookies: &[String], name: &str) -> Option<String> {
    cookie(cookies, name)
}

fn cookie_from_headers(headers: &[String]) -> Option<String> {
    let mut values = Vec::new();
    for name in ["MUSIC_U", "__csrf", "MUSIC_A"] {
        if let Some(value) = cookie(headers, name) {
            values.push(format!("{name}={value}"));
        }
    }
    (!values.is_empty()).then(|| values.join("; "))
}

fn user_id(body: &Value) -> Option<&Value> {
    ["account", "profile", "data"]
        .iter()
        .find_map(|key| body.get(*key))
        .and_then(|value| {
            value
                .get("id")
                .or_else(|| value.get("userId"))
                .or_else(|| value.get("account").and_then(|account| account.get("id")))
        })
        .filter(|value| value.as_i64().is_some() || value.as_str().is_some())
}

fn cookie_path() -> PathBuf {
    state_dir().join("cookie")
}

fn state_dir() -> PathBuf {
    env::var_os("XDG_STATE_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|path| !path.is_empty())
                .map(|home| PathBuf::from(home).join(".local/state"))
        })
        .unwrap_or_else(|| env::temp_dir().join("ncm-tui-state"))
        .join("ncm-tui")
}

fn write_cookie(cookie: &str) -> io::Result<()> {
    let dir = state_dir();
    fs::create_dir_all(&dir)?;
    let temporary = dir.join(format!(".cookie.{}.tmp", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(cookie.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    fs::rename(temporary, dir.join("cookie"))
}
