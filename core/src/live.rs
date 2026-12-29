//! Audio on its way to a browser.

use std::collections::{TryReserveError, VecDeque};

/// Keeps the latest samples while the network is slower than the microphone.
#[derive(Debug)]
pub struct LiveBuffer {
    samples: VecDeque<i16>,
    capacity: usize,
    lost: u64,
}

impl LiveBuffer {
    /// Takes all memory now, so `write` never does.
    pub fn new(capacity: usize) -> Result<Self, TryReserveError> {
        let mut samples = VecDeque::new();
        samples.try_reserve_exact(capacity)?;
        Ok(Self {
            samples,
            capacity,
            lost: 0,
        })
    }

    /// Drops the oldest samples if there is no room.
    pub fn write(&mut self, input: &[i16]) {
        let skipped = input.len().saturating_sub(self.capacity);
        let input = &input[skipped..];
        let surplus = (self.samples.len() + input.len()).saturating_sub(self.capacity);
        self.samples.drain(..surplus);
        self.samples.extend(input);
        self.lost += (skipped + surplus) as u64;
    }

    /// Fills `out`. Returns false if there is not enough yet.
    pub fn read(&mut self, out: &mut [i16]) -> bool {
        if self.samples.len() < out.len() {
            return false;
        }
        let count = out.len();
        for (out, sample) in out.iter_mut().zip(self.samples.drain(..count)) {
            *out = sample;
        }
        true
    }

    /// Samples dropped so far
    pub fn lost(&self) -> u64 {
        self.lost
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_keep_their_order() {
        let mut buffer = LiveBuffer::new(4).unwrap();
        let mut out = [0; 2];
        assert!(!buffer.read(&mut out));
        for n in 0..10 {
            buffer.write(&[2 * n, 2 * n + 1]);
            assert!(buffer.read(&mut out));
            assert_eq!(out, [2 * n, 2 * n + 1]);
        }
        assert_eq!(buffer.lost(), 0);
    }

    #[test]
    fn slow_readers_get_the_latest_samples() {
        let mut buffer = LiveBuffer::new(4).unwrap();
        buffer.write(&[1, 2, 3]);
        buffer.write(&[4, 5, 6]);
        assert_eq!(buffer.lost(), 2);
        let mut out = [0; 4];
        assert!(buffer.read(&mut out));
        assert_eq!(out, [3, 4, 5, 6]);
        buffer.write(&[1, 2, 3, 4, 5, 6]);
        assert!(buffer.read(&mut out));
        assert_eq!(out, [3, 4, 5, 6]);
        assert_eq!(buffer.lost(), 4);
    }
}
