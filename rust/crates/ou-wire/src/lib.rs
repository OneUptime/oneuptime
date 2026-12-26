//! OneUptime wire protocol codec (`ou-wire`):
//! - Exact `serde` codec for all 56 `ObjectType` variants (`packages/Common/Types/JSON.ts`)
//! - Prototype-pollution & unsafe-key sanitization (`JSONFunctions.ts`)
//! - HTTP error response envelopes, `ExceptionCode` status mappings, and 5xx references
//! - Pagination envelopes (`ListData`) and wire header sanitizers
//! - Whole numbers, however a body writes them ([`numbers`])
//! - The key that active hours name their type under ([`restriction_type`])
//! - The bytes of a file, held as text and sent as numbers ([`held_bytes`])
//! - The kinds of file a record takes, and whether a file holds what its type says
//!   ([`file_content`])
//! - What a filter by a record's owners, by what it is linked to, or of several groups says
//!   ([`record_filters`])
//! - Stored JSON: made so that PostgreSQL takes it, and read back however deep it nests
//!   ([`stored_json`])
//! - The order a JSON text names an object's keys in ([`written_order`])

pub mod codec;
pub mod error;
pub mod file_content;
pub mod held_bytes;
pub mod numbers;
pub mod object_type;
pub mod pagination;
pub mod record_filters;
pub mod restriction_type;
pub mod sanitize;
pub mod stored_json;
pub mod written_order;

pub use codec::{deserialize_value, parse_wire_json, serialize_value, WireError, WireValue};
pub use error::{
    build_error_response, is_empty_error_phrase, is_valid_http_status, refused_value,
    to_error_reference, with_server_error_reference, ErrorField, ExceptionCode, WireErrorResponse,
    UNEXPLAINED_SERVER_ERROR,
};
pub use held_bytes::{
    bytes_of_buffer, hold_bytes, length_of_held_bytes, read_holding_bytes, AsSent,
};
pub use numbers::{read_whole_numbers, whole_number, whole_numbers_in_json};
pub use object_type::ObjectType;
pub use pagination::{
    fields_left_out_note, format_fields_left_out, is_valid_request_id, sanitize_write_warning,
    ListData, PaginationError, PaginationQuery, DEFAULT_LIMIT, HEADER_API_KEY,
    HEADER_FIELDS_LEFT_OUT, HEADER_MULTI_TENANT, HEADER_REQUEST_ID, HEADER_TENANT_ID,
    HEADER_WRITE_WARNING, LIMIT_INFINITY, LIMIT_MAX, LIMIT_PER_PROJECT,
};
pub use record_filters::{
    read_filter_groups, LinkedToFilter, ListMatch, OwnedByFilter, OwnersMatch,
    FILTER_GROUPS_QUERY_KEY, LINKED_TO_QUERY_KEY, MAX_LINKED_TO_IDS, MAX_LINKED_TO_RELATIONS,
    MAX_OWNED_BY_IDS, OWNED_BY_QUERY_KEY,
};
pub use restriction_type::{
    restriction_type_in_answer, LEGACY_RESTRICTION_TYPE_KEY, RESTRICTION_TYPE_KEY,
    RESTRICTION_TYPE_KEYS_IN_ANSWERS,
};
pub use sanitize::{
    copy_safe_json_value, flatten_object, is_unsafe_path_segment, nest_json, UNSAFE_PATH_SEGMENTS,
};
pub use stored_json::{
    read_stored_json, read_stored_row, storable_json, storable_text, with_signed_year,
    STORED_JSON_LEVELS,
};
pub use written_order::{keys_as_written, order_as_written};

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Map, Value};

    const GOLDEN_WIRE_JSON: &str = include_str!("../fixtures/golden_wire.json");

    #[test]
    fn golden_node_fixtures_round_trip_identically() -> Result<(), Box<dyn std::error::Error>> {
        let golden: Value = serde_json::from_str(GOLDEN_WIRE_JSON)?;
        assert_eq!(golden["objectTypeCount"], 56);
        assert_eq!(ObjectType::ALL.len(), 56);

        let types_arr = golden["objectTypes"]
            .as_array()
            .ok_or("missing objectTypes")?;
        assert_eq!(types_arr.len(), 56);
        let mut dict_count = 0usize;
        for t in types_arr {
            let name = t.as_str().ok_or("type not string")?;
            let parsed = ObjectType::parse(name).ok_or(format!("missing ObjectType {name}"))?;
            assert_eq!(parsed.as_str(), name);
            if parsed.is_in_serializable_dictionary() {
                dict_count += 1;
            }
        }
        assert_eq!(dict_count, 49);
        assert_eq!(ObjectType::parse("UnknownVariant"), None);

        let variants = golden["variants"].as_object().ok_or("missing variants")?;
        for (name, entry) in variants {
            let wire = &entry["wire"];
            let expected = &entry["roundTripped"];
            let decoded = deserialize_value(wire, false)?;
            let reencoded = serialize_value(decoded);
            assert_eq!(&reencoded, expected, "golden mismatch for variant {name}");
        }

        // Prototype pollution golden parity
        let proto_in = &golden["protoDeserialize"]["input"];
        let proto_expected = &golden["protoDeserialize"]["output"];
        let proto_decoded = deserialize_value(proto_in, false)?;
        assert_eq!(&serialize_value(proto_decoded), proto_expected);

        // nestJson golden parity
        let nest_in = golden["nestJson"]["input"]
            .as_object()
            .ok_or("missing nestJson.input")?;
        let nest_expected = golden["nestJson"]["output"]
            .as_object()
            .ok_or("missing nestJson.output")?;
        assert_eq!(&nest_json(nest_in), nest_expected);

        // Collision where existing scalar is replaced by nested object
        let mut collide_map = serde_json::Map::new();
        collide_map.insert("a".to_string(), serde_json::json!(1));
        collide_map.insert("a.b".to_string(), serde_json::json!(2));
        let nested_collide = nest_json(&collide_map);
        assert_eq!(nested_collide.get("a"), Some(&serde_json::json!({"b": 2})));

        Ok(())
    }

    #[test]
    fn codec_edge_cases_and_validation_errors() -> Result<(), Box<dyn std::error::Error>> {
        // parse_wire_json success & JSON error
        let parsed = parse_wire_json(r#"{"ok":true,"arr":[1,"x",null]}"#)?;
        assert_eq!(
            serialize_value(parsed),
            json!({"ok": true, "arr": [1, "x", null]})
        );
        assert!(matches!(
            parse_wire_json("{broken"),
            Err(WireError::Json(_))
        ));

        // Untagged object with unknown _type stays plain object
        let unknown_tag = deserialize_value(&json!({"_type": "CustomThing", "v": 1}), false)?;
        assert_eq!(
            serialize_value(unknown_tag),
            json!({"_type": "CustomThing", "v": 1})
        );

        // Permission tagged string & null/missing scalar defaults
        let perm = deserialize_value(
            &json!({"_type": "Permission", "value": "ProjectOwner"}),
            false,
        )?;
        assert_eq!(
            serialize_value(perm),
            json!({"_type": "Permission", "value": "ProjectOwner"})
        );
        let null_name = deserialize_value(&json!({"_type": "Name", "value": null}), false)?;
        assert_eq!(
            serialize_value(null_name),
            json!({"_type": "Name", "value": ""})
        );

        // Port as string and out-of-range error
        let port_str = deserialize_value(&json!({"_type": "Port", "value": "8080"}), false)?;
        assert_eq!(
            serialize_value(port_str),
            json!({"_type": "Port", "value": 8080})
        );
        assert!(deserialize_value(&json!({"_type": "Port", "value": 70000}), false).is_err());
        assert!(deserialize_value(&json!({"_type": "Port", "value": true}), false).is_err());
        assert!(deserialize_value(&json!({"_type": "Port"}), false).is_err());

        // Strict string errors & non-string scalar error
        assert!(deserialize_value(&json!({"_type": "IP", "value": 123}), false).is_err());
        assert!(deserialize_value(&json!({"_type": "Name", "value": 123}), false).is_err());

        // Buffer errors
        assert!(deserialize_value(&json!({"_type": "Buffer", "value": 1}), false).is_err());
        assert!(deserialize_value(
            &json!({"_type": "Buffer", "value": {"type": "Wrong"}}),
            false
        )
        .is_err());
        assert!(deserialize_value(
            &json!({"_type": "Buffer", "value": {"type": "Buffer", "data": "nope"}}),
            false
        )
        .is_err());
        assert!(deserialize_value(
            &json!({"_type": "Buffer", "value": {"type": "Buffer", "data": [256]}}),
            false
        )
        .is_err());

        // InBetween missing bounds
        assert!(deserialize_value(&json!({"_type": "InBetween"}), false).is_err());
        assert!(deserialize_value(&json!({"_type": "InBetween", "startValue": 1}), false).is_err());

        // Wildcard single string form + invalid element
        let wc = deserialize_value(&json!({"_type": "Wildcard", "value": "svc-*"}), false)?;
        assert_eq!(
            serialize_value(wc),
            json!({"_type": "Wildcard", "value": ["svc-*"]})
        );
        assert!(deserialize_value(&json!({"_type": "Wildcard", "value": [1]}), false).is_err());
        assert!(deserialize_value(&json!({"_type": "MultiSearch", "value": "a"}), false).is_err());

        // Includes / IncludesAnyOfGroups / OwnedBy / LinkedTo / FilterGroups edge cases
        assert!(deserialize_value(&json!({"_type": "Includes", "value": "bad"}), false).is_err());
        assert!(deserialize_value(
            &json!({"_type": "IncludesAnyOfGroups", "value": "bad"}),
            false
        )
        .is_err());
        let owned_default =
            deserialize_value(&json!({"_type": "OwnedBy", "myTeams": true}), false)?;
        assert_eq!(
            serialize_value(owned_default),
            json!({"_type": "OwnedBy", "match": "AnyOf", "userIds": [], "teamIds": [], "myTeams": true})
        );
        assert!(deserialize_value(&json!({"_type": "LinkedTo"}), false).is_err());
        assert!(deserialize_value(&json!({"_type": "FilterGroups"}), false).is_err());

        Ok(())
    }

    #[test]
    fn sanitize_nest_and_flatten_cover_all_branches() {
        assert!(is_unsafe_path_segment("__proto__"));
        assert!(is_unsafe_path_segment("prototype"));
        assert!(is_unsafe_path_segment("constructor"));
        assert!(!is_unsafe_path_segment("normal"));

        // Overwriting non-object intermediate & skipping empty dot keys
        let mut flat = Map::new();
        flat.insert("...".to_string(), json!(1));
        flat.insert("a".to_string(), json!("primitive"));
        flat.insert(
            "a.b".to_string(),
            json!([1, {"__proto__": {"bad": 1}, "ok": 2}]),
        );
        let nested = nest_json(&flat);
        assert_eq!(nested["a"]["b"], json!([1, {"ok": 2}]));

        // Flatten skips unsafe object keys, preserves empty objects & primitives
        let mut nested_in = Map::new();
        nested_in.insert(
            "x".to_string(),
            json!({"y": 1, "empty": {}, "constructor": {"bad": 1}}),
        );
        nested_in.insert("top".to_string(), json!("ok"));
        let flattened = flatten_object(&nested_in);
        assert_eq!(flattened["x.y"], json!(1));
        assert_eq!(flattened["x.empty"], json!({}));
        assert_eq!(flattened["top"], json!("ok"));
        assert!(!flattened.contains_key("x.constructor"));
    }

    #[test]
    fn error_envelopes_status_codes_and_unexplained_rules() {
        assert_eq!(ExceptionCode::NotImplementedException.http_status(), 500);
        assert_eq!(ExceptionCode::GeneralException.http_status(), 500);
        assert_eq!(ExceptionCode::ApiException.http_status(), 500);
        assert_eq!(ExceptionCode::BadOperationException.http_status(), 500);
        assert_eq!(ExceptionCode::WebRequestException.http_status(), 500);
        assert_eq!(ExceptionCode::NotAuthorizedException.http_status(), 422);
        assert_eq!(ExceptionCode::TenantNotFoundException.http_status(), 405);
        assert_eq!(ExceptionCode::SsoAuthorizationException.http_status(), 406);
        assert_eq!(ExceptionCode::QueryTimeoutException.http_status(), 504);

        // isEmptyErrorPhrase cases
        assert!(is_empty_error_phrase(""));
        assert!(is_empty_error_phrase("!!!"));
        assert!(is_empty_error_phrase("Server Error"));
        assert!(is_empty_error_phrase(
            "Something went wrong. Please try again later!"
        ));
        assert!(is_empty_error_phrase("Please try again."));
        assert!(!is_empty_error_phrase("errorplease try again"));
        assert!(!is_empty_error_phrase("Monitor name is already in use."));

        // toErrorReference
        assert_eq!(
            to_error_reference("A1B2-C3D4-5678"),
            Some("a1b2c3d4".to_string())
        );
        assert_eq!(to_error_reference("short-12"), None);

        // Detailed 400 response (no reference attached on 4xx)
        let mut details = Map::new();
        details.insert("refusalCode".to_string(), json!("name_taken"));
        let bad = build_error_response(
            ExceptionCode::BadDataException,
            "Name is already taken",
            ErrorField::Message,
            Some(&details),
            Some("deadbeef-1234"),
            Some(5.0),
        );
        assert_eq!(bad.status, 400);
        assert_eq!(bad.retry_after, None);
        assert_eq!(bad.body["message"], json!("Name is already taken"));
        assert_eq!(bad.body["refusalCode"], json!("name_taken"));
        assert!(!bad.body.contains_key("reference"));

        // 503 with Retry-After and 5xx reference
        let unavail = build_error_response(
            ExceptionCode::ServiceUnavailableException,
            "Database maintenance in progress",
            ErrorField::Error,
            None,
            Some("CAFEBABE-0000"),
            Some(4.2),
        );
        assert_eq!(unavail.status, 503);
        assert_eq!(unavail.retry_after.as_deref(), Some("5"));
        assert_eq!(
            unavail.body["error"],
            json!("Database maintenance in progress")
        );
        assert_eq!(unavail.body["reference"], json!("cafebabe"));

        // Preserves existing reference without overwriting
        let mut existing = Map::new();
        existing.insert("reference".to_string(), json!("11112222"));
        with_server_error_reference(&mut existing, 500, Some("deadbeef"));
        assert_eq!(existing["reference"], json!("11112222"));
        let mut no_ref_map = Map::new();
        with_server_error_reference(&mut no_ref_map, 500, None);
        assert!(!no_ref_map.contains_key("reference"));

        // Unexplained error with and without reference
        let kind = Map::from_iter([("failureKind".to_string(), json!("Transient"))]);
        let unexp_ref = build_error_response(
            ExceptionCode::ServerException,
            "Server Error",
            ErrorField::Error,
            Some(&kind),
            Some("ABCDEF12-9999"),
            None,
        );
        assert_eq!(unexp_ref.status, 500);
        assert_eq!(unexp_ref.body["reference"], json!("abcdef12"));
        assert_eq!(unexp_ref.body["failureKind"], json!("Transient"));
        assert!(unexp_ref.body["error"]
            .as_str()
            .is_some_and(|s| s.contains("abcdef12")));

        let unexp_no_ref = build_error_response(
            ExceptionCode::BadDataException,
            "Bad Request",
            ErrorField::Message,
            None,
            None,
            None,
        );
        assert_eq!(unexp_no_ref.status, 400);
        assert!(!unexp_no_ref.body.contains_key("reference"));
        assert!(unexp_no_ref.body["message"]
            .as_str()
            .is_some_and(|s| s.contains("Try again in a moment.")));

        // Clamps <400 unexplained status (synthetic)
        assert!(is_valid_http_status(200));
        assert!(!is_valid_http_status(99));
        assert!(!is_valid_http_status(600));
    }

    #[test]
    fn pagination_and_header_helpers() -> Result<(), Box<dyn std::error::Error>> {
        let q = PaginationQuery::new(None, None)?;
        assert_eq!(q.skip, 0);
        assert_eq!(q.limit, DEFAULT_LIMIT);
        assert!(PaginationQuery::new(Some(0), Some(0)).is_err());
        assert!(PaginationQuery::new(Some(0), Some(LIMIT_MAX + 1)).is_err());

        let page = ListData::new(vec!["a", "b"], 2, 0, 10)
            .with_has_more(true)
            .with_count_capped(true);
        let v = serde_json::to_value(&page)?;
        assert_eq!(v["count"], 2);
        assert_eq!(v["hasMore"], true);
        assert_eq!(v["isCountCapped"], true);

        let uncapped = ListData::new(vec!["a"], 1, 0, 10).with_count_capped(false);
        let uv = serde_json::to_value(&uncapped)?;
        assert!(uv.get("hasMore").is_none());
        assert!(uv.get("isCountCapped").is_none());

        assert_eq!(
            format_fields_left_out(["createdAt", " ", "version", "createdAt"]),
            Some("createdAt, version".to_string())
        );
        // Only blank names: no header at all. (Same array type as above, so one
        // instantiation of the generic function covers both outcomes.)
        assert_eq!(format_fields_left_out(["  ", "", "\t", " "]), None);
        assert_eq!(fields_left_out_note(" , "), None);
        assert_eq!(
            fields_left_out_note("slug").as_deref(),
            Some("OneUptime left out slug: only OneUptime writes it, so the new record has OneUptime's value.")
        );
        assert_eq!(
            fields_left_out_note("slug, lastRollupAt,slug, order").as_deref(),
            Some("OneUptime left out slug, lastRollupAt and order: only OneUptime writes them, so the new record has OneUptime's values.")
        );

        assert_eq!(
            sanitize_write_warning("  warn\t\ninvalid\x07chars  "),
            Some("warn invalid chars".to_string())
        );
        assert_eq!(sanitize_write_warning("\r\n\t"), None);
        let long_input = "a".repeat(1200);
        assert_eq!(
            sanitize_write_warning(&long_input).map(|s| s.len()),
            Some(1000)
        );

        assert!(is_valid_request_id("a1b2c3d4-5678_90:ab.cd"));
        assert!(!is_valid_request_id("short"));
        assert!(!is_valid_request_id("zzzzzzzz-not-hex"));
        assert!(!is_valid_request_id("a1b2c3d4 bad space"));
        assert!(!is_valid_request_id(&format!(
            "a1b2c3d4{}",
            "x".repeat(121)
        )));

        Ok(())
    }

    #[test]
    fn deterministic_seeded_fuzz_never_panics() {
        // Simple deterministic xorshift64 seeded PRNG — zero panics on malformed/nested JSON.
        let mut seed: u64 = 0x5EED_C0DE_1371_0003;
        let mut next_u64 = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let samples = [
            "",
            "{",
            "[]",
            "null",
            "\"str\"",
            "12345",
            r#"{"_type":"Buffer","value":null}"#,
            r#"{"_type":"ObjectID","value":[]}"#,
            r#"{"_type":"FilterGroups","groups":[{"__proto__":{"a":1}}]}"#,
            r#"{"_type":"OwnedBy","userIds":[1,2,3]}"#,
            r#"{"_type":"InBetween","startValue":"a","endValue":"b","includesEnd":false}"#,
            r#"{"__proto__":123,"nested":{"__proto__":true,"constructor":{"x":1}}}"#,
        ];
        for s in samples {
            let _ = parse_wire_json(s);
        }

        let alphabet = b"{}[]:,\"_typevalue0123456789nulltruefalse\\ \n";
        for _ in 0..500 {
            let len = (next_u64() % 64) as usize;
            let mut buf = String::with_capacity(len);
            for _ in 0..len {
                let idx = (next_u64() as usize) % alphabet.len();
                buf.push(char::from(alphabet[idx]));
            }
            let _ = parse_wire_json(&buf);
        }
    }
}
