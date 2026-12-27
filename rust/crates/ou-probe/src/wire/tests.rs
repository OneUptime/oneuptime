use super::*;
use chrono::TimeZone;
use percent_encoding::percent_decode_str;
use serde_json::json;

/// Decodes a URI-encoded header value identically to `ProbeKeyHeaders.read`.
fn decode_uri_component(input: &str) -> Option<String> {
    if input.is_empty() {
        return None;
    }
    // Percent-decoding never turns a non-empty input into an empty string.
    percent_decode_str(input)
        .decode_utf8()
        .ok()
        .map(std::borrow::Cow::into_owned)
}

impl DnsRecordType {
    /// Converts an IANA RRTYPE number back into a `DnsRecordType`.
    const fn from_wire_code(code: u16) -> Option<Self> {
        match code {
            1 => Some(Self::A),
            2 => Some(Self::NS),
            5 => Some(Self::CNAME),
            6 => Some(Self::SOA),
            12 => Some(Self::PTR),
            15 => Some(Self::MX),
            16 => Some(Self::TXT),
            28 => Some(Self::AAAA),
            33 => Some(Self::SRV),
            257 => Some(Self::CAA),
            _ => None,
        }
    }
}

#[test]
fn auth_body_serializes_probe_key_and_probe_id_first() -> Result<(), Box<dyn std::error::Error>> {
    let auth = ProbeAuthBody::new("my-secret-key", "probe-uuid-1", "18.7.0");
    let raw = serde_json::to_string(&auth)?;
    assert!(
        raw.starts_with(r#"{"probeKey":"my-secret-key","probeId":"probe-uuid-1","#),
        "unexpected auth key order: {raw}"
    );

    let wrapped = AuthenticatedPayload {
        auth: auth.clone(),
        payload: json!({ "limit": 50, "syntheticLimit": 4 }),
    };
    let wrapped_raw = serde_json::to_string(&wrapped)?;
    assert!(
        wrapped_raw.starts_with(r#"{"probeKey":"my-secret-key","probeId":"probe-uuid-1","#),
        "unexpected wrapped auth key order: {wrapped_raw}"
    );
    let roundtrip: ProbeAuthBody = serde_json::from_str(&raw)?;
    assert_eq!(roundtrip, auth);
    Ok(())
}

#[test]
fn probe_key_headers_url_encode_and_decode() {
    let headers = build_probe_key_headers("probe/1", "key with spaces+=/!~*'()");
    assert_eq!(headers.len(), 2);
    assert_eq!(headers[0].0, PROBE_ID_HEADER);
    assert_eq!(headers[0].1, "probe%2F1");
    assert_eq!(headers[1].0, PROBE_KEY_HEADER);
    assert_eq!(headers[1].1, "key%20with%20spaces%2B%3D%2F!~*'()");
    assert_eq!(
        decode_uri_component(&headers[1].1).as_deref(),
        Some("key with spaces+=/!~*'()")
    );
    assert_eq!(decode_uri_component(""), None);
    assert!(build_probe_key_headers("", "key").is_empty());
    assert!(build_probe_key_headers("id", "").is_empty());
}

#[test]
fn probe_monitor_response_exact_wire_format() -> Result<(), Box<dyn std::error::Error>> {
    let fixed_ts = Utc
        .with_ymd_and_hms(2026, 12, 11, 22, 30, 0)
        .single()
        .ok_or("bad date")?;
    let mut resp = ProbeMonitorResponse::new("proj-1111", "mon-2222", "step-3333", "probe-4444");
    resp.is_online = Some(true);
    resp.monitor_destination = Some(TaggedDestination::Url("https://example.com".to_string()));
    resp.monitor_destination_port = Some(TaggedPort(443));
    resp.monitored_at = fixed_ts;
    resp.ntp_response = Some(NtpMonitorResponse {
        is_online: true,
        is_synchronized: true,
        response_time_in_ms: 12.5,
        failure_cause: String::new(),
        is_timeout: Some(false),
        request_failed_details: None,
        server_address: Some("1.2.3.4".to_string()),
        port: Some(123),
        dns_lookup_in_ms: Some(1.0),
        version: Some(4),
        leap_indicator: Some(NtpLeapIndicator::NoWarning),
        stratum: Some(2),
        kiss_code: None,
        reference_id: Some("10.0.0.1".to_string()),
        poll_interval_in_seconds: Some(64.0),
        precision_in_ms: Some(0.001),
        root_delay_in_ms: Some(2.0),
        root_dispersion_in_ms: Some(3.0),
        reference_time: None,
        server_time: None,
        clock_offset_in_ms: Some(-0.5),
        round_trip_delay_in_ms: Some(11.2),
        probe_attempts: None,
        total_attempts: Some(1),
    });

    let val = serde_json::to_value(&resp)?;
    assert_eq!(
        val["projectId"],
        json!({ "_type": "ObjectID", "value": "proj-1111" })
    );
    assert_eq!(
        val["monitorId"],
        json!({ "_type": "ObjectID", "value": "mon-2222" })
    );
    assert_eq!(
        val["monitorStepId"],
        json!({ "_type": "ObjectID", "value": "step-3333" })
    );
    assert_eq!(
        val["probeId"],
        json!({ "_type": "ObjectID", "value": "probe-4444" })
    );
    assert_eq!(
        val["monitorDestination"],
        json!({ "_type": "URL", "value": "https://example.com" })
    );
    assert_eq!(
        val["monitorDestinationPort"],
        json!({ "_type": "Port", "value": 443 })
    );
    assert_eq!(val["monitoredAt"], json!("2026-12-11T22:30:00.000Z"));
    assert_eq!(val["ntpResponse"]["leapIndicator"], json!(0));

    let roundtrip: ProbeMonitorResponse = serde_json::from_value(val)?;
    assert_eq!(roundtrip.project_id.as_str(), "proj-1111");
    assert_eq!(
        roundtrip
            .monitor_destination
            .as_ref()
            .map(TaggedDestination::value),
        Some("https://example.com")
    );
    assert_eq!(roundtrip.monitor_destination_port, Some(TaggedPort(443)));
    assert_eq!(roundtrip.monitored_at, fixed_ts);
    Ok(())
}

#[test]
fn tagged_wrappers_list_data_and_enums_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
    // TaggedObjectId accepts both tagged and plain string
    let plain_id: TaggedObjectId = serde_json::from_value(json!("abc"))?;
    assert_eq!(plain_id.as_str(), "abc");
    assert!(serde_json::from_value::<TaggedObjectId>(json!(123)).is_err());

    // TaggedDestination IP & Hostname
    for dest in [
        TaggedDestination::Ip("1.1.1.1".to_string()),
        TaggedDestination::Hostname("example.com".to_string()),
    ] {
        let v = serde_json::to_value(&dest)?;
        let back: TaggedDestination = serde_json::from_value(v)?;
        assert_eq!(back, dest);
    }
    assert!(
        serde_json::from_value::<TaggedDestination>(json!({"_type": "Other", "value": "x"}))
            .is_err()
    );
    assert!(serde_json::from_value::<TaggedDestination>(json!("not-obj")).is_err());

    // TaggedPort accepts number, tagged number, tagged string
    assert_eq!(
        serde_json::from_value::<TaggedPort>(json!(80))?,
        TaggedPort(80)
    );
    assert_eq!(
        serde_json::from_value::<TaggedPort>(json!({"_type": "Port", "value": "443"}))?,
        TaggedPort(443)
    );
    assert!(serde_json::from_value::<TaggedPort>(json!("bad")).is_err());

    // ListData envelope and bare array
    let env_list: ListData<Value> = ListData::from_json_value(json!({
        "data": [{"_id": "m1"}],
        "count": 1,
        "skip": 0,
        "limit": 50
    }))?;
    assert_eq!(env_list.data.len(), 1);
    assert_eq!(env_list.count, 1);

    let arr_list: ListData<Value> = ListData::from_json_value(json!([{"_id": "m2"}]))?;
    assert_eq!(arr_list.data.len(), 1);
    assert_eq!(arr_list.limit, 1);

    // DNS record wire codes
    for ty in [
        DnsRecordType::A,
        DnsRecordType::AAAA,
        DnsRecordType::CNAME,
        DnsRecordType::MX,
        DnsRecordType::NS,
        DnsRecordType::TXT,
        DnsRecordType::SOA,
        DnsRecordType::PTR,
        DnsRecordType::SRV,
        DnsRecordType::CAA,
    ] {
        assert_eq!(DnsRecordType::from_wire_code(ty.wire_code()), Some(ty));
    }
    assert_eq!(DnsRecordType::from_wire_code(9999), None);

    // Leap indicator, ScreenSizeType, ExternalStatusPageProviderType, DateTime tagged object
    assert_eq!(
        NtpLeapIndicator::from_bits(1),
        NtpLeapIndicator::LastMinuteHas61Seconds
    );
    assert_eq!(
        NtpLeapIndicator::from_bits(2),
        NtpLeapIndicator::LastMinuteHas59Seconds
    );
    assert_eq!(
        NtpLeapIndicator::from_bits(3),
        NtpLeapIndicator::Unsynchronized
    );
    assert_eq!(ScreenSizeType::Mobile.viewport(), (360, 640));
    assert_eq!(ScreenSizeType::Tablet.viewport(), (1024, 768));
    assert_eq!(ScreenSizeType::Desktop.viewport(), (1920, 1080));
    assert_eq!(
        ExternalStatusPageProviderType::AtlassianStatuspage.as_str(),
        "Atlassian Statuspage"
    );
    assert_eq!(
        ExternalStatusPageProviderType::IncidentIo.as_str(),
        "incident.io"
    );
    assert_eq!(
        ExternalStatusPageProviderType::OneUptime.as_str(),
        "OneUptime Status Page"
    );
    assert_eq!(ExternalStatusPageProviderType::Rss.as_str(), "RSS");
    assert_eq!(ExternalStatusPageProviderType::Atom.as_str(), "Atom");
    assert_eq!(ExternalStatusPageProviderType::Auto.as_str(), "Auto");

    // Optional ISO date deserialization with tagged DateTime wrapper
    let ssl: SslMonitorResponse = serde_json::from_value(json!({
        "createdAt": { "_type": "DateTime", "value": "2026-01-01T00:00:00.000Z" },
        "expiresAt": null
    }))?;
    assert!(ssl.created_at.is_some());
    assert!(ssl.expires_at.is_none());
    let ssl_json = serde_json::to_value(&ssl)?;
    assert_eq!(ssl_json["createdAt"], json!("2026-01-01T00:00:00.000Z"));
    Ok(())
}

#[test]
fn uri_component_decoding_rejects_empty_and_non_utf8_input() {
    assert_eq!(decode_uri_component(""), None);
    assert_eq!(decode_uri_component("%FF"), None);
    assert_eq!(decode_uri_component("a%20b").as_deref(), Some("a b"));
}

#[test]
fn iso8601_codecs_reject_values_that_are_not_dates() {
    for bad in [json!("not a date"), json!(42), json!({ "value": 7 })] {
        assert!(iso8601_utc::deserialize(bad.clone()).is_err(), "{bad}");
        assert!(iso8601_utc_opt::deserialize(bad.clone()).is_err(), "{bad}");
    }
}

#[test]
fn optional_iso8601_codec_round_trips_null_and_dates() -> Result<(), Box<dyn std::error::Error>> {
    let at = Utc
        .with_ymd_and_hms(2026, 12, 11, 22, 0, 0)
        .single()
        .ok_or("date")?;
    assert_eq!(
        iso8601_utc_opt::serialize(&None, serde_json::value::Serializer)?,
        Value::Null
    );
    assert_eq!(
        iso8601_utc_opt::serialize(&Some(at), serde_json::value::Serializer)?,
        json!("2026-12-11T22:00:00.000Z")
    );
    assert_eq!(iso8601_utc_opt::deserialize(Value::Null)?, None);
    assert_eq!(
        iso8601_utc_opt::deserialize(
            json!({ "_type": "DateTime", "value": "2026-12-11T22:00:00Z" })
        )?,
        Some(at)
    );
    Ok(())
}

#[test]
fn tagged_object_id_accepts_strings_and_wire_objects_only() {
    let parse = |v: Value| serde_json::from_value::<TaggedObjectId>(v);
    assert_eq!(
        parse(json!("abc")).ok(),
        Some(TaggedObjectId("abc".to_string()))
    );
    assert_eq!(
        parse(json!({ "_type": "ObjectID", "value": "abc" })).ok(),
        Some(TaggedObjectId("abc".to_string()))
    );
    assert!(parse(json!({ "_type": "ObjectID" })).is_err());
    assert!(parse(json!(12)).is_err());
}

#[test]
fn tagged_destination_requires_a_known_type_and_a_string_value() {
    let parse = |v: Value| serde_json::from_value::<TaggedDestination>(v);
    assert_eq!(
        parse(json!({ "_type": "URL", "value": "https://a" })).ok(),
        Some(TaggedDestination::Url("https://a".to_string()))
    );
    assert_eq!(
        parse(json!({ "_type": "IP", "value": "10.0.0.1" })).ok(),
        Some(TaggedDestination::Ip("10.0.0.1".to_string()))
    );
    assert_eq!(
        parse(json!({ "_type": "Hostname", "value": "db" })).ok(),
        Some(TaggedDestination::Hostname("db".to_string()))
    );
    assert!(parse(json!("https://a")).is_err());
    assert!(parse(json!({ "_type": "URL" })).is_err());
    assert!(parse(json!({ "_type": "Email", "value": "x" })).is_err());
}

#[test]
fn tagged_port_accepts_numbers_and_numeric_strings_in_range() {
    let parse = |v: Value| serde_json::from_value::<TaggedPort>(v).ok();
    assert_eq!(parse(json!(443)), Some(TaggedPort(443)));
    assert_eq!(parse(json!(70_000)), None);
    assert_eq!(
        parse(json!({ "_type": "Port", "value": 8080 })),
        Some(TaggedPort(8080))
    );
    assert_eq!(
        parse(json!({ "_type": "Port", "value": "8443" })),
        Some(TaggedPort(8443))
    );
    assert_eq!(parse(json!({ "_type": "Port", "value": "https" })), None);
    assert_eq!(parse(json!({ "_type": "Port", "value": true })), None);
    assert_eq!(parse(json!("443")), None);
}
