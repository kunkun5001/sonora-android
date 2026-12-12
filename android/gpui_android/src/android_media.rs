//! Sonora's media notification on Android.
//!
//! `state` owns what should be shown; this module is the sink it calls. The Kotlin
//! `SonoraMedia` object turns those calls into a `MediaSession` and a `MediaStyle`
//! notification, and sends its transport buttons back through `nativeMediaCommand`.

use std::time::Duration;

use state::MediaSink;

pub struct AndroidMedia;

impl MediaSink for AndroidMedia {
    fn describe(
        &mut self,
        title: Option<&str>,
        artist: Option<&str>,
        album: Option<&str>,
        duration: Option<Duration>,
        cover: Option<&str>,
    ) {
        crate::java::media_describe(
            title,
            artist,
            album,
            duration.map_or(0, |duration| duration.as_millis() as u64),
            cover,
        );
    }

    fn playback(&mut self, playing: bool, stopped: bool, at: Duration) {
        crate::java::media_playback(playing, stopped, at.as_millis() as u64);
    }
}
