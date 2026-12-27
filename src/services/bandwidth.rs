//! One speed limit shared by every transfer in a direction.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct Bandwidth {
    rate: AtomicU64,
    /// Bytes that may be sent right now, and when that was worked out.
    credit: Mutex<(f64, Instant)>,
}

impl Bandwidth {
    pub fn new(kib_per_second: u64) -> Self {
        Self {
            rate: AtomicU64::new(kib_per_second * 1024),
            credit: Mutex::new((0.0, Instant::now())),
        }
    }

    pub fn set_limit(&self, kib_per_second: u64) {
        self.rate.store(kib_per_second * 1024, Ordering::Relaxed);
    }

    pub fn is_limited(&self) -> bool {
        self.rate.load(Ordering::Relaxed) > 0
    }

    /// Takes `bytes` from the budget and returns how long to wait before moving on. The
    /// budget may go negative, so large blocks are paid for by the callers after them.
    fn charge(&self, bytes: usize) -> Duration {
        let rate = self.rate.load(Ordering::Relaxed) as f64;
        if rate <= 0.0 {
            return Duration::ZERO;
        }
        let mut credit = self.credit.lock().unwrap();
        let now = Instant::now();
        let earned = now.duration_since(credit.1).as_secs_f64() * rate;
        credit.0 = (credit.0 + earned).min(rate * 0.25) - bytes as f64;
        credit.1 = now;
        if credit.0 >= 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64((-credit.0 / rate).min(5.0))
        }
    }

    pub async fn take(&self, bytes: usize) {
        let wait = self.charge(bytes);
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfers_share_one_budget() {
        let b = Bandwidth::new(100);
        let first = b.charge(100 * 1024);
        let second = b.charge(100 * 1024);
        assert!(first > Duration::from_millis(700) && first <= Duration::from_secs(1));
        assert!(second > first + Duration::from_millis(900));
        b.set_limit(0);
        assert_eq!(b.charge(usize::MAX / 2), Duration::ZERO);
    }
}
