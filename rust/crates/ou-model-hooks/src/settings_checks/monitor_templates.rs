//! How often the monitors made from a template are checked (`MonitorTemplateService`): in the
//! form a monitor's own interval is saved in.

use super::SettingsChecks;
use crate::resource_defaults::monitor_lifecycle_helpers::validate_and_normalize_monitoring_interval;
use ou_db_pg::{DbError, PgRow};

pub(super) const CHECKS: &[SettingsChecks] =
    &[SettingsChecks::of("MonitorTemplate", settle_interval)];

const INTERVAL: &str = "monitoringInterval";

fn settle_interval(template: &mut PgRow) -> Result<(), DbError> {
    if let Some(written) = template.get(INTERVAL) {
        let interval = validate_and_normalize_monitoring_interval(Some(written))?;
        template.insert(INTERVAL.to_string(), interval);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::saved;
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn a_template_checks_as_often_as_a_monitor_can() {
        let interval =
            |written: Value| saved(CHECKS, "MonitorTemplate", json!({ INTERVAL: written }));
        assert_eq!(
            interval(json!(" */5 * * * * ")),
            Ok(json!({ INTERVAL: "*/5 * * * *" }))
        );
        assert_eq!(interval(Value::Null), Ok(json!({ INTERVAL: null })));
        assert_eq!(
            interval(json!(" padded ")).err().as_deref(),
            Some("Invalid Monitoring Interval \"padded\". Expected a cron expression - use \"*/5 * * * *\" for every 5 minutes.")
        );
        let untouched = json!({ "templateName": "Shop" });
        assert_eq!(
            saved(CHECKS, "MonitorTemplate", untouched.clone()),
            Ok(untouched)
        );
    }
}
