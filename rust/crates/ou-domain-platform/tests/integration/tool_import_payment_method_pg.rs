//! On a server that bills its projects, a monitor that is checked is charged for as it is used: a
//! project with no way to pay hears from the preview that such monitors stay behind, and why, and
//! hears the same from the report (#19336).

use std::sync::Arc;

use async_trait::async_trait;
use ou_domain_platform::data_observability::watched_tables::PaysAsItGoes;
use ou_domain_platform::tool_import::types::{
    note, NoteCode, ToolImportAction, ToolImportNote, ToolImportOutcome,
    ToolImportResourceKind as Kind, ToolImportSnapshot, ToolImportSource,
};
use uuid::Uuid;

use crate::tool_import_status_page_pg::acme;
use crate::tool_import_world::{key, reported_item, ImportWorld, TestResult};

/// Whether a project has a way to pay, as a test says it is.
#[derive(Debug)]
struct WayToPay {
    now: Result<bool, String>,
    /// What was read a moment ago, and is still remembered.
    remembered: bool,
}

#[async_trait]
impl PaysAsItGoes for WayToPay {
    async fn can_use_pay_as_you_go(&self, _project_id: Uuid) -> Result<bool, String> {
        Ok(self.remembered)
    }

    async fn can_use_pay_as_you_go_now(&self, _project_id: Uuid) -> Result<bool, String> {
        self.now.clone()
    }
}

/// What the other tool has: a website, a job that reports in, an office whose status somebody
/// sets, and a status page that shows the three.
fn account() -> ToolImportSnapshot {
    let mut snapshot = acme(&["Shop", "Backup", "Office"]);
    snapshot.source = ToolImportSource::UptimeRobot;
    for monitor in &mut snapshot.monitors {
        match monitor.name.as_str() {
            "Shop" => {
                monitor.monitor_type = Some("Website".to_string());
                monitor.destination = Some("https://shop.example.com".to_string());
            }
            "Backup" => monitor.monitor_type = Some("Incoming Request".to_string()),
            _ => {}
        }
    }
    snapshot
}

fn monitors(names: &[&str]) -> Vec<String> {
    let keys = names.iter().map(|name| key(Kind::Monitor, name));
    keys.collect()
}

fn needs_a_payment_method() -> Option<ToolImportNote> {
    Some(note(NoteCode::MonitorNeedsPaymentMethod))
}

#[tokio::test]
async fn without_a_way_to_pay_what_is_checked_stays_behind_and_both_preview_and_report_say_why(
) -> TestResult {
    let Some(mut w) = ImportWorld::new().await? else {
        return Ok(());
    };
    w.can_have_monitors().await?;
    w.bills(Arc::new(WayToPay {
        now: Ok(false),
        remembered: false,
    }))
    .await?;

    let (run_id, plan) = w.read(&account()).await?;
    let page = key(Kind::StatusPage, "acme");
    let checked = monitors(&["Shop", "Backup"]);
    for item in &plan.items {
        if checked.contains(&item.key) {
            assert_eq!(item.action, ToolImportAction::Skip, "{}", item.key);
            assert_eq!(item.reason, needs_a_payment_method(), "{}", item.key);
        } else {
            assert_eq!(item.action, ToolImportAction::Create, "{}", item.key);
        }
        assert_eq!(item.is_selectable, !checked.contains(&item.key));
    }
    assert_eq!(plan.items.len(), 4);

    // Ticked all the same, on a page that was opened while the project could still pay.
    let mut ticked = monitors(&["Shop", "Backup", "Office"]);
    ticked.push(page);
    w.start(&run_id, &ticked).await?;
    let report = w.work(&run_id).await?;
    for name in ["Shop", "Backup"] {
        let item = reported_item(&report, Kind::Monitor, name)?;
        assert_eq!(item.outcome, ToolImportOutcome::Skipped, "{name}");
        assert_eq!(item.reason, needs_a_payment_method(), "{name}");
    }
    for (kind, name) in [(Kind::Monitor, "Office"), (Kind::StatusPage, "acme")] {
        let item = reported_item(&report, kind, name)?;
        assert_eq!(item.outcome, ToolImportOutcome::Created, "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn whoever_can_pay_and_whoever_pays_nothing_is_offered_every_monitor() -> TestResult {
    let Some(mut w) = ImportWorld::new().await? else {
        return Ok(());
    };
    w.can_have_monitors().await?;
    let mut everything = monitors(&["Shop", "Backup", "Office"]);
    everything.push(key(Kind::StatusPage, "acme"));

    // A server without billing.
    assert_eq!(w.offered_items(&account()).await?, everything);

    for (project, now, remembered) in [
        ("it pays", Ok(true), true),
        ("its payment method was added a moment ago", Ok(true), false),
        (
            "nobody can say now",
            Err("The payment provider is down.".to_string()),
            false,
        ),
    ] {
        w.bills(Arc::new(WayToPay { now, remembered })).await?;
        assert_eq!(w.offered_items(&account()).await?, everything, "{project}");
    }
    Ok(())
}
