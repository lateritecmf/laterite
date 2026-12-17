//! The worker: claims, runs, retries and fails jobs by their own rules.

use std::time::Duration;

use chrono::Utc;

use super::batch::{self, BatchItem, Settled, BATCH};
use super::chain::{ChainStep, CHAIN};
use super::rules::{self, Gate};
use super::{control, JobError, JobFailed, Queue, Queued};
use crate::error::CoreResult;

/// How one [`Worker`] runs.
#[derive(Debug, Clone)]
pub struct WorkOptions {
    /// The queues to take from, in priority order; the queue's configured
    /// list when empty.
    pub queues: Vec<String>,
    /// Process one job (or find none) and return.
    pub once: bool,
    /// Return when no job is waiting.
    pub stop_when_empty: bool,
    /// The worker's name, recorded on the jobs it claims.
    pub name: String,
    /// Return after this many jobs.
    pub max_jobs: Option<usize>,
    /// Return once this long has passed, between jobs.
    pub max_time: Option<Duration>,
    /// Return, between jobs, when [`control::restart`](super::control::restart)
    /// was called after the worker started.
    pub heed_restart: bool,
}

impl Default for WorkOptions {
    fn default() -> Self {
        Self {
            queues: Vec::new(),
            once: false,
            stop_when_empty: false,
            name: format!("{}-{:x}", hostname(), rand::random::<u32>()),
            max_jobs: None,
            max_time: None,
            heed_restart: false,
        }
    }
}

impl WorkOptions {
    /// Sets the queues to take from, in priority order.
    pub fn queues(mut self, queues: Vec<String>) -> Self {
        self.queues = queues;
        self
    }
    /// Sets whether the worker processes one job (or finds none) and returns.
    pub fn once(mut self, once: bool) -> Self {
        self.once = once;
        self
    }
    /// Sets whether the worker returns once no job is waiting.
    pub fn stop_when_empty(mut self, stop: bool) -> Self {
        self.stop_when_empty = stop;
        self
    }
    /// Sets the worker's name, recorded on the jobs it claims.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
    /// Sets how many jobs the worker processes before it returns.
    pub fn max_jobs(mut self, jobs: usize) -> Self {
        self.max_jobs = Some(jobs);
        self
    }
    /// Sets how long the worker runs before it returns, between jobs.
    pub fn max_time(mut self, time: Duration) -> Self {
        self.max_time = Some(time);
        self
    }
    /// Sets whether the worker returns when a restart is asked for.
    pub fn heed_restart(mut self, heed: bool) -> Self {
        self.heed_restart = heed;
        self
    }
}

fn hostname() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| format!("pid{}", std::process::id()))
}

/// One worker loop over a [`Queue`].
pub struct Worker {
    queue: Queue,
    options: WorkOptions,
}

/// What became of one claimed job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Released { attempt: u32, retry_in: Duration },
    Failed { attempt: u32, error: String },
}

impl Worker {
    /// Returns a worker over `queue` that runs as `options` say.
    pub fn new(queue: Queue, options: WorkOptions) -> Self {
        Self { queue, options }
    }

    /// Runs until `stop` turns true, or as the options end it. Returns how
    /// many jobs it processed.
    pub async fn run(&self, mut stop: tokio::sync::watch::Receiver<bool>) -> CoreResult<usize> {
        let queues: Vec<String> = if self.options.queues.is_empty() {
            self.queue.queues().to_vec()
        } else {
            self.options.queues.clone()
        };
        let mut processed = 0usize;
        let started = Utc::now();
        let began = std::time::Instant::now();
        let db = self.queue.services().db.clone();
        loop {
            if *stop.borrow() {
                return Ok(processed);
            }
            if self
                .options
                .max_time
                .is_some_and(|max| began.elapsed() >= max)
            {
                return Ok(processed);
            }
            if self.options.heed_restart
                && control::restart_asked(&db, started).await.unwrap_or(false)
            {
                tracing::info!(worker = %self.options.name, "restart asked; worker leaving");
                return Ok(processed);
            }
            // Listening starts before the claim, so a job pushed between an
            // empty claim and the wait below still wakes this worker.
            let wake = self.queue.wake().notified();
            tokio::pin!(wake);
            wake.as_mut().enable();
            let paused = control::paused(&db).await.unwrap_or_default();
            let open: Vec<String> = queues
                .iter()
                .filter(|q| !paused.contains(q))
                .cloned()
                .collect();
            let claimed = match open.is_empty() {
                true => Ok(None),
                false => {
                    self.queue
                        .driver()
                        .claim(&open, self.queue.retry_after(), &self.options.name)
                        .await
                }
            };
            match claimed {
                Ok(Some(job)) => {
                    self.process(job).await;
                    processed += 1;
                    if self.options.once || self.options.max_jobs.is_some_and(|m| processed >= m) {
                        return Ok(processed);
                    }
                }
                Ok(None) => {
                    if self.options.once || self.options.stop_when_empty {
                        return Ok(processed);
                    }
                    tokio::select! {
                        _ = &mut wake => {}
                        _ = tokio::time::sleep(self.queue.poll()) => {}
                        _ = stop.changed() => {}
                    }
                }
                Err(e) => {
                    tracing::error!(error = %e, "claiming a job failed");
                    tokio::select! {
                        _ = tokio::time::sleep(self.queue.poll()) => {}
                        _ = stop.changed() => {}
                    }
                }
            }
        }
    }

    /// Runs one claimed job to its outcome and records it.
    pub async fn process(&self, job: Queued) -> Outcome {
        // A chain's step and a batch's job carry the job to run inside them.
        let wrapped = match Wrapped::peel(&job) {
            Ok(wrapped) => wrapped,
            Err(e) => return self.fail(&job, &e).await,
        };
        if let Wrapped::Batch(item) = &wrapped {
            let db = &self.queue.services().db;
            if batch::is_cancelled(db, item.batch).await.unwrap_or(false) {
                self.remove(&job).await;
                self.settle(item.batch, Settled::Skipped).await;
                return Outcome::Done;
            }
        }
        let (name, stored) = wrapped.inner(&job);
        let Some(reg) = self.queue.job(name) else {
            return self
                .fail(&job, &format!("job `{name}` is not registered"))
                .await;
        };
        let payload = match self.queue.open(name, stored) {
            Ok(payload) => payload,
            Err(e) => return self.fail(&job, &e).await,
        };
        let meta = match (reg.meta)(&payload) {
            Ok(meta) => meta,
            Err(e) => return self.fail(&job, &e).await,
        };
        let now = Utc::now();
        // A job claimed again after a crash may already be out of attempts.
        let window_passed = meta.retry_until.is_some_and(|until| now > until);
        let tries_spent = meta.retry_until.is_none() && meta.tries > 0 && job.attempts > meta.tries;
        if window_passed || tries_spent {
            return self
                .fail(
                    &job,
                    &format!("attempt {} exceeded the job's tries", job.attempts),
                )
                .await;
        }
        let held = match rules::enter(&self.queue, &meta.middleware).await {
            Ok(Gate::Run(held)) => held,
            Ok(Gate::Postpone { after, reason }) => {
                let due =
                    Utc::now() + chrono::Duration::from_std(after).unwrap_or(chrono::Duration::MAX);
                if let Err(e) = self.queue.driver().postpone(job.id, due).await {
                    tracing::error!(job = job.id, error = %e, "job could not be put back");
                }
                tracing::debug!(job = job.id, name, wait = after.as_secs(), reason = %reason, "job held back");
                return Outcome::Released {
                    attempt: job.attempts.saturating_sub(1),
                    retry_in: after,
                };
            }
            Ok(Gate::Drop { reason }) => {
                tracing::info!(job = job.id, name, reason = %reason, "job dropped");
                self.remove(&job).await;
                if let Wrapped::Batch(item) = &wrapped {
                    self.settle(item.batch, Settled::Skipped).await;
                }
                return Outcome::Done;
            }
            Err(e) => {
                tracing::error!(job = job.id, error = %e, "a job's rules could not be read");
                Vec::new()
            }
        };
        let cx = self.queue.context(Some(job.id), job.attempts, &job.queue);
        let run = (reg.run)(payload.clone(), cx);
        let work = async {
            match meta.timeout {
                Some(limit) => match tokio::time::timeout(limit, run).await {
                    Ok(result) => result,
                    Err(_) => Err(JobError::Retry(format!(
                        "timed out after {} seconds",
                        limit.as_secs()
                    ))),
                },
                None => run.await,
            }
        };
        tokio::pin!(work);
        // The claim is renewed while the job runs: one that outlasts
        // `retry_after` would be claimed and run again beside this one.
        let every = (self.queue.retry_after() / 3).max(std::time::Duration::from_millis(100));
        let mut renew = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        let result = loop {
            tokio::select! {
                result = &mut work => break result,
                _ = renew.tick() => {
                    let renewed = self.queue.driver().touch(&job, &self.options.name).await;
                    if let Err(e) = renewed {
                        tracing::warn!(job = job.id, error = %e, "a running job's claim could not be renewed");
                    }
                }
            }
        };
        let broke = matches!(result, Err(JobError::Retry(_) | JobError::Fail(_)));
        rules::leave(&self.queue, &meta.middleware, held, broke).await;
        match result {
            Ok(()) => {
                self.remove(&job).await;
                tracing::debug!(job = job.id, name, attempt = job.attempts, "job done");
                match wrapped {
                    Wrapped::Plain => {}
                    Wrapped::Chain(mut step) => {
                        step.links.remove(0);
                        if let Some(next) = step.links.first() {
                            let queue = next.queue.clone();
                            if let Err(e) = self.queue.push_step(&queue, &step).await {
                                tracing::error!(job = job.id, error = %e, "a chain's next job could not be pushed");
                            }
                        }
                    }
                    Wrapped::Batch(item) => self.settle(item.batch, Settled::Done).await,
                }
                Outcome::Done
            }
            Err(JobError::Fail(message)) => self.fail(&job, &message).await,
            Err(JobError::Release { reason, after }) => {
                let due =
                    Utc::now() + chrono::Duration::from_std(after).unwrap_or(chrono::Duration::MAX);
                if let Err(e) = self.queue.driver().postpone(job.id, due).await {
                    tracing::error!(job = job.id, error = %e, "job could not be put back");
                }
                tracing::info!(
                    job = job.id,
                    name = %job.name,
                    wait = after.as_secs(),
                    reason = %reason,
                    "job put back"
                );
                Outcome::Released {
                    attempt: job.attempts.saturating_sub(1),
                    retry_in: after,
                }
            }
            Err(JobError::Retry(message)) => {
                let now = Utc::now();
                let window_passed = meta.retry_until.is_some_and(|until| now >= until);
                let last_try =
                    meta.retry_until.is_none() && meta.tries > 0 && job.attempts >= meta.tries;
                if window_passed || last_try {
                    return self.fail(&job, &message).await;
                }
                let retry_in = (reg.backoff)(&payload, job.attempts);
                let due =
                    now + chrono::Duration::from_std(retry_in).unwrap_or(chrono::Duration::MAX);
                if let Err(e) = self.queue.driver().release(job.id, due).await {
                    tracing::error!(job = job.id, error = %e, "job could not be released");
                }
                tracing::warn!(
                    job = job.id,
                    name = %job.name,
                    attempt = job.attempts,
                    retry_in = retry_in.as_secs(),
                    error = %message,
                    "job failed; will retry"
                );
                Outcome::Released {
                    attempt: job.attempts,
                    retry_in,
                }
            }
        }
    }

    async fn remove(&self, job: &Queued) {
        if let Err(e) = self.queue.driver().delete(job.id).await {
            tracing::error!(job = job.id, error = %e, "finished job could not be removed");
        }
    }

    async fn settle(&self, batch: i64, how: Settled) {
        if let Err(e) = batch::settle(&self.queue, batch, how).await {
            tracing::error!(batch, error = %e, "a batch could not be counted");
        }
    }

    async fn fail(&self, job: &Queued, error: &str) -> Outcome {
        match Wrapped::peel(job) {
            Ok(Wrapped::Chain(step)) => {
                if let Some(catch) = &step.catch {
                    if let Err(e) = self.queue.push_link(catch).await {
                        tracing::error!(job = job.id, error = %e, "a chain's catch job could not be pushed");
                    }
                }
            }
            Ok(Wrapped::Batch(item)) => self.settle(item.batch, Settled::Failed).await,
            _ => {}
        }
        match self.queue.driver().fail(job, error).await {
            Ok(failed_id) => {
                tracing::error!(
                    job = job.id,
                    name = %job.name,
                    attempt = job.attempts,
                    error,
                    "job failed"
                );
                self.queue
                    .services()
                    .events
                    .emit(&JobFailed {
                        id: failed_id,
                        name: job.name.clone(),
                        queue: job.queue.clone(),
                        attempts: job.attempts,
                        error: error.to_string(),
                        payload: job.payload.clone(),
                    })
                    .await;
            }
            Err(e) => {
                tracing::error!(job = job.id, error = %e, "failed job could not be recorded");
            }
        }
        Outcome::Failed {
            attempt: job.attempts,
            error: error.to_string(),
        }
    }
}

/// A claimed job as the worker reads it: itself, or the job a chain's step
/// or a batch carries.
enum Wrapped {
    Plain,
    Chain(ChainStep),
    Batch(BatchItem),
}

impl Wrapped {
    fn peel(job: &Queued) -> Result<Self, String> {
        match job.name.as_str() {
            CHAIN => serde_json::from_value::<ChainStep>(job.payload.clone())
                .ok()
                .filter(|step| !step.links.is_empty())
                .map(Self::Chain)
                .ok_or_else(|| "the chain does not decode".to_string()),
            BATCH => serde_json::from_value(job.payload.clone())
                .map(Self::Batch)
                .map_err(|e| format!("the batch job does not decode: {e}")),
            _ => Ok(Self::Plain),
        }
    }

    /// The name and stored payload of the job to run.
    fn inner<'a>(&'a self, job: &'a Queued) -> (&'a str, &'a serde_json::Value) {
        match self {
            Self::Plain => (&job.name, &job.payload),
            Self::Chain(step) => (&step.links[0].name, &step.links[0].payload),
            Self::Batch(item) => (&item.link.name, &item.link.payload),
        }
    }
}
