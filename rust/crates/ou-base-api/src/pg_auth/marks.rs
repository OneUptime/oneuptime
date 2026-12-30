//! Which of the permission sets a server keeps in Valkey (or in its own cache) still count.
//!
//! A set is written after the rows it is built from were read, and what somebody may do can
//! change in between, on this server or another. So a set says under which marks it was built:
//! the person's, and for a set in a project the project's too. They are asked for before the
//! rows are read, and a change takes the mark away once its own rows are written. No mark is
//! used twice, and a set counts only while its marks are there: one built from what was before
//! a change never counts after it, in whatever order the servers read and wrote.

use ou_cache::{CacheBackend, CacheError};
use serde_json::{Map, Value};
use std::time::Duration;
use uuid::Uuid;

/// What the keys of all marks start with.
pub const PERMISSION_MARK_KEYS_START: &str = "permissions-mark-";

/// How long a mark lasts, and so how long a set can count: whatever goes wrong with telling of
/// a change, a set is built from the rows again after an hour.
pub(super) const LIFETIME: Duration = Duration::from_secs(60 * 60);

/// The field of a kept set that names the marks it was built under.
const FIELD: &str = "marks";

/// The key of a person's mark: every set of theirs is built under it.
pub(super) fn person(user_id: &str) -> String {
    format!(
        "{PERMISSION_MARK_KEYS_START}user-{}",
        user_id.to_lowercase()
    )
}

/// The key of a project's mark: everybody's set in the project is built under it.
pub(super) fn project(project_id: &str) -> String {
    format!(
        "{PERMISSION_MARK_KEYS_START}project-{}",
        project_id.to_lowercase()
    )
}

/// The marks for sets that are built from now on: under each of `keys` the one there, or a new
/// one. They are to be asked for before the rows of the sets are read.
pub(super) async fn for_new_sets(
    cache: &dyn CacheBackend,
    keys: &[String],
) -> Result<Vec<String>, CacheError> {
    futures::future::try_join_all(keys.iter().map(|key| there_or_new(cache, key))).await
}

async fn there_or_new(cache: &dyn CacheBackend, key: &str) -> Result<String, CacheError> {
    if let Some(mark) = cache.get(key).await? {
        return Ok(mark);
    }
    let mark = Uuid::new_v4().simple().to_string();
    cache.set(key, mark.clone(), LIFETIME).await?;
    Ok(mark)
}

/// `set`, the text of a JSON object, with the marks it was built under.
pub(super) fn under(set: &str, marks: &[&str]) -> String {
    let fields = set.strip_suffix('}').unwrap_or(set);
    format!(r#"{fields},"{FIELD}":{}}}"#, Value::from(marks.join(".")))
}

/// The set (a JSON object) kept under `key`, while it counts: it was built under the marks that
/// are under `keys` now.
pub(super) async fn kept(
    cache: &dyn CacheBackend,
    key: &str,
    keys: &[String],
) -> Result<Option<Map<String, Value>>, CacheError> {
    let marks = futures::future::try_join_all(keys.iter().map(|key| cache.get(key)));
    let (set, marks) = futures::future::try_join(cache.get(key), marks).await?;
    let marks: Option<Vec<String>> = marks.into_iter().collect();
    let (Some(set), Some(marks)) = (set, marks) else {
        return Ok(None);
    };
    let set = serde_json::from_str::<Map<String, Value>>(&set).ok();
    Ok(set.filter(|set| set.get(FIELD).and_then(Value::as_str) == Some(marks.join(".").as_str())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::testing::each_server_cache;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Whether the set under `key` counts.
    async fn counts(
        cache: &dyn CacheBackend,
        key: &str,
        keys: &[String],
    ) -> Result<bool, CacheError> {
        Ok(kept(cache, key, keys).await?.is_some())
    }

    #[tokio::test]
    async fn a_set_counts_while_every_mark_it_was_built_under_is_there() -> TestResult {
        for server in each_server_cache().await? {
            let cache: Arc<dyn CacheBackend> = server.clone();
            let cache = cache.as_ref();
            let run = Uuid::new_v4().to_string();
            let key = format!("set-{run}");
            let keys = [person(&run), project(&run)];
            assert_ne!(keys[0], keys[1]);
            assert!(!counts(cache, &key, &keys).await?, "nothing is kept");

            let marks = for_new_sets(cache, &keys).await?;
            assert_eq!(for_new_sets(cache, &keys).await?, marks, "they stay");
            assert_ne!(marks[0], marks[1]);
            let set = under(r#"{"name":"Ada"}"#, &[&marks[0], &marks[1]]);
            cache.set(&key, set.clone(), LIFETIME).await?;
            let read = kept(cache, &key, &keys).await?.ok_or("it counts")?;
            assert_eq!(read["name"], "Ada");

            for gone in &keys {
                cache.set(&key, set.clone(), LIFETIME).await?;
                let marks = for_new_sets(cache, &keys).await?;
                let now = under(r#"{"name":"Bo"}"#, &[&marks[0], &marks[1]]);
                cache.set(&key, now.clone(), LIFETIME).await?;
                assert!(counts(cache, &key, &keys).await?);
                cache.delete(gone).await?;
                assert!(!counts(cache, &key, &keys).await?, "a mark is gone");
                for_new_sets(cache, &keys).await?;
                assert!(!counts(cache, &key, &keys).await?, "another one is there");
                cache.set(&key, now, LIFETIME).await?;
                assert!(!counts(cache, &key, &keys).await?, "written late");
            }

            // A set of a server of an older release names none; and what is no set is none.
            for other in [r#"{"name":"Ada"}"#, r#"{"marks":7}"#, "[]", "no JSON"] {
                cache.set(&key, other.to_string(), LIFETIME).await?;
                assert!(!counts(cache, &key, &keys).await?, "{other}");
            }
        }
        Ok(())
    }

    #[test]
    fn the_marks_of_one_person_or_project_are_the_same_in_any_spelling() {
        assert_eq!(person("AbC"), "permissions-mark-user-abc");
        assert_eq!(project("AbC"), "permissions-mark-project-abc");
        assert_eq!(under(r#"{"a":1}"#, &["m", "n"]), r#"{"a":1,"marks":"m.n"}"#);
    }
}
