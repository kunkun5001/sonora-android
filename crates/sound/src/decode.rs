//! The decoders the engine's audio thread pulls samples from.
//!
//! Generic code is compiled in the crate that names its types, at that crate's optimisation
//! level. Providers live in crates built without the sound path's optimisations, so a decoder over
//! a provider's own reader type would decode every sample in an unoptimised loop. [`Media`] puts
//! any reader behind one type instead, and [`Decoded`] holds the decoder over it, so the decoder
//! and the loop that drains it are compiled here, whoever opened them.

use std::io::{self, IoSliceMut, Read, Seek, SeekFrom};
use std::time::Duration;

use rodio::Source;
use rodio::decoder::DecoderBuilder;
use rodio::source::SeekError;

use crate::aac::Aac;
use crate::audio::Trimmed;
use crate::opus::Opus;

/// A provider's reader, put behind one type so the decoder over it is the same type for every
/// provider. Every read and seek goes straight through to the reader.
pub struct Media(Box<dyn Readable>);

/// What a decoder reads from.
trait Readable: Read + Seek + Send + Sync {}

impl<T: Read + Seek + Send + Sync> Readable for T {}

impl Media {
    pub fn new(reader: impl Read + Seek + Send + Sync + 'static) -> Self {
        Self(Box::new(reader))
    }
}

impl Read for Media {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }

    fn read_vectored(&mut self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        self.0.read_vectored(bufs)
    }

    fn read_to_end(&mut self, buf: &mut Vec<u8>) -> io::Result<usize> {
        self.0.read_to_end(buf)
    }

    fn read_to_string(&mut self, buf: &mut String) -> io::Result<usize> {
        self.0.read_to_string(buf)
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        self.0.read_exact(buf)
    }
}

impl Seek for Media {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.0.seek(pos)
    }

    fn stream_position(&mut self) -> io::Result<u64> {
        self.0.stream_position()
    }

    fn seek_relative(&mut self, offset: i64) -> io::Result<()> {
        self.0.seek_relative(offset)
    }
}

/// A rodio decoder builder with Sonora's own AAC and Opus decoders in place of the ones rodio
/// brings. Every track a provider decodes is opened through it.
pub fn builder() -> DecoderBuilder<Media> {
    rodio::Decoder::builder()
        .with_symphonia_decoder::<Aac>()
        .with_symphonia_decoder::<Opus>()
}

/// A track's decoder as the engine plays it: every sample the decoder yields, or the part of
/// them an MP4 edit list says should be heard.
pub struct Decoded(Inner);

enum Inner {
    Whole(rodio::Decoder<'static, Media>),
    Trimmed(Trimmed<rodio::Decoder<'static, Media>>),
}

impl Decoded {
    /// Every sample `decoder` yields.
    pub fn new(decoder: rodio::Decoder<'static, Media>) -> Self {
        Self(Inner::Whole(decoder))
    }

    /// The samples of `decoder` from `skip` on, and only the `take` that follow when it is
    /// given, as [`Trimmed`] cuts them.
    pub fn trimmed(
        decoder: rodio::Decoder<'static, Media>,
        skip: Duration,
        take: Option<Duration>,
    ) -> Self {
        Self(Inner::Trimmed(Trimmed::new(decoder, skip, take)))
    }

    pub fn channels(&self) -> u16 {
        match &self.0 {
            Inner::Whole(decoder) => decoder.channels().get(),
            Inner::Trimmed(trimmed) => trimmed.channels().get(),
        }
    }

    pub fn sample_rate(&self) -> u32 {
        match &self.0 {
            Inner::Whole(decoder) => decoder.sample_rate().get(),
            Inner::Trimmed(trimmed) => trimmed.sample_rate().get(),
        }
    }

    pub fn try_seek(&mut self, position: Duration) -> Result<(), SeekError> {
        match &mut self.0 {
            Inner::Whole(decoder) => decoder.try_seek(position),
            Inner::Trimmed(trimmed) => trimmed.try_seek(position),
        }
    }

    /// Pulls up to `wanted` samples onto the end of `samples`, each multiplied by `gain`, and
    /// hands the buffer back. Fewer than `wanted` means the track ended.
    pub fn take(&mut self, wanted: usize, gain: f32, samples: Vec<f32>) -> Vec<f32> {
        match &mut self.0 {
            Inner::Whole(decoder) => fill(decoder, wanted, gain, samples),
            Inner::Trimmed(trimmed) => fill(trimmed, wanted, gain, samples),
        }
    }
}

/// [`Decoded::take`] for one kind of source.
fn fill(source: &mut impl Source, wanted: usize, gain: f32, mut samples: Vec<f32>) -> Vec<f32> {
    for sample in source.by_ref().take(wanted) {
        samples.push(sample * gain);
    }
    samples
}

/// The longest track [`peaks`] reads through. Decoding a whole track only to
/// draw it is work nobody asked to wait on, so a longer one answers empty and
/// the caller draws without a waveform.
const PEAKS_LONGEST: Duration = Duration::from_secs(20 * 60);

/// How loud a track is along its length, as `buckets` evenly spaced peak
/// levels from 0 to 1, read by decoding it through. Empty when the track runs
/// past [`PEAKS_LONGEST`] or decodes to nothing. Runs as long as decoding the
/// track takes, so it belongs on a blocking thread.
pub fn peaks(decoder: rodio::Decoder<'static, Media>, buckets: usize) -> Vec<f32> {
    let mut decoded = Decoded::new(decoder);
    let channels = usize::from(decoded.channels()).max(1);
    // A quarter second a window: fine enough to fold into the buckets a
    // screen draws, coarse enough that holding every window is nothing.
    let window = (decoded.sample_rate() as usize / 4).max(1);
    let windows = (PEAKS_LONGEST.as_secs() as usize) * 4;
    let mut levels = Vec::new();
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        buffer = decoded.take(window * channels, 1., buffer);
        if buffer.is_empty() {
            break;
        }
        let peak = buffer
            .chunks(channels)
            .map(|frame| {
                frame
                    .iter()
                    .fold(0f32, |held, sample| held.max(sample.abs()))
            })
            .fold(0f32, f32::max);
        levels.push(peak.clamp(0., 1.));
        if levels.len() > windows {
            return Vec::new();
        }
        if buffer.len() < window * channels {
            break;
        }
    }
    fold(&levels, buckets)
}

/// `levels` folded into `buckets` by the loudest level under each, or empty
/// when there is nothing to fold.
fn fold(levels: &[f32], buckets: usize) -> Vec<f32> {
    if levels.is_empty() || buckets == 0 {
        return Vec::new();
    }
    (0..buckets)
        .map(|bucket| {
            let from = bucket * levels.len() / buckets;
            let to = ((bucket + 1) * levels.len() / buckets).max(from + 1);
            levels[from..to.min(levels.len())]
                .iter()
                .fold(0f32, |held, level| held.max(*level))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::fold;

    #[test]
    fn a_bucket_takes_the_loudest_level_under_it() {
        assert_eq!(fold(&[0.1, 0.9, 0.2, 0.3, 0.5, 0.4], 3), [0.9, 0.3, 0.5]);
        // more buckets than levels repeat a level rather than draw nothing
        assert_eq!(fold(&[0.2], 3), [0.2, 0.2, 0.2]);
        assert!(fold(&[], 3).is_empty());
        assert!(fold(&[0.2], 0).is_empty());
    }
}
