//! Reconnection policy: exponential backoff with jitter, capped (P1-04).

use app_errors::{AppError, AppResult, ErrorCode};

/// Retry/backoff policy (settings-driven; these are the validated fields).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectPolicy {
    /// Max reconnection attempts before GiveUp (0 = no auto reconnect).
    pub max_attempts: u32,
    /// Base delay for attempt 1 (ms).
    pub base_delay_ms: u64,
    /// Upper bound on any single delay (ms).
    pub max_delay_ms: u64,
    /// Multiplier per attempt (fixed-point ×10, e.g. 20 = 2.0).
    pub multiplier_x10: u32,
    /// Jitter fraction of delay (fixed-point ÷100, e.g. 10 = ±10%).
    pub jitter_pct: u32,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 5,
            base_delay_ms: 1_000,
            max_delay_ms: 30_000,
            multiplier_x10: 20,
            jitter_pct: 10,
        }
    }
}

impl ReconnectPolicy {
    /// Validates ranges.
    pub fn validate(&self) -> AppResult<()> {
        if self.base_delay_ms == 0 || self.base_delay_ms > 60_000 {
            return Err(policy_error("base_delay_ms", "must be 1..=60000"));
        }
        if self.max_delay_ms < self.base_delay_ms || self.max_delay_ms > 600_000 {
            return Err(policy_error(
                "max_delay_ms",
                "must be >= base and 1..=600000",
            ));
        }
        if !(10..=50).contains(&self.multiplier_x10) {
            return Err(policy_error(
                "multiplier_x10",
                "must be 10..=50 (×1.0..×5.0)",
            ));
        }
        if self.jitter_pct > 50 {
            return Err(policy_error("jitter_pct", "must be 0..=50"));
        }
        Ok(())
    }

    /// Backoff delay before attempt `n` (1-based), before jitter.
    /// Delay = base × multiplier^(n-1), capped at max_delay_ms.
    pub fn backoff_ms(&self, attempt: u32) -> u64 {
        let mut delay = self.base_delay_ms;
        for _ in 1..attempt {
            delay = delay.saturating_mul(self.multiplier_x10 as u64) / 10;
            if delay >= self.max_delay_ms {
                return self.max_delay_ms;
            }
        }
        delay.min(self.max_delay_ms)
    }

    /// Applies deterministic jitter in `±jitter_pct` percent (rng_bytes supply
    /// entropy; tests pass fixed bytes). Returns the scheduled delay.
    pub fn apply_jitter(&self, delay_ms: u64, rng: &mut impl Iterator<Item = u8>) -> u64 {
        let r = rng.next().unwrap_or(0) as u64; // 0..=255
        let span = delay_ms * self.jitter_pct as u64 / 100;
        // centered jitter: r=0 → -span, r=255 → +span
        let delta = (r * 2 * span / 255) as i64 - span as i64;
        (delay_ms as i64 + delta).max(1) as u64
    }

    /// Whether another reconnect attempt is allowed.
    pub fn attempts_remaining(&self, attempts_used: u32) -> bool {
        attempts_used < self.max_attempts
    }
}

fn policy_error(field: &str, problem: &str) -> AppError {
    AppError::new(
        ErrorCode::SettingsInvalid,
        format!("invalid reconnect policy: {field}: {problem}"),
    )
}

/// OS-entropy byte source for jitter (getrandom via credential-vault's re-export).
#[derive(Default)]
pub struct OsByteRng;

impl Iterator for OsByteRng {
    type Item = u8;
    fn next(&mut self) -> Option<u8> {
        let mut b = [0u8; 1];
        if crate::random_bytes(&mut b).is_ok() {
            Some(b[0])
        } else {
            None
        }
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;

    #[test]
    fn backoff_sequence_grows_and_caps() {
        let p = ReconnectPolicy::default();
        assert_eq!(p.backoff_ms(1), 1_000);
        assert_eq!(p.backoff_ms(2), 2_000);
        assert_eq!(p.backoff_ms(3), 4_000);
        assert_eq!(p.backoff_ms(4), 8_000);
        assert_eq!(p.backoff_ms(5), 16_000);
        assert_eq!(p.backoff_ms(6), 30_000, "capped at max");
        assert_eq!(p.backoff_ms(50), 30_000);
    }

    #[test]
    fn zero_attempts_means_no_reconnect() {
        let p = ReconnectPolicy {
            max_attempts: 0,
            ..ReconnectPolicy::default()
        };
        assert!(!p.attempts_remaining(0));
    }

    #[test]
    fn attempts_budget_enforced() {
        let p = ReconnectPolicy::default();
        assert!(p.attempts_remaining(0));
        assert!(p.attempts_remaining(4));
        assert!(!p.attempts_remaining(5));
    }

    #[test]
    fn deterministic_jitter_within_bounds() {
        let p = ReconnectPolicy::default();
        // rng byte 0 → -10%, byte 255 → +10%
        let low = p.apply_jitter(10_000, &mut [0u8].into_iter());
        let high = p.apply_jitter(10_000, &mut [255u8].into_iter());
        assert_eq!(low, 9_000);
        assert_eq!(high, 11_000);
        let mid = p.apply_jitter(10_000, &mut [127u8].into_iter());
        assert!((9_900..=10_100).contains(&mid));
    }

    #[test]
    fn validation_rejects_bad_ranges() {
        let p = ReconnectPolicy {
            base_delay_ms: 0,
            ..ReconnectPolicy::default()
        };
        assert!(p.validate().is_err());
        let p = ReconnectPolicy {
            multiplier_x10: 51,
            ..ReconnectPolicy::default()
        };
        assert!(p.validate().is_err());
        let p = ReconnectPolicy {
            jitter_pct: 51,
            ..ReconnectPolicy::default()
        };
        assert!(p.validate().is_err());
        ReconnectPolicy::default().validate().unwrap();
    }
}
