# Migrations

A migration is a unit with a stable `name`, an `up` and an optional `down`; a
module lists its migrations in apply order.

## Write a migration

```rust
use laterite_core::strata::*;
```

One import brings the `Migration` trait, `async_trait`, the schema and query
builders, `Db`, and the column helpers. `lat make:migration <description>`
writes a new file with it.

One migration per file under `src/migrations/`, named
`m<NNNN>_<description>.rs`, declaring `pub struct Migration` with a stable
`name`, an `up` and an optional `down`. `mod.rs` lists them in apply order:

```rust
laterite_core::migration_set! {
    module_id: "acme.blog",
    m0001_create_posts,
    m0002_create_comments,
}
```

Append at the end. Never reorder or rename a shipped entry: applied migrations
are tracked by `(module_id, name)`.

## Use the column helpers

```rust
use laterite_core::{bool_col, key_col};

Table::create()
    .table(Article::Table)
    .col(key_col(Article::Slug).not_null().unique_key())
    .col(bool_col(Article::Published).not_null().default(0));
```

Helper | Description
--- | ---
`key_col(name)` | A key column: any id, code, token or column named in an index or foreign key. Chain `.not_null()`, `.primary_key()`, `.unique_key()` as usual. Use `.text()` only for unindexed prose.
`bool_col(name)` | A boolean column. Bind and read it as a `bool` through the [query helpers](queries.md). Chain `.not_null()`, `.default(0)` as usual.

Ids are `bigint` auto-increment; an insert never sets one. Keep a migration to
one schema change.

## Roll back the last run

```console
$ lat migrate status
Run of 2026-12-20T09:14:02.118340Z
  acme.blog 0001_create_posts
  acme.shop 0001_create_orders
Run of 2026-12-23T07:30:41.551208Z
  acme.blog 0002_create_tags
  acme.shop 0002_create_refunds
Nothing is pending.

$ lat migrate rollback
Rolled back acme.shop 0002_create_refunds
Rolled back acme.blog 0002_create_tags
What was rolled back runs again at the next start.
```

Command | Does
--- | ---
`lat migrate status` | Lists the applied migrations by run, then the pending ones
`lat migrate rollback` | Reverses the last run, across every module it applied a migration of
`lat migrate rollback --step <N>` | Reverses the last `N` runs
`lat plugin rollback <id>` | Reverses one plugin's last migration

A run is the migrations one start of the application applied. A migration with no `down` stops the rollback.

## Move migrations to another module

```rust
use laterite_core::{AdoptHistory, MigrationSet};

pub fn migrations() -> MigrationSet {
    MigrationSet::new(
        "acme.blog",
        vec![
            Box::new(AdoptHistory::new(
                "0000_adopt_history",
                "acme",
                "acme.blog",
                &["0001_create_posts", "0002_create_comments"],
            )),
            Box::new(m0001_create_posts::Migration),
            Box::new(m0002_create_comments::Migration),
        ],
    )
}
```

Argument | Holds
--- | ---
`name` | The adopting migration's own name, first in the set.
`from` | The module id the migrations ran under.
`to` | This module's id.
`names` | The migrations to take over, by name.

A database that ran the named migrations under `from` records them under `to`
as well and runs none of them again; the record under `from` stays, for a
build from before the move. A database that never ran them runs them as new.

