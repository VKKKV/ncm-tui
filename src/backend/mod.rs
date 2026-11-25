pub mod demo;
mod json;
pub mod ncm_cli;

use crate::model::{Album, BackendStatus, Lyric, Playback, Playlist, Track};
use std::{fmt, io};

#[derive(Debug, Clone)]
pub enum Request {
    Probe,
    State,
    Search(String),
    SearchPlaylist(String),
    Play(Track),
    Pause,
    Resume,
    Next,
    Prev,
    Seek(f64),
    Volume(u8),
    Queue,
    Add(Track),
    Clear,
    Lyrics(String),
    Daily,
    Favorites,
    SavedPlaylists,
    SavedAlbums,
    StartDaily(Vec<Track>),
    StartPlaylist(Playlist),
    StartAlbum(Album),
    PlaylistTracks(Playlist),
    PlayStandalone(Track),
    AlbumTracks(Album),
    FavoriteAlbum(Album),
}

#[derive(Debug, Clone)]
pub enum Reply {
    Status(BackendStatus),
    State(Playback),
    Tracks(Vec<Track>),
    Playlists(Vec<Playlist>),
    Albums(Vec<Album>),
    Lyrics(Vec<Lyric>),
    Ack,
}

#[derive(Debug)]
pub enum Error {
    Setup(String),
    Unsupported(String),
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
            Self::Unsupported(operation) => write!(f, "ncm-cli does not support {operation}"),
            Self::Timeout(operation) => write!(f, "ncm-cli {operation} timed out"),
            Self::Process(error) => write!(f, "ncm-cli process: {error}"),
            Self::Exit(message) => write!(f, "ncm-cli: {message}"),
            Self::InvalidResponse(message) => write!(f, "Invalid ncm-cli response: {message}"),
            Self::InvalidRequest(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

pub trait Backend: Send {
    fn call(&mut self, request: &Request) -> Result<Reply, Error>;
}
