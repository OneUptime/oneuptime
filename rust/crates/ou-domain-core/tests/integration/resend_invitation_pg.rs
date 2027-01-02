//! Resend Invitation (`POST /team-member/:id/resend-invitation`, #17054): where the email goes and
//! what it says, who may send it, and what whoever pressed it reads when nothing went.

use super::invitation_emails_pg::{
    link_of, resend_route, Acme, Refusal, Whom, INVITATIONS_AN_HOUR, SIGN_IN,
};
use super::leaving_a_project_pg::TestResult;
use super::team_memberships_pg::project_and_team;
use axum::http::{Method, StatusCode};
use ou_auth::message_limits::invitation_refusal;
use ou_cache::DistributedLock;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

const GONE: &str = "They are no longer invited to this team. Reload the page to see who is.";
const JOINED: &str =
    "They have joined the project already, so there is no invitation to send again.";

/// What a refusal says to whoever pressed the button.
fn said(answer: &Value) -> &str {
    answer["message"].as_str().unwrap_or_default()
}

/// It goes to the address the project invited, wherever their account has moved, with a new link
/// for what they have to do now, and names whoever sends it.
#[tokio::test]
async fn an_invitation_is_sent_again_to_the_address_that_was_invited() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let hugo = acme.account("Hugo", false).await?;
    let membership = acme.invite(Whom::Named("hugo@example.com")).await?;
    let first = link_of(&acme.email().await?)?;
    let owners = acme.scene.team("ProjectOwner").await?;
    let (petra, _) = acme.scene.person(false, &[owners]).await?;
    acme.name(petra.id, "Petra").await?;
    acme.name(hugo, "Hugo.elsewhere").await?;

    let answer = acme.resend(&petra, membership).await?;
    let sent = json!({ "teamMemberId": membership, "email": "hugo@example.com", "sent": true });
    assert_eq!(answer, (StatusCode::OK, sent));
    let email = acme.email().await?;
    assert_eq!(email.to, "hugo@example.com");
    assert_eq!(email.subject, "Petra invited you to Acme");
    assert_eq!(email.reply_to.as_deref(), Some("petra@example.com"));
    let register = format!("{SIGN_IN}/register?email=hugo%40example.com&token=");
    let again = link_of(&email)?;
    assert!(again.starts_with(&register) && again != first, "{again}");

    // He has created his account since.
    sqlx::query(r#"UPDATE "User" SET "password" = 'a hash' WHERE "_id" = $1"#)
        .bind(hugo)
        .execute(acme.pool())
        .await?;
    let (status, answer) = acme.resend(&petra, membership).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(link_of(&acme.email().await?)?, SIGN_IN);
    Ok(())
}

/// Somebody the project invited by their address and then added to another team, picked from its
/// people, is sent that team's invitation at the address the project knows too.
#[tokio::test]
async fn an_invitation_to_another_team_is_sent_again_to_the_address_that_was_invited() -> TestResult
{
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let hugo = acme.account("Hugo", false).await?;
    acme.invite(Whom::Named("hugo@example.com")).await?;
    acme.email().await?;
    acme.name(hugo, "Hugo.elsewhere").await?;
    let another = acme.invite(Whom::Picked(hugo)).await?;
    let sent = json!({ "teamMemberId": another, "email": "hugo@example.com", "sent": true });
    let answer = acme.resend(&acme.olive, another).await?;
    assert_eq!(answer, (StatusCode::OK, sent));
    assert_eq!(acme.email().await?.to, "hugo@example.com");
    Ok(())
}

/// Whoever may invite somebody to that team sends it again: with the permission to invite, but
/// not to a team that may do more than they may; and a master admin, who works in no project.
#[tokio::test]
async fn whoever_may_invite_to_a_team_sends_its_invitations_again() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let hugo = acme.account("Hugo", false).await?;
    let to_members = acme.invite(Whom::Picked(hugo)).await?;
    acme.email().await?;
    let owners = acme.scene.team("ProjectOwner").await?;
    let owners = (acme.scene.project, owners);
    let to_owners = acme.membership(owners, hugo, false).await?;

    let members = acme.scene.team("ProjectMember").await?;
    let inviters = acme.scene.team("InviteProjectTeamMembers").await?;
    let (viewer, _) = acme.scene.person(false, &[members]).await?;
    let (inviter, _) = acme.scene.person(false, &[members, inviters]).await?;
    let (stranger, _) = acme.scene.person(false, &[]).await?;
    for (person, membership) in [
        (&viewer, to_members),
        (&stranger, to_members),
        (&inviter, to_owners),
    ] {
        let (status, answer) = acme.resend(person, membership).await?;
        assert!(status.is_client_error(), "{status} {answer}");
        assert!(!said(&answer).is_empty(), "{answer}");
    }
    acme.nothing_was_sent().await?;

    let (status, answer) = acme.resend(&inviter, to_members).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(acme.email().await?.to, "hugo@example.com");

    let (master_admin, _) = acme.scene.person(true, &[]).await?;
    let (status, answer) = acme
        .scene
        .ask_as_cookie_without_tenant(&master_admin, Method::POST, &resend_route(to_owners), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(acme.email().await?.to, "hugo@example.com");
    Ok(())
}

/// An invitation that is gone, and one of another project, are answered alike. Whoever is in the
/// project, through this team or another, has none.
#[tokio::test]
async fn there_is_no_invitation_to_send_to_whoever_joined_or_was_taken_out() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let hugo = acme.account("Hugo", true).await?;
    let elsewhere = project_and_team(acme.pool()).await?;
    let theirs = acme.membership(elsewhere, hugo, false).await?;
    for membership in [Uuid::new_v4(), theirs] {
        let (status, answer) = acme.resend(&acme.olive, membership).await?;
        assert_eq!((status, said(&answer)), (StatusCode::NOT_FOUND, GONE));
    }

    let (first, second) = (
        acme.scene.team("ProjectMember").await?,
        acme.scene.team("Viewer").await?,
    );
    let project = acme.scene.project;
    let waiting = acme.membership((project, first), hugo, false).await?;
    let accepted = acme.membership((project, second), hugo, true).await?;
    for membership in [waiting, accepted] {
        let (status, answer) = acme.resend(&acme.olive, membership).await?;
        assert_eq!((status, said(&answer)), (StatusCode::BAD_REQUEST, JOINED));
    }
    acme.nothing_was_sent().await
}

/// What the mail server says against an email is said to whoever sent it, and the email is not
/// counted. One the mail server took without a word may have gone, and counts.
#[tokio::test]
async fn whoever_sends_an_invitation_again_is_told_why_it_did_not_go() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let membership = acme.invite(Whom::Named("hugo@example.com")).await?;
    acme.email().await?;
    *acme.mail.refusal.lock() = Some(Refusal::NoSuchMailbox);
    for _ in 0..=INVITATIONS_AN_HOUR {
        let (status, answer) = acme.resend(&acme.olive, membership).await?;
        let refused =
            "The invitation email to hugo@example.com was not sent. 550 5.1.1 No such mailbox";
        assert_eq!((status, said(&answer)), (StatusCode::BAD_REQUEST, refused));
    }
    *acme.mail.refusal.lock() = Some(Refusal::Silence);
    // The first email counts too.
    for _ in 1..INVITATIONS_AN_HOUR {
        let (status, answer) = acme.resend(&acme.olive, membership).await?;
        let unknown = "The invitation email to hugo@example.com may not have been sent: the mail service did not answer in time. Check the Email tab of the project's Notification Logs before you send it again.";
        assert_eq!((status, said(&answer)), (StatusCode::BAD_REQUEST, unknown));
    }
    let (status, answer) = acme.resend(&acme.olive, membership).await?;
    let too_many = invitation_refusal("hugo@example.com");
    assert_eq!(
        (status, said(&answer)),
        (StatusCode::TOO_MANY_REQUESTS, too_many.as_str())
    );
    Ok(())
}

/// A server that cannot send email says who can set it up.
#[tokio::test]
async fn a_server_without_email_says_who_can_set_it_up() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let membership = acme.invite(Whom::Named("hugo@example.com")).await?;
    acme.email().await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "smtpHost" = NULL, "smtpFromEmail" = NULL"#)
        .execute(acme.pool())
        .await?;
    let (master_admin, _) = acme.scene.person(true, &[]).await?;
    for (person, who) in [
        (&acme.olive, "Ask your server's admin to set up email."),
        (
            &master_admin,
            "Set up email in the Admin Dashboard, or send them their invitation link yourself.",
        ),
    ] {
        let (status, answer) = acme.resend(person, membership).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        let told = format!(
            "This server cannot send email yet, so their invitation cannot be sent again. {who}"
        );
        assert_eq!(said(&answer), told);
    }
    Ok(())
}

/// A second press while the first is being sent sends nothing more.
#[tokio::test]
async fn an_invitation_is_sent_again_once_at_a_time() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let hugo = acme.account("Hugo", false).await?;
    let membership = acme.invite(Whom::Named("hugo@example.com")).await?;
    acme.email().await?;
    let key = format!(
        "TeamMemberService.resendInvitation:{}-{hugo}",
        acme.scene.project
    );
    let held = acme.locks.acquire(&key, Duration::from_secs(60)).await?;
    let held = held.ok_or("another press holds it")?;
    let (status, answer) = acme.resend(&acme.olive, membership).await?;
    let being_sent =
        "Their invitation is being sent again already. Wait a moment, then reload the page.";
    assert_eq!(
        (status, said(&answer)),
        (StatusCode::BAD_REQUEST, being_sent)
    );
    acme.nothing_was_sent().await?;

    assert!(acme.locks.release(&held).await?);
    for _ in 0..2 {
        let (status, answer) = acme.resend(&acme.olive, membership).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(acme.email().await?.to, "hugo@example.com");
    }
    Ok(())
}
