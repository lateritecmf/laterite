# List Columns

Every built-in column type. The keys every column takes (`label`, `width`,
`labels`, ...) are on [List Descriptor](../lists/list-descriptor.md), and a type
of your own is [Writing a Column Type](../lists/column-types.md).

## text

```yaml
columns:
  title: { searchable: true }
```

The value as stored, or its entry under `labels`. The type when none is
written; the search box looks in it.

## datetime

```yaml
columns:
  created_at: { type: datetime, align: right }
```

A date and time in the display timezone.

## date

```yaml
columns:
  published_on: { type: date }
```

A date in the display timezone.

## time

```yaml
columns:
  opens_at: { type: time }
```

A time of day in the display timezone.

The three date types take `format`, a [strftime pattern](https://docs.rs/chrono/latest/chrono/format/strftime/index.html):

```yaml
columns:
  published_on: { type: date, format: "%-d %B" }
  opens_at: { type: time, format: "%-I:%M %p" }
```

## relative

```yaml
columns:
  updated_at: { type: relative }
```

A stored time as its distance from now: `5 minutes ago`, `in 2 days`. The exact time is the cell's title.

## calendar

```yaml
columns:
  starts_at: { type: calendar }
```

A stored time as `Today at 14:30`, `Yesterday at 09:00`, `Tomorrow at 20:00`, else its date and hour, in the display timezone.

## number

```yaml
columns:
  followers: { type: number, align: right }
  distance: { type: number, decimals: 1, format: "{value} km" }
```

Key | Default | Description
--- | --- | ---
`decimals` | as stored | The decimal places shown.
`grouping` | `true` | Groups thousands: `1,234,567`.
`format` | none | Text around the number, with `{value}` for it.

## summary

```yaml
columns:
  body: { type: summary, limit_chars: 80 }
```

Long or rich text as a plain line of whole words; the search box looks in it.

Key | Default | Description
--- | --- | ---
`limit_chars` | `40` | The longest line, in characters.
`limit_words` | none | The longest line in words; takes the place of `limit_chars`.
`ellipsis` | `...` | What ends a shortened line.

## image

```yaml
columns:
  cover: { type: image, width: 64, height: 40 }
  gallery: { type: image, limit: 4, base: /storage/media }
```

A stored address as a thumbnail. Several addresses, separated by commas or as a JSON list, show side by side with a count of the rest.

Key | Default | Description
--- | --- | ---
`width`, `height` | `40` | The thumbnail's size in pixels.
`limit` | `3` | How many show before the count.
`base` | none | Put before a stored value that is a bare file name. Without it only a site path (`/...`) or a web address shows.

## boolean

```yaml
columns:
  is_live: { type: boolean, width: 80px }
```

Value | Shown as
--- | ---
`1`, `true` | Yes
`0`, `false`, empty | No

## status_pill

```yaml
columns:
  status: { type: status_pill, labels: [{ value: draft, label: Draft }, { value: live, label: Live }] }
```

A pill coloured by the value, lowercased with anything but letters and digits
made a hyphen, and reading as its entry under `labels`.

## swatch

```yaml
columns:
  color: { type: swatch, label: "" }
```

Stored value | Shows
--- | ---
`#2b7a4b` | A round chip of that colour, the value as its tooltip.
Anything else, or empty | Nothing.

## link

```yaml
columns:
  website:   { type: link, new_tab: true }
  instagram: { type: link, icon: instagram, text: "@{value|handle}", new_tab: true }
  order:     { type: link, url: "acme/orders/{id}/edit", text: "Open {code}" }
```

Key | Default | Description
--- | --- | ---
`url` | the value | The address, with `{value}` for the cell's value, `{id}` for the record's and `{column}` for another column on the list. A value filled in is URL-encoded. An address with no scheme and no leading `/` is under the admin.
`text` | the value | What the link reads, with the same placeholders. `""` shows the icon alone.

Placeholder | Fills in
--- | ---
`{value}`, `{id}`, `{column}` | The value as stored
`{value\|handle}` | The last part of a link's path, without `@`: `band` from `https://social.acme/@band`
`{value\|host}` | A link's domain, without `www.`: `acme.com`
`icon` | none | An icon from the [icon set](../reference/icons.md), before the text.
`new_tab` | `false` | Opens the address in a new tab.
`format` | the field's | Shows a stored address as its prefixed name. See [Field Formats](../forms/field-formats.md).

Case | Shown as
--- | ---
`http`, `https`, `mailto`, `tel` or a `/` path | A link
Any other address (`javascript:`, `data:`) | Text
A placeholder whose column is not on the list, or is empty | Text
An empty value with no `url` | Nothing

## partial

A cell drawn by a template a module registers.

```rust
registry.add(PartialReg::new(
    "acme.stock_level",
    include_str!("../partials/stock_level.html"),
));
```

```yaml
columns:
  stock: { type: partial, path: acme.stock_level }
```

```html
{# partials/stock_level.html #}
{% if value | int < 5 %}<b style="color:var(--danger)">{{ value }} left</b>
{% else %}{{ value }} in stock{% endif %}
<small>{{ record.sku }}</small>
```

Key | Default | Description
--- | --- | ---
`path` | | The partial's registered name. Required; a name nobody registered stops the boot.

Variable | Holds
--- | ---
`value` | The cell's stored value, as text.
`record` | Every column on the list by name, as text, and `id`. A column hidden from the list is not in it.
`column` | The column's keys from the list file.

The template is MiniJinja. A value written with `{{ }}` is escaped as HTML;
the template's own markup is not. The column sorts, searches and exports by
its stored value. A template that fails shows the value as text.

