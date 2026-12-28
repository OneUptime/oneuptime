//! A data check or freshness read on a MongoDB collection: one aggregation pipeline (Node's
//! `Common/Server/Utils/DataObservability/MongoDbChecks.ts` at `9d77202ce4e`).
//!
//! MongoDB has no SQL, so each check is an aggregation pipeline that ends in one document -
//! `{ value }`, or `{ segment, value }` per segment - so only numbers leave the database, never a
//! document. The statement a check plans is the pipeline serialized as JSON alongside the
//! database and collection it runs on, matching the envelope parsed by
//! [`crate::data_observability::engines::mongodb::read_mongo_check_statement`].
//!
//! A document store holds whatever its writers wrote, so a value that is not the type a check
//! reads converts to `null` (`$convert`'s `onError`) rather than failing the check.

use crate::data_observability::check_rules::check_mongo_pipeline;
use crate::data_observability::check_sql::{DataCheckStatement, DataCheckTarget};
use crate::data_observability::js::js_trim;
use ou_database_agent::check_types::{
    is_sampleable_check_type, AVERAGE, CUSTOM_SQL, DISTINCT_COUNT, DUPLICATE_PERCENT, FAILING_ROWS,
    FORMAT_MISMATCH_PERCENT, INVALID_PERCENT, MAXIMUM, MAX_ACCEPTED_VALUES, MAX_SEGMENTS_PER_CHECK,
    MINIMUM, NULL_PERCENT, ORPHAN_COUNT, ROW_COUNT, SUM,
};
use ou_database_agent::js::{utf16_len, utf16_prefix};
use serde_json::{json, Map, Value};

const MAX_FIELD_NAME_LENGTH: usize = 240;
const MAX_PATTERN_LENGTH: usize = 500;

/// A field or collection name as a MongoDB pipeline names it: never an operator, never empty,
/// never containing NUL (`mongoField`).
pub fn mongo_field(name: Option<&str>) -> Result<String, String> {
    let field = js_trim(name.unwrap_or_default());
    if field.is_empty()
        || field.starts_with('$')
        || utf16_len(field) > MAX_FIELD_NAME_LENGTH
        || field.contains('\0')
    {
        return Err(format!(
            "\"{}\" is not a field a check can read.",
            utf16_prefix(field, 50)
        ));
    }
    Ok(field.to_string())
}

/// A share of the counted documents, as a percent: `null` when none were counted.
fn percent_of(part: &str, total: &str) -> Value {
    json!({
        "$cond": [
            { "$eq": [format!("${total}"), 0] },
            Value::Null,
            { "$multiply": [100, { "$divide": [format!("${part}"), format!("${total}")] }] }
        ]
    })
}

/// A field as text, or `null` where it has none (`$toString` would fail the whole check).
fn as_text(field_ref: &str) -> Value {
    json!({
        "$convert": {
            "input": field_ref,
            "to": "string",
            "onError": Value::Null,
            "onNull": Value::Null
        }
    })
}

/// A field as a double, or `null` where it is not a number.
fn as_double(field_ref: &str) -> Value {
    json!({
        "$convert": {
            "input": field_ref,
            "to": "double",
            "onError": Value::Null,
            "onNull": Value::Null
        }
    })
}

/// The `$group` `_id` key: `null` for the whole collection, or `"$<segment>"` per segment.
fn group_key(segment: Option<&str>) -> Value {
    match segment {
        Some(segment) => Value::String(format!("${segment}")),
        None => Value::Null,
    }
}

/// `$match: { <field>: { $ne: null } }`.
fn present_stage(field: &str) -> Value {
    let mut filter = Map::new();
    filter.insert(field.to_string(), json!({ "$ne": Value::Null }));
    json!({ "$match": Value::Object(filter) })
}

/// The pipeline's last stages: the value, and per segment its 100 largest.
fn finish(segment: Option<&str>, value: Value) -> Vec<Value> {
    if segment.is_some() {
        vec![
            json!({ "$project": { "_id": 0, "segment": "$_id", "value": value, "size": "$size" } }),
            json!({ "$sort": { "size": -1 } }),
            json!({ "$limit": MAX_SEGMENTS_PER_CHECK }),
            json!({ "$project": { "size": 0 } }),
        ]
    } else {
        vec![json!({ "$project": { "_id": 0, "value": value } })]
    }
}

fn non_empty(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|v| !v.is_empty())
}

fn build_field_pipeline(
    target: &DataCheckTarget,
    segment: Option<&str>,
) -> Result<Vec<Value>, String> {
    let field = mongo_field(target.column_name.as_deref())?;
    let field_ref = format!("${field}");
    let present = present_stage(&field);
    let mut stages = Vec::new();

    match target.check_type.as_str() {
        NULL_PERCENT => {
            stages.push(json!({
                "$group": {
                    "_id": group_key(segment),
                    "size": { "$sum": 1 },
                    "missing": {
                        "$sum": {
                            "$cond": [
                                { "$eq": [{ "$ifNull": [&field_ref, Value::Null] }, Value::Null] },
                                1,
                                0
                            ]
                        }
                    }
                }
            }));
            stages.extend(finish(segment, percent_of("missing", "size")));
        }
        DISTINCT_COUNT => {
            stages.push(present);
            stages.push(json!({
                "$group": {
                    "_id": { "segment": group_key(segment), "value": &field_ref }
                }
            }));
            stages.push(json!({
                "$group": {
                    "_id": "$_id.segment",
                    "value": { "$sum": 1 },
                    "size": { "$sum": 1 }
                }
            }));
            stages.extend(finish(segment, json!("$value")));
        }
        DUPLICATE_PERCENT => {
            stages.push(present);
            stages.push(json!({
                "$group": {
                    "_id": { "segment": group_key(segment), "value": &field_ref },
                    "n": { "$sum": 1 }
                }
            }));
            stages.push(json!({
                "$group": {
                    "_id": "$_id.segment",
                    "distinct": { "$sum": 1 },
                    "size": { "$sum": "$n" }
                }
            }));
            stages.push(json!({
                "$set": { "repeated": { "$subtract": ["$size", "$distinct"] } }
            }));
            stages.extend(finish(segment, percent_of("repeated", "size")));
        }
        MINIMUM | MAXIMUM | AVERAGE | SUM => {
            let operator = match target.check_type.as_str() {
                MINIMUM => "$min",
                MAXIMUM => "$max",
                AVERAGE => "$avg",
                _ => "$sum",
            };
            let mut value_agg = Map::new();
            value_agg.insert(operator.to_string(), as_double(&field_ref));
            stages.push(json!({
                "$group": {
                    "_id": group_key(segment),
                    "value": Value::Object(value_agg),
                    "size": { "$sum": 1 }
                }
            }));
            stages.extend(finish(segment, json!("$value")));
        }
        INVALID_PERCENT => {
            let values: Vec<String> = target
                .accepted_values
                .iter()
                .flatten()
                .take(MAX_ACCEPTED_VALUES)
                .cloned()
                .collect();
            if values.is_empty() {
                return Err(
                    "An Invalid Percent check needs at least one accepted value.".to_string(),
                );
            }
            stages.push(present);
            stages.push(json!({
                "$group": {
                    "_id": group_key(segment),
                    "size": { "$sum": 1 },
                    "invalid": {
                        "$sum": { "$cond": [{ "$in": [as_text(&field_ref), values] }, 0, 1] }
                    }
                }
            }));
            stages.extend(finish(segment, percent_of("invalid", "size")));
        }
        FORMAT_MISMATCH_PERCENT => {
            let pattern = utf16_prefix(
                target.pattern.as_deref().unwrap_or_default(),
                MAX_PATTERN_LENGTH,
            );
            if pattern.is_empty() {
                return Err("A Format Mismatch Percent check needs a pattern.".to_string());
            }
            stages.push(present);
            stages.push(json!({
                "$group": {
                    "_id": group_key(segment),
                    "size": { "$sum": 1 },
                    "mismatched": {
                        "$sum": {
                            "$cond": [
                                { "$regexMatch": { "input": as_text(&field_ref), "regex": pattern } },
                                0,
                                1
                            ]
                        }
                    }
                }
            }));
            stages.extend(finish(segment, percent_of("mismatched", "size")));
        }
        ORPHAN_COUNT => {
            let (Some(ref_table), Some(ref_col)) = (
                non_empty(&target.reference_table_name),
                non_empty(&target.reference_column_name),
            ) else {
                return Err(
                    "An Orphan Count check needs the collection and field it refers to."
                        .to_string(),
                );
            };
            stages.push(present);
            stages.push(json!({
                "$lookup": {
                    "from": mongo_field(Some(ref_table))?,
                    "localField": &field,
                    "foreignField": mongo_field(Some(ref_col))?,
                    "as": "oneuptime_referenced"
                }
            }));
            stages.push(json!({ "$match": { "oneuptime_referenced": { "$size": 0 } } }));
            stages.push(json!({
                "$group": {
                    "_id": group_key(segment),
                    "value": { "$sum": 1 },
                    "size": { "$sum": 1 }
                }
            }));
            stages.extend(finish(segment, json!("$value")));
        }
        other => {
            return Err(format!("{other} is not a check on one field."));
        }
    }

    Ok(stages)
}

/// Builds one MongoDB check statement serialized as the JSON envelope expected by
/// [`crate::data_observability::engines::mongodb::read_mongo_check_statement`]
/// (`buildMongoCheckStatement`).
pub fn build_mongo_check_statement(target: &DataCheckTarget) -> Result<DataCheckStatement, String> {
    let segment = match non_empty(&target.segment_column) {
        Some(column) => Some(mongo_field(Some(column))?),
        None => None,
    };
    let collection = mongo_field(Some(&target.table_name))?;
    let mut is_segmented = segment.is_some();
    let empty_value: Option<i64> = matches!(
        target.check_type.as_str(),
        ROW_COUNT | DISTINCT_COUNT | ORPHAN_COUNT | FAILING_ROWS
    )
    .then_some(0);

    let mut pipeline = if target.check_type == FAILING_ROWS {
        is_segmented = false;
        let mut stages = check_mongo_pipeline(target.custom_sql.as_deref().unwrap_or_default())?;
        stages.push(json!({ "$count": "value" }));
        stages
    } else if target.check_type == CUSTOM_SQL {
        let mut stages = check_mongo_pipeline(target.custom_sql.as_deref().unwrap_or_default())?;
        stages.push(json!({ "$limit": MAX_SEGMENTS_PER_CHECK }));
        stages
    } else if target.check_type == ROW_COUNT {
        let mut stages = vec![json!({
            "$group": {
                "_id": group_key(segment.as_deref()),
                "value": { "$sum": 1 },
                "size": { "$sum": 1 }
            }
        })];
        stages.extend(finish(segment.as_deref(), json!("$value")));
        stages
    } else {
        build_field_pipeline(target, segment.as_deref())?
    };

    // A share of the documents, each kept by chance: MongoDB still reads them all, and is spared
    // the work on the rest.
    if let Some(percent) = target
        .sample_percent
        .filter(|p| p.is_finite() && *p > 0.0 && *p < 100.0)
    {
        if is_sampleable_check_type(&target.check_type) {
            let mut sampled = Vec::with_capacity(pipeline.len() + 1);
            sampled.push(json!({
                "$match": {
                    "$expr": { "$lt": [{ "$rand": {} }, percent / 100.0] }
                }
            }));
            sampled.extend(pipeline);
            pipeline = sampled;
        }
    }

    let payload = json!({
        "database": target.schema_name,
        "collection": collection,
        "pipeline": pipeline,
        "isSegmented": is_segmented,
        "emptyValue": empty_value,
    });
    let sql = serde_json::to_string(&payload)
        .map_err(|e| format!("Could not serialize MongoDB check statement: {e}"))?;

    Ok(DataCheckStatement {
        sql,
        params: Vec::new(),
        is_segmented,
    })
}

/// Builds the MongoDB freshness aggregation pipeline that reads the newest value of a field
/// (`buildMongoLatestStatement`).
pub fn build_mongo_latest_statement(
    schema_name: &str,
    table_name: &str,
    column_name: &str,
) -> Result<String, String> {
    let collection = mongo_field(Some(table_name))?;
    let column = mongo_field(Some(column_name))?;
    let payload = json!({
        "database": schema_name,
        "collection": collection,
        "pipeline": [
            {
                "$group": {
                    "_id": Value::Null,
                    "value": { "$max": format!("${column}") }
                }
            }
        ],
        "isSegmented": false,
        "emptyValue": Value::Null,
    });
    serde_json::to_string(&payload)
        .map_err(|e| format!("Could not serialize MongoDB freshness statement: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::check_rules::MONGO_WRITES;
    use crate::data_observability::check_sql::{
        build_data_check_sample_statement, build_data_check_statement, build_freshness_statement,
    };
    use crate::data_observability::engines::http::EngineError;
    use crate::data_observability::engines::mongodb::read_mongo_check_statement;
    use mongodb::bson;
    use ou_data_source_reader::warehouse::contains_forbidden_mongo_probe_key;
    use ou_database_agent::check_types::{ALL_DATA_CHECK_TYPES, DBT_TEST};

    fn base_target(check_type: &str) -> DataCheckTarget {
        DataCheckTarget {
            check_type: check_type.to_string(),
            schema_name: "shop".to_string(),
            table_name: "orders".to_string(),
            column_name: Some("amount".to_string()),
            accepted_values: Some(vec!["paid".to_string(), "refunded".to_string()]),
            pattern: Some("^[a-z]+$".to_string()),
            reference_schema_name: Some("shop".to_string()),
            reference_table_name: Some("customers".to_string()),
            reference_column_name: Some("_id".to_string()),
            custom_sql: Some(r#"[{"$match":{"status":"failed"}}]"#.to_string()),
            sample_percent: None,
            ..DataCheckTarget::default()
        }
    }

    #[test]
    fn mongo_field_rejects_empty_operator_nul_and_overlong_names() {
        assert_eq!(
            mongo_field(Some("  user.email  ")),
            Ok("user.email".to_string())
        );
        for bad in [
            None,
            Some(""),
            Some("   "),
            Some("$expr"),
            Some(" $out"),
            Some("bad\0name"),
        ] {
            assert!(mongo_field(bad).is_err(), "expected error for {bad:?}");
        }
        let long_name = "a".repeat(241);
        let err = mongo_field(Some(&long_name));
        assert!(err.is_err());
        if let Err(msg) = err {
            assert!(msg.contains(&"a".repeat(50)));
        }
    }

    #[test]
    fn every_check_type_builds_and_round_trips_through_mongo_reader_and_bson() -> Result<(), String>
    {
        for check_type in ALL_DATA_CHECK_TYPES {
            if check_type == DBT_TEST {
                continue;
            }
            for segment in [None, Some("region".to_string())] {
                for sample_percent in [None, Some(25.0)] {
                    let mut target = base_target(check_type);
                    target.segment_column = segment.clone();
                    target.sample_percent = sample_percent;

                    let stmt = build_data_check_statement("mongodb", &target)?;
                    assert!(stmt.params.is_empty());

                    let parsed = read_mongo_check_statement(&stmt.sql)
                        .map_err(|e| format!("{check_type}: {}", e.message))?;
                    assert_eq!(parsed.database, "shop");
                    assert_eq!(parsed.collection, "orders");
                    assert_eq!(parsed.is_segmented, stmt.is_segmented);

                    if check_type == FAILING_ROWS {
                        assert!(!parsed.is_segmented);
                    } else {
                        assert_eq!(parsed.is_segmented, segment.is_some());
                    }

                    let expected_empty = matches!(
                        check_type,
                        ROW_COUNT | DISTINCT_COUNT | ORPHAN_COUNT | FAILING_ROWS
                    )
                    .then_some(0.0);
                    assert_eq!(parsed.empty_value, expected_empty, "{check_type}");

                    let should_sample =
                        sample_percent.is_some() && is_sampleable_check_type(check_type);
                    let first_is_rand = parsed
                        .pipeline
                        .first()
                        .and_then(|s| s.get("$match"))
                        .and_then(|m| m.get("$expr"))
                        .and_then(|e| e.get("$lt"))
                        .is_some();
                    assert_eq!(
                        first_is_rand, should_sample,
                        "{check_type} sample={sample_percent:?}"
                    );

                    // Every stage must serialize cleanly to a BSON document for mongodb::Collection::aggregate.
                    for stage in &parsed.pipeline {
                        let doc = bson::serialize_to_document(stage)
                            .map_err(|e| format!("{check_type} BSON error: {e}"))?;
                        assert!(!doc.is_empty());
                    }
                }
            }
        }
        // Failing-row samples are always None for MongoDB.
        assert_eq!(
            build_data_check_sample_statement("mongodb", &base_target(INVALID_PERCENT))?,
            None
        );
        Ok(())
    }

    #[test]
    fn exact_pipeline_shapes_match_node_mongodb_checks() -> Result<(), String> {
        // RowCount unsegmented & segmented.
        let rc = build_data_check_statement("mongodb", &base_target(ROW_COUNT))?;
        let parsed = read_mongo_check_statement(&rc.sql).map_err(EngineError::into_message)?;
        assert_eq!(
            parsed.pipeline,
            vec![
                json!({ "$group": { "_id": null, "value": { "$sum": 1 }, "size": { "$sum": 1 } } }),
                json!({ "$project": { "_id": 0, "value": "$value" } }),
            ]
        );

        let mut seg_rc = base_target(ROW_COUNT);
        seg_rc.segment_column = Some("country".to_string());
        let parsed =
            read_mongo_check_statement(&build_data_check_statement("mongodb", &seg_rc)?.sql)
                .map_err(EngineError::into_message)?;
        assert_eq!(
            parsed.pipeline,
            vec![
                json!({ "$group": { "_id": "$country", "value": { "$sum": 1 }, "size": { "$sum": 1 } } }),
                json!({ "$project": { "_id": 0, "segment": "$_id", "value": "$value", "size": "$size" } }),
                json!({ "$sort": { "size": -1 } }),
                json!({ "$limit": MAX_SEGMENTS_PER_CHECK }),
                json!({ "$project": { "size": 0 } }),
            ]
        );

        // NullPercent with samplePercent=10.
        let mut np = base_target(NULL_PERCENT);
        np.sample_percent = Some(10.0);
        let parsed = read_mongo_check_statement(&build_data_check_statement("mongodb", &np)?.sql)
            .map_err(EngineError::into_message)?;
        assert_eq!(
            parsed.pipeline[0],
            json!({ "$match": { "$expr": { "$lt": [{ "$rand": {} }, 0.1] } } })
        );
        assert_eq!(
            parsed.pipeline[1],
            json!({
                "$group": {
                    "_id": null,
                    "size": { "$sum": 1 },
                    "missing": {
                        "$sum": {
                            "$cond": [{ "$eq": [{ "$ifNull": ["$amount", null] }, null] }, 1, 0]
                        }
                    }
                }
            })
        );

        // DistinctCount, DuplicatePercent, Min/Max/Avg/Sum, InvalidPercent, FormatMismatchPercent, OrphanCount.
        let dc = read_mongo_check_statement(
            &build_data_check_statement("mongodb", &base_target(DISTINCT_COUNT))?.sql,
        )
        .map_err(EngineError::into_message)?;
        assert_eq!(
            dc.pipeline[0],
            json!({ "$match": { "amount": { "$ne": null } } })
        );
        assert_eq!(
            dc.pipeline[1],
            json!({ "$group": { "_id": { "segment": null, "value": "$amount" } } })
        );

        let dup = read_mongo_check_statement(
            &build_data_check_statement("mongodb", &base_target(DUPLICATE_PERCENT))?.sql,
        )
        .map_err(EngineError::into_message)?;
        assert_eq!(
            dup.pipeline[3],
            json!({ "$set": { "repeated": { "$subtract": ["$size", "$distinct"] } } })
        );

        for (check_type, expected_op) in [
            (MINIMUM, "$min"),
            (MAXIMUM, "$max"),
            (AVERAGE, "$avg"),
            (SUM, "$sum"),
        ] {
            let agg = read_mongo_check_statement(
                &build_data_check_statement("mongodb", &base_target(check_type))?.sql,
            )
            .map_err(EngineError::into_message)?;
            let value_expr = agg.pipeline[0]
                .get("$group")
                .and_then(|g| g.get("value"))
                .and_then(Value::as_object);
            assert!(
                value_expr.is_some_and(|m| m.contains_key(expected_op)),
                "{check_type} missing {expected_op}"
            );
        }

        let inv = read_mongo_check_statement(
            &build_data_check_statement("mongodb", &base_target(INVALID_PERCENT))?.sql,
        )
        .map_err(EngineError::into_message)?;
        assert_eq!(
            inv.pipeline[1]["$group"]["invalid"]["$sum"]["$cond"][0]["$in"][1],
            json!(["paid", "refunded"])
        );

        let fmt = read_mongo_check_statement(
            &build_data_check_statement("mongodb", &base_target(FORMAT_MISMATCH_PERCENT))?.sql,
        )
        .map_err(EngineError::into_message)?;
        assert_eq!(
            fmt.pipeline[1]["$group"]["mismatched"]["$sum"]["$cond"][0]["$regexMatch"]["regex"],
            json!("^[a-z]+$")
        );

        let orphan = read_mongo_check_statement(
            &build_data_check_statement("mongodb", &base_target(ORPHAN_COUNT))?.sql,
        )
        .map_err(EngineError::into_message)?;
        assert_eq!(
            orphan.pipeline[1],
            json!({
                "$lookup": {
                    "from": "customers",
                    "localField": "amount",
                    "foreignField": "_id",
                    "as": "oneuptime_referenced"
                }
            })
        );
        assert_eq!(
            orphan.pipeline[2],
            json!({ "$match": { "oneuptime_referenced": { "$size": 0 } } })
        );

        // FailingRows and CustomSql.
        let fr = read_mongo_check_statement(
            &build_data_check_statement("mongodb", &base_target(FAILING_ROWS))?.sql,
        )
        .map_err(EngineError::into_message)?;
        assert_eq!(
            fr.pipeline,
            vec![
                json!({ "$match": { "status": "failed" } }),
                json!({ "$count": "value" }),
            ]
        );
        let cs = read_mongo_check_statement(
            &build_data_check_statement("mongodb", &base_target(CUSTOM_SQL))?.sql,
        )
        .map_err(EngineError::into_message)?;
        assert_eq!(
            cs.pipeline,
            vec![
                json!({ "$match": { "status": "failed" } }),
                json!({ "$limit": MAX_SEGMENTS_PER_CHECK }),
            ]
        );
        Ok(())
    }

    #[test]
    fn freshness_builder_round_trips_and_validates_names() -> Result<(), String> {
        let sql = build_freshness_statement("mongodb", "shop", "orders", "updatedAt")?;
        let parsed = read_mongo_check_statement(&sql).map_err(EngineError::into_message)?;
        assert_eq!(parsed.database, "shop");
        assert_eq!(parsed.collection, "orders");
        assert!(!parsed.is_segmented);
        assert_eq!(parsed.empty_value, None);
        assert_eq!(
            parsed.pipeline,
            vec![json!({ "$group": { "_id": null, "value": { "$max": "$updatedAt" } } })]
        );
        for stage in &parsed.pipeline {
            assert!(bson::serialize_to_document(stage).is_ok());
        }
        assert!(build_freshness_statement("mongodb", "shop", "$bad", "updatedAt").is_err());
        assert!(build_freshness_statement("mongodb", "shop", "orders", "$bad").is_err());
        Ok(())
    }

    #[test]
    fn refuses_missing_inputs_unknown_type_and_forbidden_or_deeply_nested_pipelines() {
        let mut no_values = base_target(INVALID_PERCENT);
        no_values.accepted_values = Some(Vec::new());
        assert_eq!(
            build_data_check_statement("mongodb", &no_values),
            Err("An Invalid Percent check needs at least one accepted value.".to_string())
        );

        let mut no_pattern = base_target(FORMAT_MISMATCH_PERCENT);
        no_pattern.pattern = Some(String::new());
        assert_eq!(
            build_data_check_statement("mongodb", &no_pattern),
            Err("A Format Mismatch Percent check needs a pattern.".to_string())
        );

        let mut no_ref = base_target(ORPHAN_COUNT);
        no_ref.reference_table_name = None;
        assert_eq!(
            build_data_check_statement("mongodb", &no_ref),
            Err("An Orphan Count check needs the collection and field it refers to.".to_string())
        );

        let unknown = base_target("Not A Real Check");
        assert_eq!(
            build_data_check_statement("mongodb", &unknown),
            Err("Not A Real Check is not a check on one field.".to_string())
        );

        // Forbidden stages and deep nesting beyond depth 50 are refused at build time.
        for bad_pipeline in [
            r#"[{"$out":"evil"}]"#,
            r#"[{"$merge":{"into":"evil"}}]"#,
            r#"[{"$match":{"$where":"1==1"}}]"#,
            r#"[{"$project":{"x":{"$function":{"body":"function(){return 1}","args":[],"lang":"js"}}}}]"#,
            r#"[{"$group":{"_id":null,"x":{"$accumulator":{"init":"function(){}","accumulate":"function(){}","accumulateArgs":[],"merge":"function(){}","lang":"js"}}}}]"#,
        ] {
            let mut target = base_target(CUSTOM_SQL);
            target.custom_sql = Some(bad_pipeline.to_string());
            assert_eq!(
                build_data_check_statement("mongodb", &target),
                Err(MONGO_WRITES.to_string()),
                "{bad_pipeline}"
            );
        }

        let mut nested = json!({ "$out": "evil" });
        for _ in 0..52 {
            nested = json!({ "a": nested });
        }
        let mut deep_target = base_target(FAILING_ROWS);
        deep_target.custom_sql = Some(json!([{ "$match": nested }]).to_string());
        assert_eq!(
            build_data_check_statement("mongodb", &deep_target),
            Err(MONGO_WRITES.to_string())
        );
    }

    #[test]
    fn every_built_in_mongo_check_passes_probe_pipeline_guard() -> Result<(), String> {
        for check_type in ALL_DATA_CHECK_TYPES {
            if check_type == DBT_TEST {
                continue;
            }
            for segment in [None, Some("region".to_string())] {
                for sample_percent in [None, Some(25.0)] {
                    let mut target = base_target(check_type);
                    target.segment_column = segment.clone();
                    target.sample_percent = sample_percent;
                    let stmt = build_data_check_statement("mongodb", &target)?;
                    let envelope: Value =
                        serde_json::from_str(&stmt.sql).map_err(|e| e.to_string())?;
                    let pipeline = envelope
                        .get("pipeline")
                        .ok_or_else(|| format!("{check_type}: missing pipeline"))?;
                    assert!(
                        !contains_forbidden_mongo_probe_key(pipeline, 0),
                        "probe guard rejected built-in MongoDB check {check_type} (segment={segment:?}, sample={sample_percent:?}): {pipeline}"
                    );
                }
            }
        }
        let freshness = build_freshness_statement("mongodb", "shop", "orders", "updatedAt")?;
        let freshness_env: Value = serde_json::from_str(&freshness).map_err(|e| e.to_string())?;
        assert!(!contains_forbidden_mongo_probe_key(
            freshness_env
                .get("pipeline")
                .ok_or("missing freshness pipeline")?,
            0
        ));
        for forbidden in [
            json!([{ "$out": "evil" }]),
            json!([{ "$merge": { "into": "evil" } }]),
            json!([{ "$match": { "$where": "1==1" } }]),
            json!([{ "$collStats": {} }]),
            json!([{ "$currentOp": {} }]),
        ] {
            assert!(
                contains_forbidden_mongo_probe_key(&forbidden, 0),
                "probe guard must still reject {forbidden}"
            );
        }
        Ok(())
    }
}
