//! Microsoft Entra ID account containment & read-back client
//! (`MicrosoftEntraIdResponseClient.ts`).
//!
//! - `POST  {login}/{tenant}/oauth2/v2.0/token` (`scope={graph}/.default`)
//! - `GET   {graph}/v1.0/users/{name}?$select=id,userPrincipalName,accountEnabled`
//! - `GET   {graph}/v1.0/users?$filter=mail eq '{value}'&$select=...&$top=2`
//! - `PATCH {graph}/v1.0/users/{id}` (`{ "accountEnabled": false | true }`)
//! - `POST  {graph}/v1.0/users/{id}/revokeSignInSessions` (`{}`)
//! - Read-back helpers (`read_sessions_valid_from`, `read_credential_state`, `read_mfa_methods`).

use super::{encode_uri_component, odata_quoted_value};
use crate::microsoft::{GOVERNMENT_LOGIN, PUBLIC_LOGIN};
use crate::response_http::{failure, request_oauth_token, send_bearer_json};
use crate::transport::{ConnectorTransport, HttpResponse};
use crate::ConnectorError;
use chrono::{DateTime, Utc};
use http::Method;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::fmt;
use std::sync::Arc;
use url::form_urlencoded;

const USER_SELECT: &str = "id,userPrincipalName,accountEnabled";

/// Hint added to Microsoft Graph 401/403 responses (`ENTRA_ID_PRIVILEGED_USER_HINT`).
pub const ENTRA_ID_PRIVILEGED_USER_HINT: &str =
    "An administrator's account can be changed only by an app that also holds the Privileged Authentication Administrator role.";

/// Permission required for reading MFA methods.
pub const ENTRA_ID_AUTHENTICATION_METHODS_PERMISSION: &str = "UserAuthenticationMethod.Read.All";
/// Permission required for reading directory roles, groups, and app role assignments (`#10603`).
pub const ENTRA_ID_DIRECTORY_READ_PERMISSION: &str = "Directory.Read.All";
/// Permission required for reading application and service principal keys (`#10603`).
pub const ENTRA_ID_APPLICATION_READ_PERMISSION: &str = "Application.Read.All";

/// Graph `@odata.type` values that represent a second factor (`ENTRA_ID_MFA_METHOD_TYPES`).
pub const ENTRA_ID_MFA_METHOD_TYPES: [&str; 8] = [
    "#microsoft.graph.microsoftAuthenticatorAuthenticationMethod",
    "#microsoft.graph.fido2AuthenticationMethod",
    "#microsoft.graph.windowsHelloForBusinessAuthenticationMethod",
    "#microsoft.graph.softwareOathAuthenticationMethod",
    "#microsoft.graph.hardwareOathAuthenticationMethod",
    "#microsoft.graph.phoneAuthenticationMethod",
    "#microsoft.graph.platformCredentialAuthenticationMethod",
    "#microsoft.graph.x509CertificateAuthenticationMethod",
];

#[derive(Debug, Clone, Copy)]
struct CloudHosts {
    login_host: &'static str,
    graph_host: &'static str,
}

fn hosts_for(cloud: &str) -> Option<CloudHosts> {
    match cloud {
        "public" | "gcc" => Some(CloudHosts {
            login_host: PUBLIC_LOGIN,
            graph_host: "https://graph.microsoft.com",
        }),
        "usgov" => Some(CloudHosts {
            login_host: GOVERNMENT_LOGIN,
            graph_host: "https://graph.microsoft.us",
        }),
        "dod" => Some(CloudHosts {
            login_host: GOVERNMENT_LOGIN,
            graph_host: "https://dod-graph.microsoft.us",
        }),
        _ => None,
    }
}

/// An account's profile page in the Entra admin center; public cloud only (`getEntraIdUserUrl`).
pub fn entra_id_user_url(cloud: &str, user_id: &str) -> Option<String> {
    (cloud == "public").then(|| {
        format!(
            "https://entra.microsoft.com/#view/Microsoft_AAD_UsersAndTenants/UserProfileMenuBlade/~/overview/userId/{}",
            encode_uri_component(user_id)
        )
    })
}

/// One Microsoft Entra ID user record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntraIdUser {
    pub id: String,
    pub user_principal_name: String,
    pub account_enabled: bool,
}

/// Outcome of an Entra ID containment/undo call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntraIdContainmentOutcome {
    Done,
    AlreadyDone,
}

/// One directory object (role, group, app role assignment, or authentication method).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntraIdDirectoryObject {
    pub id: String,
    pub template_id: String,
    pub app_role_id: String,
    pub object_type: String,
    pub name: String,
    pub created_at: Option<DateTime<Utc>>,
}

/// Password & session timestamps for an Entra ID user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntraIdCredentialState {
    pub password_changed_at: Option<DateTime<Utc>>,
    pub sessions_valid_from: Option<DateTime<Utc>>,
}

fn read_graph_text(obj: &serde_json::Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

fn read_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

fn read_directory_object(value: &Value) -> EntraIdDirectoryObject {
    let Some(obj) = value.as_object() else {
        return EntraIdDirectoryObject {
            id: String::new(),
            template_id: String::new(),
            app_role_id: String::new(),
            object_type: String::new(),
            name: String::new(),
            created_at: None,
        };
    };
    let template_id = {
        let rt = read_graph_text(obj, "roleTemplateId");
        if !rt.is_empty() {
            rt
        } else {
            read_graph_text(obj, "resourceId")
        }
    }
    .to_ascii_lowercase();
    let name = {
        let dn = read_graph_text(obj, "displayName");
        if !dn.is_empty() {
            dn
        } else {
            read_graph_text(obj, "resourceDisplayName")
        }
    };
    EntraIdDirectoryObject {
        id: read_graph_text(obj, "id").to_ascii_lowercase(),
        template_id,
        app_role_id: read_graph_text(obj, "appRoleId").to_ascii_lowercase(),
        object_type: read_graph_text(obj, "@odata.type"),
        name,
        created_at: read_time(obj.get("createdDateTime")),
    }
}

/// Microsoft Entra ID Graph client for account containment, undo, and read-back.
pub struct EntraIdResponseClient {
    hosts: CloudHosts,
    tenant_id: String,
    client_id: String,
    client_secret: String,
    transport: Arc<dyn ConnectorTransport>,
    access_token: Mutex<Option<String>>,
}

impl fmt::Debug for EntraIdResponseClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EntraIdResponseClient")
            .field("graph_host", &self.hosts.graph_host)
            .finish_non_exhaustive()
    }
}

impl EntraIdResponseClient {
    /// Builds a client for Entra ID `cloud` (`"public"`, `"gcc"`, `"usgov"`, or `"dod"`).
    ///
    /// # Errors
    ///
    /// When `cloud` is unknown.
    pub fn new(
        tenant_id: String,
        client_id: String,
        client_secret: String,
        cloud: &str,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, ConnectorError> {
        let Some(hosts) = hosts_for(cloud) else {
            return Err(ConnectorError::new(format!(
                "The connection's Microsoft cloud \"{cloud}\" is not one OneUptime knows."
            )));
        };
        Ok(Self {
            hosts,
            tenant_id,
            client_id,
            client_secret,
            transport,
            access_token: Mutex::new(None),
        })
    }

    fn secrets(&self) -> Vec<String> {
        let token = self.access_token.lock().clone().unwrap_or_default();
        vec![self.client_secret.clone(), token]
    }

    async fn get_access_token(&self) -> Result<String, ConnectorError> {
        if let Some(token) = self.access_token.lock().clone() {
            return Ok(token);
        }
        let url = format!(
            "{}/{}/oauth2/v2.0/token",
            self.hosts.login_host,
            encode_uri_component(&self.tenant_id)
        );
        let scope = format!("{}/.default", self.hosts.graph_host);
        let secrets = self.secrets();
        let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let token = request_oauth_token(
            self.transport.as_ref(),
            url,
            &[
                ("grant_type", "client_credentials"),
                ("client_id", self.client_id.as_str()),
                ("client_secret", self.client_secret.as_str()),
                ("scope", scope.as_str()),
            ],
            "Microsoft Entra ID token request",
            &secret_refs,
        )
        .await?;
        *self.access_token.lock() = Some(token.clone());
        Ok(token)
    }

    async fn ask(
        &self,
        step: &str,
        method: Method,
        url: String,
        body: Option<String>,
    ) -> Result<HttpResponse, ConnectorError> {
        let token = self.get_access_token().await?;
        let secrets = self.secrets();
        let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        send_bearer_json(
            self.transport.as_ref(),
            step,
            method,
            url,
            &token,
            body,
            &secret_refs,
        )
        .await
    }

    fn graph_failure(&self, step: &str, resp: &HttpResponse, permission: &str) -> ConnectorError {
        let secrets = self.secrets();
        let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let hint = matches!(resp.status, 401 | 403).then(|| {
            format!(
                "The connection's app registration needs the Microsoft Graph application permission {permission}, with admin consent. {ENTRA_ID_PRIVILEGED_USER_HINT}"
            )
        });
        failure(step, resp, &secret_refs, hint.as_deref())
    }

    fn read_user(value: &Value) -> Option<EntraIdUser> {
        let obj = value.as_object()?;
        let id = obj.get("id").and_then(Value::as_str).unwrap_or_default();
        if id.is_empty() {
            return None;
        }
        Some(EntraIdUser {
            id: id.to_owned(),
            user_principal_name: obj
                .get("userPrincipalName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            account_enabled: obj.get("accountEnabled") != Some(&Value::Bool(false)),
        })
    }

    /// Finds an Entra ID user by UPN/object ID, falling back to `mail eq` when `value` has `@`.
    pub async fn find_user(&self, value: &str) -> Result<Option<EntraIdUser>, ConnectorError> {
        let step = "Microsoft Entra ID user lookup";
        let name = value.trim();
        if name.is_empty() {
            return Ok(None);
        }
        let url = format!(
            "{}/v1.0/users/{}?$select={USER_SELECT}",
            self.hosts.graph_host,
            encode_uri_component(name)
        );
        let by_name = self.ask(step, Method::GET, url, None).await?;
        if by_name.is_success() {
            let parsed = serde_json::from_str::<Value>(&by_name.body_text).ok();
            let user = parsed.as_ref().and_then(Self::read_user).ok_or_else(|| {
                ConnectorError::new(format!("{step} returned a user without an id."))
            })?;
            return Ok(Some(user));
        }
        if by_name.status != 404 && by_name.status != 400 {
            return Err(self.graph_failure(step, &by_name, "User.Read.All"));
        }
        if !name.contains('@') {
            return Ok(None);
        }
        let query = {
            let mut qs = form_urlencoded::Serializer::new(String::new());
            qs.append_pair("$filter", &format!("mail eq {}", odata_quoted_value(name)));
            qs.append_pair("$select", USER_SELECT);
            qs.append_pair("$top", "2");
            qs.finish()
        };
        let mail_url = format!("{}/v1.0/users?{query}", self.hosts.graph_host);
        let by_mail = self.ask(step, Method::GET, mail_url, None).await?;
        if !by_mail.is_success() {
            return Err(self.graph_failure(step, &by_mail, "User.Read.All"));
        }
        let found = serde_json::from_str::<Value>(&by_mail.body_text)
            .ok()
            .and_then(|v| v.get("value").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        if found.is_empty() {
            return Ok(None);
        }
        if found.len() > 1 {
            return Err(ConnectorError::new(format!(
                "{step}: more than one account has the mail address {name}, so none was changed."
            )));
        }
        Ok(Self::read_user(&found[0]))
    }

    /// Reads `signInSessionsValidFromDateTime` for `user`.
    pub async fn read_sessions_valid_from(
        &self,
        user: &EntraIdUser,
    ) -> Result<Option<DateTime<Utc>>, ConnectorError> {
        let step = "Microsoft Entra ID sign-in sessions lookup";
        let url = format!(
            "{}/v1.0/users/{}?$select=signInSessionsValidFromDateTime",
            self.hosts.graph_host,
            encode_uri_component(&user.id)
        );
        let resp = self.ask(step, Method::GET, url, None).await?;
        if !resp.is_success() {
            return Err(self.graph_failure(step, &resp, "User.Read.All"));
        }
        let val = serde_json::from_str::<Value>(&resp.body_text).ok();
        Ok(read_time(
            val.as_ref()
                .and_then(|v| v.get("signInSessionsValidFromDateTime")),
        ))
    }

    /// Reads `lastPasswordChangeDateTime` and `signInSessionsValidFromDateTime` for `user`.
    pub async fn read_credential_state(
        &self,
        user: &EntraIdUser,
    ) -> Result<EntraIdCredentialState, ConnectorError> {
        let step = "Microsoft Entra ID credential lookup";
        let url = format!(
            "{}/v1.0/users/{}?$select=lastPasswordChangeDateTime,signInSessionsValidFromDateTime",
            self.hosts.graph_host,
            encode_uri_component(&user.id)
        );
        let resp = self.ask(step, Method::GET, url, None).await?;
        if !resp.is_success() {
            return Err(self.graph_failure(step, &resp, "User.Read.All"));
        }
        let val = serde_json::from_str::<Value>(&resp.body_text).ok();
        Ok(EntraIdCredentialState {
            password_changed_at: read_time(
                val.as_ref()
                    .and_then(|v| v.get("lastPasswordChangeDateTime")),
            ),
            sessions_valid_from: read_time(
                val.as_ref()
                    .and_then(|v| v.get("signInSessionsValidFromDateTime")),
            ),
        })
    }

    /// Reads second-factor authentication methods registered on `user`.
    pub async fn read_mfa_methods(
        &self,
        user: &EntraIdUser,
    ) -> Result<Vec<EntraIdDirectoryObject>, ConnectorError> {
        Ok(self
            .list_authentication_methods(user)
            .await?
            .into_iter()
            .filter(|m| ENTRA_ID_MFA_METHOD_TYPES.contains(&m.object_type.as_str()))
            .collect())
    }

    /// Reads all directory roles the account holds (`listDirectoryRoles`, `#10603`).
    pub async fn list_directory_roles(
        &self,
        user: &EntraIdUser,
    ) -> Result<Vec<EntraIdDirectoryObject>, ConnectorError> {
        let url = format!(
            "{}/v1.0/users/{}/memberOf/microsoft.graph.directoryRole?$select=id,roleTemplateId,displayName",
            self.hosts.graph_host,
            encode_uri_component(&user.id)
        );
        self.read_objects(
            "Microsoft Entra ID directory roles lookup",
            url,
            ENTRA_ID_DIRECTORY_READ_PERMISSION,
        )
        .await
    }

    /// Reads groups the account is a member of (`listGroups`, `#10603`).
    pub async fn list_groups(
        &self,
        user: &EntraIdUser,
    ) -> Result<Vec<EntraIdDirectoryObject>, ConnectorError> {
        let url = format!(
            "{}/v1.0/users/{}/memberOf/microsoft.graph.group?$select=id,displayName&$top=999",
            self.hosts.graph_host,
            encode_uri_component(&user.id)
        );
        self.read_objects(
            "Microsoft Entra ID groups lookup",
            url,
            ENTRA_ID_DIRECTORY_READ_PERMISSION,
        )
        .await
    }

    /// Reads app role assignments on `user` (`listAppRoleAssignments`, `#10603`).
    pub async fn list_app_role_assignments(
        &self,
        user: &EntraIdUser,
    ) -> Result<Vec<EntraIdDirectoryObject>, ConnectorError> {
        let url = format!(
            "{}/v1.0/users/{}/appRoleAssignments?$select=id,resourceId,appRoleId,resourceDisplayName&$top=999",
            self.hosts.graph_host,
            encode_uri_component(&user.id)
        );
        self.read_objects(
            "Microsoft Entra ID app role assignments lookup",
            url,
            ENTRA_ID_DIRECTORY_READ_PERMISSION,
        )
        .await
    }

    /// Reads every authentication method registered on `user` (`listAuthenticationMethods`, `#10603`).
    pub async fn list_authentication_methods(
        &self,
        user: &EntraIdUser,
    ) -> Result<Vec<EntraIdDirectoryObject>, ConnectorError> {
        let url = format!(
            "{}/v1.0/users/{}/authentication/methods",
            self.hosts.graph_host,
            encode_uri_component(&user.id)
        );
        self.read_objects(
            "Microsoft Entra ID authentication methods lookup",
            url,
            ENTRA_ID_AUTHENTICATION_METHODS_PERMISSION,
        )
        .await
    }

    /// Reads secret/certificate `keyId`s on an `Application` or `ServicePrincipal`, or `None` on 404
    /// (`readAppKeyIds`, `#10603`).
    pub async fn read_app_key_ids(
        &self,
        owner_type: &str,
        id: &str,
    ) -> Result<Option<Vec<String>>, ConnectorError> {
        let step = "Microsoft Entra ID app keys lookup";
        let collection = if owner_type == "Application" {
            "applications"
        } else {
            "servicePrincipals"
        };
        let url = format!(
            "{}/v1.0/{collection}/{}?$select=id,passwordCredentials,keyCredentials",
            self.hosts.graph_host,
            encode_uri_component(id)
        );
        let resp = self.ask(step, Method::GET, url, None).await?;
        if resp.status == 404 {
            return Ok(None);
        }
        if !resp.is_success() {
            return Err(self.graph_failure(step, &resp, ENTRA_ID_APPLICATION_READ_PERMISSION));
        }
        let body = serde_json::from_str::<Value>(&resp.body_text).ok();
        let mut ids = Vec::new();
        for field in ["passwordCredentials", "keyCredentials"] {
            if let Some(arr) = body
                .as_ref()
                .and_then(|v| v.get(field))
                .and_then(Value::as_array)
            {
                for cred in arr {
                    if let Some(key_id) = cred
                        .get("keyId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        ids.push(key_id.to_ascii_lowercase());
                    }
                }
            }
        }
        Ok(Some(ids))
    }

    async fn read_objects(
        &self,
        step: &str,
        url: String,
        permission: &str,
    ) -> Result<Vec<EntraIdDirectoryObject>, ConnectorError> {
        let resp = self.ask(step, Method::GET, url, None).await?;
        if !resp.is_success() {
            return Err(self.graph_failure(step, &resp, permission));
        }
        let items = serde_json::from_str::<Value>(&resp.body_text)
            .ok()
            .and_then(|v| v.get("value").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        Ok(items.iter().map(read_directory_object).collect())
    }

    /// Disables `user` (`accountEnabled: false`); returns `AlreadyDone` if already disabled.
    pub async fn disable_user(
        &self,
        user: &EntraIdUser,
    ) -> Result<EntraIdContainmentOutcome, ConnectorError> {
        if !user.account_enabled {
            return Ok(EntraIdContainmentOutcome::AlreadyDone);
        }
        self.set_account_enabled(user, false, "Microsoft Entra ID disable")
            .await?;
        Ok(EntraIdContainmentOutcome::Done)
    }

    /// Enables `user` (`accountEnabled: true`); returns `AlreadyDone` if already enabled.
    pub async fn enable_user(
        &self,
        user: &EntraIdUser,
    ) -> Result<EntraIdContainmentOutcome, ConnectorError> {
        if user.account_enabled {
            return Ok(EntraIdContainmentOutcome::AlreadyDone);
        }
        self.set_account_enabled(user, true, "Microsoft Entra ID enable")
            .await?;
        Ok(EntraIdContainmentOutcome::Done)
    }

    async fn set_account_enabled(
        &self,
        user: &EntraIdUser,
        account_enabled: bool,
        step: &str,
    ) -> Result<(), ConnectorError> {
        let url = format!(
            "{}/v1.0/users/{}",
            self.hosts.graph_host,
            encode_uri_component(&user.id)
        );
        let body = json!({ "accountEnabled": account_enabled }).to_string();
        let resp = self.ask(step, Method::PATCH, url, Some(body)).await?;
        if !resp.is_success() {
            return Err(self.graph_failure(step, &resp, "User.EnableDisableAccount.All"));
        }
        Ok(())
    }

    /// Revokes all refresh tokens and session cookies for `user`.
    pub async fn sign_out(
        &self,
        user: &EntraIdUser,
    ) -> Result<EntraIdContainmentOutcome, ConnectorError> {
        let step = "Microsoft Entra ID sign-out";
        let url = format!(
            "{}/v1.0/users/{}/revokeSignInSessions",
            self.hosts.graph_host,
            encode_uri_component(&user.id)
        );
        let resp = self
            .ask(step, Method::POST, url, Some("{}".to_owned()))
            .await?;
        if !resp.is_success() {
            return Err(self.graph_failure(step, &resp, "User.RevokeSessions.All"));
        }
        Ok(EntraIdContainmentOutcome::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{answer, FakeApi};

    #[tokio::test]
    async fn entra_id_response_client_covers_clouds_lookups_readback_and_errors(
    ) -> Result<(), String> {
        assert!(entra_id_user_url("public", "u-1").is_some());
        assert!(entra_id_user_url("usgov", "u-1").is_none());
        assert!(hosts_for("gcc").is_some());
        assert!(hosts_for("usgov").is_some());
        assert!(hosts_for("dod").is_some());
        assert!(hosts_for("mars").is_none());
        assert_eq!(read_directory_object(&json!("not-an-obj")).id, "");

        let api = FakeApi::new(|req, _| {
            if req.url.contains("/oauth2/v2.0/token") {
                return Ok(answer(200, &json!({ "access_token": "entra-tok" })));
            }
            if req.url.contains("/v1.0/users/missing") {
                return Ok(answer(404, &json!({})));
            }
            if req.url.contains("/v1.0/users/dup%40acme.test") {
                return Ok(answer(404, &json!({})));
            }
            if req.url.contains("/v1.0/users/none%40acme.test") {
                return Ok(answer(404, &json!({})));
            }
            if req.url.contains("/v1.0/users/err%40acme.test") {
                return Ok(answer(404, &json!({})));
            }
            if req.url.contains("/v1.0/users/no-id") {
                return Ok(answer(200, &json!({ "userPrincipalName": "a@b.test" })));
            }
            if req.url.contains("/v1.0/users/denied") {
                return Ok(answer(403, &json!({ "error": { "message": "denied" } })));
            }
            if req.url.contains("/v1.0/users?$filter=") {
                if req.url.contains("dup%40acme.test") {
                    return Ok(answer(
                        200,
                        &json!({ "value": [{ "id": "1" }, { "id": "2" }] }),
                    ));
                }
                if req.url.contains("none%40acme.test") {
                    return Ok(answer(200, &json!({ "value": [] })));
                }
                return Ok(answer(500, &json!({ "error": { "message": "boom" } })));
            }
            if req.url.contains("signInSessionsValidFromDateTime") {
                return Ok(answer(403, &json!({ "error": { "message": "forbidden" } })));
            }
            if req.url.contains("/applications/missing") {
                return Ok(answer(404, &json!({})));
            }
            if req.url.contains("/servicePrincipals/err") {
                return Ok(answer(403, &json!({ "error": { "message": "forbidden" } })));
            }
            if req.url.contains("/applications/app-1") {
                return Ok(answer(
                    200,
                    &json!({
                        "passwordCredentials": [{ "keyId": "KEY-A" }],
                        "keyCredentials": [{ "keyId": "KEY-B" }]
                    }),
                ));
            }
            if req.url.contains("/revokeSignInSessions") {
                return Ok(answer(403, &json!({ "error": { "message": "no revoke" } })));
            }
            if req.method == Method::PATCH {
                return Ok(answer(403, &json!({ "error": { "message": "no toggle" } })));
            }
            Ok(answer(401, &json!({ "error": { "message": "unauth" } })))
        });

        assert!(EntraIdResponseClient::new(
            "t".into(),
            "c".into(),
            "s".into(),
            "mars",
            api.clone()
        )
        .is_err());
        let client = EntraIdResponseClient::new("t".into(), "c".into(), "s".into(), "dod", api)
            .map_err(|e| e.message().to_owned())?;
        assert!(format!("{client:?}").contains("EntraIdResponseClient"));
        assert!(client.find_user("  ").await.ok().flatten().is_none());
        assert!(client.find_user("missing").await.ok().flatten().is_none());
        assert!(client.find_user("no-id").await.is_err());
        assert!(client.find_user("denied").await.is_err());
        assert!(client
            .find_user("none@acme.test")
            .await
            .ok()
            .flatten()
            .is_none());
        assert!(client.find_user("dup@acme.test").await.is_err());
        assert!(client.find_user("err@acme.test").await.is_err());

        let enabled_user = EntraIdUser {
            id: "u1".into(),
            user_principal_name: "a@acme.test".into(),
            account_enabled: true,
        };
        let disabled_user = EntraIdUser {
            id: "u2".into(),
            user_principal_name: "b@acme.test".into(),
            account_enabled: false,
        };
        assert!(client
            .read_sessions_valid_from(&enabled_user)
            .await
            .is_err());
        assert!(client.read_credential_state(&enabled_user).await.is_err());
        assert!(client.list_directory_roles(&enabled_user).await.is_err());
        assert_eq!(
            client.read_app_key_ids("Application", "missing").await.ok(),
            Some(None)
        );
        assert!(client
            .read_app_key_ids("ServicePrincipal", "err")
            .await
            .is_err());
        assert_eq!(
            client.read_app_key_ids("Application", "app-1").await.ok(),
            Some(Some(vec!["key-a".to_owned(), "key-b".to_owned()]))
        );
        assert_eq!(
            client.disable_user(&disabled_user).await.ok(),
            Some(EntraIdContainmentOutcome::AlreadyDone)
        );
        assert_eq!(
            client.enable_user(&enabled_user).await.ok(),
            Some(EntraIdContainmentOutcome::AlreadyDone)
        );
        assert!(client.disable_user(&enabled_user).await.is_err());
        assert!(client.enable_user(&disabled_user).await.is_err());
        assert!(client.sign_out(&enabled_user).await.is_err());
        Ok(())
    }
}
