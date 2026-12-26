# Form Fields

Every built-in form field type, with the keys it reads. The keys every field
takes (`label`, `span`, `rules`, ...) are on [Form
Descriptor](../forms/form-descriptor.md); a type of your own is [Writing a
Field Type](../forms/field-types.md). A key a type does not read is refused,
naming the entry and the keys it accepts.

## text

```yaml
fields:
  email: { type: text, input: email, placeholder: you@acme.test }
  price: { input: number, min: 0, step: 0.01 }
  site:  { input: url, copy: true }
```

Key | Default | Description
--- | --- | ---
`input` | `text` | `text`, `email`, `tel`, `number`, `url`, `color`. `color` is a `#rrggbb` text with a picker beside it; blank stores no colour.
`placeholder` | none | The placeholder.
`counter` | `auto` | `auto`, `true`, `false`. `auto`: with a `max_length` rule, shown once four fifths of it are used.
`min`, `max`, `step` | none | A `number` input's bounds and step.
`copy` | `false` | A `url` input: a button copying the value.

`text` is the type when none is written. An `email` input adds the email rule.

## textarea

```yaml
fields:
  body: { type: textarea, rows: 8, placeholder: Write here, grow: false }
```

Key | Default | Description
--- | --- | ---
`rows` | | The height, in lines.
`placeholder` | none | The placeholder.
`grow` | `true` | As tall as its text, from `rows` up to most of the window.
`counter` | `auto` | As for `text`.

## richeditor

```yaml
fields:
  body: { type: richeditor, rows: 12, toolbar: [format, bold, italic, "|", link, image] }
```

Key | Default | Description
--- | --- | ---
`rows` | | The height, in lines.
`placeholder` | none | The placeholder.
`toolbar` | every entry, in this order | A list from `format`, `bold`, `italic`, `underline`, `strike`, `bullet_list`, `ordered_list`, `link`, `image`, `table`, `rule`, `undo`, `redo`, `|`.

Stores HTML kept to that set; an image from the library is linked to the
record.

## markdown

```yaml
fields:
  body: { type: markdown, rows: 12, preview: side }
  terms: { type: markdown, preview: side, preview_url: acme/terms/preview }
```

Key | Default | Description
--- | --- | ---
`rows` | | The height, in lines.
`placeholder` | none | The placeholder.
`preview` | `tab` | `tab` (or `true`): a Preview tab. `side`: the preview beside the text, rendered again as the text or any other field of the form changes. `off` (or `false`): none.
`preview_url` | the built-in renderer | An endpoint of your own, under the admin (`acme/terms/preview`) or absolute (`/render`). It receives the form's fields by POST, with `text` holding the editor's content, and answers HTML, or a PDF to show the document itself.

Stores the markdown as written; the site renders it with the
[`markdown` filter](../markup/filters.md).

## codeeditor

```yaml
fields:
  styles: { type: codeeditor, language: css, rows: 20, wrap: true }
```

Key | Default | Description
--- | --- | ---
`language` | `text` | `text`, `html`, `css`, `javascript`, `json`, `yaml`, `markdown`, `jinja`.
`rows` | | The height, in lines.
`line_numbers` | `true` | Numbers in the gutter.
`wrap` | `false` | `false`: long lines scroll.
`placeholder` | none | The placeholder.

Each operator sets their own editor under **Preferences → Code editor**:

```rust
use laterite_admin::settings::code_editor::CodeEditorPreferences;

let own: CodeEditorPreferences = laterite_admin::settings::load_for(&db, user_id).await?;
```

Preference | Default | Description
--- | --- | ---
`font_size` | `13` | Text size in pixels, `12` to `18`.
`tab_size` | `2` | Columns an indent takes: `2`, `4` or `8`.
`hard_tabs` | `false` | An indent is a tab character.
`word_wrap` | `false` | Long lines wrap; a field with `wrap: true` wraps for everyone.
`line_numbers` | `true` | Numbers in the gutter; a field with `line_numbers: false` has none for anyone.
`code_folding` | `true` | Fold markers in the gutter.
`active_line` | `true` | The line holding the cursor is marked.

## select

```yaml
fields:
  status: { type: select, options: [{ value: "", label: Any }, { value: draft, label: Draft }], search: auto }
```

Key | Default | Description
--- | --- | ---
`options` | | A list of `{ value, label, disabled, group }`, or the name of an [option source](../forms/field-dependencies.md#options-from-a-source). `group` is the heading the choice sits under.
`search` | `auto` | `auto`, `true`, `false`. `auto`: past 10 choices, the dropdown is searched. An option with an empty value is what clearing chooses.

## radio

```yaml
fields:
  size: { type: radio, options: [{ value: s, label: Small }, { value: l, label: Large }] }
```

Key | Default | Description
--- | --- | ---
`options` | | A list of `{ value, label, note, disabled }`, or the name of an [option source](../forms/field-dependencies.md#options-from-a-source). `note` is a second line under the label.

## checklist

Boxes in groups. The column holds the ticked values as a JSON array of text.

```yaml
fields:
  topics:
    type: checklist
    rules: [required]        # a box must be ticked
    options:
      - { value: news, label: News }
      - group: Sport
        options:
          - { value: football, label: Football, note: Every league }
          - { value: cricket, label: Cricket }
    select_all: auto
    search: auto
    expand: auto
```

Key | Values | Default
--- | --- | ---
`options` | A list of `{ value, label, note }` and `{ group, options }`, nested to any depth, or the name of an [option source](../forms/field-dependencies.md#options-from-a-source). | None
`select_all` | `auto`, `true`, `false` | `auto`: past 10 choices
`search` | `auto`, `true`, `false` | `auto`: past 20 choices
`expand` | `auto`, `all`, `none` | `auto`: past 10 choices in more than one group, a group with every box ticked or none starts closed and a group partly ticked starts open

A value listed twice stops the boot, naming it.

## taglist

Short texts typed one at a time. The column holds them as a JSON array of
text.

```yaml
fields:
  aliases:
    type: taglist
    placeholder: "Another name"
    rules: [required]        # at least one tag
```

Key | Values | Default
--- | --- | ---
`placeholder` | text | None

Enter or a comma adds what is typed; a pasted list splits on commas and
lines. A tag typed twice is kept once. In a `repeater` row:

```yaml
fields:
  outlets:
    type: repeater
    fields:
      name:    {}
      domains: { type: taglist }
```

```js
lat.on('taglist:changed', function (detail) { console.log(detail.tags); });
```

## switch

```yaml
fields:
  is_live: { type: switch, label: Published }
```

No keys. A yes or no over a boolean column.

## section

```yaml
fields:
  delivery:  { type: section, label: Delivery, help: Where and when the order ships. }
  address:   {}
  ship_date: { type: date }
```

Key | Default | Description
--- | --- | ---
`display` | `heading` | `simple` draws a plain line of text with a rule under it.

A heading over the fields after it, with `help` as the line beneath.
Nothing is stored or submitted. A `trigger` shows and hides the heading:

```yaml
fields:
  kind:    { type: select, options: [{ value: post }, { value: event }] }
  when:    { type: section, label: When, trigger: { action: show, field: kind, condition: "value[event]" } }
  starts:  { type: date, trigger: { action: show, field: kind, condition: "value[event]" } }
```

## hint

```yaml
fields:
  notice: { type: hint, mode: warning, title: Heads up, text: Publishing notifies every subscriber. }
```

Key | Default | Description
--- | --- | ---
`text` | required | The hint's words.
`title` | none | A line above the words.
`mode` | `tip` | `tip`, `info`, `warning`, `danger` or `success`.

A callout among the fields. Nothing is stored or submitted.

## changes

```yaml
preview:
  fields:
    detail: { type: changes, label: What changed }
```

Column value | Shown
--- | ---
`{"changes": {"price": {"from": "1200", "to": "1500"}}}` | A table of Field, Was and Now.
An attribute holding `{"redacted": true}` | A row saying it changed, without values.
Any other text | The text.

Read-only: nothing is submitted.

## ruler

```yaml
fields:
  name: {}
  divide: { type: ruler }
  notes: { type: textarea }
```

No keys. A horizontal rule between fields.

## partial

```yaml
fields:
  summary: { type: partial, path: acme.order_summary }
```

```rust
registry.add(PartialReg::new(
    "acme.order_summary",
    r#"<p>{{ record.items }} items for {{ record.customer }}</p>"#,
));
```

Key | Default | Description
--- | --- | ---
`path` | required | A registered partial's name.

In the template | Holds
--- | ---
`record` | The form's values, by field name.
`field` | The field's own keys.

Values are escaped unless the template marks them safe. Nothing is stored or submitted.

## relation

```yaml
fields:
  variants: { type: relation, tab: Variants }
```

Key | Default | Description
--- | --- | ---
`relation` | the field's key | The relation whose section is drawn here. See [Related Records](../forms/relations.md#place-a-section-among-the-fields).
`display` | `section` | `checklist` shows a many-to-many as ticks saved with the record. See [Related Records](../forms/relations.md#show-a-relation-as-ticks).
`label_column` | the first list column | With `checklist`: the column that names a box.

A section stores nothing with the form; ticks are saved with the record.

## date

```yaml
fields:
  published_at: { type: date }
  starts_on: { type: date, min: today, max: "2027-12-31" }
```

Key | Description
--- | ---
`min`, `max` | The earliest and latest date taken: `YYYY-MM-DD`, or `today`.

The value must be a date.

## datetime

```yaml
fields:
  publish_at: { type: datetime }
  doors_at: { type: datetime, min: now, timezone: utc }
```

Key | Default | Description
--- | --- | ---
`min`, `max` | none | The earliest and latest moment taken: `YYYY-MM-DDTHH:MM` in UTC, or `now`.
`timezone` | `local` | `local` shows and takes the time in the browser's timezone; `utc` in UTC.

Stores a moment as UTC (`2026-12-01T13:00:00.000000Z`). Without a script the typed time is read as UTC.

## time

```yaml
fields:
  opens_at: { type: time }
  last_entry: { type: time, min: "18:00", max: "23:30", step: 900 }
```

Key | Default | Description
--- | --- | ---
`min`, `max` | none | The earliest and latest time taken, as `HH:MM`.
`step` | `60` | The picker's step in seconds. A step that is not whole minutes stores seconds too.

Stores a time of day as `HH:MM`.

## password

```yaml
fields:
  token: { type: password, reveal: false }
```

Key | Default | Description
--- | --- | ---
`reveal` | `true` | A button shows what was typed.

## sensitive

```yaml
fields:
  api_token: { type: sensitive }
```

A secret sealed under the [application key](../services/crypt.md) before it is stored and shown as a mask. The eye shows the stored value and writes `<entity>.reveal` to the audit log (`settings.reveal` on a settings screen); typing replaces the value whole, and a blank or the mask submitted back leaves it as it is. The column is text; `lat crypt rotate` re-seals it after a key rotation.

```yaml
fields:
  service_key:
    type: sensitive
    file: true
    accept: [.json, .p12]
    max_size: 16kb
```

Key | Default | Description
--- | --- | ---
`file` | `false` | The secret is an uploaded file, sealed in the same text column.
`accept` | any | The extensions an upload may have.
`max_size` | `64kb` | The largest upload, in bytes or as `16kb`, `1mb`. At most `512kb`.

A sealed file shows its name, size and fingerprint, has no Reveal, and is replaced by choosing another.

```rust
use laterite_core::SealedFile;

let sealed = record.get("service_key").and_then(|v| v.to_text()).unwrap_or_default();
let key = SealedFile::open(&crypt, "service_key", &sealed)?;
let json: serde_json::Value = serde_json::from_slice(&key.bytes)?;
```

## id

```yaml
fields:
  post_id: { type: id }
```

No keys. A record id held as a number, as a hidden input; a relation's foreign
key is one.

## reference

```yaml
fields:
  author_id: { type: reference, source: acme.authors }
  shop_id: { type: reference, source: acme.shops, lookup: acme/shops }
```

Key | Default | Description
--- | --- | ---
`source` | | A registered picker source. Required.
`lookup` | none | A resource's path under the admin root. The field gains a Look up button that opens that resource's list in a dialog, with its columns, search, filters, sorting and pages; a click on a row, or Enter on it, chooses the record. It asks for the resource's permission.

The column holds the chosen id as a number.

## repeater

```yaml
fields:
  links:
    type: repeater
    min_items: 1
    max_items: 10
    summary_field: label
    fields:
      label: {}
      url:   { input: url }
```

Key | Default | Description
--- | --- | ---
`fields` | | The row's fields, a map like the form's. Required unless `groups` is set. A field with no `label` shows its name.
`groups` | none | Kinds of row, each with its own fields. See below.
`min_items` | `0` | The fewest rows: this many show from the start, and Remove is off at this count.
`max_items` | none | The most rows: Add, the row's add and Duplicate are off at this count.
`display` | `auto` | `auto`, `inline`, `list`. `auto`: one field a row is compact; past 3 fields a row, rows collapse to the line naming them.
`summary_field` | the first field | Which field names a collapsed row.
`expanded` | `false` | List rows show open.
`prompt` | `Add` | The Add button's label.
`reorder` | `true` | Each row moves up and down.
`duplicate` | `true` | Each row copies into a new one beneath it.

A row of one field is compact: one line a row, each with add and remove,
and always at least one line.

```yaml
fields:
  aliases:
    type: repeater
    max_items: 5
    fields:
      name: { placeholder: "Another name" }
```

A repeater of `groups` is a list of blocks. Add offers each kind, and a row stores its kind's code under `_group` beside its values.

```yaml
fields:
  blocks:
    type: repeater
    groups:
      text:
        label: Text
        icon: type
        fields:
          body: { type: textarea }
      quote:
        fields:
          words: {}
          by: {}
```

```json
[
  { "_group": "quote", "words": "Hello", "by": "Ada" },
  { "_group": "text", "body": "A passage." }
]
```

Group key | Default | Description
--- | --- | ---
`fields` | required | That kind's fields.
`label` | the code's words | The kind's name on the Add menu and on each row.
`icon` | none | An icon beside the name on the Add menu.

## media

```yaml
fields:
  cover_id: { type: media, mode: image }
  gallery:  { type: media, max: 6 }
```

Key | Default | Description
--- | --- | ---
`mode` | `file` | `image` offers images alone and shows thumbnails.
`max` | `1` | How many files the field holds; `0` is no limit.
`public` | `false` | The file is shown to people who are not signed in, so a private file is refused.

The columns it writes and the links it keeps: [Media Field](../media/field.md).
