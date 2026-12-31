//! Notices a site's "too many requests" answer (HTTP 429) and holds further requests until it has passed.
use std::{sync::Mutex, time::{Duration, Instant}};

/// One site's cool-down.
pub struct Limit { site: &'static str, until: Mutex<Option<Instant>> }

impl Limit {
    pub const fn new(site: &'static str) -> Self { Limit { site, until: Mutex::new(None) } }

    /// How much of the cool-down is left, if the site is cooling down.
    pub fn left(&self) -> Option<std::time::Duration> {
        self.until.lock().ok()?.and_then(|t| t.checked_duration_since(Instant::now()))
    }

    /// What to tell the user while the site is cooling down.
    pub fn active(&self) -> Option<String> {
        let left = self.until.lock().ok()?.and_then(|t| t.checked_duration_since(Instant::now()))?;
        Some(format!("{} is limiting requests. Try again in {} s", self.site, left.as_secs() + 1))
    }

    /// Makes the request, unless the site is cooling down.
    pub fn run(&self, request: impl FnOnce() -> Result<ureq::Response, ureq::Error>) -> Result<ureq::Response, String> {
        if let Some(message) = self.active() { return Err(message); }
        request().map_err(|e| match e {
            ureq::Error::Status(429, response) => {
                // Retry-After in seconds; a minute when it is missing or given as a date.
                let wait = response.header("Retry-After").and_then(|v| v.trim().parse().ok()).unwrap_or(60u64).clamp(1, 3600);
                if let Ok(mut until) = self.until.lock() { *until = Some(Instant::now() + Duration::from_secs(wait)); }
                self.active().unwrap_or_else(|| format!("{} is limiting requests", self.site))
            }
            e => e.to_string(),
        })
    }
}
