//! A Node base class's hooks under a table's own (`PgHookRegistry::register_base`): each hook
//! runs the base class's, then the table's own - a Node subclass calls `super` first -
//! whichever was registered first; each is handed back what it carried forward itself, and a
//! base class's hook that refuses stops the table's own.

use async_trait::async_trait;
use ou_db_pg::{
    find_table, CarryForward, CreateBy, DbError, DeleteBy, FailedStatement, FindBy, HookContext,
    HookRegistryError, InMemoryPgExecutor, InteractionProps, ModelHooks, MovedRow, OnCreate,
    OnDelete, OnFind, OnUpdate, PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType,
    ProjectReferenceWrite, ReferenceWriteKind, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_schema_ir::PgTableDescriptor;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OWNER: &str = "33333333-3333-4333-8333-333333333333";
const STATUS_PAGE: &str = "44444444-4444-4444-8444-444444444444";
const GROUPS: &str = "StatusPageGroup";
/// Two groups of the status page, in its list's order.
const FIRST: &str = "55555555-5555-4555-8555-555555555555";
const SECOND: &str = "66666666-6666-4666-8666-666666666666";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn owner() -> InteractionProps {
    let mut props = InteractionProps::for_user(OWNER, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// One layer's hooks: each logs `layer:hook:what it was handed back`, carries its own name
/// forward, and refuses where the test says.
struct Layer {
    name: &'static str,
    log: Arc<Mutex<Vec<String>>>,
    fail: Mutex<Option<&'static str>>,
    claims: Vec<&'static str>,
}

impl Layer {
    fn new(name: &'static str, log: &Arc<Mutex<Vec<String>>>, claims: &[&'static str]) -> Self {
        Self {
            name,
            log: log.clone(),
            fail: Mutex::new(None),
            claims: claims.to_vec(),
        }
    }

    fn fail_at(&self, hook: Option<&'static str>) {
        *self.fail.lock() = hook;
    }

    fn hear(&self, hook: &'static str, carried: Option<&CarryForward>) -> Result<(), DbError> {
        let carried = match carried {
            Some(carried) => carried
                .get::<String>()
                .cloned()
                .unwrap_or_else(|| "nothing".to_string()),
            None => "-".to_string(),
        };
        self.log
            .lock()
            .push(format!("{}:{hook}:{carried}", self.name));
        match *self.fail.lock() {
            Some(failing) if failing == hook => {
                Err(DbError::BadData(format!("{} refused at {hook}", self.name)))
            }
            _ => Ok(()),
        }
    }

    fn carried(&self) -> CarryForward {
        CarryForward::new(self.name.to_string())
    }
}

#[async_trait]
impl ModelHooks for Layer {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        self.hear("before_create", None)?;
        Ok(OnCreate::with_carry_forward(create_by, self.carried()))
    }

    async fn on_before_create_unique_check(
        &self,
        _ctx: HookContext<'_>,
        _create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        self.hear("create_unique", None)
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        self.hear("create_permitted", Some(&on_create.carry_forward))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        self.hear("create_success", Some(&on_create.carry_forward))?;
        let seen = created
            .get("seen")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        created.insert("seen".to_string(), json!(format!("{seen}{}", self.name)));
        Ok(created)
    }

    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_create: Option<&mut OnCreate>,
        _statement: FailedStatement,
    ) {
        let _ = self.hear("create_error", on_create.map(|on| &on.carry_forward));
    }

    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        self.hear("before_find", None)?;
        Ok(OnFind::with_carry_forward(find_by, self.carried()))
    }

    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        self.hear("find_success", Some(&on_find.carry_forward))?;
        for row in &mut rows {
            let seen = row
                .get("seen")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            row.insert("seen".to_string(), json!(format!("{seen}{}", self.name)));
        }
        Ok(rows)
    }

    async fn on_find_error(&self, _ctx: HookContext<'_>, _error: &DbError) {
        let _ = self.hear("find_error", None);
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.hear("before_update", None)?;
        Ok(OnUpdate::with_carry_forward(update_by, self.carried()))
    }

    async fn on_before_update_unique_check(
        &self,
        _ctx: HookContext<'_>,
        _update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        self.hear("update_unique", None)
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        _update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        self.hear("update_permitted", None)
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.hear("update_success", Some(&on_update.carry_forward))
    }

    async fn on_update_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_update: Option<&mut OnUpdate>,
        _statement: FailedStatement,
    ) {
        let _ = self.hear("update_error", on_update.map(|on| &on.carry_forward));
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        self.hear("before_delete", None)?;
        Ok(OnDelete::with_carry_forward(delete_by, self.carried()))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.hear("delete_success", Some(&on_delete.carry_forward))
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.hear("hard_delete_success", Some(&on_delete.carry_forward))
    }

    async fn on_delete_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_delete: Option<&mut OnDelete>,
        _statement: FailedStatement,
    ) {
        let _ = self.hear("delete_error", on_delete.map(|on| &on.carry_forward));
    }

    async fn on_before_move_in_list(
        &self,
        _ctx: HookContext<'_>,
        _id: Uuid,
        _changed_rows: &[MovedRow],
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        self.hear("before_move", None)
    }

    async fn on_move_in_list_success(
        &self,
        _ctx: HookContext<'_>,
        _row: &PgRow,
        _changed_rows: &[MovedRow],
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        self.hear("move_success", None)
    }

    async fn check_create_before_references(
        &self,
        _ctx: HookContext<'_>,
        _create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        self.hear("create_references", None)
    }

    async fn check_update_before_references(
        &self,
        _ctx: HookContext<'_>,
        _update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        self.hear("update_references", None)
    }

    fn relations_checked_by_service(&self, _write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
        self.claims.clone()
    }

    fn lists_checked_by_service(&self, _write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
        self.claims.clone()
    }
}

/// The groups' service, with `base` under the table's `own` hooks, registered in that order or
/// the other, over a database holding the status page the groups are of.
struct Layers {
    service: PgService,
    exec: Arc<InMemoryPgExecutor>,
    base: Arc<Layer>,
    own: Arc<Layer>,
    log: Arc<Mutex<Vec<String>>>,
}

impl Layers {
    fn new(base_first: bool) -> Result<Self, Box<dyn std::error::Error>> {
        let log = Arc::new(Mutex::new(Vec::new()));
        let base = Arc::new(Layer::new("base", &log, &["statusPage"]));
        let own = Arc::new(Layer::new("own", &log, &["statusPage", "project"]));
        let mut registry = PgHookRegistry::new();
        if base_first {
            registry.register_base(GROUPS, base.clone())?;
            registry.register(GROUPS, own.clone())?;
        } else {
            registry.register(GROUPS, own.clone())?;
            registry.register_base(GROUPS, base.clone())?;
        }
        let exec = Arc::new(InMemoryPgExecutor::new());
        exec.seed_row(
            "StatusPage",
            row(json!({"_id": STATUS_PAGE, "projectId": PROJECT, "name": "Status"})),
        );
        for (order, id) in [(1, FIRST), (2, SECOND)] {
            exec.seed_row(
                GROUPS,
                row(json!({
                    "_id": id,
                    "projectId": PROJECT,
                    "statusPageId": STATUS_PAGE,
                    "name": format!("Group {order}"),
                    "order": order,
                    "createdAt": format!("2026-01-0{order}T00:00:00Z"),
                })),
            );
        }
        let config = PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        };
        Ok(Self {
            service: PgService::new(exec.clone(), config),
            exec,
            base,
            own,
            log,
        })
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.lock())
    }

    async fn create(&self, name: &str) -> Result<PgRow, DbError> {
        let group = row(json!({"name": name, "statusPageId": STATUS_PAGE}));
        let groups = table(GROUPS).map_err(DbError::BadData)?;
        Ok(self
            .service
            .create(groups, group, &owner(), vec![])
            .await?
            .record)
    }
}

/// `layer:hook:handed back` for each layer, the base class's first.
fn both(hook: &str, carried: bool) -> Vec<String> {
    ["base", "own"]
        .iter()
        .map(|layer| {
            let handed = if carried { *layer } else { "-" };
            format!("{layer}:{hook}:{handed}")
        })
        .collect()
}

fn expected(hooks: &[(&str, bool)]) -> Vec<String> {
    hooks
        .iter()
        .flat_map(|(hook, carried)| both(hook, *carried))
        .collect()
}

#[tokio::test]
async fn a_base_class_runs_first_and_each_layer_keeps_what_it_carries() -> TestResult {
    for base_first in [true, false] {
        let layers = Layers::new(base_first)?;
        let groups = table(GROUPS)?;

        // A create: each hook the base class's, then the table's own; a success hook hands
        // the row the base class's left on.
        let created = layers.create("Primary").await?;
        assert_eq!(
            layers.take(),
            expected(&[
                ("create_references", false),
                ("before_create", false),
                ("create_unique", false),
                ("create_permitted", true),
                ("create_success", true),
            ])
        );
        assert_eq!(created.get("seen"), Some(&json!("baseown")));
        let id = Uuid::parse_str(created["_id"].as_str().ok_or("no _id")?)?;

        // A read.
        let query = row(json!({"_id": id.to_string()}));
        let found = layers
            .service
            .find_with(groups, FindBy::new(query.clone(), owner()))
            .await?;
        assert_eq!(found.rows.len(), 1);
        assert_eq!(found.rows[0].get("seen"), Some(&json!("baseown")));
        assert_eq!(
            layers.take(),
            expected(&[("before_find", false), ("find_success", true)])
        );

        // An update.
        let renamed = UpdateBy::by_id(id, row(json!({"name": "Main"})), owner());
        assert_eq!(layers.service.update_by(groups, renamed).await?, 1);
        let log = layers.take();
        assert_eq!(
            log[..6],
            expected(&[
                ("update_references", false),
                ("before_update", false),
                ("update_unique", false),
            ])[..]
        );
        assert_eq!(
            log[log.len() - 4..],
            expected(&[("update_permitted", false), ("update_success", true)])[..]
        );

        // A move in the list.
        let (first, second) = (Uuid::parse_str(FIRST)?, Uuid::parse_str(SECOND)?);
        layers
            .service
            .move_in_list(groups, second, first, &owner())
            .await?;
        let moves: Vec<String> = layers
            .take()
            .into_iter()
            .filter(|entry| entry.contains("move"))
            .collect();
        assert_eq!(
            moves,
            expected(&[("before_move", false), ("move_success", false)])
        );

        // A delete, and a delete for good.
        layers
            .service
            .delete_one_by_id(groups, second, false, &owner())
            .await?;
        assert_eq!(
            layers.take(),
            expected(&[("before_delete", false), ("delete_success", true)])
        );
        layers
            .service
            .delete_one_by_id(groups, id, true, &owner())
            .await?;
        let log = layers.take();
        assert_eq!(log[..2], both("before_delete", false)[..]);
        assert!(log.ends_with(&both("hard_delete_success", true)));
        // Both delete_by and hard_delete_by remove rows outright (matching Node's DatabaseService),
        // leaving only the third row untouched.
        assert_eq!(layers.exec.all_rows(GROUPS).len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn a_refusal_stops_the_layers_after_it_and_both_hear_of_it() -> TestResult {
    let layers = Layers::new(true)?;
    let groups = table(GROUPS)?;
    let refused =
        |layer: &str, hook: &str| Some(DbError::BadData(format!("{layer} refused at {hook}")));

    // The base class refuses before anything is handed on: the table's own check does not
    // run, and both hear of the failure with nothing carried.
    layers.base.fail_at(Some("create_references"));
    assert_eq!(
        layers.create("Refused").await.err(),
        refused("base", "create_references")
    );
    assert_eq!(
        layers.take(),
        vec![
            "base:create_references:-",
            "base:create_error:-",
            "own:create_error:-"
        ]
    );

    // Once the hooks carried something, each hears of a failure with its own.
    layers.base.fail_at(Some("create_permitted"));
    assert_eq!(
        layers.create("Refused").await.err(),
        refused("base", "create_permitted")
    );
    let log = layers.take();
    assert!(log.ends_with(&[
        "base:create_permitted:base".to_string(),
        "base:create_error:base".to_string(),
        "own:create_error:own".to_string(),
    ]));
    layers.base.fail_at(Some("create_success"));
    assert_eq!(
        layers.create("Refused").await.err(),
        refused("base", "create_success")
    );
    assert!(layers.take().ends_with(&[
        "base:create_success:base".to_string(),
        "base:create_error:base".to_string(),
        "own:create_error:own".to_string(),
    ]));
    layers.base.fail_at(Some("create_unique"));
    assert_eq!(
        layers.create("Refused").await.err(),
        refused("base", "create_unique")
    );
    assert!(!layers.take().contains(&"own:create_unique:-".to_string()));
    layers.base.fail_at(None);
    layers.own.fail_at(Some("create_permitted"));
    assert_eq!(
        layers.create("Refused").await.err(),
        refused("own", "create_permitted")
    );
    assert!(layers.take().ends_with(&[
        "own:create_permitted:own".to_string(),
        "base:create_error:base".to_string(),
        "own:create_error:own".to_string(),
    ]));
    layers.own.fail_at(None);
    let created = layers.create("Kept").await?;
    let id = Uuid::parse_str(created["_id"].as_str().ok_or("no _id")?)?;
    layers.take();

    // A read the table's own hooks refuse.
    layers.own.fail_at(Some("find_success"));
    let query = row(json!({"_id": id.to_string()}));
    let found = layers
        .service
        .find_with(groups, FindBy::new(query, owner()))
        .await;
    assert_eq!(found.err(), refused("own", "find_success"));
    assert!(layers.take().ends_with(&both("find_error", false)));
    layers.own.fail_at(None);

    // Updates.
    let renamed = || UpdateBy::by_id(id, row(json!({"name": "Main"})), owner());
    for (layer, hook, handed) in [
        (&layers.base, "update_references", false),
        (&layers.base, "update_unique", true),
        (&layers.base, "update_permitted", true),
        (&layers.base, "update_success", true),
        (&layers.own, "update_success", true),
    ] {
        layer.fail_at(Some(hook));
        let updated = layers.service.update_by(groups, renamed()).await;
        assert_eq!(updated.err(), refused(layer.name, hook));
        assert!(layers.take().ends_with(&both("update_error", handed)));
        layer.fail_at(None);
    }

    // A move the base class refuses.
    let (first, second) = (Uuid::parse_str(FIRST)?, Uuid::parse_str(SECOND)?);
    layers.base.fail_at(Some("before_move"));
    let moved = layers
        .service
        .move_in_list(groups, second, first, &owner())
        .await;
    assert_eq!(moved.err(), refused("base", "before_move"));
    assert!(layers.take().ends_with(&["base:before_move:-".to_string()]));
    layers.base.fail_at(Some("move_success"));
    let moved = layers
        .service
        .move_in_list(groups, second, first, &owner())
        .await;
    assert_eq!(moved.err(), refused("base", "move_success"));
    assert!(layers
        .take()
        .ends_with(&["base:move_success:-".to_string()]));
    layers.base.fail_at(None);

    // Deletes.
    for (layer, hook, handed, (row, hard)) in [
        (&layers.base, "before_delete", false, (second, false)),
        (&layers.base, "delete_success", true, (second, false)),
        (&layers.base, "hard_delete_success", true, (first, true)),
    ] {
        layer.fail_at(Some(hook));
        let deleted = layers
            .service
            .delete_one_by_id(groups, row, hard, &owner())
            .await;
        assert_eq!(deleted.err(), refused(layer.name, hook));
        assert!(layers.take().ends_with(&both("delete_error", handed)));
        layer.fail_at(None);
    }
    Ok(())
}

#[test]
fn a_base_class_is_registered_once_on_a_table_a_model_has() -> TestResult {
    let log = Arc::new(Mutex::new(Vec::new()));
    let base = Arc::new(Layer::new("base", &log, &["statusPage"]));
    let own = Arc::new(Layer::new("own", &log, &["statusPage", "project"]));
    let mut registry = PgHookRegistry::new();
    registry.register_base(GROUPS, base.clone())?;
    assert_eq!(registry.table_names(), vec![GROUPS]);
    assert_eq!(
        registry.register_base(GROUPS, base.clone()),
        Err(HookRegistryError::AlreadyRegistered(GROUPS))
    );
    assert_eq!(
        registry.register_base("NoSuchModel", base),
        Err(HookRegistryError::UnknownTable("NoSuchModel".to_string()))
    );
    registry.register(GROUPS, own)?;
    assert_eq!(registry.len(), 1);

    // The references the table's hooks check themselves: both layers', each once.
    let hooks = registry.get(GROUPS).ok_or("no hooks")?;
    let props = owner();
    let write = ProjectReferenceWrite {
        kind: ReferenceWriteKind::Create,
        props: &props,
    };
    assert_eq!(
        hooks.relations_checked_by_service(write),
        vec!["statusPage", "project"]
    );
    assert_eq!(
        hooks.lists_checked_by_service(write),
        vec!["statusPage", "project"]
    );
    let _ = Map::<String, Value>::new();
    Ok(())
}

/// Own hook that takes over `base.on_before_create` (#14245) while letting `base` keep its
/// `on_before_update`, `relations_checked_by_service`, and `lists_checked_by_service`.
struct CreateTakeoverLayer {
    inner: Layer,
}

#[async_trait]
impl ModelHooks for CreateTakeoverLayer {
    fn takes_over_base_on_before_create(&self) -> bool {
        true
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        self.inner.on_before_create(ctx, create_by).await
    }

    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        self.inner.on_create_permitted(ctx, on_create).await
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        self.inner.on_create_success(ctx, on_create, created).await
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.inner.on_before_update(ctx, update_by).await
    }
}

#[tokio::test]
async fn own_hook_can_take_over_base_on_before_create_without_dropping_other_base_hooks(
) -> TestResult {
    let groups = table(GROUPS)?;
    let log = Arc::new(Mutex::new(Vec::new()));
    let base = Arc::new(Layer::new("base", &log, &["statusPage"]));
    let own = Arc::new(CreateTakeoverLayer {
        inner: Layer::new("own", &log, &[]),
    });
    let mut registry = PgHookRegistry::new();
    registry.register_base(GROUPS, base)?;
    registry.register(GROUPS, own)?;

    // Base `relations_checked_by_service` and `lists_checked_by_service` remain intact.
    let composed = registry.get(GROUPS).ok_or("no composed hooks")?;
    let props = owner();
    let write = ProjectReferenceWrite {
        kind: ReferenceWriteKind::Create,
        props: &props,
    };
    assert_eq!(
        composed.relations_checked_by_service(write),
        vec!["statusPage"]
    );
    assert_eq!(composed.lists_checked_by_service(write), vec!["statusPage"]);

    let executor = Arc::new(InMemoryPgExecutor::new());
    executor.seed_row(
        "StatusPage",
        row(json!({ "_id": STATUS_PAGE, "projectId": PROJECT, "name": "Status" })),
    );
    let service = PgService::new(
        executor,
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    let created = service
        .create(
            groups,
            row(json!({ "name": "Alpha", "statusPageId": STATUS_PAGE })),
            &props,
            Vec::new(),
        )
        .await?;
    let events = std::mem::take(&mut *log.lock());
    // `base:before_create` was skipped; `own:before_create` ran and kept its carry-forward!
    assert!(!events.iter().any(|e| e.starts_with("base:before_create")));
    assert!(events.contains(&"own:before_create:-".to_string()));
    assert!(events.contains(&"own:create_permitted:own".to_string()));
    assert!(events.contains(&"own:create_success:own".to_string()));

    // `base:before_update` STILL runs before `own:before_update`!
    let id = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("_id")?,
    )?;
    service
        .update_one_by_id(groups, id, row(json!({ "name": "Beta" })), None, &props)
        .await?;
    let update_events = std::mem::take(&mut *log.lock());
    let base_idx = update_events
        .iter()
        .position(|e| e == "base:before_update:-")
        .ok_or("base:before_update missing")?;
    let own_idx = update_events
        .iter()
        .position(|e| e == "own:before_update:-")
        .ok_or("own:before_update missing")?;
    assert!(base_idx < own_idx);
    Ok(())
}
