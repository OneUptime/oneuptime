//! A message that is sent to a monitor - a request, an email, an SNMP trap - comes once, so it is
//! judged again when that failed, also when it failed in the middle, with some of its incidents
//! and alerts opened already (#17754). What a message opens has an id that comes of the message
//! and of what is opened, so the next try knows what is there and opens the rest.

use super::series_pass::RecordToOpen;
use super::*;
use ou_crypto::hmac_sha256_bytes;

/// The first bytes of an id say which message it comes of, up to the one that holds a UUID's
/// version.
const OF_THE_MESSAGE: usize = 6;

/// What tells a message from every other one of its monitor.
#[derive(Clone)]
pub(crate) struct MessageKey([u8; 32]);

impl std::fmt::Debug for MessageKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MessageKey(..)")
    }
}

impl MessageKey {
    /// The key of `message`: its id, or all it says. `secret` is a secret that is in the message,
    /// or else what kind of message it is.
    pub(crate) fn of(secret: &str, message: &str) -> Self {
        Self(hmac_sha256_bytes(secret.as_bytes(), message.as_bytes()))
    }

    /// The id of something the message makes that `names` name.
    pub(crate) fn id_of(&self, names: &[&str]) -> Uuid {
        let named = hmac_sha256_bytes(&self.0, json!(names).to_string().as_bytes());
        let mut id = [0_u8; 16];
        id[..8].copy_from_slice(&self.0[..8]);
        id[8..].copy_from_slice(&named[..8]);
        uuid::Builder::from_random_bytes(id).into_uuid()
    }

    /// Whether the message made what has this id.
    pub(super) fn made(&self, id: Uuid) -> bool {
        id.as_bytes()[..OF_THE_MESSAGE] == self.0[..OF_THE_MESSAGE]
    }

    /// In letters, for what is named after a message that has no name of its own.
    pub(crate) fn in_letters(&self) -> String {
        self.id_of(&["name"]).simple().to_string()
    }
}

impl MonitorRecords {
    /// These, for judging the message with this key: what it opens is opened once, however often
    /// it is judged.
    #[must_use]
    pub(crate) fn of_message(&self, message: Option<MessageKey>) -> Self {
        let mut records = self.clone();
        records.message = message;
        records
    }

    /// The message that is judged, when that comes once.
    pub(crate) fn message(&self) -> Option<&MessageKey> {
        self.message.as_ref()
    }

    /// Takes out of `records`, all of them `kind`s, those that the message has opened when it was
    /// judged before, and those of them that wait to be written: it returns the first. A record
    /// that somebody has resolved or deleted since then is not opened again either.
    pub(crate) async fn take_out_opened(
        &self,
        kind: RecordKind,
        monitor_id: Uuid,
        records: &mut Vec<RecordToOpen<'_>>,
    ) -> Result<Vec<NamedRecord>, RecordsError> {
        if self.message.is_none() || records.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<Uuid> = records.iter().map(RecordToOpen::id).collect();
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {} FROM "{}" r WHERE r."_id" = ANY($1)"#,
            kind.name_columns(),
            kind.table()
        )))
        .bind(&ids)
        .fetch_all(&self.pool)
        .await?;
        let opened: Result<Vec<_>, _> = rows.iter().map(NamedRecord::of_row).collect();
        let opened = opened?;
        let waiting = self.waiting_records(monitor_id).await?;
        records.retain(|record| {
            let id = record.id();
            opened.iter().all(|one| one.id != id) && waiting.iter().all(|one| one.record.id != id)
        });
        Ok(opened)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_message_makes_has_the_same_id_each_time_and_no_other_has_it() {
        let message = MessageKey::of("monitor-key", "the first email");
        let incident = message.id_of(&["incident", "criteria", "template", "fp-1"]);
        assert_eq!(incident.get_version_num(), 4);
        assert_eq!(
            MessageKey::of("monitor-key", "the first email")
                .id_of(&["incident", "criteria", "template", "fp-1"]),
            incident
        );
        assert!(message.made(incident));

        let others = [
            message.id_of(&["alert", "criteria", "template", "fp-1"]),
            message.id_of(&["incident", "criteria", "template", "fp-2"]),
            // The names are told apart, not only all of them together.
            message.id_of(&["incident", "criteria", "templatefp-1", ""]),
        ];
        for other in others {
            assert_ne!(other, incident);
            assert!(message.made(other));
        }
        for (secret, words) in [
            ("monitor-key", "the second email"),
            ("another-key", "the first email"),
        ] {
            let other = MessageKey::of(secret, words);
            assert!(!other.made(incident), "{secret}, {words}");
            assert_ne!(
                other.id_of(&["incident", "criteria", "template", "fp-1"]),
                incident
            );
        }
        assert!(!message.made(Uuid::new_v4()));
        assert!(!format!("{message:?}").contains(|letter: char| letter.is_ascii_digit()));
    }
}
