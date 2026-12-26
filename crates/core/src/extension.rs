//! Extension points: how one module lets others plug into it when neither
//! is built against the other.
//!
//! The module that owns a point names it and documents the actions it calls
//! and the JSON each takes and answers. A module that plugs in registers an
//! [`Extension`] for that name. The owner reads what was registered and
//! calls it. An extension for a point nobody owns is never called.
//!
//! ```ignore
//! // The module that plugs in.
//! struct Card;
//!
//! #[async_trait]
//! impl Extension for Card {
//!     async fn call(&self, cx: &ExtensionCx<'_>, action: &str, input: Value) -> Result<Value, ExtensionError> {
//!         match action {
//!             "charge" => Ok(json!({ "id": charge(cx, input).await? })),
//!             _ => Err(ExtensionError::Unsupported),
//!         }
//!     }
//! }
//!
//! registry.add(ExtensionReg::new("acme.payments.gateway", "acme.card", t!("Card"), Arc::new(Card)));
//!
//! // The module that owns the point.
//! for gateway in extension::of(&registry, "acme.payments.gateway") {
//!     let receipt: Receipt = gateway.call_as(&cx, "charge", &order).await?;
//! }
//! ```

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::events::{Event, Events};
use crate::{Db, Queue, Registry, Text};

/// What an extension is given with each call.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct ExtensionCx<'a> {
    /// The database.
    pub db: &'a Db,
    /// The queue, for work done in a job.
    pub queue: Option<&'a Queue>,
    /// The event bus, to [`Signal`] the point's owner later.
    pub events: Option<&'a Events>,
    /// The settings the point's owner keeps for this extension, by name.
    pub settings: Option<&'a BTreeMap<String, String>>,
}

impl<'a> ExtensionCx<'a> {
    /// A call's context over `db`.
    pub fn new(db: &'a Db) -> Self {
        Self {
            db,
            queue: None,
            events: None,
            settings: None,
        }
    }

    /// With the queue.
    pub fn queue(mut self, queue: &'a Queue) -> Self {
        self.queue = Some(queue);
        self
    }

    /// With the event bus.
    pub fn events(mut self, events: &'a Events) -> Self {
        self.events = Some(events);
        self
    }

    /// With the settings kept for the extension.
    pub fn settings(mut self, settings: &'a BTreeMap<String, String>) -> Self {
        self.settings = Some(settings);
        self
    }

    /// The setting `name`, when it is kept and not empty.
    pub fn setting(&self, name: &str) -> Option<&'a str> {
        self.settings?
            .get(name)
            .map(String::as_str)
            .filter(|value| !value.trim().is_empty())
    }
}

/// Why an extension did not answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ExtensionError {
    /// The extension has no such action.
    #[error("the extension does not do that")]
    Unsupported,
    /// The extension will not do it, for a reason the point defines:
    /// `code` is one of the point's documented codes.
    #[error("{message}")]
    Refused {
        /// The point's code for the reason.
        code: String,
        /// The reason, in words.
        message: String,
    },
    /// What the extension relies on could not be reached or would not serve.
    #[error("unavailable: {0}")]
    Unavailable(String),
    /// What was sent or answered is not the JSON the point documents.
    #[error("the extension and its point disagree: {0}")]
    Shape(String),
    /// Anything else.
    #[error("{0}")]
    Failed(String),
}

impl ExtensionError {
    /// A refusal with one of the point's codes.
    pub fn refused(code: impl Into<String>, message: impl Into<String>) -> Self {
        ExtensionError::Refused {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// What a module plugs into a point.
#[async_trait]
pub trait Extension: Send + Sync + 'static {
    /// Does `action` with `input`, both as the point documents them.
    async fn call(
        &self,
        cx: &ExtensionCx<'_>,
        action: &str,
        input: Value,
    ) -> Result<Value, ExtensionError>;
}

/// An extension a module contributes to a point.
#[derive(Clone)]
#[non_exhaustive]
pub struct ExtensionReg {
    /// The point, as its owner names it: `acme.payments.gateway`.
    pub point: String,
    /// The extension's own code, a dotted `vendor.name`.
    pub code: String,
    /// What an administrator calls it.
    pub label: Text,
    /// What the point's owner reads before any call: the facts about the
    /// extension the point documents.
    pub about: Value,
    /// The extension.
    pub extension: Arc<dyn Extension>,
}

impl ExtensionReg {
    /// The extension `code` for `point`.
    pub fn new(
        point: impl Into<String>,
        code: impl Into<String>,
        label: Text,
        extension: Arc<dyn Extension>,
    ) -> Self {
        Self {
            point: point.into(),
            code: code.into(),
            label,
            about: Value::Null,
            extension,
        }
    }

    /// The facts the point's owner reads before any call.
    pub fn about(mut self, about: Value) -> Self {
        self.about = about;
        self
    }

    /// Calls `action` with `input` and reads the answer as `O`.
    pub async fn call_as<I: Serialize + Sync, O: DeserializeOwned>(
        &self,
        cx: &ExtensionCx<'_>,
        action: &str,
        input: &I,
    ) -> Result<O, ExtensionError> {
        let input =
            serde_json::to_value(input).map_err(|e| ExtensionError::Shape(e.to_string()))?;
        let answer = self.extension.call(cx, action, input).await?;
        serde_json::from_value(answer).map_err(|e| ExtensionError::Shape(e.to_string()))
    }
}

/// The extensions registered for `point`, in the order modules registered
/// them.
pub fn of(registry: &Registry, point: &str) -> Vec<ExtensionReg> {
    for_point(
        registry
            .contributions::<ExtensionReg>()
            .into_iter()
            .map(|c| c.item),
        point,
    )
}

/// Those of `registered` that are for `point`.
pub fn for_point<'a>(
    registered: impl IntoIterator<Item = &'a ExtensionReg>,
    point: &str,
) -> Vec<ExtensionReg> {
    registered
        .into_iter()
        .filter(|reg| reg.point == point)
        .cloned()
        .collect()
}

/// Word from an extension to its point's owner, outside any call: a payment
/// settled, a message delivered. The owner listens and keeps those for its
/// point.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Signal {
    /// The point.
    pub point: String,
    /// The extension's code.
    pub extension: String,
    /// What happened, one of the names the point documents.
    pub name: String,
    /// The details, as the point documents them.
    pub data: Value,
}

impl Signal {
    /// The signal `name` from `extension` to the owner of `point`.
    pub fn new(
        point: impl Into<String>,
        extension: impl Into<String>,
        name: impl Into<String>,
        data: Value,
    ) -> Self {
        Self {
            point: point.into(),
            extension: extension.into(),
            name: name.into(),
            data,
        }
    }
}

impl Event for Signal {
    const NAME: &'static str = "core.extension.signal";
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Echo;

    #[async_trait]
    impl Extension for Echo {
        async fn call(
            &self,
            cx: &ExtensionCx<'_>,
            action: &str,
            input: Value,
        ) -> Result<Value, ExtensionError> {
            match action {
                "echo" => Ok(json!({ "said": input["say"], "key": cx.setting("key") })),
                "refuse" => Err(ExtensionError::refused("closed", "Closed today.")),
                _ => Err(ExtensionError::Unsupported),
            }
        }
    }

    #[derive(Deserialize)]
    struct Said {
        said: String,
        key: Option<String>,
    }

    #[tokio::test]
    async fn a_point_reads_its_extensions_and_calls_them() {
        let mut registry = Registry::new();
        registry.set_owner(crate::ModuleId::new("acme.app"));
        registry.add(
            ExtensionReg::new(
                "acme.point",
                "acme.echo",
                Text::dynamic("Echo"),
                Arc::new(Echo),
            )
            .about(json!({ "loud": true })),
        );
        registry.add(ExtensionReg::new(
            "acme.other",
            "acme.echo",
            Text::dynamic("Echo"),
            Arc::new(Echo),
        ));
        let found = of(&registry, "acme.point");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].about["loud"], true);
        assert!(of(&registry, "acme.nobody").is_empty());

        let (db, _guard) = crate::testing::connect_test(&[]).await;
        let mut settings = BTreeMap::new();
        settings.insert("key".to_string(), "k1".to_string());
        let cx = ExtensionCx::new(&db).settings(&settings);
        let said: Said = found[0]
            .call_as(&cx, "echo", &json!({ "say": "hello" }))
            .await
            .unwrap();
        assert_eq!(
            (said.said.as_str(), said.key.as_deref()),
            ("hello", Some("k1"))
        );

        let refused = found[0]
            .call_as::<_, Value>(&cx, "refuse", &json!({}))
            .await;
        assert!(matches!(refused, Err(ExtensionError::Refused { code, .. }) if code == "closed"));
        let unknown = found[0].call_as::<_, Value>(&cx, "dance", &json!({})).await;
        assert_eq!(unknown, Err(ExtensionError::Unsupported));
        // An answer that is not what the point reads is told apart.
        let wrong = found[0]
            .call_as::<_, Vec<i64>>(&cx, "echo", &json!({}))
            .await;
        assert!(matches!(wrong, Err(ExtensionError::Shape(_))));
    }
}
