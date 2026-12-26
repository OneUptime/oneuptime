//! What a project's content scans look for, and how much they read (`getScanSetup` of
//! `DataSecurityRunner.ts`): the built-in detectors and the project's own, the types and values it
//! turned off, and its limits.

use chrono::{DateTime, Duration, Utc};
use ou_data_classifier::custom_data_type_detector::{
    compile_custom_data_type, custom_data_type_id, CustomDataTypeDefinition,
    CustomDataTypeValidator,
};
use ou_data_classifier::detector::DataTypeDetector;
use ou_data_classifier::field_name_hints::NameHints;
use ou_data_classifier::fingerprint::derive_fingerprint_key;
use ou_data_classifier::ner_model::ModelScanContext;
use ou_data_classifier::shadow_count::ShadowDetector;
use ou_data_classifier::{CandidateFinder, Scanner, ScannerOptions};
use ou_model_hooks::linear_pattern::linear_regexp;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use uuid::Uuid;

/// How long a content turn may run.
pub const TURN_TIME_LIMIT_IN_MINUTES: i64 = 8;
/// The most data types of its own a project's scans look for.
const MAX_CUSTOM_DATA_TYPES: i64 = 500;

/// How much one scan reads (`ContentScanLimits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanLimits {
    /// The most objects sampled in an object store scan (`maxObjectsPerScan || 2000`).
    pub max_objects: usize,
    /// The most bytes read per object (`maxBytesPerObject || 65536`).
    pub max_bytes_per_object: usize,
    /// The most bytes of a scan.
    pub max_bytes_total: u64,
    /// The most rows of one table.
    pub max_rows_per_table: usize,
    /// The most tables.
    pub max_tables: usize,
    /// When the scan must stop, whatever is left.
    pub deadline: DateTime<Utc>,
}

impl ScanLimits {
    /// The time until the scan must stop; zero once it must.
    pub(super) fn time_left(&self) -> std::time::Duration {
        (self.deadline - Utc::now()).to_std().unwrap_or_default()
    }
}

/// What a data type of the project's own is, for its findings' names and sensitivity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomDataType {
    /// Its name.
    pub name: String,
    /// Its category.
    pub category: String,
    /// Its sensitivity.
    pub sensitivity: String,
}

/// What a scan of a project's store is made with.
#[derive(Debug, Clone)]
pub struct ScanSetup {
    /// The detectors.
    pub scanner: Scanner,
    /// How much it reads.
    pub limits: ScanLimits,
    /// The project's own key for fingerprints: two projects' never compare.
    pub fingerprint_key: String,
    /// The project's own data types, by id.
    pub custom_types: HashMap<String, CustomDataType>,
    /// Whether findings keep masked samples.
    pub keeps_masked_samples: bool,
    /// The hours between two scans of a store.
    pub interval_in_hours: i64,
    /// Whether the project has free text read by the names-and-addresses model in content scans.
    pub wants_model: bool,
    /// Whether the project has free text read by the names-and-addresses model in telemetry scans
    /// (`isModelScanEnabled !== false && isTelemetryModelScanEnabled === true`).
    pub wants_telemetry_model: bool,
    /// Active names-and-addresses model context for the current scan, when enabled.
    pub model: Option<ModelScanContext>,
    /// Whether telemetry scanning is enabled for this project (`isTelemetryScanEnabled !== false`).
    pub is_telemetry_scan_enabled: bool,
    /// How many recent telemetry records each signal samples (`telemetrySampleSize || 500`).
    pub telemetry_sample_size: usize,
    /// The project's compiled custom detectors (for telemetry excerpts & prefilters).
    pub custom_detectors: Vec<DataTypeDetector>,
    /// Data types turned off by the project.
    pub disabled_data_type_ids: HashSet<String>,
    /// Normalized lowercase allowed values turned off by the project.
    pub allowed_values: HashSet<String>,
    /// Extra field name hints from the project's custom data types.
    pub extra_hints: Vec<NameHints>,
    /// Data type drafts being proven in shadow on the store being scanned (`shadowDetectors`).
    pub shadow_detectors: Vec<ShadowDetector>,
}

fn texts(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// What finds a pattern's matches, in linear time, as the pattern was checked when it was saved;
/// none for one that cannot run so.
pub fn finder_of(pattern: &str, flags: &str) -> Option<Arc<dyn CandidateFinder>> {
    let regexp = linear_regexp(pattern, flags).ok()?;
    let find = move |text: &str| -> Vec<Range<usize>> {
        regexp
            .find_all(text)
            .iter()
            .map(|found| found.byte_start..found.byte_end)
            .collect()
    };
    Some(Arc::new(find))
}

/// `getScanSetup`, of the project's settings - the defaults when it has none - and its enabled
/// data types.
pub async fn scan_setup(
    pool: &PgPool,
    project_id: Uuid,
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> Result<ScanSetup, sqlx::Error> {
    let setting = sqlx::query(
        r#"SELECT "maxObjectsPerScan", "maxBytesPerObject", "maxBytesPerScan", "maxRowsPerTable",
                  "maxTablesPerScan", "keepMaskedSamples", "contentScanIntervalInHours",
                  "allowedValues", "disabledDataTypeIds", "isModelScanEnabled",
                  "isTelemetryModelScanEnabled", "isTelemetryScanEnabled", "telemetrySampleSize"
           FROM "DataSecuritySetting" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let count = |column: &str, otherwise: i32| -> Result<i32, sqlx::Error> {
        let kept = match &setting {
            Some(row) => row.try_get::<Option<i32>, _>(column)?,
            None => None,
        };
        Ok(kept.filter(|count| *count > 0).unwrap_or(otherwise))
    };
    let is_on = |column: &str| -> Result<bool, sqlx::Error> {
        Ok(match &setting {
            Some(row) => row.try_get::<Option<bool>, _>(column)? != Some(false),
            None => true,
        })
    };
    let list = |column: &str| -> Result<Vec<String>, sqlx::Error> {
        Ok(match &setting {
            Some(row) => texts(row.try_get::<Option<Value>, _>(column)?.as_ref()),
            None => Vec::new(),
        })
    };
    let mut custom_types = HashMap::new();
    let mut options = ScannerOptions {
        disabled_data_type_ids: list("disabledDataTypeIds")?.into_iter().collect(),
        allowed_values: list("allowedValues")?
            .iter()
            .map(|value| value.trim().to_lowercase())
            .collect(),
        ..ScannerOptions::default()
    };
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "category", "sensitivity", "pattern", "ignoreCase", "keywords",
                  "requiresKeyword", "nameHints", "validator"
           FROM "DataSecurityCustomDataType"
           WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_CUSTOM_DATA_TYPES)
    .fetch_all(pool)
    .await?;
    for row in &rows {
        let data_type_id = custom_data_type_id(&row.try_get::<Uuid, _>("_id")?.to_string());
        let validator: Option<String> = row.try_get("validator")?;
        let definition = CustomDataTypeDefinition {
            data_type_id: data_type_id.clone(),
            pattern: row.try_get("pattern")?,
            ignore_case: row
                .try_get::<Option<bool>, _>("ignoreCase")?
                .unwrap_or(false),
            keywords: texts(row.try_get::<Option<Value>, _>("keywords")?.as_ref()),
            requires_keyword: row
                .try_get::<Option<bool>, _>("requiresKeyword")?
                .unwrap_or(false),
            name_hints: texts(row.try_get::<Option<Value>, _>("nameHints")?.as_ref()),
            validator: CustomDataTypeValidator::read(validator.as_deref().unwrap_or_default()),
        };
        options
            .custom_detectors
            .extend(compile_custom_data_type(&definition, finder_of));
        if !definition.name_hints.is_empty() {
            options.extra_hints.push(NameHints {
                data_type_id: data_type_id.clone(),
                hints: definition.name_hints,
            });
        }
        custom_types.insert(
            data_type_id,
            CustomDataType {
                name: row.try_get("name")?,
                category: row.try_get("category")?,
                sensitivity: row.try_get("sensitivity")?,
            },
        );
    }
    let whole = |value: i32| usize::try_from(value).unwrap_or(0);
    let custom_detectors = options.custom_detectors.clone();
    let disabled_data_type_ids = options.disabled_data_type_ids.clone();
    let allowed_values = options.allowed_values.clone();
    let extra_hints = options.extra_hints.clone();
    let wants_model = is_on("isModelScanEnabled")?;
    let wants_telemetry_model = wants_model
        && match &setting {
            Some(row) => {
                row.try_get::<Option<bool>, _>("isTelemetryModelScanEnabled")? == Some(true)
            }
            None => false,
        };
    Ok(ScanSetup {
        scanner: Scanner::new(options),
        limits: ScanLimits {
            max_objects: whole(count("maxObjectsPerScan", 2_000)?),
            max_bytes_per_object: whole(count("maxBytesPerObject", 65_536)?),
            max_bytes_total: u64::try_from(count("maxBytesPerScan", 52_428_800)?).unwrap_or(0),
            max_rows_per_table: whole(count("maxRowsPerTable", 1_000)?),
            max_tables: whole(count("maxTablesPerScan", 200)?),
            deadline: now + Duration::minutes(TURN_TIME_LIMIT_IN_MINUTES),
        },
        fingerprint_key: derive_fingerprint_key(encryption_secret, &project_id.to_string()),
        custom_types,
        keeps_masked_samples: is_on("keepMaskedSamples")?,
        interval_in_hours: i64::from(count("contentScanIntervalInHours", 24)?),
        wants_model,
        wants_telemetry_model,
        model: None,
        is_telemetry_scan_enabled: is_on("isTelemetryScanEnabled")?,
        telemetry_sample_size: whole(count("telemetrySampleSize", 500)?),
        custom_detectors,
        disabled_data_type_ids,
        allowed_values,
        extra_hints,
        shadow_detectors: Vec::new(),
    })
}
