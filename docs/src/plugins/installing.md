# Installing Plugins

A plugin is a crate compiled into the application. Installing one records it
and rebuilds.

State | Where | Changing it costs
--- | --- | ---
Which plugins are compiled in | `plugins/plugins.toml` | a rebuild
Which of them are enabled | the database | a restart

## Add one

```console
$ lat plugin add ../acme-blog-plugin
$ lat plugin add https://github.com/acme/blog-plugin
$ cargo build
```

A checkout outside the project is linked into `plugins/`, not copied. `--as
<folder>` picks the folder name.

A plugin added from a git URL is vendored: its files are copied in without their `.git` folder, and `source` in the list records the URL.

In a static website (see [Static Website](../getting-started/static-website.md)) the first `lat plugin add` writes the site's Cargo project, and only a plugin whose `plugin.yaml` says `static: true` is accepted.

## Edit the list

```toml
# plugins/plugins.toml
[[plugin]]
path = "acme-blog"

[[plugin]]
path = "acme-blog"
source = "https://github.com/acme/blog-plugin"
```

Command | Description
--- | ---
`lat plugin add` | Records a plugin and syncs.
`lat plugin remove` | Drops the entry. `--delete` removes the folder; a link only loses its link.
`lat plugin sync` | Regenerates `plugins-manifest/` from the list. Run after editing by hand.
`lat plugin list` | Prints the plugins the application compiles in.
`lat plugin check` | Checks each installed plugin against [the layout](writing-a-plugin.md); a departure fails it.
`lat plugin enable <id>`, `lat plugin disable <id>` | Turns a plugin on or off by its id (`acme.blog`), as the Plugins screen does; applies on the next start.
`lat doctor` | Checks the list and the manifest agree.

Two entries resolving to one crate are refused.

## Private plugins

```console
$ lat credential add acme-git --kind github --domain github.com --secret-command "gh auth token"
$ lat plugin add https://github.com/acme/private-plugin --credential acme-git
```

```toml
# plugins/plugins.toml
[[plugin]]
path = "private-plugin"
source = "https://github.com/acme/private-plugin"
credential = "acme-git"
```

A plugin with a `credential` is fetched: its folder keeps its `.git`, is listed in `plugins/.gitignore`, and is cloned again on another machine by:

```console
$ lat plugin fetch
```

Kind | Secret | Username
--- | --- | ---
`github` | A GitHub token, or a GitHub App installation token | Not needed
`gitlab` | A GitLab access token | Not needed
`bitbucket` | A Bitbucket app password | `--username`
`basic` | A password | `--username`

Setting | Description
--- | ---
`LAT_CREDENTIALS` | Path of the credentials file. Default `credentials.toml` in `$XDG_CONFIG_HOME/lat`, else `~/.config/lat`.
`LAT_CREDENTIAL_<NAME>` | The secret for credential `<NAME>` (`acme-git` reads `LAT_CREDENTIAL_ACME_GIT`). Wins over the file; for `github.com`, `gitlab.com` and `bitbucket.org` no stored entry is needed.

A credential is sent only to its own `--domain`, over `https://`.

```yaml
# .github/workflows/ci.yml
- run: lat plugin fetch
  env:
    LAT_CREDENTIAL_ACME_GIT: ${{ secrets.ACME_PLUGINS_TOKEN }}
```

## Enable and disable

**Settings → Plugins** turns a compiled-in plugin off without a rebuild. The
change applies at the next start: a disabled plugin's migrations do not run, it
contributes nothing, and anything depending on it is skipped. Its tables stay.

## Remove a plugin's data

```console
$ lat plugin uninstall acme.blog
Uninstalled acme.blog: 3 migration(s) reversed and the plugin is off.
```

**Settings → Plugins → Remove data** does the same for a disabled plugin at the
next start, and **Keep data** cancels it before then.

Command | Does
--- | ---
`lat plugin uninstall <id>` | Turns the plugin off and reverses every migration it applied. A plugin that an enabled one requires is refused.
`lat plugin enable <id>` | Brings it back at the next start, on empty tables.

## Reverse a migration

```console
$ lat plugin rollback acme.blog
Rolled back acme.blog 0003_add_summary
$ lat plugin rollback acme.blog --step 2
$ lat plugin refresh acme.blog
Refreshed acme.blog: 3 migration(s) reversed, 3 applied.
```

Command | Does
--- | ---
`lat plugin rollback <id>` | Reverses the plugin's latest applied migration; it runs again at the next start.
`--step N` | Reverses the latest `N`.
`lat plugin refresh <id>` | Reverses every migration, then applies them all.

A migration with no `down` stops each of these with its name. See
[Migrations](../database/migrations.md).
