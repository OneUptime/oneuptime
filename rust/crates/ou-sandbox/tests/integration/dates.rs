//! Dates, against Node running the same code as `VMRunner` does, in UTC.

use ou_sandbox::js::date;
use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::{json, Value};

/// Texts as people and programs write dates, and others put together at random, each with the date
/// that `new Date(text)` is in Node.js 26 at UTC; `null` for an invalid date.
const NODE_DATE_TEXTS: &str = include_str!("../fixtures/node_date_texts.json");

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

async fn returns(code: &str, expected: Value) {
    let result = run(code).await;
    assert_eq!(result.script_error, None, "{code}");
    assert_eq!(result.return_value, expected, "{code}");
}

#[tokio::test]
async fn a_date_reads_writes_and_counts_as_in_javascript() {
    returns(
        "const d = new Date(0); return [d.toISOString(), d.getTime(), JSON.stringify(d), String(d), d + 1,
         d - 1, +d, typeof d, new Date(1) > d, d < new Date(1), new Date(5) - new Date(2)];",
        json!(["1970-01-01T00:00:00.000Z", 0, "\"1970-01-01T00:00:00.000Z\"",
               "Thu Jan 01 1970 00:00:00 GMT+0000 (Coordinated Universal Time)",
               "Thu Jan 01 1970 00:00:00 GMT+0000 (Coordinated Universal Time)1", -1, 0, "object", true,
               true, 3]),
    )
    .await;
    // What a script returns goes through JSON, as VMRunner's result does.
    returns(
        "return {when: new Date(0), list: [new Date(86400000)]};",
        json!({"when": "1970-01-01T00:00:00.000Z", "list": ["1970-01-02T00:00:00.000Z"]}),
    )
    .await;
    let result = run(
        "console.log(new Date(0)); console.log('at', new Date(0)); console.log({d: new Date(0)}); return 1;",
    )
    .await;
    assert_eq!(
        result.log_messages,
        [
            "\"1970-01-01T00:00:00.000Z\"",
            "at \"1970-01-01T00:00:00.000Z\"",
            "{\"d\":\"1970-01-01T00:00:00.000Z\"}"
        ]
    );
    returns(
        "return [Date.now() > 1.7e12, typeof Date.now(), new Date().getTime() > 1.7e12,
         Math.abs(new Date().getTime() - Date.now()) < 1000, new Date(0).foo, Object.keys(new Date(0)),
         new Date(0) ? 1 : 2, !new Date(0), new Date(0) === new Date(0)];",
        json!([true, "number", true, true, null, [], 1, false, false]),
    )
    .await;
}

#[tokio::test]
async fn new_date_takes_what_javascript_takes() {
    returns(
        "return [new Date('2024-01-15').toISOString(), new Date('2024-01-15T10:20:30Z').getTime(),
         new Date('2024-01-15T10:20:30.123+02:00').toISOString(), new Date('2024-01-15T10:20:30').toISOString(),
         new Date('2024-01-15T10:20').toISOString(), new Date('Mon, 15 Jan 2024 10:00:00 GMT').toISOString(),
         new Date('2024-02').toISOString(), new Date('2024').toISOString()];",
        json!(["2024-01-15T00:00:00.000Z", 1_705_314_030_000_i64, "2024-01-15T08:20:30.123Z",
               "2024-01-15T10:20:30.000Z", "2024-01-15T10:20:00.000Z", "2024-01-15T10:00:00.000Z",
               "2024-02-01T00:00:00.000Z", "2024-01-01T00:00:00.000Z"]),
    )
    .await;
    returns(
        "return [new Date(2024, 0, 15).toISOString(), new Date(2024, 13, 1).toISOString(),
         new Date(2024, 0, 0).toISOString(), new Date(99, 0).toISOString(),
         new Date(2024, 0, 1, 25, 61, 61, 1001).toISOString(), new Date(2024, -1).toISOString(),
         new Date(2024.7, 0.9, 1.9).toISOString(), new Date(2024, NaN).getTime()];",
        json!([
            "2024-01-15T00:00:00.000Z",
            "2025-02-01T00:00:00.000Z",
            "2023-12-31T00:00:00.000Z",
            "1999-01-01T00:00:00.000Z",
            "2024-01-02T02:02:02.001Z",
            "2023-12-01T00:00:00.000Z",
            "2024-01-01T00:00:00.000Z",
            null
        ]),
    )
    .await;
    returns(
        "return [new Date('garbage').getTime(), new Date(NaN).getTime(), new Date(undefined).getTime(),
         new Date(null).getTime(), new Date(true).getTime(), new Date(1.9).getTime(), new Date(-1.9).getTime(),
         new Date(8.64e15).getTime(), new Date(8.64e15 + 1).getTime(), String(new Date(NaN)),
         JSON.stringify({d: new Date(NaN)}), JSON.stringify([new Date(0)]), new Date(new Date(7)).getTime(),
         new Date(new Date(NaN)).getTime(), new Date('2024-01-15T10:20:30.5Z').getTime(),
         new Date('2024-01-15T10:20:30.123456Z').getTime(), new Date(-62198755200000).toISOString(),
         new Date(253402300800000).toISOString()];",
        json!([null, null, null, 0, 1, 1, -1, 8_640_000_000_000_000_i64, null, "Invalid Date",
               "{\"d\":null}", "[\"1970-01-01T00:00:00.000Z\"]", 7, null, 1_705_314_030_500_i64,
               1_705_314_030_123_i64, "-000001-01-01T00:00:00.000Z", "+010000-01-01T00:00:00.000Z"]),
    )
    .await;
    returns(
        "return [String(new Date(-62198755200000)), String(new Date(253402300800000)), String(new Date(-1)),
         String(new Date(-8.64e15)), new Date(-8.64e15).toISOString(), new Date(8.64e15).toISOString(),
         String(new Date(8.64e15)), String(new Date(-62135596800000 - 86400000)),
         new Date(2024, 0, 1, 0, 0, 0, -1).toISOString(), new Date(400001, 0).getTime(),
         new Date(-271821, 3, 20).getTime(), new Date(-271821, 3, 19).getTime()];",
        json!(["Fri Jan 01 -0001 00:00:00 GMT+0000 (Coordinated Universal Time)",
               "Sat Jan 01 10000 00:00:00 GMT+0000 (Coordinated Universal Time)",
               "Wed Dec 31 1969 23:59:59 GMT+0000 (Coordinated Universal Time)",
               "Tue Apr 20 -271821 00:00:00 GMT+0000 (Coordinated Universal Time)",
               "-271821-04-20T00:00:00.000Z", "+275760-09-13T00:00:00.000Z",
               "Sat Sep 13 275760 00:00:00 GMT+0000 (Coordinated Universal Time)",
               "Sun Dec 31 0000 00:00:00 GMT+0000 (Coordinated Universal Time)", "2023-12-31T23:59:59.999Z",
               null, -8_640_000_000_000_000_i64, null]),
    )
    .await;
    let result = run("return new Date(NaN).toISOString();").await;
    assert_eq!(result.script_error.as_deref(), Some("Invalid time value"));
    let result = run("return new Date(0).foo();").await;
    assert_eq!(
        result.script_error.as_deref(),
        Some("(intermediate value).foo is not a function")
    );
}

#[tokio::test]
async fn a_text_is_the_date_it_is_in_node() -> Result<(), serde_json::Error> {
    let texts: Vec<(String, Option<String>)> = serde_json::from_str(NODE_DATE_TEXTS)?;
    for (text, node) in &texts {
        assert_eq!(&date::iso_string(date::parse(text)), node, "{text:?}");
    }
    returns(
        "return ['8-Oct-94', 'Dec 25, 2025', '10:20 1/5/2024'].map((text) => [new Date(text), Date.parse(text)]);",
        json!([
            ["1994-10-08T00:00:00.000Z", 781_574_400_000_i64],
            ["2025-12-25T00:00:00.000Z", 1_766_620_800_000_i64],
            ["2024-01-05T10:20:00.000Z", 1_704_450_000_000_i64]
        ]),
    )
    .await;
    Ok(())
}

#[tokio::test]
async fn date_strings_are_read_as_v8_reads_its_date_format() {
    for (text, time) in [
        ("2024-02-30", json!(1_709_251_200_000_i64)),
        ("2024-02-29", json!(1_709_164_800_000_i64)),
        ("2023-02-29", json!(1_677_628_800_000_i64)),
        ("2024-13-01", json!(null)),
        ("2024-01-32", json!(null)),
        ("2024-01-15T24:00:00Z", json!(1_705_363_200_000_i64)),
        ("2024-01-15T24:00:01Z", json!(null)),
        ("2024-01-15T25:00Z", json!(null)),
        ("2024-01-15T10:60Z", json!(null)),
        ("2024-01-15T10:20:60Z", json!(null)),
        ("24-01-15", json!(null)),
        ("2024-01-15T10Z", json!(null)),
        ("2024-01-15T10:20:30.Z", json!(null)),
        ("2024-01-15t10:20:30z", json!(1_705_314_030_000_i64)),
        ("2024-01-15 10:20:30", json!(1_705_314_030_000_i64)),
        ("2024-01-15T10:20:30+0200", json!(1_705_306_830_000_i64)),
        ("2024-01-15T10:20:30+02", json!(null)),
        ("+002024-01-15T00:00:00Z", json!(1_705_276_800_000_i64)),
        ("-000001-01-01T00:00:00Z", json!(-62_198_755_200_000_i64)),
        ("-000000-01-01T00:00:00Z", json!(null)),
        ("2024-00-10", json!(null)),
        ("2024-01-00", json!(null)),
        (
            "Mon, 15 Jan 2024 10:00:00 GMT",
            json!(1_705_312_800_000_i64),
        ),
        ("15 Jan 2024 10:00:00 +0100", json!(1_705_309_200_000_i64)),
        ("", json!(null)),
        ("  ", json!(null)),
        ("2024-01-15T10:20:30.123+02:00 ", json!(null)),
        ("2024-01-15T10:20:30.1234Z", json!(1_705_314_030_123_i64)),
        (
            "2024-01-15T00:00:00.000-00:00",
            json!(1_705_276_800_000_i64),
        ),
        ("2024-06-15T12:00:00+14:00", json!(1_718_402_400_000_i64)),
        ("1970-01-01T00:00:00Z", json!(0)),
        ("2024-01-15T10:20Z", json!(1_705_314_000_000_i64)),
    ] {
        returns(&format!("return new Date({text:?}).getTime();"), time).await;
    }
    // V8 lenient date formats (#14459 F6).
    for (text, expected) in [
        ("2024-1-5", json!(1_704_412_800_000_i64)),
        ("Jan 15 2024", json!(1_705_276_800_000_i64)),
        (
            "Monday, 15-Jan-24 10:00:00 GMT",
            json!(1_705_312_800_000_i64),
        ),
        ("2024-01-15 10:20:30 UTC", json!(1_705_314_030_000_i64)),
        ("2024/01/15", json!(1_705_276_800_000_i64)),
        ("01/15/2024", json!(1_705_276_800_000_i64)),
    ] {
        returns(&format!("return new Date({text:?}).getTime();"), expected).await;
    }
}
