# Scheduler

An entry names a cron expression and what to do; the application evaluates every entry each minute, in the entry's timezone, on one process of the deployment.

```rust
use laterite_core::schedule::{Overlap, ScheduleEntry, ScheduleRegistry};

fn register(&self, registry: &mut Registry) {
    registry.add_schedule(
        ScheduleEntry::new("acme.blog::digest", "0 7 * * *")
            .timezone("Europe/Berlin")
            .description("Send the daily digest.")
            .job(SendDigest { user_id: 0 }),
    );
    registry.add_schedule(
        ScheduleEntry::every_minutes("acme.blog::sweep", 5)
            .run(|cx| async move { sweep(cx.db()).await }),
    );
}
```

## Pick the expression

Constructor | Expression
--- | ---
`ScheduleEntry::new(name, expression)` | Five fields (`0 7 * * *`), six with seconds, or `@hourly`, `@daily`, `@weekly`, `@monthly`, `@yearly`.
`ScheduleEntry::every_minutes(name, n)` | `*/n * * * *`
`ScheduleEntry::hourly(name)` | `0 * * * *`
`ScheduleEntry::daily_at(name, "07:30")` | `30 7 * * *`
`ScheduleEntry::daily(name)` | `0 0 * * *`
`ScheduleEntry::twice_daily(name, 1, 13)` | `0 1,13 * * *`
`ScheduleEntry::weekly(name)` | `0 0 * * 0`
`ScheduleEntry::monthly(name)` | `0 0 1 * *`
`ScheduleEntry::hourly_at(name, 15)` | `15 * * * *`
`ScheduleEntry::every_hours(name, 6)` | `0 */6 * * *`
`ScheduleEntry::weekly_on(name, 1, "08:00")` | `0 8 * * 1` (Sunday is `0`)
`ScheduleEntry::monthly_on(name, 15, "06:05")` | `5 6 15 * *`
`ScheduleEntry::quarterly(name)` | `0 0 1 1,4,7,10 *`
`ScheduleEntry::yearly(name)` | `0 0 1 1 *`

## Set what an entry does

Method | Default | Meaning
--- | --- | ---
`.run(\|cx\| async { .. })` | | Runs the closure when due; `cx` gives `db()`, `events()`, `cache()`, `parameters()`, `queue()`.
`.job(job)` | | Pushes the job when due.
`.command("pdf check")` | | Runs one of the application's commands, as `lat pdf check` does; an error exit fails the run with what it printed.
`.exec("pg_dump", &["acme"])` | | Runs a program; an error exit fails the run with what it printed.
`.weekdays()`, `.weekends()` | Every day | Keeps the entry to Monday through Friday, or to Saturday and Sunday.
`.days(&[1, 3, 5])` | Every day | Keeps the entry to these days of the week; Sunday is `0`.
`.between("09:00", "17:00")` | | Keeps the entry inside a stretch of the day, read in its timezone; an end before the start runs over midnight.
`.unless_between("22:00", "06:00")` | | Keeps the entry out of a stretch of the day.
`.environments(&["production"])` | Every one | Keeps the entry to these values of `APP_ENV`.
`.when(\|cx\| async { .. })` | | A test answering `bool`; on `false` the due minute is let go and the status is `skipped`. Several must all pass.
`.before(\|cx\| async { .. })` | | Runs right before the entry; its error fails the run.
`.after(\|cx, outcome\| async { .. })` | | Runs once the entry finished, with `Ok(())` or the error's text: mail a failure, call a monitor.
`.timezone("Asia/Colombo")` | `UTC` | The timezone the expression is read in.
`.description("..")` | | A line for the Scheduled tasks screen.
`.overlap(Overlap::Allow)` | `Overlap::Skip` | Whether a due entry runs while its last run is still going.
`.one_server(false)` | `true` | Whether one process of the deployment runs it per minute, or every process does.

An entry with a bad expression or timezone, without `.run` or `.job`, or with a name already taken is refused when the application boots.

## Configure the ticker

```toml
# config/default.toml
[schedule]
mode = "ticker"           # ticker | external | off
```

Key | Description
--- | ---
`schedule.mode` | `ticker` evaluates the entries in the application process; `external` leaves it to `schedule run`; `off` evaluates nothing.

## Run the ticker apart

```bash
lat schedule run                     # cargo run -- schedule run
lat schedule run --once              # this minute's entries, then exit
acme schedule run                    # the built binary
```

```cron
* * * * * cd /srv/acme && ./acme schedule run --once
```

`Bootstrap::run` reads the process's arguments: `serve` (the default), `queue work` or `schedule run`.

## Read the last runs

```bash
lat schedule list
```

```rust
for entry in ctx.schedule().list().await? {
    println!("{} next {:?} last {:?}", entry.name, entry.next_run_at, entry.last_status);
}
ctx.schedule().run_now("acme.blog::digest").await?;
```

Field | Holds
--- | ---
`name`, `expression`, `timezone`, `description` | The entry as declared.
`next_run_at` | The next due minute, UTC.
`last_started_at`, `last_finished_at` | The last run's bounds, UTC.
`last_status` | `never`, `running`, `ok`, `failed` or `skipped`.
`last_error` | The last run's error, when it failed.

`run_now(name)` runs an entry outside its expression, under the same locks; `false` when it was skipped.

## Grant the Scheduled tasks screen

```yaml
# a role's permissions
- backend.manage_schedule
```

Permission | Grants
--- | ---
`backend.manage_schedule` | **Settings → System → Scheduled Tasks**: every entry with its expression, timezone, next and last run, status and error, and Run now.

## Entries the framework registers

Entry | Expression | Does
--- | --- | ---
`laterite.auth::purge` | `0 * * * *` | Removes expired sessions and stay-signed-in credentials.
