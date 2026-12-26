//! Sign-in mechanisms: the ways a person proves who they are that are not a
//! password kept here. A provider's redirect, a code sent to a phone, a
//! token a native SDK hands over.
//!
//! A mechanism says who the person is at the provider, as an
//! [`ExternalIdentity`]. It never issues a token and never touches a
//! principal: whoever hosts it resolves the identity (see
//! [`crate::identity`]) and issues what the caller receives.
//!
//! ```ignore
//! struct Sms;
//!
//! #[async_trait]
//! impl Mechanism for Sms {
//!     fn descriptor(&self) -> MechanismDescriptor {
//!         MechanismDescriptor::new("acme.sms", t!("Text message"), MechanismKind::Challenge)
//!             .setting(SettingField::new("sender", t!("Sender id")))
//!             .setting(SettingField::new("api_key", t!("API key")).secret())
//!     }
//!
//!     async fn begin(&self, cx: &MechanismCx<'_>, settings: &Settings, input: &Input) -> Result<Begin, MechanismError> {
//!         let phone = input.text("phone").ok_or_else(|| MechanismError::refused("Enter a phone number."))?;
//!         let id = send_code(settings, phone).await?;
//!         Ok(Begin::Challenge { id, hint: mask(phone) })
//!     }
//!
//!     async fn complete(&self, cx: &MechanismCx<'_>, settings: &Settings, input: &Input) -> Result<ExternalIdentity, MechanismError> {
//!         let phone = check_code(input.text("id"), input.text("code")).await?;
//!         Ok(ExternalIdentity::new("acme.sms", phone))
//!     }
//! }
//!
//! registry.add(MechanismReg::new(Arc::new(Sms)));
//! ```
//!
//! The settings a mechanism reads are given to it on every call. Where they
//! are kept, and how a secret among them is sealed, is the host's business.

use std::sync::Arc;

use async_trait::async_trait;
use laterite_core::{Db, Text};
use serde_json::{Map, Value};

use crate::identity::ExternalIdentity;

/// How a mechanism's flow runs, which tells a client what to draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MechanismKind {
    /// The person is sent to the provider and comes back with a code.
    Redirect,
    /// Something is sent to the person, who sends it back: a code by text
    /// message, a link by mail.
    Challenge,
    /// The device and the server exchange a ceremony: a passkey.
    Ceremony,
    /// A token a native SDK obtained is handed over and checked.
    Token,
}

impl MechanismKind {
    /// The kind as a client reads it: `redirect`, `challenge`, `ceremony`,
    /// `token`.
    pub fn as_str(self) -> &'static str {
        match self {
            MechanismKind::Redirect => "redirect",
            MechanismKind::Challenge => "challenge",
            MechanismKind::Ceremony => "ceremony",
            MechanismKind::Token => "token",
        }
    }
}

/// One setting a mechanism needs before it can run.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SettingField {
    /// The name the mechanism reads it by.
    pub name: String,
    /// What an administrator calls it.
    pub label: Text,
    /// Whether it must be kept sealed and never shown again.
    pub secret: bool,
    /// Whether the mechanism can run without it.
    pub required: bool,
    /// A line of help for the administrator.
    pub help: Option<Text>,
}

impl SettingField {
    /// A required setting read as `name`.
    pub fn new(name: impl Into<String>, label: Text) -> Self {
        Self {
            name: name.into(),
            label,
            secret: false,
            required: true,
            help: None,
        }
    }

    /// Kept sealed.
    pub fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    /// May be left empty.
    pub fn optional(mut self) -> Self {
        self.required = false;
        self
    }

    /// A line of help under the field.
    pub fn help(mut self, help: Text) -> Self {
        self.help = Some(help);
        self
    }
}

/// What a mechanism is: its id, its name, how it runs and what it needs.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MechanismDescriptor {
    /// The id, a dotted `vendor.name` for a module's own: it is also the
    /// `provider` of the identities it returns.
    pub id: String,
    /// What a person choosing how to sign in reads.
    pub label: Text,
    /// How its flow runs.
    pub kind: MechanismKind,
    /// The settings it needs.
    pub settings: Vec<SettingField>,
    /// The path under the host's sign-in address a provider sends the
    /// person back to, shown to the administrator to give the provider.
    pub callback_path: Option<String>,
}

impl MechanismDescriptor {
    /// A mechanism with no settings.
    pub fn new(id: impl Into<String>, label: Text, kind: MechanismKind) -> Self {
        Self {
            id: id.into(),
            label,
            kind,
            settings: Vec::new(),
            callback_path: None,
        }
    }

    /// Adds a setting.
    pub fn setting(mut self, field: SettingField) -> Self {
        self.settings.push(field);
        self
    }

    /// The path a provider sends the person back to.
    pub fn callback_path(mut self, path: impl Into<String>) -> Self {
        self.callback_path = Some(path.into());
        self
    }

    /// The required settings `settings` leaves empty, by name.
    pub fn missing(&self, settings: &Settings) -> Vec<&str> {
        self.settings
            .iter()
            .filter(|field| field.required)
            .filter(|field| {
                settings
                    .get(&field.name)
                    .and_then(Value::as_str)
                    .is_none_or(|value| value.trim().is_empty())
            })
            .map(|field| field.name.as_str())
            .collect()
    }
}

/// A mechanism's settings, by name, as the host read them.
pub type Settings = Map<String, Value>;

/// What a call to a mechanism knows of where it runs.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct MechanismCx<'a> {
    /// The database, for a mechanism that keeps its challenges there.
    pub db: &'a Db,
    /// The sign-in surface the person is signing in to, such as `user`.
    pub realm: &'a str,
    /// The address a provider sends the person back to, complete, when the
    /// mechanism declares a callback path.
    pub callback_url: Option<&'a str>,
    /// The address the request came from.
    pub ip: Option<&'a str>,
}

impl<'a> MechanismCx<'a> {
    /// The context of a call for `realm`.
    pub fn new(db: &'a Db, realm: &'a str) -> Self {
        Self {
            db,
            realm,
            callback_url: None,
            ip: None,
        }
    }

    /// The complete address a provider sends the person back to.
    pub fn callback_url(mut self, url: &'a str) -> Self {
        self.callback_url = Some(url);
        self
    }

    /// The address the request came from.
    pub fn ip(mut self, ip: Option<&'a str>) -> Self {
        self.ip = ip;
        self
    }
}

/// What a client sent with a call: a phone number, a code, a provider's
/// answer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Input(pub Map<String, Value>);

impl Input {
    /// The text sent as `name`, trimmed, when it is not empty.
    pub fn text(&self, name: &str) -> Option<&str> {
        self.0
            .get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
    }
}

/// What a mechanism answers when a sign-in starts.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Begin {
    /// Send the person to this address.
    Redirect(String),
    /// Something was sent to the person. `id` names the challenge for the
    /// call that completes it; `hint` says where it went, masked.
    Challenge {
        /// The challenge, to send back with the code.
        id: String,
        /// Where it went, such as `+91 ••••• ••780`.
        hint: String,
    },
    /// The options of a ceremony, for the device to answer.
    Ceremony(Value),
}

/// Why a mechanism did not answer with an identity.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MechanismError {
    /// The mechanism has no such step: a native token offered to one that
    /// takes none.
    #[error("this mechanism does not do that")]
    Unsupported,
    /// A required setting is missing.
    #[error("the mechanism is not set up: {0}")]
    NotConfigured(String),
    /// The person's input was wrong: a bad code, an expired challenge. The
    /// message is for them.
    #[error("{0}")]
    Refused(String),
    /// The provider could not be reached or would not serve. The host
    /// offers the person another mechanism; the message is for the log.
    #[error("the provider is unavailable: {0}")]
    Unavailable(String),
    /// Anything else. The message is for the log.
    #[error("{0}")]
    Failed(String),
}

impl MechanismError {
    /// A refusal the person reads.
    pub fn refused(message: impl Into<String>) -> Self {
        MechanismError::Refused(message.into())
    }
}

/// A way to sign in beside a password.
#[async_trait]
pub trait Mechanism: Send + Sync + 'static {
    /// What the mechanism is.
    fn descriptor(&self) -> MechanismDescriptor;

    /// Starts a sign-in: where to send the person, or what was sent to them.
    async fn begin(
        &self,
        cx: &MechanismCx<'_>,
        settings: &Settings,
        input: &Input,
    ) -> Result<Begin, MechanismError>;

    /// Finishes a sign-in with what came back: a provider's code, the code
    /// the person typed, a ceremony's answer.
    async fn complete(
        &self,
        cx: &MechanismCx<'_>,
        settings: &Settings,
        input: &Input,
    ) -> Result<ExternalIdentity, MechanismError>;

    /// Checks a token a native SDK obtained on the device. Default: the
    /// mechanism takes none.
    async fn verify_native_token(
        &self,
        cx: &MechanismCx<'_>,
        settings: &Settings,
        token: &str,
    ) -> Result<ExternalIdentity, MechanismError> {
        let _ = (cx, settings, token);
        Err(MechanismError::Unsupported)
    }

    /// Tells the provider the person's account here is gone, where a
    /// provider asks to be told. Default: nothing to tell.
    async fn revoke(
        &self,
        cx: &MechanismCx<'_>,
        settings: &Settings,
        identity: &ExternalIdentity,
    ) -> Result<(), MechanismError> {
        let _ = (cx, settings, identity);
        Ok(())
    }
}

/// A mechanism a module contributes:
/// `registry.add(MechanismReg::new(Arc::new(Sms)))`.
#[derive(Clone)]
#[non_exhaustive]
pub struct MechanismReg {
    /// The mechanism.
    pub mechanism: Arc<dyn Mechanism>,
}

impl MechanismReg {
    /// Registers `mechanism`.
    pub fn new(mechanism: Arc<dyn Mechanism>) -> Self {
        Self { mechanism }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laterite_core::t;

    #[test]
    fn a_descriptor_names_the_required_settings_left_empty() {
        let descriptor =
            MechanismDescriptor::new("acme.sms", t!("Text message"), MechanismKind::Challenge)
                .setting(SettingField::new("sender", t!("Sender id")))
                .setting(SettingField::new("api_key", t!("API key")).secret())
                .setting(SettingField::new("region", t!("Region")).optional());
        let mut settings = Settings::new();
        settings.insert("sender".into(), Value::String("ACME".into()));
        settings.insert("api_key".into(), Value::String("  ".into()));
        assert_eq!(descriptor.missing(&settings), ["api_key"]);
        settings.insert("api_key".into(), Value::String("k".into()));
        assert!(descriptor.missing(&settings).is_empty());
        assert_eq!(descriptor.kind.as_str(), "challenge");
    }

    #[test]
    fn input_reads_trimmed_text() {
        let mut sent = Map::new();
        sent.insert("code".into(), Value::String(" 4821 ".into()));
        sent.insert("empty".into(), Value::String("  ".into()));
        let input = Input(sent);
        assert_eq!(input.text("code"), Some("4821"));
        assert_eq!(input.text("empty"), None);
        assert_eq!(input.text("absent"), None);
    }
}
