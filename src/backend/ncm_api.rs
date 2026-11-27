use std::{collections::HashSet, env, fs};

use super::{Backend, Error, Reply, Request, json};
use super::{
    catalog::{Catalog, LiveApi, MusicApi},
    playback::PlaybackSession,
};
use crate::model::{Album, BackendStatus, Playlist, Track};

pub use super::catalog::{import_session, login};

pub struct NcmApi {
    api: Box<dyn MusicApi>,
    playback: PlaybackSession,
    user_id: Option<String>,
    liked: HashSet<String>,
    liked_loaded: bool,
}

impl NcmApi {
    pub fn new() -> Result<Self, Error> {
        let cookie = env::var("NCM_COOKIE")
            .ok()
            .filter(|cookie| !cookie.trim().is_empty())
            .or_else(|| fs::read_to_string(super::catalog::cookie_path()).ok());
        let api = LiveApi::new(cookie)?;
        Ok(Self {
            api: Box::new(api),
            playback: PlaybackSession::new(Box::new(super::player::Mpv::new())),
            user_id: None,
            liked: HashSet::new(),
            liked_loaded: false,
        })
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
            State => self
                .playback
                .state(&mut *self.api, &self.liked, self.liked_loaded)
                .map(|state| Reply::State(Box::new(state))),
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
            StartDaily(tracks) => self
                .playback
                .start_queue(&mut *self.api, tracks.clone())
                .map(|()| Reply::Ack),
            StartPlaylist(list) => {
                if list.id == "liked" {
                    let tracks = self.liked_tracks()?;
                    return self
                        .playback
                        .start_queue(&mut *self.api, tracks)
                        .map(|()| Reply::Ack);
                }
                let tracks = json::tracks(&self.api.playlist_tracks(&list.id)?)?;
                self.playback
                    .start_queue(&mut *self.api, tracks)
                    .map(|()| Reply::Ack)
            }
            StartAlbum(album) => {
                let tracks = self.load_album_tracks(album)?;
                self.playback
                    .start_queue(&mut *self.api, tracks)
                    .map(|()| Reply::Ack)
            }
            AppendPlaylist(list) => {
                let tracks = if list.id == "liked" {
                    self.liked_tracks()?
                } else {
                    json::tracks(&self.api.playlist_tracks(&list.id)?)?
                };
                self.playback.append_tracks(tracks);
                Ok(Reply::Ack)
            }
            AppendAlbum(album) => {
                let album = self.resolve_album(album)?;
                let tracks = self.load_album_tracks(&album)?;
                self.playback.append_tracks(tracks);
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
                self.playback.play_standalone(&mut *self.api, track)?;
                Ok(Reply::Ack)
            }
            AlbumTracks(album) => self.load_album_tracks(album).map(Reply::Tracks),
            FavoriteAlbum(album) => {
                let album = self.resolve_album(album)?;
                self.api.subscribe_album(&album.id).map(|()| Reply::Ack)
            }
            Lyrics(id) => json::lyrics(&self.api.lyrics(id)?).map(Reply::Lyrics),
            Play(track) => {
                self.playback.play(&mut *self.api, track)?;
                Ok(Reply::Ack)
            }
            Add(track) => {
                if !track.playable || track.id.is_empty() {
                    return Err(Error::InvalidRequest("This track is unavailable".into()));
                }
                self.playback.queue.push(track.clone());
                Ok(Reply::Ack)
            }
            Remove(index) => self
                .playback
                .remove(&mut *self.api, *index)
                .map(|()| Reply::Ack),
            Move(from, to) => self.playback.move_item(*from, *to).map(|()| Reply::Ack),
            Pause => self.playback.pause().map(|()| Reply::Ack),
            Resume => self.playback.resume().map(|()| Reply::Ack),
            Next(count) => self
                .playback
                .next(&mut *self.api, *count)
                .map(|()| Reply::Ack),
            Prev(count) => self
                .playback
                .previous(&mut *self.api, *count)
                .map(|()| Reply::Ack),
            Seek(seconds) => self.playback.seek(*seconds).map(|()| Reply::Ack),
            Volume(volume) => self.playback.volume(*volume).map(|()| Reply::Ack),
            Clear => self.playback.clear().map(|()| Reply::Ack),
            RestoreSession(session) => self
                .playback
                .restore_session(&mut *self.api, session, &self.liked, self.liked_loaded)
                .map(|state| Reply::State(Box::new(state))),
        }
    }
}
