//! Android's media controls, drawn as a `MediaStyle` notification by the Kotlin app.
//!
//! The state crate cannot reach the Activity's class loader, so `gpui_android` registers a
//! [`MediaSink`] before `attach_remote` runs. This module only translates between Sonora's
//! playback model and that sink.

use std::ffi::c_void;
use std::time::Duration;

use anyhow::{Result, anyhow};
use gpui::App;
use music::Track;
use tokio::sync::mpsc;

use super::{Command, MediaSink, take_media_sink};
use crate::{PlaybackState, Repeat};

pub struct Controls {
    sink: Box<dyn MediaSink>,
}

impl Controls {
    pub fn new(
        _hwnd: Option<*mut c_void>,
        _commands: mpsc::UnboundedSender<Command>,
        _cx: &mut App,
    ) -> Result<Self> {
        let sink = take_media_sink()
            .ok_or_else(|| anyhow!("no Android media sink was registered before attach_remote"))?;
        Ok(Self { sink })
    }

    pub fn describe(&mut self, track: Option<&Track>, cover: Option<&str>, _cx: &App) {
        match track {
            Some(track) => self.sink.describe(
                Some(&track.name),
                Some(&track.artists),
                Some(&track.album),
                Some(track.duration),
                cover,
            ),
            None => self.sink.describe(None, None, None, None, None),
        }
    }

    pub fn set_playback(&mut self, state: &PlaybackState, at: Duration) {
        match state {
            PlaybackState::Playing | PlaybackState::Loading => {
                self.sink.playback(true, false, at)
            }
            PlaybackState::Paused => self.sink.playback(false, false, at),
            PlaybackState::Idle | PlaybackState::Failed(_) => self.sink.playback(false, true, at),
        }
    }

    pub fn seeked(&mut self, at: Duration) {
        self.sink.seeked(at);
    }

    pub fn set_volume(&mut self, level: f64) {
        self.sink.set_volume(level);
    }

    pub fn set_shuffle(&mut self, on: bool) {
        self.sink.set_shuffle(on);
    }

    pub fn set_repeat(&mut self, repeat: Repeat) {
        self.sink.set_repeat(repeat);
    }
}
