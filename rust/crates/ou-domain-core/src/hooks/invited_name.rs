//! The name typed with an invitation, for an account that was there already (Node's
//! `TeamMemberService.nameUnclaimedAccount`).

use super::*;
use tracing::error;

/// Gives the account of `user_id` the name, if nobody has claimed it yet and it has none: what
/// its sign-up form starts with. Decided in the write, so that an account claimed or named
/// meanwhile keeps what it has. Run beside the invitation's answer: how long that takes tells
/// nobody whether the address has been invited before.
pub(super) async fn name_unclaimed_account(pool: PgPool, user_id: String, name: String) {
    let named = sqlx::query(
        r#"UPDATE "User" SET "name" = $2, "version" = "version" + 1, "updatedAt" = now()
           WHERE "_id" = $1::uuid AND COALESCE("name", '') = '' AND COALESCE("password", '') = ''
             AND "deletedAt" IS NULL"#,
    )
    .bind(&user_id)
    .bind(&name)
    .execute(&pool)
    .await;
    if let Err(error) = named {
        error!(%user_id, %error, "an account was not given the name typed with its invitation");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_testkit::or_skip;

    #[tokio::test]
    async fn an_account_that_is_claimed_or_has_a_name_keeps_what_it_has(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        for (name, password, afterwards) in [
            (None, None, Some("Ada Lovelace")),
            (Some(""), Some(""), Some("Ada Lovelace")),
            (Some("Ada"), None, Some("Ada")),
            (None, Some("a-password-s-hash"), None),
        ] {
            let person = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name", "password")
                   VALUES ($1, 1, $2, $3, $4, $5)"#,
            )
            .bind(person)
            .bind(format!("{person}@example.com"))
            .bind(person.to_string())
            .bind(name)
            .bind(password)
            .execute(&pool)
            .await?;
            let typed = "Ada Lovelace".to_string();
            name_unclaimed_account(pool.clone(), person.to_string(), typed).await;
            let kept: Option<String> =
                sqlx::query_scalar(r#"SELECT "name" FROM "User" WHERE "_id" = $1"#)
                    .bind(person)
                    .fetch_one(&pool)
                    .await?;
            assert_eq!(kept.as_deref(), afterwards, "{name:?}, {password:?}");
        }
        Ok(())
    }
}
