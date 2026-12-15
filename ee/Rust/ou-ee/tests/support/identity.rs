//! Callers for ou-ee's routers in tests: an in-memory resolver that knows the
//! people, projects and API keys a test names, and the headers each sends.
//! Every resolver here signs and checks sessions with one secret, so a session
//! made by one is good with any other. Included by the test files that need it
//! (`#[path]`), so not every file uses every helper.
#![allow(dead_code)]

use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_ee::EeAuth;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

pub type IdentityResult<T> = Result<T, Box<dyn std::error::Error>>;

/// A header a test sends: name and value live as long as the test.
pub type Header = (&'static str, &'static str);

fn leak(value: String) -> &'static str {
    Box::leak(value.into_boxed_str())
}

/// The people, projects and keys of one test.
pub struct Identities {
    resolver: Arc<InMemoryAuthResolver>,
}

impl Identities {
    pub fn new() -> Self {
        Self {
            resolver: Arc::new(InMemoryAuthResolver::new("r2-identity-test-secret")),
        }
    }

    /// What a router constructor takes to tell these callers apart.
    pub fn auth(&self) -> EeAuth {
        EeAuth::new(self.resolver.clone())
    }

    pub fn resolver(&self) -> &InMemoryAuthResolver {
        &self.resolver
    }

    /// A project the resolver knows, under a fresh id.
    pub fn project(&self) -> &'static str {
        self.known_project(&Uuid::new_v4().to_string())
    }

    /// Makes `id` (a UUID) a project the resolver knows.
    pub fn known_project(&self, id: &str) -> &'static str {
        self.resolver.add_project(ProjectAuthState {
            project_id: id.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        leak(id.to_string())
    }

    /// `Authorization: Bearer` with a session of `user_id`.
    pub fn session_of(&self, user_id: &str, is_master_admin: bool) -> IdentityResult<Header> {
        let token = self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user_id.to_string(),
            session_id: None,
            is_master_admin,
            exp: None,
        })?;
        Ok(("authorization", leak(format!("Bearer {token}"))))
    }

    /// `Authorization: Bearer` with a session of `user_id` bound to `session_id`.
    pub fn session_with_id(
        &self,
        user_id: &str,
        session_id: &str,
        is_master_admin: bool,
    ) -> IdentityResult<Header> {
        let token = self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user_id.to_string(),
            session_id: Some(session_id.to_string()),
            is_master_admin,
            exp: None,
        })?;
        Ok(("authorization", leak(format!("Bearer {token}"))))
    }

    /// A signed-in master admin.
    pub fn master_admin(&self) -> IdentityResult<Header> {
        self.session_of(&Uuid::new_v4().to_string(), true)
    }

    /// A signed-in person who is not a master admin, and in no project.
    pub fn user(&self) -> IdentityResult<Header> {
        self.session_of(&Uuid::new_v4().to_string(), false)
    }

    /// A signed-in person holding `permissions` in `project` (a member even with none).
    pub fn member(&self, project: &str, permissions: &[&str]) -> IdentityResult<Header> {
        let user_id = Uuid::new_v4().to_string();
        self.grant(&user_id, project, permissions)?;
        self.session_of(&user_id, false)
    }

    /// Gives `user_id` `permissions` in `project`.
    pub fn grant(&self, user_id: &str, project: &str, permissions: &[&str]) -> IdentityResult<()> {
        self.resolver.set_user_tenant_permissions(
            user_id,
            project,
            serde_json::from_value(access(permissions))?,
            Vec::new(),
        );
        Ok(())
    }

    /// The master API key, in `apikey`.
    pub fn master_api_key(&self) -> Header {
        let key = Uuid::new_v4();
        self.resolver.set_master_api_key(key, None);
        ("apikey", leak(key.to_string()))
    }

    /// An API key of `project` holding `permissions` there, in `apikey`.
    pub fn project_api_key(&self, project: &str, permissions: &[&str]) -> IdentityResult<Header> {
        let key = Uuid::new_v4();
        self.resolver.add_project_api_key(
            key,
            project,
            Uuid::new_v4().to_string(),
            "Test key",
            serde_json::from_value(access(permissions))?,
            false,
        );
        Ok(("apikey", leak(key.to_string())))
    }
}

/// A `UserTenantAccessPermission` holding `permissions`.
fn access(permissions: &[&str]) -> Value {
    let rows: Vec<Value> = permissions
        .iter()
        .map(|permission| json!({ "permission": permission }))
        .collect();
    json!({ "permissions": rows })
}

/// The header naming the project a request is about (`ProjectMiddleware.getProjectId`).
pub fn tenant(project: &'static str) -> Header {
    ("tenantid", project)
}
