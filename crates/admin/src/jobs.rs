//! The Jobs screen: how many jobs wait on each queue, Pause and Resume for a
//! queue, the failed list with each job's payload and error, and Retry and
//! Forget for one or all.

use askama::Template;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Extension;
use laterite_auth::AuthenticatedUser;
use laterite_core::queue::FailedJob;

use crate::session::{FlashLevel, SessionHandle};
use crate::{render, render_error, AdminState, Shell};

/// The permission the screen and its actions require.
pub const PERMISSION: &str = "backend.manage_jobs";

/// One queue as the screen shows it.
struct QueueView {
    name: String,
    pending: u64,
    reserved: u64,
    paused: bool,
}

struct FailedView {
    id: i64,
    failed_at: String,
    queue: String,
    name: String,
    error: String,
    payload: String,
}

#[derive(Template)]
#[template(path = "jobs.html")]
struct JobsTemplate {
    shell: Shell,
    base: String,
    driver: &'static str,
    mode: String,
    queues: Vec<QueueView>,
    failed: Vec<FailedView>,
}

fn view(shell: &Shell, job: FailedJob) -> FailedView {
    FailedView {
        id: job.id,
        failed_at: shell.datetime(&job.failed_at),
        queue: job.queue,
        name: job.name,
        error: job.error,
        payload: serde_json::to_string_pretty(&job.payload).unwrap_or_default(),
    }
}

pub(crate) async fn index(
    State(state): State<AdminState>,
    Extension(shell): Extension<Shell>,
) -> Response {
    let (counts, failed) = match (state.queue.counts().await, state.queue.failed().await) {
        (Ok(counts), Ok(failed)) => (counts, failed),
        (Err(e), _) | (_, Err(e)) => {
            tracing::error!(error = %e, "jobs screen could not read the queue");
            return render_error();
        }
    };
    let paused = state.queue.paused().await.unwrap_or_default();
    let mut queues: Vec<QueueView> = counts
        .into_iter()
        .map(|c| QueueView {
            paused: paused.contains(&c.queue),
            name: c.queue,
            pending: c.pending,
            reserved: c.reserved,
        })
        .collect();
    // A configured or paused queue shows while it is empty, so it can be
    // paused or resumed.
    let configured = state.queue.queues().iter().map(|q| (q.clone(), false));
    for (name, is_paused) in paused.iter().map(|q| (q.clone(), true)).chain(configured) {
        if !queues.iter().any(|q| q.name == name) {
            queues.push(QueueView {
                name,
                pending: 0,
                reserved: 0,
                paused: is_paused,
            });
        }
    }
    render(JobsTemplate {
        base: format!("{}/jobs", state.admin_path),
        driver: state.queue.driver_name(),
        mode: format!("{:?}", state.queue.mode()).to_lowercase(),
        queues,
        failed: failed.into_iter().map(|job| view(&shell, job)).collect(),
        shell,
    })
}

async fn act(
    state: &AdminState,
    session: &SessionHandle,
    user: &AuthenticatedUser,
    id: Option<i64>,
    retry: bool,
) -> Response {
    let back = format!("{}/jobs", state.admin_path);
    let outcome = if retry {
        state.queue.retry(id).await
    } else {
        state.queue.forget(id).await
    };
    match outcome {
        Ok(n) => {
            let target = id.map(|id| id.to_string());
            crate::audit::record(
                state,
                user,
                if retry {
                    "backend.job.retry"
                } else {
                    "backend.job.forget"
                },
                Some("job"),
                target.as_deref(),
                None,
                Some(&format!("{n} job(s)")),
            )
            .await;
            let message = if retry {
                laterite_core::tn!(
                    "{n} job is back on its queue.",
                    "{n} jobs are back on their queues.",
                    n = n
                )
            } else {
                laterite_core::tn!(
                    "{n} failed job was dropped.",
                    "{n} failed jobs were dropped.",
                    n = n
                )
            };
            session.push_flash(FlashLevel::Success, message);
            Redirect::to(&back).into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "job action failed");
            session.push_flash(
                FlashLevel::Error,
                laterite_core::t!("The queue could not be changed."),
            );
            Redirect::to(&back).into_response()
        }
    }
}

pub(crate) async fn retry(
    State(state): State<AdminState>,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<i64>,
) -> Response {
    act(&state, &session, &user, Some(id), true).await
}

pub(crate) async fn forget(
    State(state): State<AdminState>,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<i64>,
) -> Response {
    act(&state, &session, &user, Some(id), false).await
}

pub(crate) async fn retry_all(
    State(state): State<AdminState>,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
) -> Response {
    act(&state, &session, &user, None, true).await
}

pub(crate) async fn forget_all(
    State(state): State<AdminState>,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
) -> Response {
    act(&state, &session, &user, None, false).await
}

/// The pause form: which queue, and whether to pause (`1`) or resume (`0`).
#[derive(serde::Deserialize)]
pub(crate) struct PauseForm {
    queue: String,
    pause: i32,
}

/// Pauses or resumes one queue and returns to the screen.
pub(crate) async fn pause(
    State(state): State<AdminState>,
    Extension(session): Extension<SessionHandle>,
    Extension(user): Extension<AuthenticatedUser>,
    axum::Form(form): axum::Form<PauseForm>,
) -> Response {
    let back = format!("{}/jobs", state.admin_path);
    let pausing = form.pause != 0;
    let outcome = if pausing {
        state.queue.pause(&form.queue).await
    } else {
        state.queue.resume(&form.queue).await
    };
    match outcome {
        Ok(_) => {
            crate::audit::record(
                &state,
                &user,
                if pausing {
                    "backend.queue.pause"
                } else {
                    "backend.queue.resume"
                },
                Some("queue"),
                Some(form.queue.as_str()),
                None,
                None,
            )
            .await;
            let message = if pausing {
                laterite_core::t!("The queue is paused: its jobs wait until it is resumed.")
            } else {
                laterite_core::t!("The queue is resumed.")
            };
            session.push_flash(FlashLevel::Success, message);
        }
        Err(e) => {
            tracing::error!(error = %e, "queue could not be paused or resumed");
            session.push_flash(
                FlashLevel::Error,
                laterite_core::t!("The queue could not be changed."),
            );
        }
    }
    Redirect::to(&back).into_response()
}
