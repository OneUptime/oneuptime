//! What a private user is emailed is a job of the queue: it is written together with them, or with
//! their new address, or neither is.

use crate::support::{TestResult, World};
use async_trait::async_trait;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::{DbError, InteractionProps};
use ou_model_hooks::private_user_invitations::{
    InvitationCount, InvitationDecision, PrivateUserAddressChange, PrivateUserInvitation,
    PrivateUserInvitations, PrivateUserInvitationsRelay, PrivateUserResource,
};
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

const PRIVATE_USER: &str = "StatusPagePrivateUser";

/// Gives a job for each email, as the app does.
#[derive(Default)]
struct Owed {
    /// The token in each invitation's link.
    tokens: Mutex<Vec<String>>,
    /// How many invitations were counted, and how many of these counts were given back.
    counts: Mutex<(u32, u32)>,
    /// Whom it was asked to email after the write.
    told_later: Mutex<Vec<String>>,
}

/// The job that emails `to`.
fn email(what: &str, to: &str) -> JobWithRecord {
    JobWithRecord {
        queue: "Worker",
        idempotency_key: format!("email:{what}:{to}"),
        payload: json!({ "to": to }),
        held_for: Duration::ZERO,
    }
}

#[async_trait]
impl PrivateUserInvitations for Owed {
    async fn decide(
        &self,
        _kind: PrivateUserResource,
        _project_id: &str,
        _resource_id: &str,
        _email: &str,
    ) -> Result<InvitationDecision, DbError> {
        self.counts.lock().0 += 1;
        Ok(InvitationDecision::Send(InvitationCount(Box::new(()))))
    }

    async fn give_back(
        &self,
        _kind: PrivateUserResource,
        _resource_id: &str,
        _count: InvitationCount,
    ) {
        self.counts.lock().1 += 1;
    }

    async fn job_of(
        &self,
        invitation: &PrivateUserInvitation,
    ) -> Result<Option<JobWithRecord>, DbError> {
        self.tokens.lock().push(invitation.token.clone());
        Ok(Some(email("invited", &invitation.email)))
    }

    async fn send(&self, invitation: PrivateUserInvitation) {
        self.told_later.lock().push(invitation.email);
    }

    async fn job_of_address_change(
        &self,
        change: &PrivateUserAddressChange,
    ) -> Result<Option<JobWithRecord>, DbError> {
        Ok(Some(email("address changed", &change.previous_email)))
    }

    async fn tell_previous_address(&self, change: PrivateUserAddressChange) {
        self.told_later.lock().push(change.previous_email);
    }
}

/// The emails that wait in the queue.
async fn waiting(world: &World) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "idempotency_key" FROM "ou_jobs"
           WHERE "idempotency_key" LIKE 'email:%' ORDER BY "idempotency_key" DESC"#,
    )
    .fetch_all(&world.pool)
    .await
}

/// Has the queue take no emails.
const FULL: &str = r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "takes_no_email"
    CHECK ("idempotency_key" NOT LIKE 'email:%') NOT VALID"#;

/// Has it take them again.
const OPEN: &str = r#"ALTER TABLE "ou_jobs" DROP CONSTRAINT "takes_no_email""#;

/// Nobody is added to a private status page, and nobody's address is changed, without the email
/// that says so.
#[tokio::test]
async fn a_private_user_is_written_with_the_email_that_tells_them_or_not_at_all() -> TestResult {
    let owed = Arc::new(Owed::default());
    let relay = PrivateUserInvitationsRelay::new();
    assert!(relay.fill(Arc::clone(&owed) as Arc<dyn PrivateUserInvitations>));
    let world = World::with(|deps| deps.with_private_user_invitations(relay)).await?;
    let world = ou_testkit::or_skip!(world);
    let root = InteractionProps::root();
    let page = json!({ "name": "Acme Status", "slug": "acme-status" });
    let page = world.insert("StatusPage", page).await?;
    let columns = json!({
        "projectId": world.project, "statusPageId": page, "email": "ada@example.com",
    });

    sqlx::query(FULL).execute(&world.pool).await?;
    let refused = world.create(PRIVATE_USER, columns.clone(), &root).await;
    assert!(refused.is_err(), "{refused:?}");
    let added: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "StatusPagePrivateUser""#)
        .fetch_one(&world.pool)
        .await?;
    assert_eq!(added, 0);
    // The invitation did not go out, so it is not counted.
    assert_eq!(*owed.counts.lock(), (1, 1));

    sqlx::query(OPEN).execute(&world.pool).await?;
    let ada = world.create(PRIVATE_USER, columns, &root).await?;
    assert_eq!(*owed.counts.lock(), (2, 1));
    assert_eq!(waiting(&world).await?, ["email:invited:ada@example.com"]);
    let token = owed.tokens.lock().pop().ok_or("no invitation")?;
    let hash = ou_crypto::legacy_hash_bare(&token, world.svc.encryption_secret());
    let row = world.row(PRIVATE_USER, ada).await?;
    assert_eq!(row["resetPasswordToken"], json!(hash));

    sqlx::query(FULL).execute(&world.pool).await?;
    let moved = json!({ "email": "ada@new.example" });
    let refused = world
        .update(PRIVATE_USER, &[ada], moved.clone(), &root)
        .await;
    assert!(refused.is_err(), "{refused:?}");
    let row = world.row(PRIVATE_USER, ada).await?;
    assert_eq!(row["email"], json!("ada@example.com"));

    sqlx::query(OPEN).execute(&world.pool).await?;
    let changed = world.update(PRIVATE_USER, &[ada], moved, &root).await?;
    assert_eq!(changed, 1);
    let told = "email:address changed:ada@example.com";
    assert_eq!(
        waiting(&world).await?,
        ["email:invited:ada@example.com", told]
    );
    assert!(owed.told_later.lock().is_empty(), "each has its job");
    Ok(())
}
