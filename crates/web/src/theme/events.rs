//! What the theme editor announces: a template saved, a template deleted.

use laterite_core::Event;
use serde::{Deserialize, Serialize};

use super::{Kind, Template};

/// A theme's template was created, saved or restored from a revision.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TemplateSaved {
    /// Code of the theme the template belongs to.
    pub theme: String,
    /// Whether that theme is the one the site serves.
    pub active: bool,
    /// What the template is: `page`, `layout`, `partial`, `content` or `asset`.
    pub kind: String,
    /// The template's path within its kind, such as `about.htm`.
    pub path: String,
    /// The address a page serves at; `None` for every other kind.
    pub url: Option<String>,
    /// Username of the user who saved it.
    pub by: String,
}

impl Event for TemplateSaved {
    const NAME: &'static str = "theme.template.saved";
}

/// A theme's template was deleted.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TemplateDeleted {
    /// Code of the theme the template belonged to.
    pub theme: String,
    /// Whether that theme is the one the site serves.
    pub active: bool,
    /// What the template was: `page`, `layout`, `partial`, `content` or `asset`.
    pub kind: String,
    /// The template's path within its kind.
    pub path: String,
    /// The address a page served at; `None` for every other kind.
    pub url: Option<String>,
    /// Username of the user who deleted it.
    pub by: String,
}

impl Event for TemplateDeleted {
    const NAME: &'static str = "theme.template.deleted";
}

/// The address `template` serves at, when it is a page with one set.
fn url_of(template: &Template) -> Option<String> {
    (template.kind == Kind::Page)
        .then(|| template.settings.get("url")?.as_str().map(str::to_string))
        .flatten()
        .filter(|url| !url.is_empty())
}

impl TemplateSaved {
    /// `template` of the theme `theme` was saved by `by`.
    pub fn new(theme: &str, active: bool, template: &Template, by: &str) -> Self {
        Self {
            theme: theme.to_string(),
            active,
            kind: template.kind.as_str().to_string(),
            path: template.path.clone(),
            url: url_of(template),
            by: by.to_string(),
        }
    }
}

impl TemplateDeleted {
    /// `template` of the theme `theme` was deleted by `by`.
    pub fn new(theme: &str, active: bool, template: &Template, by: &str) -> Self {
        Self {
            theme: theme.to_string(),
            active,
            kind: template.kind.as_str().to_string(),
            path: template.path.clone(),
            url: url_of(template),
            by: by.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn template(kind: Kind, settings: serde_json::Value) -> Template {
        Template {
            id: 1,
            theme_id: 1,
            kind,
            path: "about.htm".to_string(),
            settings,
            markup: String::new(),
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn a_page_carries_its_address_and_nothing_else_does() {
        let page = template(Kind::Page, serde_json::json!({ "url": "/about" }));
        let saved = TemplateSaved::new("acme", true, &page, "ada");
        assert_eq!(saved.url.as_deref(), Some("/about"));
        assert_eq!(saved.kind, "page");
        let partial = template(Kind::Partial, serde_json::json!({ "url": "/about" }));
        assert_eq!(
            TemplateDeleted::new("acme", false, &partial, "ada").url,
            None
        );
        let unset = template(Kind::Page, serde_json::json!({}));
        assert_eq!(TemplateSaved::new("acme", true, &unset, "ada").url, None);
    }
}
