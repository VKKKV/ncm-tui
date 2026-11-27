use std::{
    env, fs,
    future::Future,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use ncm_api_rs::{ApiClient, CryptoType, NcmError, Query, RequestOption, create_client};
use serde_json::{Value, json};
use tokio::{runtime::Runtime, time::timeout};

use super::stream::{StreamInfo, StreamSource, parse_stream};
use crate::backend::Error;
use crate::model::QualityRequest;

const API_TIMEOUT: Duration = Duration::from_secs(20);
const V1_RETRY_AFTER: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy)]
pub(super) enum Catalog {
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

pub(super) trait MusicApi: Send + StreamSource {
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
    fn subscribe_album(&mut self, id: &str) -> Result<(), Error>;
    fn set_liked(&mut self, uid: &str, id: &str, liked: bool) -> Result<(), Error>;
}

pub(super) struct LiveApi {
    runtime: Runtime,
    client: ApiClient,
    cookie: Option<String>,
    v1_retry_at: Option<Instant>,
}

impl LiveApi {
    pub(super) fn new(cookie: Option<String>) -> Result<Self, Error> {
        let runtime =
            Runtime::new().map_err(|error| Error::Setup(format!("ncm-api runtime: {error}")))?;
        let client = create_client(cookie.clone());
        Ok(Self {
            runtime,
            client,
            cookie,
            v1_retry_at: None,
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
    fn legacy_stream(&self, id: &str, level: &str) -> Result<Option<StreamInfo>, Error> {
        let br = match level {
            "standard" => 128_000,
            "higher" => 192_000,
            "exhigh" => 320_000,
            _ => 999_000,
        };
        let query = Query::new().param("id", id).param("br", &br.to_string());
        let response = self.call(self.client.song_url(&query))?;
        Ok(parse_stream(&response.body, QualityRequest::Legacy(br)))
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

impl StreamSource for LiveApi {
    fn stream_url(&mut self, id: &str, level: &'static str) -> Result<Option<StreamInfo>, Error> {
        if self.v1_retry_at.is_some_and(|retry| Instant::now() < retry) {
            return self.legacy_stream(id, level);
        }
        let data = json!({
            "ids": format!("[{}]", id),
            "level": level,
            "encodeType": "flac",
        });
        let option = RequestOption {
            crypto: CryptoType::Weapi,
            cookie: self.cookie.clone(),
            ..RequestOption::default()
        };
        match self.runtime.block_on(async {
            timeout(
                API_TIMEOUT,
                self.client
                    .request("/api/song/enhance/player/url/v1", data, option),
            )
            .await
        }) {
            Ok(Ok(response)) => {
                self.v1_retry_at = None;
                Ok(parse_stream(&response.body, QualityRequest::V1(level)))
            }
            Err(_)
            | Ok(Err(
                NcmError::Http(_)
                | NcmError::Timeout(_)
                | NcmError::RateLimited(_)
                | NcmError::Api {
                    code: 404 | 405 | 500..=599,
                    ..
                },
            )) => {
                self.v1_retry_at = Some(Instant::now() + V1_RETRY_AFTER);
                self.legacy_stream(id, level)
            }
            Ok(Err(NcmError::AuthRequired(message))) => Err(Error::InvalidResponse(message)),
            Ok(Err(_)) => self.legacy_stream(id, level),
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

pub(super) fn cookie_path() -> PathBuf {
    env::var_os("NCM_COOKIE_FILE")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| state_dir().join("cookie"))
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
    let path = cookie_path();
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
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
    fs::rename(temporary, path)
}
