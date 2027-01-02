//! What somebody agreed to before consents named their provider (release 19.1.0 and earlier): their
//! project's single sign-on, whichever provider it was. It is carried over to the provider that
//! they agreed to, where that can be told, and nobody is asked again.
//!
//! Only PostgreSQL holds any: the in-memory store has never run that release.

use self::Since::{Removed, Stayed};
use crate::common::{saml_provider, sends_email, App, Idp, TestResult};
use crate::common::{PROJECT, PROVIDER, TEAM};
use crate::oidc_checks::Fallible;
use crate::second_step_after_sso::{asked_on_a_page, sends, Answer};
use crate::second_step_codes::{ada_with_an_app, now};
use crate::sso_confirmation::open_page;
use crate::sso_consents::signs_in;
use chrono::{DateTime, Utc};
use ou_auth::crypto_tokens::generate_totp_code;
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::router::IdentityStore;
use ou_auth::sso_consent::{ConsentProvider, ProviderToConfirm, OIDC, SAML};
use ou_auth::testing::TwinResult;
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use sqlx::PgPool;
use uuid::Uuid;

/// A provider that a project had: of which kind, when it was made and last changed, and what became
/// of it.
type Had = (&'static str, &'static str, &'static str, Since);

/// Whether a provider is still there. Nothing is left of the row of one that was removed: only
/// sessions say that it was there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Since {
    Stayed,
    Removed,
}

/// Somebody who agreed to a project's single sign-on, and what came before and after.
struct Case {
    what: &'static str,
    /// When they did.
    agreed: &'static str,
    had: &'static [Had],
    /// When they signed in, and through which of the providers. Sessions have said that since
    /// 20 November 2026.
    signed_in: &'static [(&'static str, Option<usize>)],
    /// The provider that it is carried over to.
    stands_for: Option<usize>,
}

/// An edit is one from before the moment when everybody could read how the old consents fell
/// short, or from after it.
const LAST_EDIT_FROM_BEFORE: &str = "2027-01-01T00:00:00";
const FIRST_EDIT_FROM_AFTER: &str = "2027-01-01T00:00:01";

/// Two that were there when they agreed, of which the second was removed since.
const ONE_OF_TWO_IS_LEFT: &[Had] = &[
    (SAML, "2026-12-01", "2026-12-01", Stayed),
    (SAML, "2026-12-01", "2026-12-01", Removed),
];

const CASES: &[Case] = &[
    Case {
        what: "the only provider, as it was",
        agreed: "2026-12-10",
        had: &[(SAML, "2026-12-01", "2026-12-01", Stayed)],
        signed_in: &[],
        stands_for: Some(0),
    },
    Case {
        what: "edited since, before the moment",
        agreed: "2026-12-10",
        had: &[(SAML, "2026-12-01", LAST_EDIT_FROM_BEFORE, Stayed)],
        signed_in: &[],
        stands_for: Some(0),
    },
    Case {
        what: "edited after the moment",
        agreed: "2026-12-10",
        had: &[(SAML, "2026-12-01", FIRST_EDIT_FROM_AFTER, Stayed)],
        signed_in: &[],
        stands_for: None,
    },
    Case {
        what: "agreed to after the moment, as it was edited by then",
        agreed: "2027-01-03",
        had: &[(OIDC, "2026-12-01", "2027-01-02", Stayed)],
        signed_in: &[],
        stands_for: Some(0),
    },
    Case {
        what: "agreed to after the moment, and edited since",
        agreed: "2027-01-03",
        had: &[(OIDC, "2026-12-01", "2027-01-04", Stayed)],
        signed_in: &[],
        stands_for: None,
    },
    Case {
        what: "added later",
        agreed: "2026-12-10",
        had: &[(SAML, "2026-12-11", "2026-12-11", Stayed)],
        signed_in: &[("2026-12-12", Some(0))],
        stands_for: None,
    },
    Case {
        what: "the only one of its time, and one added later",
        agreed: "2026-12-10",
        had: &[
            (SAML, "2026-12-01", "2026-12-01", Stayed),
            (SAML, "2026-12-11", "2026-12-11", Stayed),
        ],
        signed_in: &[],
        stands_for: Some(0),
    },
    Case {
        what: "the same, and they signed in through the one added later",
        agreed: "2026-12-10",
        had: &[
            (SAML, "2026-12-01", "2026-12-01", Stayed),
            (SAML, "2026-12-11", "2026-12-11", Stayed),
        ],
        signed_in: &[("2026-12-12", Some(1))],
        stands_for: Some(0),
    },
    Case {
        what: "two of its time, and nothing says which",
        agreed: "2026-12-10",
        had: &[
            (SAML, "2026-12-01", "2026-12-01", Stayed),
            (OIDC, "2026-12-01", "2026-12-01", Stayed),
        ],
        signed_in: &[("2026-12-09", Some(0))],
        stands_for: None,
    },
    Case {
        what: "two of its time, and the first sign-in since was through the second",
        agreed: "2026-12-10",
        had: &[
            (SAML, "2026-12-01", "2026-12-01", Stayed),
            (OIDC, "2026-12-01", "2026-12-01", Stayed),
        ],
        signed_in: &[
            ("2026-12-09", Some(0)),
            ("2026-12-11", Some(1)),
            ("2026-12-12", Some(0)),
        ],
        stands_for: Some(1),
    },
    Case {
        what: "two of its time, and the first session since that says which names the second",
        agreed: "2026-11-10",
        had: &[
            (SAML, "2026-11-01", "2026-11-01", Stayed),
            (OIDC, "2026-11-01", "2026-11-01", Stayed),
        ],
        signed_in: &[("2026-11-10", None), ("2026-11-21", Some(1))],
        stands_for: Some(1),
    },
    Case {
        what: "two of its time, and the first sign-in that says which is from after the moment",
        agreed: "2026-12-10",
        had: &[
            (SAML, "2026-12-01", "2026-12-01", Stayed),
            (SAML, "2026-12-01", "2026-12-01", Stayed),
        ],
        signed_in: &[(FIRST_EDIT_FROM_AFTER, Some(0))],
        stands_for: None,
    },
    Case {
        what: "two of its time, agreed to after the moment",
        agreed: "2027-01-03",
        had: &[
            (SAML, "2026-12-01", "2026-12-01", Stayed),
            (SAML, "2026-12-01", "2026-12-01", Stayed),
        ],
        signed_in: &[("2027-01-03", Some(0))],
        stands_for: None,
    },
    Case {
        what: "two of its time, and the first sign-in since was through one added later",
        agreed: "2026-12-10",
        had: &[
            (SAML, "2026-12-01", "2026-12-01", Stayed),
            (SAML, "2026-12-01", "2026-12-01", Stayed),
            (SAML, "2026-12-11", "2026-12-11", Stayed),
        ],
        signed_in: &[("2026-12-12", Some(2)), ("2026-12-13", Some(0))],
        stands_for: Some(0),
    },
    Case {
        what: "two of its time, and the one they signed in through was edited after the moment",
        agreed: "2026-12-10",
        had: &[
            (SAML, "2026-12-01", FIRST_EDIT_FROM_AFTER, Stayed),
            (SAML, "2026-12-01", "2026-12-01", Stayed),
        ],
        signed_in: &[("2026-12-11", Some(0))],
        stands_for: None,
    },
    Case {
        what: "two of its time, and one was removed since",
        agreed: "2026-12-10",
        had: ONE_OF_TWO_IS_LEFT,
        signed_in: &[],
        stands_for: Some(0),
    },
    Case {
        what: "the same, and they signed in through the one that stayed",
        agreed: "2026-12-10",
        had: ONE_OF_TWO_IS_LEFT,
        signed_in: &[("2026-12-11", Some(0)), ("2026-12-12", Some(1))],
        stands_for: Some(0),
    },
    Case {
        what: "the same, and they signed in through the one that was removed",
        agreed: "2026-12-10",
        had: ONE_OF_TWO_IS_LEFT,
        signed_in: &[("2026-12-11", Some(1)), ("2026-12-12", Some(0))],
        stands_for: None,
    },
    Case {
        what: "the same, after the moment",
        agreed: "2026-12-10",
        had: ONE_OF_TWO_IS_LEFT,
        signed_in: &[(FIRST_EDIT_FROM_AFTER, Some(1))],
        stands_for: None,
    },
    Case {
        what: "the only one of its time, as another had been removed by then",
        agreed: "2026-12-10",
        had: &[
            (OIDC, "2026-12-01", "2026-12-01", Removed),
            (SAML, "2026-12-01", "2026-12-01", Stayed),
        ],
        signed_in: &[("2026-12-05", Some(0))],
        stands_for: Some(1),
    },
];

/// `2026-12-10`, or `2026-12-10T12:00:00`, as a time.
fn at(when: &str) -> Fallible<DateTime<Utc>> {
    let when = match when.len() {
        10 => format!("{when}T00:00:00Z"),
        _ => format!("{when}Z"),
    };
    Ok(when.parse()?)
}

fn store(pool: &PgPool) -> PgIdentityStore {
    let config = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, "secret");
    PgIdentityStore::new(pool.clone(), &config)
}

/// The provider `id` as a sign-in through it finds it, if it is there.
async fn provider_now(pool: &PgPool, kind: &str, id: Uuid) -> Fallible<Option<ConsentProvider>> {
    let (store, id) = (store(pool), id.to_string());
    let found = match kind {
        SAML => {
            let provider = store.find_saml_provider(&id).await?;
            provider.as_ref().map(ProviderToConfirm::from)
        }
        _ => {
            let provider = store.find_oidc_provider(&id).await?;
            provider.as_ref().map(ProviderToConfirm::from)
        }
    };
    Ok(found.map(|provider| provider.consent))
}

/// Removes the provider `id` as the API does: for good.
async fn remove_provider(pool: &PgPool, kind: &str, id: Uuid) -> TestResult {
    let sql = match kind {
        SAML => r#"DELETE FROM "ProjectSSO" WHERE "_id" = $1"#,
        _ => r#"DELETE FROM "ProjectOIDC" WHERE "_id" = $1"#,
    };
    let removed = sqlx::query(sql).bind(id).execute(pool).await?;
    assert_eq!(removed.rows_affected(), 1);
    Ok(())
}

/// Somebody in a project, both made for one case.
struct Person {
    id: Uuid,
    project: Uuid,
    providers: Vec<(&'static str, Uuid)>,
}

impl Person {
    async fn of(pool: &PgPool, case: &Case) -> Fallible<Self> {
        let (id, project, team) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
               VALUES ($1, 1, 'Ada', $1::text || '@example.com', $1::text, true)"#,
        )
        .bind(id)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Acme', $1::text)"#,
        )
        .bind(project)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'On call', $1::text)"#,
        )
        .bind(team)
        .bind(project)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team)
        .bind(id)
        .execute(pool)
        .await?;
        let mut person = Self {
            id,
            project,
            providers: Vec::new(),
        };
        person.agreed(pool, case.agreed).await?;
        for had in case.had {
            person.has_a_provider(pool, had).await?;
        }
        for (when, through) in case.signed_in {
            let provider = through.map(|n| person.providers[n].1);
            person.signed_in(pool, when, provider).await?;
        }
        for ((.., since), (kind, id)) in case.had.iter().zip(&person.providers) {
            if *since == Removed {
                remove_provider(pool, kind, *id).await?;
            }
        }
        Ok(person)
    }

    /// Agrees as the release before kept it.
    async fn agreed(&self, pool: &PgPool, when: &str) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "UserProjectSsoConsent" ("_id", "version", "userId", "projectId",
                   "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.id)
        .bind(self.project)
        .bind(at(when)?)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn has_a_provider(&mut self, pool: &PgPool, had: &Had) -> TestResult {
        let (kind, made, changed, _) = *had;
        let sql = match kind {
            SAML => {
                r#"INSERT INTO "ProjectSSO" ("_id", "projectId", "createdAt", "updatedAt",
                       "version", "isEnabled", "name", "description", "signatureMethod",
                       "digestMethod", "signOnURL", "issuerURL", "publicCertificate")
                   VALUES ($1, $2, $3, $4, 1, true, 'Okta', 'Sign in', 'RSA-SHA256', 'SHA256',
                       'https://idp.example.com/saml', 'https://idp.example.com', 'certificate')"#
            }
            _ => {
                r#"INSERT INTO "ProjectOIDC" ("_id", "projectId", "createdAt", "updatedAt",
                       "version", "isEnabled", "name", "description", "discoveryURL", "issuerURL",
                       "clientId", "clientSecret", "scopes", "emailClaimName", "nameClaimName")
                   VALUES ($1, $2, $3, $4, 1, true, 'Entra', 'Sign in', 'https://idp.example.com',
                       'https://idp.example.com', 'oneuptime', 'secret', 'openid email profile',
                       'email', 'name')"#
            }
        };
        let id = Uuid::new_v4();
        sqlx::query(sql)
            .bind(id)
            .bind(self.project)
            .bind(at(made)?)
            .bind(at(changed)?)
            .execute(pool)
            .await?;
        self.providers.push((kind, id));
        Ok(())
    }

    async fn signed_in(&self, pool: &PgPool, when: &str, through: Option<Uuid>) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "UserSession" ("_id", "version", "userId", "createdAt", "updatedAt",
                   "refreshToken", "refreshTokenExpiresAt", "isRevoked", "additionalInfo")
               VALUES ($1, 1, $2, $3, $3, $1::text, $3, true,
                   jsonb_build_object('projectId', $4::text, 'ssoProviderId', $5::text))"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.id)
        .bind(at(when)?)
        .bind(self.project.to_string())
        .bind(through.map(|provider| provider.to_string()))
        .execute(pool)
        .await?;
        Ok(())
    }

    /// The providers that may sign them in, with nobody asked again.
    async fn may_sign_in_through(&self, pool: &PgPool) -> Fallible<Vec<usize>> {
        let mut may = Vec::new();
        for (n, (kind, id)) in self.providers.iter().enumerate() {
            let Some(provider) = provider_now(pool, kind, *id).await? else {
                continue;
            };
            let (project, person) = (self.project.to_string(), self.id.to_string());
            let store = store(pool);
            let consent = store.find_project_sso_consent(&project, &person, &provider);
            if consent.await?.is_some() {
                may.push(n);
            }
        }
        Ok(may)
    }
}

/// Everybody of [`CASES`], each in a project of their own.
async fn everybody(pool: &PgPool) -> Fallible<Vec<(&'static Case, Person)>> {
    let mut people = Vec::new();
    for case in CASES {
        people.push((case, Person::of(pool, case).await?));
    }
    Ok(people)
}

/// Asserts that each of `people` may sign in through the provider `expected` of their case, and
/// through no other, with nobody asked again.
async fn assert_may_sign_in(
    pool: &PgPool,
    people: &[(&Case, Person)],
    expected: impl Fn(&Case) -> Option<usize>,
) -> TestResult {
    let mut wrong = Vec::new();
    for (case, person) in people {
        let may = person.may_sign_in_through(pool).await?;
        if may != Vec::from_iter(expected(case)) {
            wrong.push(format!("{}: {may:?}", case.what));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

/// What the job does in a run.
async fn carry_over(store: &PgIdentityStore) -> Result<u64, AuthError> {
    let (mut carried_over, mut after) = (0, Uuid::nil());
    loop {
        let providers = store.providers_of_consents_from_before(after).await?;
        let Some(last) = providers.last() else {
            return Ok(carried_over);
        };
        after = last.id;
        for provider in &providers {
            carried_over += store.carry_over_consents_from_before(provider).await?;
        }
    }
}

/// Changes `column` of every provider, as an admin who edits it does: later than anything else
/// that happens here.
async fn edit_every_provider(pool: &PgPool, column: &str, value: &str) -> TestResult {
    for table in ["ProjectSSO", "ProjectOIDC"] {
        let sql = format!(r#"UPDATE "{table}" SET "{column}" = $1, "updatedAt" = $2"#);
        let edited = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(value);
        let edited = edited.bind(at("2027-02-01")?);
        edited.execute(pool).await?;
    }
    Ok(())
}

/// It stands for a provider that was there when they agreed, and that nobody has edited since the
/// later of that and the moment when the fix became public: the one that they signed in through
/// first, or the only one where none of their sessions says so. Where there are more, only a
/// session from before the moment says which.
#[tokio::test]
async fn a_consent_from_before_stands_for_the_provider_that_was_agreed_to() -> TwinResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let people = everybody(&pool).await?;
    assert_may_sign_in(&pool, &people, |case| case.stands_for).await?;
    // Nor somebody who is not in the project.
    sqlx::query(r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = false"#)
        .execute(&pool)
        .await?;
    assert_may_sign_in(&pool, &people, |_| None).await?;
    Ok(())
}

/// Written down for that provider, it is a consent like any other: a new name or other teams ask
/// nobody, whether or not they have signed in since, and another identity server asks everybody.
/// It is written down once, however often the job runs.
#[tokio::test]
async fn a_consent_from_before_is_written_down_for_its_provider() -> TwinResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (store, people) = (store(&pool), everybody(&pool).await?);
    let stand = CASES.iter().filter(|case| case.stands_for.is_some());
    assert_eq!(carry_over(&store).await?, stand.count() as u64);
    edit_every_provider(&pool, "name", "The same one").await?;
    assert_may_sign_in(&pool, &people, |case| case.stands_for).await?;
    assert_eq!(carry_over(&store).await?, 0);

    // It is as old as it was, and as it was given: past no second step.
    let kept: Vec<(DateTime<Utc>, bool)> = sqlx::query_as(
        r#"SELECT "createdAt", "isSecondStepPassed" FROM "UserProjectSsoConsent"
           WHERE "providerFingerprint" IS NOT NULL"#,
    )
    .fetch_all(&pool)
    .await?;
    for (given, is_second_step_passed) in kept {
        let agreed = CASES.iter().map(|case| at(case.agreed));
        assert!(agreed.collect::<Fallible<Vec<_>>>()?.contains(&given));
        assert!(!is_second_step_passed);
    }

    edit_every_provider(&pool, "issuerURL", "https://idp.evil.example").await?;
    assert_may_sign_in(&pool, &people, |_| None).await?;
    Ok(())
}

/// The ones left over end, a day later: that one of two providers is removed then says nothing of
/// the other. Those that can be carried over are not ended.
#[tokio::test]
async fn a_consent_that_stands_for_no_provider_ends() -> TwinResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (store, people) = (store(&pool), everybody(&pool).await?);
    let left = CASES.iter().filter(|case| case.stands_for.is_none());
    assert_eq!(store.end_consents_from_before().await?, left.count() as u64);
    for (case, person) in &people {
        if let (Some((.., Stayed)), None) = (case.had.get(1), case.stands_for) {
            let (kind, second) = person.providers[1];
            remove_provider(&pool, kind, second).await?;
        }
    }
    assert_may_sign_in(&pool, &people, |case| case.stands_for).await?;
    assert!(store.has_consents_from_before().await?);
    carry_over(&store).await?;
    assert!(!store.has_consents_from_before().await?);
    assert_eq!(store.end_consents_from_before().await?, 0);
    assert_may_sign_in(&pool, &people, |case| case.stands_for).await?;
    Ok(())
}

/// The case most people are of.
const ONE_PROVIDER: Case = Case {
    what: "the only provider, as it was",
    agreed: "2026-12-10",
    had: &[(SAML, "2026-12-01", "2026-12-01", Stayed)],
    signed_in: &[],
    stands_for: Some(0),
};

/// A project of many people, gone through by two servers at once: everybody's is written down
/// once. Somebody who has a consent for the provider of their own keeps it, and the second of two
/// that a server of the release before kept ends with the ones left over.
#[tokio::test]
async fn everybody_of_a_large_project_is_carried_over_once() -> TwinResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (one, other) = (store(&pool), store(&pool));
    let first = Person::of(&pool, &ONE_PROVIDER).await?;
    let mut people = vec![first.id];
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
           SELECT id, 1, 'Ada', id::text || '@example.com', id::text, true
           FROM (SELECT gen_random_uuid() AS id FROM generate_series(1, 250)) made"#,
    )
    .execute(&pool)
    .await?;
    let others: Vec<Uuid> = sqlx::query_scalar(r#"SELECT "_id" FROM "User" WHERE "_id" <> $1"#)
        .bind(first.id)
        .fetch_all(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation")
           SELECT gen_random_uuid(), 1, t."projectId", t."_id", person, true
           FROM "Team" t, unnest($1::uuid[]) person"#,
    )
    .bind(&others)
    .execute(&pool)
    .await?;
    people.extend(others);
    let person = |id: Uuid| Person {
        id,
        project: first.project,
        providers: first.providers.clone(),
    };
    for id in &people[1..] {
        person(*id).agreed(&pool, "2026-12-11").await?;
    }
    let (twice, confirmed) = (people[1], people[2]);
    person(twice).agreed(&pool, "2026-12-12").await?;
    let provider = provider_now(&pool, SAML, first.providers[0].1).await?;
    let provider = provider.ok_or("no provider")?;
    let (project, id) = (first.project.to_string(), confirmed.to_string());
    let gives = one.give_project_sso_consent(&project, &id, &provider, true, None);
    assert!(gives.await?);

    let (by_one, by_other) = tokio::join!(carry_over(&one), carry_over(&other));
    assert_eq!(by_one? + by_other?, people.len() as u64 - 1);
    let named: Vec<(Uuid, bool, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "userId", "isSecondStepPassed", "createdAt" FROM "UserProjectSsoConsent"
           WHERE "projectSsoId" = $1 AND "providerFingerprint" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(first.providers[0].1)
    .bind(&provider.fingerprint)
    .fetch_all(&pool)
    .await?;
    assert_eq!(named.len(), people.len());
    for (id, is_second_step_passed, given) in named {
        assert!(people.contains(&id));
        assert_eq!(is_second_step_passed, id == confirmed);
        // The first of the two: when they agreed.
        assert!(id != twice || given == at("2026-12-11")?, "{given}");
    }
    // The second one of the one, and the old one of the other.
    assert_eq!(one.end_consents_from_before().await?, 2);
    assert!(!one.has_consents_from_before().await?);
    Ok(())
}

/// A provider that is switched off, or whose project is blocked, signs nobody in, and what people
/// agreed to is written down all the same: it may sign them in again.
#[tokio::test]
async fn a_provider_that_signs_nobody_in_now_is_carried_over_to_as_well() -> TwinResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = store(&pool);
    for (table, column, meanwhile) in [
        ("ProjectSSO", "isEnabled", false),
        ("Project", "isBlocked", true),
    ] {
        let person = Person::of(&pool, &ONE_PROVIDER).await?;
        let set = async |to: bool| {
            let sql = format!(r#"UPDATE "{table}" SET "{column}" = $1"#);
            let set = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(to);
            set.execute(&pool).await
        };
        set(meanwhile).await?;
        assert_eq!(carry_over(&store).await?, 1, "{column}");
        set(!meanwhile).await?;
        edit_every_provider(&pool, "name", "The same one").await?;
        assert_eq!(person.may_sign_in_through(&pool).await?, [0], "{column}");
    }
    Ok(())
}

/// An admin who edits a provider while the job is at it changed it after people agreed, and is
/// not overlooked. Somebody whose account is being written at that moment is left to the next run,
/// and holds up nobody.
#[tokio::test]
async fn what_changes_meanwhile_is_not_overlooked() -> TwinResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = store(&pool);
    let person = Person::of(&pool, &ONE_PROVIDER).await?;
    let mut writes = pool.begin().await?;
    sqlx::query(r#"UPDATE "User" SET "name" = 'Ada Lovelace' WHERE "_id" = $1"#)
        .bind(person.id)
        .execute(&mut *writes)
        .await?;
    assert_eq!(carry_over(&store).await?, 0);
    writes.commit().await?;
    assert!(store.has_consents_from_before().await?);

    let found = store.providers_of_consents_from_before(Uuid::nil()).await?;
    let [provider] = found.as_slice() else {
        return Err(format!("{found:?}").into());
    };
    // Back then, as the clock of the test's database may not be asked.
    let edit = r#"UPDATE "ProjectSSO" SET "issuerURL" = 'https://idp.evil.example',
        "updatedAt" = '2026-12-30T00:00:00Z'"#;
    sqlx::query(edit).execute(&pool).await?;
    assert_eq!(store.carry_over_consents_from_before(provider).await?, 0);
    assert_eq!(carry_over(&store).await?, 1);
    assert_eq!(person.may_sign_in_through(&pool).await?, [0]);
    Ok(())
}

/// Ada, who agreed to sign in to `PROJECT` in December, when a consent was to a project and named
/// none of its providers, and the secret of her authenticator app. `PROVIDER` was there, and was
/// edited before the fix became public.
async fn ada_from_before(has_two_factor: bool) -> Fallible<(App, Idp, String)> {
    let (app, idp) = (App::cloud()?, Idp::new()?);
    sends_email(&app);
    app.seed_project_saml(&idp, 10);
    let (ada, secret) =
        ada_with_an_app(&app, |ada| ada.enable_two_factor_auth = has_two_factor).await?;
    let teams = [TEAM.to_string()];
    app.store
        .add_user_to_project_teams(PROJECT, &ada.id, &teams)
        .await?;
    // Written with the next read.
    app.store.find_saml_provider(PROVIDER).await?;
    let pool = app.store.postgres().ok_or("no PostgreSQL")?.pool();
    sqlx::query(r#"UPDATE "ProjectSSO" SET "createdAt" = $1, "updatedAt" = $2"#)
        .bind(at("2026-12-01")?)
        .bind(at(LAST_EDIT_FROM_BEFORE)?)
        .execute(pool)
        .await?;
    let ada = Person {
        id: Uuid::parse_str(&ada.id)?,
        project: Uuid::parse_str(PROJECT)?,
        providers: Vec::new(),
    };
    ada.agreed(pool, "2026-12-10").await?;
    Ok((app, idp, secret))
}

/// Nobody is asked at a sign-in, before the job has run or after it, and nobody is for the
/// provider's new name.
async fn somebody_from_before_signs_in_as_ever(is_written_down: bool) -> TestResult {
    let (app, idp, _) = ada_from_before(false).await?;
    let store = app.store.postgres().ok_or("no PostgreSQL")?;
    if is_written_down {
        assert_eq!(carry_over(store).await?, 1);
        edit_every_provider(store.pool(), "name", "The same one").await?;
    }
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    let moved = Idp::new()?;
    app.store
        .seed_saml_provider(saml_provider(PROVIDER, &moved, &[TEAM]));
    // Written with the next read.
    app.store.find_saml_provider(PROVIDER).await?;
    edit_every_provider(store.pool(), "name", "The same one").await?;
    assert!(!signs_in(&app, &moved, PROVIDER).await?);
    assert_eq!(app.extended_outbox().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_consent_from_before_signs_its_person_in() -> TwinResult {
    for is_written_down in [false, true] {
        let signs_in = somebody_from_before_signs_in_as_ever(is_written_down);
        ou_auth::testing::postgres(signs_in).await?;
    }
    Ok(())
}

/// It was given without the second step that their account has. They are asked for that, on a page
/// and not by email, and once.
async fn somebody_with_two_factor_from_before_is_asked_for_a_code(
    is_written_down: bool,
) -> TestResult {
    let (app, idp, secret) = ada_from_before(true).await?;
    let store = app.store.postgres().ok_or("no PostgreSQL")?;
    if is_written_down {
        assert_eq!(carry_over(store).await?, 1);
    }
    let (_, asked) = open_page(&app, &asked_on_a_page(&app, &idp).await?).await?;
    let code = generate_totp_code(&secret, now()?)?;
    let answer = sends(&app, &asked, &code).await?;
    assert!(matches!(answer, Answer::To(_)), "{answer:?}");
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    // The old one, where it is left, can do no more.
    assert_eq!(carry_over(store).await?, 0);
    let left = store.end_consents_from_before().await?;
    assert_eq!(left, u64::from(!is_written_down));
    assert!(signs_in(&app, &idp, PROVIDER).await?);
    Ok(())
}

#[tokio::test]
async fn a_consent_from_before_passes_no_second_step() -> TwinResult {
    for is_written_down in [false, true] {
        let asks = somebody_with_two_factor_from_before_is_asked_for_a_code(is_written_down);
        ou_auth::testing::postgres(asks).await?;
    }
    Ok(())
}
