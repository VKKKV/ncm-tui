use serde_json::Value;

use super::Error;
use crate::model::{Album, Lyric, Playlist, Track};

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
                "album"
                    | "al"
                    | "artist"
                    | "artists"
                    | "ar"
                    | "creator"
                    | "playlist"
                    | "queue"
                    | "originSongSimpleData"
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

fn top_text(value: &Value, keys: &[&str]) -> Option<String> {
    object_field(value, keys).and_then(scalar)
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

fn artist(value: &Value) -> Option<String> {
    if let Some(list) = value.as_array() {
        let names = list.iter().filter_map(artist).collect::<Vec<_>>();
        return (!names.is_empty()).then(|| names.join(" / "));
    }
    scalar(value).or_else(|| text(value, &["name", "artistName", "title"]))
}

fn id(value: &Value, aliases: &[&str]) -> String {
    let encrypted = top_text(value, &["encryptedId", "encrypted_id", "resourceId"]);
    let plain = top_text(value, &["id"]).or_else(|| top_text(value, aliases));
    let original = top_text(value, &["originalId", "original_id"]);
    encrypted.or(plain).or(original).unwrap_or_default()
}

const COVER_KEYS: &[&str] = &[
    "coverImgUrl",
    "picUrl",
    "coverUrl",
    "albumPicUrl",
    "cover",
    "blurPicUrl",
];
const DURATION_KEYS: &[&str] = &["duration", "durationSec", "durationSeconds"];

fn cover_url(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    if text.starts_with("//") && text.len() > 2 {
        return Some(format!("https:{text}"));
    }
    let http = text
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"));
    let https = text
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"));
    (http || https).then(|| text.to_owned())
}

fn cover_text(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| field(value, &[*key]).and_then(cover_url))
}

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
    let id_source = value
        .get("song")
        .filter(|inner| {
            inner.is_object()
                && object_field(
                    value,
                    &[
                        "id",
                        "encryptedId",
                        "encrypted_id",
                        "resourceId",
                        "songId",
                        "trackId",
                        "originalId",
                        "original_id",
                    ],
                )
                .is_none()
        })
        .unwrap_or(value);
    let id = id(id_source, &["songId", "trackId"]);
    // Account APIs (red heart, liked-list membership) and stream lookup use the
    // top-level numeric original ID; never recurse into nested originSongSimpleData.
    let original_id = top_text(id_source, &["originalId", "original_id"])
        .or_else(|| {
            ["id", "songId", "trackId"].iter().find_map(|key| {
                top_text(id_source, &[*key])
                    .filter(|id| id.bytes().all(|byte| byte.is_ascii_digit()))
            })
        })
        .unwrap_or_default();
    let title = text(value, &["title", "songName", "name", "label"]).or_else(|| scalar(value));
    if title.is_none() && id.is_empty() {
        return None;
    }
    let album = field(value, &["album"]);
    let al = field(value, &["al"]);
    let album_obj = album.or(al);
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
            .or_else(|| album_obj.and_then(|a| scalar(a).or_else(|| text(a, &["name", "title"]))))
            .or_else(|| al.and_then(|a| scalar(a).or_else(|| text(a, &["name", "title"]))))
            .unwrap_or_default(),
        album_id: album
            .map(|a| id_text(a, &["albumId"]))
            .filter(|id| !id.is_empty())
            .or_else(|| {
                al.map(|a| id_text(a, &["albumId"]))
                    .filter(|id| !id.is_empty())
            })
            .or_else(|| text(value, &["albumId"]))
            .unwrap_or_default(),
        cover: cover_text(value, COVER_KEYS)
            .or_else(|| album.and_then(|a| cover_text(a, COVER_KEYS)))
            .or_else(|| al.and_then(|a| cover_text(a, COVER_KEYS))),
        duration: duration(value).unwrap_or_default(),
        playable,
    })
}

fn id_text(value: &Value, aliases: &[&str]) -> String {
    id(value, aliases)
}

fn playlist(value: &Value) -> Option<Playlist> {
    let id = id(value, &["playlistId"]);
    if id.is_empty() {
        return None;
    }
    Some(Playlist {
        title: text(value, &["title", "playlistName", "name"])
            .unwrap_or_else(|| "Favorites".to_owned()),
        id,
        cover: cover_text(value, COVER_KEYS),
    })
}

fn album(value: &Value) -> Option<Album> {
    let source = value
        .get("album")
        .filter(|inner| inner.is_object() && object_field(value, &["id", "albumId"]).is_none())
        .unwrap_or(value);
    let id = id(source, &["albumId"]);
    if id.is_empty() {
        return None;
    }
    Some(Album {
        title: text(source, &["title", "albumName", "name"]).unwrap_or_else(|| "Album".to_owned()),
        id,
        artist: field(source, &["artists", "artist", "ar", "artistName"])
            .and_then(artist)
            .or_else(|| field(value, &["artists", "artist", "ar", "artistName"]).and_then(artist))
            .unwrap_or_default(),
        cover: cover_text(source, COVER_KEYS)
            .or_else(|| value.get("album").and_then(|a| cover_text(a, COVER_KEYS))),
    })
}

pub(super) fn album_cover(value: &Value) -> Option<String> {
    value
        .get("album")
        .and_then(|a| cover_text(a, COVER_KEYS))
        .or_else(|| {
            ["data", "result"]
                .iter()
                .find_map(|key| value.get(*key).and_then(album_cover))
        })
        .or_else(|| cover_text(value, COVER_KEYS))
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

fn track_rows(items: Option<&[Value]>) -> Result<Vec<Track>, Error> {
    let rows = items.ok_or_else(|| Error::InvalidResponse("missing track list".to_owned()))?;
    let result: Vec<_> = rows.iter().filter_map(track).collect();
    if result.is_empty() && !rows.is_empty() {
        return Err(Error::InvalidResponse("missing track metadata".to_owned()));
    }
    Ok(result)
}

pub(super) fn playlists(value: &Value) -> Result<Vec<Playlist>, Error> {
    let keys = &["playlists", "playlist", "list", "items", "records"];
    if let Some(rows) = find_items(value, keys, true) {
        let result: Vec<_> = rows.iter().filter_map(playlist).collect();
        if result.is_empty() && !rows.is_empty() {
            return Err(Error::InvalidResponse("missing playlist IDs".to_owned()));
        }
        return Ok(result);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_track_ids_and_playlists_from_inline_json() {
        let sample: Value = serde_json::json!({
            "songs": [{"encryptedId": "sample-a", "originalId": "186016", "name": "晴天"}],
            "playlists": [{"encryptedId": "sample-list", "originalId": "1", "name": "Sample Playlist"}]
        });
        let sample_tracks = tracks(&sample).unwrap();
        assert_eq!(sample_tracks[0].id, "sample-a");
        let sample_lists = playlists(&sample).unwrap();
        assert_eq!(sample_lists[0].id, "sample-list");

        let search: Value = serde_json::from_str(
            r#"{
              "code": 200,
              "data": {"result": {"songs": [
                {"song": {"songName": "晴天", "encryptedId": "song-a", "originalId": 123456789012345678901, "duration": 269947},
                 "artists": [{"name": "周杰伦"}, {"name": "客座歌手"}],
                 "album": {"name": "叶惠美", "picUrl": "https://example.test/album.jpg"},
                 "privilege": {"visible": true, "plLevel": "standard"}},
                {"name": "隐藏歌曲", "id": 79, "visible": false, "freeTrailFlag": true},
                {"title": "试听歌曲", "id": "trial-id", "originalId": "80", "plLevel": "none", "freeTrailFlag": true},
                {"name": "无音源", "id": "missing-audio", "privilege": {"plLevel": "none"}},
                {"name": "无版权", "id": "no-permission", "playFlag": false}
              ]}}
            }"#,
        )
        .unwrap();
        let found = tracks(&search).unwrap();
        assert_eq!(found[0].id, "song-a");
        assert_eq!(found[0].original_id, "123456789012345678901");
        assert_eq!(found[0].like_id(), "123456789012345678901");
        assert!(found[0].playable);
        assert!(!found[1].playable);
        assert!(found[2].playable);
        assert!(!found[3].playable);
        assert!(!found[4].playable);

        let fallback: Value = serde_json::json!({
            "songs": [{"originalId": "999", "name": "Fallback"}]
        });
        assert_eq!(tracks(&fallback).unwrap()[0].id, "999");
    }

    #[test]
    fn extracts_album_and_track_covers_across_fallbacks_and_rejects_empty_urls() {
        let albums_payload = serde_json::json!({
            "data": [
                {
                    "id": 10,
                    "name": "Blur Only",
                    "picUrl": "",
                    "blurPicUrl": "https://example.test/blur.jpg"
                },
                {
                    "album": {
                        "id": 11,
                        "name": "Wrapped",
                        "picUrl": "//example.test/wrapped.jpg"
                    },
                    "artist": {"name": "Artist"}
                },
                {
                    "id": 12,
                    "name": "Invalid Numeric",
                    "picUrl": 0,
                    "cover": "none"
                }
            ]
        });
        let parsed = albums(&albums_payload["data"]).unwrap();
        assert_eq!(
            parsed[0].cover.as_deref(),
            Some("https://example.test/blur.jpg")
        );
        assert_eq!(
            parsed[1].cover.as_deref(),
            Some("https://example.test/wrapped.jpg")
        );
        assert_eq!(parsed[1].artist, "Artist");
        assert_eq!(parsed[2].cover, None);

        let album_response = serde_json::json!({
            "album": {
                "id": 20,
                "name": "Album 20",
                "picUrl": "http://example.test/top-album.jpg"
            },
            "songs": [
                {
                    "id": 200,
                    "name": "Track A",
                    "album": "Album 20",
                    "al": {"id": 20, "name": "Album 20", "picUrl": "https://example.test/al.jpg"}
                }
            ]
        });
        assert_eq!(
            album_cover(&album_response).as_deref(),
            Some("http://example.test/top-album.jpg")
        );
        let parsed_tracks = tracks(&album_response).unwrap();
        assert_eq!(
            parsed_tracks[0].cover.as_deref(),
            Some("https://example.test/al.jpg")
        );
        assert_eq!(parsed_tracks[0].album_id, "20");
    }

    #[test]
    fn cloudsearch_cover_track_ignores_nested_origin_song_id() {
        let payload = serde_json::json!({
            "code": 200,
            "result": {
                "songs": [
                    {
                        "id": 2668397359_u64,
                        "name": "晴天 (原唱 周杰伦)",
                        "ar": [{"id": 1, "name": "RyaVocal"}],
                        "al": {"id": 2, "name": "晴天", "picUrl": "https://example.test/cover.jpg"},
                        "dt": 270000,
                        "originSongSimpleData": {
                            "songId": 186016,
                            "name": "晴天",
                            "artists": [{"id": 6452, "name": "周杰伦"}],
                            "albumMeta": {"id": 18903, "name": "叶惠美"}
                        }
                    },
                    {
                        "id": "encrypted-cover",
                        "name": "晴天 (翻唱)",
                        "originSongSimpleData": {"songId": 186016}
                    }
                ]
            }
        });
        let parsed = tracks(&payload).unwrap();
        assert_eq!(parsed[0].id, "2668397359");
        assert_eq!(parsed[0].original_id, "2668397359");
        assert_eq!(parsed[0].like_id(), "2668397359");
        assert_eq!(parsed[1].id, "encrypted-cover");
        assert_eq!(parsed[1].original_id, "");
    }
}
