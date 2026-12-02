//! What an administrator tells the workers: a queue paused or resumed, and
//! every worker asked to finish its job and leave.

use chrono::{DateTime, Utc};

use crate::error::CoreResult;
use crate::{parameters, Db};

const PAUSED: &str = "laterite.queue::control.paused";
const RESTART: &str = "laterite.queue::control.restart_at";

/// The queues no worker takes from, sorted.
pub async fn paused(db: &Db) -> CoreResult<Vec<String>> {
    Ok(parameters::get(db, PAUSED).await?.unwrap_or_default())
}

/// Stops workers taking from `queue`; jobs still land on it. `false` when it
/// was paused already.
pub async fn pause(db: &Db, queue: &str) -> CoreResult<bool> {
    let mut list = paused(db).await?;
    if list.iter().any(|q| q == queue) {
        return Ok(false);
    }
    list.push(queue.to_string());
    list.sort();
    parameters::set(db, PAUSED, &list).await?;
    Ok(true)
}

/// Lets workers take from `queue` again. `false` when it was not paused.
pub async fn resume(db: &Db, queue: &str) -> CoreResult<bool> {
    let mut list = paused(db).await?;
    let before = list.len();
    list.retain(|q| q != queue);
    if list.len() == before {
        return Ok(false);
    }
    parameters::set(db, PAUSED, &list).await?;
    Ok(true)
}

/// Asks every worker started with `queue work` to finish the job it holds
/// and exit, so a supervisor starts it again on the new code.
pub async fn restart(db: &Db) -> CoreResult<()> {
    parameters::set(db, RESTART, &super::time_text(Utc::now())).await
}

/// Whether a restart was asked for after `since`.
pub(crate) async fn restart_asked(db: &Db, since: DateTime<Utc>) -> CoreResult<bool> {
    let at: Option<String> = parameters::get(db, RESTART).await?;
    Ok(at
        .and_then(|t| DateTime::parse_from_rfc3339(&t).ok())
        .is_some_and(|t| t.with_timezone(&Utc) > since))
}
