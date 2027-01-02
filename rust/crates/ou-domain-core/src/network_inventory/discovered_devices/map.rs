//! Hiding discovered devices from the network map and showing them again
//! (`DiscoveredDevices.hideFromMap`, `showOnMap` and `showEverythingOnMap`).
//!
//! A node is taken off the map by a `NetworkTopologySuppression` of its key. However many are
//! taken off, it is one statement, round the records' service, so the audit log is told of each of
//! them here, by who asked. They are shown again through the service, which tells it itself. A
//! node that was as it was asked to be already is in no entry.

use super::statements::Device;
use crate::network_inventory::rbac::pg_service_for;
use crate::network_inventory::reads::{any_of, table_called};
use crate::state::CoreDomainState;
use crate::DomainError;
use futures::{stream, StreamExt};
use ou_db_pg::{AuditEvent, DatabaseRequestType, DeleteBy, InteractionProps, PgService};
use ou_model_hooks::js;
use ou_schema_ir::PgTableDescriptor;
use serde::Serialize;
use serde_json::Map;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Why a node is off the map (`HIDDEN_FROM_LIST_REASON`).
const REASON: &str = "Hidden from the map on the Discovered Devices list.";
/// The longest name a hidden node has.
const MAX_NODE_NAME_LENGTH: usize = 100;
/// How many entries of the audit log are written at a time (`AUDIT_LOG_ENTRIES_AT_ONCE`).
const ENTRIES_AT_ONCE: usize = 10;
/// How many nodes one statement puts on the map again.
const SHOWN_AT_ONCE: usize = 1_000;

const HIDE: &str = r#"
    INSERT INTO "NetworkTopologySuppression" ("_id", "createdAt", "updatedAt", "version",
      "projectId", "reason", "createdByUserId", "createdByActorType", "createdByActorId",
      "nodeKey", "nodeName")
    SELECT gen_random_uuid(), now(), now(), 1, $1, $2, $3::uuid, $4, $5::uuid, n.key, n.name
    FROM unnest($6::text[], $7::text[]) AS n(key, name)
    WHERE NOT EXISTS (SELECT 1 FROM "NetworkTopologySuppression" s
      WHERE s."projectId" = $1 AND s."nodeKey" = n.key AND s."deletedAt" IS NULL)
    RETURNING "_id", "nodeKey""#;

/// The hidden nodes of the project: these, or every one.
const HIDDEN: &str = r#"
    SELECT "_id", "nodeKey" FROM "NetworkTopologySuppression"
    WHERE "projectId" = $1 AND "deletedAt" IS NULL
      AND ($2::text[] IS NULL OR "nodeKey" = ANY($2))"#;

/// The key of a discovered device's node on the map (`getEndpointNodeKey`).
fn node_key(id: Uuid) -> String {
    format!("endpoint:{id}")
}

fn failed(error: sqlx::Error) -> DomainError {
    DomainError::Internal(format!("The network map could not be changed: {error}"))
}

/// What hiding or showing did to each of the devices asked for, in their order
/// (`DiscoveredDeviceMapChange`).
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MapChange {
    changed_ids: Vec<Uuid>,
    /// As they were asked to be already.
    unchanged_ids: Vec<Uuid>,
    /// Monitored: the map draws the network device itself, so there is nothing to hide.
    monitored_ids: Vec<Uuid>,
    /// Gone since the list was read, or not the person's to read.
    not_found_ids: Vec<Uuid>,
}

impl MapChange {
    /// What happened to `asked`, of which `found` are there and the nodes `changed` changed.
    pub(super) fn of(
        asked: &[Uuid],
        found: &[Device],
        changed: &HashSet<String>,
        is_hiding: bool,
    ) -> Self {
        let found: HashMap<Uuid, &Device> = found.iter().map(|it| (it.id, it)).collect();
        let mut change = Self::default();
        for id in asked {
            let told = match found.get(id) {
                None => &mut change.not_found_ids,
                Some(_) if changed.contains(&node_key(*id)) => &mut change.changed_ids,
                Some(it) if is_hiding && it.monitored_device.is_some() => &mut change.monitored_ids,
                Some(_) => &mut change.unchanged_ids,
            };
            told.push(*id);
        }
        change
    }
}

/// A project's map, as somebody changes it.
pub(super) struct ProjectMap<'a> {
    pool: &'a PgPool,
    service: Arc<PgService>,
    project: Uuid,
    props: &'a InteractionProps,
    table: &'static PgTableDescriptor,
}

impl<'a> ProjectMap<'a> {
    pub(super) fn new(
        state: &CoreDomainState,
        pool: &'a PgPool,
        project: Uuid,
        props: &'a InteractionProps,
    ) -> Result<Self, DomainError> {
        Ok(Self {
            pool,
            service: pg_service_for(state, pool),
            project,
            props,
            table: table_called("NetworkTopologySuppression")?,
        })
    }

    /// Takes those of `devices` off the map that are on it as themselves, and answers the keys
    /// of their nodes.
    pub(super) async fn hide(&self, devices: &[Device]) -> Result<HashSet<String>, DomainError> {
        let shown = devices
            .iter()
            .filter(|it| it.monitored_device.is_none() && !it.is_hidden);
        let (keys, names): (Vec<String>, Vec<&str>) = shown
            .map(|it| (node_key(it.id), js::slice(&it.name, MAX_NODE_NAME_LENGTH)))
            .unzip();
        let by = self.props.record_actor();
        let by = by.as_ref();
        let hidden: Vec<(Uuid, String)> = sqlx::query_as(HIDE)
            .bind(self.project)
            .bind(REASON)
            .bind(by.and_then(|by| by.user_id.as_deref()))
            .bind(by.map(|by| by.kind.as_str()))
            .bind(by.and_then(|by| by.actor_id.as_deref()))
            .bind(keys)
            .bind(names)
            .fetch_all(self.pool)
            .await
            .map_err(failed)?;
        if let Some(audit_log) = self.service.audit_emitter() {
            let entries = hidden.iter().map(|(id, _)| self.created(*id));
            let entries: Vec<AuditEvent> = entries.collect();
            stream::iter(entries)
                .for_each_concurrent(ENTRIES_AT_ONCE, |entry| audit_log.emit_audit(entry))
                .await;
        }
        Ok(hidden.into_iter().map(|(_, key)| key).collect())
    }

    /// The audit log's entry of a node taken off the map.
    fn created(&self, id: Uuid) -> AuditEvent {
        let (table, of) = (self.table.table_name, DatabaseRequestType::Create.verb());
        let project = Some(self.project.to_string());
        AuditEvent::made_by(self.props, table, of, &id.to_string(), project)
    }

    /// Puts these discovered devices on the map again, and answers the keys of the nodes that
    /// were off it.
    pub(super) async fn show(&self, devices: &[Device]) -> Result<HashSet<String>, DomainError> {
        let keys: Vec<String> = devices.iter().map(|it| node_key(it.id)).collect();
        self.show_nodes(Some(&keys)).await
    }

    /// Puts everything that is off the map on it again - network devices, their neighbours and
    /// discovered devices - and answers how many that were.
    pub(super) async fn show_everything(&self) -> Result<usize, DomainError> {
        Ok(self.show_nodes(None).await?.len())
    }

    async fn show_nodes(&self, keys: Option<&[String]>) -> Result<HashSet<String>, DomainError> {
        let hidden: Vec<(Uuid, String)> = sqlx::query_as(HIDDEN)
            .bind(self.project)
            .bind(keys)
            .fetch_all(self.pool)
            .await
            .map_err(failed)?;
        // Whether the caller may show devices again was asked before (`assert_can_change_map`). It
        // is written down as theirs.
        let by_the_caller = InteractionProps {
            tenant_id: Some(self.project.to_string()),
            ..self.props.on_behalf_of()
        };
        for nodes in hidden.chunks(SHOWN_AT_ONCE) {
            let ids = any_of(nodes.iter().map(|(id, _)| id.to_string()));
            let nodes = Map::from_iter([("_id".to_string(), ids)]);
            let shown = DeleteBy::new(nodes, by_the_caller.clone());
            self.service.delete_by(self.table, shown).await?;
        }
        Ok(hidden.into_iter().map(|(_, key)| key).collect())
    }
}
