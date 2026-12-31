# Admin

`[backend]` configures the admin panel. Every key is optional.

```toml
[backend]
secure_cookie = false            # true behind HTTPS
timezone = "UTC"                 # default display timezone, IANA name
path = "/admin"                  # where the admin mounts
trusted_proxies = []             # CIDR ranges whose X-Forwarded-For is believed
storage = "storage"              # where files the admin keeps go
secret = "a-long-random-string"  # signs timed URLs
skin = "standard"
upload_extensions = []
max_upload_mb = 256              # the largest file one upload may be
default_avatar = "initial"
keep_unsaved = true              # forms keep what is typed and not saved
navigation_editor = true         # the Navigation page arranges the menus
origin_check_except = ["/webhooks/*"]

[backend.brand]                  # see Branding
palette = "ocean"

[backend.order]
"backend.nav" = ["dashboard", "acme.shop", "media", "settings"]

[backend.menu]
"backend.access_log" = { in = "backend.nav", slot = "tools" }

[backend.paths]
"acme.places" = "/places"          # a whole module's screens
"acme.places/nodes" = "/places"    # one screen; the more specific key wins
```

## Set the keys

Key | Description
--- | ---
`secure_cookie` | Sets the Secure flag on cookies and sends `Strict-Transport-Security` (one year, subdomains included). `true` behind HTTPS.
`timezone` | Default display timezone until a user picks their own. See [Dates and Timezones](dates-and-timezones.md).
`path` | URL path the admin mounts under.
`keep_unsaved` | `false` stops every form keeping unsaved values in the browser tab. A form sets its own with `keep_unsaved`.
`navigation_editor` | `false` locks the Navigation page and ignores the layouts saved there; `order` and `menu` rule. Default `true`. See [Navigation](../admin/navigation.md).
`trusted_proxies` | CIDR ranges. `X-Forwarded-For` is read only from a peer inside one. Empty records the peer address.
`paths` | Remounts a module's screens, or one screen, at another path. Two claims on one path abort the boot.
`upload_extensions` | The file extensions an upload may carry, lowercased. Empty applies the default list (images, documents, audio, video, fonts, archives). See [Media Library](../media/library.md).
`max_upload_mb` | The largest file the admin takes in one upload, in megabytes. A field's `max_size` can only be smaller. A proxy in front of the application needs a body limit at least as large.
`default_avatar` | What an account with no picture shows: `initial` (the first letter of its name), a path (`/img/user.png`) or an `https` address. Default `initial`. Any other value aborts the start.
`origin_check_except` | Paths a POST from another site may reach: an exact path, or a prefix ending in `*`. Only for endpoints that authenticate each request themselves. See [Public Routes](../screens/public-routes.md).
`brand` | The brand's baseline under the Admin Branding screen: `palette`, `accent`, `mode`, `show_mode_switch`, `login_prompt`, `login_tagline`, `login_background_color`, `favicon`. See [Branding](../admin/branding.md).
`skin` | The admin skin by code: `standard` (default), `compact`, or one a module registered. See [Skins](../admin/skins.md).
`storage` | The directory files the admin keeps go under, relative to the working directory unless absolute. Uploaded import files go to `private` beneath it.

## Keep the media library in the project

```toml
[media]
folder = "public/media"
```

Key | Default | Meaning
--- | --- | ---
`media.folder` | none | A folder of the project the library stores its files in. Unset, the library uses `<backend.storage>/media`. With `[theme] source = "git"`, every stored or removed file is committed.

A static build writes every file and variant under `dist/storage/media/`, at the paths the pages link to.
`order` | Arrangement overrides by hierarchy: `"backend.nav"`, `"backend.nav.<section>"`, `"backend.settings"`, `"backend.settings.groups"` or a plugin's own, each a list of keys in the wanted order. See [Navigation](../admin/navigation.md).
`menu` | Entries moved out of their home, keyed by entry: `{ in, slot, order, category }`. See [Navigation](../admin/navigation.md).
`secret` | The key timed URLs are signed with (a private file's). Set it when several instances share one database.
