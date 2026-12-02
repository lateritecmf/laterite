//! Rules a job runs under, beside its tries and timeout: one at a time for a
//! key, so many in a period, and a pause after repeated failures.

use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use super::Queue;
use crate::cache::Lock;
use crate::error::CoreResult;
use crate::parameters;

/// A rule [`Job::middleware`](super::Job::middleware) returns. The worker
/// applies each before the job runs.
///
/// ```
/// use std::time::Duration;
/// use laterite_core::queue::Middleware;
///
/// let rules = vec![
///     Middleware::without_overlapping("account:7").release_after(Duration::from_secs(30)),
///     Middleware::rate_limited("acme-api", 60, Duration::from_secs(60)),
///     Middleware::throttles_exceptions("acme-api", 3, Duration::from_secs(600)),
/// ];
/// assert_eq!(rules.len(), 3);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Middleware {
    /// One job at a time for `key`.
    WithoutOverlapping {
        /// What the jobs share, such as `account:7`.
        key: String,
        /// How long a job that finds the key taken waits before its next
        /// look; `None` drops it.
        release_after: Option<Duration>,
        /// After this long the key counts as free, whatever became of its
        /// holder.
        expire_after: Duration,
    },
    /// At most `allow` jobs for `key` in each period of `every`.
    RateLimited {
        /// What the jobs share, such as the service they call.
        key: String,
        /// How many may run in one period.
        allow: u32,
        /// The period's length.
        every: Duration,
    },
    /// After `max` failures for `key` within `decay`, jobs wait `backoff`.
    ThrottlesExceptions {
        /// What the jobs share, such as the service they call.
        key: String,
        /// How many failures are let through.
        max: u32,
        /// How long failures are counted for, from the first.
        decay: Duration,
        /// How long a job waits while the key is throttled.
        backoff: Duration,
    },
}

impl Middleware {
    /// One job at a time for `key`. A job that finds it taken looks again at
    /// once; the key frees itself after an hour.
    pub fn without_overlapping(key: impl Into<String>) -> Self {
        Self::WithoutOverlapping {
            key: key.into(),
            release_after: Some(Duration::ZERO),
            expire_after: Duration::from_secs(3600),
        }
    }

    /// At most `allow` jobs for `key` in each period of `every`; the rest
    /// wait for the next period.
    pub fn rate_limited(key: impl Into<String>, allow: u32, every: Duration) -> Self {
        Self::RateLimited {
            key: key.into(),
            allow,
            every,
        }
    }

    /// After `max` failures for `key` within `decay`, jobs wait five minutes
    /// before running again.
    pub fn throttles_exceptions(key: impl Into<String>, max: u32, decay: Duration) -> Self {
        Self::ThrottlesExceptions {
            key: key.into(),
            max,
            decay,
            backoff: Duration::from_secs(300),
        }
    }

    /// Sets how long a job waits when its key is taken
    /// ([`without_overlapping`](Self::without_overlapping)).
    pub fn release_after(mut self, wait: Duration) -> Self {
        if let Self::WithoutOverlapping { release_after, .. } = &mut self {
            *release_after = Some(wait);
        }
        self
    }

    /// Drops a job that finds its key taken
    /// ([`without_overlapping`](Self::without_overlapping)).
    pub fn dont_release(mut self) -> Self {
        if let Self::WithoutOverlapping { release_after, .. } = &mut self {
            *release_after = None;
        }
        self
    }

    /// Sets after how long a taken key counts as free
    /// ([`without_overlapping`](Self::without_overlapping)).
    pub fn expire_after(mut self, ttl: Duration) -> Self {
        if let Self::WithoutOverlapping { expire_after, .. } = &mut self {
            *expire_after = ttl;
        }
        self
    }

    /// Sets how long a job waits while its key is throttled
    /// ([`throttles_exceptions`](Self::throttles_exceptions)).
    pub fn backoff(mut self, wait: Duration) -> Self {
        if let Self::ThrottlesExceptions { backoff, .. } = &mut self {
            *backoff = wait;
        }
        self
    }
}

/// What the rules say of a claimed job.
pub(crate) enum Gate {
    /// Run it, holding these keys meanwhile.
    Run(Vec<Lock>),
    /// Put it back for `after`.
    Postpone { after: Duration, reason: String },
    /// Drop it.
    Drop { reason: String },
}

#[derive(Serialize, Deserialize, Default)]
struct Count {
    window: i64,
    count: u32,
}

#[derive(Serialize, Deserialize, Default)]
struct Fails {
    count: u32,
    until: i64,
}

/// Where a rule's count is kept: a stored parameter named after the key.
fn slot(kind: &str, key: &str) -> String {
    // FNV-1a, so the same key names the same slot in every build.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("laterite.queue::{kind}.{hash:016x}")
}

fn secs(d: Duration) -> i64 {
    i64::try_from(d.as_secs()).unwrap_or(i64::MAX).max(1)
}

/// Applies `rules` to a job about to run.
pub(crate) async fn enter(queue: &Queue, rules: &[Middleware]) -> CoreResult<Gate> {
    let services = queue.services();
    let mut held = Vec::new();
    let mut verdict = None;
    for rule in rules {
        match rule {
            Middleware::WithoutOverlapping {
                key,
                release_after,
                expire_after,
            } => {
                let name = format!("queue.overlap:{key}");
                match services.cache.lock(&name, *expire_after).await? {
                    Some(lock) => held.push(lock),
                    None => {
                        let reason = format!("another job holds `{key}`");
                        verdict = Some(match release_after {
                            Some(after) => Gate::Postpone {
                                after: *after,
                                reason,
                            },
                            None => Gate::Drop { reason },
                        });
                    }
                }
            }
            Middleware::RateLimited { key, allow, every } => {
                let guard = format!("queue.rate:{key}");
                let Some(lock) = services.cache.lock(&guard, Duration::from_secs(5)).await? else {
                    verdict = Some(Gate::Postpone {
                        after: Duration::from_secs(1),
                        reason: format!("`{key}` is being counted"),
                    });
                    break;
                };
                let now = Utc::now().timestamp();
                let period = secs(*every);
                let window = now / period;
                let at = slot("rate", key);
                let mut seen: Count = parameters::get(&services.db, &at)
                    .await?
                    .unwrap_or_default();
                if seen.window != window {
                    seen = Count { window, count: 0 };
                }
                if seen.count >= *allow {
                    let wait = ((window + 1) * period - now).max(1);
                    verdict = Some(Gate::Postpone {
                        after: Duration::from_secs(wait.unsigned_abs()),
                        reason: format!("`{key}` allows {allow} in {period} seconds"),
                    });
                } else {
                    seen.count += 1;
                    parameters::set(&services.db, &at, &seen).await?;
                }
                lock.release().await?;
            }
            Middleware::ThrottlesExceptions {
                key, max, backoff, ..
            } => {
                let at = slot("fails", key);
                let seen: Fails = parameters::get(&services.db, &at)
                    .await?
                    .unwrap_or_default();
                let now = Utc::now().timestamp();
                if seen.count > 0 && now >= seen.until {
                    parameters::reset(&services.db, &at).await?;
                } else if seen.count >= *max {
                    verdict = Some(Gate::Postpone {
                        after: *backoff,
                        reason: format!("`{key}` failed {} times", seen.count),
                    });
                }
            }
        }
        if verdict.is_some() {
            break;
        }
    }
    match verdict {
        Some(gate) => {
            for lock in held {
                lock.release().await?;
            }
            Ok(gate)
        }
        None => Ok(Gate::Run(held)),
    }
}

/// Lets go of what [`enter`] took and counts the job's outcome.
pub(crate) async fn leave(queue: &Queue, rules: &[Middleware], held: Vec<Lock>, failed: bool) {
    let services = queue.services();
    for lock in held {
        if let Err(e) = lock.release().await {
            tracing::warn!(error = %e, "a job's key could not be let go");
        }
    }
    for rule in rules {
        let Middleware::ThrottlesExceptions { key, decay, .. } = rule else {
            continue;
        };
        let at = slot("fails", key);
        let counted = async {
            if !failed {
                parameters::reset(&services.db, &at).await?;
                return Ok(());
            }
            let mut seen: Fails = parameters::get(&services.db, &at)
                .await?
                .unwrap_or_default();
            if seen.count == 0 {
                seen.until = Utc::now().timestamp() + secs(*decay);
            }
            seen.count += 1;
            parameters::set(&services.db, &at, &seen).await
        };
        let counted: CoreResult<()> = counted.await;
        if let Err(e) = counted {
            tracing::warn!(error = %e, key, "a job's failure could not be counted");
        }
    }
}
