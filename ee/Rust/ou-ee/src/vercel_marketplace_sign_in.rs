//! Sign-in from Vercel, the integration's Redirect Login URL (`GET /identity/vercel/sso`,
//! Node's `ee/Server/CloudMarketplace/API/VercelSignIn.ts` and
//! `Vercel/VercelMarketplaceSignIn.ts` at `9d77202ce4e`).
//!
//! Vercel sends a person here from "Open in OneUptime", a resource's links and its support link,
//! with a one-time code. The code is exchanged for an ID token Vercel signed, which names the
//! person, their verified email address, their role in the team and the team's installation.
//! They join the resource's project - or every one of the team's - in the team their role gives
//! them, and are signed in to OneUptime.
//!
//! The OneUptime account is the one with that email address, or a new one, under the rules of
//! Sign in with Microsoft: an email address Vercel has not verified is never matched; an account
//! with two-factor authentication, or a master admin's, signs in with its password (they are in
//! the project all the same); an account whose own address was never verified is sent a
//! verification link first. Only on OneUptime Cloud, where the integration's credentials are set.

use crate::cloud_marketplace_adapters::{MarketplacePurchase, PurchaseStatus};
use crate::vercel_marketplace_billing::said;
use crate::vercel_marketplace_provider::{VercelCaller, VercelPerson, VercelProvider};
use axum::extract::{Query, Request, State};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use ou_auth::message_page;
use ou_auth::oidc::SSO_REQUIRED_SIGN_IN_MESSAGE;
use ou_auth::request_origin::SignInMethod;
use ou_auth::router::{IdentityAppState, MarketplaceAccount};
use ou_auth::store::UserRecord;
use ou_base_api::session_token::is_valid_email;
use ou_db_pg::{find_table, CreateBy, InteractionProps, PermissionRefresher};
use serde_json::{json, Map};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use uuid::Uuid;

/// The team a Vercel role joins a project's members in (`TEAM_OF_ROLE`): an admin may install
/// integrations and manage resources; Vercel's Billing and Viewer roles are its members.
const fn team_of_role(is_admin: bool) -> &'static str {
    if is_admin {
        "Admin"
    } else {
        "Members"
    }
}

/// The title of the page that says a sign-in from Vercel failed part way.
const NOT_SIGNED_IN_FROM_VERCEL: &str = "We could not sign you in from Vercel.";

/// What a sign-in that failed part way says when nothing more can be said.
const SOMETHING_WENT_WRONG: &str =
    "Something went wrong. Please open OneUptime from your Vercel dashboard again.";

/// A sign-in that stopped part way: in words for the person (`VercelSignInError`), or for the
/// log only.
#[derive(Debug)]
enum Stopped {
    Told(String),
    Failed(String),
}

impl From<ou_auth::AuthError> for Stopped {
    fn from(err: ou_auth::AuthError) -> Self {
        Self::Failed(err.to_string())
    }
}

impl From<String> for Stopped {
    fn from(err: String) -> Self {
        Self::Failed(err)
    }
}

impl From<&str> for Stopped {
    fn from(err: &str) -> Self {
        Self::Failed(err.to_string())
    }
}

/// What the sign-in is done with: Vercel's integration and its resources, and the identity
/// routes' accounts and sessions. None where this role has no identity routes.
struct VercelSignIn {
    provider: Arc<VercelProvider>,
    identity: Option<Arc<IdentityAppState>>,
}

/// The router of `GET /identity/vercel/sso` (mounted at `/identity`).
pub fn build_vercel_sign_in_router(
    provider: Arc<VercelProvider>,
    identity: Option<Arc<IdentityAppState>>,
) -> Router {
    Router::new()
        .route("/vercel/sso", get(vercel_sso))
        .with_state(Arc::new(VercelSignIn { provider, identity }))
}

/// Node's `renderMessage`: the identity routes' message page.
fn page(title: &str, message: &str) -> Response {
    message_page::response(title, message)
}

/// `GET /vercel/sso?mode=sso&code=...&state=...[&resource_id=...][&path=...][&invoice_id=...]`.
async fn vercel_sso(
    State(sign_in): State<Arc<VercelSignIn>>,
    Query(query): Query<HashMap<String, String>>,
    request: Request,
) -> Response {
    let read = |name: &str| {
        query
            .get(name)
            .map(String::as_str)
            .filter(|value| !value.is_empty())
    };
    let Some(client) = sign_in.provider.client() else {
        return page(
            "Vercel Marketplace is not available.",
            "This OneUptime server does not sell through Vercel Marketplace. Please sign in with your email and password.",
        );
    };
    let Some(code) = read("code") else {
        return page(
            "Open OneUptime from Vercel.",
            "This page is where Vercel sends you when you open OneUptime from your Vercel dashboard. Open the OneUptime integration there and choose Open in OneUptime.",
        );
    };
    let in_a_minute =
        "Something went wrong. Please open OneUptime from your Vercel dashboard again in a minute.";
    let Some(identity) = sign_in.identity.as_ref() else {
        tracing::error!(
            "Sign-in from Vercel needs the identity routes, which this server does not run."
        );
        return page(NOT_SIGNED_IN_FROM_VERCEL, in_a_minute);
    };
    // While the whole server requires single sign-on, Vercel signs nobody in: its sign-in is not
    // SSO. Asked before Vercel is, so a refused sign-in joins nobody, makes no account and
    // spends no code. A requirement that cannot be read signs nobody in either.
    match identity.is_sso_required().await {
        Ok(false) => {}
        Ok(true) => return page("Sign in with SSO instead.", SSO_REQUIRED_SIGN_IN_MESSAGE),
        Err(err) => {
            tracing::error!(
                "Sign-in from Vercel: the server's sign-in rule could not be read: {err}"
            );
            return page(NOT_SIGNED_IN_FROM_VERCEL, in_a_minute);
        }
    }
    let caller = match sign_in
        .provider
        .sign_in_caller(client, code, read("state"))
        .await
    {
        Ok(caller) => caller,
        Err((is_unchecked, err)) => {
            tracing::error!("Sign-in from Vercel: {err}");
            return page(
                "Your sign-in from Vercel expired.",
                if is_unchecked {
                    "Vercel's sign-in could not be checked. Open OneUptime from your Vercel dashboard again."
                } else {
                    "We could not reach Vercel to sign you in. Open OneUptime from your Vercel dashboard again in a minute."
                },
            );
        }
    };
    let Some(person) = caller.person.clone() else {
        return page(
            "We could not sign you in.",
            "Vercel did not say who you are. Open OneUptime from your Vercel dashboard again.",
        );
    };
    let (parts, _) = request.into_parts();
    let peer = parts
        .extensions
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|info| info.0);
    let asked = SignInRequest {
        resource_id: read("resource_id"),
        path: read("path"),
        invoice_id: read("invoice_id"),
        is_support: read("support") == Some("true"),
    };
    let signed_in = sign_in
        .sign_in(VercelSignInContext {
            identity,
            caller: &caller,
            person: &person,
            asked: &asked,
            headers: &parts.headers,
            uri: &parts.uri,
            peer,
        })
        .await;
    match signed_in {
        Ok(response) => response,
        Err(Stopped::Told(message)) => page(NOT_SIGNED_IN_FROM_VERCEL, &message),
        Err(Stopped::Failed(err)) => {
            tracing::error!("Sign-in from Vercel failed: {err}");
            page(NOT_SIGNED_IN_FROM_VERCEL, SOMETHING_WENT_WRONG)
        }
    }
}

/// What the person asked Vercel for (`VercelSignInRequest`): where they land.
#[derive(Debug, Clone, Copy, Default)]
struct SignInRequest<'a> {
    resource_id: Option<&'a str>,
    path: Option<&'a str>,
    invoice_id: Option<&'a str>,
    is_support: bool,
}

/// Where the person lands (`getRedirectUrl`): the resource's billing page for an invoice or the
/// billing and usage links, its ingestion keys for the secrets link, OneUptime support for a
/// support link, and otherwise the project's home.
fn redirect_url(public_origin: &str, project_id: Uuid, request: &SignInRequest<'_>) -> String {
    let project = format!("/dashboard/{project_id}");
    if request.is_support || request.path == Some("support") {
        return format!("{public_origin}/support");
    }
    if request.invoice_id.is_some() || matches!(request.path, Some("billing" | "usage")) {
        return format!("{project}/settings/billing");
    }
    if request.path == Some("secrets") {
        return format!("{project}/settings/telemetry-ingestion-keys");
    }
    format!("{project}/home/")
}

struct VercelSignInContext<'a> {
    identity: &'a IdentityAppState,
    caller: &'a VercelCaller,
    person: &'a VercelPerson,
    asked: &'a SignInRequest<'a>,
    headers: &'a axum::http::HeaderMap,
    uri: &'a axum::http::Uri,
    peer: Option<SocketAddr>,
}

impl VercelSignIn {
    /// The person's projects, their account, their memberships, then the session.
    async fn sign_in(&self, ctx: VercelSignInContext<'_>) -> Result<Response, Stopped> {
        let VercelSignInContext {
            identity,
            caller,
            person,
            asked,
            headers,
            uri,
            peer,
        } = ctx;
        let purchases = self.purchases(caller, asked.resource_id).await?;
        let user = match self.find_or_create_user(identity, person).await? {
            Ok(user) => user,
            Err(refusal) => return Ok(refusal),
        };
        let user_id = Uuid::parse_str(&user.id).map_err(said)?;
        self.ensure_memberships(identity, user_id, person.is_admin, &purchases)
            .await?;
        // In the project now, but this account signs in with its password (and its second
        // factor).
        if identity.signs_in_with_password(&user).await? {
            return Ok(page(
                "Please sign in with your password.",
                "You can open this resource in OneUptime now. This OneUptime account signs in with its email and password, and its second factor where it has one, rather than from Vercel.",
            ));
        }
        let project_id = purchases
            .first()
            .map(|(project_id, _)| *project_id)
            .ok_or("no project to open")?;
        let to = redirect_url(self.provider.public_origin(), project_id, asked);
        // Never a Sign In Again: OneUptime cannot ask Vercel to have the person sign in
        // again, and Vercel's ID token does not say when they signed in.
        let response = identity
            .sign_in_and_redirect(&user, SignInMethod::Vercel, headers, uri, peer, &to)
            .await?;
        tracing::info!("User signed in from Vercel: {}", user.email);
        Ok(response)
    }

    /// The projects the person signs in to (`getPurchases`): the resource Vercel named, or every
    /// resource of the installation, leaving out ended ones and ones not set up yet. Each with
    /// its project.
    async fn purchases(
        &self,
        caller: &VercelCaller,
        resource_id: Option<&str>,
    ) -> Result<Vec<(Uuid, MarketplacePurchase)>, Stopped> {
        let Some(installation_id) = caller.installation_id.as_deref() else {
            return Err(Stopped::Told("Vercel did not say which installation you came from. Open OneUptime from your Vercel dashboard again.".to_string()));
        };
        let billing = self.provider.billing();
        let installation = billing.find_installation(installation_id).await?;
        if installation.is_none_or(|installation| installation.status != "Active") {
            return Err(Stopped::Told("OneUptime is not installed on this Vercel team. Add OneUptime from the Vercel Marketplace first.".to_string()));
        }
        let purchases = match resource_id {
            Some(resource_id) => billing
                .find_resource(installation_id, resource_id)
                .await?
                .into_iter()
                .collect(),
            None => billing.list_purchases(installation_id).await?,
        };
        let open: Vec<(Uuid, MarketplacePurchase)> = purchases
            .into_iter()
            .filter(|purchase| purchase.status != Some(PurchaseStatus::Cancelled))
            .filter_map(|purchase| purchase.project_id.map(|project| (project, purchase)))
            .collect();
        if open.is_empty() {
            return Err(Stopped::Told(if resource_id.is_some() {
                "This OneUptime resource was deleted, or is not finished being set up. Open it from your Vercel dashboard again in a minute.".to_string()
            } else {
                "This Vercel team has no OneUptime resource yet. Add one from the OneUptime integration in your Vercel dashboard.".to_string()
            }));
        }
        Ok(open)
    }

    /// The OneUptime account this Vercel user signs in as (`findOrCreateUser`): the one with the
    /// verified email address Vercel gave, or a new one where sign-up is open; else the page
    /// that says why there is none.
    async fn find_or_create_user(
        &self,
        identity: &IdentityAppState,
        person: &VercelPerson,
    ) -> Result<Result<UserRecord, Response>, Stopped> {
        let Some(email) = person.email.as_deref().filter(|_| person.is_email_verified) else {
            return Ok(Err(page(
                "Verify your email address on Vercel.",
                "OneUptime signs you in with the email address of your Vercel account, once Vercel has verified it. Verify it on Vercel, then open OneUptime again.",
            )));
        };
        if !is_valid_email(email) {
            return Ok(Err(page(
                "We could not sign you in.",
                "The email address of your Vercel account is not one OneUptime can use.",
            )));
        }
        let account = identity
            .marketplace_account(
                email,
                person.name.as_deref(),
                "Then open OneUptime from Vercel again.",
            )
            .await?;
        Ok(match account {
            MarketplaceAccount::Found(user) => Ok(*user),
            MarketplaceAccount::Refused { title, message } => Err(page(&title, &message)),
        })
    }

    /// The person is in each project, in the team their Vercel role gives them
    /// (`ensureMemberships`): one already in the project keeps the teams they are in (an
    /// invitation they had not accepted is accepted), anyone else joins the team as the
    /// Dashboard adds people, with the plan's rules on people. Their permissions are built again
    /// once anything changed.
    async fn ensure_memberships(
        &self,
        identity: &IdentityAppState,
        user_id: Uuid,
        is_admin: bool,
        purchases: &[(Uuid, MarketplacePurchase)],
    ) -> Result<(), Stopped> {
        let records = self
            .provider
            .records()
            .ok_or("this server has no records to add a person to a project with")?;
        let team_name = team_of_role(is_admin);
        let mut is_changed = false;
        for (project_id, purchase) in purchases {
            let project_id = *project_id;
            let props = InteractionProps {
                tenant_id: Some(project_id.to_string()),
                ..InteractionProps::root()
            };
            let existing: Option<(Uuid, Option<bool>)> = sqlx::query_as(
                r#"SELECT "_id", "hasAcceptedInvitation" FROM "TeamMember"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(project_id)
            .bind(user_id)
            .fetch_optional(self.provider.pool())
            .await
            .map_err(said)?;
            let members = find_table("TeamMember").ok_or("this server has no team members")?;
            if let Some((member_id, accepted)) = existing {
                if accepted != Some(true) {
                    let accept =
                        Map::from_iter([("hasAcceptedInvitation".to_string(), json!(true))]);
                    records
                        .update_one_by_id(members, member_id, accept, None, &props)
                        .await
                        .map_err(said)?;
                    is_changed = true;
                }
                continue;
            }
            let team: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "Team"
                   WHERE "projectId" = $1 AND "name" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(project_id)
            .bind(team_name)
            .fetch_optional(self.provider.pool())
            .await
            .map_err(said)?;
            let Some(team) = team else {
                tracing::error!(
                    "Project {project_id} of Vercel resource {} has no {team_name} team to add a Vercel user to.",
                    purchase.external_subscription_id
                );
                continue;
            };
            let member = Map::from_iter([
                ("projectId".to_string(), json!(project_id.to_string())),
                ("teamId".to_string(), json!(team.to_string())),
                ("userId".to_string(), json!(user_id.to_string())),
                ("hasAcceptedInvitation".to_string(), json!(true)),
            ]);
            // A plan's limit on people, most likely: said in the Dashboard's own words.
            records
                .create_with(members, CreateBy::new(member, props))
                .await
                .map_err(|err| {
                    Stopped::Told(format!(
                        "You could not be added to the OneUptime project of this resource: {err}"
                    ))
                })?;
            is_changed = true;
        }
        if is_changed {
            identity
                .permissions
                .refresh_all_permissions(&user_id.to_string())
                .await
                .map_err(said)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_lands_where_vercels_link_was_for() {
        let project = Uuid::nil();
        let land = |path: Option<&str>, invoice_id: Option<&str>, is_support: bool| {
            redirect_url(
                "https://oneuptime.com",
                project,
                &SignInRequest {
                    resource_id: Some("res-1"),
                    path,
                    invoice_id,
                    is_support,
                },
            )
        };
        let home = format!("/dashboard/{project}");
        assert_eq!(land(None, None, true), "https://oneuptime.com/support");
        assert_eq!(
            land(Some("support"), None, false),
            "https://oneuptime.com/support"
        );
        assert_eq!(
            land(None, Some("inv-1"), false),
            format!("{home}/settings/billing")
        );
        assert_eq!(
            land(Some("billing"), None, false),
            format!("{home}/settings/billing")
        );
        assert_eq!(
            land(Some("usage"), None, false),
            format!("{home}/settings/billing")
        );
        assert_eq!(
            land(Some("secrets"), None, false),
            format!("{home}/settings/telemetry-ingestion-keys")
        );
        assert_eq!(land(Some("overview"), None, false), format!("{home}/home/"));
        assert_eq!(team_of_role(true), "Admin");
        assert_eq!(team_of_role(false), "Members");
        assert!(matches!(
            Stopped::from("the database is down".to_string()),
            Stopped::Failed(_)
        ));
        // What the identity routes could not do is for the log only.
        assert!(matches!(
            Stopped::from(ou_auth::AuthError::Internal("the store is down".to_string())),
            Stopped::Failed(err) if err == "the store is down"
        ));
    }
}
