use std::collections::HashSet;

use super::{
    Error, PlaybackSnapshot,
    player::Audio,
    stream::{StreamResolver, StreamSource},
};
use crate::model::{AudioQuality, Playback, Track};
use crate::session::Session;

pub(super) struct PlaybackSession {
    player: Box<dyn Audio>,
    queue: Vec<Track>,
    index: Option<usize>,
    quality: Option<AudioQuality>,
}

impl PlaybackSession {
    pub(super) fn new(player: Box<dyn Audio>) -> Self {
        Self {
            player,
            queue: Vec::new(),
            index: None,
            quality: None,
        }
    }

    fn current(&self) -> Option<&Track> {
        self.index.and_then(|index| self.queue.get(index))
    }

    fn load_track(
        &mut self,
        api: &mut dyn StreamSource,
        track: &Track,
        start: f64,
        paused: bool,
    ) -> Result<AudioQuality, Error> {
        let stream = StreamResolver::resolve(api, track)?;
        self.player.load(&stream.url, start, paused)?;
        Ok(stream.quality)
    }

    fn set_current(&mut self, current: Option<(usize, AudioQuality)>) {
        let (index, quality) = current.unzip();
        self.index = index;
        self.quality = quality;
    }

    fn play_index(
        &mut self,
        api: &mut dyn StreamSource,
        index: usize,
        paused: bool,
    ) -> Result<(), Error> {
        let track = self.queue[index].clone();
        let quality = self.load_track(api, &track, 0.0, paused)?;
        self.set_current(Some((index, quality)));
        Ok(())
    }

    pub(super) fn start_queue(
        &mut self,
        api: &mut dyn StreamSource,
        tracks: Vec<Track>,
    ) -> Result<(), Error> {
        let queue: Vec<_> = tracks
            .into_iter()
            .filter(|track| track.playable && !track.id.is_empty())
            .collect();
        let mut last_error = None;
        for (index, track) in queue.iter().enumerate() {
            match self.load_track(api, track, 0.0, false) {
                Ok(quality) => {
                    self.queue = queue;
                    self.set_current(Some((index, quality)));
                    return Ok(());
                }
                Err(error @ (Error::InvalidRequest(_) | Error::InvalidResponse(_))) => {
                    last_error = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_error.unwrap_or_else(|| Error::InvalidResponse("No playable tracks".into())))
    }

    pub(super) fn restore_session(
        &mut self,
        api: &mut dyn StreamSource,
        session: &Session,
        liked: &HashSet<String>,
        liked_loaded: bool,
    ) -> Result<PlaybackSnapshot, Error> {
        self.player.set_volume(session.volume.min(100))?;
        let index = session.index.filter(|&index| index < session.queue.len());
        let current = if let Some(index) = index {
            match self.load_track(api, &session.queue[index], session.position, true) {
                Ok(quality) => Some((index, quality)),
                Err(error) => {
                    if self.index.is_none() {
                        self.queue.clone_from(&session.queue);
                    }
                    return Err(error);
                }
            }
        } else {
            self.player.stop()?;
            None
        };
        self.queue.clone_from(&session.queue);
        self.set_current(current);
        self.state(api, liked, liked_loaded)
    }

    fn advance(
        &mut self,
        api: &mut dyn StreamSource,
        from: usize,
        count: u32,
        paused: bool,
    ) -> Result<(), Error> {
        let mut remaining = count.max(1);
        let mut failure = None;
        for index in from + 1..self.queue.len() {
            match self.play_index(api, index, paused) {
                Ok(()) => {
                    remaining -= 1;
                    failure = None;
                    if remaining == 0 {
                        break;
                    }
                }
                Err(error @ (Error::InvalidRequest(_) | Error::InvalidResponse(_))) => {
                    failure = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        failure.map_or(Ok(()), Err)
    }

    pub(super) fn add(&mut self, track: &Track) -> Result<(), Error> {
        if !track.playable || track.id.is_empty() {
            return Err(Error::InvalidRequest("This track is unavailable".into()));
        }
        self.queue.push(track.clone());
        Ok(())
    }

    pub(super) fn append_tracks(&mut self, tracks: Vec<Track>) {
        self.queue.extend(
            tracks
                .into_iter()
                .filter(|track| track.playable && !track.id.is_empty()),
        );
    }

    pub(super) fn state(
        &mut self,
        api: &mut dyn StreamSource,
        liked: &HashSet<String>,
        liked_loaded: bool,
    ) -> Result<PlaybackSnapshot, Error> {
        let mut audio = self.player.state()?;
        if audio.idle
            && let Some(index) = self.index
        {
            self.set_current(None);
            if !audio.disconnected {
                self.advance(api, index, 1, false)?;
                if self.index.is_some() {
                    audio = self.player.state()?;
                    if audio.idle {
                        self.set_current(None);
                    }
                }
            }
        }
        let position = if self.index.is_some() {
            audio
                .duration
                .map_or(audio.position, |duration| audio.position.min(duration))
        } else {
            0.0
        };
        let liked = liked_loaded
            .then(|| self.current().map(|track| liked.contains(track.like_id())))
            .flatten();
        Ok(PlaybackSnapshot {
            playback: Playback {
                track: self.current().cloned(),
                liked,
                playing: self.index.is_some() && audio.playing,
                position,
                volume: audio.volume,
                queue_index: self.index,
                queue_len: Some(self.queue.len()),
                quality: self.quality.clone(),
            },
            queue: self.queue.clone(),
            disconnected: audio.disconnected,
        })
    }

    pub(super) fn play(&mut self, api: &mut dyn StreamSource, track: &Track) -> Result<(), Error> {
        if !track.playable || track.id.is_empty() {
            return Err(Error::InvalidRequest("This track is unavailable".into()));
        }
        if let Some(index) = self.queue.iter().position(|queued| queued.id == track.id) {
            self.play_index(api, index, false)?;
        } else {
            let quality = self.load_track(api, track, 0.0, false)?;
            self.queue.push(track.clone());
            self.set_current(Some((self.queue.len() - 1, quality)));
        }
        Ok(())
    }

    pub(super) fn play_standalone(
        &mut self,
        api: &mut dyn StreamSource,
        track: &Track,
        paused: bool,
    ) -> Result<(), Error> {
        let quality = self.load_track(api, track, 0.0, paused)?;
        let index = self
            .queue
            .iter()
            .position(|queued| queued.id == track.id)
            .unwrap_or_else(|| {
                self.queue.push(track.clone());
                self.queue.len() - 1
            });
        self.set_current(Some((index, quality)));
        Ok(())
    }

    pub(super) fn remove(&mut self, api: &mut dyn StreamSource, index: usize) -> Result<(), Error> {
        if index >= self.queue.len() {
            return Err(Error::InvalidRequest("Queue index is out of range".into()));
        }
        if self.index == Some(index) {
            let replacement = self.queue.get(index + 1).cloned();
            let result = if let Some(track) = replacement {
                self.load_track(api, &track, 0.0, false).map(Some)
            } else {
                self.player.stop().map(|()| None)
            };
            match result {
                Ok(quality) => {
                    self.queue.remove(index);
                    self.set_current(quality.map(|quality| (index, quality)));
                }
                Err(error) => {
                    if self.player.stop().is_ok() {
                        self.queue.remove(index);
                        self.set_current(None);
                    }
                    return Err(error);
                }
            }
        } else {
            self.queue.remove(index);
            if let Some(current) = self.index.filter(|current| *current > index) {
                self.index = Some(current - 1);
            }
        }
        Ok(())
    }

    pub(super) fn move_item(&mut self, from: usize, to: usize) -> Result<(), Error> {
        let len = self.queue.len();
        if from >= len || to >= len {
            return Err(Error::InvalidRequest("Queue index is out of range".into()));
        }
        if from != to {
            let track = self.queue.remove(from);
            self.queue.insert(to, track);
            match self.index {
                Some(current) if current == from => self.index = Some(to),
                Some(current) if from < current && to >= current => self.index = Some(current - 1),
                Some(current) if from > current && to <= current => self.index = Some(current + 1),
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn pause(&mut self) -> Result<(), Error> {
        if self.current().is_some() {
            self.player.pause()?;
        }
        Ok(())
    }

    pub(super) fn resume(&mut self) -> Result<(), Error> {
        if self.current().is_some() {
            self.player.resume()?;
        }
        Ok(())
    }

    pub(super) fn next(
        &mut self,
        api: &mut dyn StreamSource,
        count: u32,
        paused: bool,
    ) -> Result<(), Error> {
        if let Some(index) = self.index {
            self.advance(api, index, count, paused)?;
        }
        Ok(())
    }

    pub(super) fn previous(
        &mut self,
        api: &mut dyn StreamSource,
        count: u32,
        paused: bool,
    ) -> Result<(), Error> {
        for _ in 0..count.max(1) {
            let Some(index) = self.index.and_then(|index| index.checked_sub(1)) else {
                break;
            };
            self.play_index(api, index, paused)?;
        }
        Ok(())
    }

    pub(super) fn seek(&mut self, seconds: f64) -> Result<(), Error> {
        if !seconds.is_finite() || seconds < 0.0 {
            return Err(Error::InvalidRequest(
                "Seek position must be a nonnegative number of seconds".into(),
            ));
        }
        if self.current().is_some() {
            self.player.seek(seconds)?;
        }
        Ok(())
    }

    pub(super) fn volume(&mut self, volume: u8) -> Result<(), Error> {
        self.player.set_volume(volume.min(100))
    }

    pub(super) fn clear(&mut self) -> Result<(), Error> {
        self.player.stop()?;
        self.queue.clear();
        self.set_current(None);
        Ok(())
    }
}
