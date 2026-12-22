//! The `crypto` shim, against Node's `crypto` as `VMRunner` exposes it.

use ou_sandbox::{random_int, SandboxError, SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

#[tokio::test]
async fn random_int_out_of_range_fails_with_nodes_messages() {
    for (code, message) in [
        (
            "crypto.randomInt(5, 5)",
            "The value of \"max\" is out of range. It must be greater than the value of \"min\" (5). Received 5",
        ),
        (
            "crypto.randomInt(10, 5)",
            "The value of \"max\" is out of range. It must be greater than the value of \"min\" (10). Received 5",
        ),
        (
            "crypto.randomInt(-1, -6000000000)",
            "The value of \"max\" is out of range. It must be greater than the value of \"min\" (-1). Received -6_000_000_000",
        ),
        (
            "crypto.randomInt(0, 281474976710656)",
            "The value of \"max - min\" is out of range. It must be <= 281474976710655. Received 281_474_976_710_656",
        ),
        (
            "crypto.randomInt(-1, 281474976710655)",
            "The value of \"max - min\" is out of range. It must be <= 281474976710655. Received 281_474_976_710_656",
        ),
    ] {
        let result = run(&format!("return {code};")).await;
        assert_eq!(result.script_error.as_deref(), Some(message), "{code}");
    }
    let in_range = run(
        "const values = []; for (let i = 0; i < 50; i++) { values.push(crypto.randomInt(-3, -1)); }
         return [values.every(v => v === -3 || v === -2), crypto.randomInt(0, 281474976710655) >= 0];",
    )
    .await;
    assert_eq!(in_range.script_error, None);
    assert_eq!(in_range.return_value, json!([true, true]));
}

#[test]
fn random_int_quotes_small_values_plainly() {
    assert_eq!(
        random_int(4_294_967_296, 4_294_967_296),
        Err(SandboxError::RuntimeError(
            "RangeError: The value of \"max\" is out of range. It must be greater than the value of \"min\" (4294967296). Received 4294967296".to_string()
        ))
    );
    assert_eq!(
        random_int(4_294_967_298, 4_294_967_297),
        Err(SandboxError::RuntimeError(
            "RangeError: The value of \"max\" is out of range. It must be greater than the value of \"min\" (4294967298). Received 4_294_967_297".to_string()
        ))
    );
}

/// VMRunner's shim takes one argument as the maximum, and its host reads
/// each as `parseInt(String(arg))`, refusing what is then no safe integer
/// with Node's TypeError. Every answer is VMRunner's.
#[tokio::test]
async fn random_int_reads_its_arguments_as_vmrunners_shim_does() {
    let result = run(r#"
        const tried = (f) => { try { return f(); } catch (e) { return [e.name, e.message]; } };
        return [
          crypto.randomInt('0x10', '0x11'), crypto.randomInt(' 7', '8.9'), crypto.randomInt('1e3', 2),
          crypto.randomInt(-0, 1), crypto.randomInt(1.9, 2.9), crypto.randomInt(1, undefined),
          tried(() => crypto.randomInt()),
          tried(() => crypto.randomInt('a')),
          tried(() => crypto.randomInt(5, 5)),
          tried(() => crypto.randomInt('9'.repeat(400))),
          tried(() => crypto.randomInt(0, 2 ** 53)),
          tried(() => crypto.randomInt(0, '12345678901234567890')),
          tried(() => crypto.randomInt({}, 5)),
          tried(() => crypto.randomInt(0, 2 ** 48)),
        ];"#)
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    let not_safe = |name: &str, received: &str| {
        json!([
            "TypeError",
            format!(
                "The \"{name}\" argument must be a safe integer. Received type number ({received})"
            )
        ])
    };
    assert_eq!(
        result.return_value,
        json!([
            16,
            7,
            1,
            0,
            1,
            0,
            not_safe("max", "NaN"),
            not_safe("max", "NaN"),
            [
                "RangeError",
                "The value of \"max\" is out of range. It must be greater than the value of \"min\" (5). Received 5"
            ],
            not_safe("max", "Infinity"),
            not_safe("max", "9007199254740992"),
            not_safe("max", "12345678901234567000"),
            not_safe("min", "NaN"),
            [
                "RangeError",
                "The value of \"max - min\" is out of range. It must be <= 281474976710655. Received 281_474_976_710_656"
            ]
        ])
    );
}

#[tokio::test]
async fn hashes_answer_as_vmrunners_shim_does() {
    let result = run(
        "const t = (f) => { try { return f(); } catch (e) { return 'E: ' + e.name + ': ' + e.message; } };
         const raw = crypto.createHash('sha256').update('a').digest('xyz');
         return [
             t(() => crypto.createHash('sha256').update('a').update('b').digest()),
             t(() => crypto.createHmac('sha256', 'k').update('a').update('b').digest('base64')),
             t(() => crypto.createHash('sha256').update('a').digest(undefined)),
             t(() => crypto.createHash('sha256').update('a').digest('')),
             t(() => crypto.createHash('sha256').update('a').digest('latin1').length),
             t(() => crypto.createHash('sha256').update('a').digest('binary').length),
             t(() => crypto.createHash('sha256').update('a').digest('base64url')),
             t(() => crypto.createHash('sha256').update('a').digest('utf8').length),
             t(() => crypto.createHash('sha256').update('a').digest('HEX')),
             t(() => crypto.createHash('sha256').update('a').digest('ascii').length),
             t(() => crypto.createHash('sha256').update('a').digest('ucs2').length),
             t(() => crypto.createHash('md5').update('a').digest('latin1')),
             [typeof raw, raw.length, raw[0]],
             t(() => crypto.createHash('SHA-256').update('a').digest()),
             t(() => crypto.createHash('RSA-SHA1').update('a').digest().slice(0, 8)),
             t(() => crypto.createHash('sha512WithRSAEncryption').update('a').digest().slice(0, 8)),
             t(() => crypto.createHash('ssl3-md5').update('a').digest().slice(0, 8)),
             t(() => crypto.createHash('sha_256').update('a').digest()),
             t(() => typeof crypto.createHash('xyz')),
             t(() => crypto.createHash('xyz').update(5).digest()),
             t(() => crypto.createHash('sha256').digest()),
             t(() => crypto.createHash('sha256').update().digest()),
             t(() => crypto.createHash('sha256').update(12).digest()),
             t(() => crypto.createHash('sha256').update(-0).digest()),
             t(() => crypto.createHash('sha256').update(1e21).digest()),
             t(() => crypto.createHash('sha256').update(true).digest()),
             t(() => crypto.createHash('sha256').update({ a: 1 }).digest()),
             t(() => crypto.createHash('sha256').update([1]).digest()),
             t(() => crypto.createHash('sha256').update(new Date(0)).digest()),
             t(() => crypto.createHmac('sha256', 'k').update(null).digest()),
             t(() => crypto.createHmac('sha256').update('a').digest()),
             t(() => crypto.createHmac('xyz', 5).update('a').digest()),
             t(() => crypto.createHmac('xyz', 'k').update('a').digest()),
             t(() => crypto.createHmac('md5', 'k').update('a').digest('hex')),
             t(() => crypto.createHash('md5').update('é').digest('hex')),
         ];",
    )
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    let sha256_a = "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb";
    let data_refused = "E: TypeError: The \"data\" argument must be of type string or an instance of Buffer, TypedArray, or DataView. Received";
    let key_refused = "E: TypeError: The \"key\" argument must be of type string or an instance of ArrayBuffer, Buffer, TypedArray, DataView, KeyObject, or CryptoKey. Received";
    assert_eq!(
        result.return_value,
        json!([
            // Every update is hashed, in turn: "ab" (#13960).
            "fb8e20fc2e4c3f248c60c39bd652f3c1347298bb977b8b4d5903b85055620603",
            "dHW7EZ/pt0zAr1AUpJ2AqyO9Gsgph+dpbNwkIohlRDY=",
            sha256_a,
            sha256_a,
            32,
            32,
            "ypeBEsobvcr6wjGzmiPcTaeG7_gUfE5yuYB3ha_uSLs",
            31,
            sha256_a,
            32,
            16,
            "\u{c}\u{c1}u\u{b9}\u{c0}\u{f1}\u{b6}\u{a8}1\u{c3}\u{99}\u{e2}iw&a",
            ["object", 32, 202],
            sha256_a,
            "86f7e437",
            "1f40fc92",
            "0cc175b9",
            "E: Error: Digest method not supported",
            "object",
            "E: Error: Digest method not supported",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            format!("{data_refused} undefined"),
            format!("{data_refused} type number (12)"),
            format!("{data_refused} type number (-0)"),
            format!("{data_refused} type number (1e+21)"),
            format!("{data_refused} type boolean (true)"),
            format!("{data_refused} an instance of Object"),
            format!("{data_refused} an instance of Array"),
            format!("{data_refused} an instance of Date"),
            format!("{data_refused} null"),
            format!("{key_refused} undefined"),
            format!("{key_refused} type number (5)"),
            "E: TypeError: Invalid digest: xyz",
            "ddcf3d210049e7135f61affae73731cd",
            "66ddcd97cfdeabb2f6fb8a999b4bc76f",
        ])
    );
}

#[tokio::test]
async fn random_bytes_are_hex_whatever_the_encoding_asked() {
    let result = run(
        "const t = (f) => { try { return f(); } catch (e) { return 'E: ' + e.message; } };
         return [
             t(() => crypto.randomBytes(4).toString('base64').length),
             t(() => crypto.randomBytes(4).toString().length),
             t(() => crypto.randomBytes(8).toString('utf8').length),
             t(() => typeof crypto.randomBytes(4).length),
             t(() => typeof crypto.randomBytes(2000000)),
             t(() => crypto.randomBytes('3').toString().length),
             t(() => crypto.randomBytes(2000000).toString()),
             t(() => crypto.randomBytes(-1).toString()),
             t(() => crypto.randomBytes(1.5).toString()),
             t(() => crypto.randomBytes().toString()),
             t(() => crypto.randomBytes(true).toString()),
         ];",
    )
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    let refused = "E: crypto.randomBytes size must be an integer between 0 and 1000000.";
    assert_eq!(
        result.return_value,
        json!([
            8,
            8,
            16,
            "undefined",
            "object",
            6,
            refused,
            refused,
            refused,
            refused,
            refused
        ])
    );
}

#[tokio::test]
async fn a_hash_takes_every_chunk_it_is_given_as_vmrunners_host_does() {
    // Each answer is what Node's own crypto gave for the same chunks, fed
    // in turn, as VMRunner's host now feeds them (#13960).
    let result = run(
        "const t = (f) => { try { return f(); } catch (e) { return 'E: ' + e.name + ': ' + e.message; } };
         const big = 'x'.repeat(6 * 1024 * 1024);
         const raw = crypto.createHash('sha256').update('a').digest('xyz');
         const twice = crypto.createHash('sha256').update('a');
         const first = twice.digest('hex');
         twice.update('b');
         return [
             // A pair of surrogates split across two chunks: each half alone.
             t(() => crypto.createHash('sha256').update('\\uD83D').update('\\uDE00').digest('hex')),
             t(() => crypto.createHash('sha256').update('a').update(12).update('b').digest('hex')),
             t(() => crypto.createHash('sha256').update(12).update('x'.repeat(11 * 1024 * 1024)).digest('hex')),
             t(() => crypto.createHash('sha256').update(big).update(big).digest('hex')),
             t(() => crypto.createHmac('sha256', 'k').update(big).update(big).digest('hex')),
             t(() => crypto.createHash('xyz').update(12).digest('hex')),
             t(() => crypto.createHmac('sha256', 5).update(12).digest('hex')),
             first,
             twice.digest('hex'),
             // The bytes of a digest in no encoding Node knows, as chunks.
             t(() => crypto.createHash('sha256').update(raw).update(raw).digest('hex')),
             t(() => crypto.createHmac('sha256', raw).update('a').digest('hex')),
         ];",
    )
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    let too_big = |kind: &str| {
        format!("E: Error: crypto.{kind} input exceeds maximum allowed size (10485760 characters).")
    };
    assert_eq!(
        result.return_value,
        json!([
            "52793f8dc1d85e409f8c88be99d8b31d58f676246340150f406289e04a11151e",
            "E: TypeError: The \"data\" argument must be of type string or an instance of Buffer, TypedArray, or DataView. Received type number (12)",
            // The size is checked before anything else, a refused chunk too.
            too_big("createHash"),
            too_big("createHash"),
            too_big("createHmac"),
            // Then the algorithm and the key, then a refused chunk.
            "E: Error: Digest method not supported",
            "E: TypeError: The \"key\" argument must be of type string or an instance of ArrayBuffer, Buffer, TypedArray, DataView, KeyObject, or CryptoKey. Received type number (5)",
            "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb",
            "fb8e20fc2e4c3f248c60c39bd652f3c1347298bb977b8b4d5903b85055620603",
            "251a262291b87cb3c93a6ed71865da1f2c090c3d0196661a8f4a705b65836f71",
            "46be8be6d8c269e5f0a86cbef9c3cac1e989fcbaa40139347568d11602f1cf37",
        ])
    );
}
