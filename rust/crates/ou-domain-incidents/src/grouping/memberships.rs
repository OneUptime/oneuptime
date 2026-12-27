//! Which episodes a record may be in: once in each of them, and in one only where its project says
//! so (`limitIncidentsToOneEpisode`, `limitAlertsToOneEpisode`). Whoever puts a record in an
//! episode holds its memberships first ([`hold_memberships`], or [`lock_key`] as the lock of a
//! create), then asks what is in the way, and writes: a second add of the record made at the same
//! moment waits, and then sees the first.

use super::PgEpisodeMeta;
use crate::state::EpisodeKind;
use sqlx::{AssertSqlSafe, PgConnection, PgExecutor};
use uuid::Uuid;

/// The most records a refusal names one by one; any more are counted.
const MAX_RECORDS_NAMED: usize = 10;

/// The lock that a record's memberships are changed under, in the transaction that writes them.
pub(crate) fn lock_key(kind: EpisodeKind, record_id: Uuid) -> String {
    let records = PgEpisodeMeta::for_kind(kind).rec_table;
    format!("episode-memberships:{records}:{record_id}")
}

/// Holds the memberships of the records until the transaction `connection` is in ends.
pub(crate) async fn hold_memberships(
    connection: &mut PgConnection,
    kind: EpisodeKind,
    record_ids: &[Uuid],
) -> Result<(), sqlx::Error> {
    let mut keys: Vec<String> = record_ids.iter().map(|id| lock_key(kind, *id)).collect();
    // Always in one order, so that no two wait for each other.
    keys.sort_unstable();
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended(key, 0)) FROM unnest($1::text[]) AS key",
    )
    .bind(&keys)
    .execute(connection)
    .await?;
    Ok(())
}

/// The episode that keeps a record of the project out of `episode_id`: that one itself where the
/// record is in it already, or else the last one it was added to, in a project that allows one for
/// each. With no `episode_id`, the one that keeps the record out of any other.
pub(crate) async fn episode_in_the_way(
    executor: impl PgExecutor<'_>,
    kind: EpisodeKind,
    (project_id, record_id): (Uuid, Uuid),
    episode_id: Option<Uuid>,
) -> Result<Option<Uuid>, sqlx::Error> {
    let meta = PgEpisodeMeta::for_kind(kind);
    sqlx::query_scalar(AssertSqlSafe(format!(
        r#"SELECT member."{ep_col}"
           FROM "{member_table}" member
           JOIN "{ep_table}" episode
             ON episode."_id" = member."{ep_col}" AND episode."deletedAt" IS NULL
           WHERE member."projectId" = $1 AND member."{rec_col}" = $2
             AND member."deletedAt" IS NULL
             AND (member."{ep_col}" = $3
                  OR EXISTS (SELECT 1 FROM "Project"
                             WHERE "_id" = $1 AND "deletedAt" IS NULL AND "{limit_one_col}"))
           ORDER BY member."{ep_col}" = $3 DESC NULLS LAST,
                    COALESCE(member."addedAt", member."createdAt") DESC, member."_id"
           LIMIT 1"#,
        ep_col = meta.ep_col,
        member_table = meta.member_table,
        ep_table = meta.ep_table,
        rec_col = meta.rec_col,
        limit_one_col = meta.limit_one_col,
    )))
    .bind(project_id)
    .bind(record_id)
    .bind(episode_id)
    .fetch_optional(executor)
    .await
}

/// Says of the record's membership in the episode, just written under the lock, that it is its
/// first, where the record is in no other. An index lets one membership of a record say so.
pub(crate) async fn mark_first_membership(
    connection: &mut PgConnection,
    kind: EpisodeKind,
    record_id: Uuid,
    episode_id: Uuid,
) -> Result<(), sqlx::Error> {
    let meta = PgEpisodeMeta::for_kind(kind);
    sqlx::query(AssertSqlSafe(format!(
        r#"UPDATE "{member_table}"
           SET "isFirstMembership" = TRUE
           WHERE "{rec_col}" = $1 AND "{ep_col}" = $2 AND "deletedAt" IS NULL
             AND NOT EXISTS (SELECT 1 FROM "{member_table}" other
                             WHERE other."{rec_col}" = $1 AND other."{ep_col}" <> $2
                               AND other."deletedAt" IS NULL)"#,
        member_table = meta.member_table,
        rec_col = meta.rec_col,
        ep_col = meta.ep_col,
    )))
    .bind(record_id)
    .bind(episode_id)
    .execute(connection)
    .await?;
    Ok(())
}

/// How the refusals name the records of a kind, and where the switch is that allows one episode
/// for each (`EpisodeSingleMembershipKind` in `packages/Common/Types/Episode`).
struct RecordWords {
    singular: &'static str,
    plural: &'static str,
    title: &'static str,
    rule: &'static str,
    switch: &'static str,
}

const INCIDENTS: RecordWords = RecordWords {
    singular: "incident",
    plural: "incidents",
    title: "Incident",
    rule: "an incident can be in only one episode in this project",
    switch: "Incidents > Settings > Fields & Workflow > Episode Membership",
};

const ALERTS: RecordWords = RecordWords {
    singular: "alert",
    plural: "alerts",
    title: "Alert",
    rule: "an alert can be in only one episode in this project",
    switch: "Alerts > Settings > Templates & Fields > Episode Membership",
};

const fn words_of(kind: EpisodeKind) -> &'static RecordWords {
    match kind {
        EpisodeKind::Incident => &INCIDENTS,
        EpisodeKind::Alert => &ALERTS,
    }
}

/// Why a record does not join an episode it is in already.
pub(crate) fn rejoin_refusal(kind: EpisodeKind) -> String {
    let singular = words_of(kind).singular;
    format!("This {singular} is already a member of this episode.")
}

/// Why a record does not join an episode while it is in another, in a project that allows one for
/// each (`EpisodeSingleMembership.getAddRefusal`). Both are named by their numbers, which are empty
/// for one that is not named.
pub(crate) fn add_refusal(kind: EpisodeKind, record: &str, episode: &str) -> String {
    let words = words_of(kind);
    let subject = match record {
        "" => format!("This {}", words.singular),
        number => format!("{} {number}", words.title),
    };
    let (held_in, leave) = match episode {
        "" => ("another episode".to_string(), "that episode".to_string()),
        number => (format!("episode {number}"), format!("episode {number}")),
    };
    format!(
        "{subject} is already in {held_in}, and {}. Remove it from {leave} first, or turn this off in {}.",
        words.rule, words.switch
    )
}

/// Why no episode is created with records that are in one already, in a project that allows one for
/// each (`EpisodeSingleMembership.getNewEpisodeRefusal`): `records` are their numbers, empty for
/// one without.
pub(crate) fn new_episode_refusal(kind: EpisodeKind, records: &[String]) -> String {
    let words = words_of(kind);
    if let [record] = records {
        let subject = match record.as_str() {
            "" => format!("One of the {}", words.plural),
            number => format!("{} {number}", words.title),
        };
        return format!(
            "{subject} is already in an episode, and {}. Leave it out, or remove it from its episode first.",
            words.rule
        );
    }
    let subject = if records.iter().any(String::is_empty) {
        format!("{} of the {}", records.len(), words.plural)
    } else {
        named_together(records, words)
    };
    format!(
        "{subject} are already in an episode, and {}. Leave them out, or remove them from their episodes first.",
        words.rule
    )
}

/// "INC-1, INC-2 and INC-3", and past the most that are named "INC-1, ... and 5 more incidents".
fn named_together(records: &[String], words: &RecordWords) -> String {
    let (named, rest) = records.split_at(records.len().min(MAX_RECORDS_NAMED));
    match (rest.len(), named.split_last()) {
        (0, Some((last, before))) if !before.is_empty() => {
            format!("{} and {last}", before.join(", "))
        }
        (0, _) => named.concat(),
        (1, _) => format!("{} and 1 more {}", named.join(", "), words.singular),
        (more, _) => format!("{} and {more} more {}", named.join(", "), words.plural),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sentences of `packages/Common/Tests/Types/Episode/EpisodeSingleMembership.test.ts`.
    #[test]
    fn a_refused_add_names_the_record_and_its_episode_as_far_as_they_are_known() {
        assert_eq!(
            add_refusal(EpisodeKind::Incident, "INC-12", "IE-3"),
            "Incident INC-12 is already in episode IE-3, and an incident can be in only one \
             episode in this project. Remove it from episode IE-3 first, or turn this off in \
             Incidents > Settings > Fields & Workflow > Episode Membership."
        );
        assert_eq!(
            add_refusal(EpisodeKind::Alert, "", ""),
            "This alert is already in another episode, and an alert can be in only one episode in \
             this project. Remove it from that episode first, or turn this off in Alerts > \
             Settings > Templates & Fields > Episode Membership."
        );
        assert_eq!(
            rejoin_refusal(EpisodeKind::Alert),
            "This alert is already a member of this episode."
        );
    }

    #[test]
    fn a_new_episode_is_refused_with_the_first_ten_of_its_records_named() {
        let numbers = |count: usize| (1..=count).map(|n| format!("ALT-{n}")).collect::<Vec<_>>();
        let subject = |records: &[String]| {
            let refusal = new_episode_refusal(EpisodeKind::Alert, records);
            let (subject, rest) = refusal.split_once(" already in an episode, and an alert ")?;
            let is_one = subject.ends_with(" is");
            let left_out = if is_one {
                "Leave it out"
            } else {
                "Leave them out"
            };
            rest.contains(left_out).then(|| subject.to_string())
        };
        let ten = numbers(10).join(", ");
        for (records, wanted) in [
            (numbers(1), "Alert ALT-1 is".to_string()),
            (vec![String::new()], "One of the alerts is".to_string()),
            (numbers(2), "ALT-1 and ALT-2 are".to_string()),
            (numbers(3), "ALT-1, ALT-2 and ALT-3 are".to_string()),
            (
                vec!["ALT-1".to_string(), String::new()],
                "2 of the alerts are".to_string(),
            ),
            (numbers(11), format!("{ten} and 1 more alert are")),
            (numbers(15), format!("{ten} and 5 more alerts are")),
        ] {
            assert_eq!(subject(&records), Some(wanted));
        }
    }
}
