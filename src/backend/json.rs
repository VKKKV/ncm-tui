use serde_json::Value;

use super::Error;
use crate::model::{Album, Lyric, Playback, Playlist, Track};

fn object_field<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|key| value.get(key).filter(|field| !field.is_null()))
}

// Descend through response/record wrappers without borrowing another record's metadata.
fn field<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    object_field(value, keys).or_else(|| {
        value.as_object()?.iter().find_map(|(key, child)| {
            if matches!(
                key.as_str(),
                "album" | "al" | "artist" | "artists" | "ar" | "creator" | "playlist" | "queue"
            ) {
                return None;
            }
            field(child, keys)
        })
    })
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn text(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| field(value, &[*key]).and_then(scalar))
}

fn num(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
}

pub(super) fn boolean(value: &Value) -> Option<bool> {
    value.as_bool().or_else(|| match value {
        Value::String(s) => match s.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        _ => match value.as_i64()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        },
    })
}

fn count(value: &Value) -> Option<usize> {
    value
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .or_else(|| value.as_str()?.parse().ok())
}

fn artist(value: &Value) -> Option<String> {
    if let Some(list) = value.as_array() {
        let names = list.iter().filter_map(artist).collect::<Vec<_>>();
        return (!names.is_empty()).then(|| names.join(" / "));
    }
    scalar(value).or_else(|| text(value, &["name", "artistName", "title"]))
}

fn ids(value: &Value, aliases: &[&str]) -> (String, String) {
    let plain = text(value, &["id"]);
    let encrypted = text(value, &["encryptedId", "encrypted_id", "resourceId"])
        .or_else(|| text(value, aliases));
    let original = text(value, &["originalId", "original_id"])
        .or_else(|| plain.filter(|id| id.bytes().all(|b| b.is_ascii_digit())))
        .unwrap_or_default();
    let id = encrypted
        .or_else(|| text(value, &["id"]))
        .or_else(|| (!original.is_empty()).then(|| original.clone()))
        .unwrap_or_default();
    (id, original)
}

const COVER_KEYS: &[&str] = &["coverImgUrl", "picUrl", "coverUrl", "albumPicUrl", "cover"];
const DURATION_KEYS: &[&str] = &["duration", "durationSec", "durationSeconds"];

fn duration(value: &Value) -> Option<f64> {
    if let Some(milliseconds) = field(value, &["durationMs", "dt"]).and_then(num) {
        return Some((milliseconds / 1000.0).max(0.0));
    }
    // API results sometimes use milliseconds for `duration`; playback state uses seconds.
    field(value, DURATION_KEYS)
        .and_then(num)
        .map(|n| if n > 10_000.0 { n / 1000.0 } else { n.max(0.0) })
}

fn track(value: &Value) -> Option<Track> {
    let (id, original_id) = ids(value, &["songId", "trackId"]);
    let title = text(value, &["title", "songName", "name", "label"]).or_else(|| scalar(value));
    if title.is_none() && id.is_empty() {
        return None;
    }
    let album = field(value, &["album", "al"]);
    let flag = |keys: &[&str]| field(value, keys).and_then(boolean);
    let trial = flag(&["freeTrailFlag", "freeTrialFlag"]) == Some(true);
    let no_level = text(value, &["plLevel"]).is_some_and(|s| {
        matches!(
            s.to_ascii_lowercase().as_str(),
            "none" | "0" | "unavailable"
        )
    });
    let playable = !id.is_empty()
        && flag(&["visible"]) != Some(false)
        && flag(&["playable"]) != Some(false)
        && (trial || (flag(&["playFlag"]) != Some(false) && !no_level));
    Some(Track {
        title: title.unwrap_or_else(|| id.clone()),
        id,
        original_id,
        artist: field(value, &["artists", "ar", "artist", "artistName"])
            .and_then(artist)
            .unwrap_or_default(),
        album: text(value, &["albumName"])
            .or_else(|| album.and_then(|a| scalar(a).or_else(|| text(a, &["name", "title"]))))
            .unwrap_or_default(),
        album_id: album
            .and_then(|a| {
                let (id, _) = ids(a, &["albumId"]);
                (!id.is_empty()).then_some(id)
            })
            .or_else(|| text(value, &["albumId"]))
            .unwrap_or_default(),
        cover: text(value, COVER_KEYS).or_else(|| album.and_then(|a| text(a, COVER_KEYS))),
        duration: duration(value).unwrap_or_default(),
        playable,
    })
}

fn playlist(value: &Value) -> Option<Playlist> {
    let (id, original_id) = ids(value, &["playlistId"]);
    if id.is_empty() {
        return None;
    }
    Some(Playlist {
        title: text(value, &["title", "playlistName", "name"])
            .unwrap_or_else(|| "Favorites".to_owned()),
        id,
        original_id,
        cover: text(value, COVER_KEYS),
    })
}

fn album(value: &Value) -> Option<Album> {
    let (id, _) = ids(value, &["albumId"]);
    if id.is_empty() {
        return None;
    }
    Some(Album {
        title: text(value, &["title", "albumName", "name"]).unwrap_or_else(|| "Album".to_owned()),
        id,
        artist: field(value, &["artists", "artist", "ar", "artistName"])
            .and_then(artist)
            .unwrap_or_default(),
        cover: text(value, COVER_KEYS),
    })
}

fn find_items<'a>(value: &'a Value, keys: &[&str], direct_array: bool) -> Option<&'a [Value]> {
    if direct_array && let Some(items) = value.as_array() {
        return Some(items);
    }
    keys.iter()
        .find_map(|key| value.get(key)?.as_array().map(Vec::as_slice))
        .or_else(|| {
            value
                .as_object()?
                .values()
                .find_map(|child| find_items(child, keys, false))
        })
}

pub(super) fn tracks(value: &Value) -> Result<Vec<Track>, Error> {
    let items = find_items(
        value,
        &[
            "songs",
            "tracks",
            "queue",
            "recommendSongs",
            "dailySongs",
            "recommend",
            "list",
            "items",
            "records",
        ],
        true,
    );
    track_rows(items)
}

pub(super) fn mixed_tracks(value: &Value) -> Result<Vec<Track>, Error> {
    track_rows(find_items(value, &["songs", "tracks"], false))
}

fn track_rows(items: Option<&[Value]>) -> Result<Vec<Track>, Error> {
    let rows = items.ok_or_else(|| Error::InvalidResponse("missing track list".to_owned()))?;
    let result: Vec<_> = rows.iter().filter_map(track).collect();
    if result.is_empty() && !rows.is_empty() {
        return Err(Error::InvalidResponse("missing track metadata".to_owned()));
    }
    Ok(result)
}

pub(super) fn playlists(
    value: &Value,
    favorites: bool,
    mixed_search: bool,
) -> Result<Vec<Playlist>, Error> {
    let keys: &[_] = if mixed_search {
        &["playlists", "playlist"]
    } else {
        &["playlists", "playlist", "list", "items", "records"]
    };
    if let Some(rows) = find_items(value, keys, !mixed_search) {
        let result: Vec<_> = rows.iter().filter_map(playlist).collect();
        if result.is_empty() && !rows.is_empty() {
            return Err(Error::InvalidResponse("missing playlist IDs".to_owned()));
        }
        return Ok(result);
    }
    if favorites
        && let Some(found) = object_field(value, &["playlist", "favorite", "favoritePlaylist"])
            .and_then(playlist)
            .or_else(|| playlist(value))
    {
        return Ok(vec![found]);
    }
    Err(Error::InvalidResponse("missing playlist list".to_owned()))
}

pub(super) fn albums(value: &Value) -> Result<Vec<Album>, Error> {
    let items = find_items(
        value,
        &["albums", "album", "list", "items", "records"],
        true,
    );
    let rows = items.ok_or_else(|| Error::InvalidResponse("missing album list".to_owned()))?;
    let result: Vec<_> = rows.iter().filter_map(album).collect();
    if result.is_empty() && !rows.is_empty() {
        return Err(Error::InvalidResponse("missing album IDs".to_owned()));
    }
    Ok(result)
}

pub(super) fn playback(value: &Value) -> Result<Playback, Error> {
    let state = field(value, &["state", "playback"]).unwrap_or(value);
    let status = text(state, &["status", "playbackStatus"]).map(|s| s.to_ascii_lowercase());
    let position = object_field(
        state,
        &[
            "position",
            "positionSec",
            "timePos",
            "currentTime",
            "elapsed",
        ],
    )
    .and_then(num)
    .or_else(|| {
        object_field(state, &["positionMs"])
            .and_then(num)
            .map(|n| n / 1000.0)
    });
    let playing = object_field(state, &["playing", "isPlaying"]).and_then(boolean);
    let queue = object_field(state, &["queue"]);
    let queue_len = object_field(
        state,
        &["queueLength", "queueLen", "queueSize", "queue_len"],
    )
    .and_then(count)
    .or_else(|| {
        queue.and_then(|q| {
            object_field(q, &["total", "length", "count"])
                .and_then(count)
                .or_else(|| find_items(q, &["items", "songs", "tracks"], true).map(<[Value]>::len))
        })
    });
    let queue_index = object_field(state, &["currentIndex", "queueIndex", "queue_index"])
        .and_then(count)
        .or_else(|| {
            object_field(state, &["queuePosition"])
                .and_then(count)
                .and_then(|n| n.checked_sub(1))
        })
        .or_else(|| queue.and_then(|q| object_field(q, &["currentIndex", "index"]).and_then(count)))
        .filter(|&i| queue_len.is_none_or(|n| i < n));
    let track = if status.as_deref() == Some("stopped") {
        None
    } else {
        object_field(state, &["currentTrack", "currentSong", "track", "song"])
            .and_then(track)
            .or_else(|| track(state))
    };
    let volume = object_field(state, &["volume"]).and_then(num);
    if status.is_none()
        && playing.is_none()
        && position.is_none()
        && volume.is_none()
        && queue_len.is_none()
        && track.is_none()
    {
        return Err(Error::InvalidResponse("missing playback state".to_owned()));
    }
    Ok(Playback {
        track,
        playing: status.as_deref() == Some("playing")
            || (playing == Some(true)
                && object_field(state, &["paused", "isPaused"]).and_then(boolean) != Some(true)),
        position: position.unwrap_or_default().max(0.0),
        volume: volume.unwrap_or(100.0).round().clamp(0.0, 100.0) as u8,
        queue_index,
        queue_len,
    })
}

fn lrc(raw: &str) -> Vec<Lyric> {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let mut rest = line.trim();
        let mut times = Vec::new();
        while let Some((tag, following)) =
            rest.strip_prefix('[').and_then(|line| line.split_once(']'))
        {
            let Some((minutes, seconds)) = tag.split_once(':') else {
                break;
            };
            let (Ok(minutes), Ok(seconds)) = (minutes.parse::<u32>(), seconds.parse::<f64>())
            else {
                break;
            };
            if !(0.0..60.0).contains(&seconds) {
                break;
            }
            times.push(f64::from(minutes) * 60.0 + seconds);
            rest = following;
        }
        if !rest.trim().is_empty() {
            lines.extend(times.into_iter().map(|at| Lyric {
                at,
                text: rest.trim().to_owned(),
            }));
        }
    }
    lines
}

fn lyric_lines(value: &Value) -> Option<Vec<Lyric>> {
    if let Some(raw) = value.as_str() {
        return Some(lrc(raw));
    }
    if let Some(rows) = value.as_array() {
        return Some(
            rows.iter()
                .filter_map(|row| {
                    let at = field(row, &["at", "time", "timestamp", "seconds"])
                        .and_then(num)
                        .or_else(|| {
                            field(row, &["timeMs", "timestampMs"])
                                .and_then(num)
                                .map(|n| n / 1000.0)
                        })?;
                    let text = text(row, &["text", "line", "lyric"])?;
                    (at >= 0.0).then_some(Lyric { at, text })
                })
                .collect(),
        );
    }
    let mut empty = None;
    for key in ["lrc", "lyric", "lyrics", "lines", "data", "result"] {
        if let Some(lines) = value.get(key).and_then(lyric_lines) {
            if !lines.is_empty() {
                return Some(lines);
            }
            empty = Some(lines);
        }
    }
    if value.is_null() || value.as_object().is_some_and(|fields| fields.is_empty()) {
        return Some(Vec::new());
    }
    empty
}

fn translated_lyrics(value: &Value) -> Option<Vec<Lyric>> {
    value.get("tlyric").and_then(lyric_lines).or_else(|| {
        ["lyrics", "data", "result"]
            .iter()
            .find_map(|key| translated_lyrics(value.get(key)?))
    })
}

pub(super) fn lyrics(value: &Value) -> Result<Vec<Lyric>, Error> {
    let original = lyric_lines(value);
    let mut result = match original {
        Some(lines) if !lines.is_empty() => lines,
        empty => translated_lyrics(value)
            .or(empty)
            .ok_or_else(|| Error::InvalidResponse("missing lyrics".to_owned()))?,
    };
    result.sort_by(|a, b| a.at.total_cmp(&b.at));
    Ok(result)
}
