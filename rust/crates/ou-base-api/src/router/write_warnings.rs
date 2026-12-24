//! What the answer of a create or an update tells the program that made it (Node's
//! `WriteWarnings`): nothing asks a script or `terraform apply` before it writes, so a write
//! that takes something others depend on goes through, and its answer says so in a header.

use super::BaseApiState;
use async_trait::async_trait;
use axum::http::{HeaderName, HeaderValue};
use ou_db_pg::{InteractionProps, PgRow};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::{sanitize_write_warning, HEADER_WRITE_WARNING};
use serde_json::{Map, Value};
use uuid::Uuid;

/// What a request wrote.
#[derive(Debug, Clone, Copy)]
pub enum Written<'a> {
    /// A new record, as it is stored.
    Created(&'a PgRow),
    /// A change to a record.
    Updated {
        /// The record's ID.
        id: Uuid,
        /// The fields the request sent.
        fields: &'a Map<String, Value>,
    },
}

/// Knows what a write does that whoever made it should hear.
#[async_trait]
pub trait WriteWarnings: Send + Sync {
    /// That, in a sentence or two of English, with counts and no record's name, or none. Asked
    /// once the write to `table` is made by the caller `props` names; the answer waits for it.
    async fn warning(
        &self,
        table: &'static PgTableDescriptor,
        written: Written<'_>,
        props: &InteractionProps,
    ) -> Option<String>;
}

impl BaseApiState {
    /// Whether the caller is told what its writes do: a program, which has an API key. A person
    /// was told by the form, before the write.
    pub(super) fn tells_of_writes(&self, props: &InteractionProps) -> bool {
        let has_api_key = props.api_key_id.is_some() || props.api_key_name.is_some();
        has_api_key && self.write_warnings.is_some()
    }

    /// The header that tells the caller what it `written`, when there is something to tell.
    pub(super) async fn write_warning(
        &self,
        table: &'static PgTableDescriptor,
        written: Written<'_>,
        props: &InteractionProps,
    ) -> Option<(HeaderName, HeaderValue)> {
        if !self.tells_of_writes(props) {
            return None;
        }
        let warnings = self.write_warnings.as_ref()?;
        let warning = warnings.warning(table, written, props).await?;
        let line = sanitize_write_warning(&warning)?;
        let name = HeaderName::try_from(HEADER_WRITE_WARNING).ok()?;
        Some((name, HeaderValue::from_str(&line).ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use crate::router::BaseApiRouter;
    use axum::body::Body;
    use axum::http::{header, Method, Request, StatusCode};
    use axum::Router;
    use http_body_util::BodyExt as _;
    use ou_db_pg::{
        InMemoryPgExecutor, PgService, PgServiceConfig, PlanType, UserGlobalAccessPermission,
        UserPermission, UserTenantAccessPermission,
    };
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tower::ServiceExt as _;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const PROJECT: Uuid = Uuid::from_u128(0x11111111_1111_4111_8111_111111111111);
    const PROJECT_KEY: Uuid = Uuid::from_u128(0x33333333_3333_4333_8333_333333333333);
    const MASTER_KEY: Uuid = Uuid::from_u128(0x55555555_5555_4555_8555_555555555555);
    const PERSON: &str = "66666666-6666-4666-8666-666666666666";

    /// Says of a label that was given a name who reads it, and counts how often it was asked.
    #[derive(Default)]
    struct OfLabels(AtomicUsize);

    #[async_trait]
    impl WriteWarnings for OfLabels {
        async fn warning(
            &self,
            table: &'static PgTableDescriptor,
            written: Written<'_>,
            _props: &InteractionProps,
        ) -> Option<String> {
            self.0.fetch_add(1, Ordering::Relaxed);
            let name = match written {
                Written::Created(record) => record.get("name"),
                Written::Updated { fields, .. } => fields.get("name"),
            };
            let name = name
                .and_then(Value::as_str)
                .filter(|_| table.table_name == "Label")?;
            Some(format!("2 monitors\r\n\u{2192} read {name}. "))
        }
    }

    /// The answer to a write by whoever `credential` names: its status, its body and what it warns
    /// of.
    async fn write(
        app: &Router,
        method: Method,
        path: &str,
        credential: (header::HeaderName, String),
        data: Value,
    ) -> TestResult<(StatusCode, Value, Option<String>)> {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header("tenantid", PROJECT.to_string())
            .header(credential.0, credential.1)
            .body(Body::from(json!({ "data": data }).to_string()))?;
        let answer = app.clone().oneshot(request).await?;
        let status = answer.status();
        let warning = match answer.headers().get(HEADER_WRITE_WARNING) {
            Some(line) => Some(line.to_str()?.to_string()),
            None => None,
        };
        let body = answer.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&body)?, warning))
    }

    #[tokio::test]
    async fn a_program_is_told_what_its_writes_do_and_a_person_is_not() -> TestResult {
        let callers = InMemoryAuthResolver::new("test-secret");
        callers.add_project(ProjectAuthState {
            project_id: PROJECT.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let owner = UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        };
        callers.add_project_api_key(
            PROJECT_KEY,
            PROJECT.to_string(),
            Uuid::new_v4().to_string(),
            "Terraform",
            owner.clone(),
            false,
        );
        callers.set_master_api_key(MASTER_KEY, Some(PERSON.to_string()));
        callers.set_user_global_permissions(
            PERSON,
            UserGlobalAccessPermission {
                project_ids: vec![PROJECT.to_string()],
                global_permissions: vec!["CurrentUser".to_string()],
            },
        );
        callers.set_user_tenant_permissions(PERSON, PROJECT.to_string(), owner, Vec::new());
        let session = callers.sign_user_jwt(&UserSessionClaims {
            user_id: PERSON.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let database = Arc::new(InMemoryPgExecutor::new());
        database.set_enforce_required_fields(true);
        let service = PgService::new(database, PgServiceConfig::default());
        let asked = Arc::new(OfLabels::default());
        let state = BaseApiState::new(Arc::new(service), Arc::new(callers))
            .with_write_warnings(Arc::clone(&asked) as Arc<dyn WriteWarnings>);
        let app = BaseApiRouter::build_on(state, "/api");
        let key = |key: Uuid| (header::HeaderName::from_static("apikey"), key.to_string());
        let person = || (header::AUTHORIZATION, format!("Bearer {session}"));
        let label = |name: &str| json!({ "name": name, "color": "#16a34a", "projectId": PROJECT });

        // A create, with either key: one line, of what a header can hold.
        let mut id = String::new();
        for (key, name) in [(key(PROJECT_KEY), "Checkout"), (key(MASTER_KEY), "Search")] {
            let (status, created, warning) =
                write(&app, Method::POST, "/api/label", key, label(name)).await?;
            assert_eq!(status, StatusCode::OK, "{created}");
            assert_eq!(warning, Some(format!("2 monitors read {name}.")));
            id = created["_id"].as_str().ok_or("no id")?.to_string();
        }

        // An update, by either of its routes, and one there is nothing to say about.
        let updates = [
            (Method::PUT, format!("/api/label/{id}")),
            (Method::POST, format!("/api/label/{id}/update-item")),
        ];
        for (method, path) in updates {
            let named = json!({ "name": "Payments" });
            let (status, _, warning) =
                write(&app, method.clone(), &path, key(PROJECT_KEY), named).await?;
            assert_eq!(status, StatusCode::OK, "{path}");
            assert_eq!(warning.as_deref(), Some("2 monitors read Payments."));
            let painted = json!({ "color": "#dc2626" });
            let (status, _, warning) =
                write(&app, method, &path, key(PROJECT_KEY), painted).await?;
            assert_eq!((status, warning), (StatusCode::OK, None), "{path}");
        }
        assert_eq!(asked.0.load(Ordering::Relaxed), 6);

        // A write that is refused, and a person's, are not asked about.
        let nameless = json!({ "color": "#16a34a", "projectId": PROJECT });
        let (status, refusal, warning) =
            write(&app, Method::POST, "/api/label", key(PROJECT_KEY), nameless).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
        assert_eq!(warning, None);
        let nobody = format!("/api/label/{}", Uuid::new_v4());
        let named = json!({ "name": "Payments" });
        let (status, _, warning) =
            write(&app, Method::PUT, &nobody, key(PROJECT_KEY), named).await?;
        assert!(!status.is_success(), "{status}");
        assert_eq!(warning, None);
        let (status, created, warning) =
            write(&app, Method::POST, "/api/label", person(), label("Mine")).await?;
        assert_eq!((status, warning), (StatusCode::OK, None), "{created}");
        assert_eq!(asked.0.load(Ordering::Relaxed), 6);
        Ok(())
    }
}
