mod catalog;
mod json;
pub mod ncm_api;
mod playback;
pub(crate) mod player;
mod stream;

use crate::model::{Album, BackendStatus, Lyric, Playback, Playlist, Track};
use crate::session::Session;
use std::{collections::HashSet, fmt, io};

#[derive(Debug, Clone)]
pub enum Request {
    Probe,
    State,
    Search(String),
    SearchPlaylist(String),
    Play(Track),
    Pause,
    Resume,
    Next(u32, bool),
    Prev(u32, bool),
    Seek(f64),
    Volume(u8),
    Add(Track),
    Remove(usize),
    Move(usize, usize),
    Clear,
    Lyrics(String),
    Daily,
    Favorites,
    SavedPlaylists,
    SavedAlbums,
    StartDaily(Vec<Track>),
    StartPlaylist(Playlist),
    StartAlbum(Album),
    AppendPlaylist(Playlist),
    AppendAlbum(Album),
    PlaylistTracks(Playlist),
    PlayStandalone(Track, bool),
    AlbumTracks(Album),
    FavoriteAlbum(Album),
    Like(String, bool),
    ToggleLike(String),
    LikedIds,
    RestoreSession(Session),
}

impl Request {
    pub(crate) fn loads_media(&self) -> bool {
        matches!(
            self,
            Self::Play(_)
                | Self::PlayStandalone(..)
                | Self::StartDaily(_)
                | Self::StartPlaylist(_)
                | Self::StartAlbum(_)
                | Self::Next(..)
                | Self::Prev(..)
                | Self::RestoreSession(_)
        )
    }
}

#[derive(Debug, Clone)]
pub struct PlaybackSnapshot {
    pub playback: Playback,
    pub queue: Vec<Track>,
    pub disconnected: bool,
}

#[derive(Debug, Clone)]
pub enum Reply {
    Status(BackendStatus),
    State(Box<PlaybackSnapshot>),
    Tracks(Vec<Track>),
    Playlists(Vec<Playlist>),
    Albums(Vec<Album>),
    Lyrics(Vec<Lyric>),
    Liked(String, bool),
    LikedIds(Option<HashSet<String>>),
    Ack,
}

#[derive(Debug)]
pub enum Error {
    Setup(String),
    Timeout(String),
    Process(io::Error),
    Exit(String),
    InvalidResponse(String),
    InvalidRequest(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Setup(message) => f.write_str(message),
            Self::Timeout(operation) => write!(f, "ncm-api {operation} timed out"),
            Self::Process(error) => write!(f, "backend process: {error}"),
            Self::Exit(message) => write!(f, "backend: {message}"),
            Self::InvalidResponse(message) => write!(f, "Invalid backend response: {message}"),
            Self::InvalidRequest(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

pub trait Backend: Send {
    fn call(&mut self, request: &Request) -> Result<Reply, Error>;
}
