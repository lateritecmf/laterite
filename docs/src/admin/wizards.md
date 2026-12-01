# Wizards

A wizard is a "Set up" button that opens a dialog of steps grouped into phases:
instructions, a screenshot, links, values to copy, the fields a step asks for, and a check
before Next. Finish hands everything entered to the module.

```rust
use laterite_admin::wizard::{Wizard, WizardStep, WizardCheckReg, WizardFinishReg};

registry.add_wizard(
    Wizard::new("acme.shop.connect", "Connect the shop", "acme.shop.connect")
        .permission("acme.shop.manage")
        .step(
            WizardStep::new("hook", "Register this site")
                .group("Shop")
                .text("Paste this address under the shop's webhooks.")
                .copy("Callback URL", "{module}/callback"),
        )
        .step(
            WizardStep::new("key", "Paste the key")
                .text("Open the shop's settings and copy its key.")
                .image("acme/wizard/key.png", "The shop's settings page with the key field")
                .link("Shop settings", "https://shop.acme.example/settings")
                .field(FormField::of("key", "Key", "sensitive").required())
                .check("acme.shop.key_works"),
        )
        .step(
            WizardStep::new("site", "This site's address")
                .group("Site")
                .field(FormField::text("url", "Address").default_value("{site}")),
        ),
);
registry.add_wizard_check(WizardCheckReg::new("acme.shop.key_works", Arc::new(KeyWorks)));
registry.add_wizard_finish(WizardFinishReg::new("acme.shop.connect", Arc::new(Connect)));
```

Builder | Description
--- | ---
`Wizard::new(key, title, finish)` | A wizard at `{admin}/wizards/{key}`, finished by the `WizardFinish` registered as `finish`.
`.permission(code)` | Needed to open it; without it the address is not found.
`.step(step)` | A step after the others.
`WizardStep::new(key, title)` | A step, titled `title`.
`.group(name)` | Starts the phase `name` at this step, shown as a tab; the steps after it stay in it until another names a new one. A finished phase's tab goes back to it.
`.text(paragraph)` | A paragraph of instructions.
`.image(asset_key, alt)` | A screenshot from an asset the module contributed.
`.link(label, url)` | An `https` link, opened in a new tab.
`.copy(label, value)` | A value shown read-only with a Copy button.
`.field(field)` | A field, as a settings form takes it; `.required()` must be filled before Next.
`.check(name)` | The `WizardCheck` registered as `name`, run before Next.

Placeholder | Filled with
--- | ---
`{site}` | The site's address, from `app.url` (`https://acme.com`).
`{admin}` | The admin's address (`https://acme.com/admin`).
`{module}` | The owning module's admin address, with any `[backend.paths]` move (`https://acme.com/admin/acme/shop`).

Placeholders fill a `.copy` value and a field's `default_value`. A field's default shows until
the step is answered.

## Check a step

```rust
struct KeyWorks;

#[async_trait]
impl WizardCheck for KeyWorks {
    async fn check(&self, cx: &WizardCx<'_>, values: &mut Map<String, Value>) -> Result<(), Text> {
        let key = cx.secret(values, "key").unwrap_or_default();
        let shop = acme::api::whoami(key).await.map_err(|_| t!("That key was refused."))?;
        values.insert("shop".into(), shop.name.into());
        Ok(())
    }
}
```

Returned | Result
--- | ---
`Ok(())` | The next step; values the check inserted reach the later steps and the finish.
`Err(text)` | The same step, with `text` above its fields.

## Finish

```rust
struct Connect;

#[async_trait]
impl WizardFinish for Connect {
    async fn finish(&self, cx: &WizardCx<'_>, values: &Map<String, Value>) -> Result<WizardDone, Text> {
        acme::shops::create(cx.db, values).await.map_err(|_| t!("The shop could not be saved."))?;
        Ok(WizardDone::new(t!("Shop connected.")).redirect("/acme/shops"))
    }
}
```

`WizardCx` | Holds
--- | ---
`db` | The database.
`user` | Who is going through the wizard.
`wizard` | The wizard's key.
`secret(values, name)` | The value typed into the `sensitive` field `name`; `values` holds it sealed.
`crypt()` | The application's key, to store a secret.

Finish is recorded in the audit log as `backend.wizard.finish`. Without a redirect, the
page it was opened from shows again with the message.

## Open it

```rust
SettingsItem::new("acme.shop", "Shop", fields).wizard("Set up the shop", "acme.shop.connect")
```

```html
<a class="lat-btn lat-btn--primary" href="{{ shell.base }}/wizards/acme.shop.connect" data-lat-wizard>Set up the shop</a>
```

A link carrying `data-lat-wizard` opens the steps in a dialog. Without a script it opens them
as a page.

## Show it is set up

```rust
use laterite_admin::wizard::{WizardState, WizardStatus, WizardStatusCx, WizardStatusReg};

struct ShopConnected;

#[async_trait]
impl WizardStatus for ShopConnected {
    async fn status(&self, cx: &WizardStatusCx<'_>) -> Option<WizardState> {
        let shop = acme::shop::connected(cx.db).await?;
        Some(WizardState::new(format!("Connected to {}", shop.name)).again("Reconnect the shop"))
    }
}

registry.add_wizard_status(WizardStatusReg::new("acme.shop.connect", Arc::new(ShopConnected)));
```

`WizardState` | Description
--- | ---
`new(summary)` | Set up; the settings screen shows `summary` beside a key.
`again(label)` | The button's label once set up. Default "Run setup again".

`WizardStatusCx` | Holds
--- | ---
`db` | The database.
`crypt()` | The application's key, to open what the wizard stored.

`None` keeps the button as registered.

A wizard with no steps, a step naming a check nobody registered, a finish nobody registered,
two steps with one key, two statuses for one wizard, a status for no wizard, or a link that is not `https`, aborts the start.
