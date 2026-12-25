//! Problem details: one shape for an error a program reads (RFC 9457).
//!
//! ```
//! use laterite_core::problem::Problem;
//!
//! let problem = Problem::new(404, "Not found")
//!     .kind("https://acme.example/problems/no-such-order")
//!     .detail("There is no order 42.")
//!     .with("order", 42);
//! assert_eq!(problem.to_json()["status"], 404);
//! ```

use serde::{Deserialize, Serialize};

/// The media type a problem is sent as.
pub const CONTENT_TYPE: &str = "application/problem+json";

/// An error as RFC 9457 lays it out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Problem {
    /// A URI naming the kind of problem; `about:blank` when the status says
    /// it all.
    #[serde(rename = "type")]
    pub kind: String,
    /// A short name for the kind of problem, the same every time it occurs.
    pub title: String,
    /// The HTTP status the problem is answered with.
    pub status: u16,
    /// What went wrong this time, for a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// A URI naming this occurrence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    /// Further members, beside the five the standard names.
    #[serde(flatten)]
    pub extensions: serde_json::Map<String, serde_json::Value>,
}

impl Problem {
    /// A problem answered with `status`, titled `title`.
    pub fn new(status: u16, title: impl Into<String>) -> Self {
        Self {
            kind: "about:blank".to_string(),
            title: title.into(),
            status,
            detail: None,
            instance: None,
            extensions: serde_json::Map::new(),
        }
    }

    /// Of the kind the URI `kind` names.
    pub fn kind(mut self, kind: impl Into<String>) -> Self {
        self.kind = kind.into();
        self
    }

    /// With what went wrong this time.
    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Naming this occurrence by the URI `instance`.
    pub fn instance(mut self, instance: impl Into<String>) -> Self {
        self.instance = Some(instance.into());
        self
    }

    /// With a further member `name`. The five the standard names are left as
    /// they are.
    pub fn with(mut self, name: impl Into<String>, value: impl Into<serde_json::Value>) -> Self {
        let name = name.into();
        if !["type", "title", "status", "detail", "instance"].contains(&name.as_str()) {
            self.extensions.insert(name, value.into());
        }
        self
    }

    /// The problem as the JSON it is sent as.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_problem_writes_the_standard_members_and_its_own() {
        let problem = Problem::new(403, "Forbidden")
            .detail("This needs the permission acme.events.create.")
            .with("permission", "acme.events.create")
            .with("status", 200);
        let json = problem.to_json();
        assert_eq!(json["type"], "about:blank");
        assert_eq!(json["title"], "Forbidden");
        assert_eq!(json["status"], 403);
        assert_eq!(json["permission"], "acme.events.create");
        assert!(json.get("instance").is_none());
        let back: Problem = serde_json::from_value(json).unwrap();
        assert_eq!(back, problem);
    }
}
