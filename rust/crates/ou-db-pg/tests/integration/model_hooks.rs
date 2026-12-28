//! A model's hooks run where Node's `DatabaseService` runs them, handed what it hands them and
//! able to change what it lets them change (`ModelHooks`, `PgHookRegistry`).

use async_trait::async_trait;
use ou_db_pg::{
    find_table, AuditEmitter, AuditEvent, CarryForward, CountBy, CreateBy, DbError, DeleteBy,
    FailedStatement, FindBy, HookContext, HookRegistryError, InMemoryPgExecutor, InteractionProps,
    ModelHooks, MovedRow, OnCreate, OnDelete, OnFind, OnUpdate, OneRowOfWrite, PgDriverErrorInfo,
    PgHookRegistry, PgHooks, PgRow, PgService, PgServiceConfig, PlanType, RealtimeEvent,
    RealtimeEventEmitter, UpdateBy, UserPermission, UserTenantAccessPermission, WorkflowChange,
    WorkflowTriggerEmitter, WorkflowTriggerEvent, WriteStep,
};
use ou_schema_ir::PgTableDescriptor;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const P1: &str = "11111111-1111-4111-8111-111111111111";
const P2: &str = "22222222-2222-4222-8222-222222222222";
const U1: &str = "33333333-3333-4333-8333-333333333333";
const S1: &str = "44444444-4444-4444-8444-444444444444";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// A person in project P1 holding `permissions` there.
fn member(permissions: &[&str]) -> InteractionProps {
    let mut props = InteractionProps::for_user(U1, Some(P1));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        P1.to_string(),
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .map(|p| UserPermission::allow(*p))
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn owner() -> InteractionProps {
    member(&["ProjectOwner"])
}

fn root() -> InteractionProps {
    InteractionProps::root()
}

fn id_of(record: &PgRow) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = record.get("_id").and_then(Value::as_str).ok_or("no _id")?;
    Ok(Uuid::parse_str(id)?)
}

/// What the hooks and the emitters did, in order.
#[derive(Default)]
struct Log(Mutex<Vec<String>>);

impl Log {
    fn push(&self, entry: impl Into<String>) {
        self.0.lock().push(entry.into());
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock())
    }
}

/// Emitters that write what they are told into the log.
struct LogEmitter(Arc<Log>);

#[async_trait]
impl AuditEmitter for LogEmitter {
    async fn emit_audit(&self, event: AuditEvent) {
        self.0.push(format!("audit:{}", event.operation));
    }
}

#[async_trait]
impl WorkflowTriggerEmitter for LogEmitter {
    async fn emit_workflow(&self, event: WorkflowTriggerEvent) {
        self.0.push(format!("workflow:{}", event.trigger));
    }
}

#[async_trait]
impl RealtimeEventEmitter for LogEmitter {
    async fn emit_realtime(&self, event: RealtimeEvent) {
        self.0.push(format!("realtime:{}", event.event_type));
    }
}

/// Hooks that log what each is handed and do what the test sets them to.
#[derive(Default)]
struct Recorder {
    log: Arc<Log>,
    /// The hook that fails.
    fail: Mutex<Option<&'static str>>,
    /// What `on_before_create` and `on_before_update` write.
    before_writes: Mutex<PgRow>,
    /// What the unique-check hooks write.
    unique_writes: Mutex<PgRow>,
    /// What the permitted hooks write.
    permitted_writes: Mutex<PgRow>,
    /// Whether the `on_before_*` hooks go on as OneUptime.
    as_root: Mutex<bool>,
    /// The query `on_before_find`, `on_before_update` and `on_before_delete` go on with.
    query: Mutex<Option<Map<String, Value>>>,
}

impl Recorder {
    fn new(log: Arc<Log>) -> Self {
        Self {
            log,
            ..Self::default()
        }
    }

    fn check(&self, hook: &'static str) -> Result<(), DbError> {
        if *self.fail.lock() == Some(hook) {
            return Err(DbError::BadData(format!("{hook} refused")));
        }
        Ok(())
    }

    fn fail_at(&self, hook: Option<&'static str>) {
        *self.fail.lock() = hook;
    }

    fn props(&self, props: &mut InteractionProps) {
        if *self.as_root.lock() {
            *props = InteractionProps::root();
        }
    }

    fn query(&self, query: &mut Map<String, Value>) {
        if let Some(replacement) = self.query.lock().clone() {
            *query = replacement;
        }
    }
}

fn carried(carry_forward: &CarryForward) -> String {
    carry_forward
        .get::<String>()
        .cloned()
        .unwrap_or_else(|| "nothing".to_string())
}

fn step(statement: FailedStatement) -> &'static str {
    match (statement.failed_step, statement.in_own_transaction) {
        (WriteStep::Write, true) => "write-in-transaction",
        (WriteStep::Write, false) => "write",
        (WriteStep::AroundWrite, _) => "around",
    }
}

#[async_trait]
impl ModelHooks for Recorder {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        self.log.push(format!(
            "before_create:{}:{}",
            ctx.table.table_name,
            create_by.misc_data_props.len()
        ));
        self.check("before_create")?;
        create_by.data.extend(self.before_writes.lock().clone());
        self.props(&mut create_by.props);
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new("create".to_string()),
        ))
    }

    async fn on_before_create_unique_check(
        &self,
        _ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        self.log.push("create_unique_check");
        self.check("create_unique_check")?;
        create_by.data.extend(self.unique_writes.lock().clone());
        Ok(())
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        self.log.push(format!(
            "create_permitted:{}",
            carried(&on_create.carry_forward)
        ));
        on_create
            .create_by
            .data
            .extend(self.permitted_writes.lock().clone());
        Ok(())
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        self.log.push(format!(
            "create_success:{}",
            carried(&on_create.carry_forward)
        ));
        self.check("create_success")?;
        created.insert("seenBySuccess".to_string(), Value::Bool(true));
        Ok(created)
    }

    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_create: Option<&mut OnCreate>,
        statement: FailedStatement,
    ) {
        let carry = on_create.map_or_else(|| "none".to_string(), |o| carried(&o.carry_forward));
        self.log
            .push(format!("create_error:{}:{carry}", step(statement)));
    }

    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        self.log.push(format!("before_find:{}", find_by.limit));
        self.check("before_find")?;
        self.props(&mut find_by.props);
        self.query(&mut find_by.query);
        Ok(OnFind::with_carry_forward(
            find_by,
            CarryForward::new("find".to_string()),
        ))
    }

    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        self.log.push(format!(
            "find_success:{}:{}",
            carried(&on_find.carry_forward),
            rows.len()
        ));
        self.check("find_success")?;
        for row in &mut rows {
            row.insert("seenBySuccess".to_string(), Value::Bool(true));
        }
        Ok(rows)
    }

    async fn on_find_error(&self, _ctx: HookContext<'_>, _error: &DbError) {
        self.log.push("find_error");
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.log.push(format!(
            "before_update:{}:{}",
            Value::Object(update_by.query.clone()),
            update_by.limit
        ));
        self.check("before_update")?;
        update_by.data.extend(self.before_writes.lock().clone());
        self.props(&mut update_by.props);
        self.query(&mut update_by.query);
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new("update".to_string()),
        ))
    }

    async fn on_before_update_unique_check(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        self.log.push("update_unique_check");
        update_by.data.extend(self.unique_writes.lock().clone());
        Ok(())
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        self.log.push("update_permitted");
        self.check("update_permitted")?;
        update_by.data.extend(self.permitted_writes.lock().clone());
        Ok(())
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.log.push(format!(
            "update_success:{}:{}",
            carried(&on_update.carry_forward),
            updated_ids.len()
        ));
        self.check("update_success")
    }

    async fn on_update_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_update: Option<&mut OnUpdate>,
        statement: FailedStatement,
    ) {
        let carry = on_update.map_or_else(|| "none".to_string(), |o| carried(&o.carry_forward));
        self.log
            .push(format!("update_error:{}:{carry}", step(statement)));
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        self.log.push(format!(
            "before_delete:{}:{}",
            Value::Object(delete_by.query.clone()),
            delete_by.limit
        ));
        self.check("before_delete")?;
        self.props(&mut delete_by.props);
        self.query(&mut delete_by.query);
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new("delete".to_string()),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.log.push(format!(
            "delete_success:{}:{}",
            carried(&on_delete.carry_forward),
            deleted_ids.len()
        ));
        self.check("delete_success")
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.log.push(format!(
            "hard_delete_success:{}:{}",
            carried(&on_delete.carry_forward),
            deleted_ids.len()
        ));
        Ok(())
    }

    async fn on_delete_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_delete: Option<&mut OnDelete>,
        statement: FailedStatement,
    ) {
        let carry = on_delete.map_or_else(|| "none".to_string(), |o| carried(&o.carry_forward));
        self.log
            .push(format!("delete_error:{}:{carry}", step(statement)));
    }

    async fn on_before_move_in_list(
        &self,
        _ctx: HookContext<'_>,
        _id: Uuid,
        changed_rows: &[MovedRow],
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        self.log.push(format!("before_move:{}", changed_rows.len()));
        self.check("before_move")
    }

    async fn on_move_in_list_success(
        &self,
        _ctx: HookContext<'_>,
        moved: &PgRow,
        changed_rows: &[MovedRow],
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        self.log.push(format!(
            "move_success:{}:{}",
            changed_rows.len(),
            moved.get("order").map_or("-".to_string(), Value::to_string)
        ));
        Ok(())
    }
}

/// A service over an in-memory database, with `hooks` registered on `table_name` and the
/// emitters writing into `log`.
fn service_with(
    table_name: &str,
    hooks: Arc<dyn ModelHooks>,
    log: &Arc<Log>,
) -> Result<(PgService, Arc<InMemoryPgExecutor>), Box<dyn std::error::Error>> {
    let mut registry = PgHookRegistry::new();
    registry.register(table_name, hooks)?;
    let emitter = Arc::new(LogEmitter(log.clone()));
    let config = PgServiceConfig {
        audit_emitter: Some(emitter.clone()),
        workflow_emitter: Some(emitter.clone()),
        realtime_emitter: Some(emitter),
        hooks: registry,
        ..PgServiceConfig::default()
    };
    let exec = Arc::new(InMemoryPgExecutor::new());
    Ok((PgService::new(exec.clone(), config), exec))
}

/// A service whose `table_name` has a `Recorder`, its database, the recorder, and the log.
type Recorded = (PgService, Arc<InMemoryPgExecutor>, Arc<Recorder>, Arc<Log>);

fn recorder(table_name: &str) -> Result<Recorded, Box<dyn std::error::Error>> {
    let log = Arc::new(Log::default());
    let hooks = Arc::new(Recorder::new(log.clone()));
    let (service, exec) = service_with(table_name, hooks.clone(), &log)?;
    Ok((service, exec, hooks, log))
}

fn timeout() -> PgDriverErrorInfo {
    PgDriverErrorInfo {
        code: Some("57014".into()),
        message: "canceling statement due to statement timeout".into(),
        ..PgDriverErrorInfo::default()
    }
}

#[test]
fn a_model_s_hooks_have_one_owner_and_a_table() -> TestResult {
    let mut registry = PgHookRegistry::new();
    assert!(registry.is_empty());
    let log = Arc::new(Log::default());
    registry.register("Incident", Arc::new(Recorder::new(log.clone())))?;
    registry.register("Monitor", Arc::new(Recorder::new(log)))?;
    assert_eq!(
        registry.register("Incident", Arc::new(Plain)),
        Err(HookRegistryError::AlreadyRegistered("Incident"))
    );
    assert_eq!(
        registry.register("NoSuchModel", Arc::new(Plain)),
        Err(HookRegistryError::UnknownTable("NoSuchModel".to_string()))
    );
    assert_eq!(
        HookRegistryError::AlreadyRegistered("Incident").to_string(),
        "the hooks of Incident are registered already"
    );
    assert_eq!(registry.len(), 2);
    assert_eq!(registry.table_names(), vec!["Incident", "Monitor"]);
    assert!(registry.get("Incident").is_some());
    assert!(registry.get("Label").is_none());
    assert_eq!(
        format!("{registry:?}"),
        "PgHookRegistry { tables: [\"Incident\", \"Monitor\"] }"
    );

    // The service runs the hooks its config holds.
    let config = PgServiceConfig {
        hooks: registry,
        ..PgServiceConfig::default()
    };
    assert!(format!("{config:?}").contains("Incident"));
    let service = PgService::new(Arc::new(InMemoryPgExecutor::new()), config);
    assert_eq!(service.hooks().table_names(), vec!["Incident", "Monitor"]);
    Ok(())
}

#[test]
fn a_hook_carries_anything_forward() {
    let mut text = CarryForward::new("kept".to_string());
    assert_eq!(text.take::<String>(), Some("kept".to_string()));
    let mut nothing = CarryForward::default();
    assert!(nothing.is_none());
    assert_eq!(format!("{nothing:?}"), "CarryForward(\"none\")");
    assert_eq!(nothing.take::<String>(), None);

    let mut carried = CarryForward::new(vec![1_u32, 2]);
    assert!(!carried.is_none());
    assert_eq!(format!("{carried:?}"), "CarryForward(\"some\")");
    assert_eq!(carried.get::<Vec<u32>>(), Some(&vec![1, 2]));
    assert_eq!(carried.get::<String>(), None);
    if let Some(list) = carried.get_mut::<Vec<u32>>() {
        list.push(3);
    }
    // Asked for another type, what is carried stays.
    assert_eq!(carried.take::<String>(), None);
    assert_eq!(carried.take::<Vec<u32>>(), Some(vec![1, 2, 3]));
    assert!(carried.is_none());
    assert_eq!(carried.get_mut::<Vec<u32>>(), None);

    assert_eq!(
        FailedStatement::write(true),
        FailedStatement {
            failed_step: WriteStep::Write,
            in_own_transaction: true
        }
    );
    assert_eq!(
        FailedStatement::AROUND_WRITE.failed_step,
        WriteStep::AroundWrite
    );
}

#[tokio::test]
async fn a_create_runs_its_hooks_where_node_does() -> TestResult {
    let incident = table("Incident")?;
    let (service, exec, hooks, log) = recorder("Incident")?;

    let mut create_by = CreateBy::new(row(json!({"title": "Down", "isPrivate": false})), owner());
    create_by
        .misc_data_props
        .insert("ownerTeams".to_string(), json!([]));
    let created = service.create_with(incident, create_by).await?;

    // Node: the record's checks, onBeforeCreate, onBeforeCreateUniqueCheck, onCreatePermitted,
    // the INSERT, the audit log, onCreateSuccess, the workflows, and open pages last.
    assert_eq!(
        log.take(),
        vec![
            "before_create:Incident:1",
            "create_unique_check",
            "create_permitted:create",
            "audit:create",
            "create_success:create",
            "workflow:on-create",
            "realtime:create",
        ]
    );
    // The record onCreateSuccess returns is the caller's.
    assert_eq!(created.record["seenBySuccess"], json!(true));
    let stored = exec.all_rows("Incident");
    assert_eq!(stored.len(), 1);
    assert!(stored[0].get("seenBySuccess").is_none());

    // What the hooks write is written: onBeforeCreate's, the unique check's, and what
    // onCreatePermitted writes, which is not checked again.
    *hooks.before_writes.lock() = row(json!({"description": "from before"}));
    *hooks.unique_writes.lock() = row(json!({"title": "Renamed"}));
    *hooks.permitted_writes.lock() = row(json!({"rootCause": "permitted"}));
    let created = service
        .create(incident, row(json!({"title": "Two"})), &owner(), vec![])
        .await?;
    let stored = exec
        .all_rows("Incident")
        .into_iter()
        .find(|r| r.get("_id") == created.record.get("_id"))
        .ok_or("not stored")?;
    assert_eq!(stored["description"], json!("from before"));
    assert_eq!(stored["title"], json!("Renamed"));
    assert_eq!(stored["rootCause"], json!("permitted"));
    log.take();

    // A failed onCreateSuccess: the record is kept, open pages hear of it, no workflow starts,
    // and onCreateError is told the failure came after the write.
    hooks.fail_at(Some("create_success"));
    let failed = service
        .create(
            incident,
            row(json!({"title": "Three", "isPrivate": false})),
            &owner(),
            vec![],
        )
        .await;
    assert!(matches!(failed, Err(DbError::BadData(_))));
    assert_eq!(
        log.take(),
        vec![
            "before_create:Incident:0",
            "create_unique_check",
            "create_permitted:create",
            "audit:create",
            "create_success:create",
            "realtime:create",
            "create_error:around:create",
        ]
    );
    assert_eq!(exec.all_rows("Incident").len(), 3);

    // A refused onBeforeCreate: nothing is written, and onCreateError has no create.
    hooks.fail_at(Some("before_create"));
    assert!(service
        .create(incident, row(json!({"title": "Four"})), &owner(), vec![])
        .await
        .is_err());
    assert_eq!(
        log.take(),
        vec!["before_create:Incident:0", "create_error:around:none"]
    );

    // A refused unique check: onCreateError has the create.
    hooks.fail_at(Some("create_unique_check"));
    assert!(service
        .create(incident, row(json!({"title": "Five"})), &owner(), vec![])
        .await
        .is_err());
    assert_eq!(
        log.take(),
        vec![
            "before_create:Incident:0",
            "create_unique_check",
            "create_error:around:create"
        ]
    );

    // The INSERT failed: onCreateError is told it was the write, in its own transaction.
    hooks.fail_at(None);
    exec.inject_next_driver_error(timeout());
    assert!(service
        .create(incident, row(json!({"title": "Six"})), &owner(), vec![])
        .await
        .is_err());
    let failed_write = log.take();
    assert_eq!(
        failed_write.last().map(String::as_str),
        Some("create_error:write-in-transaction:create")
    );

    // A caller the create refuses: no hook runs but onCreateError.
    assert!(service
        .create(
            incident,
            row(json!({"title": "Seven"})),
            &InteractionProps::public(),
            vec![]
        )
        .await
        .is_err());
    assert_eq!(log.take(), vec!["create_error:around:none"]);

    // Hooks ignored: none runs, but onCreateError still does.
    let mut quiet = owner();
    quiet.ignore_hooks = true;
    service
        .create(incident, row(json!({"title": "Eight"})), &quiet, vec![])
        .await?;
    assert_eq!(
        log.take(),
        vec!["audit:create", "workflow:on-create", "realtime:create"]
    );
    exec.inject_next_driver_error(timeout());
    assert!(service
        .create(incident, row(json!({"title": "Nine"})), &quiet, vec![])
        .await
        .is_err());
    assert_eq!(
        log.take(),
        vec!["create_error:write-in-transaction:nothing"]
    );
    Ok(())
}

/// Hooks that say what was handed on to the ones that follow the write.
struct HandsOn(Arc<Log>);

#[async_trait]
impl ModelHooks for HandsOn {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new("carried".to_string()),
        ))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let is_resumed = on_create.resumed.is_some();
        let handed_on = on_create.take_handed_on::<String>();
        let picked = on_create.create_by.misc_data_props.len();
        self.0.push(format!(
            "create_success: resumed {is_resumed}, {handed_on:?}, {picked} picked"
        ));
        Ok(created)
    }

    async fn after_create_owners(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        _created: &PgRow,
    ) {
        self.0.push("after_create_owners");
    }

    async fn on_create_end(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        _created: &PgRow,
    ) {
        self.0.push(if on_create.steps_left.are_any() {
            "create_end: steps left"
        } else {
            "create_end"
        });
    }
}

#[tokio::test]
async fn a_create_that_goes_on_does_what_follows_its_write() -> TestResult {
    let incident = table("Incident")?;
    let log = Arc::new(Log::default());
    let (service, exec) = service_with("Incident", Arc::new(HandsOn(log.clone())), &log)?;
    let create_by = |title: &str| {
        let mut create_by = CreateBy::new(row(json!({ "title": title })), owner());
        create_by
            .misc_data_props
            .insert("ownerTeams".to_string(), json!([]));
        create_by
    };
    let created = service.create_with(incident, create_by("Down")).await?;
    assert_eq!(
        log.take(),
        [
            "audit:create",
            "create_success: resumed false, Some(\"carried\"), 1 picked",
            "after_create_owners",
            "workflow:on-create",
            "create_end",
            "realtime:create",
        ]
    );

    // Its server stopped once the row was written: the row stays as it is.
    let id = id_of(&created.record)?;
    let before = exec.all_rows("Incident");
    let went_on = service
        .go_on_with_create(incident, id, create_by("Up"), json!("kept"))
        .await?
        .ok_or("the record is there")?;
    assert_eq!(went_on["title"], json!("Down"));
    assert_eq!(
        log.take(),
        [
            "create_success: resumed true, Some(\"kept\"), 1 picked",
            "after_create_owners",
            "create_end",
            "realtime:create",
        ]
    );
    // The job the record was written with starts the workflows too.
    service
        .finish_create(incident, id, create_by("Up"), json!("kept"))
        .await?;
    assert_eq!(
        log.take(),
        [
            "create_success: resumed true, Some(\"kept\"), 1 picked",
            "after_create_owners",
            "workflow:on-create",
            "create_end",
            "realtime:create",
        ]
    );
    assert_eq!(exec.all_rows("Incident"), before);

    // Nothing was handed on, or something else than the hooks hand on now.
    for handed_on in [Value::Null, json!({ "of": "another release" })] {
        service
            .go_on_with_create(incident, id, create_by("Down"), handed_on)
            .await?;
        assert_eq!(
            log.take()[0],
            "create_success: resumed true, None, 1 picked"
        );
    }

    // It was deleted since.
    let gone = service
        .go_on_with_create(incident, Uuid::new_v4(), create_by("Down"), Value::Null)
        .await?;
    assert_eq!(gone, None);
    assert_eq!(log.take(), Vec::<String>::new());
    Ok(())
}

/// An emitter that starts no workflow of a new record while it is told to fail, and says when it
/// is left to it to start them later.
struct FailsToStart {
    log: Arc<Log>,
    failure: Mutex<Option<DbError>>,
}

#[async_trait]
impl WorkflowTriggerEmitter for FailsToStart {
    async fn emit_workflow(&self, event: WorkflowTriggerEvent) {
        self.log.push(format!("later:{}", event.trigger));
    }

    async fn emit_change(&self, change: &WorkflowChange) -> Result<(), DbError> {
        let failure = self.failure.lock().clone();
        if let Some(failure) = failure {
            self.log.push("no workflow started");
            return Err(failure);
        }
        self.log.push(format!("workflow:{}", change.event.trigger));
        Ok(())
    }
}

/// Workflows that cannot be started for now are a step their record's create leaves: its last hook
/// hears of it, and who goes on with the create starts them, or says that it could not either. As
/// not every create is gone on with, they are left to the emitter as well.
#[tokio::test]
async fn a_new_records_workflows_that_do_not_start_are_a_step_left() -> TestResult {
    let incident = table("Incident")?;
    let log = Arc::new(Log::default());
    let emitter = Arc::new(FailsToStart {
        log: log.clone(),
        failure: Mutex::new(Some(DbError::Database("no connection".to_string()))),
    });
    let mut registry = PgHookRegistry::new();
    registry.register("Incident", Arc::new(HandsOn(log.clone())))?;
    let config = PgServiceConfig {
        workflow_emitter: Some(emitter.clone()),
        hooks: registry,
        ..PgServiceConfig::default()
    };
    let service = PgService::new(Arc::new(InMemoryPgExecutor::new()), config);
    let create_by = || CreateBy::new(row(json!({ "title": "Down" })), owner());
    let created = service.create_with(incident, create_by()).await?;
    let failed = [
        "after_create_owners",
        "no workflow started",
        "later:on-create",
        "create_end: steps left",
    ];
    assert_eq!(log.take()[1..], failed);

    let id = id_of(&created.record)?;
    let went_on = service
        .finish_create(incident, id, create_by(), Value::Null)
        .await;
    assert!(matches!(went_on, Err(DbError::Database(_))), "{went_on:?}");
    assert_eq!(log.take()[1..], failed);

    *emitter.failure.lock() = None;
    service
        .finish_create(incident, id, create_by(), Value::Null)
        .await?;
    assert_eq!(
        log.take()[1..],
        ["after_create_owners", "workflow:on-create", "create_end"]
    );
    Ok(())
}

/// Hooks with one step, which fails as it is told.
#[derive(Default)]
struct StepFails(Mutex<Option<DbError>>);

#[async_trait]
impl ModelHooks for StepFails {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let step = self.0.lock().clone().map_or(Ok(()), Err);
        on_create
            .steps_left
            .or_left(step, (), "A step of the create failed");
        Ok(created)
    }
}

/// A step that fails fails no create. Going on with the create says while it fails still, but not
/// of a step whose wish was refused: it would be refused again.
#[tokio::test]
async fn a_create_goes_on_until_none_of_its_steps_fails() -> TestResult {
    let incident = table("Incident")?;
    let hooks = Arc::new(StepFails::default());
    let (service, _) = service_with("Incident", hooks.clone(), &Arc::new(Log::default()))?;
    let create_by = || CreateBy::new(row(json!({ "title": "Down" })), owner());
    let mut id = Uuid::nil();
    for (failure, is_left) in [
        (Some(DbError::Database("no connection".to_string())), true),
        (
            Some(DbError::Conflict("changed meanwhile".to_string())),
            true,
        ),
        (Some(DbError::BadData("no such label".to_string())), false),
        (None, false),
    ] {
        *hooks.0.lock() = failure.clone();
        if id.is_nil() {
            id = id_of(&service.create_with(incident, create_by()).await?.record)?;
        }
        let went_on = service
            .go_on_with_create(incident, id, create_by(), Value::Null)
            .await;
        assert_eq!(went_on.is_err(), is_left, "{failure:?}: {went_on:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_column_a_create_hook_writes_is_one_its_props_may_write() -> TestResult {
    let metric_type = table("MetricType")?;
    let (service, exec, hooks, log) = recorder("MetricType")?;
    // A telemetry member may create a metric type, and may not name its unit.
    let telemetry_member = member(&["TelemetryMember"]);
    let refused = service
        .create(
            metric_type,
            row(json!({"unit": "ms"})),
            &telemetry_member,
            vec![],
        )
        .await;
    assert!(
        matches!(&refused, Err(DbError::BadData(why)) if why.starts_with("User is not allowed to create on unit column of")),
        "{refused:?}"
    );
    assert_eq!(log.take(), vec!["create_error:around:none"]);

    // Nor may onBeforeCreate name it for them: checked against the props it goes on with.
    *hooks.before_writes.lock() = row(json!({"unit": "ms"}));
    let refused = service
        .create(metric_type, Map::new(), &telemetry_member, vec![])
        .await;
    assert!(
        matches!(&refused, Err(DbError::BadData(why)) if why.starts_with("User is not allowed to create on unit column of")),
        "{refused:?}"
    );
    assert_eq!(
        log.take(),
        vec!["before_create:MetricType:0", "create_error:around:create"]
    );
    assert!(exec.all_rows("MetricType").is_empty());

    // Unless it goes on as OneUptime, or for someone who may.
    *hooks.as_root.lock() = true;
    service
        .create(metric_type, Map::new(), &telemetry_member, vec![])
        .await?;
    *hooks.as_root.lock() = false;
    service
        .create(metric_type, Map::new(), &owner(), vec![])
        .await?;
    // What it leaves as it was, it is not asked about again.
    *hooks.before_writes.lock() = row(json!({"name": "cpu"}));
    let unchanged = service
        .create(
            metric_type,
            row(json!({"name": "cpu"})),
            &member(&["CreateTelemetryServiceMetrics"]),
            vec![],
        )
        .await?;
    assert_eq!(unchanged.record["name"], json!("cpu"));
    let units: Vec<Value> = exec
        .all_rows("MetricType")
        .iter()
        .filter_map(|r| r.get("unit").cloned())
        .collect();
    assert_eq!(units, vec![json!("ms"), json!("ms")]);
    Ok(())
}

#[tokio::test]
async fn a_read_runs_its_hooks_where_node_does() -> TestResult {
    let incident = table("Incident")?;
    let (service, exec, hooks, log) = recorder("Incident")?;
    for (title, project) in [("Mine", P1), ("Theirs", P2)] {
        let id = Uuid::new_v4().to_string();
        exec.seed_row(
            "Incident",
            row(json!({"_id": id, "projectId": project, "title": title})),
        );
    }

    // onBeforeFind, the read, then onFindSuccess with what onBeforeFind carried; the rows
    // it returns are the caller's.
    let found = service
        .find_by(incident, Map::new(), None, None, 0, 10, &owner(), false)
        .await?;
    assert_eq!(found.rows.len(), 1);
    assert_eq!(found.rows[0]["seenBySuccess"], json!(true));
    assert_eq!(log.take(), vec!["before_find:10", "find_success:find:1"]);

    // The read goes on with the hook's query and props, and is checked with them: a hook
    // reading as OneUptime reads what the caller could not.
    *hooks.as_root.lock() = true;
    let mut find_by = FindBy::new(Map::new(), member(&["ReadProjectMonitor"]));
    find_by.limit = 5;
    let found = service.find_with(incident, find_by).await?;
    assert_eq!(found.rows.len(), 2);
    *hooks.query.lock() = Some(row(json!({"title": "Theirs"})));
    let found = service
        .find_by(incident, Map::new(), None, None, 0, 10, &owner(), false)
        .await?;
    assert_eq!(found.rows.len(), 1);
    assert_eq!(found.rows[0]["title"], json!("Theirs"));
    *hooks.as_root.lock() = false;
    *hooks.query.lock() = None;
    log.take();

    // A caller the read refuses whatever it asks: no hook runs but onFindError.
    assert!(service
        .find_by(
            incident,
            Map::new(),
            None,
            None,
            0,
            10,
            &InteractionProps::public(),
            false
        )
        .await
        .is_err());
    assert_eq!(log.take(), vec!["find_error"]);

    // A hook that fails fails the read, and onFindError is told.
    hooks.fail_at(Some("find_success"));
    assert!(service
        .find_by(incident, Map::new(), None, None, 0, 10, &owner(), false)
        .await
        .is_err());
    assert_eq!(
        log.take(),
        vec!["before_find:10", "find_success:find:1", "find_error"]
    );
    hooks.fail_at(Some("before_find"));
    assert!(service
        .find_one_by_id(incident, Uuid::new_v4(), None, &owner())
        .await
        .is_err());
    assert_eq!(log.take(), vec!["before_find:1", "find_error"]);

    // Hooks ignored: none runs, but onFindError still does.
    let mut quiet = owner();
    quiet.ignore_hooks = true;
    let found = service
        .find_by(incident, Map::new(), None, None, 0, 10, &quiet, false)
        .await?;
    assert_eq!(found.rows.len(), 1);
    exec.inject_next_driver_error(timeout());
    assert!(service
        .find_by(incident, Map::new(), None, None, 0, 10, &quiet, false)
        .await
        .is_err());
    assert_eq!(log.take(), vec!["find_error"]);
    Ok(())
}

#[tokio::test]
async fn an_update_runs_its_hooks_where_node_does() -> TestResult {
    let monitor = table("Monitor")?;
    let (service, exec, hooks, log) = recorder("Monitor")?;
    let first = service
        .create(
            monitor,
            row(json!({"name": "First", "projectId": P1})),
            &root(),
            vec![],
        )
        .await?;
    let first_id = id_of(&first.record)?;
    log.take();

    // onBeforeUpdate, its checks, onBeforeUpdateUniqueCheck, onUpdatePermitted, the write,
    // the audit log, workflows and open pages, then onUpdateSuccess with the rows changed.
    *hooks.before_writes.lock() = row(json!({"description": "before"}));
    *hooks.unique_writes.lock() = row(json!({"name": "Unique"}));
    *hooks.permitted_writes.lock() = row(json!({"monitorType": "Manual"}));
    let changed = service
        .update_one_by_id(
            monitor,
            first_id,
            row(json!({"name": "One"})),
            None,
            &owner(),
        )
        .await?;
    assert_eq!(changed, 1);
    assert_eq!(
        log.take(),
        vec![
            format!("before_update:{{\"_id\":\"{first_id}\"}}:1"),
            "update_unique_check".to_string(),
            "update_permitted".to_string(),
            "audit:update".to_string(),
            "workflow:on-update".to_string(),
            "realtime:update".to_string(),
            "update_success:update:1".to_string(),
        ]
    );
    let stored = exec.all_rows("Monitor");
    assert_eq!(stored[0]["description"], json!("before"));
    assert_eq!(stored[0]["name"], json!("Unique"));
    assert_eq!(stored[0]["monitorType"], json!("Manual"));
    *hooks.before_writes.lock() = Map::new();
    *hooks.unique_writes.lock() = Map::new();
    *hooks.permitted_writes.lock() = Map::new();

    // onUpdateSuccess runs whenever onBeforeUpdate did, even when no row changed.
    let missing = Uuid::new_v4();
    let changed = service
        .update_one_by_id(
            monitor,
            missing,
            row(json!({"name": "None"})),
            None,
            &root(),
        )
        .await?;
    assert_eq!(changed, 0);
    assert_eq!(
        log.take(),
        vec![
            format!("before_update:{{\"_id\":\"{missing}\"}}:1"),
            "update_unique_check".to_string(),
            "update_permitted".to_string(),
            "update_success:update:0".to_string(),
        ]
    );

    // A caller who may write none of the rows: nothing is written, and no hook runs.
    let theirs = Uuid::new_v4();
    exec.seed_row(
        "Monitor",
        row(json!({"_id": theirs.to_string(), "projectId": P2, "name": "Theirs"})),
    );
    let changed = service
        .update_one_by_id(
            monitor,
            theirs,
            row(json!({"name": "Mine"})),
            None,
            &owner(),
        )
        .await?;
    assert_eq!(changed, 0);
    assert!(log.take().is_empty());

    // A hook that fails fails the update; onUpdateError is told, with the update when
    // onBeforeUpdate had run.
    hooks.fail_at(Some("update_permitted"));
    assert!(service
        .update_one_by_id(monitor, first_id, row(json!({"name": "X"})), None, &owner())
        .await
        .is_err());
    assert_eq!(
        log.take().last().map(String::as_str),
        Some("update_error:around:update")
    );
    hooks.fail_at(Some("before_update"));
    assert!(service
        .update_one_by_id(monitor, first_id, row(json!({"name": "X"})), None, &root())
        .await
        .is_err());
    assert_eq!(
        log.take().last().map(String::as_str),
        Some("update_error:around:none")
    );
    hooks.fail_at(Some("update_success"));
    assert!(service
        .update_one_by_id(monitor, first_id, row(json!({"name": "X"})), None, &root())
        .await
        .is_err());
    assert_eq!(
        log.take().last().map(String::as_str),
        Some("update_error:around:update")
    );
    hooks.fail_at(None);

    // The UPDATE failed: told it was the write; the read of the rows the caller may write
    // failed: told it was around it, before any hook ran.
    exec.inject_next_driver_error(timeout());
    assert!(service
        .update_one_by_id(monitor, first_id, row(json!({"name": "X"})), None, &root())
        .await
        .is_err());
    assert_eq!(
        log.take().last().map(String::as_str),
        Some("update_error:write-in-transaction:update")
    );
    exec.inject_next_driver_error(timeout());
    assert!(service
        .update_one_by_id(monitor, first_id, row(json!({"name": "X"})), None, &owner())
        .await
        .is_err());
    assert_eq!(log.take(), vec!["update_error:around:none"]);

    // Hooks ignored: none runs, but onUpdateError still does.
    let mut quiet = owner();
    quiet.ignore_hooks = true;
    assert_eq!(
        service
            .update_one_by_id(monitor, first_id, row(json!({"name": "Q"})), None, &quiet)
            .await?,
        1
    );
    assert_eq!(
        log.take(),
        vec!["audit:update", "workflow:on-update", "realtime:update"]
    );
    exec.inject_next_driver_error(timeout());
    assert!(service
        .update_one_by_id(monitor, first_id, row(json!({"name": "Q"})), None, &quiet)
        .await
        .is_err());
    assert_eq!(
        log.take(),
        vec!["update_error:write-in-transaction:nothing"]
    );
    Ok(())
}

#[tokio::test]
async fn an_update_by_query_is_held_to_the_rows_the_caller_may_write() -> TestResult {
    let monitor = table("Monitor")?;
    let (service, exec, hooks, log) = recorder("Monitor")?;
    let mut ids = Vec::new();
    for (name, project) in [("cpu", P1), ("cpu", P1), ("cpu", P2), ("disk", P1)] {
        let id = Uuid::new_v4();
        exec.seed_row(
            "Monitor",
            row(json!({"_id": id.to_string(), "projectId": project, "name": name})),
        );
        ids.push(id);
    }

    // Several rows, the query naming none: held to the caller's project.
    let update_by = UpdateBy::new(
        row(json!({"name": "cpu"})),
        row(json!({"description": "busy"})),
        owner(),
    );
    assert_eq!(service.update_by(monitor, update_by).await?, 2);
    let log_of_two = log.take();
    assert_eq!(
        log_of_two.first(),
        Some(&format!(
            "before_update:{{\"name\":\"cpu\",\"projectId\":\"{P1}\"}}:10000"
        ))
    );
    assert_eq!(
        log_of_two.last().map(String::as_str),
        Some("update_success:update:2")
    );
    assert_eq!(
        log_of_two
            .iter()
            .filter(|entry| entry.as_str() == "audit:update")
            .count(),
        2
    );
    let theirs = exec
        .all_rows("Monitor")
        .into_iter()
        .find(|r| r.get("projectId") == Some(&json!(P2)))
        .ok_or("theirs")?;
    assert!(theirs.get("description").is_none());

    // One row, the query naming none: held to it by id.
    let update_by = UpdateBy::new(
        row(json!({"name": "disk"})),
        row(json!({"description": "full"})),
        owner(),
    );
    assert_eq!(service.update_by(monitor, update_by).await?, 1);
    assert_eq!(
        log.take().first(),
        Some(&format!(
            "before_update:{{\"_id\":\"{}\",\"name\":\"disk\"}}:1",
            ids[3]
        ))
    );

    // Rows named by id, some the caller may not write: held to those they may.
    let named =
        json!({"_id": {"_type": "Includes", "value": [ids[0].to_string(), ids[2].to_string()]}});
    let update_by = UpdateBy::new(row(named), row(json!({"description": "named"})), owner());
    assert_eq!(service.update_by(monitor, update_by).await?, 1);
    assert_eq!(
        log.take().first(),
        Some(&format!(
            "before_update:{{\"_id\":{{\"_type\":\"Includes\",\"value\":[\"{}\"]}}}}:1",
            ids[0]
        ))
    );

    // The update goes on with the query the hook leaves, and is checked with its props.
    *hooks.query.lock() = Some(row(json!({"name": "disk"})));
    let update_by = UpdateBy::new(
        row(json!({"name": "cpu"})),
        row(json!({"description": "moved"})),
        root(),
    );
    assert_eq!(service.update_by(monitor, update_by).await?, 1);
    let disk = exec
        .all_rows("Monitor")
        .into_iter()
        .find(|r| r.get("name") == Some(&json!("disk")))
        .ok_or("disk")?;
    assert_eq!(disk["description"], json!("moved"));
    *hooks.query.lock() = None;
    log.take();

    // A list sent whole and by its entries at once is refused before the hooks. The label is
    // the project's.
    exec.seed_row("Label", row(json!({"_id": S1, "projectId": P1})));
    let lists = ou_db_pg::parse_list_changes(
        monitor,
        json!({"addToList": {"labels": [S1]}})
            .as_object()
            .ok_or("object")?,
        None,
    )?;
    let mut update_by = UpdateBy::by_id(ids[0], row(json!({"labels": [S1]})), root());
    update_by.list_changes = lists;
    assert!(matches!(
        service.update_by(monitor, update_by).await,
        Err(DbError::BadData(_))
    ));
    assert_eq!(log.take(), ["update_error:around:none"]);
    // Sent apart, they are both written.
    let lists = ou_db_pg::parse_list_changes(
        monitor,
        json!({"addToList": {"labels": [S1]}})
            .as_object()
            .ok_or("object")?,
        None,
    )?;
    let mut update_by = UpdateBy::by_id(ids[0], row(json!({"description": "listed"})), root());
    update_by.list_changes = lists;
    assert_eq!(service.update_by(monitor, update_by).await?, 1);
    Ok(())
}

#[tokio::test]
async fn a_column_an_update_hook_writes_is_one_its_props_may_write() -> TestResult {
    let metric_type = table("MetricType")?;
    let (service, _exec, hooks, log) = recorder("MetricType")?;
    let created = service
        .create(
            metric_type,
            row(json!({"name": "cpu", "projectId": P1})),
            &root(),
            vec![],
        )
        .await?;
    let id = id_of(&created.record)?;
    log.take();

    // A telemetry member may update a metric type, and may not change its unit; nor may
    // onBeforeUpdate change it for them.
    let telemetry_member = member(&["TelemetryMember"]);
    *hooks.before_writes.lock() = row(json!({"unit": "ms"}));
    let refused = service
        .update_one_by_id(metric_type, id, Map::new(), None, &telemetry_member)
        .await;
    assert!(
        matches!(&refused, Err(DbError::BadData(why)) if why.starts_with("User is not allowed to update on unit column of Metric Type. You need one of these permissions: ")),
        "{refused:?}"
    );
    assert_eq!(
        log.take(),
        vec![
            format!("before_update:{{\"_id\":\"{id}\"}}:1"),
            "update_error:around:update".to_string(),
        ]
    );

    // Unless it goes on as OneUptime.
    *hooks.as_root.lock() = true;
    assert_eq!(
        service
            .update_one_by_id(metric_type, id, Map::new(), None, &telemetry_member)
            .await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn a_delete_runs_its_hooks_where_node_does() -> TestResult {
    let monitor = table("Monitor")?;
    let (service, exec, hooks, log) = recorder("Monitor")?;
    let mut ids = Vec::new();
    for (name, project) in [("a", P1), ("b", P1), ("c", P2), ("d", P1)] {
        let id = Uuid::new_v4();
        exec.seed_row(
            "Monitor",
            row(json!({"_id": id.to_string(), "projectId": project, "name": name})),
        );
        ids.push(id);
    }

    // onBeforeDelete, the delete, the audit log, workflows and open pages, then
    // onDeleteSuccess with the rows found to delete.
    assert_eq!(
        service
            .delete_one_by_id(monitor, ids[0], false, &owner())
            .await?,
        1
    );
    assert_eq!(
        log.take(),
        vec![
            format!("before_delete:{{\"_id\":\"{}\"}}:1", ids[0]),
            "audit:delete".to_string(),
            "workflow:on-delete".to_string(),
            "realtime:delete".to_string(),
            "delete_success:delete:1".to_string(),
        ]
    );

    // A caller who may delete none of the rows: nothing is deleted, and no hook runs.
    assert_eq!(
        service
            .delete_one_by_id(monitor, ids[2], false, &owner())
            .await?,
        0
    );
    assert!(log.take().is_empty());

    // By a query: held to the caller's rows, each found and deleted.
    let delete_by = DeleteBy::new(Map::new(), owner());
    assert_eq!(service.delete_by(monitor, delete_by).await?, 2);
    let deleted = log.take();
    assert_eq!(
        deleted.first(),
        Some(&format!("before_delete:{{\"projectId\":\"{P1}\"}}:10000"))
    );
    assert_eq!(
        deleted.last().map(String::as_str),
        Some("delete_success:delete:2")
    );

    // onDeleteSuccess runs whenever onBeforeDelete did, even when nothing was deleted.
    let delete_by = DeleteBy::new(row(json!({"name": "none"})), root());
    assert_eq!(service.delete_by(monitor, delete_by).await?, 0);
    assert_eq!(
        log.take(),
        vec![
            "before_delete:{\"name\":\"none\"}:10000",
            "delete_success:delete:0"
        ]
    );

    // A hard delete: onHardDeleteSuccess in place of onDeleteSuccess, and nobody else told.
    assert_eq!(
        service
            .hard_delete_by(monitor, DeleteBy::by_id(ids[2], root()))
            .await?,
        1
    );
    assert_eq!(
        log.take(),
        vec![
            format!("before_delete:{{\"_id\":\"{}\"}}:1", ids[2]),
            "hard_delete_success:delete:1".to_string(),
        ]
    );
    assert!(exec
        .all_rows("Monitor")
        .iter()
        .all(|r| r.get("_id") != Some(&json!(ids[2].to_string()))));

    // The delete goes on with the query the hook leaves.
    let kept = Uuid::new_v4();
    exec.seed_row(
        "Monitor",
        row(json!({"_id": kept.to_string(), "projectId": P1, "name": "kept"})),
    );
    *hooks.query.lock() = Some(row(json!({"name": "nothing like it"})));
    assert_eq!(
        service
            .delete_by(monitor, DeleteBy::new(row(json!({"name": "kept"})), root()))
            .await?,
        0
    );
    *hooks.query.lock() = None;
    log.take();

    // Failures: the hooks', around the write, and the write's own, not in a transaction.
    hooks.fail_at(Some("before_delete"));
    assert!(service
        .delete_one_by_id(monitor, kept, false, &root())
        .await
        .is_err());
    assert_eq!(
        log.take().last().map(String::as_str),
        Some("delete_error:around:none")
    );
    hooks.fail_at(Some("delete_success"));
    assert!(service
        .delete_one_by_id(monitor, kept, false, &root())
        .await
        .is_err());
    assert_eq!(
        log.take().last().map(String::as_str),
        Some("delete_error:around:delete")
    );
    hooks.fail_at(None);
    let other = Uuid::new_v4();
    exec.seed_row(
        "Monitor",
        row(json!({"_id": other.to_string(), "projectId": P1, "name": "other"})),
    );
    // The row is read before it is deleted, for the audit log: a failure of that read is none of
    // the write's, and the row stays.
    exec.inject_next_driver_error(timeout());
    assert!(service
        .delete_one_by_id(monitor, other, false, &root())
        .await
        .is_err());
    assert_eq!(
        log.take().last().map(String::as_str),
        Some("delete_error:around:delete")
    );
    exec.inject_next_write_error(timeout());
    assert!(service
        .delete_one_by_id(monitor, other, false, &root())
        .await
        .is_err());
    assert_eq!(
        log.take().last().map(String::as_str),
        Some("delete_error:write:delete")
    );
    exec.inject_next_driver_error(timeout());
    assert!(service
        .delete_by(monitor, DeleteBy::new(Map::new(), owner()))
        .await
        .is_err());
    assert_eq!(log.take(), vec!["delete_error:around:none"]);

    // Hooks ignored: none runs, but onDeleteError still does.
    let mut quiet = owner();
    quiet.ignore_hooks = true;
    exec.inject_next_driver_error(timeout());
    assert!(service
        .delete_one_by_id(monitor, other, true, &quiet)
        .await
        .is_err());
    assert_eq!(log.take(), vec!["delete_error:write:nothing"]);
    assert_eq!(
        service
            .delete_one_by_id(monitor, other, true, &quiet)
            .await?,
        1
    );
    assert!(log.take().is_empty());

    // A record that may be private still reports `on-delete` to the workflow emitter so the
    // emitter decides privacy fail-closed from Postgres (#14145).
    let incident = table("Incident")?;
    let private = Uuid::new_v4();
    exec.seed_row(
        "Incident",
        row(json!({"_id": private.to_string(), "projectId": P1, "title": "Quiet"})),
    );
    assert_eq!(
        service
            .delete_one_by_id(incident, private, false, &owner())
            .await?,
        1
    );
    assert_eq!(
        log.take(),
        vec!["audit:delete", "workflow:on-delete", "realtime:delete"]
    );
    Ok(())
}

#[tokio::test]
async fn a_move_in_a_list_runs_its_hooks_whatever_the_props_say() -> TestResult {
    let group = table("StatusPageGroup")?;
    let (service, exec, hooks, log) = recorder("StatusPageGroup")?;
    let mut ids = Vec::new();
    for order in 1..=3 {
        let id = Uuid::new_v4();
        exec.seed_row(
            "StatusPageGroup",
            row(json!({
                "_id": id.to_string(),
                "projectId": P1,
                "statusPageId": S1,
                "name": format!("Group {order}"),
                "order": order,
                "createdAt": format!("2026-01-0{order}T00:00:00Z"),
            })),
        );
        ids.push(id);
    }
    let mut quiet = root();
    quiet.ignore_hooks = true;

    // onBeforeMoveInList before the order is written, onMoveInListSuccess after, with the
    // row as it was read before the move; between them, each row given another number in the
    // audit log (Node's `ContiguousOrder.recordInAuditLog`).
    let moved = service.move_in_list(group, ids[2], ids[0], &quiet).await?;
    assert_eq!(moved.changed_rows.len(), 3);
    assert_eq!(
        log.take(),
        vec![
            "before_move:3",
            "audit:update",
            "audit:update",
            "audit:update",
            "move_success:3:3"
        ]
    );

    // A move that changes nothing runs neither.
    let moved = service.move_in_list(group, ids[2], ids[2], &quiet).await?;
    assert!(moved.changed_rows.is_empty());
    assert!(log.take().is_empty());

    // onBeforeMoveInList refuses the move: nothing is written.
    hooks.fail_at(Some("before_move"));
    assert!(service
        .move_in_list(group, ids[0], ids[1], &quiet)
        .await
        .is_err());
    assert_eq!(log.take(), vec!["before_move:2"]);
    let first = exec
        .all_rows("StatusPageGroup")
        .into_iter()
        .find(|r| r.get("_id") == Some(&json!(ids[0].to_string())))
        .ok_or("first")?;
    assert_eq!(first["order"], json!(2));
    Ok(())
}

/// Hooks that override nothing: each does what Node's `DatabaseService` does by default.
struct Plain;

impl ModelHooks for Plain {}

/// A table with no hooks whose Node service checks the records its writes name: an update goes
/// the way a hooked one does, held to the caller's rows and checked, with no hook to run.
#[tokio::test]
async fn an_update_of_a_table_with_no_hooks_is_checked_as_a_hooked_one() -> TestResult {
    let monitor = table("Monitor")?;
    let exec = Arc::new(InMemoryPgExecutor::new());
    let service = PgService::new(exec.clone(), PgServiceConfig::default());
    exec.seed_row("Label", row(json!({"_id": S1, "projectId": P2})));
    let created = service
        .create(monitor, row(json!({"name": "Bare"})), &owner(), vec![])
        .await?;
    let id = id_of(&created.record)?;
    let renamed = service
        .update_one_by_id(monitor, id, row(json!({"name": "Barer"})), None, &owner())
        .await?;
    assert_eq!(renamed, 1);
    let labelled = service
        .update_one_by_id(monitor, id, row(json!({"labels": [S1]})), None, &owner())
        .await;
    assert_eq!(
        labelled.err(),
        Some(DbError::BadData(format!("This monitor references records that are not in this project: Labels \"{S1}\". Please pick values from this project and try again.")))
    );
    Ok(())
}

/// Hooks that put another project on each record they are asked about.
struct ElsewhereHooks;

#[async_trait]
impl ModelHooks for ElsewhereHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        create_by.data.insert("projectId".to_string(), json!(P2));
        Ok(OnCreate::new(create_by))
    }
}

/// A record made in a project is saved in that project, whatever project the request or a hook
/// named (#17043). Made in none, it is saved in the one that was named.
#[tokio::test]
async fn a_record_is_saved_in_the_project_it_is_made_in() -> TestResult {
    let monitor = table("Monitor")?;
    let mut registry = PgHookRegistry::new();
    registry.register("Monitor", Arc::new(ElsewhereHooks))?;
    let hooked = PgServiceConfig {
        hooks: registry,
        ..PgServiceConfig::default()
    };
    for config in [hooked, PgServiceConfig::default()] {
        let service = PgService::new(Arc::new(InMemoryPgExecutor::new()), config);
        let mut in_project = InteractionProps::root();
        in_project.tenant_id = Some(P1.to_string());
        for (name, props, project) in [
            ("By a person", owner(), P1),
            ("By OneUptime", in_project, P1),
            ("In no project", InteractionProps::root(), P2),
        ] {
            let sent = row(json!({ "name": name, "projectId": P2 }));
            let created = service.create(monitor, sent, &props, vec![]).await?;
            assert_eq!(created.record["projectId"], json!(project), "{name}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn hooks_that_override_nothing_change_nothing() -> TestResult {
    let monitor = table("Monitor")?;
    let group = table("StatusPageGroup")?;
    let log = Arc::new(Log::default());
    let mut registry = PgHookRegistry::new();
    registry.register("Monitor", Arc::new(Plain))?;
    registry.register("StatusPageGroup", Arc::new(Plain))?;
    let exec = Arc::new(InMemoryPgExecutor::new());
    let emitter = Arc::new(LogEmitter(log.clone()));
    let service = PgService::new(
        exec.clone(),
        PgServiceConfig {
            realtime_emitter: Some(emitter),
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    let created = service
        .create(monitor, row(json!({"name": "Plain"})), &owner(), vec![])
        .await?;
    let id = id_of(&created.record)?;
    assert_eq!(
        service
            .find_by(monitor, Map::new(), None, None, 0, 10, &owner(), false)
            .await?
            .rows
            .len(),
        1
    );
    assert_eq!(
        service
            .update_one_by_id(monitor, id, row(json!({"name": "Plainer"})), None, &owner())
            .await?,
        1
    );
    assert_eq!(
        service
            .delete_one_by_id(monitor, id, false, &owner())
            .await?,
        1
    );
    assert_eq!(
        service
            .hard_delete_by(monitor, DeleteBy::by_id(id, root()))
            .await?,
        0
    );
    for (failing, error) in [
        (
            service
                .create(monitor, Map::new(), &InteractionProps::public(), vec![])
                .await
                .err(),
            "create",
        ),
        (
            service
                .find_by(
                    monitor,
                    Map::new(),
                    None,
                    None,
                    0,
                    1,
                    &InteractionProps::public(),
                    false,
                )
                .await
                .err(),
            "find",
        ),
        (
            service
                .update_one_by_id(monitor, id, Map::new(), None, &InteractionProps::public())
                .await
                .err(),
            "update",
        ),
        (
            service
                .delete_one_by_id(monitor, id, false, &InteractionProps::public())
                .await
                .err(),
            "delete",
        ),
    ] {
        assert!(failing.is_some(), "{error} was not refused");
    }
    for order in 1..=2 {
        exec.seed_row(
            "StatusPageGroup",
            row(json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": P1,
                "statusPageId": S1,
                "order": order,
            })),
        );
    }
    let rows = exec.all_rows("StatusPageGroup");
    let (first, second) = (id_of(&rows[0])?, id_of(&rows[1])?);
    let moved = service.move_in_list(group, second, first, &root()).await?;
    assert_eq!(moved.changed_rows.len(), 2);
    assert_eq!(
        log.take(),
        vec!["realtime:create", "realtime:update", "realtime:delete"]
    );
    Ok(())
}

/// The hooks `PgService` ran before it ran Node's, still run where they ran.
#[derive(Default)]
struct Legacy {
    log: Arc<Log>,
}

#[async_trait]
impl PgHooks for Legacy {
    async fn on_update_success(
        &self,
        _table: &'static PgTableDescriptor,
        id: Uuid,
        affected: u64,
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        self.log.push(format!("update_success:{id}:{affected}"));
        Ok(())
    }

    async fn on_before_delete(
        &self,
        _table: &'static PgTableDescriptor,
        id: Uuid,
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        self.log.push(format!("before_delete:{id}"));
        Ok(())
    }

    async fn on_delete_success(
        &self,
        _table: &'static PgTableDescriptor,
        id: Uuid,
        affected: u64,
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        self.log.push(format!("delete_success:{id}:{affected}"));
        Ok(())
    }
}

#[tokio::test]
async fn hooks_of_before_still_run_where_they_ran() -> TestResult {
    let monitor = table("Monitor")?;
    let log = Arc::new(Log::default());
    let mut service = PgService::new(
        Arc::new(InMemoryPgExecutor::new()),
        PgServiceConfig::default(),
    );
    service.register_hooks("Monitor", Arc::new(Legacy { log: log.clone() }));
    let mut ids = Vec::new();
    for name in ["a", "b"] {
        let created = service
            .create(monitor, row(json!({"name": name})), &owner(), vec![])
            .await?;
        ids.push(id_of(&created.record)?);
    }
    let update_by = UpdateBy::new(Map::new(), row(json!({"description": "both"})), root());
    assert_eq!(service.update_by(monitor, update_by).await?, 2);
    let mut updates = log.take();
    updates.sort();
    let mut expected: Vec<String> = ids
        .iter()
        .map(|id| format!("update_success:{id}:1"))
        .collect();
    expected.sort();
    assert_eq!(updates, expected);

    // A delete by id is handed its id; one by a query, no id, runs no hook that needs it.
    assert_eq!(
        service
            .hard_delete_by(monitor, DeleteBy::by_id(ids[0], root()))
            .await?,
        1
    );
    assert_eq!(
        log.take(),
        vec![
            format!("before_delete:{}", ids[0]),
            format!("delete_success:{}:1", ids[0])
        ]
    );
    assert_eq!(
        service
            .delete_by(monitor, DeleteBy::new(Map::new(), root()))
            .await?,
        1
    );
    assert_eq!(log.take(), vec![format!("delete_success:{}:1", ids[1])]);
    Ok(())
}

/// Hooks that read the rows a write reaches and hold the write to them, as Node's
/// hooks that call `findRowsAndHoldUpdateToThem` and `findRowsAndHoldDeleteToThem` do.
#[derive(Default)]
struct Holding {
    /// Where an update is held: in `on_before_update` (`"before"`) or in
    /// `on_update_permitted` (`"permitted"`).
    at: Mutex<&'static str>,
    /// The query `on_update_permitted` moves the update to before it holds it.
    moved_to: Mutex<Option<PgRow>>,
    /// The names of the rows each hold read.
    read: Mutex<Vec<Vec<String>>>,
}

impl Holding {
    fn heard(&self, rows: &[PgRow]) {
        let names = rows
            .iter()
            .filter_map(|row| row.get("name").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        self.read.lock().push(names);
    }

    fn last_read(&self) -> Option<Vec<String>> {
        self.read.lock().pop()
    }
}

fn names(names: &[&str]) -> Option<Vec<String>> {
    Some(names.iter().map(|name| name.to_string()).collect())
}

#[async_trait]
impl ModelHooks for Holding {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let at = *self.at.lock();
        if at == "before" {
            let select = row(json!({"name": true}));
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            self.heard(&rows);
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let at = *self.at.lock();
        if at == "permitted" {
            let moved_to = self.moved_to.lock().clone();
            if let Some(query) = moved_to {
                update_by.query = query;
            }
            let select = row(json!({"name": true}));
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
                .await?;
            self.heard(&rows);
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = row(json!({"name": true}));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        self.heard(&rows);
        Ok(OnDelete::new(delete_by))
    }
}

#[tokio::test]
async fn a_hook_holds_a_write_to_the_rows_it_read() -> TestResult {
    let monitor = table("Monitor")?;
    let log = Arc::new(Log::default());
    let hooks = Arc::new(Holding::default());
    let (service, exec) = service_with("Monitor", hooks.clone(), &log)?;
    for (name, project) in [("cpu", P1), ("cpu", P1), ("cpu", P2), ("disk", P1)] {
        exec.seed_row(
            "Monitor",
            row(json!({"_id": Uuid::new_v4().to_string(), "projectId": project, "name": name})),
        );
    }
    let described = |text: &str| -> Vec<(String, String)> {
        exec.all_rows("Monitor")
            .iter()
            .filter(|monitor| monitor.get("description") == Some(&json!(text)))
            .filter_map(|monitor| {
                Some((
                    monitor.get("name")?.as_str()?.to_string(),
                    monitor.get("projectId")?.as_str()?.to_string(),
                ))
            })
            .collect()
    };

    // Read where onBeforeUpdate reads: the rows the caller may write, and written alone.
    *hooks.at.lock() = "before";
    let update_by = UpdateBy::new(
        row(json!({"name": "cpu"})),
        row(json!({"description": "busy"})),
        owner(),
    );
    assert_eq!(service.update_by(monitor, update_by).await?, 2);
    assert_eq!(hooks.last_read(), names(&["cpu", "cpu"]));
    let ours = (String::from("cpu"), P1.to_string());
    assert_eq!(described("busy"), vec![ours.clone(), ours.clone()]);

    // One row read is held to by its id; none read, the update writes none.
    let update_by = UpdateBy::new(
        row(json!({"name": "disk"})),
        row(json!({"description": "full"})),
        root(),
    );
    assert_eq!(service.update_by(monitor, update_by).await?, 1);
    assert_eq!(hooks.last_read(), names(&["disk"]));
    let update_by = UpdateBy::new(
        row(json!({"name": "memory"})),
        row(json!({"description": "none"})),
        root(),
    );
    assert_eq!(service.update_by(monitor, update_by).await?, 0);
    assert_eq!(hooks.last_read(), names(&[]));
    assert_eq!(described("none"), vec![]);

    // Held in onUpdatePermitted, to rows another query names: the write follows the hold.
    *hooks.at.lock() = "permitted";
    *hooks.moved_to.lock() = Some(row(json!({"name": "disk"})));
    let update_by = UpdateBy::new(
        row(json!({"name": "cpu"})),
        row(json!({"description": "moved"})),
        root(),
    );
    assert_eq!(service.update_by(monitor, update_by).await?, 1);
    assert_eq!(hooks.last_read(), names(&["disk"]));
    assert_eq!(
        described("moved"),
        vec![(String::from("disk"), P1.to_string())]
    );

    // Read where onBeforeDelete reads: the rows the caller may delete, and deleted alone.
    let delete_by = DeleteBy::new(row(json!({"name": "cpu"})), owner());
    assert_eq!(service.delete_by(monitor, delete_by).await?, 2);
    assert_eq!(hooks.last_read(), names(&["cpu", "cpu"]));
    let left: Vec<Value> = exec
        .all_rows("Monitor")
        .into_iter()
        .filter(|monitor| monitor.get("deletedAt").is_none_or(Value::is_null))
        .filter_map(|monitor| monitor.get("projectId").cloned())
        .collect();
    assert_eq!(left, vec![json!(P2), json!(P1)]);
    Ok(())
}

/// Hooks that act on the one row a write reaches, as Node's hooks that call
/// `findOneRowAndHoldUpdateToIt` and `findOneRowAndHoldDeleteToIt` do, and let every write be.
#[derive(Default)]
struct HoldingOne {
    /// The name of the row each read answered, and whether the write reached more rows.
    read: Mutex<Vec<(Option<String>, bool)>>,
}

impl HoldingOne {
    fn heard(&self, found: OneRowOfWrite) {
        let name = found
            .row
            .as_ref()
            .and_then(|row| row.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string);
        self.read.lock().push((name, found.writes_more));
    }

    fn last_read(&self) -> Option<(Option<String>, bool)> {
        self.read.lock().pop()
    }
}

#[async_trait]
impl ModelHooks for HoldingOne {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let select = row(json!({"name": true}));
        let found = ctx
            .service
            .find_one_row_and_hold_update_to_it(ctx.table, &mut update_by, &select)
            .await?;
        self.heard(found);
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = row(json!({"name": true}));
        let found = ctx
            .service
            .find_one_row_and_hold_delete_to_it(ctx.table, &mut delete_by, &select)
            .await?;
        self.heard(found);
        Ok(OnDelete::new(delete_by))
    }
}

#[tokio::test]
async fn a_hook_holds_a_write_of_one_row_to_that_row() -> TestResult {
    let monitor = table("Monitor")?;
    let log = Arc::new(Log::default());
    let hooks = Arc::new(HoldingOne::default());
    let (service, exec) = service_with("Monitor", hooks.clone(), &log)?;
    for (name, project) in [("cpu", P1), ("cpu", P1), ("disk", P1), ("disk", P2)] {
        exec.seed_row(
            "Monitor",
            row(json!({"_id": Uuid::new_v4().to_string(), "projectId": project, "name": name})),
        );
    }
    let one = |name: &str| Some((Some(name.to_string()), false));
    let more = Some((None, true));
    let none = Some((None, false));

    // The one row the caller may write, read and written alone; the other project's is not.
    let update_by = UpdateBy::new(
        row(json!({"name": "disk"})),
        row(json!({"description": "full"})),
        owner(),
    );
    assert_eq!(service.update_by(monitor, update_by).await?, 1);
    assert_eq!(hooks.last_read(), one("disk"));

    // Two rows: no row, and the update is left to write both.
    let update_by = UpdateBy::new(
        row(json!({"name": "cpu"})),
        row(json!({"description": "busy"})),
        owner(),
    );
    assert_eq!(service.update_by(monitor, update_by).await?, 2);
    assert_eq!(hooks.last_read(), more);

    // No row: the update writes none.
    let update_by = UpdateBy::new(
        row(json!({"name": "memory"})),
        row(json!({"description": "low"})),
        root(),
    );
    assert_eq!(service.update_by(monitor, update_by).await?, 0);
    assert_eq!(hooks.last_read(), none);

    // A delete the same: one row removed alone, two left to be removed, none removing none.
    let delete_by = DeleteBy::new(row(json!({"name": "disk"})), owner());
    assert_eq!(service.delete_by(monitor, delete_by).await?, 1);
    assert_eq!(hooks.last_read(), one("disk"));
    let delete_by = DeleteBy::new(row(json!({"name": "cpu"})), root());
    assert_eq!(service.delete_by(monitor, delete_by).await?, 2);
    assert_eq!(hooks.last_read(), more);
    let delete_by = DeleteBy::new(row(json!({"name": "memory"})), root());
    assert_eq!(service.delete_by(monitor, delete_by).await?, 0);
    assert_eq!(hooks.last_read(), none);
    Ok(())
}

/// A read hook narrowing a read to the rows holding a value in a column, as Node's services
/// narrow theirs, saying nothing of counts.
#[derive(Debug)]
struct Narrows(&'static str, &'static str);

#[async_trait]
impl ModelHooks for Narrows {
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        find_by.query.insert(self.0.to_string(), json!(self.1));
        Ok(OnFind::new(find_by))
    }
}

/// A read hook whose service says what a count does: it counts every row.
#[derive(Debug)]
struct CountsEveryRow;

#[async_trait]
impl ModelHooks for CountsEveryRow {
    async fn on_before_find(
        &self,
        ctx: HookContext<'_>,
        find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        Narrows("title", "Mine").on_before_find(ctx, find_by).await
    }

    async fn on_before_count(
        &self,
        _ctx: HookContext<'_>,
        count_by: CountBy,
    ) -> Result<CountBy, DbError> {
        Ok(count_by)
    }
}

/// What `props` count of the incidents, alone and grouped by project, and how many they read.
async fn counted(
    service: &PgService,
    props: &InteractionProps,
) -> Result<(u64, u64, usize), DbError> {
    let incident = table("Incident").map_err(DbError::BadData)?;
    let count = service
        .count_by(incident, Map::new(), None, props, false)
        .await?
        .count;
    let by_project = ["projectId".to_string()];
    let groups = service
        .count_by_group(incident, Map::new(), &by_project, props, false)
        .await?;
    let grouped = groups.groups.iter().map(|group| group.count).sum();
    let read = service
        .find_by(incident, Map::new(), None, None, 0, 10, props, false)
        .await?
        .rows
        .len();
    Ok((count, grouped, read))
}

/// A count counts what the table's read hooks let a read read, as Node's services repeat their
/// read filter in their `countBy`: a grouped count too, a count made with hooks ignored too (a
/// service's `countBy` runs for every count), and a base class's read hooks with the table's
/// own. A service that says what a count does is asked instead.
#[tokio::test]
async fn a_count_counts_what_the_read_hooks_let_a_read_read() -> TestResult {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let incidents = [
        ("Mine", "a"),
        ("Theirs", "a"),
        ("Theirs", "b"),
        ("Ours", "a"),
    ];
    for (title, description) in incidents {
        let id = Uuid::new_v4().to_string();
        let incident =
            json!({"_id": id, "projectId": P1, "title": title, "description": description});
        exec.seed_row("Incident", row(incident));
    }
    let service = |hooks: PgHookRegistry| {
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        PgService::new(exec.clone(), config)
    };
    let mut quiet = owner();
    quiet.ignore_hooks = true;

    let mut hooks = PgHookRegistry::new();
    hooks.register("Incident", Arc::new(Narrows("title", "Theirs")))?;
    let narrowed = service(hooks);
    assert_eq!(counted(&narrowed, &owner()).await?, (2, 2, 2));
    // With hooks ignored, a read reads every row; a count still counts what a read reads.
    assert_eq!(counted(&narrowed, &quiet).await?, (2, 2, 4));

    // A base class's read hooks and the table's own, both.
    let mut hooks = PgHookRegistry::new();
    hooks.register_base("Incident", Arc::new(Narrows("title", "Theirs")))?;
    hooks.register("Incident", Arc::new(Narrows("description", "a")))?;
    let layered = service(hooks);
    assert_eq!(counted(&layered, &owner()).await?, (1, 1, 1));

    // A service that says what a count does.
    let mut hooks = PgHookRegistry::new();
    hooks.register("Incident", Arc::new(CountsEveryRow))?;
    let own_count = service(hooks);
    assert_eq!(counted(&own_count, &owner()).await?, (4, 4, 1));
    Ok(())
}

/// Mimics `ou-ai`'s `LlmProviderHooks`: refuses `baseUrl` changes by non-Owner/non-Admin callers
/// with Node's own refusal sentence, proving `PgService::update_by` runs `on_before_update` before
/// column-level update permissions (#14197).
struct BaseUrlGuardHook {
    refuse: Mutex<bool>,
    calls: Mutex<usize>,
}

const LLM_BASE_URL_REFUSAL: &str = "Only Project Owner or Project Admin can change the Base URL of an LLM provider: its API key and Additional Parameters are sent to that address.";

#[async_trait]
impl ModelHooks for BaseUrlGuardHook {
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        *self.calls.lock() += 1;
        if *self.refuse.lock() && update_by.data.contains_key("baseUrl") {
            let held = update_by
                .props
                .tenant_access(P1)
                .map(|a| a.permissions.as_slice())
                .unwrap_or(&[]);
            let is_owner_or_admin = held.iter().any(|p| {
                !p.is_block_permission
                    && matches!(p.permission.as_str(), "ProjectOwner" | "ProjectAdmin")
            });
            if !is_owner_or_admin && !update_by.props.is_root && !update_by.props.is_master_admin {
                return Err(DbError::NotAuthorized(LLM_BASE_URL_REFUSAL.to_string()));
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[tokio::test]
async fn on_before_update_runs_before_column_update_permission_check() -> TestResult {
    let executor = Arc::new(InMemoryPgExecutor::new());
    let hook = Arc::new(BaseUrlGuardHook {
        refuse: Mutex::new(true),
        calls: Mutex::new(0),
    });
    let mut hooks = PgHookRegistry::new();
    hooks.register("LlmProvider", hook.clone())?;
    let svc = PgService::new(
        executor,
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let llm = table("LlmProvider")?;
    let root = InteractionProps::root();
    let created = svc
        .create(
            llm,
            row(json!({
                "projectId": P1,
                "name": "OpenAI",
                "llmType": "OpenAI",
                "baseUrl": "https://api.openai.com/v1",
            })),
            &root,
            Vec::new(),
        )
        .await?;
    let id = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("llm _id")?,
    )?;

    // A caller with EditProjectLlm + ReadProjectLlm (not ProjectOwner/ProjectAdmin) updates
    // `baseUrl` -> `on_before_update` runs BEFORE column-level update permissions so the caller
    // receives the hook's `LLM_BASE_URL_REFUSAL` instead of a generic column refusal (#14197).
    let editor = member(&["ReadProjectLlm", "EditProjectLlm"]);
    let err = svc
        .update_one_by_id(
            llm,
            id,
            row(json!({ "baseUrl": "https://evil.example/v1" })),
            None,
            &editor,
        )
        .await
        .err()
        .ok_or("expected hook refusal")?;
    assert_eq!(
        err,
        DbError::NotAuthorized(LLM_BASE_URL_REFUSAL.to_string())
    );
    assert_eq!(*hook.calls.lock(), 1);

    // System-only / immutable columns (`_id`, `createdAt`, `projectId`) and unknown columns are
    // STILL refused before `on_before_update` runs.
    for bad_patch in [
        json!({ "_id": Uuid::new_v4().to_string() }),
        json!({ "createdAt": "2026-01-01T00:00:00Z" }),
        json!({ "projectId": Uuid::new_v4().to_string() }),
        json!({ "noSuchColumn": "x" }),
    ] {
        let before = *hook.calls.lock();
        let err = svc
            .update_one_by_id(llm, id, row(bad_patch.clone()), None, &editor)
            .await
            .err()
            .ok_or("expected BadData")?;
        assert!(matches!(err, DbError::BadData(_)), "{bad_patch} -> {err:?}");
        assert_eq!(*hook.calls.lock(), before);
    }

    // When `keepRowsCallerMayWrite` finds no writable rows, the hook does not run and Ok(0) returns.
    let before = *hook.calls.lock();
    assert_eq!(
        svc.update_one_by_id(
            llm,
            Uuid::new_v4(),
            row(json!({ "baseUrl": "https://evil.example/v1" })),
            None,
            &editor,
        )
        .await?,
        0
    );
    assert_eq!(*hook.calls.lock(), before);

    // If `on_before_update` allows the write through, column-level update permissions STILL run
    // afterward and refuse unauthorized columns!
    *hook.refuse.lock() = false;
    let col_err = svc
        .update_one_by_id(
            llm,
            id,
            row(json!({ "baseUrl": "https://evil.example/v1" })),
            None,
            &editor,
        )
        .await
        .err()
        .ok_or("expected column update permission refusal")?;
    assert_eq!(
        col_err,
        DbError::BadData(
            "User is not allowed to update on baseUrl column of LLM Provider. You need one of these permissions: Project Owner, Project Admin."
                .to_string()
        )
    );
    assert_eq!(*hook.calls.lock(), before + 1);

    // ProjectOwner passes both `on_before_update` and `check_update_permission` and updates the row.
    *hook.refuse.lock() = true;
    assert_eq!(
        svc.update_one_by_id(
            llm,
            id,
            row(json!({ "baseUrl": "https://proxy.example/v1" })),
            None,
            &owner(),
        )
        .await?,
        1
    );
    Ok(())
}

/// #14146: An update performed inside a record's `on_create_success` hook marks
/// `is_part_of_create = true` on its `WorkflowTriggerEvent`, while an update after create
/// finishes marks `is_part_of_create = false`.
#[tokio::test]
async fn update_inside_on_create_success_sets_is_part_of_create() -> TestResult {
    struct UpdateOnCreateSuccess;

    #[async_trait]
    impl ModelHooks for UpdateOnCreateSuccess {
        async fn on_create_success(
            &self,
            ctx: HookContext<'_>,
            _on_create: &mut OnCreate,
            record: PgRow,
        ) -> Result<PgRow, DbError> {
            let id = record
                .get("_id")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| DbError::BadData("missing _id".to_string()))?;
            ctx.service
                .update_one_by_id(
                    ctx.table,
                    id,
                    row(json!({ "description": "filled by create hook" })),
                    None,
                    &root(),
                )
                .await?;
            Ok(record)
        }
    }

    let label = table("Label")?;
    let wf = Arc::new(ou_db_pg::RecordingWorkflowEmitter::default());
    let mut hooks = PgHookRegistry::default();
    hooks.register("Label", Arc::new(UpdateOnCreateSuccess))?;
    let svc = PgService::new(
        Arc::new(InMemoryPgExecutor::default()),
        PgServiceConfig {
            workflow_emitter: Some(Arc::clone(&wf) as Arc<dyn WorkflowTriggerEmitter>),
            hooks,
            ..PgServiceConfig::default()
        },
    );

    let created = svc
        .create(
            label,
            row(json!({ "projectId": P1, "name": "Auto", "color": "#123456" })),
            &root(),
            Vec::new(),
        )
        .await?;
    let id = id_of(&created.record)?;

    // Subsequent update AFTER create completed must have is_part_of_create = false.
    svc.update_one_by_id(
        label,
        id,
        row(json!({ "description": "updated later" })),
        None,
        &root(),
    )
    .await?;

    let events = wf.events();
    assert_eq!(
        events.len(),
        3,
        "expected hook-update, create, later-update: {events:?}"
    );
    assert_eq!(events[0].trigger, "on-update");
    assert!(events[0].is_part_of_create);
    assert_eq!(
        events[0].data.get("description"),
        Some(&json!("filled by create hook"))
    );
    assert_eq!(events[1].trigger, "on-create");
    assert!(!events[1].is_part_of_create);
    assert_eq!(events[2].trigger, "on-update");
    assert!(!events[2].is_part_of_create);
    assert_eq!(
        events[2].data.get("description"),
        Some(&json!("updated later"))
    );
    Ok(())
}
