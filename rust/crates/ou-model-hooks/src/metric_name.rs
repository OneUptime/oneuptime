//! The name a metric is stored under.
//!
//! What a program or an exporter sends is stored in lower case, whatever case it was sent in:
//! `MyShop.Orders.Failed` is stored as `myshop.orders.failed`. What OneUptime measures itself, and
//! what the script of a monitor captures (`custom.monitor.<name>`), is stored as it is named.
//!
//! A monitor keeps its metric's name as it was written, which one made by the API or by Terraform
//! may have in any case. It is read by this name, and so is its chart (`StoredMetricName.ts`).

const STORED_AS_NAMED: [&str; 2] = ["oneuptime.", "custom.monitor."];

/// The name that the rows of the metric `name` are stored under.
pub fn stored_metric_name(name: &str) -> String {
    let name = name.trim();
    if STORED_AS_NAMED.iter().any(|own| name.starts_with(own)) {
        name.to_string()
    } else {
        name.to_lowercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Dashboard's `StoredMetricName.test.ts` has these cases too.
    #[test]
    fn a_metric_is_stored_in_lower_case_unless_oneuptime_or_a_script_names_it() {
        for (written, stored) in [
            ("MyShop.Orders.Failed", "myshop.orders.failed"),
            (
                "powerstore_hardware_Drive_state",
                "powerstore_hardware_drive_state",
            ),
            ("system.cpu.utilization", "system.cpu.utilization"),
            (" MyShop.Orders ", "myshop.orders"),
            (
                "custom.monitor.checkoutLatency",
                "custom.monitor.checkoutLatency",
            ),
            ("oneuptime.incident.count", "oneuptime.incident.count"),
            ("", ""),
        ] {
            assert_eq!(stored_metric_name(written), stored, "{written}");
        }
    }
}
