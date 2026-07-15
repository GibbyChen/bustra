use std::collections::HashMap;

use crate::{CanFrame, CanId, Direction};

/// Stable key used to aggregate frames.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FrameKey {
    pub interface: String,
    pub direction: Direction,
    pub id: CanId,
    pub is_fd: bool,
}

impl From<&CanFrame> for FrameKey {
    fn from(frame: &CanFrame) -> Self {
        Self {
            interface: frame.interface.clone(),
            direction: frame.direction,
            id: frame.id,
            is_fd: frame.is_fd,
        }
    }
}

/// Incremental statistics for one frame key.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameStats {
    pub count: u64,
    pub first_timestamp_ns: i64,
    pub last_timestamp_ns: i64,
    pub last_period_ns: Option<u64>,
    pub minimum_period_ns: Option<u64>,
    pub maximum_period_ns: Option<u64>,
    pub average_period_ns: Option<f64>,
    /// Population standard deviation of observed periods.
    pub period_jitter_ns: Option<f64>,
    pub last_data: Vec<u8>,
    /// Bits changed between the two most recent frames.
    pub last_changed_bit_mask: Vec<u8>,
    /// Bits observed changing at least once during this session.
    pub ever_changed_bit_mask: Vec<u8>,
    period_m2: f64,
}

impl FrameStats {
    fn new(frame: &CanFrame) -> Self {
        Self {
            count: 1,
            first_timestamp_ns: frame.timestamp_ns,
            last_timestamp_ns: frame.timestamp_ns,
            last_period_ns: None,
            minimum_period_ns: None,
            maximum_period_ns: None,
            average_period_ns: None,
            period_jitter_ns: None,
            last_data: frame.data.clone(),
            last_changed_bit_mask: vec![0; frame.data.len()],
            ever_changed_bit_mask: vec![0; frame.data.len()],
            period_m2: 0.0,
        }
    }

    fn update(&mut self, frame: &CanFrame) {
        if frame.timestamp_ns >= self.last_timestamp_ns {
            let period = (frame.timestamp_ns - self.last_timestamp_ns) as u64;
            let previous_period_count = self.count.saturating_sub(1);
            let new_period_count = previous_period_count + 1;
            let period = period as f64;
            let previous_average = self.average_period_ns.unwrap_or(period);
            let delta = period - previous_average;
            let average = previous_average + delta / new_period_count as f64;
            let delta_after = period - average;
            self.period_m2 += delta * delta_after;
            self.average_period_ns = Some(average);
            self.period_jitter_ns = Some((self.period_m2 / new_period_count as f64).sqrt());
            let period = period as u64;
            self.last_period_ns = Some(period);
            self.minimum_period_ns =
                Some(self.minimum_period_ns.map_or(period, |old| old.min(period)));
            self.maximum_period_ns =
                Some(self.maximum_period_ns.map_or(period, |old| old.max(period)));
            self.last_timestamp_ns = frame.timestamp_ns;
        }
        self.count += 1;
        let changed_length = self.last_data.len().max(frame.data.len());
        self.last_changed_bit_mask.resize(changed_length, 0);
        self.ever_changed_bit_mask.resize(changed_length, 0);
        for index in 0..changed_length {
            let previous = self.last_data.get(index).copied().unwrap_or(0);
            let current = frame.data.get(index).copied().unwrap_or(0);
            let changed = previous ^ current;
            self.last_changed_bit_mask[index] = changed;
            self.ever_changed_bit_mask[index] |= changed;
        }
        self.last_data.clone_from(&frame.data);
    }

    #[must_use]
    pub fn frequency_hz(&self) -> Option<f64> {
        self.average_period_ns
            .filter(|period| *period > 0.0)
            .map(|period| 1_000_000_000.0 / period)
    }
}

/// Aggregates frame counts and timing without retaining the full trace.
#[derive(Debug, Default)]
pub struct FrameStatistics {
    entries: HashMap<FrameKey, FrameStats>,
}

impl FrameStatistics {
    pub fn update(&mut self, frame: &CanFrame) {
        let key = FrameKey::from(frame);
        self.entries
            .entry(key)
            .and_modify(|entry| entry.update(frame))
            .or_insert_with(|| FrameStats::new(frame));
    }

    #[must_use]
    pub fn get(&self, key: &FrameKey) -> Option<&FrameStats> {
        self.entries.get(key)
    }

    #[must_use]
    pub fn snapshot(&self) -> Vec<(FrameKey, FrameStats)> {
        let mut result: Vec<_> = self
            .entries
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        result.sort_by(|left, right| left.0.cmp(&right.0));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CanFrame, Direction};

    fn frame(timestamp_ns: i64, data: u8) -> CanFrame {
        CanFrame::data(
            timestamp_ns,
            "vcan0",
            Direction::Rx,
            CanId::Standard(0x123),
            vec![data],
            false,
        )
        .unwrap()
    }

    #[test]
    fn calculates_incremental_period_statistics() {
        let mut statistics = FrameStatistics::default();
        statistics.update(&frame(1_000_000_000, 1));
        statistics.update(&frame(1_100_000_000, 2));
        statistics.update(&frame(1_300_000_000, 3));

        let (_, entry) = &statistics.snapshot()[0];
        assert_eq!(entry.count, 3);
        assert_eq!(entry.minimum_period_ns, Some(100_000_000));
        assert_eq!(entry.maximum_period_ns, Some(200_000_000));
        assert_eq!(entry.average_period_ns, Some(150_000_000.0));
        assert_eq!(entry.period_jitter_ns, Some(50_000_000.0));
        assert!((entry.frequency_hz().unwrap() - 6.666_666).abs() < 0.000_01);
        assert_eq!(entry.last_data, vec![3]);
        assert_eq!(entry.last_changed_bit_mask, vec![1]);
        assert_eq!(entry.ever_changed_bit_mask, vec![3]);
    }

    #[test]
    fn keeps_monotonic_timing_when_timestamp_arrives_out_of_order() {
        let mut statistics = FrameStatistics::default();
        statistics.update(&frame(200, 1));
        statistics.update(&frame(100, 2));
        let (_, entry) = &statistics.snapshot()[0];
        assert_eq!(entry.last_timestamp_ns, 200);
        assert_eq!(entry.last_period_ns, None);
        assert_eq!(entry.count, 2);
        assert_eq!(entry.last_data, vec![2]);
    }
}
