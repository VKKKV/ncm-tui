use serde_json::Value;

use super::Error;
use crate::model::{AudioQuality, QualityLevel, QualityRequest, Track};

#[derive(Debug, Clone)]
pub(super) struct StreamInfo {
    pub(super) url: String,
    pub(super) quality: AudioQuality,
}

pub(super) fn parse_stream(body: &Value, request: QualityRequest) -> Option<StreamInfo> {
    let item = body
        .get("data")
        .and_then(Value::as_array)
        .and_then(|data| data.first())?;
    let url = item
        .get("url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())?;
    let bitrate = item.get("br").and_then(Value::as_u64).unwrap_or_default();
    let level = match item.get("level").and_then(Value::as_str).map(str::trim) {
        Some(level) if !level.is_empty() && level != "none" => {
            QualityLevel::Reported(level.to_owned())
        }
        _ => match (item.get("type").and_then(Value::as_str), bitrate) {
            (Some("flac"), _) => QualityLevel::Inferred("lossless"),
            (Some("mp3" | "aac"), 320_000..) => QualityLevel::Inferred("exhigh"),
            (Some("mp3" | "aac"), 192_000..) => QualityLevel::Inferred("higher"),
            (Some("mp3" | "aac"), 128_000..) => QualityLevel::Inferred("standard"),
            _ => QualityLevel::Unknown,
        },
    };
    Some(StreamInfo {
        url: url.to_owned(),
        quality: AudioQuality {
            request,
            level,
            bitrate,
            size: item.get("size").and_then(Value::as_u64).unwrap_or_default(),
            trial: item
                .get("freeTrialInfo")
                .is_some_and(|value| !value.is_null()),
        },
    })
}

pub(super) trait StreamSource {
    fn stream_url(&mut self, id: &str, level: &'static str) -> Result<Option<StreamInfo>, Error>;
}

pub(super) struct StreamResolver;

impl StreamResolver {
    pub(super) fn resolve(api: &mut dyn StreamSource, track: &Track) -> Result<StreamInfo, Error> {
        if !track.playable || track.like_id().is_empty() {
            return Err(Error::InvalidRequest("This track is unavailable".into()));
        }
        let primary = track.like_id();
        let mut trial = None;
        let mut last_error = None;
        for level in [
            "jymaster", "hires", "lossless", "exhigh", "higher", "standard",
        ] {
            let alternate =
                (!track.id.is_empty() && primary != track.id).then_some(track.id.as_str());
            for id in std::iter::once(primary).chain(alternate) {
                match api.stream_url(id, level) {
                    Ok(Some(info)) if !info.quality.trial => return Ok(info),
                    Ok(Some(info)) => {
                        trial.get_or_insert(info);
                    }
                    Ok(None) => {}
                    Err(error @ (Error::InvalidRequest(_) | Error::InvalidResponse(_))) => {
                        last_error = Some(error);
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        if let Some(info) = trial {
            return Ok(info);
        }
        Err(last_error.unwrap_or_else(|| {
            Error::InvalidResponse("No playback URL for any quality level".into())
        }))
    }
}
