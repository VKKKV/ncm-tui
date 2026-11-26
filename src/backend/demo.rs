use std::time::Instant;

use serde_json::Value;

use super::{Backend, Error, Reply, Request, json};
use crate::model::{Album, BackendStatus, Playback, Playlist, Track};

pub struct Demo {
    songs: Vec<Track>,
    playlists: Vec<Playlist>,
    albums: Vec<Album>,
    lyrics: Value,
    queue: Vec<Track>,
    queue_index: Option<usize>,
    playing: bool,
    position: f64,
    volume: u8,
    updated: Instant,
}

impl Default for Demo {
    fn default() -> Self {
        let fixture: Value = serde_json::from_str(include_str!("../../fixtures/demo.json"))
            .expect("valid bundled demo JSON");
        let songs = json::tracks(&fixture).expect("demo tracks");
        let has_song = !songs.is_empty();
        Self {
            queue: songs.clone(),
            queue_index: has_song.then_some(0),
            playing: has_song,
            position: 84.0,
            volume: 100,
            songs,
            playlists: json::playlists(&fixture).expect("demo playlists"),
            albums: vec![Album {
                id: "demo-album".into(),
                title: "叶惠美".into(),
                artist: "周杰伦".into(),
                cover: None,
            }],
            lyrics: fixture["lyrics"].clone(),
            updated: Instant::now(),
        }
    }
}

impl Demo {
    fn current(&self) -> Option<&Track> {
        self.queue_index.and_then(|index| self.queue.get(index))
    }

    fn playback(&self) -> Playback {
        Playback {
            track: self.current().cloned(),
            playing: self.playing,
            position: self.position,
            volume: self.volume,
            queue_index: self.queue_index.filter(|index| *index < self.queue.len()),
            queue_len: Some(self.queue.len()),
        }
    }

    fn select(&mut self, index: usize) {
        self.queue_index = (index < self.queue.len()).then_some(index);
        self.playing = self.queue_index.is_some();
        self.position = 0.0;
    }

    fn tick(&mut self) {
        let now = Instant::now();
        if self.playing
            && let Some(duration) = self.current().map(|track| track.duration)
        {
            self.position = (self.position + (now - self.updated).as_secs_f64()).min(duration);
            if self.position >= duration {
                if let Some(next) = self
                    .queue_index
                    .and_then(|i| (i + 1 < self.queue.len()).then_some(i + 1))
                {
                    self.select(next);
                } else {
                    self.playing = false;
                }
            }
        }
        self.updated = now;
    }
}

impl Backend for Demo {
    fn call(&mut self, request: &Request) -> Result<Reply, Error> {
        self.tick();
        match request {
            Request::Probe => return Ok(Reply::Status(BackendStatus::Demo)),
            Request::State => return Ok(Reply::State(self.playback())),
            Request::Search(query) => {
                let query = query.trim().to_lowercase();
                return Ok(Reply::Tracks(
                    self.songs
                        .iter()
                        .filter(|song| {
                            [&song.title, &song.artist, &song.album]
                                .iter()
                                .any(|text| text.to_lowercase().contains(&query))
                        })
                        .cloned()
                        .collect(),
                ));
            }
            Request::SearchPlaylist(query) => {
                let query = query.trim().to_lowercase();
                return Ok(Reply::Playlists(
                    self.playlists
                        .iter()
                        .filter(|list| list.title.to_lowercase().contains(&query))
                        .cloned()
                        .collect(),
                ));
            }
            Request::Play(track) | Request::Add(track) => {
                if !track.playable {
                    return Err(Error::InvalidRequest(
                        "This track is unavailable".to_owned(),
                    ));
                }
                if matches!(request, Request::Add(_)) {
                    self.queue.push(track.clone());
                } else if let Some(index) =
                    self.queue.iter().position(|queued| queued.id == track.id)
                {
                    self.select(index);
                } else {
                    self.queue.push(track.clone());
                    self.select(self.queue.len() - 1);
                }
            }
            Request::Pause => self.playing = false,
            Request::Resume => self.playing = self.current().is_some(),
            Request::Next if !self.queue.is_empty() => {
                let index = self
                    .queue_index
                    .map_or(0, |i| (i + 1).min(self.queue.len() - 1));
                self.select(index);
            }
            Request::Prev if !self.queue.is_empty() => {
                self.select(self.queue_index.unwrap_or_default().saturating_sub(1));
            }
            Request::Next | Request::Prev => {}
            Request::Seek(seconds) if !seconds.is_finite() || *seconds < 0.0 => {
                return Err(Error::InvalidRequest(
                    "Seek position must be a nonnegative number of seconds".to_owned(),
                ));
            }
            Request::Seek(seconds) => {
                if let Some(track) = self.current() {
                    self.position = seconds.min(track.duration);
                }
            }
            Request::Volume(volume) => self.volume = (*volume).min(100),
            Request::Queue => return Ok(Reply::Tracks(self.queue.clone())),
            Request::Clear => {
                self.queue.clear();
                self.select(0);
            }
            Request::Lyrics(id) => return Ok(Reply::Lyrics(json::lyrics(&self.lyrics[id])?)),
            Request::Daily => return Ok(Reply::Tracks(self.songs.clone())),
            Request::Favorites => return Ok(Reply::Playlists(self.playlists.clone())),
            Request::SavedPlaylists => return Ok(Reply::Playlists(self.playlists.clone())),
            Request::SavedAlbums => return Ok(Reply::Albums(self.albums.clone())),
            Request::StartDaily(tracks) => {
                self.queue.clone_from(tracks);
                self.select(0);
            }
            Request::StartPlaylist(list) => {
                if !self.playlists.iter().any(|playlist| playlist.id == list.id) {
                    return Err(Error::InvalidRequest("Unknown demo playlist".to_owned()));
                }
                self.queue.clone_from(&self.songs);
                self.select(0);
            }
            Request::StartAlbum(album) => {
                if !self.albums.iter().any(|saved| saved.id == album.id) {
                    return Err(Error::InvalidRequest("Unknown demo album".to_owned()));
                }
                self.queue.clone_from(&self.songs);
                self.select(0);
            }
            Request::PlaylistTracks(list) => {
                if !self.playlists.iter().any(|playlist| playlist.id == list.id) {
                    return Err(Error::InvalidRequest("Unknown demo playlist".to_owned()));
                }
                return Ok(Reply::Tracks(self.songs.clone()));
            }
            Request::PlayStandalone(track) => {
                if !track.playable || track.id.is_empty() {
                    return Err(Error::InvalidRequest(
                        "This track is unavailable".to_owned(),
                    ));
                }
                self.queue.clear();
                self.queue.push(track.clone());
                self.select(0);
            }
            Request::AlbumTracks(_) => return Ok(Reply::Tracks(self.songs.clone())),
            Request::FavoriteAlbum(album) => {
                if !self.albums.iter().any(|saved| saved.id == album.id) {
                    self.albums.push(album.clone());
                }
            }
        }
        Ok(Reply::Ack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(demo: &mut Demo) -> Playback {
        let Reply::State(state) = demo.call(&Request::State).unwrap() else {
            panic!("state")
        };
        state
    }

    #[test]
    fn demo_starts_playing_and_search_plays_second_track() {
        let mut demo = Demo::default();
        let initial = state(&mut demo);
        assert!(initial.playing);
        assert_eq!(initial.track.unwrap().title, "晴天");
        let Reply::Tracks(found) = demo.call(&Request::Search("稻香".into())).unwrap() else {
            panic!("tracks")
        };
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title, "稻香");
        demo.call(&Request::Play(found[0].clone())).unwrap();
        demo.call(&Request::Pause).unwrap();
        demo.call(&Request::Seek(20.0)).unwrap();
        let playback = state(&mut demo);
        assert!(!playback.playing);
        assert_eq!(playback.queue_index, Some(1));
        assert_eq!(playback.position, 20.0);
        assert_eq!(playback.track.unwrap().title, "稻香");
        demo.call(&Request::Clear).unwrap();
        let cleared = state(&mut demo);
        assert!(cleared.track.is_none());
        assert_eq!(cleared.queue_len, Some(0));

        let unplayable = Track {
            id: "bad".into(),
            playable: false,
            ..Track::default()
        };
        assert!(matches!(
            demo.call(&Request::PlayStandalone(unplayable)),
            Err(Error::InvalidRequest(_))
        ));
    }
}
