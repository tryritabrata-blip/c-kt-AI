//! Per-subject fixed-window rate limit for publish attempts.
//!
//! Ingestion is expensive and irreversible: each accepted call compiles a symbol
//! and writes an immutable catalog row. The limit is per JWT subject rather than
//! per IP because the subject is the thing we can actually hold accountable, and
//! it is deliberately small and in-process — a shared limiter across replicas is
//! a real requirement, but faking one with a local counter would be worse than
//! stating the scope.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Publishes allowed per window, per subject.
pub const DEFAULT_MAX_PER_WINDOW: u32 = 30;
/// Window length.
pub const DEFAULT_WINDOW: Duration = Duration::from_secs(60);

/// How long the caller must wait, when refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryAfter(pub Duration);

impl RetryAfter {
    /// Whole seconds, rounded up, for the `Retry-After` header.
    pub fn secs(self) -> u64 {
        self.0.as_secs() + u64::from(self.0.subsec_nanos() > 0)
    }
}

pub struct RateLimiter {
    max: u32,
    window: Duration,
    windows: Mutex<HashMap<String, Window>>,
}

#[derive(Debug, Clone, Copy)]
struct Window {
    started: Instant,
    count: u32,
}

impl RateLimiter {
    pub fn new(max: u32, window: Duration) -> Self {
        Self {
            max,
            window,
            windows: Mutex::new(HashMap::new()),
        }
    }

    /// Count one attempt against `subject`, or refuse it.
    pub fn check(&self, subject: &str) -> Result<(), RetryAfter> {
        self.check_at(subject, Instant::now())
    }

    fn check_at(&self, subject: &str, now: Instant) -> Result<(), RetryAfter> {
        let mut windows = self.windows.lock().expect("rate limiter mutex");

        // Opportunistic sweep: without it a long-lived process accumulates one
        // entry per subject forever, which is a slow memory leak driven by
        // untrusted input.
        if windows.len() > 1024 {
            let window = self.window;
            windows.retain(|_, w| now.duration_since(w.started) < window);
        }

        let entry = windows.entry(subject.to_string()).or_insert(Window {
            started: now,
            count: 0,
        });

        let elapsed = now.duration_since(entry.started);
        if elapsed >= self.window {
            *entry = Window {
                started: now,
                count: 1,
            };
            return Ok(());
        }

        if entry.count >= self.max {
            return Err(RetryAfter(self.window - elapsed));
        }

        entry.count += 1;
        Ok(())
    }
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_PER_WINDOW, DEFAULT_WINDOW)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_up_to_the_limit_then_refuses() {
        let limiter = RateLimiter::new(2, Duration::from_secs(60));
        let start = Instant::now();
        assert!(limiter.check_at("a@example.com", start).is_ok());
        assert!(limiter.check_at("a@example.com", start).is_ok());
        let refused = limiter
            .check_at("a@example.com", start)
            .expect_err("third call in the window");
        assert!(refused.secs() >= 1);
    }

    #[test]
    fn subjects_are_independent() {
        let limiter = RateLimiter::new(1, Duration::from_secs(60));
        let start = Instant::now();
        assert!(limiter.check_at("a@example.com", start).is_ok());
        assert!(limiter.check_at("b@example.com", start).is_ok());
        assert!(limiter.check_at("a@example.com", start).is_err());
    }

    #[test]
    fn the_window_rolls_over() {
        let limiter = RateLimiter::new(1, Duration::from_secs(60));
        let start = Instant::now();
        assert!(limiter.check_at("a@example.com", start).is_ok());
        assert!(limiter.check_at("a@example.com", start).is_err());
        let later = start + Duration::from_secs(61);
        assert!(limiter.check_at("a@example.com", later).is_ok());
    }

    #[test]
    fn retry_after_rounds_up_to_whole_seconds() {
        assert_eq!(RetryAfter(Duration::from_millis(1)).secs(), 1);
        assert_eq!(RetryAfter(Duration::from_secs(2)).secs(), 2);
        assert_eq!(RetryAfter(Duration::from_millis(2500)).secs(), 3);
    }
}
