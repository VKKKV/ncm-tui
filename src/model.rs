#[derive(Debug, Clone, Default)]
pub struct Track {
    pub id: String,
    pub original_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover: Option<String>,
    pub duration: f64,
    pub playable: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Playlist {
    pub id: String,
    pub original_id: String,
    pub title: String,
    pub cover: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Album {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub cover: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayMode {
    Sequential,
    Shuffle,
}

impl PlayMode {
    pub fn cli_value(self) -> &'static str {
        match self {
            Self::Sequential => "list",
            Self::Shuffle => "random",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Playback {
    pub track: Option<Track>,
    pub playing: bool,
    pub position: f64,
    pub volume: u8,
    pub queue_index: Option<usize>,
    pub queue_len: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct Lyric {
    pub at: f64,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub enum BackendStatus {
    #[default]
    Checking,
    Ready,
    Demo,
    Setup(String),
    Error(String),
}

pub const SETUP_COMMANDS: [&str; 3] = [
    "npm install -g @music163/ncm-cli",
    "ncm-cli configure",
    "ncm-cli login --background",
];
