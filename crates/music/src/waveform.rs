//! A waveform read out of audio Sonora already holds, for a track whose
//! provider draws none of its own.

use std::io::{Read, Seek};

use anyhow::{Context as _, Result};
use sound::decode::{self, Media};

/// How loud the audio in `reader` is along its length, as `buckets` evenly
/// spaced peak levels from 0 to 1, or `None` when it does not decode or runs
/// too long to read through for a drawing. Decoding takes as long as the
/// track, so it belongs on a blocking thread.
pub fn peaks(
    reader: impl Read + Seek + Send + Sync + 'static,
    buckets: usize,
) -> Result<Option<Vec<f32>>> {
    let decoder = decode::builder()
        .with_data(Media::new(reader))
        .with_seekable(true)
        .build()
        .context("cannot decode audio for its waveform")?;
    let levels = decode::peaks(decoder, buckets);
    Ok((!levels.is_empty()).then_some(levels))
}
