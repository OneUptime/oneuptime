//! The scopes an OpenID Connect provider is saved with name `openid`: without it the identity
//! provider signs nobody in, and only whoever tried to sign in would learn so.
//!
//! A project's, the server's, a status page's, a dashboard's and a form's provider are held to it
//! alike, on a create and on an update that writes the scopes. The form says so as they are typed;
//! here the API, Terraform, a workflow's step and an MCP client are told. Scopes left empty are
//! the usual ones, on a create and at a sign-in.

use crate::sso_hooks::{GLOBAL_OIDC_TABLE, PROJECT_OIDC_TABLE, STATUS_PAGE_OIDC_TABLE};
use async_trait::async_trait;
use ou_config::js;
use ou_db_pg::{
    unwrap_typed_wire_scalar, DbError, HookContext, HookRegistryError, ModelHooks, OnCreate,
    PgHookRegistry, PgRow, UpdateBy,
};
use serde_json::Value;
use std::sync::Arc;

/// The scope every OpenID Connect sign-in asks for (`REQUIRED_OIDC_SCOPE`).
const REQUIRED_SCOPE: &str = "openid";

const SCOPES_WITHOUT_OPENID_MESSAGE: &str = "The scopes must include openid: without it, an OpenID Connect provider signs nobody in. Separate them with spaces, for example \"openid email profile\".";

/// The tables of the providers that are held to it.
const OIDC_PROVIDER_TABLES: [&str; 5] = [
    PROJECT_OIDC_TABLE,
    GLOBAL_OIDC_TABLE,
    STATUS_PAGE_OIDC_TABLE,
    "DashboardOIDC",
    "FormOIDC",
];

/// Refuses a write that gives a provider scopes without `openid`. One that leaves them out, or
/// empties them, goes through.
fn check_written_scopes(written: &PgRow) -> Result<(), DbError> {
    let Some(scopes) = written.get("scopes") else {
        return Ok(());
    };
    let scopes = match unwrap_typed_wire_scalar(scopes)? {
        Value::Null => return Ok(()),
        Value::String(scopes) => scopes,
        other => other.to_string(),
    };
    let mut words = scopes.split(js::is_whitespace);
    if words.any(|scope| scope == REQUIRED_SCOPE) || js::trim(&scopes).is_empty() {
        return Ok(());
    }
    Err(DbError::BadData(SCOPES_WITHOUT_OPENID_MESSAGE.to_string()))
}

/// The hooks that hold a provider's scopes to it.
#[derive(Debug, Clone, Copy)]
struct OidcScopesHooks;

#[async_trait]
impl ModelHooks for OidcScopesHooks {
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        check_written_scopes(&on_create.create_by.data)
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        check_written_scopes(&update_by.data)
    }
}

/// Registers the check on every kind of OpenID Connect provider.
pub(crate) fn register_oidc_scopes_check(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    let hooks = Arc::new(OidcScopesHooks);
    for table in OIDC_PROVIDER_TABLES {
        registry.register_additional(table, hooks.clone())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const REFUSED: Option<&str> = Some(SCOPES_WITHOUT_OPENID_MESSAGE);

    /// Why a write of `scopes` is refused, if it is.
    fn refusal(scopes: &Value) -> Option<String> {
        let written = PgRow::from_iter([("scopes".to_string(), scopes.clone())]);
        let checked = check_written_scopes(&written);
        checked.err().map(|error| error.to_string())
    }

    #[test]
    fn scopes_name_openid_as_a_word_of_its_own() {
        for scopes in ["openid", "openid email profile", "email\tprofile  openid "] {
            assert_eq!(refusal(&json!(scopes)), None, "{scopes}");
        }
        for scopes in [
            "email profile",
            "OpenID email",
            "openidx email",
            "openid,email",
        ] {
            assert_eq!(refusal(&json!(scopes)).as_deref(), REFUSED, "{scopes}");
        }
    }

    #[test]
    fn scopes_are_read_as_they_are_stored() {
        let typed = |scopes: &str| json!({ "_type": "Name", "value": scopes });
        assert_eq!(refusal(&typed("openid email")), None);
        for scopes in [typed("email"), json!(5), json!(["openid", "email"])] {
            assert_eq!(refusal(&scopes).as_deref(), REFUSED, "{scopes}");
        }
    }

    #[test]
    fn scopes_left_out_or_empty_are_the_usual_ones() {
        assert!(check_written_scopes(&PgRow::new()).is_ok());
        for scopes in [Value::Null, json!(""), json!("  ")] {
            assert_eq!(refusal(&scopes), None, "{scopes}");
        }
    }
}
