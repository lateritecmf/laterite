# Mail

A message names a template and its variables, or carries its own subject and body; `send` queues it and a worker delivers it through the configured driver.

```rust
use laterite_core::mail::Message;

ctx.mail()
    .send(
        Message::template("acme.blog::welcome", serde_json::json!({ "name": "Ada", "link": url }))
            .to("Ada <ada@acme.example>"),
    )
    .await?;
```

Method | Does
--- | ---
`Message::template(code, vars)` | A message rendered from the template `code`.
`Message::raw(subject, text, html)` | A message with its own body; `html` optional.
`.to(addr)`, `.cc(addr)`, `.bcc(addr)`, `.reply_to(addr)`, `.from(addr)` | Addresses, as `Name <address>` or bare.
`.attach(filename, content_type, bytes)` | A file.
`.embed(cid, filename, content_type, bytes)` | A picture the HTML body shows as `<img src="cid:logo">`.
`.sender(addr)` | The address sending on the author's behalf, when it differs from `from`.
`.priority(n)` | Urgency, `1` (highest) to `5` (lowest), sent as `X-Priority`.
`mail.send(message)` | Queues it; `Pushed::Ran` in inline mode.
`mail.send_in(message, delay)`, `mail.send_at(message, when)` | Queues it to go out after a `Duration`, or at a UTC time.
`mail.send_on(message, queue)`, `mail.send_on_at(message, queue, when)` | Queues it on a named queue, for the workers started with `--queue` naming it.
`mail.send_now(message)` | Renders and delivers here, returning the driver's error.
`mail.envelope(message)` | What the driver would deliver, rendered and addressed; nothing is sent.
`mail.send_test(addr)` | The built-in test template, delivered here.

## Register a template

```rust
use laterite_core::mail::MailRegistry;

fn register(&self, registry: &mut Registry) {
    registry.add_mail_template("acme.blog::welcome", include_str!("../mail/welcome.htm"));
    registry.add_mail_layout("acme", include_str!("../mail/layouts/acme.htm"));
    registry.add_mail_partial("signature", include_str!("../mail/partials/signature.htm"));
}
```

```text
---
subject: Welcome, {{ name }}
layout: default
description: Sent when an account is made.
---
# Hello {{ name }}

Your account on **{{ app_name }}** is ready.

{% set body %}Sign in{% endset %}
{{ partial("button", url=link, body=body) }}
```

Part | Holds
--- | ---
Front matter | `subject`, `layout` (`default` unless set), `description`; a layout or partial has `name`.
Body | A template's body, written as Markdown; a layout's or partial's, as HTML.

The plain-text part is made from the body, with each partial's text form. A
message that needs its own text part registers a `.txt` beside the `.htm`:

```rust
registry.add_mail_template_with_text(
    "acme.blog::welcome",
    include_str!("../mail/welcome.htm"),
    include_str!("../mail/welcome.txt"),
);
```

```text
Welcome {{ name }}.

{{ partial("button", url=link, body="Sign in") }}
```

A layout's text wrapper and a partial's text form register the same way
(`add_mail_layout_with_text`, `add_mail_partial_with_text`). A layout's CSS
goes in a `<style>` element in its HTML, reading the brand as
`{{ brand.button_bg }}`.

The older form, a `key = "value"` header and sections split by a line of
`==` (text, HTML, CSS), still reads and is logged as deprecated.

A layout receives `content`, `subject`, `app_name`, `css` and `brand_css`. An undefined variable renders empty. A template edited in the admin keeps its edit until it is reset to the file.

Template | Sent by
--- | ---
`laterite::test` | The Mail settings' Send test and `lat mail test`.
`laterite.auth::invite` | Creating an operator; `name`, `username`, `link`, `expires`.
`laterite.auth::reset` | The Forgot your password page; `name`, `username`, `link`, `expires`.

Partial | Arguments
--- | ---
`button` | `url`, `body`
`panel`, `table`, `subcopy` | `body`, Markdown
`header`, `footer` | `body`, `url` (header only)

## Configure the transport

```toml
# config/default.toml
[mail]
driver = "smtp"            # smtp | log | stub | a registered driver
from = "Acme <no-reply@acme.example>"
# to = "dev@acme.example"  # every message goes here while set

[mail.smtp]
host = "smtp.acme.example"
port = 587
encryption = "auto"        # auto | starttls | tls | none
username = "apikey"
password = ""              # or LAT__MAIL__SMTP__PASSWORD
timeout_seconds = 30
```

Key | Description
--- | ---
`mail.driver` | `smtp` or `sendmail` (the `smtp` feature of `laterite-core`, on in `lateritecmf`), `log` (kept in the mail log, nothing leaves), `stub` (kept in memory) or a driver a module registered. Default `log`.
`mail.from` | The sender. Default `Laterite <no-reply@localhost>`.
`mail.to` | A development override: every message goes to this address instead of its recipients.
`mail.smtp.*` | The server, port, encryption, credentials and timeout.

`encryption` | Port 465 | Port 587 | Another port
--- | --- | --- | ---
`auto` | TLS from the start | STARTTLS | STARTTLS; none for `localhost`
`starttls` | TLS from the start | STARTTLS | STARTTLS
`tls` | TLS from the start | STARTTLS | TLS from the start
`none` | None | None | None

The Mail settings under **Settings → System → Mail** lay over these: a blank field keeps the configured value, the password is sealed under the application key, and a save switches the transport at once. Gated by `backend.manage_mail`.

```bash
lat mail test ada@acme.example
```

**Send a test message to me** on the settings screen mails the signed-in operator the built-in `laterite::test` template and shows the driver's error when it fails.

## Edit templates in the admin

```yaml
# a role's permissions
- backend.manage_mail_templates
- backend.manage_mail
```

Permission | Grants
--- | ---
`backend.manage_mail_templates` | **Settings → System → Mail Templates**: the templates, layouts and partials with a preview, a test send to the signed-in operator, Reset to the file, Delete for one no file registers, and New; **Mail Branding**: the colours every layout reads, with a preview on the test template.
`backend.manage_mail` | **Mail** (the sender and transport, Send a test message) and **Mail Log**: the messages the `log` driver kept, each as text and as HTML, with Clear.

Brand colour | Layout property
--- | ---
Page background, content background, panel background | `brand.body_bg`, `brand.content_bg`, `brand.panel_bg`
Header text, headings, text, muted text, footer text | `brand.header_color`, `brand.heading_color`, `brand.text_color`, `brand.muted_color`, `brand.footer_color`
Links, button, button text, borders | `brand.link_color`, `brand.button_bg`, `brand.button_text_color`, `brand.border_color`

## Register a driver

```rust
use laterite_core::mail::{MailDriverReg, MailRegistry, Mailer};

fn register(&self, registry: &mut Registry) {
    registry.add_mail_driver(MailDriverReg::new("acme-http", |config, _db| {
        Ok(Arc::new(AcmeHttp::new(&config.smtp.username)))
    }));
}
```

A driver implements `Mailer`: a `name()` and `deliver(&Envelope)`; `mail.driver = "acme-http"` or the settings screen selects it.

## Give a driver its own settings

```rust
use laterite_core::mail::{MailDriverField, MailDriverReg, MailRegistry};
use laterite_core::t;

registry.add_mail_driver(
    MailDriverReg::with_options("acme-http", |_config, options, _db| {
        let domain = options.get("domain").cloned().unwrap_or_default();
        let key = options.get("key").cloned().unwrap_or_default();
        Ok(Arc::new(AcmeHttp::new(domain, key)))
    })
    .label(t!("Acme Mail"))
    .field(MailDriverField::new("domain", t!("Sending domain")))
    .field(MailDriverField::new("key", t!("API key")).secret().help(t!("From the Acme console."))),
);
```

Builder | Description
--- | ---
`with_options(name, build)` | `build` also receives the values of the driver's fields, by key.
`.label(text)` | The driver's name under "Send through"; its code otherwise.
`.field(MailDriverField::new(key, label))` | A field on the Mail settings screen, shown while the driver is selected.
`MailDriverField::help(text)` | A line under the field.
`MailDriverField::secret()` | Stored sealed and never shown back.

## Send through sendmail

```toml
[mail]
driver = "sendmail"
```

Setting | Description
--- | ---
`mail.driver = "sendmail"`, or "Send through: Sendmail" | Each message is written to the server's own `sendmail -t -i`.
Sendmail path, on the settings screen | The program to run; blank runs `sendmail` from the path.
A program that exits non-zero, or is missing | The delivery fails with its error and is retried.

Needs the `smtp` feature of `laterite-core`, on in `lateritecmf`.
