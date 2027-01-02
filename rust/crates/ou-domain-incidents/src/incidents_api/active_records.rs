//! The incidents, alerts and episodes that are still open, in every project a person is in: the
//! lists the bell opens (`POST /<record>/active/get-list` and `/<record>/active/count`).
//!
//! A record is open until it is resolved, by its project's own states (`is_resolved_among`).
//! `waitingFor` in the query keeps what nobody has acknowledged and waits for the person who
//! asks, or for others alone, weighed as the bell's counts are ([`crate::responders`]): a line of
//! the bell opens a list of what it counted.

use super::*;
use crate::responders::{projects_with, Responders};
use crate::state::{is_resolved_among, StateDefinition};
use ou_base_api::{read_project_plans, WithText};
use ou_db_pg::whose_record::{Whose, WhoseRecord};
use ou_db_pg::{CountBy, CountResult, RbacEngine, ScopePredicate};
use ou_schema_ir::PgTableDescriptor;

/// A kind of record with a list of what is still open.
pub(super) struct ActiveRecords {
    /// Its table.
    table: &'static str,
    /// Its API's own path, under `/api`.
    path: &'static str,
    /// The states it goes through.
    states: StateTimelineRecordKind,
    /// The column naming the state it is in.
    state_id: &'static str,
    /// Who may read it.
    read: TableAccess,
    /// The records, and one of them, in a sentence.
    words: (&'static str, &'static str),
}

/// Every kind with such a list.
pub(super) static ACTIVE_RECORDS: [ActiveRecords; 4] = [
    ActiveRecords {
        table: "Incident",
        path: "/incident",
        states: StateTimelineRecordKind::Incident,
        state_id: "currentIncidentStateId",
        read: INCIDENT_READ,
        words: ("incidents", "incident"),
    },
    ActiveRecords {
        table: "Alert",
        path: "/alert",
        states: StateTimelineRecordKind::Alert,
        state_id: "currentAlertStateId",
        read: ALERT_READ,
        words: ("alerts", "alert"),
    },
    ActiveRecords {
        table: "IncidentEpisode",
        path: "/incident-episode",
        states: StateTimelineRecordKind::IncidentEpisode,
        state_id: "currentIncidentStateId",
        read: INCIDENT_EPISODE_READ,
        words: ("incident episodes", "incident"),
    },
    ActiveRecords {
        table: "AlertEpisode",
        path: "/alert-episode",
        states: StateTimelineRecordKind::AlertEpisode,
        state_id: "currentAlertStateId",
        read: ALERT_EPISODE_READ,
        words: ("alert episodes", "alert"),
    },
];

impl ActiveRecords {
    fn descriptor(&self) -> Result<&'static PgTableDescriptor, DomainError> {
        find_table(self.table)
            .ok_or_else(|| DomainError::Internal(format!("{} table metadata missing", self.table)))
    }

    fn state_filter_refusal(&self) -> DomainError {
        let (records, state) = self.words;
        DomainError::BadData(format!(
            "This list reads {records} that are not resolved yet. Filter it by the IDs of {state} states, one ID or a list of IDs (Includes), or leave {} out.",
            self.state_id
        ))
    }
}

/// Mounts the two routes of every kind.
pub(super) fn mount_active_record_routes(
    mut router: Router<Arc<IncidentsDomainState>>,
) -> Router<Arc<IncidentsDomainState>> {
    for records in &ACTIVE_RECORDS {
        let path = records.path;
        router = router
            .route(
                &format!("{path}/active/get-list"),
                post(move |state, headers, query, body| {
                    list_active_records(state, headers, query, body, records)
                }),
            )
            .route(
                &format!("{path}/active/count"),
                post(move |state, headers, body| {
                    count_active_records(state, headers, body, records)
                }),
            );
    }
    router
}

// ============================================================================
// Which projects a read goes through
// ============================================================================

/// The projects a caller belongs to, as a read across projects goes through them
/// (`ActiveIncidentsQuery.getProjectIdsOfRead`, `TenantPermission`):
/// `userGlobalAccessPermission.projectIds`, lower-cased, each once. Whether the caller may
/// read anything in one is asked of that project's own permissions.
fn member_project_ids(props: &InteractionProps) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let listed = props
        .user_global_access_permission
        .iter()
        .flat_map(|global| global.project_ids.iter());
    for id in listed.filter_map(|raw| parse_uuid(raw, "").ok()) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// The projects a read of `records` across projects reads, as
/// `TenantPermission.addTenantScopeToQuery` picks them: each project the caller belongs to
/// whose own permissions let the caller read them. None at all is refused as Node refuses
/// it, with the refusal of the last project left out or, for a caller in no project, "Does not
/// have permission to read Incident". Root and the master admin are never refused
/// (`BasePermission`).
fn readable_member_projects(
    records: &ActiveRecords,
    props: &InteractionProps,
) -> Result<Vec<String>, DomainError> {
    let mut readable = Vec::new();
    let mut refusal = None;
    for project_id in member_project_ids(props) {
        match records.read.assert_held(props, &project_id, "read") {
            Ok(()) => readable.push(project_id),
            Err(refused) => refusal = Some(refused),
        }
    }
    if readable.is_empty() && !props.is_root && !props.is_master_admin {
        let singular = records.descriptor()?.singular_name;
        return Err(refusal.unwrap_or_else(|| {
            DomainError::NotAuthorized(format!("Does not have permission to read {singular}"))
        }));
    }
    Ok(readable)
}

/// The projects a read reaches: the one it names, or every one the caller may read `records` in.
fn projects_of_read(
    records: &ActiveRecords,
    props: &InteractionProps,
) -> Result<Vec<String>, DomainError> {
    assert_credentials_present(props)?;
    match props.tenant_id {
        Some(_) if !props.is_multi_tenant_request => {
            let project_id = assert_tenant_scoped(props)?;
            records.read.assert_held(props, &project_id, "read")?;
            Ok(vec![project_id])
        }
        _ => readable_member_projects(records, props),
    }
}

// ============================================================================
// Which records a read keeps
// ============================================================================

/// The states of `project_ids` a record is still open in, by each project's own list.
async fn open_states(
    state: &IncidentsDomainState,
    records: &ActiveRecords,
    project_ids: &[String],
) -> Result<Vec<StateDefinition>, DomainError> {
    let states = state
        .incidents_store
        .list_states_of_projects(project_ids, records.states)
        .await?;
    let mut by_project: HashMap<String, Vec<StateDefinition>> = HashMap::new();
    for state in states {
        by_project
            .entry(state.project_id.to_lowercase())
            .or_default()
            .push(state);
    }
    Ok(by_project
        .values()
        .flat_map(|of_project| {
            of_project
                .iter()
                .filter(|state| !is_resolved_among(of_project, &state.id))
        })
        .cloned()
        .collect())
}

/// The states a caller asks for, in lower case; `None` where they ask for none by name.
fn states_asked_for(
    records: &ActiveRecords,
    value: Option<&Value>,
) -> Result<Option<HashSet<String>>, DomainError> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let read_id = |item: &Value| -> Result<String, DomainError> {
        let text = id_text(item).ok_or_else(|| records.state_filter_refusal())?;
        parse_uuid(text, "").map_err(|_| records.state_filter_refusal())
    };
    if raw.get("_type").and_then(Value::as_str) != Some("Includes") {
        return Ok(Some(HashSet::from([read_id(raw)?])));
    }
    let listed = raw
        .get("value")
        .and_then(Value::as_array)
        .ok_or_else(|| records.state_filter_refusal())?;
    Ok(Some(listed.iter().map(read_id).collect::<Result<_, _>>()?))
}

/// The query's own key for whom the records wait for.
const WAITING_FOR_QUERY_KEY: &str = "waitingFor";

/// Whom `query` asks the records to wait for, taken out of it: no column goes by that name.
fn take_waiting_for(query: &mut Map<String, Value>) -> Result<Option<Whose>, DomainError> {
    match query.remove(WAITING_FOR_QUERY_KEY) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(who)) if who == "me" => Ok(Some(Whose::WaitsForThem)),
        Some(Value::String(who)) if who == "others" => Ok(Some(Whose::WaitsForOthers)),
        Some(_) => Err(DomainError::BadData(format!(
            "\"{WAITING_FOR_QUERY_KEY}\" keeps what nobody has acknowledged yet: what waits for you (\"me\"), or for others alone (\"others\"). Send one of the two, or leave it out."
        ))),
    }
}

/// The person `waitingFor` is about: whoever asks. A key is nobody, and is refused, as `owners`
/// with `me` is.
fn person_asking(props: &InteractionProps) -> Result<Uuid, DomainError> {
    props
        .signed_in_person()
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
        .ok_or_else(|| {
            DomainError::BadData(format!(
                "\"{WAITING_FOR_QUERY_KEY}\" is about the person asking, and this request is not made by a signed-in person (an API key is none). Leave it out."
            ))
        })
}

/// A `PgService` over `pool`, for what a route here reads as its caller, held to what the app's
/// own service holds them to: where projects are billed, to their plans too.
pub(super) fn caller_pg_service(pool: &sqlx::PgPool, state: &IncidentsDomainState) -> PgService {
    let of_the_app = state.record_service();
    let config = PgServiceConfig {
        encryption_secret: state.encryption_secret.clone(),
        rbac: of_the_app.map_or_else(RbacEngine::new, |service| service.rbac().clone()),
        ..PgServiceConfig::without_key()
    };
    PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config)
}

/// A read of the open records of one kind: the caller's query, and what the server holds it to.
struct ActiveRead {
    service: PgService,
    table: &'static PgTableDescriptor,
    query: Map<String, Value>,
    props: InteractionProps,
    narrowed_by: Vec<ScopePredicate>,
}

impl ActiveRead {
    async fn new(
        state: &IncidentsDomainState,
        pool: &sqlx::PgPool,
        records: &ActiveRecords,
        caller: &InteractionProps,
        mut query: Map<String, Value>,
    ) -> Result<Self, DomainError> {
        let project_ids = projects_of_read(records, caller)?;
        let asked = states_asked_for(records, query.get(records.state_id))?;
        let waiting_for = take_waiting_for(&mut query)?
            .map(|whose| Ok::<_, DomainError>((whose, person_asking(caller)?)))
            .transpose()?;
        let state_ids: Vec<String> = open_states(state, records, &project_ids)
            .await?
            .into_iter()
            // What somebody acknowledged waits for nobody.
            .filter(|state| waiting_for.is_none() || state.is_created_state)
            .map(|state| state.id.to_lowercase())
            .filter(|id| asked.as_ref().is_none_or(|asked| asked.contains(id)))
            .collect();
        query.insert(
            records.state_id.to_string(),
            json!({ "_type": "Includes", "value": state_ids }),
        );
        let service = caller_pg_service(pool, state);
        let table = records.descriptor()?;
        let mut props = caller.clone();
        if props.tenant_id.is_none() {
            props.is_multi_tenant_request = true;
            // Each project is held to its own plan, as it is where a request names it.
            let resolver = state.auth_resolver.as_ref();
            read_project_plans(resolver, service.rbac(), table, &mut props).await;
        }
        let mut read = Self {
            service,
            table,
            query,
            props,
            narrowed_by: Vec::new(),
        };
        if let Some((whose, person)) = waiting_for {
            read.keep_what_waits(state, whose, person).await?;
        }
        Ok(read)
    }

    /// Keeps what waits for `person`, or for others alone.
    async fn keep_what_waits(
        &mut self,
        state: &IncidentsDomainState,
        whose: Whose,
        person: Uuid,
    ) -> Result<(), DomainError> {
        let projects =
            projects_with(&self.service, self.table, self.query.clone(), &self.props).await?;
        let responder = state.responder(person, &projects).await?;
        let waits = WhoseRecord::of(self.table.table_name, whose, responder).ok_or_else(|| {
            DomainError::Internal(format!("Nobody looks after a {}", self.table.table_name))
        })?;
        self.narrowed_by.push(ScopePredicate::Whose(waits));
        Ok(())
    }

    fn rows(&self) -> FindBy {
        let mut find_by = FindBy::new(self.query.clone(), self.props.clone());
        find_by.narrowed_by.clone_from(&self.narrowed_by);
        find_by
    }

    async fn count(&self, up_to: Option<u64>) -> Result<CountResult, DomainError> {
        let mut count_by = CountBy::new(self.query.clone(), self.props.clone());
        count_by.narrowed_by.clone_from(&self.narrowed_by);
        Ok(self
            .service
            .count_with(self.table, count_by, up_to, false)
            .await?)
    }
}

// ============================================================================
// Pages and flags, as `BaseAPI.getList` reads them
// ============================================================================

fn parse_bool_flag(query: &HashMap<String, String>, body: &Map<String, Value>, key: &str) -> bool {
    if let Some(raw) = query.get(key) {
        if raw.eq_ignore_ascii_case("true") || raw == "1" {
            return true;
        }
    }
    matches!(body.get(key), Some(Value::Bool(true)))
}

fn parse_count_up_to(
    query: &HashMap<String, String>,
    body: &Map<String, Value>,
) -> Result<Option<u64>, DomainError> {
    let raw = query
        .get("countUpTo")
        .filter(|s| !s.is_empty())
        .and_then(|s| js_parse_int(s))
        .or_else(|| match body.get("countUpTo") {
            Some(Value::Number(n)) => js_parse_int(&n.to_string()),
            Some(Value::String(s)) => js_parse_int(s),
            _ => None,
        });
    let Some(n) = raw else {
        return Ok(None);
    };
    u64::try_from(n)
        .map(Some)
        .map_err(|_| DomainError::BadData("positiveNumber cannot be less than 0".to_string()))
}

/// `LIMIT_PER_PROJECT`: the most records one page of a list reads.
const LIMIT_PER_PROJECT: usize = 10_000;

/// JavaScript's `parseInt(text, 10)`: leading white space, a sign, then the digits up to the
/// first that is not one; no digit at all is NaN (`None`).
fn js_parse_int(text: &str) -> Option<i64> {
    ou_config::js::parse_int_i64(text)
}

/// `BaseAPI.getList`'s page: `skip` and `limit` from the query string, else from the body,
/// read by `parseInt` (no number, or 0, is 0 and `DEFAULT_LIMIT`, 10). A negative one is
/// refused as `PositiveNumber` refuses it, and a limit over `LIMIT_PER_PROJECT` as `getList`
/// refuses it. A body value that is neither text nor a number reads as no number (JavaScript
/// would read an array by its text).
fn list_page(
    query: &HashMap<String, String>,
    body: &Map<String, Value>,
) -> Result<(usize, usize), DomainError> {
    let read = |key: &str| match query.get(key).filter(|text| !text.is_empty()) {
        Some(text) => js_parse_int(text),
        None => match body.get(key) {
            Some(Value::String(text)) => js_parse_int(text),
            Some(Value::Number(number)) => js_parse_int(&number.to_string()),
            _ => None,
        },
    };
    let skip = read("skip").filter(|n| *n != 0).unwrap_or(0);
    let limit = read("limit").filter(|n| *n != 0).unwrap_or(10);
    let (Ok(skip), Ok(limit)) = (usize::try_from(skip), usize::try_from(limit)) else {
        return Err(DomainError::BadData(
            "positiveNumber cannot be less than 0".to_string(),
        ));
    };
    if limit > LIMIT_PER_PROJECT {
        return Err(DomainError::BadData(format!(
            "Limit should be less than {LIMIT_PER_PROJECT}"
        )));
    }
    Ok((skip, limit))
}

/// An object of the request's body, by its name.
fn object_of_body(body: &Map<String, Value>, name: &str) -> Option<Map<String, Value>> {
    body.get(name).and_then(Value::as_object).cloned()
}

// ============================================================================
// The routes
// ============================================================================

async fn list_active_records(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    WithText(body, text): WithText<Option<Json<Value>>>,
    records: &'static ActiveRecords,
) -> Result<Response, DomainError> {
    let body = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        query.clone(),
        Some(body.clone()),
    )
    .await?;
    // `requireUserAuthentication` comes before `getList` reads the page.
    assert_credentials_present(&props)?;
    let (skip, limit) = list_page(&query, &body)?;
    let count_up_to = parse_count_up_to(&query, &body)?;
    let count_cap = count_up_to.map(|c| c.max((skip as u64).saturating_add(limit as u64)));
    let caller_query = object_of_body(&body, "query").unwrap_or_default();
    let mut select = object_of_body(&body, "select");
    let sort = object_of_body(&body, "sort")
        .unwrap_or_else(|| Map::from_iter([("createdAt".to_string(), json!("DESC"))]));

    let Some(pool) = state.incidents_store.pg_pool() else {
        let open = open_incidents_in_memory(
            &state,
            records,
            &props,
            caller_query,
            &sort,
            select.as_ref(),
        )
        .await?;
        let total = open.len();
        let page: Vec<Value> = open.into_iter().skip(skip).take(limit).collect();
        return Ok(json_no_cache(&json!({
            "data": page,
            "count": total,
            "skip": skip,
            "limit": limit,
        })));
    };

    let read = ActiveRead::new(&state, pool, records, &props, caller_query).await?;
    if parse_bool_flag(&query, &body, "readableColumnsOnly") {
        select = select.map(|asked| {
            read.service
                .rbac()
                .without_unreadable_columns(read.table, &asked, &read.props)
        });
    }
    let mut rows = read.rows();
    rows.select = select;
    rows.sort = Some(sort);
    rows.sort_keys = Some(ou_wire::keys_as_written(&text, &["sort"]));
    rows.skip = skip as u64;
    rows.limit = limit as u32;
    let count = async {
        if parse_bool_flag(&query, &body, "skipCount") {
            return Ok(CountResult {
                count: 0,
                is_capped: false,
            });
        }
        read.count(count_cap).await
    };
    let found = async { Ok(read.service.find_with(read.table, rows).await?) };
    let (found, count) = tokio::try_join!(found, count)?;

    let rows: Vec<Value> = found
        .rows
        .into_iter()
        .map(|row| Value::Object(encode_row_for_wire(read.table, row)))
        .collect();
    let mut answer = json!({
        "data": rows,
        "count": count.count,
        "skip": skip,
        "limit": limit,
    });
    if count.is_capped {
        if let Some(answer) = answer.as_object_mut() {
            answer.insert("isCountCapped".to_string(), json!(true));
        }
    }
    Ok(json_no_cache(&answer))
}

async fn count_active_records(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
    records: &'static ActiveRecords,
) -> Result<Response, DomainError> {
    let body = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body.clone()),
    )
    .await?;
    let caller_query = object_of_body(&body, "query").unwrap_or_default();

    let count = match state.incidents_store.pg_pool() {
        Some(pool) => {
            ActiveRead::new(&state, pool, records, &props, caller_query)
                .await?
                .count(None)
                .await?
                .count
        }
        None => open_incidents_in_memory(&state, records, &props, caller_query, &Map::new(), None)
            .await?
            .len() as u64,
    };
    Ok(json_no_cache(&json!({ "count": count })))
}

/// The open incidents of the in-memory reference store (unit tests without PostgreSQL): those the
/// caller's `currentIncidentStateId` and `currentIncidentState.isCreatedState` ("Not
/// acknowledged") keep, in `sort`'s order, as wire-shaped objects carrying `_id` (plus
/// `currentIncidentState` when selected). It keeps no other kind, and does not know whom one
/// waits for.
async fn open_incidents_in_memory(
    state: &IncidentsDomainState,
    records: &ActiveRecords,
    props: &InteractionProps,
    mut query: Map<String, Value>,
    sort: &Map<String, Value>,
    select: Option<&Map<String, Value>>,
) -> Result<Vec<Value>, DomainError> {
    let project_ids = projects_of_read(records, props)?;
    let asked = states_asked_for(records, query.get(records.state_id))?;
    if take_waiting_for(&mut query)?.is_some() || records.table != "Incident" {
        return Err(DomainError::ServiceUnavailable(
            crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string(),
        ));
    }
    let created_state_only = query
        .get("currentIncidentState")
        .and_then(|state| state.get("isCreatedState"))
        == Some(&Value::Bool(true));
    let states: HashMap<String, StateDefinition> = open_states(state, records, &project_ids)
        .await?
        .into_iter()
        .map(|state| (state.id.to_lowercase(), state))
        .filter(|(id, state)| {
            asked.as_ref().is_none_or(|asked| asked.contains(id))
                && (!created_state_only || state.is_created_state)
        })
        .collect();

    let mut open = Vec::new();
    for project_id in project_ids {
        let teams = caller_teams(state, props, &project_id).await;
        for incident in state.incidents_store.list_incidents(&project_id).await? {
            let state_id = incident.current_incident_state_id.to_lowercase();
            if let Some(state) = states.get(&state_id) {
                if can_access_related_record(&incident.privacy, &project_id, props, &teams) {
                    open.push((incident, state));
                }
            }
        }
    }
    let oldest_first = sort
        .get("createdAt")
        .and_then(Value::as_str)
        .is_some_and(|direction| direction.eq_ignore_ascii_case("ASC"));
    open.sort_by(|(a, _), (b, _)| {
        let by_time = a.created_at.cmp(&b.created_at);
        let by_time = if oldest_first {
            by_time
        } else {
            by_time.reverse()
        };
        by_time.then_with(|| a.id.cmp(&b.id))
    });

    let selects_state = select.is_some_and(|select| select.contains_key("currentIncidentState"));
    Ok(open
        .into_iter()
        .map(|(incident, state)| {
            let mut row = json!({
                "_id": incident.id,
                "projectId": incident.project_id,
                "title": incident.title,
                "incidentNumber": incident.incident_number,
                "incidentNumberWithPrefix": incident.incident_number_with_prefix,
                "currentIncidentStateId": incident.current_incident_state_id,
                "incidentSeverityId": incident.incident_severity_id,
                "isPrivate": incident.privacy.is_private,
                "createdAt": { "_type": "DateTime", "value": incident.created_at.to_rfc3339() },
            });
            if let Some(row) = row.as_object_mut().filter(|_| selects_state) {
                row.insert(
                    "currentIncidentState".to_string(),
                    json!({
                        "_id": state.id,
                        "name": state.name,
                        "isCreatedState": state.is_created_state,
                        "isAcknowledgedState": state.is_acknowledged_state,
                        "isResolvedState": state.is_resolved_state,
                    }),
                );
            }
            row
        })
        .collect())
}
