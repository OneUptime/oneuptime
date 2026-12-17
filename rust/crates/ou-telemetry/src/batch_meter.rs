//! Counts a batch at the rows it stored (Node's
//! `TelemetryIngestionBudgetBatchMeter`).
//!
//! The gate counts a batch as it arrives: fast, and without decoding it. Its
//! rows may come to many times that, as every row repeats its resource's
//! attributes, or to less, as drop filters and team or label budgets leave
//! rows out. Once they are stored, the meter settles the count to them, by
//! the measure usage is billed by ([`crate::billable`]), and counts each
//! resource's share against its team's and labels' budgets and into its
//! usage ([`crate::ingest_attribution`]).
//!
//! Most projects have no budget and publish no usage: their rows are not
//! measured at all.

use crate::auth::{BatchCount, BudgetCharge, BudgetSignal, IngestionBudgetGate};
use crate::billable::{billable_row_bytes, is_billing_excluded_entity_type};
use crate::ingest_attribution::{usage_resource_name, AdmittedResource, BatchAttribution};
use crate::service_resolution::ResolvedPrimaryEntity;
use serde::Serialize;
use std::fmt;

/// What the rows of a batch count, as they are written.
pub struct BatchMeter<'a> {
    gate: &'a dyn IngestionBudgetGate,
    charge: Option<BudgetCharge>,
    attribution: Option<BatchAttribution>,
    stored_bytes: u64,
}

impl fmt::Debug for BatchMeter<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BatchMeter")
            .field("charge", &self.charge)
            .field("attribution", &self.attribution)
            .field("stored_bytes", &self.stored_bytes)
            .finish_non_exhaustive()
    }
}

/// A resource whose records are stored: what its rows are counted on.
#[derive(Debug, Clone, Copy)]
pub struct MeteredResource {
    admitted: Option<AdmittedResource>,
    is_billable: bool,
}

impl<'a> BatchMeter<'a> {
    /// The meter of a batch of `project_id`'s `signal`, counted at `counted`
    /// as it arrived.
    pub async fn for_batch(
        gate: &'a dyn IngestionBudgetGate,
        project_id: &str,
        signal: BudgetSignal,
        counted: &BatchCount,
    ) -> BatchMeter<'a> {
        Self {
            gate,
            charge: counted.charge.clone(),
            attribution: gate.attribute(project_id, signal, counted).await,
            stored_bytes: 0,
        }
    }

    /// Offers the `records` the resource a block of an export is filed under
    /// sent ([`BatchMeter::admit`]).
    pub fn admit_resource(
        &mut self,
        resolved: &ResolvedPrimaryEntity,
        records: usize,
    ) -> Option<MeteredResource> {
        let entity = &resolved.entity;
        // Named only where it is counted: most batches are not attributed.
        let name = if self.attribution.is_some() {
            usage_resource_name(resolved)
        } else {
            String::new()
        };
        self.admit(&entity.id, entity.entity_type, &name, records)
    }

    /// Offers the `records` a resource sent: what to count its rows on, or
    /// none when they are dropped, as a budget of its team or label is used up.
    pub fn admit(
        &mut self,
        id: &str,
        kind: &str,
        name: &str,
        records: usize,
    ) -> Option<MeteredResource> {
        let admitted = match self.attribution.as_mut() {
            None => None,
            Some(attribution) => Some(attribution.admit_resource(
                id,
                kind,
                name,
                u64::try_from(records).unwrap_or(u64::MAX),
            )?),
        };
        Some(MeteredResource {
            admitted,
            is_billable: !is_billing_excluded_entity_type(Some(kind)),
        })
    }

    /// Counts a row of `resource` that is to be stored; `metric_name` is a
    /// metric's.
    pub fn record_row<T: Serialize + ?Sized>(
        &mut self,
        resource: MeteredResource,
        metric_name: Option<&str>,
        row: &T,
    ) {
        if !resource.is_billable || (self.charge.is_none() && self.attribution.is_none()) {
            return;
        }
        let bytes = billable_row_bytes(metric_name, None, row);
        self.stored_bytes = self.stored_bytes.saturating_add(bytes);
        if let (Some(attribution), Some(admitted)) = (self.attribution.as_mut(), resource.admitted)
        {
            attribution.record_stored_bytes(admitted, bytes);
        }
    }

    /// Counts the batch, once its rows are stored. One that could not be
    /// counts nothing: its sender is told to send it again.
    pub async fn settle(self, is_stored: bool) {
        if let Some(charge) = &self.charge {
            let stored_bytes = if is_stored { self.stored_bytes } else { 0 };
            self.gate.settle_charge(charge, stored_bytes).await;
        }
        if let (true, Some(attribution)) = (is_stored, &self.attribution) {
            self.gate.settle_attribution(attribution).await;
        }
    }
}
