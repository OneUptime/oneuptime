//! Making the devices and monitors of an import, through the records' service: the checks,
//! defaults and rules of every create run, and each is made by whoever the import acts as.

use super::devices::ListedDevice;
use super::lock::{AdvisoryLock, LockSpace};
use crate::device_monitors::{find_duplicate, monitors_of_device, DeviceMonitor, DeviceTemplate};
use crate::network_alert_policy_engine::MonitorPlanCheck;
use crate::network_naming::on_behalf_of;
use ou_db_pg::metadata::is_server_owned_on_create;
use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

/// The longest reason kept of a failure (`MAX_DISCOVERY_IMPORT_REASON_LENGTH`).
pub const MAX_REASON_LENGTH: usize = 500;
/// How long a device's monitors are waited for (`DEVICE_MONITOR_LOCK_ACQUIRE_TIMEOUT_MS`).
const DEVICE_LOCK_WAIT: Duration = Duration::from_secs(60);
/// `DEVICE_MONITOR_BUSY_REASON`.
const DEVICE_BUSY_REASON: &str = "Another import or auto import rule was giving this device a monitor at the same moment. Try again: the device gets one monitor, never two.";

/// A failure's message for the person, its whitespace closed up, cut short (`toText`).
pub fn reason_of(error: &str) -> String {
    let closed = error.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = if closed.is_empty() {
        "Something went wrong."
    } else {
        closed.as_str()
    };
    super::names::cut(text, MAX_REASON_LENGTH)
}

/// Whether a failure is the person's not being allowed to (`isRefusalOfThePerson`).
pub fn is_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_) | DbError::PaymentRequired(_)
    )
}

/// Who devices and monitors are made by.
#[derive(Debug, Clone)]
pub enum Actor {
    /// A person, who makes what they may make themselves.
    Person(InteractionProps),
    /// The project's rules, run by a person or on their own.
    Rules(Option<InteractionProps>),
}

impl Actor {
    /// Who their writes are by: OneUptime, for the person.
    fn writes(&self, project_id: Uuid) -> InteractionProps {
        match self {
            Self::Person(props) | Self::Rules(Some(props)) => on_behalf_of(props, project_id),
            Self::Rules(None) => InteractionProps {
                tenant_id: Some(project_id.to_string()),
                ..InteractionProps::root()
            },
        }
    }
}

/// What came of giving a device a monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MadeMonitor {
    /// It was made.
    Created(Option<Uuid>),
    /// The device has one that checks the same.
    AlreadyThere(Option<Uuid>),
}

/// Makes the devices and monitors of one project.
#[derive(Clone, Copy)]
pub struct Maker<'a> {
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// Its pool.
    pub pool: &'a PgPool,
    /// What the project's plan allows.
    pub plans: &'a MonitorPlanCheck,
    /// The project.
    pub project_id: Uuid,
}

impl std::fmt::Debug for Maker<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Maker")
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

fn database(err: sqlx::Error) -> DbError {
    DbError::Database(err.to_string())
}

fn id_of(row: &PgRow, column: &str) -> Option<Uuid> {
    Uuid::parse_str(row.get(column)?.as_str()?).ok()
}

impl Maker<'_> {
    /// Refuses a person a create they may not make themselves. What only OneUptime writes -
    /// where a name came from, what discovery read - is not theirs to be refused.
    async fn check_person(
        &self,
        table_name: &str,
        data: &PgRow,
        actor: &Actor,
        not_asked: &[&str],
    ) -> Result<(), DbError> {
        let Actor::Person(props) = actor else {
            return Ok(());
        };
        let table =
            find_table(table_name).ok_or_else(|| DbError::NotFound(table_name.to_string()))?;
        let asked: PgRow = data
            .iter()
            .filter(|(column, _)| {
                !not_asked.contains(&column.as_str())
                    && !table
                        .find_column(column)
                        .is_some_and(is_server_owned_on_create)
            })
            .map(|(column, value)| (column.clone(), value.clone()))
            .collect();
        self.service
            .check_caller_may_create(table, asked, props)
            .await
    }

    async fn create(
        &self,
        table_name: &str,
        data: PgRow,
        misc_data_props: PgRow,
        actor: &Actor,
    ) -> Result<PgRow, DbError> {
        let table =
            find_table(table_name).ok_or_else(|| DbError::NotFound(table_name.to_string()))?;
        let mut create_by = CreateBy::new(data, actor.writes(self.project_id));
        create_by.misc_data_props = misc_data_props;
        Ok(self.service.create_with(table, create_by).await?.record)
    }

    /// Makes a device.
    pub async fn device(&self, data: PgRow, actor: &Actor) -> Result<ListedDevice, DbError> {
        self.check_person("NetworkDevice", &data, actor, &[])
            .await?;
        let asked = data.clone();
        let made = self
            .create("NetworkDevice", data, PgRow::new(), actor)
            .await?;
        let text = |column: &str| {
            [&made, &asked]
                .into_iter()
                .find_map(|row| row.get(column).and_then(Value::as_str))
                .map(str::to_string)
        };
        Ok(ListedDevice {
            id: id_of(&made, "_id").ok_or_else(|| {
                DbError::Database("The device was created but its id did not come back, so its monitor could not be made. Try this host again: the device will be found, not created twice.".to_string())
            })?,
            name: text("name"),
            hostname: text("hostname"),
            monitoring_method: text("monitoringMethod"),
            probe_id: id_of(&made, "probeId").or_else(|| id_of(&asked, "probeId")),
            monitor_id: None,
            site_id: id_of(&made, "siteId"),
            is_archived: false,
        })
    }

    /// The monitor of `device` that makes one of `template` one too many.
    pub async fn duplicate(
        &self,
        device: &ListedDevice,
        template: &DeviceTemplate,
    ) -> Result<Option<DeviceMonitor>, sqlx::Error> {
        let monitors =
            monitors_of_device(self.pool, self.project_id, device.id, device.monitor_id).await?;
        Ok(find_duplicate(&template.as_monitor(), &monitors).cloned())
    }

    /// Whether `actor` may make the monitor `template` makes of `device`.
    pub async fn check_monitor(&self, data: &PgRow, actor: &Actor) -> Result<(), DbError> {
        // The template of an import's person makes it for the device: that is not asked of them.
        self.check_person("Monitor", data, actor, &["autoProvisionedNetworkDeviceId"])
            .await
    }

    /// Makes `data`, the monitor `template` makes of `device`, unless the device was given one
    /// meanwhile. One that checks the device's address is checked from `probe`.
    pub async fn monitor(
        &self,
        device: &ListedDevice,
        template: &DeviceTemplate,
        data: PgRow,
        probe: Option<Uuid>,
        actor: &Actor,
    ) -> Result<MadeMonitor, DbError> {
        if !template.checks_the_address() {
            return self.create_monitor(data, None, actor).await;
        }
        // Two templates, or two imports, may check the same at the address: one at a time.
        let lock = AdvisoryLock::wait_for(
            self.pool,
            LockSpace::DeviceMonitors,
            &device.id.to_string(),
            DEVICE_LOCK_WAIT,
        )
        .await
        .map_err(database)?
        .ok_or_else(|| DbError::BadData(DEVICE_BUSY_REASON.to_string()))?;
        let made = match self.duplicate(device, template).await {
            Ok(Some(meanwhile)) => Ok(MadeMonitor::AlreadyThere(meanwhile.id)),
            Ok(None) => self.create_monitor(data, probe, actor).await,
            Err(err) => Err(database(err)),
        };
        lock.release().await;
        made
    }

    async fn create_monitor(
        &self,
        data: PgRow,
        probe: Option<Uuid>,
        actor: &Actor,
    ) -> Result<MadeMonitor, DbError> {
        match self.plans.limit_refusal(self.pool, self.project_id).await {
            Ok(None) => {}
            Ok(Some(refusal)) => return Err(DbError::BadData(refusal)),
            Err(err) => return Err(DbError::Database(err)),
        }
        let mut misc = PgRow::new();
        if let Some(probe) = probe {
            misc.insert("probes".to_string(), json!([probe.to_string()]));
        }
        let made = self.create("Monitor", data, misc, actor).await?;
        Ok(MadeMonitor::Created(id_of(&made, "_id")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_is_one_line_and_never_empty() {
        assert_eq!(reason_of(" The name\n is  taken. "), "The name is taken.");
        assert_eq!(reason_of(" \n "), "Something went wrong.");
        assert_eq!(reason_of(&"x".repeat(900)).len(), MAX_REASON_LENGTH);
        assert!(is_refusal(&DbError::NotAuthorized("no".into())));
        assert!(is_refusal(&DbError::PaymentRequired("pay".into())));
        assert!(!is_refusal(&DbError::BadData("bad".into())));
    }

    #[tokio::test]
    async fn network_import_make_person_checks_and_debug_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let plans = MonitorPlanCheck::off();
        let pid = Uuid::new_v4();
        let maker = Maker {
            service: &service,
            pool: &pool,
            plans: &plans,
            project_id: pid,
        };
        assert!(format!("{maker:?}").contains("Maker"));
        assert!(database(sqlx::Error::RowNotFound)
            .to_string()
            .contains("no rows"));

        let unauth = InteractionProps {
            user_id: Some(Uuid::new_v4().to_string()),
            tenant_id: Some(pid.to_string()),
            ..Default::default()
        };
        let mut data = PgRow::new();
        data.insert("projectId".into(), json!(pid.to_string()));
        data.insert("name".into(), json!("sw1"));
        assert!(maker
            .check_monitor(&data, &Actor::Person(unauth))
            .await
            .is_err());

        let mut owner = InteractionProps {
            user_id: Some(Uuid::new_v4().to_string()),
            tenant_id: Some(pid.to_string()),
            ..Default::default()
        };
        owner.user_tenant_access_permission.insert(
            pid.to_string(),
            ou_db_pg::UserTenantAccessPermission {
                permissions: vec![ou_db_pg::UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        assert!(maker
            .check_monitor(&data, &Actor::Person(owner))
            .await
            .is_ok());

        let zero_plans = MonitorPlanCheck::new(true, ou_billing::SubscriptionPlans::default(), 0);
        let limited_maker = Maker {
            plans: &zero_plans,
            ..maker
        };
        assert!(limited_maker
            .create_monitor(data, None, &Actor::Rules(None))
            .await
            .is_err());
        Ok(())
    }
}
