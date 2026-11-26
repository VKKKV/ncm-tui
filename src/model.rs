#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Track {
    pub id: String,

    pub original_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_id: String,
    pub cover: Option<String>,
    pub duration: f64,
    pub playable: bool,
}

impl Track {
    pub fn like_id(&self) -> &str {
        if self.original_id.is_empty() {
            &self.id
        } else {
            &self.original_id
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Playlist {
    pub id: String,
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

#[derive(Debug, Clone, Default)]
pub struct Playback {
    pub track: Option<Track>,
    pub liked: Option<bool>,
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
    Setup(String),
    Error(String),
}

pub const SETUP_COMMANDS: [&str; 2] = ["ncm-tui --login", "mpv --version"];
