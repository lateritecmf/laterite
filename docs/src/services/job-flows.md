# Chains, Batches and Job Rules

Jobs that run in sequence or as a group, and the rules one runs under.

```rust
queue
    .chain()
    .then(&Import { file })
    .then(&Index { file })
    .catch(&TellOwner { file })
    .dispatch()
    .await?;
```

Method | Description
--- | ---
`then(&job)` | Adds a job; it is pushed once the one before it succeeds.
`catch(&job)` | The job pushed when a link fails for good. The links after it do not run.
`dispatch()` | Pushes the first job.

## Push a batch

```rust
let id = queue
    .batch()
    .name("Import orders")
    .job(&ImportFile { file: 1 })
    .job(&ImportFile { file: 2 })
    .then(&TellOwner { ok: true })
    .catch(&TellOwner { ok: false })
    .finally(&Cleanup)
    .dispatch()
    .await?;

let status = queue.find_batch(id).await?.expect("just pushed");
println!("{}% of {}", status.progress(), status.total);
queue.cancel_batch(id).await?;
```

Method | Description
--- | ---
`name(text)` | A label for the batch.
`job(&job)` | Adds a job.
`then(&job)` | Pushed once every job has succeeded.
`catch(&job)` | Pushed at the first failure.
`finally(&job)` | Pushed once every job has finished.
`allow_failures()` | A failure leaves the waiting jobs in place. Unset, the first failure cancels them.
`dispatch()` | Pushes the jobs and returns the batch's id.

`BatchStatus` | Holds
--- | ---
`total`, `pending`, `failed` | The counts.
`progress()` | `0` to `100`.
`finished()`, `cancelled()` | Where the batch stands.
`created_at`, `finished_at`, `cancelled_at` | UTC timestamps.

## Set a job's rules

```rust
use laterite_core::queue::Middleware;

#[async_trait]
impl Job for SyncAccount {
    const NAME: &'static str = "acme.crm::sync_account";

    fn middleware(&self) -> Vec<Middleware> {
        vec![
            Middleware::without_overlapping(format!("account:{}", self.account))
                .release_after(Duration::from_secs(30)),
            Middleware::rate_limited("acme-api", 60, Duration::from_secs(60)),
            Middleware::throttles_exceptions("acme-api", 3, Duration::from_secs(600))
                .backoff(Duration::from_secs(120)),
        ]
    }

    async fn run(&self, cx: &JobCx) -> Result<(), JobError> {
        Ok(())
    }
}
```

Rule | Description
--- | ---
`without_overlapping(key)` | One job at a time for `key`.
`.release_after(duration)` | How long a job waits when the key is taken. Default: no wait.
`.dont_release()` | A job that finds the key taken is dropped.
`.expire_after(duration)` | When a taken key counts as free. Default: one hour.
`rate_limited(key, allow, every)` | At most `allow` jobs for `key` in each period; the rest wait for the next.
`throttles_exceptions(key, max, decay)` | After `max` failures within `decay`, jobs for `key` wait.
`.backoff(duration)` | How long they wait. Default: five minutes.

A job held back by a rule keeps its attempt.

## Encrypt a payload

```rust
#[async_trait]
impl Job for ChargeCard {
    const NAME: &'static str = "acme.shop::charge_card";

    fn encrypted(&self) -> bool {
        true
    }

    async fn run(&self, cx: &JobCx) -> Result<(), JobError> {
        Ok(())
    }
}
```

The payload is stored encrypted under the application's key. See [Encryption and Signing](crypt.md).

## Push a job from a listener

```rust
use laterite_core::queue;

fn register(&self, registry: &mut Registry) {
    registry.add_job::<SendReceipt>();
    registry.listen::<OrderPaid>(queue::listener(|paid: &OrderPaid| SendReceipt {
        order: paid.id,
    }));
}
```

## Push several jobs

```rust
queue.push_many(&[Resize { id: 1 }, Resize { id: 2 }]).await?;
```

## Pause a queue

```rust
queue.pause("mail").await?;
queue.resume("mail").await?;
let paused = queue.paused().await?;
```

**Settings → Jobs** has **Pause** and **Resume** on each queue. Jobs pushed to a paused queue wait on it.
