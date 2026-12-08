# Inbox

```rust
use laterite_admin::inbox::{self, Level, Notice};

let notice = Notice::new("The import finished")
    .body("412 rows added, 3 refused.")
    .link("/admin/acme/imports/7")
    .level(Level::Success)
    .source("acme.shop");

inbox::send(&db, user_id, &notice).await?;
inbox::send_to(&db, &[4, 9, 12], &notice).await?;

let waiting: u64 = inbox::unread(&db, user_id).await?;
```

## Build a notice

Method | Default | Sets
--- | --- | ---
`Notice::new(title)` | required | The line shown in the inbox.
`.body(text)` | none | Text under the title.
`.link(address)` | none | Where opening the notice goes: a path on the site, or a full `https://` address.
`.icon(name)` | the level's dot | An [icon](../reference/icons.md) beside the notice.
`.level(level)` | `Level::Info` | `Info`, `Success`, `Warning` or `Error`: the colour of its mark.
`.source(code)` | none | The sender, as a dotted `vendor.name`.
`.data(json)` | none | A `serde_json::Value` kept with the notice.

## Send and count

Function | Returns | Does
--- | --- | ---
`inbox::send(db, user_id, &notice)` | The notice's id | Adds the notice to one operator's inbox.
`inbox::send_to(db, &user_ids, &notice)` | `()` | Adds it to each operator's inbox.
`inbox::unread(db, user_id)` | `u64` | Counts the operator's unread notices.

## Read it

Where | Shows
--- | ---
The bell in the top bar | The unread count, up to `99+`.
`/admin/inbox` | The signed-in operator's notices, newest first, 30 a page.
A notice | Opens its link and is marked read; with no link it stays on the inbox.
Mark all read | Marks every unread notice read.

Setting | Value
--- | ---
`inbox::KEEP_READ_DAYS` | `90`: days a read notice is kept.
Permission | None: every operator has an inbox, and sees only their own.

## Count from a page script

```js
lat.menu.setCounter('backend.inbox', 4);
lat.menu.refreshCounters();
```
