//! Which kind of telemetry last said what is held of an item.
//!
//! A host is told of by its logs, its metrics and its traces, each with the attributes that its own
//! pipeline adds. What only one kind says is kept, whoever else tells of the host. Where two say
//! different things of one detail, what is held stays while the kind that said it goes on saying
//! it: else the item would say the one and the other by turns. A kind changes what it said itself
//! at once, and what nobody says any more gives way.

use super::ExtractedRegistryEntity;
use crate::service_resolution::TelemetryPillar;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

/// How long a detail stays with the kind of telemetry that said it last: two of the windows in
/// which each kind is heard once, and the time until the batch after them.
const HELD_FOR: Duration = Duration::from_secs(11 * 60);

/// How old a note is before the same is noted again: all the pods of a node say the same of it.
const NOTED_AGAIN_AFTER: Duration = Duration::from_secs(60);

/// `text` as a short part of a key of the cache.
pub(crate) fn digest(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    hex::encode(digest.get(..16).unwrap_or_default())
}

/// Who tells of items: the signal of the batch, and the cache in which every server notes who said
/// what of them last.
#[derive(Clone, Copy)]
pub(crate) struct Teller<'a> {
    pub cache: &'a dyn CacheBackend,
    pub signal: TelemetryPillar,
}

impl Teller<'_> {
    /// The kind of telemetry that tells of `entity`: two of one signal are told apart by the
    /// details they say.
    fn kind(&self, entity: &ExtractedRegistryEntity) -> String {
        let details: Vec<&String> = entity.descriptive_attributes.keys().collect();
        digest(&format!("{:?} {details:?}", self.signal))
    }
}

/// Who said a detail last, and when, in seconds.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Note {
    by: String,
    at: i64,
}

/// Who said each detail of an item last.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Notes(BTreeMap<String, Note>);

impl Notes {
    /// Whether another kind of telemetry than `kind` says `detail`.
    fn is_another_s(&self, detail: &str, kind: &str, now: i64) -> bool {
        self.0.get(detail).is_some_and(|note| {
            note.by != kind && Duration::from_secs(now.abs_diff(note.at)) < HELD_FOR
        })
    }

    /// Notes that `kind` says `details`; whether that is new.
    fn add<'d>(&mut self, details: impl Iterator<Item = &'d String>, kind: &str, now: i64) -> bool {
        let mut is_new = false;
        for detail in details {
            let noted = self.0.get(detail);
            if noted.is_none_or(|note| {
                note.by != kind || Duration::from_secs(now.abs_diff(note.at)) >= NOTED_AGAIN_AFTER
            }) {
                let by = kind.to_string();
                self.0.insert(detail.clone(), Note { by, at: now });
                is_new = true;
            }
        }
        is_new
    }
}

/// What was noted of the items that a resource tells of.
pub(super) struct LastSaid<'a> {
    teller: Option<Teller<'a>>,
    project_id: &'a str,
    now: DateTime<Utc>,
    by_item: HashMap<&'a str, Notes>,
}

impl<'a> LastSaid<'a> {
    /// What is noted of the items of `entities`; nothing where no `teller` is known, whose word
    /// is then taken as it is.
    pub(super) async fn of(
        teller: Option<Teller<'a>>,
        project_id: &'a str,
        entities: &'a [ExtractedRegistryEntity],
        now: DateTime<Utc>,
    ) -> Self {
        let mut by_item = HashMap::new();
        if let Some(teller) = teller {
            let described: Vec<&str> = entities
                .iter()
                .filter(|entity| !entity.link_only && !entity.descriptive_attributes.is_empty())
                .map(|entity| entity.entity_key.as_str())
                .collect();
            let keys: Vec<String> = described.iter().map(|item| key(project_id, item)).collect();
            let noted = teller.cache.get_many(&keys).await.unwrap_or_default();
            for (item, notes) in described.into_iter().zip(noted) {
                let notes = notes.and_then(|notes| serde_json::from_str(&notes).ok());
                by_item.insert(item, notes.unwrap_or_default());
            }
        }
        Self {
            teller,
            project_id,
            now,
            by_item,
        }
    }

    /// What of `entity` is to be written on its item, which holds the details `held`: all but
    /// those that another kind of telemetry says otherwise. Notes who said the others.
    pub(super) async fn hear<'e>(
        &mut self,
        entity: &'e ExtractedRegistryEntity,
        held: Option<&Value>,
    ) -> Cow<'e, ExtractedRegistryEntity> {
        let noted = self.by_item.get_mut(entity.entity_key.as_str());
        let Some((teller, notes)) = self.teller.zip(noted) else {
            return Cow::Borrowed(entity);
        };
        let kind = teller.kind(entity);
        let now = self.now.timestamp();
        let is_other = |detail: &str, value: &str| {
            let held = held.and_then(|held| held.get(detail)?.as_str());
            held.is_some_and(|held| held != value)
        };
        let not_taken: Vec<String> = entity
            .descriptive_attributes
            .iter()
            .filter(|(detail, value)| {
                is_other(detail, value) && notes.is_another_s(detail, &kind, now)
            })
            .map(|(detail, _)| detail.clone())
            .collect();
        let heard = if not_taken.is_empty() {
            Cow::Borrowed(entity)
        } else {
            Cow::Owned(entity.without(&not_taken))
        };
        if notes.add(heard.descriptive_attributes.keys(), &kind, now) {
            if let Ok(notes) = serde_json::to_string(notes) {
                let key = key(self.project_id, &entity.entity_key);
                let _ = teller.cache.set(&key, notes, HELD_FOR).await;
            }
        }
        heard
    }
}

/// Where what is noted of the item `entity_key` stands.
fn key(project_id: &str, entity_key: &str) -> String {
    format!("inventory-last-said-{project_id}:{entity_key}")
}

#[cfg(test)]
mod tests {
    use super::super::extract_registry_entities;
    use super::*;
    use crate::otlp_codec::{AnyValue, KeyValue};
    use crate::resource_entities::attribute_texts;
    use chrono::TimeDelta;
    use ou_cache::LocalCacheBackend;
    use serde_json::json;

    /// What of a guest's details is taken from a batch of `signal`, `minutes` after the first,
    /// and what the guest is called then, whose item holds `held` and is called "web".
    async fn taken(
        cache: &LocalCacheBackend,
        signal: TelemetryPillar,
        minutes: i64,
        said: &[(&str, &str)],
        held: Value,
    ) -> (Value, Option<String>) {
        let identity = [
            ("proxmox.cluster.name", "pve"),
            ("proxmox.guest.vmid", "101"),
        ];
        let sent: Vec<KeyValue> = identity
            .iter()
            .chain(said)
            .map(|(key, value)| KeyValue {
                key: key.to_string(),
                value: AnyValue::String(value.to_string()),
            })
            .collect();
        let texts = attribute_texts(&sent);
        let entities = extract_registry_entities("p1", &texts, &sent, "", "", &BTreeMap::new());
        let guests: Vec<ExtractedRegistryEntity> = entities
            .into_iter()
            .filter(|entity| entity.entity_type().as_str() == "proxmox.guest")
            .collect();
        let now = DateTime::UNIX_EPOCH + TimeDelta::minutes(minutes);
        let teller = Teller { cache, signal };
        let mut last_said = LastSaid::of(Some(teller), "p1", &guests, now).await;
        let mut taken = (json!({}), None);
        for guest in &guests {
            let heard = last_said.hear(guest, Some(&held)).await;
            let name = heard.name.for_held("web", &held);
            taken = (json!(heard.descriptive_attributes), name);
        }
        taken
    }

    #[tokio::test]
    async fn a_detail_stays_with_the_kind_of_telemetry_that_says_it() {
        use TelemetryPillar::{Logs, Metrics};
        const NAME: &str = "proxmox.guest.name";
        const TYPE: &str = "proxmox.guest.type";
        let cache = LocalCacheBackend::new(10);
        let web = json!({ NAME: "web" });
        let said = [(NAME, "web")];
        let first = taken(&cache, Logs, 0, &said, json!({})).await;
        assert_eq!(first, (web.clone(), None));

        // Another kind adds what it alone says, and changes nothing the first goes on saying.
        let other = [(NAME, "WEB-1"), (TYPE, "qemu")];
        for minutes in [1, 5, 10] {
            let added = taken(&cache, Metrics, minutes, &other, web.clone()).await;
            assert_eq!(added, (json!({ TYPE: "qemu" }), None), "{minutes}");
            taken(&cache, Logs, minutes, &said, web.clone()).await;
        }

        // Its own word each kind changes at once.
        let renamed = json!({ NAME: "shop" });
        let changed = taken(&cache, Logs, 11, &[(NAME, "shop")], web.clone()).await;
        assert_eq!(changed, (renamed.clone(), Some("shop".to_string())));

        // What nobody says any more gives way.
        let held = json!({ NAME: "web", TYPE: "qemu" });
        let still = taken(&cache, Metrics, 21, &other, held.clone()).await;
        assert_eq!(still, (json!({ TYPE: "qemu" }), None));
        let then = taken(&cache, Metrics, 22, &other, held).await;
        let all = json!({ NAME: "WEB-1", TYPE: "qemu" });
        assert_eq!(then, (all, Some("WEB-1".to_string())));
    }
}
