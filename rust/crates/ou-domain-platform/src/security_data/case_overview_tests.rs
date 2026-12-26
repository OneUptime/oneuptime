//! The figures of the Overview beside Node's own.
//!
//! `fixtures/node_security_overview.json` holds a project's lists, its cases and detections and
//! OneUptime AI's actions, and what Node's `getLastCalendarDays`, `computeSecurityOverviewMetrics`
//! and `computeSecurityAiOverviewMeasures` (`9d77202ce4e`) work out of them.

use super::*;

type Tested<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const NODE: &str = include_str!("fixtures/node_security_overview.json");

fn rows_of(set: &Value, name: &str) -> Vec<PgRow> {
    set[name]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .cloned()
        .collect()
}

/// A list of the project's, as the server reads it.
fn list_of(set: &Value, name: &str, flags: &[&'static str]) -> Tested<Vec<StateRow>> {
    let is = |row: &PgRow, column: &str| row.get(column) == Some(&Value::Bool(true));
    rows_of(set, name)
        .iter()
        .map(|row| {
            Ok(StateRow {
                id: row_str(row, "_id").ok_or("a row without an id")?.parse()?,
                name: row_str(row, "name").unwrap_or_default().to_string(),
                color: row_str(row, "color").map(str::to_string),
                order: row_f64(row, "order"),
                created_at: row_datetime(row, "createdAt"),
                flags: flags.iter().copied().filter(|flag| is(row, flag)).collect(),
                is_archived: is(row, "isArchived"),
                acknowledge_within_in_minutes: None,
                contain_within_in_minutes: None,
            })
        })
        .collect()
}

#[test]
fn every_figure_is_the_one_node_works_out() -> Tested {
    let node: Value = serde_json::from_str(NODE)?;
    let sets = node["sets"].as_array().ok_or("no sets")?;
    assert_eq!(sets.len(), 3);
    for set in sets {
        let name = &set["name"];
        let moment = |of: &str| set.as_object().and_then(|set| row_datetime(set, of));
        let now = moment("now").ok_or("no moment")?;
        let tz = resolve_overview_timezone(Some(set));
        let (case_days, cases_since) = build_calendar_window(now, OVERVIEW_CASE_WINDOW_DAYS, tz);
        let (detection_days, detections_since) =
            build_calendar_window(now, OVERVIEW_DETECTION_WINDOW_DAYS, tz);
        assert_eq!(Some(cases_since), moment("caseWindowStart"), "{name}");
        assert_eq!(
            Some(detections_since),
            moment("detectionWindowStart"),
            "{name}"
        );

        let values = CaseValues {
            priorities: list_of(set, "priorities", &PRIORITY_FLAGS)?,
            statuses: list_of(set, "statuses", &STATUS_FLAGS)?,
        };
        let open = texts(values.open_status_ids());
        let cases = rows_of(set, "cases");
        let open_cases: Vec<PgRow> = cases
            .iter()
            .filter(|row| row_str(row, "securityCaseStatusId").is_some_and(|id| open.contains(id)))
            .cloned()
            .collect();
        let cases_in_window: Vec<PgRow> = cases
            .into_iter()
            .filter(|row| row_datetime(row, "createdAt").is_some_and(|at| at >= cases_since))
            .collect();

        let figures = overview_metrics(&OverviewRows {
            values: &values,
            open_cases: &open_cases,
            cases_in_window: &cases_in_window,
            detections: &rows_of(set, "detections"),
            case_days: &case_days,
            detection_days: &detection_days,
            tz,
        });
        let mut expected = set["figures"].as_object().cloned().ok_or("no figures")?;
        for bars in ["casesOpenedPerDay", "detectionsPerDay"] {
            expected.insert(bars.to_string(), set[bars].clone());
        }
        for (figure, value) in &expected {
            assert_eq!(&figures[figure], value, "{figure} of {name}");
        }
        assert_eq!(figures.as_object().map(Map::len), Some(expected.len()));

        assert_eq!(
            compute_ai_measures(&cases_in_window, &rows_of(set, "aiActions"), now),
            set["aiMeasures"],
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn a_priority_says_whether_it_is_archived() {
    let critical = StateRow {
        name: "Critical".to_string(),
        color: Some("#dc2626".to_string()),
        ..StateRow::at(1.0, &[CRITICAL_PRIORITY])
    };
    let urgent = StateRow {
        name: "Urgent".to_string(),
        is_archived: true,
        ..StateRow::at(2.0, &[])
    };
    let listed = listed_values(&[urgent.clone(), critical.clone()], &PRIORITY_FLAGS);
    let expected = json!([
        {
            "_id": critical.id.to_string(),
            "name": "Critical",
            "color": "#dc2626",
            "order": 1,
            "isArchived": false,
            "isCriticalPriority": true,
            "isHighPriority": false,
            "isMediumPriority": false,
            "isLowPriority": false,
            "isInformationalPriority": false,
        },
        {
            "_id": urgent.id.to_string(),
            "name": "Urgent",
            "color": "",
            "order": 2,
            "isArchived": true,
            "isCriticalPriority": false,
            "isHighPriority": false,
            "isMediumPriority": false,
            "isLowPriority": false,
            "isInformationalPriority": false,
        },
    ]);
    assert_eq!(Value::Array(listed), expected);
}
