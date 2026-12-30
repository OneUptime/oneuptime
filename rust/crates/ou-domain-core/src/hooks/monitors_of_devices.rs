//! A monitor that OneUptime made for a network device checks that device in every step. It is
//! deleted together with the device, and it is why the device gets no second one, so nobody turns
//! it into a monitor of something else, or of nothing
//! (`DeviceMonitorTemplateUtil.assertProvenanceFits`). A device has one monitor from each template.

use super::*;
use crate::cloud_shared::{read_text, select_of};
use crate::monitor_lifecycle::{
    is_device_target_monitor_type, is_device_url_monitor_type, is_non_empty_destination,
    read_device_url_host, read_id_string, read_step_url_text, steps_of, unwrap_step_container,
};
use ou_db_pg::unique_constraints::DEVICE_HAS_MONITOR_OF_TEMPLATE_REFUSAL;

const MADE_FOR: [&str; 2] = [
    "autoProvisionedNetworkDeviceId",
    "autoProvisionedNetworkDevice",
];
const TEMPLATE: [&str; 2] = ["monitorTemplateId", "monitorTemplate"];
const STEPS: &str = "monitorSteps";

const WITHOUT_TEMPLATE: &str =
    "An auto-provisioned Network Device monitor must be linked to a monitor template.";
const OTHER_KIND: &str = "Only Network Device, Ping, IP, Port, NTP, Website, API and SSL Certificate monitors can carry auto-provisioning provenance.";
const NO_DEVICE_STEPS: &str = "Network Device monitor monitor steps are required.";
const STEP_WITHOUT_DEVICE: &str =
    "Network Device monitor contains a Network Device step without Network Device configuration.";
const OTHER_DEVICE: &str = "An auto-provisioned Network Device monitor cannot be retargeted. Delete it and create a manual monitor for a different device instead.";
const NO_URL: &str = "A Website, API or SSL Certificate monitor made for a network device must check a URL on the device's address in every step.";
const NO_ADDRESS: &str = "A Ping, IP, Port or NTP monitor made for a network device must check the device's address in every step.";

fn part_of<'a>(step: &'a Value, name: &str) -> Option<&'a Value> {
    unwrap_step_container(step)?.get(name)
}

/// Why steps do not check the device a monitor of `monitor_type` was made for, if they do not.
fn problem_of(monitor_type: &str, steps: &[Value], device: &str) -> Option<&'static str> {
    if monitor_type == "Network Device" {
        if steps.is_empty() {
            return Some(NO_DEVICE_STEPS);
        }
        let mut devices = HashSet::new();
        for step in steps {
            let polls = part_of(step, "networkDeviceMonitor").filter(|polls| polls.is_object());
            let Some(polls) = polls else {
                return Some(STEP_WITHOUT_DEVICE);
            };
            let named = polls.get("networkDeviceId").and_then(read_id_string);
            devices.extend(named.map(str::to_ascii_lowercase));
        }
        let is_the_one = devices.len() == 1 && devices.contains(&device.to_ascii_lowercase());
        return (!is_the_one).then_some(OTHER_DEVICE);
    }
    if !is_device_target_monitor_type(monitor_type) {
        return Some(OTHER_KIND);
    }
    let checks_urls = is_device_url_monitor_type(monitor_type);
    let checks_an_address = |step: &Value| {
        if checks_urls {
            let url = read_step_url_text(step);
            return url.is_some_and(|url| read_device_url_host(&url).is_some());
        }
        part_of(step, "monitorDestination").is_some_and(is_non_empty_destination)
    };
    let does = !steps.is_empty() && steps.iter().all(checks_an_address);
    (!does).then_some(if checks_urls { NO_URL } else { NO_ADDRESS })
}

/// A device has one monitor from each template: refuses to link `monitors` to `template` when a
/// device that one of them was made for has another monitor of it, and names that monitor to
/// whoever may read it (`MonitorService.assertDeviceHasNoMonitorOfTemplate`).
async fn check_devices_have_no_other(
    ctx: HookContext<'_>,
    props: &InteractionProps,
    monitors: &[PgRow],
    template: &str,
) -> Result<(), DbError> {
    let is_linked_already = |monitor: &&PgRow| {
        let linked = monitor.get(TEMPLATE[0]).and_then(relation_id::read);
        linked.is_some_and(|linked| linked.eq_ignore_ascii_case(template))
    };
    let devices: Vec<String> = monitors
        .iter()
        .filter(|monitor| !is_linked_already(monitor))
        .filter_map(|monitor| monitor.get(MADE_FOR[0]).and_then(relation_id::read))
        .collect();
    if devices.is_empty() {
        return Ok(());
    }
    let query = Map::from_iter([
        (
            MADE_FOR[0].to_string(),
            json!({ "_type": "Includes", "value": devices }),
        ),
        (TEMPLATE[0].to_string(), json!(template)),
    ]);
    // As OneUptime: the index holds for monitors that the person may not see, too.
    let root = InteractionProps::root_no_hooks();
    let id = select_of(&["_id"]);
    let others = ctx
        .service
        .find_by(ctx.table, query, Some(&id), None, 0, 1, &root, false)
        .await?;
    let Some(other) = others.rows.first() else {
        return Ok(());
    };
    let other_id = other.get("_id").and_then(relation_id::read);
    let mut name = String::new();
    if let Some(id) = other_id.and_then(|id| Uuid::parse_str(&id).ok()) {
        let select = select_of(&["name"]);
        let as_the_person = ctx
            .service
            .find_one_by_id(ctx.table, id, Some(&select), props);
        if let Ok(Some(other)) = as_the_person.await {
            name = read_text(other.get("name"));
        }
    }
    let refusal = if name.is_empty() {
        DEVICE_HAS_MONITOR_OF_TEMPLATE_REFUSAL.to_string()
    } else {
        format!("The device this monitor was made for already has a monitor linked to this template: {name}. Delete one of the two, or link this one to another template.")
    };
    Err(DbError::BadData(refusal))
}

/// Holds the monitors made for network devices to their devices.
#[derive(Debug, Clone, Copy, Default)]
pub struct MonitorsOfDevicesHooks;

#[async_trait]
impl ModelHooks for MonitorsOfDevicesHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &create_by.data;
        let title = "Auto-Provisioned Network Device";
        if let Some(device) = relation_id::read_consistent(data, &MADE_FOR, title)? {
            let template = relation_id::read_consistent(data, &TEMPLATE, "Monitor Template")?;
            let monitor_type = data.get("monitorType").and_then(Value::as_str);
            let problem = if template.is_none() {
                Some(WITHOUT_TEMPLATE)
            } else {
                let steps = steps_of(data.get(STEPS));
                problem_of(monitor_type.unwrap_or_default(), steps, device.trim())
            };
            if let Some(problem) = problem {
                return Err(DbError::BadData(problem.to_string()));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let template =
            relation_id::read_consistent(&update_by.data, &TEMPLATE, "Monitor Template")?;
        let writes_steps = update_by.data.contains_key(STEPS);
        if !writes_steps && template.is_none() {
            return Ok(OnUpdate::new(update_by));
        }
        let select = select_of(&["_id", "monitorType", MADE_FOR[0], TEMPLATE[0]]);
        let monitors = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        if writes_steps {
            let steps = steps_of(update_by.data.get(STEPS));
            for monitor in &monitors {
                let monitor_type = monitor.get("monitorType").and_then(Value::as_str);
                let device = monitor.get(MADE_FOR[0]).and_then(relation_id::read);
                let problem = device.and_then(|device| {
                    problem_of(monitor_type.unwrap_or_default(), steps, device.trim())
                });
                if let Some(problem) = problem {
                    return Err(DbError::BadData(problem.to_string()));
                }
            }
        }
        if let Some(template) = template {
            check_devices_have_no_other(ctx, &update_by.props, &monitors, &template).await?;
        }
        Ok(OnUpdate::new(update_by))
    }
}
