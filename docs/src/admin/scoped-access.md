# Scoped Access

A role given to a person with a limit reaches only the records within it.

## Register a kind of scope

```rust
use laterite_core::access::{ScopeKind, ScopeKindReg};

struct Region;

impl ScopeKind for Region {
    fn code(&self) -> &str {
        "acme.region"
    }
    fn label(&self) -> Text {
        t!("Region")
    }
    fn option_source(&self) -> Option<&str> {
        Some("acme.regions")
    }
}

registry.add(ScopeKindReg::new(Arc::new(Region)));
```

Method | Default | Gives
--- | --- | ---
`code` | required | The kind's code, a dotted `vendor.name`.
`label` | required | The name on the Limits screen.
`option_source` | none | The picker source a limit's values are chosen from. Without one they are typed.
`members` | the values themselves | The values a limit admits.

## Admit everything under a value

```rust
fn members(&self, _backend: DbBackend, values: &[String]) -> Members {
    let mut select = Query::select();
    select
        .expr_as(Expr::col(Alias::new("region_id")), Alias::new("value"))
        .from(Alias::new("region_ancestors"))
        .and_where(Expr::col(Alias::new("ancestor_id")).is_in(values.to_vec()));
    Members::Query(Box::new(select))
}
```

Return | Admits
--- | ---
`Members::List(values)` | Those values.
`Members::Query(select)` | Every value the select returns in its one column, named `value`.

## Say which column carries it

```rust
use laterite_core::access::ScopedEntityReg;

registry.add(ScopedEntityReg::new("orders", "acme.region", "region_id"));
registry.add(
    ScopedEntityReg::new("shipments", "acme.region", "region_id")
        .permission("acme.shipments.manage"),
);
```

Part | Gives
--- | ---
`entity` | The table.
`kind` | The kind's code.
`column` | The column holding the record's value.
`.permission(code)` | The permission that opens the entity. Left out, the entity's resource gives it.

## Limit a role in a person's hands

Backend Users, a person, **Limits**: each role they hold, with the values it reaches. Empty reaches every record.

```rust
laterite_auth::limits::set(&db, user_id, role_id, "acme.region", &["3".into(), "46".into()]).await?;
```

A person holds | Reaches
--- | ---
A role with a limit | Records whose value the limit admits.
Two roles with limits, both opening the entity | What either admits.
A role with a limit and one without, both opening the entity | Every record.
Superuser | Every record.

## What a limit does

Action | Outside the limit
--- | ---
List, count, export | The record is left out.
Open, preview | Not found.
Save | Refused; so is moving a record outside the limit.
Create | Refused unless the value is within the limit.
Delete, trash, restore, bulk actions that set fields | Refused.
A search in a `TableSource` picker over the entity | The record is left out.

A record whose column is empty is outside every limit. A job, a command and a seed reach every record.

## Run work for a person

```rust
use laterite_core::access;

let viewer = laterite_auth::limits::viewer(&db, &user).await?;
let rows = access::with_viewer(viewer, orders::list(&db)).await;
```

Name | Gives
--- | ---
`limits::viewer(db, user)` | The person's reach.
`access::with_viewer(viewer, work)` | `work` held to that reach.
`access::viewer()` | The viewer of the current work, when there is one.
`access::hold(&cx, &mut select)` | Your own select held to the current viewer's reach.
