use std::time::{Duration, Instant};

/// Drift-resistant schedule for periodic sends.
#[derive(Debug, Clone)]
pub struct PeriodicSchedule {
    next_deadline: Option<Instant>,
    period: Duration,
    limit: Option<u64>,
    sent: u64,
    missed_deadlines: u64,
}

impl PeriodicSchedule {
    pub fn new(
        now: Instant,
        initial_delay: Duration,
        period: Duration,
        limit: Option<u64>,
    ) -> Option<Self> {
        if period.is_zero() || limit == Some(0) {
            return None;
        }
        Some(Self {
            next_deadline: now.checked_add(initial_delay),
            period,
            limit,
            sent: 0,
            missed_deadlines: 0,
        })
    }

    #[must_use]
    pub const fn next_deadline(&self) -> Option<Instant> {
        self.next_deadline
    }

    /// Records one send and advances from the planned deadline, skipping missed slots.
    pub fn mark_sent(&mut self, actual: Instant) {
        let Some(current) = self.next_deadline else {
            return;
        };
        self.sent += 1;
        if self.limit.is_some_and(|limit| self.sent >= limit) {
            self.next_deadline = None;
            return;
        }

        let Some(mut next) = current.checked_add(self.period) else {
            self.next_deadline = None;
            return;
        };
        if next <= actual {
            let elapsed = actual.duration_since(next);
            let missed = elapsed.as_nanos() / self.period.as_nanos() + 1;
            let missed_u64 = u64::try_from(missed).unwrap_or(u64::MAX);
            self.missed_deadlines = self.missed_deadlines.saturating_add(missed_u64);
            let multiplier = u32::try_from(missed).unwrap_or(u32::MAX);
            next = self
                .period
                .checked_mul(multiplier)
                .and_then(|duration| next.checked_add(duration))
                .or_else(|| actual.checked_add(self.period))
                .unwrap_or(actual);
        }
        self.next_deadline = Some(next);
    }

    #[must_use]
    pub const fn sent(&self) -> u64 {
        self.sent
    }

    #[must_use]
    pub const fn missed_deadlines(&self) -> u64 {
        self.missed_deadlines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advances_from_planned_deadlines_without_drift() {
        let start = Instant::now();
        let period = Duration::from_millis(100);
        let mut schedule = PeriodicSchedule::new(start, Duration::ZERO, period, Some(3)).unwrap();
        assert_eq!(schedule.next_deadline(), Some(start));
        schedule.mark_sent(start + Duration::from_millis(20));
        assert_eq!(schedule.next_deadline(), Some(start + period));
        schedule.mark_sent(start + Duration::from_millis(110));
        assert_eq!(schedule.next_deadline(), Some(start + period * 2));
        schedule.mark_sent(start + Duration::from_millis(205));
        assert_eq!(schedule.next_deadline(), None);
        assert_eq!(schedule.sent(), 3);
    }

    #[test]
    fn skips_missed_slots_instead_of_bursting() {
        let start = Instant::now();
        let period = Duration::from_millis(100);
        let mut schedule = PeriodicSchedule::new(start, Duration::ZERO, period, None).unwrap();
        schedule.mark_sent(start + Duration::from_millis(350));
        assert_eq!(
            schedule.next_deadline(),
            Some(start + Duration::from_millis(400))
        );
        assert_eq!(schedule.missed_deadlines(), 3);
    }

    #[test]
    fn rejects_zero_period_or_count() {
        let now = Instant::now();
        assert!(PeriodicSchedule::new(now, Duration::ZERO, Duration::ZERO, None).is_none());
        assert!(
            PeriodicSchedule::new(now, Duration::ZERO, Duration::from_secs(1), Some(0)).is_none()
        );
    }
}
