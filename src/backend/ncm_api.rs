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
        // Build and register an anonymous client before replacing the active
        // client/cookie so a failed startup probe does not discard the saved session.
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
        // Account APIs expect the numeric original track id (Track::like_id),
        // not the encrypted search/playback id. Use the established red-heart
        // endpoint rather than the newer `/api/song/like` wrapper.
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
        })
    }

    #[cfg(test)]
    fn with_parts(api: Box<dyn MusicApi>, player: Box<dyn Audio>) -> Self {
        Self {
            api,
            player,
            queue: Vec::new(),
            index: None,
            user_id: None,
            liked: HashSet::new(),
            liked_loaded: false,
            loaded_at: None,
        }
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

    fn load_track(&mut self, track: &Track) -> Result<(), Error> {
        if !track.playable || track.like_id().is_empty() {
            return Err(Error::InvalidRequest("This track is unavailable".into()));
        }
        let primary = track.like_id();
        let mut url = self.api.stream_url(primary)?;
        if url.is_none() && !track.id.is_empty() && primary != track.id {
            url = self.api.stream_url(&track.id)?;
        }
        let url = url.ok_or_else(|| Error::InvalidResponse("No playback URL".into()))?;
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
        Ok(())
    }

    fn start_queue(&mut self, tracks: Vec<Track>) -> Result<(), Error> {
        let queue: Vec<_> = tracks
            .into_iter()
            .filter(|track| track.playable && !track.id.is_empty())
            .collect();
        let Some(first) = queue.first() else {
            return Err(Error::InvalidResponse("No playable tracks".into()));
        };
        self.load_track(first)?;
        self.queue = queue;
        self.index = Some(0);
        self.loaded_at = Some(Instant::now());
        Ok(())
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
        let position = audio
            .duration
            .map_or(audio.position, |duration| audio.position.min(duration));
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
            State => self.state().map(Reply::State),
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
                    // Only mark the set complete after a full refresh. A single
                    // successful toggle must not make every other song look unliked.
                    self.liked = ids.into_iter().collect();
                    self.liked_loaded = true;
                }
                Ok(Reply::Ack)
            }
            ToggleLike(id) => {
                let Some(uid) = self.user_id.as_deref() else {
                    return Err(Error::InvalidRequest("Sign in to like songs".into()));
                };
                let liked = !self.liked.contains(id);
                self.api.set_liked(uid, id, liked)?;
                if self.liked_loaded {
                    if liked {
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
                self.queue = vec![track.clone()];
                self.index = Some(0);
                self.loaded_at = Some(Instant::now());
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
                        if self.queue.is_empty() {
                            self.player.stop()?;
                            self.index = None;
                            self.loaded_at = None;
                        } else {
                            let next = (*index).min(self.queue.len() - 1);
                            self.play_index(next)?;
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
                for _ in 0..(*count).max(1) {
                    let Some(index) = self.next_index() else {
                        break;
                    };
                    self.play_index(index)?;
                }
                Ok(Reply::Ack)
            }
            Prev(count) => {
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
                Ok(Reply::Ack)
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::player::AudioState;
    use serde_json::Value;

    #[derive(Default)]
    enum FakeProbe {
        #[default]
        Anonymous,
        Timeout,
        TransientError,
    }

    #[derive(Default)]
    struct FakeApi {
        songs: Vec<Track>,
        album_cover: Option<String>,
        liked: Vec<String>,
        subscribed: Option<String>,
        anonymous: std::sync::Arc<std::sync::atomic::AtomicBool>,
        fail_stream_for: Option<String>,
        numeric_stream_only: bool,
        stream_calls: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        probe_mode: FakeProbe,
    }

    impl MusicApi for FakeApi {
        fn has_cookie(&self) -> bool {
            !matches!(self.probe_mode, FakeProbe::Anonymous)
        }

        fn register_anonymous(&mut self) -> Result<(), Error> {
            self.anonymous
                .store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        fn probe(&mut self) -> Result<Option<String>, Error> {
            match self.probe_mode {
                FakeProbe::Anonymous => Ok(None),
                FakeProbe::Timeout => Err(Error::Timeout("user_account".into())),
                FakeProbe::TransientError => {
                    Err(Error::InvalidResponse("HTTP request failed: reset".into()))
                }
            }
        }

        fn search(&mut self, _query: &str, catalog: Catalog) -> Result<Value, Error> {
            Ok(match catalog {
                Catalog::Songs => json!({"result": {"songs": self.songs.clone()}}),
                Catalog::Playlists => json!({"result": {"playlists": []}}),
                Catalog::Albums => json!({"result": {"albums": []}}),
            })
        }

        fn daily(&mut self) -> Result<Value, Error> {
            Ok(json!({"data": {"dailySongs": self.songs.clone()}}))
        }

        fn liked_ids(&mut self, _uid: &str) -> Result<Vec<String>, Error> {
            Ok(self.liked.clone())
        }

        fn tracks(&mut self, _ids: &[String]) -> Result<Value, Error> {
            Ok(json!({"songs": self.songs.clone()}))
        }

        fn playlists(&mut self, _uid: &str) -> Result<Value, Error> {
            Ok(json!({"playlist": []}))
        }

        fn saved_albums(&mut self) -> Result<Value, Error> {
            Ok(json!({"data": []}))
        }

        fn playlist_tracks(&mut self, _id: &str) -> Result<Value, Error> {
            Ok(json!({"songs": self.songs.clone()}))
        }

        fn album_tracks(&mut self, _id: &str) -> Result<Value, Error> {
            Ok(json!({
                "album": {
                    "id": "album-1",
                    "name": "Album 1",
                    "picUrl": self.album_cover,
                },
                "songs": self.songs.clone()
            }))
        }

        fn lyrics(&mut self, _id: &str) -> Result<Value, Error> {
            Ok(json!({"lrc": {"lyric": "[00:01.00]hello"}}))
        }

        fn stream_url(&mut self, id: &str) -> Result<Option<String>, Error> {
            self.stream_calls.lock().unwrap().push(id.to_owned());
            if self.fail_stream_for.as_deref() == Some(id)
                || (self.numeric_stream_only
                    && (id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit())))
            {
                return Ok(None);
            }
            Ok(Some(format!("http://example.test/{id}.mp3")))
        }

        fn subscribe_album(&mut self, id: &str) -> Result<(), Error> {
            self.subscribed = Some(id.to_owned());
            Ok(())
        }

        fn set_liked(&mut self, _uid: &str, id: &str, liked: bool) -> Result<(), Error> {
            if liked {
                if !self.liked.iter().any(|known| known == id) {
                    self.liked.push(id.to_owned());
                }
            } else {
                self.liked.retain(|known| known != id);
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct FakePlayer {
        state: AudioState,
        played: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        fail_play: Option<String>,
    }

    impl Audio for FakePlayer {
        fn play(&mut self, url: &str, start: f64) -> Result<(), Error> {
            if let Some(reason) = &self.fail_play {
                return Err(Error::Setup(reason.clone()));
            }
            self.played.lock().unwrap().push(url.to_owned());
            self.state.position = start;
            self.state.playing = true;
            self.state.idle = false;
            Ok(())
        }

        fn pause(&mut self) -> Result<(), Error> {
            self.state.playing = false;
            Ok(())
        }

        fn resume(&mut self) -> Result<(), Error> {
            self.state.playing = true;
            Ok(())
        }

        fn seek(&mut self, seconds: f64) -> Result<(), Error> {
            self.state.position = seconds;
            Ok(())
        }

        fn set_volume(&mut self, volume: u8) -> Result<(), Error> {
            self.state.volume = volume;
            Ok(())
        }

        fn stop(&mut self) -> Result<(), Error> {
            self.state.playing = false;
            self.state.idle = true;
            self.state.position = 0.0;
            Ok(())
        }

        fn state(&mut self) -> Result<AudioState, Error> {
            Ok(self.state.clone())
        }
    }

    fn track(id: &str, title: &str) -> Track {
        Track {
            id: id.into(),
            title: title.into(),
            playable: true,
            duration: 10.0,
            ..Track::default()
        }
    }

    #[test]
    fn parses_cookie_from_cnmplayer_toml_and_plain_text() {
        let toml = "cookie = \"MUSIC_U=test; __csrf=csrf\"\nupdated_at = 1\n";
        assert_eq!(cookie_from_text(toml), "MUSIC_U=test; __csrf=csrf");
        assert_eq!(cookie_from_text("MUSIC_U=test\n"), "MUSIC_U=test");
    }

    #[test]
    fn probe_registers_anonymous_and_search_returns_tracks() {
        let api = FakeApi {
            songs: vec![track("1", "one")],
            ..FakeApi::default()
        };
        let mut backend = NcmApi::with_parts(Box::new(api), Box::new(FakePlayer::default()));
        assert!(matches!(
            backend.call(&Request::Probe),
            Ok(Reply::Status(BackendStatus::Ready))
        ));
        assert!(
            matches!(backend.call(&Request::Search("one".into())), Ok(Reply::Tracks(tracks)) if tracks.len() == 1)
        );
    }

    #[test]
    fn daily_starts_queue_and_direction_keys_control_it() {
        let api = FakeApi {
            songs: vec![track("1", "one"), track("2", "two")],
            ..FakeApi::default()
        };
        let player = FakePlayer::default();
        let mut backend = NcmApi::with_parts(Box::new(api), Box::new(player));
        let Reply::Tracks(tracks) = backend.call(&Request::Daily).unwrap() else {
            panic!("daily")
        };
        backend.call(&Request::StartDaily(tracks)).unwrap();
        let Reply::State(state) = backend.call(&Request::State).unwrap() else {
            panic!("state")
        };
        assert_eq!(state.queue_index, Some(0));
        assert!(state.playing);
        backend.call(&Request::Next(1)).unwrap();
        let Reply::State(state) = backend.call(&Request::State).unwrap() else {
            panic!("state")
        };
        assert_eq!(state.queue_index, Some(1));
        backend.call(&Request::Pause).unwrap();
        let Reply::State(state) = backend.call(&Request::State).unwrap() else {
            panic!("state")
        };
        assert!(!state.playing);
    }

    #[test]
    fn queue_remove_and_move_keep_the_playing_track_index_aligned() {
        let api = FakeApi {
            songs: vec![track("1", "one"), track("2", "two"), track("3", "three")],
            ..FakeApi::default()
        };
        let mut backend = NcmApi::with_parts(Box::new(api), Box::new(FakePlayer::default()));
        let Reply::Tracks(tracks) = backend.call(&Request::Daily).unwrap() else {
            panic!("daily")
        };
        backend.call(&Request::StartDaily(tracks)).unwrap();

        // Move the playing row to the end: the index follows it.
        backend.call(&Request::Move(0, 2)).unwrap();
        let Reply::State(state) = backend.call(&Request::State).unwrap() else {
            panic!("state")
        };
        assert_eq!(state.track.map(|track| track.id), Some("1".into()));
        assert_eq!(state.queue_index, Some(2));
        assert_eq!(state.queue_len, Some(3));

        // Removing an earlier row shifts the index but keeps the same audio.
        backend.call(&Request::Remove(0)).unwrap();
        let Reply::State(state) = backend.call(&Request::State).unwrap() else {
            panic!("state")
        };
        assert_eq!(state.track.map(|track| track.id), Some("1".into()));
        assert_eq!(state.queue_index, Some(1));

        // Removing the playing row continues with the next queued track.
        backend.call(&Request::Remove(1)).unwrap();
        let Reply::State(state) = backend.call(&Request::State).unwrap() else {
            panic!("state")
        };
        assert_eq!(state.track.map(|track| track.id), Some("3".into()));
        assert_eq!(state.queue_index, Some(0));
        assert_eq!(state.queue_len, Some(1));
    }

    #[test]
    fn liked_playlist_and_album_favorite_use_the_api() {
        let api = FakeApi {
            songs: vec![track("1", "one")],
            liked: vec!["1".into()],
            ..FakeApi::default()
        };
        let mut backend = NcmApi::with_parts(Box::new(api), Box::new(FakePlayer::default()));
        backend.user_id = Some("42".into());
        let Reply::Playlists(lists) = backend.call(&Request::Favorites).unwrap() else {
            panic!("favorites")
        };
        assert_eq!(lists[0].id, "liked");
        let Reply::Tracks(tracks) = backend
            .call(&Request::PlaylistTracks(Playlist {
                id: "liked".into(),
                ..Playlist::default()
            }))
            .unwrap()
        else {
            panic!("liked tracks")
        };
        assert_eq!(tracks.len(), 1);
        let album = Album {
            id: "9".into(),
            title: "album".into(),
            ..Album::default()
        };
        backend.call(&Request::FavoriteAlbum(album)).unwrap();
    }

    #[test]
    fn like_without_a_loaded_liked_set_refreshes_the_full_set() {
        let api = FakeApi {
            songs: vec![track("1", "one"), track("2", "two")],
            liked: vec!["1".into(), "2".into()],
            ..FakeApi::default()
        };
        let mut backend = NcmApi::with_parts(Box::new(api), Box::new(FakePlayer::default()));
        backend.user_id = Some("42".into());
        backend.call(&Request::Like("2".into(), false)).unwrap();
        backend
            .call(&Request::StartDaily(vec![
                track("1", "one"),
                track("2", "two"),
            ]))
            .unwrap();
        let Reply::State(state) = backend.call(&Request::State).unwrap() else {
            panic!("state")
        };
        assert_eq!(state.liked, Some(true));
    }

    #[test]
    fn state_matches_liked_songs_by_original_id() {
        let encrypted = Track {
            id: "encrypted-id".into(),
            original_id: "123".into(),
            title: "one".into(),
            playable: true,
            ..Track::default()
        };
        let mut backend = NcmApi::with_parts(
            Box::new(FakeApi::default()),
            Box::new(FakePlayer::default()),
        );
        backend.user_id = Some("42".into());
        backend.liked.insert("123".into());
        backend.liked_loaded = true;
        backend.call(&Request::StartDaily(vec![encrypted])).unwrap();
        let Reply::State(state) = backend.call(&Request::State).unwrap() else {
            panic!("state")
        };
        assert_eq!(state.liked, Some(true));
    }

    #[test]
    fn idle_after_load_grace_skips_unplayable_and_stops_at_queue_end() {
        let api = FakeApi {
            fail_stream_for: Some("2".into()),
            ..FakeApi::default()
        };
        let mut backend = NcmApi::with_parts(Box::new(api), Box::new(FakePlayer::default()));
        backend
            .call(&Request::StartDaily(vec![
                track("1", "one"),
                track("2", "two"),
                track("3", "three"),
            ]))
            .unwrap();
        backend.loaded_at = Some(Instant::now() - LOAD_GRACE - Duration::from_secs(1));
        // Simulate mpv finishing track 1 and entering idle.
        let mut player = FakePlayer::default();
        player.state.idle = true;
        backend.player = Box::new(player);
        let Reply::State(state) = backend.call(&Request::State).unwrap() else {
            panic!("state")
        };
        assert_eq!(state.track.as_ref().map(|t| t.id.as_str()), Some("3"));
        assert_eq!(state.queue_index, Some(2));
        assert!(state.playing);

        // Simulate mpv finishing the last track (3) -> transitions to stopped.
        backend.loaded_at = Some(Instant::now() - LOAD_GRACE - Duration::from_secs(1));
        let mut player = FakePlayer::default();
        player.state.idle = true;
        backend.player = Box::new(player);
        let Reply::State(state) = backend.call(&Request::State).unwrap() else {
            panic!("state")
        };
        assert!(state.track.is_none());
        assert_eq!(state.queue_index, None);
        assert_eq!(state.queue_len, Some(3));
        assert!(!state.playing);
    }

    #[test]
    fn failed_start_or_play_keeps_previous_queue_and_preserves_setup_error() {
        let api = FakeApi::default();
        let player = FakePlayer::default();
        let mut backend = NcmApi::with_parts(Box::new(api), Box::new(player));
        backend
            .call(&Request::PlayStandalone(track("1", "one")))
            .unwrap();

        backend.player = Box::new(FakePlayer {
            fail_play: Some("mpv missing".into()),
            ..FakePlayer::default()
        });
        let err = backend
            .call(&Request::StartDaily(vec![track("2", "two")]))
            .unwrap_err();
        assert!(matches!(err, Error::Setup(_)));
        let Reply::Tracks(queue) = backend.call(&Request::Queue).unwrap() else {
            panic!("queue")
        };
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].id, "1");
        assert_eq!(backend.current().map(|t| t.id.as_str()), Some("1"));
    }

    #[test]
    fn probe_errors_do_not_downgrade_to_anonymous_and_classify_probe_distinguishes_auth() {
        for (mode, is_timeout) in [
            (FakeProbe::Timeout, true),
            (FakeProbe::TransientError, false),
        ] {
            let anonymous = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let api = FakeApi {
                probe_mode: mode,
                anonymous: std::sync::Arc::clone(&anonymous),
                ..FakeApi::default()
            };
            let mut backend = NcmApi::with_parts(Box::new(api), Box::new(FakePlayer::default()));
            let err = backend.call(&Request::Probe).unwrap_err();
            if is_timeout {
                assert!(matches!(err, Error::Timeout(_)));
            } else {
                assert!(matches!(err, Error::InvalidResponse(_)));
            }
            assert!(!anonymous.load(std::sync::atomic::Ordering::SeqCst));
        }

        let response = |body: Value| ncm_api_rs::ApiResponse {
            status: 200,
            body,
            cookie: Vec::new(),
        };
        assert_eq!(
            classify_probe(Ok(Ok(response(
                json!({"code": 200, "account": {"id": 42}})
            ))))
            .unwrap(),
            Some("42".to_owned())
        );
        assert_eq!(
            classify_probe(Ok(Ok(response(json!({"code": 200, "account": null}))))).unwrap(),
            None
        );
        assert_eq!(
            classify_probe(Ok(Err(ncm_api_rs::NcmError::AuthRequired("301".into())))).unwrap(),
            None
        );
        assert!(matches!(
            classify_probe(Ok(Ok(response(json!({"code": 502}))))),
            Err(Error::InvalidResponse(_))
        ));
        assert!(matches!(
            classify_probe(Ok(Err(ncm_api_rs::NcmError::RateLimited("503".into())))),
            Err(Error::InvalidResponse(_))
        ));
        assert!(matches!(
            classify_probe(Ok(Err(ncm_api_rs::NcmError::Api {
                code: 500,
                msg: "err".into(),
            }))),
            Err(Error::InvalidResponse(_))
        ));
        assert!(matches!(
            classify_probe(Ok(Err(ncm_api_rs::NcmError::Timeout("slow".into())))),
            Err(Error::Timeout(_))
        ));
        let runtime = Runtime::new().unwrap();
        let elapsed = runtime
            .block_on(async { timeout(Duration::ZERO, std::future::pending::<()>()).await })
            .unwrap_err();
        assert!(matches!(
            classify_probe(Err(elapsed)),
            Err(Error::Timeout(_))
        ));
    }

    #[test]
    fn album_tracks_and_start_album_inherit_top_level_album_cover() {
        let api = FakeApi {
            songs: vec![track("1", "one")],
            album_cover: Some("https://example.test/album-cover.jpg".into()),
            ..FakeApi::default()
        };
        let mut backend = NcmApi::with_parts(Box::new(api), Box::new(FakePlayer::default()));
        let album = Album {
            id: "album-1".into(),
            title: "Album 1".into(),
            ..Album::default()
        };
        let Reply::Tracks(tracks) = backend.call(&Request::AlbumTracks(album.clone())).unwrap()
        else {
            panic!("album tracks");
        };
        assert_eq!(
            tracks[0].cover.as_deref(),
            Some("https://example.test/album-cover.jpg")
        );
        assert_eq!(tracks[0].album_id, "album-1");
        assert_eq!(tracks[0].album, "Album 1");

        backend.call(&Request::StartAlbum(album)).unwrap();
        let Reply::State(state) = backend.call(&Request::State).unwrap() else {
            panic!("state");
        };
        assert_eq!(
            state.track.and_then(|t| t.cover).as_deref(),
            Some("https://example.test/album-cover.jpg")
        );
    }

    #[test]
    fn load_track_prefers_original_id_before_encrypted_id() {
        let track = Track {
            id: "encrypted-a".into(),
            original_id: "186016".into(),
            title: "晴天".into(),
            playable: true,
            duration: 10.0,
            ..Track::default()
        };
        let player = FakePlayer::default();
        let played = std::sync::Arc::clone(&player.played);
        let api = FakeApi {
            numeric_stream_only: true,
            ..FakeApi::default()
        };
        let stream_calls = std::sync::Arc::clone(&api.stream_calls);
        let mut backend = NcmApi::with_parts(Box::new(api), Box::new(player));
        backend.call(&Request::Play(track.clone())).unwrap();
        let Reply::State(state) = backend.call(&Request::State).unwrap() else {
            panic!("state");
        };
        assert!(state.playing);
        assert_eq!(
            state.track.as_ref().map(|track| track.id.as_str()),
            Some("encrypted-a")
        );
        assert_eq!(stream_calls.lock().unwrap().as_slice(), ["186016"]);
        assert_eq!(
            played.lock().unwrap().as_slice(),
            ["http://example.test/186016.mp3"]
        );

        let fallback_api = FakeApi {
            fail_stream_for: Some("186016".into()),
            ..FakeApi::default()
        };
        let fallback_calls = std::sync::Arc::clone(&fallback_api.stream_calls);
        let fallback_player = FakePlayer::default();
        let fallback_played = std::sync::Arc::clone(&fallback_player.played);
        let mut fallback_backend =
            NcmApi::with_parts(Box::new(fallback_api), Box::new(fallback_player));
        fallback_backend
            .call(&Request::Play(track.clone()))
            .unwrap();
        assert_eq!(
            fallback_calls.lock().unwrap().as_slice(),
            ["186016", "encrypted-a"]
        );
        assert_eq!(
            fallback_played.lock().unwrap().as_slice(),
            ["http://example.test/encrypted-a.mp3"]
        );

        let failing_api = FakeApi {
            numeric_stream_only: true,
            fail_stream_for: Some("186016".into()),
            ..FakeApi::default()
        };
        let failing_calls = std::sync::Arc::clone(&failing_api.stream_calls);
        let mut failing_backend =
            NcmApi::with_parts(Box::new(failing_api), Box::new(FakePlayer::default()));
        let err = failing_backend.call(&Request::Play(track)).unwrap_err();
        assert_eq!(
            failing_calls.lock().unwrap().as_slice(),
            ["186016", "encrypted-a"]
        );
        assert!(
            matches!(err, Error::InvalidResponse(ref message) if message == "No playback URL"),
            "unexpected error: {err:?}"
        );

        let no_fallback = Track {
            id: "encrypted-a".into(),
            title: "晴天".into(),
            playable: true,
            duration: 10.0,
            ..Track::default()
        };
        let err = failing_backend
            .call(&Request::Play(no_fallback))
            .unwrap_err();
        assert!(
            matches!(err, Error::InvalidResponse(ref message) if message == "No playback URL"),
            "unexpected error: {err:?}"
        );
    }
}
