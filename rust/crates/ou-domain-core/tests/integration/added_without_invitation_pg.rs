//! People are added to teams without an invitation while the master admin of a self-hosted server
//! has it so (`GlobalConfig.addTeamMembersWithoutInvitation`, #14611): whoever adds them, they are
//! in the project at once, and the email says that they are. Everything else an invitation is held
//! to stays, and until it is turned on nobody joins unasked.

use super::invitation_emails_pg::{address_of, link_of, Acme, Whom, INVITATIONS_AN_HOUR, SIGN_IN};
use super::leaving_a_project_pg::TestResult;
use ou_db_pg::{DbError, InteractionProps, UserPermission, UserType};
use ou_domain_core::hooks::{SCIM_PUSH_GROUPS_INVITE_MESSAGE, TEAM_MEMBER_ALREADY_INVITED_MESSAGE};
use ou_testkit::or_skip;
use uuid::Uuid;

/// Turns the setting on or off, as the Admin Dashboard saves it.
async fn add_without_invitation(acme: &Acme, is_on: bool) -> TestResult {
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "addTeamMembersWithoutInvitation" = $2 WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .bind(is_on)
    .execute(acme.pool())
    .await?;
    Ok(())
}

/// Whether the person of a membership has joined, with the time of it, and otherwise the address
/// their invitation went to.
async fn has_joined(acme: &Acme, membership: Uuid) -> TestResult<(bool, Option<String>)> {
    let (is_accepted, has_time, address): (bool, bool, Option<String>) = sqlx::query_as(
        r#"SELECT "hasAcceptedInvitation", "invitationAcceptedAt" IS NOT NULL, "inviteeEmail"
           FROM "TeamMember" WHERE "_id" = $1"#,
    )
    .bind(membership)
    .fetch_one(acme.pool())
    .await?;
    assert_eq!(is_accepted, has_time, "since when they are in the project");
    Ok((is_accepted, address))
}

const JOINED: (bool, Option<String>) = (true, None);

/// Whoever is added is in the project with the request that adds them: by their address or picked
/// from the accounts, by a person, an API key or a master admin. The email says who added them and
/// asks them to accept nothing. Somebody new gets an account that waits for them, and its link.
#[tokio::test]
async fn whoever_is_added_is_in_the_project_at_once_and_is_told_so() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    add_without_invitation(&acme, true).await?;
    acme.account("Grace", true).await?;
    let ivy = acme.account("Ivy", true).await?;
    let (mira, _) = acme.scene.person(true, &[]).await?;
    acme.name(mira.id, "Mira").await?;
    let api_key = InteractionProps {
        user_id: None,
        user_type: UserType::Api,
        api_key_id: Some(Uuid::new_v4().to_string()),
        ..acme.olive()
    };
    let master_admin = InteractionProps::master_admin(Some(mira.id.to_string()));
    let (by_olive, by_a_key) = ("Olive added you to Acme", "You have been added to Acme");
    for (by, whom, address, has_signed_up, subject) in [
        (
            acme.olive(),
            Whom::Named("new@example.com"),
            "new@example.com",
            false,
            by_olive,
        ),
        (
            acme.olive(),
            Whom::Named("Grace@example.com"),
            "grace@example.com",
            true,
            by_olive,
        ),
        (
            acme.olive(),
            Whom::Picked(ivy),
            "ivy@example.com",
            true,
            by_olive,
        ),
        (
            api_key,
            Whom::Named("hugo@example.com"),
            "hugo@example.com",
            false,
            by_a_key,
        ),
        (
            master_admin,
            Whom::Named("jo@example.com"),
            "jo@example.com",
            false,
            "Mira added you to Acme",
        ),
    ] {
        let team = acme.scene.team("ProjectMember").await?;
        let membership = acme.add(by, team, whom).await??;
        assert_eq!(has_joined(&acme, membership).await?, JOINED, "{address}");

        let email = acme.email().await?;
        assert_eq!(
            (email.to.as_str(), email.subject.as_str()),
            (address, subject)
        );
        let (page, told) = if has_signed_up {
            let told = "Sign in to get started - there is nothing for you to accept.";
            (SIGN_IN.to_string(), told)
        } else {
            let their_own = address.replace('@', "%40");
            let told =
                "Create your account to get started - your access is already waiting for you.";
            (format!("{SIGN_IN}/register?email={their_own}&token="), told)
        };
        let link = link_of(&email)?;
        assert!(link.starts_with(&page), "{address}: {link}");
        assert!(email.html.contains(told), "{address}: {}", email.html);
        assert!(!email.html.contains("invited you"), "{}", email.html);
        if !has_signed_up {
            let made: (bool, bool) = sqlx::query_as(
                r#"SELECT "password" IS NULL, "isEmailVerified" FROM "User" WHERE "email" = $1"#,
            )
            .bind(address)
            .fetch_one(acme.pool())
            .await?;
            assert_eq!(made, (true, true), "{address}: nobody has signed up to it");
        }
    }
    Ok(())
}

/// It counts for the next person added, on and off. What was sent before waits for its answer all
/// the same, until its person is added to another team of the project.
#[tokio::test]
async fn it_counts_for_whoever_is_added_from_then_on() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let waits = |name: &str| (false, Some(address_of(name)));
    let grace = acme.account("Grace", true).await?;
    let invited = acme.invite(Whom::Picked(grace)).await?;
    assert_eq!(has_joined(&acme, invited).await?, waits("Grace"));
    assert_eq!(acme.email().await?.subject, "Olive invited you to Acme");

    add_without_invitation(&acme, true).await?;
    assert_eq!(has_joined(&acme, invited).await?, waits("Grace"));
    let added = acme.invite(Whom::Picked(grace)).await?;
    assert_eq!(has_joined(&acme, added).await?, JOINED);
    assert!(has_joined(&acme, invited).await?.0);

    add_without_invitation(&acme, false).await?;
    let hugo = acme.invite(Whom::Named("hugo@example.com")).await?;
    assert_eq!(has_joined(&acme, hugo).await?, waits("Hugo"));
    let email = acme.email().await?;
    assert_eq!(
        (email.to.as_str(), email.subject.as_str()),
        ("hugo@example.com", "Olive invited you to Acme")
    );
    Ok(())
}

/// On OneUptime Cloud nobody is added unasked, whatever the row says: not by a project's owner, and
/// not by a master admin who does not say so. A membership OneUptime makes itself says whether its
/// person has joined, on every server.
#[tokio::test]
async fn oneuptime_cloud_and_oneuptimes_own_memberships_do_not_go_by_it() -> TestResult {
    for is_hosted in [true, false] {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let acme = Acme::start_on(pool, is_hosted).await?;
        add_without_invitation(&acme, true).await?;
        let (mira, _) = acme.scene.person(true, &[]).await?;
        acme.name(mira.id, "Mira").await?;
        let asks = if is_hosted {
            let mira = InteractionProps::master_admin(Some(mira.id.to_string()));
            vec![
                (acme.olive(), "Olive invited you to Acme"),
                (mira, "Mira invited you to Acme"),
            ]
        } else {
            vec![(InteractionProps::root(), "You have been invited to Acme")]
        };
        for (by, subject) in asks {
            let team = acme.scene.team("ProjectMember").await?;
            let address = format!("{}@example.com", Uuid::new_v4().simple());
            let invited = acme.add(by, team, Whom::Named(&address)).await??;
            let waits = (false, Some(address));
            assert_eq!(has_joined(&acme, invited).await?, waits, "{subject}");
            assert_eq!(acme.email().await?.subject, subject);
        }
    }
    Ok(())
}

/// One email tells somebody, however many teams they are added to within the hour, whether they
/// have signed up yet or not. Whoever left is told when they are added again, no more often than
/// a project may email an address: joining waits for no email.
#[tokio::test]
async fn one_email_tells_somebody_and_joining_waits_for_none() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    add_without_invitation(&acme, true).await?;
    for _ in 0..3 {
        let hugo = acme.invite(Whom::Named("hugo@example.com")).await?;
        assert_eq!(has_joined(&acme, hugo).await?, JOINED);
    }
    assert_eq!(acme.email().await?.to, "hugo@example.com");
    acme.nothing_was_sent().await?;

    let grace = acme.account("Grace", true).await?;
    for time in 0..INVITATIONS_AN_HOUR + 2 {
        let membership = acme.invite(Whom::Picked(grace)).await?;
        assert_eq!(has_joined(&acme, membership).await?, JOINED, "time {time}");
        if time < INVITATIONS_AN_HOUR {
            let email = acme.email().await?;
            assert_eq!(
                (email.to.as_str(), email.subject.as_str()),
                ("grace@example.com", "Olive added you to Acme"),
                "time {time}"
            );
        }
        // She leaves by herself, or Olive takes her out.
        let by = if time % 2 == 0 {
            InteractionProps::root_for_person(grace)
        } else {
            acme.olive()
        };
        acme.remove(by, membership).await?;
    }
    acme.nothing_was_sent().await
}

/// Whoever may not invite somebody may not add them either: twice to a team, to a team that may do
/// more than they may, or to teams an identity provider keeps. Nothing is written, and nobody hears
/// of it.
#[tokio::test]
async fn what_an_invitation_is_refused_an_addition_is_too() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    add_without_invitation(&acme, true).await?;
    let (members, owners) = (
        acme.scene.team("ProjectMember").await?,
        acme.scene.team("ProjectOwner").await?,
    );
    let hugo = Whom::Named("hugo@example.com");
    acme.add(acme.olive(), members, hugo).await??;
    assert_eq!(acme.email().await?.to, "hugo@example.com");
    let twice = acme.add(acme.olive(), members, hugo).await?;
    let known = TEAM_MEMBER_ALREADY_INVITED_MESSAGE.to_string();
    assert_eq!(twice, Err(DbError::BadData(known)));

    let mut admin = acme.olive();
    for access in admin.user_tenant_access_permission.values_mut() {
        access.permissions = vec![UserPermission::allow("ProjectAdmin")];
    }
    let new = Whom::Named("new@example.com");
    let above = acme.add(admin.clone(), owners, new).await?;
    assert!(above.is_err(), "an admin adds nobody to the owners");
    acme.add(admin, members, new).await??;
    assert_eq!(acme.email().await?.to, "new@example.com");

    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" ("_id", "version", "projectId", "name", "bearerToken",
               "enablePushGroups")
           VALUES (gen_random_uuid(), 1, $1, 'Identity provider', 'a token', true)"#,
    )
    .bind(acme.scene.project)
    .execute(acme.pool())
    .await?;
    let kept = acme.add(acme.olive(), owners, new).await?;
    let theirs = SCIM_PUSH_GROUPS_INVITE_MESSAGE.to_string();
    assert_eq!(kept, Err(DbError::BadData(theirs)));

    let of_owners: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "TeamMember" WHERE "teamId" = $1"#)
            .bind(owners)
            .fetch_one(acme.pool())
            .await?;
    assert_eq!(of_owners, 0);
    sqlx::query(r#"DELETE FROM "ProjectSCIM""#)
        .execute(acme.pool())
        .await?;
    acme.nothing_was_sent().await
}

/// A project that has its people sign in with single sign-on has these do so too: they are in it,
/// and the email leads to that sign-in.
#[tokio::test]
async fn a_project_that_requires_single_sign_on_asks_it_of_whoever_is_added() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    add_without_invitation(&acme, true).await?;
    acme.manage_sign_in().await?;
    let grace = acme.account("Grace", true).await?;
    let sso = format!("{SIGN_IN}/sso/{}", acme.scene.project);
    let register = format!("{SIGN_IN}/register?email=new%40example.com&token=");
    for (whom, page) in [
        (Whom::Named("new@example.com"), register),
        (Whom::Picked(grace), sso),
    ] {
        let membership = acme.invite(whom).await?;
        assert_eq!(has_joined(&acme, membership).await?, JOINED, "{whom:?}");
        let email = acme.email().await?;
        assert_eq!(email.subject, "Olive added you to Acme");
        let link = link_of(&email)?;
        assert!(link.starts_with(&page), "{whom:?}: {link}");
        let html = &email.html;
        assert!(html.contains("Sign In with SSO"), "{whom:?}: {html}");
    }
    Ok(())
}
