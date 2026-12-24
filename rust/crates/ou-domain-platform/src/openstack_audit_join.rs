//! OpenStack audit event enrichment (`OpenStackAuditJoin.ts`):
//! puts human names beside OpenStack UUIDs before events are stored, so cases and detection rules
//! see `"project payments"`, `"instance web-1"`, and usernames instead of bare IDs:
//! 1. **Same-request fill**: copies initiator IP/scrub markers and initiator ID/name across events
//!    in the same page sharing an `openstack.audit.request_id`.
//! 2. **Inventory lookup**: queries `OpenStackCloud` and `OpenStackResource` in Postgres by cloud
//!    name and external IDs (`project_id`, `part_id`, plus any part's own `openStackProjectId`).
//! 3. **User memory**: remembers `(projectId, cloud, userId) -> userName` in cache for 30 days
//!    (`openstack-audit-user-name:<projectId>:<cloud>:<id>`) so role-grant and user-ID-only events
//!    can name the user too.
//!
//! Never fails the caller: missing names leave the exact IDs intact.

use ou_cache::CacheBackend;
use ou_security::log_parsers::format::{SecurityLogFormat, SECURITY_LOG_FORMAT_ATTRIBUTE};
use ou_security::log_parsers::openstack_audit::{
    describe_openstack_part, describe_openstack_project, describe_openstack_user,
    openstack_audit_attribute,
};
use ou_security::log_parsers::scrubbed::{
    clear_address_scrubbed, read_hidden_address, scrubbed_address_attributes, ScrubbedAddressRole,
};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;
use uuid::Uuid;

const MAX_IDS_PER_READ: usize = 500;
const MAX_USERS_PER_BATCH: usize = 200;
const MIN_USER_ID_LENGTH_IN_TEXT: usize = 16;
/// Where the names that stand behind the ids of users are remembered.
pub const USER_NAMES_CACHE_NAMESPACE: &str = "openstack-audit-user-name";
const USER_NAME_REMEMBERED_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

fn read_text<'a>(attributes: &'a Map<String, Value>, key: &str) -> &'a str {
    attributes.get(key).and_then(Value::as_str).unwrap_or("")
}

fn rewrite(event: &mut NormalizedEvent, from: &str, to: &str) {
    if from.is_empty() || from == to {
        return;
    }
    event.message = event.message.replace(from, to);
    event.target_resource = event.target_resource.replace(from, to);
    for value in &mut event.observables {
        if value == from {
            *value = to.to_owned();
        }
    }
}

fn is_audit_event(event: &NormalizedEvent) -> bool {
    event
        .attributes
        .get(SECURITY_LOG_FORMAT_ATTRIBUTE)
        .and_then(Value::as_str)
        == Some(SecurityLogFormat::OpenStackAudit.as_str())
}

fn user_cache_key(project_id: Uuid, cloud: &str, id: &str) -> String {
    format!("{USER_NAMES_CACHE_NAMESPACE}:{project_id}:{cloud}:{id}")
}

/// Names `event`'s project wherever the event referenced its ID (`OpenStackAuditJoin.nameProject`).
pub fn name_project(event: &mut NormalizedEvent, id: &str, name: &str) {
    event.attributes.insert(
        openstack_audit_attribute::PROJECT_NAME.to_owned(),
        Value::String(name.to_owned()),
    );
    rewrite(
        event,
        &describe_openstack_project(id),
        &describe_openstack_project(name),
    );
}

/// Names the OpenStack part `event` touched (`OpenStackAuditJoin.namePart`).
pub fn name_part(event: &mut NormalizedEvent, kind: &str, id: &str, name: &str) {
    event.attributes.insert(
        openstack_audit_attribute::PART_NAME.to_owned(),
        Value::String(name.to_owned()),
    );
    rewrite(
        event,
        &describe_openstack_part(kind, id),
        &describe_openstack_part(kind, name),
    );
}

/// Names `event`'s principal or target user by ID (`OpenStackAuditJoin.nameUser`).
pub fn name_user(event: &mut NormalizedEvent, id: &str, name: &str) {
    if event.principal_user == id {
        event.principal_user = name.to_owned();
    }
    if event.target_user == id {
        event.target_user = name.to_owned();
    }
    if read_text(&event.attributes, openstack_audit_attribute::INITIATOR_ID) == id {
        event.attributes.insert(
            openstack_audit_attribute::INITIATOR_NAME.to_owned(),
            Value::String(name.to_owned()),
        );
    }
    if read_text(&event.attributes, openstack_audit_attribute::USER_ID) == id {
        event.attributes.insert(
            openstack_audit_attribute::USER_NAME.to_owned(),
            Value::String(name.to_owned()),
        );
    }
    let user_obs = describe_openstack_user(id);
    for value in &mut event.observables {
        if value == &user_obs {
            *value = name.to_owned();
        }
    }
    if id.len() >= MIN_USER_ID_LENGTH_IN_TEXT {
        event.message = event.message.replace(id, name);
        event.target_resource = event.target_resource.replace(id, name);
    }
}

#[derive(Clone)]
struct RequestSource {
    source_idx: usize,
    initiator_address: String,
    initiator_id: String,
    initiator_name: String,
    principal_ip: String,
    has_hidden_client_address: bool,
    scrub_markers: Vec<(String, Value)>,
}

fn fill_from_same_request(events: &mut [NormalizedEvent], indices: &[usize]) {
    let marker_keys = scrubbed_address_attributes(ScrubbedAddressRole::Principal);
    let marker_list = [
        marker_keys.hidden,
        marker_keys.scrubbed,
        marker_keys.scrubbed_in,
        marker_keys.rule_id,
        marker_keys.rule,
    ];

    let mut sources: HashMap<String, RequestSource> = HashMap::new();
    for &idx in indices {
        let ev = &events[idx];
        let request = read_text(&ev.attributes, openstack_audit_attribute::REQUEST_ID);
        if request.is_empty() {
            continue;
        }
        let addr = read_text(&ev.attributes, openstack_audit_attribute::INITIATOR_ADDRESS);
        let hidden = read_hidden_address(
            &ev.principal_ip,
            &ev.attributes,
            ScrubbedAddressRole::Principal,
        )
        .is_some();
        let should_insert = !addr.is_empty() || (hidden && !sources.contains_key(request));
        if should_insert {
            let scrub_markers = marker_list
                .iter()
                .filter_map(|&k| ev.attributes.get(k).map(|v| (k.to_owned(), v.clone())))
                .collect();
            sources.insert(
                request.to_owned(),
                RequestSource {
                    source_idx: idx,
                    initiator_address: addr.to_owned(),
                    initiator_id: read_text(
                        &ev.attributes,
                        openstack_audit_attribute::INITIATOR_ID,
                    )
                    .to_owned(),
                    initiator_name: read_text(
                        &ev.attributes,
                        openstack_audit_attribute::INITIATOR_NAME,
                    )
                    .to_owned(),
                    principal_ip: ev.principal_ip.clone(),
                    has_hidden_client_address: hidden,
                    scrub_markers,
                },
            );
        }
    }

    if sources.is_empty() {
        return;
    }

    for &idx in indices {
        let request = read_text(
            &events[idx].attributes,
            openstack_audit_attribute::REQUEST_ID,
        )
        .to_owned();
        let Some(source) = sources.get(&request) else {
            continue;
        };
        if source.source_idx == idx
            || !read_text(
                &events[idx].attributes,
                openstack_audit_attribute::INITIATOR_ADDRESS,
            )
            .is_empty()
        {
            continue;
        }

        let ev = &mut events[idx];
        if !source.initiator_address.is_empty() {
            ev.attributes.insert(
                openstack_audit_attribute::INITIATOR_ADDRESS.to_owned(),
                Value::String(source.initiator_address.clone()),
            );
        }
        if read_text(&ev.attributes, openstack_audit_attribute::INITIATOR_ID).is_empty()
            && !source.initiator_id.is_empty()
        {
            ev.attributes.insert(
                openstack_audit_attribute::INITIATOR_ID.to_owned(),
                Value::String(source.initiator_id.clone()),
            );
        }
        if read_text(&ev.attributes, openstack_audit_attribute::INITIATOR_NAME).is_empty()
            && !source.initiator_name.is_empty()
        {
            ev.attributes.insert(
                openstack_audit_attribute::INITIATOR_NAME.to_owned(),
                Value::String(source.initiator_name.clone()),
            );
        }

        if ev.principal_ip.is_empty() && !source.principal_ip.is_empty() {
            ev.principal_ip = source.principal_ip.clone();
            ev.observables.push(source.principal_ip.clone());
            clear_address_scrubbed(&mut ev.attributes, ScrubbedAddressRole::Principal);
        } else if ev.principal_ip.is_empty()
            && read_hidden_address(
                &ev.principal_ip,
                &ev.attributes,
                ScrubbedAddressRole::Principal,
            )
            .is_none()
            && source.has_hidden_client_address
        {
            for (k, v) in &source.scrub_markers {
                ev.attributes.insert(k.clone(), v.clone());
            }
        }
    }
}

struct ResourceRow {
    name: String,
    openstack_project_id: String,
}

async fn read_resource_rows(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    ids: &[String],
) -> Result<HashMap<String, ResourceRow>, String> {
    let limited: Vec<String> = ids.iter().take(MAX_IDS_PER_READ).cloned().collect();
    if limited.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        r#"SELECT "externalId", "kind", "name", "openStackProjectId"
           FROM "OpenStackResource"
           WHERE "projectId" = $1
             AND "openStackCloudId" = $2
             AND "externalId" = ANY($3)
             AND "deletedAt" IS NULL
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(&limited)
    .bind(i64::try_from(limited.len()).unwrap_or(MAX_IDS_PER_READ as i64))
    .fetch_all(pool)
    .await
    .map_err(|e| format!("OpenStackResource query failed: {e}"))?;

    let mut by_id = HashMap::new();
    for row in rows {
        let external_id: String = row.try_get("externalId").unwrap_or_default();
        let kind: String = row.try_get("kind").unwrap_or_default();
        if external_id.is_empty() {
            continue;
        }
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let openstack_project_id: String = row
            .try_get::<Option<String>, _>("openStackProjectId")
            .ok()
            .flatten()
            .unwrap_or_default();
        by_id.insert(
            format!("{kind}:{external_id}"),
            ResourceRow {
                name,
                openstack_project_id,
            },
        );
    }
    Ok(by_id)
}

fn apply_rows(event: &mut NormalizedEvent, rows: &HashMap<String, ResourceRow>) {
    let part_id = read_text(&event.attributes, openstack_audit_attribute::PART_ID).to_owned();
    let part_kind = read_text(&event.attributes, openstack_audit_attribute::PART_KIND).to_owned();

    let part = if !part_id.is_empty() && !part_kind.is_empty() && part_kind != "Project" {
        rows.get(&format!("{part_kind}:{part_id}"))
    } else {
        None
    };

    if let Some(p) = part {
        if !p.name.is_empty() {
            name_part(event, &part_kind, &part_id, &p.name);
        }
    }

    let said = read_text(&event.attributes, openstack_audit_attribute::PROJECT_ID).to_owned();
    let project = part
        .map(|p| p.openstack_project_id.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(said.as_str())
        .to_owned();

    if !project.is_empty() && project != said {
        event.attributes.insert(
            openstack_audit_attribute::PROJECT_ID.to_owned(),
            Value::String(project.clone()),
        );
        if !said.is_empty() {
            rewrite(
                event,
                &describe_openstack_project(&said),
                &describe_openstack_project(&project),
            );
        }
    }

    if !project.is_empty() {
        if let Some(project_row) = rows.get(&format!("Project:{project}")) {
            if !project_row.name.is_empty() {
                name_project(event, &project, &project_row.name);
                if part_kind == "Project" && part_id == project {
                    event.attributes.insert(
                        openstack_audit_attribute::PART_NAME.to_owned(),
                        Value::String(project_row.name.clone()),
                    );
                }
            }
        }
    }
}

async fn name_from_inventory(
    pool: &PgPool,
    project_id: Uuid,
    events: &mut [NormalizedEvent],
    indices: &[usize],
) -> Result<(), String> {
    let mut ids_by_cloud: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for &idx in indices {
        let ev = &events[idx];
        let cloud = read_text(&ev.attributes, openstack_audit_attribute::CLOUD);
        if cloud.is_empty() {
            continue;
        }
        let mut found_any = false;
        for key in [
            openstack_audit_attribute::PROJECT_ID,
            openstack_audit_attribute::PART_ID,
        ] {
            let id = read_text(&ev.attributes, key);
            if !id.is_empty() {
                ids_by_cloud
                    .entry(cloud.to_owned())
                    .or_default()
                    .insert(id.to_owned());
                found_any = true;
            }
        }
        let _ = found_any;
    }
    if ids_by_cloud.is_empty() {
        return Ok(());
    }

    let cloud_names: Vec<String> = ids_by_cloud.keys().cloned().collect();
    let clouds = sqlx::query(
        r#"SELECT "_id", "name"
           FROM "OpenStackCloud"
           WHERE "projectId" = $1
             AND "name" = ANY($2)
             AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&cloud_names)
    .bind(i64::try_from(cloud_names.len()).unwrap_or(100))
    .fetch_all(pool)
    .await
    .map_err(|e| format!("OpenStackCloud query failed: {e}"))?;

    for cloud in clouds {
        let Ok(cloud_id) = cloud.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let cloud_name: String = cloud.try_get("name").unwrap_or_default();
        let Some(id_set) = ids_by_cloud.get(&cloud_name) else {
            continue;
        };
        if id_set.is_empty() {
            continue;
        }
        let ids: Vec<String> = id_set.iter().cloned().collect();
        let mut rows = read_resource_rows(pool, project_id, cloud_id, &ids).await?;

        let more_ids: Vec<String> = rows
            .values()
            .filter(|r| {
                !r.openstack_project_id.is_empty() && !id_set.contains(&r.openstack_project_id)
            })
            .map(|r| r.openstack_project_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if !more_ids.is_empty() {
            let more = read_resource_rows(pool, project_id, cloud_id, &more_ids).await?;
            rows.extend(more);
        }

        for &idx in indices {
            if read_text(&events[idx].attributes, openstack_audit_attribute::CLOUD) == cloud_name {
                apply_rows(&mut events[idx], &rows);
            }
        }
    }
    Ok(())
}

async fn name_users(
    cache: &dyn CacheBackend,
    project_id: Uuid,
    events: &mut [NormalizedEvent],
    indices: &[usize],
) {
    let mut names: HashMap<String, String> = HashMap::new();
    let mut wanted: BTreeSet<String> = BTreeSet::new();

    for &idx in indices {
        let ev = &events[idx];
        let cloud = read_text(&ev.attributes, openstack_audit_attribute::CLOUD);
        let init_id = read_text(&ev.attributes, openstack_audit_attribute::INITIATOR_ID);
        let init_name = read_text(&ev.attributes, openstack_audit_attribute::INITIATOR_NAME);
        let user_id = read_text(&ev.attributes, openstack_audit_attribute::USER_ID);

        if !init_id.is_empty() && !init_name.is_empty() {
            names.insert(
                user_cache_key(project_id, cloud, init_id),
                init_name.to_owned(),
            );
        } else if !init_id.is_empty() {
            wanted.insert(user_cache_key(project_id, cloud, init_id));
        }
        if !user_id.is_empty() {
            wanted.insert(user_cache_key(project_id, cloud, user_id));
        }
    }

    let to_read: Vec<String> = wanted
        .into_iter()
        .filter(|key| !names.contains_key(key))
        .take(MAX_USERS_PER_BATCH)
        .collect();
    let seen: Vec<(String, String)> = names
        .iter()
        .take(MAX_USERS_PER_BATCH)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    for key in to_read {
        match cache.get(&key).await {
            Ok(Some(name)) if !name.is_empty() => {
                names.insert(key, name);
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%project_id, %error, "OpenStackAuditJoin: cache read failed");
                break;
            }
        }
    }

    for &idx in indices {
        let cloud = read_text(&events[idx].attributes, openstack_audit_attribute::CLOUD).to_owned();
        for attr in [
            openstack_audit_attribute::INITIATOR_ID,
            openstack_audit_attribute::USER_ID,
        ] {
            let id = read_text(&events[idx].attributes, attr).to_owned();
            if id.is_empty() {
                continue;
            }
            let key = user_cache_key(project_id, &cloud, &id);
            if let Some(name) = names.get(&key) {
                name_user(&mut events[idx], &id, name);
            }
        }
    }

    for (key, name) in seen {
        if let Err(error) = cache.set(&key, name, USER_NAME_REMEMBERED_FOR).await {
            tracing::warn!(%project_id, %error, "OpenStackAuditJoin: cache write failed");
            break;
        }
    }
}

/// Enriches OpenStack audit events in place with same-request addresses/users, Postgres inventory
/// names for projects and parts, and cached user ID -> name memory (`OpenStackAuditJoin.enrichEvents`).
/// Never fails the caller.
pub async fn enrich_events(
    pool: &PgPool,
    cache: &dyn CacheBackend,
    project_id: Uuid,
    events: &mut [NormalizedEvent],
) {
    let indices: Vec<usize> = events
        .iter()
        .enumerate()
        .filter_map(|(idx, ev)| is_audit_event(ev).then_some(idx))
        .collect();
    if indices.is_empty() {
        return;
    }

    fill_from_same_request(events, &indices);

    if let Err(error) = name_from_inventory(pool, project_id, events, &indices).await {
        tracing::warn!(
            %project_id,
            %error,
            "OpenStack audit events keep their project and part IDs"
        );
    }

    name_users(cache, project_id, events, &indices).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_security::log_parsers::openstack_audit::parse;
    use ou_security::log_parsers::scrubbed::CLIENT_ADDRESS_HIDDEN_BY_SCRUB_RULE;
    use ou_security::log_parsers::SecurityLogLine;

    #[test]
    fn fills_address_and_initiator_from_same_request() {
        let mut api_attrs = Map::new();
        api_attrs.insert("openstack.request_id".into(), Value::String("req-1".into()));
        let api_line = SecurityLogLine {
            body: r#"oslo.messaging.notification.audit.http.response {"message_id":"m-api","event_type":"audit.http.response","payload":{"typeURI":"http://schemas.dmtf.org/cloud/audit/1.0/event","action":"create","outcome":"success","requestPath":"/v2.0/security-group-rules","initiator":{"user_id":"0123456789abcdef0123456789abcdef","name":"alice","host":{"address":"203.0.113.44"}}}}"#.to_owned(),
            attributes: api_attrs.clone(),
            ..SecurityLogLine::default()
        };
        let sg_line = SecurityLogLine {
            body: r#"oslo.messaging.notification.security_group_rule.create.end {"message_id":"m-sg","event_type":"security_group_rule.create.end","payload":{"security_group_rule":{"security_group_id":"sg-1","direction":"ingress","protocol":"tcp","port_range_min":22,"port_range_max":22,"remote_ip_prefix":"0.0.0.0/0"}}}"#.to_owned(),
            attributes: api_attrs,
            ..SecurityLogLine::default()
        };
        let mut events = parse(&api_line);
        events.extend(parse(&sg_line));
        assert_eq!(events.len(), 2);
        assert!(events[1].principal_ip.is_empty());

        fill_from_same_request(&mut events, &[0, 1]);
        assert_eq!(events[1].principal_ip, "203.0.113.44");
        assert_eq!(
            read_text(
                &events[1].attributes,
                openstack_audit_attribute::INITIATOR_NAME
            ),
            "alice"
        );
    }

    #[tokio::test]
    async fn remembers_user_names_in_cache_for_subsequent_id_only_events() {
        let cache = LocalCacheBackend::new(64);
        let project = Uuid::new_v4();
        let uid = "2d5ca7ff0a1a4bc6b4a4dd9e8a95ec85";

        let mut first = parse(&SecurityLogLine {
            body: format!(
                r#"oslo.messaging.notification.identity.authenticate {{"message_id":"m-1","event_type":"identity.authenticate","payload":{{"typeURI":"http://schemas.dmtf.org/cloud/audit/1.0/event","action":"authenticate","outcome":"success","initiator":{{"user_id":"{uid}","name":"alice"}}}}}}"#
            ),
            ..SecurityLogLine::default()
        });
        name_users(&cache, project, &mut first, &[0]).await;

        let mut second = parse(&SecurityLogLine {
            body: format!(
                r#"oslo.messaging.notification.identity.role_assignment.created {{"message_id":"m-2","event_type":"identity.role_assignment.created","payload":{{"typeURI":"http://schemas.dmtf.org/cloud/audit/1.0/event","action":"created.role_assignment","outcome":"success","role":"admin","project":"24bdcff1aab8474895dbaac509793de1","user":"{uid}"}}}}"#
            ),
            ..SecurityLogLine::default()
        });
        name_users(&cache, project, &mut second, &[0]).await;
        assert_eq!(second[0].target_user, "alice");
        assert!(second[0].message.contains("alice"));
    }

    #[tokio::test]
    async fn live_pg_enrich_events_names_projects_parts_scrubbed_ips_and_cached_users(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let cache = LocalCacheBackend::new(64);
        let project_id = Uuid::new_v4();
        let cloud_id = Uuid::new_v4();
        let now = chrono::Utc::now();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'OS Join Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("osj-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OpenStackCloud"
                 ("_id", "version", "projectId", "name", "slug", "endpointInterface", "isCredentialSet")
               VALUES ($1, 1, $2, 'prod-cloud', 'prod-cloud', 'public', TRUE)"#,
        )
        .bind(cloud_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let os_proj_ext = "proj-ext-111";
        let os_inst_ext = "inst-ext-222";
        for (ext_id, kind_s, name, os_proj) in [
            (os_proj_ext, "Project", "payments", None),
            (os_inst_ext, "Instance", "web-1", Some(os_proj_ext)),
        ] {
            sqlx::query(
                r#"INSERT INTO "OpenStackResource"
                     ("_id", "version", "projectId", "openStackCloudId", "externalId", "kind",
                      "name", "openStackProjectId", "lastSeenAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(cloud_id)
            .bind(ext_id)
            .bind(kind_s)
            .bind(name)
            .bind(os_proj)
            .bind(now)
            .execute(&pool)
            .await?;
        }

        let uid = "abcdef0123456789abcdef0123456789";
        let markers = scrubbed_address_attributes(ScrubbedAddressRole::Principal);
        // Event 0: scrubbed principal IP, same request_id, initiator_id + initiator_name
        let mut ev0 = NormalizedEvent {
            principal_user: uid.to_string(),
            message: format!(
                "API call on {} by {uid}",
                describe_openstack_project(os_proj_ext)
            ),
            target_resource: describe_openstack_project(os_proj_ext),
            observables: vec![
                describe_openstack_project(os_proj_ext),
                describe_openstack_user(uid),
            ],
            ..NormalizedEvent::default()
        };
        ev0.attributes.insert(
            SECURITY_LOG_FORMAT_ATTRIBUTE.into(),
            Value::String(SecurityLogFormat::OpenStackAudit.as_str().into()),
        );
        ev0.attributes.insert(
            openstack_audit_attribute::CLOUD.into(),
            Value::String("prod-cloud".into()),
        );
        ev0.attributes.insert(
            openstack_audit_attribute::REQUEST_ID.into(),
            Value::String("req-scrub".into()),
        );
        ev0.attributes.insert(
            openstack_audit_attribute::INITIATOR_ID.into(),
            Value::String(uid.into()),
        );
        ev0.attributes.insert(
            openstack_audit_attribute::INITIATOR_NAME.into(),
            Value::String("diana".into()),
        );
        ev0.attributes.insert(
            openstack_audit_attribute::PROJECT_ID.into(),
            Value::String(os_proj_ext.into()),
        );
        ev0.attributes.insert(
            openstack_audit_attribute::PART_KIND.into(),
            Value::String("Project".into()),
        );
        ev0.attributes.insert(
            openstack_audit_attribute::PART_ID.into(),
            Value::String(os_proj_ext.into()),
        );
        ev0.attributes.insert(
            markers.hidden.into(),
            Value::String(CLIENT_ADDRESS_HIDDEN_BY_SCRUB_RULE.into()),
        );
        ev0.attributes
            .insert(markers.scrubbed.into(), Value::String("[REDACTED]".into()));
        ev0.attributes
            .insert(markers.rule.into(), Value::String("hide-ip".into()));

        // Event 1: Instance event in same request — inherits scrubbed markers + initiator,
        // discovers openStackProjectId from Instance row -> rewrites project & part names!
        let mut ev1 = NormalizedEvent {
            target_user: uid.to_string(),
            message: format!(
                "Deleted {} in {} for {uid}",
                describe_openstack_part("Instance", os_inst_ext),
                describe_openstack_project("stale-proj")
            ),
            target_resource: describe_openstack_part("Instance", os_inst_ext),
            observables: vec![
                describe_openstack_part("Instance", os_inst_ext),
                describe_openstack_user(uid),
            ],
            ..NormalizedEvent::default()
        };
        ev1.attributes.insert(
            SECURITY_LOG_FORMAT_ATTRIBUTE.into(),
            Value::String(SecurityLogFormat::OpenStackAudit.as_str().into()),
        );
        ev1.attributes.insert(
            openstack_audit_attribute::CLOUD.into(),
            Value::String("prod-cloud".into()),
        );
        ev1.attributes.insert(
            openstack_audit_attribute::REQUEST_ID.into(),
            Value::String("req-scrub".into()),
        );
        ev1.attributes.insert(
            openstack_audit_attribute::PROJECT_ID.into(),
            Value::String("stale-proj".into()),
        );
        ev1.attributes.insert(
            openstack_audit_attribute::PART_KIND.into(),
            Value::String("Instance".into()),
        );
        ev1.attributes.insert(
            openstack_audit_attribute::PART_ID.into(),
            Value::String(os_inst_ext.into()),
        );
        ev1.attributes.insert(
            openstack_audit_attribute::USER_ID.into(),
            Value::String(uid.into()),
        );

        // Event 2: non-OpenStack event is untouched
        let ev2 = NormalizedEvent::default();
        let mut events = vec![ev0, ev1, ev2];
        enrich_events(&pool, &cache, project_id, &mut events).await;

        // Verify Project & Instance enrichment + scrub marker propagation + user naming
        assert_eq!(
            read_text(
                &events[0].attributes,
                openstack_audit_attribute::PROJECT_NAME
            ),
            "payments"
        );
        assert_eq!(
            read_text(&events[0].attributes, openstack_audit_attribute::PART_NAME),
            "payments"
        );
        assert_eq!(events[0].principal_user, "diana");

        assert_eq!(
            read_text(&events[1].attributes, openstack_audit_attribute::PART_NAME),
            "web-1"
        );
        assert_eq!(
            read_text(
                &events[1].attributes,
                openstack_audit_attribute::PROJECT_NAME
            ),
            "payments"
        );
        assert_eq!(
            events[1].attributes.get(markers.hidden),
            Some(&Value::String(CLIENT_ADDRESS_HIDDEN_BY_SCRUB_RULE.into()))
        );
        assert_eq!(events[1].target_user, "diana");
        assert!(events[1].message.contains("web-1"));
        assert!(events[1].message.contains("payments"));
        assert!(events[1].message.contains("diana"));

        // Non-audit slice returns immediately
        let mut empty_audit = vec![NormalizedEvent::default()];
        enrich_events(&pool, &cache, project_id, &mut empty_audit).await;
        Ok(())
    }
}
