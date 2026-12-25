//! What making a status page will do, beside what the Dashboard's own code plans for the same
//! cloud: `tests/fixtures/status_page_plans.json` is written by
//! `packages/Common/Tests/Types/OpenStack/RustOpenStackStatusPagesGuard.test.ts`, which fails
//! when that code plans something else.

use crate::common::TestResult;
use ou_openstack::status_page_plan::{project_page_plan, status_page_plan};
use serde_json::{from_value, json, Value};

fn cases(of: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let mut plans: Value =
        serde_json::from_str(include_str!("../fixtures/status_page_plans.json"))?;
    let cases: Vec<Value> = from_value(plans[of].take())?;
    assert!(!cases.is_empty(), "no {of}");
    Ok(cases)
}

#[test]
fn a_clouds_page_is_planned_as_the_dashboard_plans_it() -> TestResult {
    for case in cases("statusPages")? {
        let regions: Vec<_> = from_value(case["regions"].clone())?;
        let existing: Vec<_> = from_value(case["existingMonitors"].clone())?;
        let plan = status_page_plan(
            case["cloudName"].as_str().unwrap_or_default(),
            &regions,
            &existing,
            |template_id| case["templateNames"][template_id].as_str(),
        );
        assert_eq!(json!(plan), case["plan"], "{case}");
    }
    Ok(())
}

#[test]
fn a_projects_page_is_planned_as_the_dashboard_plans_it() -> TestResult {
    for case in cases("projectPages")? {
        let holdings: Vec<_> = from_value(case["holdings"].clone())?;
        let plan = project_page_plan(
            case["projectName"].as_str(),
            case["projectId"].as_str().unwrap_or_default(),
            &holdings,
        );
        assert_eq!(json!(plan), case["plan"], "{case}");
    }
    Ok(())
}
