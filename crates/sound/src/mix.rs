//! Mixing two tracks over a transition: the envelope each side follows, the channel
//! conversion that lets a mono track fade into a stereo one, and the rate conversion
//! that lets tracks made at different rates overlap. Only the transition uses any of
//! this; ordinary playback writes its packets as they decode.

use ardftsrc::RealtimeResampler;

/// How the outgoing and incoming gains trade places over a transition.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Curve {
    /// Constant power: the squares of the two gains add to one, so two uncorrelated
    /// tracks hold their level through the middle. The default.
    #[default]
    EqualPower,
    /// Both gains move in a straight line, which dips in the middle.
    Linear,
    /// The outgoing track stays up while the incoming one waits, then they trade
    /// quickly: an S-curve on the incoming side.
    Steep,
}

impl Curve {
    /// The number storage keeps this curve by: 0 equal-power, 1 linear, 2 steep.
    pub fn index(self) -> i64 {
        match self {
            Self::EqualPower => 0,
            Self::Linear => 1,
            Self::Steep => 2,
        }
    }

    /// The curve storage kept by `index`, equal-power for anything unknown, so a
    /// row a newer Sonora wrote still plays as a fade rather than not at all.
    pub fn from_index(index: i64) -> Self {
        match index {
            1 => Self::Linear,
            2 => Self::Steep,
            _ => Self::EqualPower,
        }
    }

    /// The gains for the outgoing and incoming tracks at `t`, 0 at the start of the
    /// transition and 1 at its end. Both ends are exact: `(1, 0)` and `(0, 1)`.
    pub fn gains(self, t: f32) -> (f32, f32) {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::EqualPower => {
                let angle = t * std::f32::consts::FRAC_PI_2;
                (angle.cos(), angle.sin())
            }
            Self::Linear => (1.0 - t, t),
            Self::Steep => {
                // smoothstep on the way in, its mirror on the way out
                let incoming = t * t * (3.0 - 2.0 * t);
                (1.0 - incoming, incoming)
            }
        }
    }
}

/// Where a chunk sits inside a transition, and how the two sides trade level.
/// `from_gain` and `to_gain` are the pair's own level adjustments, multiplied
/// over the envelope.
#[derive(Clone, Copy, Debug)]
pub struct Fade {
    /// Frames of the transition already mixed before this chunk.
    pub start_frame: u64,
    /// How long the whole transition is, in frames.
    pub total_frames: u64,
    pub curve: Curve,
    pub from_gain: f32,
    pub to_gain: f32,
}

/// Mixes `incoming` into `current` in place over the frames both hold, applying the
/// envelope frame by frame so no chunk boundary steps. The outgoing side's own
/// gain adjustment eases in over the fade, since the track was playing at full
/// level until the fade started and a step to the adjusted level would click.
/// Frames past the fade's
/// end take the incoming side at full gain, which is where a transition that
/// outlasts its outgoing track lands. A side with fewer channels is spread over
/// the other's: mono is duplicated, and anything wider than the target is
/// averaged down into it.
pub fn mix_into(
    current: &mut [f32],
    current_channels: u16,
    incoming: &[f32],
    incoming_channels: u16,
    fade: Fade,
) {
    let Fade {
        start_frame,
        total_frames,
        curve,
        from_gain,
        to_gain,
    } = fade;
    let out_channels = usize::from(current_channels).max(1);
    let in_channels = usize::from(incoming_channels).max(1);
    let frames = (current.len() / out_channels).min(incoming.len() / in_channels);
    let total = total_frames.max(1) as f32;
    for frame in 0..frames {
        let t = (start_frame + frame as u64) as f32 / total;
        let (out_gain, in_gain) = curve.gains(t);
        let out_gain = out_gain * (1.0 + (from_gain - 1.0) * t.clamp(0.0, 1.0));
        let in_gain = in_gain * to_gain;
        for channel in 0..out_channels {
            let sample = channel_sample(incoming, frame, in_channels, channel, out_channels);
            let at = frame * out_channels + channel;
            current[at] = current[at] * out_gain + sample * in_gain;
        }
    }
    // Frames the incoming side could not cover still follow the envelope out, so a
    // track that ends early fades rather than stopping at full level.
    let covered = frames * out_channels;
    if covered < current.len() {
        for (index, sample) in current[covered..].iter_mut().enumerate() {
            let frame = frames + index / out_channels;
            let t = (start_frame + frame as u64) as f32 / total;
            *sample *= curve.gains(t).0 * (1.0 + (from_gain - 1.0) * t.clamp(0.0, 1.0));
        }
    }
}

/// Ramps `samples` from `from` gain up to full over `total_frames`, starting
/// `start_frame` frames in. A transition whose outgoing track ends early leaves
/// the incoming one below full gain; this brings it up without a step.
pub fn ramp_in(samples: &mut [f32], channels: u16, from: f32, start_frame: u64, total_frames: u64) {
    let channels = usize::from(channels).max(1);
    let total = total_frames.max(1) as f32;
    for (index, sample) in samples.iter_mut().enumerate() {
        let frame = start_frame + (index / channels) as u64;
        let t = (frame as f32 / total).clamp(0.0, 1.0);
        *sample *= from + (1.0 - from) * t;
    }
}

/// The incoming sample that lands on output `channel` of `frame`: the same channel
/// when there is one, the mono sample spread everywhere, or the average of the
/// channels that fold into this one.
fn channel_sample(
    incoming: &[f32],
    frame: usize,
    in_channels: usize,
    channel: usize,
    out_channels: usize,
) -> f32 {
    let base = frame * in_channels;
    if in_channels == 1 {
        return incoming[base];
    }
    if channel < in_channels && in_channels <= out_channels {
        return incoming[base + channel];
    }
    // Wider into narrower: each output channel takes the average of its share, so
    // a 5.1 track folding into stereo keeps its centre in both sides.
    let mut sum = 0.0;
    let mut count = 0;
    for source in 0..in_channels {
        if source * out_channels / in_channels == channel {
            sum += incoming[base + source];
            count += 1;
        }
    }
    match count {
        0 => 0.0,
        _ => sum / count as f32,
    }
}

/// Converts one track's samples to the rate another track is written at, for the
/// length of a transition. The converter holds some audio back, so the caller
/// feeds it ahead of what it pulls; `finish` lets the held tail out once the
/// transition ends, and what it returns is the audio between the fade's end and
/// where the decoder had reached, so nothing is skipped or repeated.
pub struct Converter {
    resampler: RealtimeResampler,
    target_rate: u32,
    /// Channels of the audio fed in, which is what pulled audio comes back in.
    channels: u16,
    finished: bool,
}

impl Converter {
    /// A converter to `target_rate`. `None` when the resampler refuses the rate.
    pub fn new(target_rate: u32) -> Option<Self> {
        let config = ardftsrc::PRESET_GOOD
            .with_input_rate(target_rate as usize)
            .with_output_rate(target_rate as usize)
            .with_channels(2);
        Some(Self {
            resampler: RealtimeResampler::new(config).ok()?,
            target_rate,
            channels: 2,
            finished: false,
        })
    }

    /// Feeds decoded samples at their own rate and channel count.
    pub fn push(&mut self, samples: &[f32], channels: u16, rate: u32) {
        self.channels = channels.max(1);
        let written = self.resampler.write_span(
            rate as usize,
            usize::from(self.channels),
            samples.iter().map(|&sample| f64::from(sample)),
        );
        if let Err(error) = written {
            log::error!("mix: cannot resample a transition track: {error}");
            self.resampler.reset();
        }
    }

    /// Takes `frames` converted frames, or `None` until that many are ready. The
    /// caller feeds more of the track and asks again; what comes back is in the
    /// channel count that was pushed.
    pub fn pull(&mut self, frames: usize) -> Option<Vec<f32>> {
        let span = self.resampler.read_span(frames)?;
        Some(span.map(|sample| sample as f32).collect())
    }

    /// Marks the input done and returns everything still held, in the channel
    /// count that was pushed. Called once, when the transition ends.
    pub fn finish(&mut self) -> Vec<f32> {
        if !self.finished {
            self.finished = true;
            if let Err(error) = self.resampler.finalize() {
                log::error!("mix: cannot flush a transition track: {error}");
                self.resampler.reset();
                return Vec::new();
            }
        }
        let mut tail = Vec::new();
        while let Some(span) = self.resampler.read_span(1024) {
            tail.extend(span.map(|sample| sample as f32));
        }
        tail
    }

    /// The rate converted audio comes out at.
    pub fn target_rate(&self) -> u32 {
        self.target_rate
    }

    /// The channel count converted audio comes out in.
    pub fn channels(&self) -> u16 {
        self.channels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_curve_starts_and_ends_exactly() {
        for curve in [Curve::EqualPower, Curve::Linear, Curve::Steep] {
            assert_eq!(curve.gains(0.0), (1.0, 0.0));
            let (out, incoming) = curve.gains(1.0);
            assert!(
                out.abs() < 1e-6 && (incoming - 1.0).abs() < 1e-6,
                "{curve:?}"
            );
        }
    }

    #[test]
    fn equal_power_holds_its_power_through_the_middle() {
        for step in 0..=10 {
            let (out, incoming) = Curve::EqualPower.gains(step as f32 / 10.0);
            assert!((out * out + incoming * incoming - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn a_mono_track_spreads_over_stereo() {
        let mut current = vec![1.0, 1.0, 1.0, 1.0];
        mix_into(
            &mut current,
            2,
            &[0.5, 0.5],
            1,
            Fade {
                start_frame: 0,
                total_frames: 2,
                curve: Curve::Linear,
                from_gain: 1.0,
                to_gain: 1.0,
            },
        );
        // frame 0 is all outgoing, frame 1 is half and half on both sides
        assert_eq!(current, vec![1.0, 1.0, 0.75, 0.75]);
    }

    #[test]
    fn frames_past_the_incoming_side_still_fade_out() {
        let mut current = vec![1.0; 4];
        mix_into(
            &mut current,
            1,
            &[1.0],
            1,
            Fade {
                start_frame: 0,
                total_frames: 4,
                curve: Curve::Linear,
                from_gain: 1.0,
                to_gain: 1.0,
            },
        );
        assert_eq!(current, vec![1.0, 0.75, 0.5, 0.25]);
    }

    #[test]
    fn a_curve_round_trips_through_its_stored_index() {
        for curve in [Curve::EqualPower, Curve::Linear, Curve::Steep] {
            assert_eq!(Curve::from_index(curve.index()), curve);
        }
        assert_eq!(Curve::from_index(99), Curve::EqualPower);
    }

    #[test]
    fn the_outgoing_gain_adjustment_eases_in_rather_than_stepping() {
        let mut current = vec![1.0; 4];
        mix_into(
            &mut current,
            1,
            &[0.0; 4],
            1,
            Fade {
                start_frame: 0,
                total_frames: 4,
                curve: Curve::Linear,
                from_gain: 0.5,
                to_gain: 1.0,
            },
        );
        // frame 0 is untouched; the halving only arrives as the envelope leaves
        assert_eq!(current[0], 1.0);
        assert!(current[1] > 0.75 * 0.5 && current[1] < 0.75);
    }

    #[test]
    fn a_converter_hands_back_what_it_was_fed() {
        let mut converter = Converter::new(48_000).unwrap();
        // a second of stereo at 44.1 kHz, fed in chunks as a decoder would
        let fed: Vec<f32> = (0..44_100 * 2).map(|i| (i as f32 * 0.01).sin()).collect();
        for chunk in fed.chunks(4096 * 2) {
            converter.push(chunk, 2, 44_100);
        }
        let mut pulled = Vec::new();
        while let Some(samples) = converter.pull(4096) {
            pulled.extend(samples);
        }
        pulled.extend(converter.finish());
        // a second at 48 kHz stereo, give or take the resampler's edge handling
        let frames = pulled.len() / 2;
        assert!((47_000..=49_000).contains(&frames), "{frames} frames");
    }
}
