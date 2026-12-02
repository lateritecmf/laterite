//! Jobs as a group: pushed together, counted as they finish, with a job to
//! push when all are done.

use chrono::Utc;
use sea_query::{Expr, Iden, Query};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use super::chain::Link;
use super::{time_text, Job, Queue};
use crate::error::{CoreError, CoreResult};
use crate::query::{bind_values, build, insert_returning_id, AnyRowExt};
use crate::Db;

/// The name a batch's job is stored under.
pub(crate) const BATCH: &str = "laterite.queue::batch";

#[derive(Iden, Clone, Copy)]
pub(crate) enum JobBatches {
    Table,
    Id,
    Name,
    Total,
    Pending,
    Failed,
    Options,
    CancelledAt,
    CreatedAt,
    FinishedAt,
}

/// What is stored for one job of a batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct BatchItem {
    pub batch: i64,
    pub link: Link,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Hooks {
    then: Option<Link>,
    catch: Option<Link>,
    finally: Option<Link>,
    allow_failures: bool,
}

/// How one job of a batch ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Settled {
    Done,
    Failed,
    Skipped,
}

/// Where a batch stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchStatus {
    /// The batch's id.
    pub id: i64,
    /// The name it was given, or empty.
    pub name: String,
    /// How many jobs it was pushed with.
    pub total: i64,
    /// How many have yet to finish.
    pub pending: i64,
    /// How many failed for good.
    pub failed: i64,
    /// UTC timestamp (RFC 3339 text) of the push.
    pub created_at: String,
    /// When it was cancelled, by a failure or by [`Queue::cancel_batch`].
    pub cancelled_at: Option<String>,
    /// When its last job finished.
    pub finished_at: Option<String>,
}

impl BatchStatus {
    /// How much of the batch has finished, from 0 to 100.
    pub fn progress(&self) -> u8 {
        if self.total <= 0 {
            return 100;
        }
        let done = (self.total - self.pending).clamp(0, self.total);
        u8::try_from(done * 100 / self.total).unwrap_or(100)
    }

    /// Whether every job has finished.
    pub fn finished(&self) -> bool {
        self.finished_at.is_some()
    }

    /// Whether the batch was cancelled; its waiting jobs are dropped as
    /// workers reach them.
    pub fn cancelled(&self) -> bool {
        self.cancelled_at.is_some()
    }
}

/// Jobs to push as a group, built with [`Queue::batch`].
///
/// ```ignore
/// let id = queue
///     .batch()
///     .name("Import orders")
///     .job(&ImportFile { file: 1 })
///     .job(&ImportFile { file: 2 })
///     .then(&TellOwner { ok: true })
///     .dispatch()
///     .await?;
/// let status = queue.find_batch(id).await?;
/// ```
#[must_use = "a batch does nothing until dispatched"]
pub struct Batch {
    queue: Queue,
    name: String,
    jobs: Vec<Link>,
    hooks: Hooks,
    error: Option<CoreError>,
}

impl Batch {
    fn link<T: Job>(&mut self, job: &T) -> Option<Link> {
        match self.queue.link(job) {
            Ok(link) => Some(link),
            Err(e) => {
                self.error.get_or_insert(e);
                None
            }
        }
    }

    /// Names the batch, for whoever looks at it later.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Adds `job` to the batch.
    pub fn job<T: Job>(mut self, job: &T) -> Self {
        if let Some(link) = self.link(job) {
            self.jobs.push(link);
        }
        self
    }

    /// Sets the job pushed once every job has succeeded.
    pub fn then<T: Job>(mut self, job: &T) -> Self {
        self.hooks.then = self.link(job);
        self
    }

    /// Sets the job pushed at the batch's first failure.
    pub fn catch<T: Job>(mut self, job: &T) -> Self {
        self.hooks.catch = self.link(job);
        self
    }

    /// Sets the job pushed once every job has finished, whatever became of
    /// them.
    pub fn finally<T: Job>(mut self, job: &T) -> Self {
        self.hooks.finally = self.link(job);
        self
    }

    /// Keeps the batch going when a job fails. Without it the first failure
    /// cancels the jobs still waiting.
    pub fn allow_failures(mut self) -> Self {
        self.hooks.allow_failures = true;
        self
    }

    /// Records the batch and pushes its jobs; returns the batch's id.
    /// Inline, every job runs here.
    pub async fn dispatch(self) -> CoreResult<i64> {
        if let Some(e) = self.error {
            return Err(e);
        }
        if self.jobs.is_empty() {
            return Err(CoreError::Validation("a batch needs a job".to_string()));
        }
        let db = self.queue.services().db.clone();
        let total = i64::try_from(self.jobs.len()).unwrap_or(i64::MAX);
        let hooks = serde_json::to_string(&self.hooks)
            .map_err(|e| CoreError::Internal(format!("a batch cannot serialize: {e}")))?;
        let stmt = Query::insert()
            .into_table(JobBatches::Table)
            .columns([
                JobBatches::Name,
                JobBatches::Total,
                JobBatches::Pending,
                JobBatches::Failed,
                JobBatches::Options,
                JobBatches::CreatedAt,
            ])
            .values_panic([
                self.name.clone().into(),
                total.into(),
                total.into(),
                0i64.into(),
                hooks.into(),
                time_text(Utc::now()).into(),
            ])
            .to_owned();
        let id = insert_returning_id(&db, stmt, JobBatches::Id).await?;
        let inline = self.queue.mode() == super::Mode::Inline;
        for link in self.jobs {
            if inline {
                if is_cancelled(&db, id).await? {
                    settle(&self.queue, id, Settled::Skipped).await?;
                    continue;
                }
                let how = match self.queue.run_link(&link).await {
                    Ok(()) => Settled::Done,
                    Err(_) => Settled::Failed,
                };
                settle(&self.queue, id, how).await?;
            } else {
                let item = BatchItem { batch: id, link };
                let payload = serde_json::to_value(&item)
                    .map_err(|e| CoreError::Internal(format!("a batch cannot serialize: {e}")))?;
                self.queue
                    .push_raw(&item.link.queue, BATCH, &payload, Utc::now(), None)
                    .await?;
            }
        }
        Ok(id)
    }
}

async fn row(db: &Db, id: i64) -> CoreResult<Option<(BatchStatus, Hooks)>> {
    let (sql, values) = build(
        db.backend,
        Query::select()
            .columns([
                JobBatches::Id,
                JobBatches::Name,
                JobBatches::Total,
                JobBatches::Pending,
                JobBatches::Failed,
                JobBatches::Options,
                JobBatches::CancelledAt,
                JobBatches::CreatedAt,
                JobBatches::FinishedAt,
            ])
            .from(JobBatches::Table)
            .and_where(Expr::col(JobBatches::Id).eq(id))
            .to_owned(),
    );
    let Some(r) = bind_values(sqlx::query(&sql), values)
        .fetch_optional(&db.pool)
        .await?
    else {
        return Ok(None);
    };
    let hooks = serde_json::from_str(&r.get_text("options")?).unwrap_or_default();
    Ok(Some((
        BatchStatus {
            id: r.try_get("id")?,
            name: r.get_text("name")?,
            total: r.try_get("total")?,
            pending: r.try_get("pending")?,
            failed: r.try_get("failed")?,
            created_at: r.get_text("created_at")?,
            cancelled_at: r.get_text_opt("cancelled_at")?,
            finished_at: r.get_text_opt("finished_at")?,
        },
        hooks,
    )))
}

/// Whether the batch was cancelled, or is gone.
pub(crate) async fn is_cancelled(db: &Db, id: i64) -> CoreResult<bool> {
    Ok(row(db, id)
        .await?
        .is_none_or(|(status, _)| status.cancelled()))
}

async fn stamp(db: &Db, id: i64, column: JobBatches) -> CoreResult<bool> {
    let (sql, values) = build(
        db.backend,
        Query::update()
            .table(JobBatches::Table)
            .value(column, time_text(Utc::now()))
            .and_where(Expr::col(JobBatches::Id).eq(id))
            .and_where(Expr::col(column).is_null())
            .to_owned(),
    );
    let done = bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?
        .rows_affected();
    Ok(done == 1)
}

/// Counts one job of a batch as finished and pushes what the batch asked
/// for at that point.
pub(crate) async fn settle(queue: &Queue, id: i64, how: Settled) -> CoreResult<()> {
    let db = &queue.services().db;
    let (sql, values) = {
        let mut stmt = Query::update();
        stmt.table(JobBatches::Table)
            .value(JobBatches::Pending, Expr::col(JobBatches::Pending).sub(1))
            .and_where(Expr::col(JobBatches::Id).eq(id));
        if how == Settled::Failed {
            stmt.value(JobBatches::Failed, Expr::col(JobBatches::Failed).add(1));
        }
        build(db.backend, stmt)
    };
    bind_values(sqlx::query(&sql), values)
        .execute(&db.pool)
        .await?;
    let Some((status, hooks)) = row(db, id).await? else {
        return Ok(());
    };
    if how == Settled::Failed {
        if !hooks.allow_failures {
            stamp(db, id, JobBatches::CancelledAt).await?;
        }
        if status.failed == 1 {
            if let Some(catch) = &hooks.catch {
                queue.push_link(catch).await?;
            }
        }
    }
    if status.pending <= 0 && stamp(db, id, JobBatches::FinishedAt).await? {
        if status.failed == 0 && !status.cancelled() {
            if let Some(then) = &hooks.then {
                queue.push_link(then).await?;
            }
        }
        if let Some(finally) = &hooks.finally {
            queue.push_link(finally).await?;
        }
    }
    Ok(())
}

impl Queue {
    /// Starts a batch: jobs pushed as a group and counted as they finish.
    pub fn batch(&self) -> Batch {
        Batch {
            queue: self.clone(),
            name: String::new(),
            jobs: Vec::new(),
            hooks: Hooks::default(),
            error: None,
        }
    }

    /// Where the batch stands, or `None` when no batch has the id.
    pub async fn find_batch(&self, id: i64) -> CoreResult<Option<BatchStatus>> {
        Ok(row(&self.services().db, id)
            .await?
            .map(|(status, _)| status))
    }

    /// Cancels a batch: its waiting jobs are dropped as workers reach them.
    /// `false` when it was cancelled already or does not exist.
    pub async fn cancel_batch(&self, id: i64) -> CoreResult<bool> {
        stamp(&self.services().db, id, JobBatches::CancelledAt).await
    }
}
