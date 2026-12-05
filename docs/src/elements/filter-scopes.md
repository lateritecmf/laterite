# Filter Scopes

Every built-in filter type, with what it offers and what reaches the query.
The keys every filter takes (`label`, `default_value`, `permission`) are on
[Filters](../lists/filters.md).

## boolean

```yaml
filters:
  featured: { type: boolean }
```

Offers | Matches
--- | ---
Yes or no | Rows where the column is true (`1`) or false (`0`).

## select

```yaml
filters:
  status:
    type: select
    options: [{ value: draft, label: Draft }, { value: live, label: Live }]
    default_value: live
  country: { type: select, options: acme.countries }
  state:   { type: select, options: acme.states, depends_on: country }
```

Key | Description
--- | ---
`options` | The choices: a list of `{ value, label }`, or the name of an [option source](../forms/field-dependencies.md#options-from-a-source). Required.
`depends_on` | A filter, or a list of filters, whose values the source reads through `OptionCx::values`. When one changes, this filter's choices are asked for again, and a value no longer offered is dropped.

Offers | Matches
--- | ---
One of the declared values | Rows equal to it. A value not declared is dropped.

## group

```yaml
filters:
  status:
    type: group
    options: [{ value: draft, label: Draft }, { value: live, label: Live }, { value: gone, label: Gone }]
  country: { type: group, options: acme.countries, mode: exclude }
```

Key | Default | Description
--- | --- | ---
`options` | | The choices: a list of `{ value, label }`, or the name of an [option source](../forms/field-dependencies.md#options-from-a-source). Required.
`mode` | `include` | `include` keeps rows holding a ticked value; `exclude` keeps the rest, rows with no value among them.
`depends_on` | none | With a source: the filters whose values it reads. The choices are asked for again when one changes, and a ticked value no longer offered is dropped.

Offers | Matches
--- | ---
Any number of the declared values, with a search box past seven choices | Rows holding one of them. A value not declared is dropped.

The address carries the ticked values joined by commas: `?f_status=draft,live`.

## text

```yaml
filters:
  author: { type: text }
```

Offers | Matches
--- | ---
A text box | Rows containing the text, folded the way the search box folds.

## number

```yaml
filters:
  views: { type: number }
  followers: { type: number, conditions: [at_least, at_most, between, equals] }
```

Key | Default | Description
--- | --- | ---
`match` | `equals` | The one condition, when the filter offers no choice: `equals`, `at_least` or `at_most`.
`conditions` | none | The conditions its user picks from, the first one selected: `equals`, `at_least`, `at_most`, `between`.

Offers | Matches
--- | ---
A number box | Rows equal to the whole number. Anything else is dropped.
With `conditions`, a condition picker and one box, two for `between` | Rows meeting the condition; `between` counts both ends, and one end left empty leaves that side open.

The address carries the condition before the value: `?f_followers=between:1000..5000`, `?f_followers=at_least:1000`.

## date

```yaml
filters:
  created_at: { type: date }
  event_date: { type: date, conditions: [between, equals, before, after] }
```

Key | Default | Description
--- | --- | ---
`conditions` | none | The conditions its user picks from, the first one selected: `equals`, `before`, `after`, `between`.

Offers | Matches
--- | ---
A date picker | Rows on that `YYYY-MM-DD` day, whether the column holds a date or a timestamp.
With `conditions`, a condition picker and one date, two for `between` | `before` and `after` leave the day itself out; `between` counts both days.

The address carries the condition before the value: `?f_event_date=between:2026-12-04..2026-12-06`.
