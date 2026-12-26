# Extension Points

A plugin names a point; other plugins register extensions for it. Neither is built against the other.

## Plug into a point

```rust
use laterite_core::extension::{Extension, ExtensionCx, ExtensionError, ExtensionReg};

struct Card;

#[async_trait]
impl Extension for Card {
    async fn call(&self, cx: &ExtensionCx<'_>, action: &str, input: Value) -> Result<Value, ExtensionError> {
        match action {
            "charge" => {
                let key = cx.setting("api_key").ok_or_else(|| ExtensionError::Unavailable("no key".into()))?;
                let id = charge(key, &input).await?;
                Ok(json!({ "id": id }))
            }
            _ => Err(ExtensionError::Unsupported),
        }
    }
}

fn register(&self, registry: &mut Registry) {
    registry.add(
        ExtensionReg::new("acme.payments.gateway", "acme.card", t!("Card"), Arc::new(Card))
            .about(json!({ "currencies": ["INR", "USD"] })),
    );
}
```

Part | Gives
--- | ---
`point` | The point's name, as its owner documents it.
`code` | The extension's code, a dotted `vendor.name`.
`label` | The name an administrator reads.
`.about(json)` | Facts the owner reads before any call.
`extension` | The `Extension` that answers calls.

## Own a point

```rust
use laterite_core::extension::{self, ExtensionCx};

let gateways = extension::for_point(ctx.contributions::<ExtensionReg>(), "acme.payments.gateway");
let cx = ExtensionCx::new(ctx.db()).queue(ctx.queue()).settings(&settings);
for gateway in &gateways {
    let receipt: Receipt = gateway.call_as(&cx, "charge", &order).await?;
}
```

Name | Gives
--- | ---
`extension::for_point(registered, point)` | The extensions registered for `point`, in registration order.
`extension::of(&registry, point)` | The same, from a `Registry`.
`reg.call_as(&cx, action, &input)` | The answer, read as the type you name.
`reg.extension.call(&cx, action, json)` | The answer as JSON.
`ExtensionCx::new(db)` | A call's context.
`.queue(q)`, `.events(e)`, `.settings(map)` | The queue, the event bus and the settings you keep for the extension.
`cx.setting(name)` | One setting, when kept and not empty.

Document the point in the plugin's README: its name, each action with the JSON it takes and answers, the refusal codes, the signals.

## Answers

```rust
Ok(json!({ "id": "ch_1041" }))
Err(ExtensionError::refused("card_declined", "The card was declined."))
Err(ExtensionError::Unavailable("gateway timeout".into()))
Err(ExtensionError::Unsupported)
```

Error | Means
--- | ---
`Unsupported` | The extension has no such action.
`Refused { code, message }` | Refused for one of the point's documented codes.
`Unavailable(reason)` | What the extension relies on is down or will not serve.
`Shape(reason)` | The JSON sent or answered is not what the point documents.
`Failed(reason)` | Anything else.

## Signal the owner later

```rust
use laterite_core::extension::Signal;

events
    .emit(&Signal::new("acme.payments.gateway", "acme.card", "settled", json!({ "id": "ch_1041" })))
    .await;
```

```rust
#[async_trait]
impl Listener<Signal> for Settled {
    async fn handle(&self, cx: &EventCx<'_>, signal: &Signal) -> Result<(), EventError> {
        if signal.point == "acme.payments.gateway" && signal.name == "settled" {
            mark_paid(cx.db(), &signal.data).await?;
        }
        Ok(())
    }
}
```

The event is `core.extension.signal`.
