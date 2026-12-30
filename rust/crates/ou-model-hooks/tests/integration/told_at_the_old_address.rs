//! A status page's private user is told, at the address they had, that it was changed: by the
//! page's team, by the organization's identity provider through SCIM, or by OneUptime itself
//! (Node's `StatusPagePrivateUserService.tellPreviousAddressesOfChange`, #10156).

use crate::support::{refusal, TestResult, World};
use async_trait::async_trait;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps, UpdateBy};
use ou_model_hooks::private_user_invitations::{
    InvitationCount, InvitationDecision, PrivateUserAddressChange, PrivateUserAddressChanger,
    PrivateUserInvitation, PrivateUserInvitations, PrivateUserInvitationsRelay,
    PrivateUserResource,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const PRIVATE_USER: &str = "StatusPagePrivateUser";

/// Keeps what the hooks have the old addresses told.
#[derive(Default)]
struct Told(Mutex<Vec<PrivateUserAddressChange>>);

#[async_trait]
impl PrivateUserInvitations for Told {
    async fn decide(
        &self,
        _kind: PrivateUserResource,
        _project_id: &str,
        _resource_id: &str,
        _email: &str,
    ) -> Result<InvitationDecision, DbError> {
        Ok(InvitationDecision::AlreadySent)
    }

    async fn give_back(
        &self,
        _kind: PrivateUserResource,
        _resource_id: &str,
        _count: InvitationCount,
    ) {
    }

    async fn send(&self, _invitation: PrivateUserInvitation) {}

    async fn tell_previous_address(&self, change: PrivateUserAddressChange) {
        self.0.lock().push(change);
    }
}

impl Told {
    /// Everything told so far, once there are `count` of them: no write waits for its emails.
    async fn once(&self, count: usize) -> Vec<PrivateUserAddressChange> {
        for _ in 0..200 {
            if self.0.lock().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.0.lock().clone()
    }
}

/// Gives `users` the address `email`. SCIM names the identity provider in what the write carries
/// beside its columns; so may a request, which is not believed.
async fn change_address(
    world: &World,
    users: &[Uuid],
    email: &str,
    (props, names_the_identity_provider): (&InteractionProps, bool),
) -> Result<u64, DbError> {
    let one = |name: &str, value: Value| Map::from_iter([(name.to_string(), value)]);
    let query = one("_id", json!({ "_type": "Includes", "value": users }));
    let mut update = UpdateBy::new(query, one("email", json!(email)), props.clone());
    if names_the_identity_provider {
        update.misc_data_props = one("emailAddressChangedBy", json!("IdentityProvider"));
    }
    let table = find_table(PRIVATE_USER).ok_or_else(|| DbError::Database("no table".into()))?;
    world.svc.update_by(table, update).await
}

#[tokio::test]
async fn the_address_a_status_pages_private_user_had_is_told_that_it_was_changed() -> TestResult {
    let told = Arc::new(Told::default());
    let relay = PrivateUserInvitationsRelay::new();
    assert!(relay.fill(Arc::clone(&told) as Arc<dyn PrivateUserInvitations>));
    let world = World::with(|deps| deps.with_private_user_invitations(relay)).await?;
    let world = ou_testkit::or_skip!(world);
    let german = json!({ "name": "Acme Status", "slug": "acme-status", "defaultLanguage": "de" });
    let german = world.insert("StatusPage", german).await?;
    let other = json!({ "name": "Beta Status", "slug": "beta-status" });
    let other = world.insert("StatusPage", other).await?;
    let user = |page: Uuid, email: &str| json!({ "statusPageId": page, "email": email });
    let ana = world
        .insert(PRIVATE_USER, user(german, "ana@old.example"))
        .await?;
    world
        .insert(PRIVATE_USER, user(german, "bo@old.example"))
        .await?;
    let cy = world
        .insert(PRIVATE_USER, user(other, "cy@old.example"))
        .await?;

    let (owner, root) = (world.as_owner(), InteractionProps::root());
    // The address they have already, and one that somebody else on the page has: nothing changes.
    change_address(&world, &[ana], "Ana@old.example", (&owner, false)).await?;
    let taken = change_address(&world, &[ana], "bo@old.example", (&owner, false)).await;
    assert_eq!(
        refusal(taken),
        "This user is already invited to this status page."
    );
    // The team, a team that says it is the identity provider, SCIM, and OneUptime.
    for (count, (email, props, names_the_identity_provider)) in [
        ("Ana@first.example", &owner, false),
        ("ana@second.example", &owner, true),
        ("ana@third.example", &root, true),
        ("ana@fourth.example", &root, false),
    ]
    .into_iter()
    .enumerate()
    {
        let by = (props, names_the_identity_provider);
        assert_eq!(change_address(&world, &[ana], email, by).await?, 1);
        assert_eq!(told.once(count + 1).await.len(), count + 1, "{email}");
    }
    // One write for people of two pages: each is told of their own page.
    let both = change_address(&world, &[ana, cy], "team@new.example", (&owner, false)).await?;
    assert_eq!(both, 2);

    let changed =
        |user: Uuid, page: Uuid, previous: &str, new: &str, changed_by| PrivateUserAddressChange {
            private_user_id: user.to_string(),
            status_page_id: page.to_string(),
            // English is the language of a page that was given none.
            language: Some(if page == german { "de" } else { "en" }.to_string()),
            previous_email: previous.to_string(),
            new_email: new.to_string(),
            changed_by,
        };
    let ana_moved = |from: &str, to: &str, changed_by| changed(ana, german, from, to, changed_by);
    let team = PrivateUserAddressChanger::StatusPageTeam;
    let scim = PrivateUserAddressChanger::IdentityProvider;
    let one_uptime = PrivateUserAddressChanger::OneUptime;
    let mut heard = told.once(6).await;
    heard.sort_by_key(|change| {
        (
            change.new_email == "team@new.example",
            change.status_page_id != german.to_string(),
        )
    });
    assert_eq!(
        heard,
        [
            ana_moved("ana@old.example", "ana@first.example", team),
            ana_moved("ana@first.example", "ana@second.example", team),
            ana_moved("ana@second.example", "ana@third.example", scim),
            ana_moved("ana@third.example", "ana@fourth.example", one_uptime),
            ana_moved("ana@fourth.example", "team@new.example", team),
            changed(cy, other, "cy@old.example", "team@new.example", team),
        ]
    );
    Ok(())
}
