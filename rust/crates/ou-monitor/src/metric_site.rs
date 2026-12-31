//! The site that a metric is of (#22005), a network device's or a monitor's (#22009): a chart can be
//! filtered by it, or grouped into a line for each site, without a list of what stands where.

use sqlx::postgres::PgRow;
use sqlx::Row;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Stays the same when the site is renamed.
pub const SITE_ID: &str = "siteId";
pub const SITE_NAME: &str = "siteName";
/// Only of a site that has one.
pub const SITE_CODE: &str = "siteCode";

/// A site as metrics name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricSite {
    pub id: Uuid,
    pub name: String,
    pub code: Option<String>,
}

impl MetricSite {
    /// The site in the columns `siteId`, `siteName` and `siteCode` of a row, of which the last two
    /// are of a site that is not deleted. None when there is no such site.
    pub fn of_row(row: &PgRow) -> Result<Option<Self>, sqlx::Error> {
        let id: Option<Uuid> = row.try_get(SITE_ID)?;
        let name: Option<String> = row.try_get(SITE_NAME)?;
        let code: Option<String> = row.try_get(SITE_CODE)?;
        Ok(id.zip(name).map(|(id, name)| Self { id, name, code }))
    }

    /// Names the site in the attributes of a metric, unless the metric names one itself, as those
    /// that a script writes may. What the site does not have is left out.
    pub fn name_in(&self, attributes: &mut BTreeMap<String, String>) {
        let names_one = |key: &&str| attributes.contains_key(*key);
        if [SITE_ID, SITE_NAME, SITE_CODE].iter().any(names_one) {
            return;
        }
        attributes.insert(SITE_ID.to_string(), self.id.to_string());
        let code = self.code.as_deref().unwrap_or_default();
        for (key, value) in [(SITE_NAME, self.name.as_str()), (SITE_CODE, code)] {
            let value = value.trim();
            if !value.is_empty() {
                attributes.insert(key.to_string(), value.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_device_walk::{build_walk_metric_points, WalkMetricPointsInput};
    use serde_json::Value;
    use std::collections::BTreeSet;

    /// `networkDevice.poll`: a poll that writes every metric there is of a device.
    const NODE: &str = include_str!("../tests/fixtures/node_metric_list.json");

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// The name and the attributes of each metric.
    type Written = Vec<(String, BTreeMap<String, String>)>;

    fn site(name: &str, code: Option<&str>) -> MetricSite {
        MetricSite {
            id: Uuid::from_u128(7),
            name: name.to_string(),
            code: code.map(str::to_string),
        }
    }

    /// What the poll of a device at `site` writes.
    fn written(site: Option<&MetricSite>) -> TestResult<Written> {
        let node: Value = serde_json::from_str(NODE)?;
        let points = build_walk_metric_points(&WalkMetricPointsInput {
            project_id: Uuid::nil(),
            device_id: Uuid::nil(),
            device_name: "001NGFW266103",
            site,
            probe_id: Uuid::nil(),
            is_online: true,
            report: &node["networkDevice"]["poll"],
            time: "2026-10-07T10:00:00Z".parse()?,
            retention_days: 30,
        });
        let points = points.into_iter();
        Ok(points.map(|point| (point.name, point.attributes)).collect())
    }

    #[test]
    fn every_metric_of_a_device_names_its_site() -> TestResult {
        let without = written(None)?;
        let names: BTreeSet<&str> = without.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names.len(), 18, "{names:?}");

        let id = Uuid::from_u128(7).to_string();
        for (site, named) in [
            (None, vec![]),
            (
                Some(site(" Store 12 ", Some(" NY-12 "))),
                vec![
                    (SITE_ID, id.as_str()),
                    (SITE_NAME, "Store 12"),
                    (SITE_CODE, "NY-12"),
                ],
            ),
            (
                Some(site("Store 12", None)),
                vec![(SITE_ID, id.as_str()), (SITE_NAME, "Store 12")],
            ),
            // Neither an empty name nor an empty code is written.
            (Some(site(" ", Some(""))), vec![(SITE_ID, id.as_str())]),
        ] {
            let expected: Written = without
                .iter()
                .cloned()
                .map(|(name, mut attributes)| {
                    let named = named.iter();
                    attributes.extend(named.map(|(key, value)| ((*key).into(), (*value).into())));
                    (name, attributes)
                })
                .collect();
            assert_eq!(written(site.as_ref())?, expected, "{site:?}");
        }
        Ok(())
    }
}
