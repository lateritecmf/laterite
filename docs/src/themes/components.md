# Components

A module ships a component; a page or layout attaches it in its settings under `components`, keyed by the alias the template reads it as.

```rust
use lateritecmf::web::theme::component::{
    Component, ComponentContext, ComponentOutput, ComponentReg, PropertyDef, PropertyKind,
};
use lateritecmf::web::theme::ThemeError;
use std::sync::Arc;

struct Posts;

#[lateritecmf::core::strata::async_trait]
impl Component for Posts {
    fn properties(&self) -> Vec<PropertyDef> {
        vec![
            PropertyDef::new("limit", "How many", PropertyKind::Number).default(5),
            PropertyDef::new("slug", "Slug", PropertyKind::Text),
        ]
    }
    async fn run(&self, cx: &ComponentContext<'_>) -> Result<ComponentOutput, ThemeError> {
        let limit = cx.properties["limit"].as_u64().unwrap_or(5);
        let items = load_posts(cx.db, limit).await?;
        Ok(ComponentOutput::data(serde_json::json!({ "items": items }))
            .inject("site_name", "Acme"))
    }
}

fn register(&self, registry: &mut Registry) {
    registry.add(ComponentReg::new("acme.posts", "Posts", Arc::new(Posts)));
}
```

```json
{
  "url": "/blog/:slug",
  "layout": "default",
  "components": {
    "post": { "component": "acme.posts", "limit": 1, "slug": "{{ :slug }}" },
    "latest": { "component": "acme.posts" }
  }
}
```

```jinja
<h1>{{ post.items[0].title }}</h1>
{% for item in latest.items %}<li>{{ item.title }}</li>{% endfor %}
<footer>{{ site_name }}</footer>
```

Name | Gives
--- | ---
`properties()` | The properties an attachment may set, with kind, required and default; the save refuses an unknown component, an undeclared property, a wrong kind or a missing required one.
`run()` | `ComponentOutput::data`, read under the alias, and `.inject(name, value)` for the page scope.
`cx.properties` | The attached values, `{{ :name }}` resolved from the URL and defaults filled.
`cx.db`, `cx.params`, `cx.path`, `cx.theme`, `cx.preview` | The request.

A layout's components run first, then the page's; a page alias replaces a layout's.

## Offer a page in another format

```rust
use laterite_web::theme::component::AlternateReg;

fn register(&self, registry: &mut Registry) {
    registry.add(AlternateReg::new("md", "text/markdown; charset=utf-8"));
}

async fn run(&self, cx: &ComponentContext<'_>) -> Result<ComponentOutput, ThemeError> {
    let post = posts::find(cx.db, cx.properties["slug"].as_str().unwrap_or("")).await?;
    Ok(ComponentOutput::data(json!({ "post": post }))
        .alternate("md", format!("# {}\n\n{}\n", post.title, post.body)))
}
```

```bash
curl https://acme.test/news/first        # the page, with: Link: </news/first.md>; rel="alternate"; type="text/markdown"
curl https://acme.test/news/first.md     # the body the component offered, as text/markdown
```

Name | Gives
--- | ---
`AlternateReg::new(extension, content_type)` | A format any page may offer, asked for by the extension after the page's address.
`.alternate(extension, body)` | This page in that format. A page that offers none answers 404 at the address with the extension.

## Add response headers

```rust
use laterite_web::theme::component::PageHeaderReg;

// One page, from its component.
Ok(ComponentOutput::data(json!({ "post": post })).header("x-robots-tag", "noarchive"))

// Every page, from a module.
registry.add(PageHeaderReg::new(|path| {
    vec![("link".to_string(), "</llms.txt>; rel=\"describedby\"".to_string())]
}));
```

Name | Gives
--- | ---
`.header(name, value)` | A header on this page's response. A second value under one name is sent beside the first.
`PageHeaderReg::new(f)` | The headers `f` answers with for a page's path, on every page the theme serves.

`Content-Type`, `Content-Length`, `Set-Cookie`, `Cache-Control` and `Content-Security-Policy` are the page's own and are left as they are.

## Set the page's meta fields

```rust
Ok(ComponentOutput::data(json!({ "name": member.name }))
    .title(format!("{}: Acme", member.name))
    .description(member.summary.clone())
    .image(member.photo_url.clone())
    .robots("noindex"))
```

Name | Sets
--- | ---
`.title(text)` | The page's title, in place of its `title` and `meta_title`.
`.description(text)` | The page's description.
`.image(url)` | The image the page is shared with.
`.robots(directive)` | The page's `robots` directive.

With several components on a page, the first to set a field keeps it.

## Ship markup with a component

A component may ship markup; a theme overrides it per alias:

```rust
fn markup(&self) -> Option<&'static str> {
    Some("<ul>{% for item in component.items %}<li>{{ item.title }}</li>{% endfor %}</ul>")
}
```

```jinja
{{ component('latest') }}
```

Name | Gives
--- | ---
`component(<alias>)` | The theme's `partials/<alias>/default.htm`, else the component's own markup, with the data as `component` and under the alias, beside `this` and `head`.

## Offer a component as a snippet

`ComponentReg::snippet` lists the component in the editors' Insert menu; see [Snippets](snippets.md#back-a-snippet-with-a-component).

## Build a static site with components

`build::build_with` takes the registered components for a static build; see [Static Build](static-build.md#build-from-the-application).
