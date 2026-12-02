//! Jobs in sequence and in groups, the rules a job runs under, the worker's
//! limits, a paused queue, and a payload stored encrypted. Runs on the
//! database matrix. Imports only the public API.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use laterite_core::cache::CacheModule;
use laterite_core::parameters::{self, Parameters, ParametersModule};
use laterite_core::queue::{
    control, DatabaseQueue, Job, JobCx, JobError, JobReg, Middleware, Mode, Options, Pushed, Queue,
    QueueModule, QueueRegistry, Services, WorkOptions,
};
use laterite_core::{Cache, Crypt, Db, Events, Module, Registry};
use serde::{Deserialize, Serialize};

const LOG: &str = "acme.test::log.lines";

/// Writes its text to the log, or fails for good.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Note {
    text: String,
    #[serde(default)]
    fail: bool,
    /// Which rules it runs under: `drop`, `rate`, `throttle`, or none.
    #[serde(default)]
    rule: String,
    #[serde(default)]
    secret: bool,
}

#[async_trait]
impl Job for Note {
    const NAME: &'static str = "acme.test::note";
    async fn run(&self, cx: &JobCx) -> Result<(), JobError> {
        if self.fail {
            return Err(JobError::fail(format!("{} broke", self.text)));
        }
        let seen: Option<String> = parameters::get(cx.db(), LOG).await?;
        let mut lines = seen.unwrap_or_default();
        if !lines.is_empty() {
            lines.push(',');
        }
        lines.push_str(&self.text);
        parameters::set(cx.db(), LOG, &lines).await?;
        Ok(())
    }
    fn middleware(&self) -> Vec<Middleware> {
        match self.rule.as_str() {
            "drop" => vec![Middleware::without_overlapping("acme").dont_release()],
            "rate" => vec![Middleware::rate_limited(
                "acme",
                1,
                Duration::from_secs(3600),
            )],
            "throttle" => vec![Middleware::throttles_exceptions(
                "acme",
                1,
                Duration::from_secs(3600),
            )],
            _ => Vec::new(),
        }
    }
    fn encrypted(&self) -> bool {
        self.secret
    }
}

fn note(text: &str) -> Note {
    Note {
        text: text.into(),
        ..Default::default()
    }
}

fn broken(text: &str) -> Note {
    Note {
        fail: true,
        ..note(text)
    }
}

fn ruled(text: &str, rule: &str) -> Note {
    Note {
        rule: rule.into(),
        ..note(text)
    }
}

async fn test_db() -> (Db, laterite_core::testing::TestGuard) {
    laterite_core::testing::connect_test(&[
        QueueModule.migrations(),
        CacheModule.migrations(),
        ParametersModule.migrations(),
    ])
    .await
}

fn queue_in(db: &Db, mode: Mode) -> (Queue, Cache) {
    queue_over(db, mode, Events::new(db.clone()))
}

fn queue_over(db: &Db, mode: Mode, events: Events) -> (Queue, Cache) {
    let mut registry = Registry::new();
    registry.set_owner(laterite_core::ModuleId::new("acme.test"));
    registry.add_job::<Note>();
    let cache = Cache::local();
    let queue = Queue::new(
        DatabaseQueue::new(db.clone()),
        registry.take::<JobReg>(),
        Services {
            db: db.clone(),
            events,
            cache: cache.clone(),
            parameters: Parameters::new(db.clone()),
        },
        Options {
            mode,
            queues: vec!["default".into()],
            retry_after: Duration::from_secs(90),
            poll: Duration::from_millis(50),
            workers: 1,
        },
    );
    (queue, cache)
}

fn queue(db: &Db) -> Queue {
    queue_in(db, Mode::Worker).0
}

fn stop() -> tokio::sync::watch::Receiver<bool> {
    let (tx, rx) = tokio::sync::watch::channel(false);
    std::mem::forget(tx);
    rx
}

async fn drain(queue: &Queue) -> usize {
    queue
        .work(WorkOptions::default().stop_when_empty(true), stop())
        .await
        .unwrap()
}

async fn log(db: &Db) -> String {
    parameters::get::<String>(db, LOG)
        .await
        .unwrap()
        .unwrap_or_default()
}

async fn waiting(queue: &Queue) -> u64 {
    queue
        .counts()
        .await
        .unwrap()
        .iter()
        .map(|c| c.pending)
        .sum()
}

#[tokio::test]
async fn a_chain_runs_in_order_and_stops_at_a_failure() {
    let (db, _guard) = test_db().await;
    let queue = queue(&db);
    queue
        .chain()
        .then(&note("one"))
        .then(&note("two"))
        .then(&note("three"))
        .dispatch()
        .await
        .unwrap();
    // One job waits at a time: the next is pushed as its predecessor ends.
    assert_eq!(waiting(&queue).await, 1);
    assert_eq!(drain(&queue).await, 3);
    assert_eq!(log(&db).await, "one,two,three");

    queue
        .chain()
        .then(&note("four"))
        .then(&broken("five"))
        .then(&note("six"))
        .catch(&note("caught"))
        .dispatch()
        .await
        .unwrap();
    drain(&queue).await;
    assert_eq!(log(&db).await, "one,two,three,four,caught");
    assert_eq!(queue.failed().await.unwrap().len(), 1);
    assert!(queue.chain().dispatch().await.is_err(), "an empty chain");
}

#[tokio::test]
async fn a_batch_counts_its_jobs_and_pushes_what_follows() {
    let (db, _guard) = test_db().await;
    let queue = queue(&db);
    let id = queue
        .batch()
        .name("Letters")
        .job(&note("a"))
        .job(&note("b"))
        .then(&note("then"))
        .finally(&note("finally"))
        .dispatch()
        .await
        .unwrap();
    let before = queue.find_batch(id).await.unwrap().unwrap();
    assert_eq!((before.total, before.pending, before.progress()), (2, 2, 0));
    assert!(!before.finished());
    drain(&queue).await;
    let after = queue.find_batch(id).await.unwrap().unwrap();
    assert_eq!((after.pending, after.failed, after.progress()), (0, 0, 100));
    assert!(after.finished() && !after.cancelled());
    assert_eq!(log(&db).await, "a,b,then,finally");
    assert!(queue.find_batch(id + 100).await.unwrap().is_none());
}

#[tokio::test]
async fn a_failure_cancels_a_batch_unless_it_allows_failures() {
    let (db, _guard) = test_db().await;
    let queue = queue(&db);
    let id = queue
        .batch()
        .job(&broken("a"))
        .job(&note("b"))
        .then(&note("then"))
        .catch(&note("catch"))
        .finally(&note("finally"))
        .dispatch()
        .await
        .unwrap();
    drain(&queue).await;
    let status = queue.find_batch(id).await.unwrap().unwrap();
    assert!(status.cancelled() && status.finished());
    assert_eq!((status.failed, status.pending), (1, 0));
    // `b` was dropped, `then` never pushed.
    assert_eq!(log(&db).await, "catch,finally");

    let id = queue
        .batch()
        .job(&broken("c"))
        .job(&note("d"))
        .allow_failures()
        .dispatch()
        .await
        .unwrap();
    drain(&queue).await;
    let status = queue.find_batch(id).await.unwrap().unwrap();
    assert!(!status.cancelled() && status.finished());
    assert_eq!(log(&db).await, "catch,finally,d");

    // Cancelled by hand before a worker reaches it.
    let id = queue.batch().job(&note("e")).dispatch().await.unwrap();
    assert!(queue.cancel_batch(id).await.unwrap());
    assert!(!queue.cancel_batch(id).await.unwrap());
    drain(&queue).await;
    assert_eq!(log(&db).await, "catch,finally,d");
    assert!(queue.find_batch(id).await.unwrap().unwrap().finished());
}

#[tokio::test]
async fn inline_mode_runs_a_chain_and_a_batch_at_once() {
    let (db, _guard) = test_db().await;
    let (queue, _) = queue_in(&db, Mode::Inline);
    let ran = queue
        .chain()
        .then(&note("one"))
        .then(&note("two"))
        .dispatch()
        .await
        .unwrap();
    assert_eq!(ran, Pushed::Ran);
    let id = queue
        .batch()
        .job(&note("a"))
        .then(&note("then"))
        .dispatch()
        .await
        .unwrap();
    assert!(queue.find_batch(id).await.unwrap().unwrap().finished());
    assert_eq!(log(&db).await, "one,two,a,then");
}

#[tokio::test]
async fn rules_hold_a_job_back_or_drop_it() {
    let (db, _guard) = test_db().await;
    let (queue, cache) = queue_in(&db, Mode::Worker);

    // The key is taken: a job told not to wait is dropped.
    let held = cache
        .lock("queue.overlap:acme", Duration::from_secs(60))
        .await
        .unwrap()
        .expect("free");
    queue.push(&ruled("overlapped", "drop")).await.unwrap();
    assert_eq!(drain(&queue).await, 1);
    assert_eq!(log(&db).await, "");
    held.release().await.unwrap();
    queue.push(&ruled("alone", "drop")).await.unwrap();
    drain(&queue).await;
    assert_eq!(log(&db).await, "alone");

    // One an hour: the second waits for the next period.
    queue
        .push_many(&[ruled("first", "rate"), ruled("second", "rate")])
        .await
        .unwrap();
    drain(&queue).await;
    assert_eq!(log(&db).await, "alone,first");
    assert_eq!(waiting(&queue).await, 1);
    queue.clear(None).await.unwrap();

    // One failure lets no more through until it decays.
    let failing = Note {
        fail: true,
        ..ruled("down", "throttle")
    };
    queue.push(&failing).await.unwrap();
    drain(&queue).await;
    queue.push(&ruled("after", "throttle")).await.unwrap();
    drain(&queue).await;
    assert_eq!(log(&db).await, "alone,first");
    assert_eq!(waiting(&queue).await, 1);
}

#[tokio::test]
async fn a_worker_keeps_its_limits_and_leaves_a_paused_queue() {
    let (db, _guard) = test_db().await;
    let queue = queue(&db);
    queue
        .push_many(&[note("a"), note("b"), note("c")])
        .await
        .unwrap();
    let done = queue
        .work(WorkOptions::default().max_jobs(2), stop())
        .await
        .unwrap();
    assert_eq!(done, 2);
    let done = queue
        .work(WorkOptions::default().max_time(Duration::ZERO), stop())
        .await
        .unwrap();
    assert_eq!(done, 0);

    assert!(queue.pause("default").await.unwrap());
    assert!(!queue.pause("default").await.unwrap());
    assert_eq!(queue.paused().await.unwrap(), ["default"]);
    assert_eq!(drain(&queue).await, 0);
    assert_eq!(waiting(&queue).await, 1);
    assert!(queue.resume("default").await.unwrap());
    assert_eq!(drain(&queue).await, 1);

    // A restart asked for while a worker runs sends it home.
    queue.push(&note("d")).await.unwrap();
    queue.pause("default").await.unwrap();
    let worker = {
        let queue = queue.clone();
        tokio::spawn(async move {
            queue
                .work(WorkOptions::default().heed_restart(true), stop())
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    control::restart(&db).await.unwrap();
    let left = tokio::time::timeout(Duration::from_secs(5), worker).await;
    assert_eq!(left.expect("the worker left").unwrap().unwrap(), 0);
}

#[tokio::test]
async fn old_failed_jobs_are_pruned() {
    let (db, _guard) = test_db().await;
    let queue = queue(&db);
    queue.push(&broken("x")).await.unwrap();
    drain(&queue).await;
    assert_eq!(
        queue.prune_failed(Duration::from_secs(3600)).await.unwrap(),
        0
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(queue.prune_failed(Duration::ZERO).await.unwrap(), 1);
    assert!(queue.failed().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_encrypted_job_is_unreadable_where_it_waits() {
    let (db, _guard) = test_db().await;
    let queue = queue(&db);
    let secret = Note {
        secret: true,
        ..note("hunter2")
    };
    assert!(queue.push(&secret).await.is_err(), "no key yet");
    queue.set_crypt(Arc::new(Crypt::ephemeral()));
    queue.push(&secret).await.unwrap();
    queue
        .chain()
        .then(&secret)
        .then(&note("plain"))
        .dispatch()
        .await
        .unwrap();
    let stored: Vec<String> = sqlx::query_scalar("SELECT payload FROM jobs")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    assert_eq!(stored.len(), 2);
    assert!(stored.iter().all(|p| p.contains("$sealed")));
    assert!(stored.iter().all(|p| !p.contains("hunter2")), "{stored:?}");
    drain(&queue).await;
    assert_eq!(log(&db).await, "hunter2,hunter2,plain");
}

#[derive(Serialize, Deserialize)]
struct Paid {
    order: i64,
}

impl laterite_core::Event for Paid {
    const NAME: &'static str = "acme.test.paid";
}

#[tokio::test]
async fn a_listener_leaves_its_work_to_a_job() {
    let (db, _guard) = test_db().await;
    let events = Events::builder(db.clone())
        .listen::<Paid>(laterite_core::queue::listener(|paid: &Paid| {
            note(&format!("receipt {}", paid.order))
        }))
        .build()
        .unwrap();
    let (queue, _) = queue_over(&db, Mode::Worker, events.clone());
    events.emit(&Paid { order: 7 }).await;
    assert_eq!(
        log(&db).await,
        "",
        "nothing ran where the event was announced"
    );
    assert_eq!(drain(&queue).await, 1);
    assert_eq!(log(&db).await, "receipt 7");
}
