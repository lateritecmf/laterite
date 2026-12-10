# Behaviours

What the admin does with no configuration, and the key that changes it.

## Forms

Where | Default | Change it
--- | --- | ---
A single-line field | Enter submits the form. | `enter: off` on the form; `enter: off` or `enter: next` on a field.
A picker or a repeater row | Enter acts inside it. | `data-lat-enter-scope` and `data-lat-enter-target` on a widget of your own.
A field's width | The whole row. | `span: 1/2`, `1/3`, `2/3`, `1/4`, `3/4`; `break: true`.
A repeater | Past 3 fields a row, rows collapse to the line naming them; fewer stay open. | `display: list` or `inline`.
A repeater row | Moves up and down, copies into a new row beneath it, and is removed. | `reorder: false`, `duplicate: false`.
A refused save | The form returns with its errors, values kept (a repeater's rows and a checklist's ticks included), and the cursor in the first field it refused. | `focus: off`.
A new record | Opens with the cursor in its first field. | `focus: off`.
Returning to a form left unsaved (after signing in again, a reload, a dropped tab) | Puts back what was typed, with a Discard button. Kept in the tab only, never a password or a file, and gone on save, sign-out or closing the tab. | `keep_unsaved: false`; `data-lat-keep="off"` on a form or around a field of your own; `backend.keep_unsaved = false`.
A form left unsaved whose record changed meanwhile | Asks before putting anything back. | None.
Leaving with changes unsaved | Asks first, with the cursor on Stay. Typing and undoing it is not a change. | `confirm_leave: false`.
Save and continue editing | Offered beside Save on a resource with relations; the save lands on the edit page. A create page names the sections it will have. | Declare no relations.
A field with a `max_length` rule | The control holds the limit, and a count appears once four fifths of it are used. | `counter: true` or `false`.
A textarea | As tall as its text, from `rows` up to most of the window. | `grow: false`.
A password field | A button shows what was typed. Sending the form hides it again. | `reveal: false`.
A field with `preset` | Follows the named field as it is typed, until edited. | Omit the key.
A select past 10 choices | Searched: a box that filters the choices as you type. | `search: true` or `false`.
A field with `trigger` | Shows, hides, enables, disables, empties or fills itself as the watched field changes. A hidden field is left out of the submission. | Omit the key.
A checklist past 10 choices | Offers select all and select none. | `select_all: true` or `false`.
A checklist past 20 choices | Offers a search box. | `search: true` or `false`.
A checklist past 10 choices, in groups | A group with every box ticked, or none, starts closed. A group partly ticked starts open. | `expand: all` or `none`.

```yaml
form:
  enter: off
  confirm_leave: false
  fields:
    sku:   { enter: next, span: 1/3 }
    links: { type: repeater, display: list, fields: { url: { input: url } } }
    tags:  { type: checklist, select_all: false, expand: all, options: [{ value: new }] }
```

## Lists

Where | Default | Change it
--- | --- | ---
Search | Asks as you type. | `search: { on_enter: true }`; `search: { enabled: false }`.
Columns and page size | Each operator's choice is remembered. | `per_page` sets the size; `per_page_options` offers a choice of sizes.
A column | Sortable, visible, read-only. | `sortable: false`, `invisible: true`, `editable: true`.
Export | Off. | `exportable: true`.
Deleting rows | Off. | `deletable: true`; it asks before it deletes.
Rows in an order of their own | Off. | `reorder: true` keeps the order in `sort_order`; `reorder: { column: position }` names the column. An integer column, not null, default 0. The list opens in that order with a grip to drag and Move up / Move down on every row; a sorted, searched or filtered view shows neither. A has-many section's `list` takes the same key.
Rows as a tree | Off. | `tree: true` reads the parent from `parent_id`; `tree: { parent_key: folder_id, source: acme.folders }` names the column and a picker source. The list opens on the rows with no parent; a row with children expands in place, or opens them as a page with scripting off. With a `source`, every row offers "Move to", which picks the new parent from it or leaves it empty for the top level, and a record never moves under itself. With `reorder` too, a move stays among one parent's children.
A row | Opens its record on a click or Enter, when the list has a form. A modified or middle click opens a new tab. | `row_click: none`.
Returning to a list | The sort, search and filters used last come back, for the session. Clearing them forgets them. | `remember: false`.
A stored code in a column | Shown as stored. | `labels: [{ value, label }]` shows a label for each value.

```yaml
list:
  search: { on_enter: true, prompt: Search posts }
  per_page_options: [25, 50, 100]
  exportable: true
  reorder: { column: position }
  tree: { source: acme.pages }
  row_click: none
  remember: false
  columns:
    title: { editable: true }
    status: { labels: [{ value: pub, label: Published }, { value: dr, label: Draft }] }
```

## Messages and dialogs

Where | Default | Change it
--- | --- | ---
A success or info message | Leaves after five seconds. | `session.push_flash_sticky(..)` keeps it until dismissed.
A control with `data-lat-confirm` | Asks before it acts. | Omit the attribute.
A menu | Closes on a click outside, a chosen link, or Escape. | `data-lat-keep-open`.

## Actions

```html
<form method="post" action="/admin/acme/orders/7/ship">
  <input type="hidden" name="_csrf" value="…">
  <button class="lat-btn" type="submit">Ship</button>
</form>

<form method="post" action="/admin/acme/shop/rename" data-lat-reload>…</form>
```

```rust
Button::post(t!("Ship"), ctx.url("orders/7/ship")).render(shell)
```

Where | Default | Change it
--- | --- | ---
A `method="post"` form in the page's content | Posts in the background. A redirect back to the same page redraws the content and shows its messages. | `data-lat-reload` on the form, or on an element around it.
The answer leads to another page | The browser goes there, with the messages. |
The answer is a file | It downloads. |
An htmx request answered with `HX-Redirect` to the same page | Redraws the content. |
The pressed button | Disabled and marked `is-busy` until the answer arrives; a progress bar shows at the top. |
The brand, the browser icon or the menu changed | The whole page loads. |
A form saved inside a `data-lat-inline-save` region | Stays on the page: its messages show, and `lat:inline-saved` is announced from the region. |

Event | On | When
--- | --- | ---
`lat:content:redrawn` | `#lat-content` | The content was redrawn in place.
`lat:inline-saved` | The `data-lat-inline-save` region | A form inside it saved. Detail: `to`, where the save would have gone.

## Pictures

```html
<div data-lat-view-group>
  <a href="/storage/acme/poster.jpg" data-lat-view><img src="/storage/acme/poster-thumb.jpg" alt="The poster"></a>
  <a href="/storage/acme/flyer.jpg" data-lat-view><img src="/storage/acme/flyer-thumb.jpg" alt="The flyer"></a>
</div>
```

Attribute | On | Does
--- | --- | ---
`data-lat-view` | A link to a picture | Opens the picture over the page; the thumbnail's `alt` is its caption.
`data-lat-view-group` | An element around several | The arrows move among these alone; with none, among every `data-lat-view` on the page.

Where | Default | Change it
--- | --- | ---
The close button, Escape, a click outside the picture | Closes it. | None.
The arrows and the arrow keys | Move to the next and the previous picture. | One picture in the group shows none.
Scripting off | The link opens the picture. | None.

## Tooltips

```html
<button type="button" aria-label="Archive"
        data-lat-tooltip="Archive"
        data-lat-tooltip-position="top"
        data-lat-tooltip-hotkey="Ctrl+E, Ctrl+Shift+E">…</button>
```

Attribute | Values | Default
--- | --- | ---
`data-lat-tooltip` | The text to show. | No tooltip.
`title` | The text to show, on any element. | No tooltip.
`data-lat-tooltip-position` | `top`, `bottom`, `left`, `right` | `bottom`, or the opposite side when the chosen one has no room.
`data-lat-tooltip-hotkey` | Shortcuts, comma separated, written with `Ctrl`, `Alt`, `Shift`. | None. A Mac shows `⌘`, `⌥`, `⇧`.

Where | Default | Change it
--- | --- | ---
A pointer resting on the element | Shows the tooltip after 300 ms. | Omit `data-lat-tooltip`.
Keyboard focus | Shows the tooltip at once. | Omit `data-lat-tooltip`.
Escape, a click, a scroll, a swap | Hides the tooltip. | None.
Touch | No tooltip; `aria-label` names an icon-only control. | None.

```js
lat.tooltip.show(document.querySelector('#archive'));
lat.tooltip.hide();
```

## Accounts and sessions

Where | Default | Change it
--- | --- | ---
A new password | At least 8 characters, no character rules. | `[auth.password_policy] min_length`, `require_uppercase`, `require_lowercase`, `require_number`, `require_nonalpha`.
A password's age | No limit. | `[auth.password_policy] expire_days`.
A forgotten password | A reset link from the sign-in page, good for an hour. | `[auth.password_policy] allow_reset`, `reset_expire_minutes`.
A generated password | Temporary: every screen leads to Preferences until it is replaced. | `lat admin create` without `--generate` sets a password that is kept.
The top bar's order | The registry's order. An operator drags the tabs into their own, kept with their preferences. | "Reset the menu order" on Preferences.
Finding a page or a record | The search button or Ctrl+K opens the command palette over menu entries, settings and the records of resources with a `palette` source. | `palette: <picker source>` on a resource adds its records.
Failed sign-ins | 5 for a username from one address, 20 from one address, in 15 minutes. | `[auth] max_failures`, `max_failures_per_address`, `failure_window_secs`.
A session | Ends after 2 hours idle, or 12 hours. | `[auth] session_idle_timeout_secs`, `session_absolute_timeout_secs`.
Expired sessions | Removed hourly. | `lat admin purge` runs it on demand.

```toml
[auth]
max_failures = 5
session_idle_timeout_secs = 7200

[auth.password_policy]
min_length = 12
```
