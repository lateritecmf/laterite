# Installation

`lat new` scaffolds a project, sets up the database and creates the first
administrator.

## Install the CLI

```bash
cargo install laterite-cli
```

Requires stable Rust and one of PostgreSQL, MySQL/MariaDB or SQLite.

## Create an application

```bash
lat new
cd acme
cargo run          # or: lat serve
```

Open <http://127.0.0.1:8080/admin> and sign in.

`lat new` asks for:

Prompt | Value
--- | ---
**What are you building?** | An application with an admin panel, or a static website (see [Static Website](static-website.md)).
**Application name** | Any text, such as `Acme Blog`. Its slug, `acme-blog`, names the crate, directory and database.
**Where does the site's content live?** | Static website only: files you edit, a folder the admin writes, a folder the admin commits (`git`), or a database.
**Site URL** | Static website only: the origin canonical links use.
**Display timezone** | An IANA name; type to search.
**Listen address** | `host:port`. Default `127.0.0.1:8080`.
**Database** | PostgreSQL, MySQL/MariaDB or SQLite, and its connection details. Offers to create the database. A `folder` or `git` site uses SQLite without asking.
**First administrator** | Username, email, password. Not asked for a site of files you edit.

Every prompt has a flag: `--application` or `--static`, `--database`, `--content`, `--url`, `--timezone`, `--listen`, `--admin` with `--admin-email`, `--admin-name` and the password in `LAT_NEW_ADMIN_PASSWORD`. A script runs `lat new` without a terminal.

## Serve

```bash
lat serve
lat serve --port 3000
lat serve --host 0.0.0.0
lat serve --listen 0.0.0.0:3000
```

Runs from anywhere inside the application. An override sets
`<PREFIX>__SERVER__LISTEN`; see [Application and Server](../configuration/application.md).

## See what it generates

The layout, `main.rs`, the module file and the configuration files:
[Directory Structure](directory-structure.md).

## Set the brand

```toml
[app]
name = "Acme Blog"
```

Shown across the admin. [Branding](../admin/branding.md) overrides it; with both
blank the brand is `Laterite`.

## Check the setup

```bash
lat doctor
```

Verifies the configuration, the timezone, write access to `storage/`, the
database connection and the framework tables. Exits non-zero on any failure.

## Manage administrators

```bash
lat admin create editor --email editor@acme.test --first-name Editor
lat admin reset-password editor
```

Both prompt for a password; `--generate` prints a strong one that must be
changed at first sign-in. Outside the
application, pass `--database-url` or set `DATABASE_URL`. A fresh install with
no accounts serves a first-run setup screen at `/admin`.
