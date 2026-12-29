//! From the microphone to finished samples: filters, gain and level.
//!
//! Only integers per sample, because ESP32-C5 and C6 have no floating-point unit.

use std::{f64::consts, fmt};

/// Settings of one microphone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MicSettings {
    /// Off means silence, listeners stay connected.
    pub enabled: bool,
    /// Replaces the microphone, to test everything behind it.
    pub test_tone: bool,
    pub gain_db: u32,
    /// In Hz, `None` for off
    pub highpass: Option<u32>,
    pub lowpass: Option<u32>,
}

/// A microphone, whatever its type and connection.
pub trait MicDriver: Send {
    /// In Hz
    fn sample_rate(&self) -> u32;
    /// Waits for samples in full resolution, the highest bit is always used.
    /// Returns how many there are.
    fn read(&mut self, samples: &mut [i32]) -> Result<usize, MicError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MicError(pub String);

impl fmt::Display for MicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MicError {}

/// Samples have this many bits inside the filters. More than any microphone
/// delivers, with enough room in 64 bits for the products.
const FILTER_BITS: u32 = 27;
const FROM_32_BITS: u32 = 32 - FILTER_BITS;
const TO_16_BITS: u32 = FILTER_BITS - 16;
const COEFFICIENT_BITS: u32 = 29;
const GAIN_BITS: u32 = 16;

/// Filters and amplifies, and only then reduces to 16 bits. The other way
/// round, quiet sounds would be lost.
pub struct Processing {
    sample_rate: u32,
    settings: MicSettings,
    test_tone: Option<TestTone>,
    highpass: Option<Filter>,
    lowpass: Option<Filter>,
    gain: i64,
}

impl Processing {
    pub fn new(sample_rate: u32, settings: MicSettings) -> Self {
        Self {
            sample_rate,
            settings,
            test_tone: settings.test_tone.then(|| TestTone::new(sample_rate)),
            highpass: settings
                .highpass
                .map(|cutoff| Filter::highpass(cutoff, sample_rate)),
            lowpass: settings
                .lowpass
                // Close to half the sample rate there is nothing left to remove.
                .filter(|cutoff| cutoff * 20 < sample_rate * 9)
                .map(|cutoff| Filter::lowpass(cutoff, sample_rate)),
            gain: gain(settings.gain_db),
        }
    }

    /// Unchanged filters keep running, so changing the gain makes no noise.
    pub fn update(&mut self, settings: MicSettings) {
        let new = Self::new(self.sample_rate, settings);
        if settings.highpass != self.settings.highpass {
            self.highpass = new.highpass;
        }
        if settings.lowpass != self.settings.lowpass {
            self.lowpass = new.lowpass;
        }
        if settings.test_tone != self.settings.test_tone {
            self.test_tone = new.test_tone;
        }
        self.gain = new.gain;
        self.settings = settings;
    }

    /// Puts the test tone in place of the microphone if it is switched on.
    pub fn replace_input(&mut self, input: &mut [i32]) {
        if let Some(tone) = &mut self.test_tone {
            input.fill_with(|| tone.next());
        }
    }

    /// `output` has to be as long as `input`.
    pub fn process(&mut self, input: &[i32], output: &mut [i16]) {
        const SHIFT: u32 = GAIN_BITS + TO_16_BITS;
        for (&input, output) in input.iter().zip(output) {
            let mut sample = input >> FROM_32_BITS;
            if let Some(filter) = &mut self.highpass {
                sample = filter.next(sample);
            }
            if let Some(filter) = &mut self.lowpass {
                sample = filter.next(sample);
            }
            let sample = (i64::from(sample) * self.gain + (1 << (SHIFT - 1))) >> SHIFT;
            *output = if self.settings.enabled {
                sample.clamp(i16::MIN.into(), i16::MAX.into()) as i16
            } else {
                0
            };
        }
    }
}

fn gain(db: u32) -> i64 {
    (10_f64.powf(f64::from(db) / 20.0) * f64::from(1 << GAIN_BITS)).round() as i64
}

/// 1 kHz with a peak of -35 dB, which becomes -20 dB with the default gain
struct TestTone {
    /// 10 ms, a whole number of periods at every sample rate
    samples: Vec<i32>,
    position: usize,
}

impl TestTone {
    const FREQUENCY: f64 = 1000.0;
    const PEAK_DB: f64 = -35.0;

    fn new(sample_rate: u32) -> Self {
        let size = 10_f64.powf(Self::PEAK_DB / 20.0) * f64::from(i32::MAX);
        let step = consts::TAU * Self::FREQUENCY / f64::from(sample_rate);
        // Shifted, because zeros would look like gaps in the signal.
        let sample = |n| (((f64::from(n) + 0.25) * step).sin() * size) as i32;
        let samples = (0..sample_rate / 100).map(sample);
        Self {
            samples: samples.collect(),
            position: 0,
        }
    }

    fn next(&mut self) -> i32 {
        let sample = self.samples[self.position];
        self.position = (self.position + 1) % self.samples.len();
        sample
    }
}

/// Butterworth filter of 8th order, 48 dB per octave
struct Filter([Stage; STAGES]);

const STAGES: usize = 4;

impl Filter {
    fn highpass(cutoff: u32, sample_rate: u32) -> Self {
        Self::new(cutoff, sample_rate, |_| 1.0, -2)
    }

    fn lowpass(cutoff: u32, sample_rate: u32) -> Self {
        Self::new(cutoff, sample_rate, |k| k * k, 2)
    }

    /// See `Stage::new` for `b0` and `b1`.
    fn new(cutoff: u32, sample_rate: u32, b0: impl Fn(f64) -> f64, b1: i32) -> Self {
        let k = (consts::PI * f64::from(cutoff) / f64::from(sample_rate)).tan();
        Self(std::array::from_fn(|n| {
            // The strongest resonance comes last, when the others have already
            // removed what would excite it.
            let angle = consts::PI * (2 * n + 1) as f64 / (4 * STAGES) as f64;
            Stage::new(k, 2.0 * angle.cos(), b0(k), b1)
        }))
    }

    fn next(&mut self, sample: i32) -> i32 {
        self.0
            .iter_mut()
            .fold(sample, |sample, stage| stage.next(sample))
    }
}

/// Filter of second order. Values of 32 bits, because multiplying them is much
/// cheaper than with 64 bits. Even the worst input gets no more than 6 times
/// larger on its way through all stages, and 8 times would fit.
struct Stage {
    /// b0, a1, a2 with `COEFFICIENT_BITS` after the point, b2 equals b0
    coefficients: [i32; 3],
    /// b1 as a multiple of b0
    b1: i32,
    /// x1, x2, y1, y2
    past: [i32; 4],
    /// What the last two outputs lost by rounding. Without them, low cutoff
    /// frequencies would add audible noise.
    rests: [i64; 2],
}

impl Stage {
    fn new(k: f64, damping: f64, b0: f64, b1: i32) -> Self {
        let norm = 1.0 / (1.0 + damping * k + k * k);
        let fixed = |value: f64| (value * norm * f64::from(1 << COEFFICIENT_BITS)).round() as i32;
        Self {
            coefficients: [
                fixed(b0),
                fixed(2.0 * (k * k - 1.0)),
                fixed(1.0 - damping * k + k * k),
            ],
            b1,
            past: [0; 4],
            rests: [0; 2],
        }
    }

    fn next(&mut self, x: i32) -> i32 {
        let multiply = |a: i32, b: i32| i64::from(a) * i64::from(b);
        let [b0, a1, a2] = self.coefficients;
        let [x1, x2, y1, y2] = self.past;
        let [rest1, rest2] = self.rests;
        // In this order, a high-pass removes a constant offset completely.
        let sum = multiply(b0, x + self.b1 * x1 + x2) - multiply(a1, y1) - multiply(a2, y2)
            + 2 * rest1
            - rest2;
        let y = sum >> COEFFICIENT_BITS;
        debug_assert!(i32::try_from(y).is_ok());
        self.rests = [sum - (y << COEFFICIENT_BITS), rest1];
        self.past = [x, x1, y as i32, y1];
        y as i32
    }
}

/// How loud the finished audio was since the last reading.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Level {
    samples: u32,
    squares: u64,
    peak: u16,
    /// Values of the microphone itself that carry no sound
    empty: u32,
}

impl Level {
    pub fn add(&mut self, raw: &[i32], finished: &[i16]) {
        for &sample in finished {
            let size = sample.unsigned_abs();
            self.peak = self.peak.max(size);
            self.squares += u64::from(size) * u64::from(size);
        }
        self.samples = self.samples.saturating_add(finished.len() as u32);
        // An unused data line is constantly low or high. The noise of a real
        // microphone hardly ever hits these values.
        let empty = raw.iter().filter(|&&sample| matches!(sample >> 8, 0 | -1));
        self.empty = self.empty.saturating_add(empty.count() as u32);
    }

    /// Adds what was measured later.
    pub fn merge(&mut self, later: &Self) {
        self.samples = self.samples.saturating_add(later.samples);
        self.squares = self.squares.saturating_add(later.squares);
        self.peak = self.peak.max(later.peak);
        self.empty = self.empty.saturating_add(later.empty);
    }

    /// In dB, 0 is the loudest possible value.
    pub fn average_db(&self) -> f32 {
        let average = self.squares as f32 / self.samples.max(1) as f32;
        to_db(average.sqrt())
    }

    pub fn peak_db(&self) -> f32 {
        to_db(self.peak.into())
    }

    pub fn is_too_loud(&self) -> bool {
        self.peak >= i16::MAX as u16
    }

    /// What is wrong with the connection of the microphone
    pub fn problem(&self) -> Option<&'static str> {
        if self.empty == self.samples {
            Some("no signal, check the wiring and the L/R pin")
        } else if self.empty > self.samples / 10 {
            Some("signal has gaps, check the L/R pin")
        } else {
            None
        }
    }
}

/// Lowest value shown, about the smallest step of 16 bits
const SILENCE_DB: f32 = -96.0;

fn to_db(size: f32) -> f32 {
    (20.0 * (size / 32768.0).log10()).max(SILENCE_DB)
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const WIDTH: usize = 30;
        const LOWEST: f32 = -60.0;
        if let Some(problem) = self.problem() {
            return f.write_str(problem);
        }
        let filled = (1.0 - self.average_db() / LOWEST) * WIDTH as f32;
        let filled = filled.clamp(0.0, WIDTH as f32) as usize;
        write!(
            f,
            "[{:<WIDTH$}] {:>3.0} dB, peak {:>3.0} dB{}",
            "#".repeat(filled),
            self.average_db(),
            self.peak_db(),
            if self.is_too_loud() { ", too loud" } else { "" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const PLAIN: MicSettings = MicSettings {
        enabled: true,
        test_tone: false,
        gain_db: 0,
        highpass: None,
        lowpass: None,
    };

    /// One second. `db` is the peak value.
    fn tone(frequency: f64, db: f64) -> Vec<i32> {
        let size = 10_f64.powf(db / 20.0) * f64::from(i32::MAX);
        (0..RATE)
            .map(|n| {
                let phase = consts::TAU * frequency * f64::from(n) / f64::from(RATE);
                (phase.sin() * size) as i32
            })
            .collect()
    }

    fn run(settings: MicSettings, input: &[i32]) -> Vec<i16> {
        let mut output = vec![0; input.len()];
        Processing::new(RATE, settings).process(input, &mut output);
        output
    }

    /// Peak in dB after the filters have settled
    fn peak(settings: MicSettings, input: &[i32]) -> f32 {
        let output = run(settings, input);
        let mut level = Level::default();
        level.add(input, &output[output.len() / 2..]);
        level.peak_db()
    }

    #[track_caller]
    fn assert_close(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 0.2, "{actual} != {expected}");
    }

    #[test]
    fn gain_is_exact_and_limited() {
        assert_close(peak(PLAIN, &tone(1000.0, -20.0)), -20.0);
        let louder = |gain_db| MicSettings { gain_db, ..PLAIN };
        assert_close(peak(louder(15), &tone(1000.0, -20.0)), -5.0);
        // Limited instead of jumping to the other sign
        let loud = tone(100.0, 0.0);
        for (input, output) in loud.iter().zip(run(louder(60), &loud)) {
            assert!(i64::from(*input) * i64::from(output) >= 0);
        }
    }

    #[test]
    fn quiet_sounds_survive() {
        // Below the smallest step of 16 bits before the gain
        let settings = MicSettings {
            gain_db: 60,
            highpass: Some(20),
            ..PLAIN
        };
        assert_close(peak(settings, &tone(1000.0, -100.0)), -40.0);
    }

    #[test]
    fn filters_cut_at_the_right_frequency() {
        let highpass = MicSettings {
            highpass: Some(100),
            ..PLAIN
        };
        assert_close(peak(highpass, &tone(100.0, -6.0)), -9.0);
        assert_close(peak(highpass, &tone(1000.0, -6.0)), -6.0);
        // One octave below
        assert_close(peak(highpass, &tone(50.0, -6.0)), -54.2);
        let lowpass = MicSettings {
            lowpass: Some(4000),
            ..PLAIN
        };
        assert_close(peak(lowpass, &tone(4000.0, -6.0)), -9.0);
        assert_close(peak(lowpass, &tone(400.0, -6.0)), -6.0);
        assert!(peak(lowpass, &tone(8000.0, -6.0)) < -54.0);
    }

    #[test]
    fn lowpass_beyond_the_sample_rate_is_off() {
        let settings = MicSettings {
            lowpass: Some(20_000),
            ..PLAIN
        };
        let input = tone(1000.0, -20.0);
        let mut output = vec![0; input.len()];
        Processing::new(16_000, settings).process(&input, &mut output);
        assert_eq!(output, run(PLAIN, &input));
    }

    #[test]
    fn highpass_removes_a_constant_offset() {
        for cutoff in [20, 100, 2000] {
            let settings = MicSettings {
                gain_db: 60,
                highpass: Some(cutoff),
                ..PLAIN
            };
            let output = run(settings, &vec![i32::MAX / 10; 3 * RATE as usize]);
            assert!(output[output.len() - 100..].iter().all(|s| s.abs() <= 1));
        }
    }

    #[test]
    fn filters_never_overflow() {
        // Worst case: full scale jumping back and forth, the extreme cutoffs
        for period in [2, 3, 24, 48, 50, 2400] {
            let input: Vec<i32> = (0..RATE as usize)
                .map(|n| {
                    if n % period < period / 2 {
                        i32::MAX
                    } else {
                        i32::MIN
                    }
                })
                .collect();
            for (highpass, lowpass) in [(20, 20_000), (2000, 1000)] {
                let settings = MicSettings {
                    enabled: true,
                    test_tone: false,
                    gain_db: 60,
                    highpass: Some(highpass),
                    lowpass: Some(lowpass),
                };
                // Panics on overflow in tests
                run(settings, &input);
            }
        }
    }

    #[test]
    fn test_tone_replaces_the_microphone() {
        let settings = MicSettings {
            test_tone: true,
            gain_db: 15,
            ..PLAIN
        };
        for rate in [16_000, 32_000, 44_100, 48_000] {
            let mut processing = Processing::new(rate, settings);
            let mut input = vec![0; rate as usize];
            // Blocks of any size must not interrupt the tone.
            for block in input.chunks_mut(333) {
                processing.replace_input(block);
            }
            let mut output = vec![0; input.len()];
            processing.process(&input, &mut output);
            let mut level = Level::default();
            level.add(&input, &output);
            assert_eq!(level.problem(), None);
            assert_close(level.peak_db(), -20.0);
            assert_close(level.average_db(), -23.0);
            let rising = output.windows(2).filter(|w| w[0] < 0 && w[1] >= 0);
            assert!((998..=1000).contains(&rising.count()), "{rate}");

            processing.update(PLAIN);
            let mut input = [7; 4];
            processing.replace_input(&mut input);
            assert_eq!(input, [7; 4]);
        }
    }

    #[test]
    fn changed_gain_keeps_the_filters_running() {
        let settings = MicSettings {
            highpass: Some(100),
            ..PLAIN
        };
        let input = tone(1000.0, -20.0);
        let mut expected = vec![0; 1000];
        let mut actual = expected.clone();
        let mut one = Processing::new(RATE, settings);
        one.process(&input[..1000], &mut expected);
        one.process(&input[1000..2000], &mut expected);
        let mut other = Processing::new(RATE, settings);
        other.process(&input[..1000], &mut actual);
        other.update(MicSettings {
            gain_db: 6,
            ..settings
        });
        other.update(settings);
        other.process(&input[1000..2000], &mut actual);
        assert_eq!(actual, expected);
    }

    #[test]
    fn microphone_that_is_off_is_silent() {
        let off = MicSettings {
            enabled: false,
            ..PLAIN
        };
        assert!(run(off, &tone(1000.0, 0.0)).iter().all(|&s| s == 0));
    }

    #[test]
    fn merged_levels_equal_one_long_measurement() {
        let raw = tone(100.0, -20.0);
        let finished = run(PLAIN, &raw);
        let level = |range: std::ops::Range<usize>| {
            let mut level = Level::default();
            level.add(&raw[range.clone()], &finished[range]);
            level
        };
        let mut merged = level(0..100);
        merged.merge(&level(100..1000));
        assert_eq!(merged, level(0..1000));
    }

    #[test]
    fn level_tells_what_is_wrong() {
        let mut level = Level::default();
        level.add(&[0, 1, -1, -256], &[0; 4]);
        assert!(level.to_string().starts_with("no signal"));
        level.add(&[5000; 16], &[0; 16]);
        assert!(level.to_string().starts_with("signal has gaps"));
        level.add(&[-5000; 100], &[0; 100]);
        assert_eq!(level.problem(), None);

        let input = tone(1000.0, -20.0);
        let mut level = Level::default();
        level.add(&input, &run(PLAIN, &input));
        assert_close(level.average_db(), -23.0);
        assert_eq!(
            level.to_string(),
            "[##################            ] -23 dB, peak -20 dB"
        );
        level.add(&[i32::MIN], &[i16::MIN]);
        assert!(level.to_string().ends_with("too loud"));
    }
}
