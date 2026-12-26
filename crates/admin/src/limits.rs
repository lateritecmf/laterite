//! A backend user's limits: for each role they hold and each kind of scope a
//! module registered, the values that role reaches in their hands. Empty
//! means the role reaches every record.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Form};
use laterite_auth::AuthenticatedUser;
use laterite_core::{t, Text};
use serde_json::{json, Value};

use crate::form::{FormField, ValueForm};
use crate::html::Markup;
use crate::session::{FlashLevel, SessionHandle};
use crate::{AdminError, AdminState, PageHead, Shell};

const MANAGE_USERS: &str = "backend.manage_users";

/// The page's body: a note when there is nothing to set, else the form.
#[derive(askama::Template)]
#[template(path = "limits_body.html")]
struct LimitsBody {
    note: Option<String>,
    action: String,
    csrf: String,
    /// The fields, rendered by their types.
    fields: String,
    save: String,
    back: String,
    cancel: String,
}

/// One limit the screen edits: a role in this person's hands, for one kind.
struct Slot {
    /// The field's name on the form.
    name: String,
    role_id: i64,
    kind: String,
}

/// The form for `roles` over every registered kind, with what each field
/// stands for.
fn fields(
    state: &AdminState,
    roles: &[(i64, String)],
    said: &dyn Fn(&Text) -> String,
) -> (Vec<FormField>, Vec<Slot>) {
    let mut fields = Vec::new();
    let mut slots = Vec::new();
    for (role_id, role_name) in roles {
        for (at, kind) in state.access.kinds().iter().enumerate() {
            let name = format!("limit_{role_id}_{at}");
            let value = match kind.option_source() {
                Some(source) => FormField::reference("value", kind.label(), source),
                None => FormField::text("value", kind.label()),
            };
            fields.push(
                FormField::repeater(
                    &name,
                    Text::dynamic(format!("{role_name}: {}", said(&kind.label()))),
                    vec![value],
                )
                .help(t!(
                    "What this role reaches in this person's hands. Leave empty and it reaches every record."
                )),
            );
            slots.push(Slot {
                name,
                role_id: *role_id,
                kind: kind.code().to_string(),
            });
        }
    }
    (fields, slots)
}

/// The roles `user_id` holds, with their names.
async fn roles_of(state: &AdminState, user_id: i64) -> Result<Vec<(i64, String)>, AdminError> {
    let held = laterite_auth::store::user_role_ids(&state.db, user_id).await?;
    Ok(laterite_auth::store::list_roles(&state.db)
        .await?
        .into_iter()
        .filter(|role| held.contains(&role.id))
        .map(|role| (role.id, role.name))
        .collect())
}

fn form(state: &AdminState, fields: &[FormField]) -> Result<ValueForm, AdminError> {
    ValueForm::new(
        fields,
        state.field_types.clone(),
        state.overrides.clone(),
        "backend.limits",
    )
    .map_err(|e| AdminError::Internal(anyhow::anyhow!("the limits form: {e:?}")))
}

/// `GET {admin}/users/{id}/limits`.
pub(crate) async fn show(
    State(state): State<AdminState>,
    Extension(editor): Extension<AuthenticatedUser>,
    Extension(shell): Extension<Shell>,
    Path(id): Path<String>,
) -> Result<Response, AdminError> {
    editor
        .require(MANAGE_USERS)
        .map_err(|_| AdminError::Forbidden)?;
    let target: i64 = id.parse().map_err(|_| AdminError::NotFound)?;
    let user = laterite_auth::store::find_user_by_id(&state.db, target)
        .await?
        .ok_or(AdminError::NotFound)?;
    let roles = roles_of(&state, target).await?;
    let (fields, slots) = fields(&state, &roles, &|text| shell.tt(text));
    let held = laterite_auth::limits::of_user(&state.db, target).await?;
    let mut stored = serde_json::Map::new();
    for slot in &slots {
        let rows: Vec<Value> = held
            .get(&slot.role_id)
            .and_then(|kinds| kinds.get(&slot.kind))
            .map(|values| values.iter().map(|v| json!({ "value": v })).collect())
            .unwrap_or_default();
        stored.insert(slot.name.clone(), Value::Array(rows));
    }
    let note = if user.is_superuser {
        Some(shell.t("A superuser reaches everything; limits do not apply."))
    } else if slots.is_empty() {
        Some(shell.t(
            "Nothing to limit yet: this person holds no role, or no module offers a way to limit one.",
        ))
    } else {
        None
    };
    // The scripts the fields' controls need go with the page.
    let (rendered, assets) = match note {
        Some(_) => (String::new(), Vec::new()),
        None => {
            let value_form = form(&state, &fields)?;
            (
                value_form
                    .render(&Value::Object(stored), &shell)
                    .into_string(),
                value_form.assets(),
            )
        }
    };
    let body = Markup::from_template(&LimitsBody {
        note,
        action: format!("{}/users/{id}/limits", state.admin_path),
        csrf: shell.csrf_token().to_string(),
        fields: rendered,
        save: shell.t("Save"),
        back: format!("{}/users/{id}/edit", state.admin_path),
        cancel: shell.t("Cancel"),
    })
    .map_err(|e| AdminError::Internal(anyhow::anyhow!("the limits page: {e}")))?;
    let head = PageHead::new(Text::dynamic(format!(
        "{}: {}",
        shell.t("Limits"),
        user.username
    )))
    .assets(&assets);
    Ok(shell.page_with(head, body))
}

/// `POST {admin}/users/{id}/limits`.
pub(crate) async fn save(
    State(state): State<AdminState>,
    Extension(editor): Extension<AuthenticatedUser>,
    Extension(session): Extension<SessionHandle>,
    Path(id): Path<String>,
    Form(data): Form<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    editor
        .require(MANAGE_USERS)
        .map_err(|_| AdminError::Forbidden)?;
    let target: i64 = id.parse().map_err(|_| AdminError::NotFound)?;
    let user = laterite_auth::store::find_user_by_id(&state.db, target)
        .await?
        .ok_or(AdminError::NotFound)?;
    // Nobody widens or narrows their own reach.
    if editor.user.id == target && !editor.user.is_superuser {
        return Err(AdminError::Forbidden);
    }
    let roles = roles_of(&state, target).await?;
    let (fields, slots) = fields(&state, &roles, &|_| String::new());
    let here = format!("{}/users/{id}/limits", state.admin_path);
    let collected = match form(&state, &fields)?.collect(&data) {
        Ok(collected) => collected,
        Err(text) => {
            session.push_flash(FlashLevel::Error, text);
            return Ok(Redirect::to(&here).into_response());
        }
    };
    let mut summary = serde_json::Map::new();
    for slot in &slots {
        let values: Vec<String> = collected
            .get(&slot.name)
            .and_then(|rows| rows.as_array())
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| match row.get("value") {
                        Some(Value::String(text)) => Some(text.trim().to_string()),
                        Some(Value::Number(number)) => Some(number.to_string()),
                        _ => None,
                    })
                    .filter(|value| !value.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        laterite_auth::limits::set(&state.db, target, slot.role_id, &slot.kind, &values).await?;
        if !values.is_empty() {
            summary.insert(format!("{}:{}", slot.role_id, slot.kind), json!(values));
        }
    }
    crate::audit::record(
        &state,
        &editor,
        "backend.user.limits",
        Some("backend_user"),
        Some(&id),
        Some(&user.username),
        Some(&Value::Object(summary).to_string()),
    )
    .await;
    session.push_flash(FlashLevel::Success, t!("Limits saved."));
    Ok(Redirect::to(&here).into_response())
}
