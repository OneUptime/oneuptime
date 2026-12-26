//! What an investigation of an incident or an alert is told that this crate cannot read itself:
//! which security cases name what it affects, what is wrong on its OpenStack cloud, what was
//! changed in the clouds of its resources just before, and what is next to the table or the
//! pipeline that a data alert is about. Their readers are `ou-domain-platform`'s and
//! `ou-domain-core`'s, which this crate does not depend on, so the server installs them as it
//! starts, in every role.
//!
//! What they answer is told to everyone who may see the record: it holds nothing that one of them
//! may not see.

use std::fmt::Debug;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::ReadAudience;
use serde::Deserialize;
use serde_json::{Map, Value};
use uuid::Uuid;

static FACTS: OnceLock<Arc<dyn InvestigationFacts>> = OnceLock::new();

/// Installs the server's readers (once, at boot): `false` when some already were.
pub fn install_investigation_facts(facts: Arc<dyn InvestigationFacts>) -> bool {
    FACTS.set(facts).is_ok()
}

/// The server's readers, when it installed them.
pub fn installed_investigation_facts() -> Option<Arc<dyn InvestigationFacts>> {
    FACTS.get().cloned()
}

/// Reads what an investigation is told of a record's surroundings.
#[async_trait]
pub trait InvestigationFacts: Debug + Send + Sync {
    /// The open security cases that name a host or a cluster which the incident `incident_id`
    /// affects, at most three, without those that declared it.
    async fn security_cases_naming(
        &self,
        incident_id: Uuid,
        audience: &ReadAudience,
    ) -> Result<Vec<NamingSecurityCase>, String>;

    /// What the record's part of an OpenStack cloud takes with it, what is wrong on the cloud, and
    /// where what the record is linked to runs in one. A part that cannot be read is left out.
    async fn openstack(&self, record: InvestigatedRecord<'_>) -> OpenStackFacts;

    /// Reads what was changed in the clouds of a record's resources and stores it with the other
    /// changes, as the regular reads of their accounts may not have come to it yet: whether all of
    /// it is stored now. What stops it is logged.
    async fn read_cloud_changes(&self, clouds: InvestigatedClouds<'_>) -> bool;

    /// The section about the data of the alert `alert_id`: the runs of the pipelines that write
    /// its table, what else writes it, and what it is built from. Empty for an alert that is about
    /// no data. A part that cannot be read is left out.
    async fn data_alert(&self, alert_id: Uuid, audience: &ReadAudience) -> Result<String, String>;
}

/// The cloud resources that an investigated incident or alert is linked to.
#[derive(Debug, Clone, Copy)]
pub struct InvestigatedClouds<'a> {
    /// Its project.
    pub project_id: Uuid,
    /// The incident or the alert.
    pub record_id: Uuid,
    /// The cloud resources.
    pub cloud_resource_ids: &'a [Uuid],
    /// The start of the time whose changes the investigation looks at.
    pub since: DateTime<Utc>,
    /// Its end.
    pub until: DateTime<Utc>,
}

/// An incident or an alert that is investigated, as far as its surroundings are read by it.
#[derive(Debug, Clone, Copy)]
pub struct InvestigatedRecord<'a> {
    /// Everyone who may see it.
    pub audience: &'a ReadAudience,
    /// The infrastructure and the services it is linked to.
    pub resources: &'a [InvestigatedResource],
    /// Which series of its monitors it is about.
    pub series_labels: Option<&'a Map<String, Value>>,
    /// The steps of its monitors.
    pub monitor_steps: &'a [Value],
}

/// A resource that an investigated record is linked to.
#[derive(Debug, Clone)]
pub struct InvestigatedResource {
    /// Its model: `Host`.
    pub model: &'static str,
    /// Its id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// What the investigation calls it: `Host "web-1"`.
    pub described: String,
}

/// An open security case that names something an incident affects.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NamingSecurityCase {
    /// Its id.
    pub id: String,
    /// Its number as people write it; empty when it has none.
    pub number: String,
    /// Its title.
    pub title: String,
    /// The name of its priority.
    pub priority_name: Option<String>,
    /// The name of its status.
    pub status_name: Option<String>,
    /// What it names.
    pub resources: Vec<NamedResource>,
}

/// A host or a cluster that a security case names.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct NamedResource {
    /// Its model: `Host`.
    pub kind: String,
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
}

/// What an investigation is told of OpenStack.
#[derive(Debug, Clone, Default)]
pub struct OpenStackFacts {
    /// Whole lines, the first of them empty; no text for a record that has nothing to do with a
    /// cloud.
    pub text: String,
    /// The part of the cloud that the record is about, by the id that the cloud's own events name
    /// it with.
    pub part_id: Option<String>,
}
