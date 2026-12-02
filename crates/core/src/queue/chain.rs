//! Jobs in sequence: each runs once the one before it has succeeded.

use chrono::Utc;
use serde::{Deserialize, Serialize};

use super::{Job, Pushed, Queue};
use crate::error::{CoreError, CoreResult};

/// The name a chain's step is stored under.
pub(crate) const CHAIN: &str = "laterite.queue::chain";

/// One job inside a chain or a batch: its name, payload and queue.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Link {
    pub name: String,
    pub payload: serde_json::Value,
    pub queue: String,
}

/// What is stored for a chain: the links still to run, the first being the
/// one a worker runs now.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ChainStep {
    pub links: Vec<Link>,
    pub catch: Option<Link>,
}

/// Jobs to run one after another, built with [`Queue::chain`].
///
/// ```ignore
/// queue
///     .chain()
///     .then(&Import { file })
///     .then(&Index { file })
///     .catch(&TellOwner { file })
///     .dispatch()
///     .await?;
/// ```
#[must_use = "a chain does nothing until dispatched"]
pub struct Chain {
    queue: Queue,
    links: Vec<Link>,
    catch: Option<Link>,
    error: Option<CoreError>,
}

impl Chain {
    pub(crate) fn new(queue: Queue) -> Self {
        Self {
            queue,
            links: Vec::new(),
            catch: None,
            error: None,
        }
    }

    fn link<T: Job>(&mut self, job: &T) -> Option<Link> {
        match self.queue.link(job) {
            Ok(link) => Some(link),
            Err(e) => {
                self.error.get_or_insert(e);
                None
            }
        }
    }

    /// Adds `job` after those already added.
    pub fn then<T: Job>(mut self, job: &T) -> Self {
        if let Some(link) = self.link(job) {
            self.links.push(link);
        }
        self
    }

    /// Sets the job pushed when a link fails for good; the links after it
    /// never run.
    pub fn catch<T: Job>(mut self, job: &T) -> Self {
        self.catch = self.link(job);
        self
    }

    /// Pushes the first job. Inline, every job runs here in order.
    pub async fn dispatch(self) -> CoreResult<Pushed> {
        if let Some(e) = self.error {
            return Err(e);
        }
        let Some(first) = self.links.first() else {
            return Err(CoreError::Validation("a chain needs a job".to_string()));
        };
        if self.queue.mode() == super::Mode::Inline {
            for link in &self.links {
                if let Err(e) = self.queue.run_link(link).await {
                    if let Some(catch) = &self.catch {
                        self.queue.run_link(catch).await.ok();
                    }
                    return Err(CoreError::Internal(format!(
                        "job `{}` failed: {e}",
                        link.name
                    )));
                }
            }
            return Ok(Pushed::Ran);
        }
        let queue = first.queue.clone();
        let step = ChainStep {
            links: self.links,
            catch: self.catch,
        };
        self.queue.push_step(&queue, &step).await
    }
}

impl Queue {
    /// Starts a chain: jobs that run one after another, each once the one
    /// before it has succeeded.
    pub fn chain(&self) -> Chain {
        Chain::new(self.clone())
    }

    pub(crate) async fn push_step(&self, queue: &str, step: &ChainStep) -> CoreResult<Pushed> {
        let payload = serde_json::to_value(step)
            .map_err(|e| CoreError::Internal(format!("a chain cannot serialize: {e}")))?;
        self.push_raw(queue, CHAIN, &payload, Utc::now(), None)
            .await
    }
}
