#!/usr/bin/env node
"use strict";

/*
 * Exports what Node's log redaction (packages/Common/Server/Utils/LogRedaction.ts)
 * makes of each text, JSON body and key, straight from its own functions, so
 * `crates/ou-log-redaction` can be held to it byte for byte:
 *
 *   - keys: isSensitiveLogKey(key, value);
 *   - strings: redactLogString(text);
 *   - bodies: what a connector client writes of an error body
 *     (redactErrorBody: JSON.stringify(redactLogValue(JSON.parse(body))), or
 *     redactLogString(body) when the body is not JSON);
 *   - random: texts and bodies built from the tokens below by a seeded
 *     generator the Rust test runs too, with a hash of what Node made of each.
 *
 * Run from the repository root, with packages/Common's dependencies installed:
 *
 *   node Scripts/RustCodegen/GenerateLogRedactionFixtures.js
 *
 * Output: rust/crates/ou-log-redaction/fixtures/node_log_redaction.json
 */

const fs = require("fs");
const path = require("path");
const tsNode = require("ts-node");

const REPO_ROOT = path.resolve(__dirname, "../..");

tsNode.register({
  transpileOnly: true,
  project: path.join(REPO_ROOT, "packages/Common/tsconfig.json"),
});

const {
  isSensitiveLogKey,
  redactLogString,
  redactLogValue,
} = require(path.join(REPO_ROOT, "packages/Common/Server/Utils/LogRedaction.ts"));

// GoogleSecOpsClient.redactErrorBody, as every connector client has it.
function redactErrorBody(body) {
  try {
    return JSON.stringify(redactLogValue(JSON.parse(body)));
  } catch {
    return redactLogString(body);
  }
}

/*
 * mulberry32, in unsigned 32-bit arithmetic: the Rust test draws the same
 * numbers from the same seed.
 */
function makeRandom(seed) {
  let state = seed >>> 0;

  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = Math.imul(state ^ (state >>> 15), state | 1) >>> 0;
    t = (((t + (Math.imul(t ^ (t >>> 7), t | 61) >>> 0)) >>> 0) ^ t) >>> 0;
    return (t ^ (t >>> 14)) >>> 0;
  };
}

// FNV-1a over the UTF-8 bytes, as eight hex digits.
function hashText(text) {
  let hash = 0x811c9dc5;

  for (const byte of Buffer.from(text, "utf8")) {
    hash ^= byte;
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }

  return hash.toString(16).padStart(8, "0");
}

const KEYS = [
  ["password"],
  ["Password"],
  ["newPassword"],
  ["client_secret"],
  ["clientSecret"],
  ["CLIENT-SECRET"],
  ["access_token"],
  ["accessToken"],
  ["slackBotAccessToken"],
  ["refresh_token"],
  ["id_token"],
  ["authorization"],
  ["Authorization"],
  ["x-api-key"],
  ["apiKey"],
  ["Cookie"],
  ["set-cookie"],
  ["credential"],
  ["passwordSalt"],
  ["twoFactorSecret"],
  ["clientDataJSON"],
  ["authenticatorData"],
  ["userHandle"],
  ["rawId"],
  ["signature"],
  ["parameters"],
  ["parameterValues"],
  ["bindParameters"],
  ["bindValues"],
  ["codeVerifier"],
  ["code_verifier"],
  ["CODE-VERIFIER"],
  ["pin"],
  ["PIN"],
  ["totp"],
  ["mfa"],
  ["challenge"],
  ["dsn"],
  ["DATABASE_DSN"],
  ["connectionString"],
  ["sslKey"],
  ["clusterKey"],
  ["x-clusterkey"],
  ["aiAgentKey"],
  ["x-agent-key"],
  ["previousRunnerKey"],
  ["ONEUPTIME_RUNNER_KEY"],
  ["registerProbeKey"],
  ["x-oneuptime-ingestion-key"],
  ["licenseKey"],
  ["email"],
  ["projectId"],
  ["userId"],
  ["client_id"],
  ["redirect_uri"],
  ["team"],
  ["statusCode"],
  ["expires_in"],
  ["scope"],
  ["name"],
  ["url"],
  ["isAuthorized"],
  ["tokenCount", 42],
  ["totalTokens", 42],
  ["inputTokens", 42],
  ["token_type", "bearer"],
  ["authorizationUrl"],
  ["SignatureVersion", "1"],
  ["signature_version", "2"],
  ["SignatureMethod", "HmacSHA256"],
  ["Signature", "EXAMPLEpH+DcEw"],
  ["X-Amz-Signature", "abc123"],
  ["ingestionKeyId"],
  ["telemetryIngestionKeyId"],
  ["code", "123456"],
  ["code", "1234.5678.abcdef0123456789"],
  ["code", 123456],
  ["code", "ECONNREFUSED"],
  ["code", "BadDataException"],
  ["code", 500],
  ["code", 999.9],
  ["code", 1000],
  ["code", -1000],
  ["code", ""],
  ["code", "A".repeat(31)],
  ["code", "A".repeat(32)],
  ["code", "a1"],
  ["code", "1a"],
  ["code", "ERR_BAD_REQUEST"],
  ["code", null],
  ["code", true],
  ["code", { nested: 1 }],
  ["code"],
  ["codes", "123456"],
  ["Codes", "ECONNREFUSED"],
  ["CODE", "123456"],
  [""],
  ["_"],
  ["--"],
  ["TOKEN"],
  ["to\u212aen"],
  ["\u0130sAuthorized"],
  ["p\u00e4ssword"],
  ["passw\u00f6rd"],
  ["my token"],
  ["__proto__"],
  ["toJSON"],
];

const STRINGS = [
  "",
  "nothing to see here",
  "Authorization: Bearer abc.def-123456",
  "Authorization: Bearer abcdefghij",
  "Bearer abcdefghij1",
  "bearer\tabcdefgh1",
  "BEARER  abc.de",
  "Basic authentication failed",
  "Token exchange completed",
  "Token 12345678",
  "token\u00a0abcdefg9",
  "token\u0085abcdefg9",
  "xBearer abcdefgh1",
  "_Bearer abcdefgh1",
  "-Bearer abcdefgh1",
  "Bearer a.Token 123456789",
  "Bearer  xToken abc123456",
  "Basic dXNlcjpwYXNz",
  "Basic dXNlcjpwYXNzd29yZA==",
  "Bearer \u00e9abcdefgh1",
  '{"client_secret":"abc"}',
  '{"client_secret" : "a\\"bc"}',
  '{"client_secret":"abc\\',
  '{"MySecretValue":"abc","next":"x"}',
  '{"' + "a".repeat(40) + 'secret":"abc"}',
  '{"' + "a".repeat(41) + 'secret":"abc"}',
  '{"secret' + "b".repeat(40) + '":"abc"}',
  '{"secret' + "b".repeat(41) + '":"abc"}',
  '{"password":123456}',
  '{"password": -12.5}',
  '{"password":1.}',
  '{"api-key":"x","apikey":"y","api_key":"z","API_KEY":"w"}',
  '{"two_factor_secret":"x","twoFactorSecret":"y"}',
  '{"data":"{\\"probeKey\\":\\"abc\\"}"}',
  '{"data":"{\\"probeKey\\": \\"a\\\\\\"b\\"}"}',
  '{"data":"{\\"password\\":1234}"}',
  '{"data":"{\\"password\\":1234.5}"}',
  '{"data":"{\\"password\\":-1}"}',
  '{"data":"{\\"password\\":\\"unterminated',
  'outer "{\\\\\\"secret\\\\\\":\\\\\\"deep\\\\\\"}" end',
  '\\"token\\":\\"x\\"',
  '\\\\"token\\":\\"x\\"',
  '\\"token\\" : \\"abc',
  '\\"' + "a".repeat(41) + 'token\\":\\"x\\"',
  "\\".repeat(16) + '"token' + "\\".repeat(16) + '":' + "\\".repeat(16) + '"x' + "\\".repeat(16) + '"',
  "\\".repeat(15) + '"token' + "\\".repeat(15) + '":' + "\\".repeat(15) + '"x' + "\\".repeat(15) + '"',
  "x-agent-key: abc'def(ghi)!*~",
  "probeKey=abc,next=1",
  "PROBE_KEY=abc;rest",
  "{ agentKey: 'abc' }",
  "{ agentKey: 'ab'c' }",
  "{ agentKey: 'abc'x }",
  "agentKey='abc'",
  "agentKey='ab\\'c' ok",
  "agentKey='abc\nnext'",
  "agentKey='a\u2028b' ok",
  'agentKey="abc"',
  'agentKey="ab\\"c" next',
  'agentKey="unterminated',
  "agentKey=",
  "agentKey= ,",
  "agentKey==value",
  "clusterKey : value",
  "x.clusterKey=value",
  "a".repeat(50) + ".probeKey=x",
  "a".repeat(50) + "probeKey=x",
  "licenseKey=abc\\def",
  "runner_key=abc}def",
  "password=hunter2",
  "password: hunter2",
  "Password = 'hunter 2'",
  'password="hunter 2"',
  "client_secret=abc&grant_type=x",
  "Authorization: Basic dXNlcjpwYXNz",
  "Authorization: Token abc",
  "cookie: a=b; c=d",
  "set-cookie:session=abc",
  "secret:",
  "my password is hunter2",
  "access_key_id=AKIAEXAMPLE",
  "private-key: abc",
  "user_handle=abc",
  "code=abc123&state=xyz",
  "?code=4/0AY0e-g7",
  "pin=1234",
  "otp=123456 next",
  "TOTP=123456",
  "error code: ECONNREFUSED",
  "barcode=12345",
  '{"code":"ECONNREFUSED"}',
  '{"code":"4/0AY0e-g7abc"}',
  '{"code":"123456"}',
  '{"code": "' + "A".repeat(31) + '"}',
  '{"code": "' + "A".repeat(32) + '"}',
  '{"code":""}',
  '{"otp":"x"}',
  '{"PIN":"x"}',
  '{"Code":"AuthorizationFailed"}',
  '{"code":"a\\"b"}',
  "ey" + "JhbGciOiJIUzI1NiJ9.ey" + "JzdWIiOiIxIn0.c2lnbmF0dXJl",
  "token-ey" + "JhbGciOiJIUzI1NiJ9.ey" + "JzdWIiOiIxIn0.c2lnbmF0dXJl",
  "a-ey" + "Jxx-ey" + "JhbGciOi.ey" + "JzdWIi.c2lnbmF0",
  "xey" + "JhbGciOiJIUzI1NiJ9.ey" + "JzdWIiOiIxIn0.c2lnbmF0dXJl",
  ".ey" + "JhbGciOiJIUzI1NiJ9.ey" + "JzdWIiOiIxIn0.c2lnbmF0dXJl.",
  "ey" + "Jabcd.ey" + "JzdWIiOiIxIn0.c2lnbmF0dXJl",
  "ey" + "Jabcde.ey" + "Jzd.c2lnb",
  "ey" + "Jabcde.ey" + "Jzd.c2ln",
  "ab-cd-ey" + "JhbGciOi.ey" + "JzdWIi.c2lnbmF0 tail",
  "EYJhbGciOiJIUzI1NiJ9.ey" + "JzdWIiOiIxIn0.c2lnbmF0dXJl",
  "slack xo" + "xb-1234567890-abc and XOXP-12345678",
  "xoxz-12345678",
  "app xa" + "pp-1-ABCDEFGH",
  "ghp_" + "a".repeat(20),
  "ghp_" + "a".repeat(19),
  "ghp_" + "a".repeat(20) + "_tail",
  "GHP_" + "a".repeat(20),
  "github_pat_" + "a_b".repeat(10),
  "AKIA" + "ABCDEFGHIJKLMNOP",
  "AKIA" + "ABCDEFGHIJKLMNOPQ",
  "akia" + "ABCDEFGHIJKLMNOP",
  "AIza" + "A".repeat(35),
  "AIza" + "A".repeat(34),
  "ouca_12345678-1234-1234-1234-123456789abc_" + "a".repeat(64),
  "OUCA_12345678-1234-1234-1234-123456789ABC_" + "A".repeat(64),
  "ouca_12345678-1234-1234-1234-123456789abc_" + "a".repeat(65),
  "https://api.telegram.org/bot123456:ABCDEFGHIJKLMNOPQRSTUVWXYZ/sendMessage",
  "https://api.telegram.org/bot1234:ABCDEFGHIJKLMNOPQRSTUVWXYZ/sendMessage",
  "-----BEGIN" + " PRIVATE KEY-----\nMIIabc\n-----END PRIVATE KEY-----",
  "a -----BEGIN" + " RSA PRIVATE KEY-----x-----END RSA PRIVATE KEY----- b -----BEGIN" + " EC PRIVATE KEY-----y-----END EC PRIVATE KEY----- c",
  "-----BEGIN" + " PRIVATE KEY----- no end",
  "-----BEGIN" + " PRIVATE KEY----- x -----END PRIVATE KEY----- -----BEGIN" + " PRIVATE KEY----- y",
  "-----BEGIN PUBLIC KEY-----x-----END PUBLIC KEY-----",
  "-----begin private key-----x-----end private key-----",
  "-----BEGIN" + " ENCRYPTED PRIVATE KEY-----x-----END PRIVATE KEY-----",
  "postgres://user:pa55@db.example.com/db",
  "redis://:secret@host",
  "HTTPS://Admin:Pa:ss@Example.com",
  "mongodb+srv://u:p@cluster/x and ftp://a:b@c",
  "see http://example.com/a@b",
  "x://a:b@",
  "1postgres://user:pa55@db",
  "Authorization: Bearer " + "x".repeat(10) + " password=1 ey" + "JhbGciOiJIUzI1NiJ9.ey" + "JzdWIiOiIxIn0.c2lnbmF0dXJl",
  "Bearer \u{1f600}abcdefgh1",
  "password=\u{1f600}x",
  "pa\u017f\u017fword=hunter2",
  "to\u212aen=abc",
  "\u2028password=x",
  "\ufeffpassword=x",
  "password=\ufeffx",
  "multi\nline password: a\nnext: b",
  "TOKEN=abc",
  "Secret=abc",
  "credentials=abc",
  "api key=abc",
  "apiKey : abc",
  "signature=abc",
  "assertion=abc",
  "\"client_secret\": \"abc\", \"code\": \"ECONNREFUSED\", \"pin\": \"1234\"",
];

const BODIES = [
  '{"error":{"code":403,"message":"The caller does not have permission","status":"PERMISSION_DENIED"}}',
  '{"error":{"code":401,"message":"Request had invalid authentication credentials. Expected OAuth 2 access token.","status":"UNAUTHENTICATED"}}',
  '{"error":"invalid_grant","error_description":"Invalid JWT Signature."}',
  '{"access_token":"ya29.abc","expires_in":3599,"token_type":"Bearer"}',
  '{"b":1,"4294967295":2,"4294967294":3,"1":4,"01":5,"-1":6,"1.5":7}',
  '{"__proto__":{"a":1},"b":2,"x":{"__proto__":"s"}}',
  '["\\ud800x", "\\udc00", 1e400, -0, 12345678901234567890, 1.0, 1e21, 1e-7, 0.000001]',
  '{"a":1,"a":2,"b":3,"a":4}',
  '{"code":"ECONNREFUSED","password":"x","token_count":5,"nested":{"apiKey":{"deep":1}}}',
  '[[[[[[[[[[[[[["x"]]]]]]]]]]]]]]',
  '{"a":{"b":{"c":{"d":{"e":{"f":{"g":{"h":{"i":{"j":{"k":{"l":{"m":"password=x"}}}}}}}}}}}}}',
  '{"a":[{"b":[{"c":[{"d":[{"e":[{"f":"x","g":{}}]}]}]}]}]}',
  "\ufeff{\"a\":1}",
  ' {"a":"Bearer abcdefgh1"} ',
  '"Bearer abcdefgh1"',
  "123",
  "1.50",
  "true",
  "null",
  '"\\u2028\\u0007\\u001f\\u007f"',
  '"\\b\\f\\n\\r\\t\\/\\\\\\""',
  '{"message":"{\\"client_secret\\":\\"abc\\"}"}',
  '{"code":123456,"Code":500,"codes":["123456"],"pin":5}',
  '{"code":1e400,"codes":-1e400,"x":{"code":-999.5,"codes":-1000}}',
  '{"toJSON":"x","password":null,"secret":{"a":1},"token":[1,2]}',
  '{"\\u0070assword":"x"}',
  '{"":1," ":2}',
  "{}",
  "[]",
  "",
  " ",
  "not json at all: password=hunter2",
  '{"a":1,}',
  "[1,]",
  "{'a':1}",
  '{"a":01}',
  '{"a":+1}',
  '{"a":.5}',
  '{"a":1.}',
  '{"a":1e}',
  '{"a":NaN}',
  '{"a":"\t"}',
  '{"a":"\\x41"}',
  '{"a":"\\u12"}',
  '{"a" 1}',
  '{"a":1}}',
  '[1] [2]',
  '{"a":1} // comment',
  '"unterminated',
  '{"a":"b"',
  "[",
  '{"a":-}',
  '{"a":-01}',
  '{"a":1E+2,"b":1e-2,"c":-0.0,"d":0e5}',
  '{"a":"\\ud83d\\ude00","b":"\\uD83D","c":"\\uDE00\\uD83D"}',
  '{"a":"\u{1f600}","b":"\u2028"}',
  '["\u{10ffff}\\udbff\\udfff\u{10f000}\\udbff", "\u{10ffff}\u{10f000}", "\\udbff\u{10f3ff}"]',
  '{"message":"password=\\ud800abc","a":"\\ud800 password=x","\\ud800":"Bearer abcdefgh1"}',
  "[" + "[".repeat(5000) + "]".repeat(5000) + "]",
  "[" + "[".repeat(5000) + "]".repeat(4999),
];

const STRING_TOKENS = [
  "Bearer", "bearer", "Basic", "Token", "token", " ", "  ", "\t", "\n", "\r",
  "\u00a0", "\u2028", "\ufeff", "\u0085", "=", ":", ": ", '"', "'", "\\",
  "\\\\", '\\"', ",", ";", "&", ")", "]", "}", "{", "[", "(", "#", "<", ">",
  "@", "/", "://", "-", "_", ".", "abc", "XYZ", "1", "12345", "1234567890",
  "a1b2c3d4e5", "secret", "password", "Password", "api_key", "apiKey",
  "access-key", "client_secret", "probeKey", "agent_key", "x-clusterkey",
  "licenseKey", "ONEUPTIME_RUNNER_KEY", "code", "code=", "pin", "otp",
  "totp=", '"code"', '"otp"', "ECONNREFUSED", "eyJ", "eyJhbGciOiJIUzI1NiJ9",
  "ey" + "JzdWIiOiIxIn0", "c2lnbmF0dXJl", "xoxb-", "xapp-", "ghp_", "github_pat_",
  "ABCDEFGHIJKLMNOPQRST", "AKIA", "AIza", "ouca_", "0123456789abcdef", "/bot",
  "123456789:", "-----BEGIN" + " ", "RSA ", "PRIVATE KEY-----", "-----END ",
  "postgres", "user", "pass", "\u00e9", "\u{1f600}", "\u212a", "\u017f",
  "\u0130",
];

const BODY_STRING_PIECES = [
  "abc", "Bearer abcdefgh1", "password=hunter2", '\\"', "\\\\", "\\n", "\\t",
  "\\u00e9", "\\ud800", "\\udc00", "\\ud83d\\ude00", "\\u2028", " ",
  "ey" + "JhbGciOiJIUzI1NiJ9.ey" + "JzdWIiOiIxIn0.c2lnbmF0dXJl", "probeKey: x",
  "\u{1f600}", "ECONNREFUSED", "123456", '{\\"secret\\":\\"x\\"}', "/",
  "\\/", "\\b", "\\f", "\\r", "\\u0000", "\\u001F", "\u{10ffff}",
  "\\udbff\\udfff", "\\udbff", "\u{10f000}", "\u{10f3ff}",
];

const BODY_KEYS = [
  '"password"', '"code"', '"b"', '"a"', '"1"', '"0"', '"10"', '"01"',
  '"4294967294"', '"4294967295"', '"__proto__"', '"toJSON"', '"token_count"',
  '"Authorization"', '"apiKey"', '"x"', '"message"', '"codes"',
  '"\\u0070assword"', '"pin"', '""', '"\\ud800"', '"\u{10ffff}"',
];

const BODY_NUMBERS = [
  "0", "-0", "1", "1.0", "1.5", "-12.5e3", "1e21", "1E21", "1e-7", "0.000001",
  "12345678901234567890", "1e400", "-1e400", "5e-324", "0.1", "100", "1000",
  "999.9", "123456", "1114584122027411.25", "123e-20",
];

const BODY_LITERALS = ["true", "false", "null"];

const BODY_MAX_DEPTH = 15;

function randomString(random) {
  const count = 1 + (random() % 16);
  let text = "";

  for (let index = 0; index < count; index++) {
    text += STRING_TOKENS[random() % STRING_TOKENS.length];
  }

  return text;
}

function randomBodyString(random) {
  const count = random() % 6;
  let text = '"';

  for (let index = 0; index < count; index++) {
    text += BODY_STRING_PIECES[random() % BODY_STRING_PIECES.length];
  }

  return `${text}"`;
}

function randomBodyValue(random, depth) {
  const pick = random() % 10;

  if (pick < 3) {
    return randomBodyString(random);
  }

  if (pick === 3) {
    return BODY_NUMBERS[random() % BODY_NUMBERS.length];
  }

  if (pick === 4) {
    return BODY_LITERALS[random() % BODY_LITERALS.length];
  }

  if (pick < 7) {
    if (depth >= BODY_MAX_DEPTH) {
      return "[]";
    }

    const count = random() % 4;
    const items = [];

    for (let index = 0; index < count; index++) {
      items.push(randomBodyValue(random, depth + 1));
    }

    return `[${items.join(",")}]`;
  }

  if (depth >= BODY_MAX_DEPTH) {
    return "{}";
  }

  const count = random() % 4;
  const members = [];

  for (let index = 0; index < count; index++) {
    const key = BODY_KEYS[random() % BODY_KEYS.length];
    members.push(`${key}:${randomBodyValue(random, depth + 1)}`);
  }

  return `{${members.join(",")}}`;
}

function randomBody(random) {
  const body = randomBodyValue(random, 0);

  switch (random() % 16) {
    case 0:
      return `${body},`;
    case 1:
      return body.slice(0, -1);
    case 2:
      return ` ${body}\n`;
    default:
      return body;
  }
}

const RANDOM_SEED = 13706;
const RANDOM_STRING_COUNT = 6000;
const RANDOM_BODY_COUNT = 3000;

const random = makeRandom(RANDOM_SEED);
const stringHashes = [];

for (let index = 0; index < RANDOM_STRING_COUNT; index++) {
  stringHashes.push(hashText(redactLogString(randomString(random))));
}

const bodyHashes = [];

for (let index = 0; index < RANDOM_BODY_COUNT; index++) {
  bodyHashes.push(hashText(redactErrorBody(randomBody(random))));
}

const fixture = {
  source: "packages/Common/Server/Utils/LogRedaction.ts",
  keys: KEYS.map(([key, ...value]) => {
    return value.length > 0
      ? { key, value: value[0], sensitive: isSensitiveLogKey(key, value[0]) }
      : { key, sensitive: isSensitiveLogKey(key) };
  }),
  strings: STRINGS.map((input) => {
    return { input, output: redactLogString(input) };
  }),
  bodies: BODIES.map((input) => {
    return { input, output: redactErrorBody(input) };
  }),
  random: {
    seed: RANDOM_SEED,
    stringCount: RANDOM_STRING_COUNT,
    stringTokens: STRING_TOKENS,
    stringHashes: stringHashes.join(""),
    bodyCount: RANDOM_BODY_COUNT,
    bodyMaxDepth: BODY_MAX_DEPTH,
    bodyStringPieces: BODY_STRING_PIECES,
    bodyKeys: BODY_KEYS,
    bodyNumbers: BODY_NUMBERS,
    bodyLiterals: BODY_LITERALS,
    bodyHashes: bodyHashes.join(""),
  },
};

const outPath = path.join(
  REPO_ROOT,
  "rust/crates/ou-log-redaction/fixtures/node_log_redaction.json",
);
/*
 * The cases hold values shaped like provider credentials, made up here at run
 * time. The file keeps none of those shapes as plain text: the first character
 * of each is written as its JSON escape, which every JSON reader reads back.
 */
const CREDENTIAL_SHAPES = [
  /(?:AKIA|ASIA|AGPA|AIDA|AROA|AIPA|ANPA|ANVA|ASCA)[0-9A-Z]{16}/g,
  /xox[abeprs]-[A-Za-z0-9-]{8,}/gi,
  /xapp-[A-Za-z0-9-]{8,}/gi,
  /(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}/g,
  /AIza[0-9A-Za-z_-]{35}/g,
  /eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}/g,
  /-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----/g,
  /SG\.[A-Za-z0-9_-]{10,}/g,
  /key-[0-9a-zA-Z]{20,}/g,
  /(?:sk|rk)_(?:live|test)_[0-9a-zA-Z]{10,}/g,
  /\b(?:AC|SK)[0-9a-fA-F]{32}\b/g,
  /ouca_[0-9a-fA-F-]{36}_[0-9a-fA-F]{64}/gi,
  /[0-9]{5,}:[A-Za-z0-9_-]{30,}/g,
];

const hideCredentialShapes = (text) => {
  let hidden = text;
  for (let pass = 0; pass < 10; pass++) {
    let changed = false;
    for (const shape of CREDENTIAL_SHAPES) {
      hidden = hidden.replace(shape, (match, ...rest) => {
        const offset = rest[rest.length - 2];
        let backslashes = 0;
        while (hidden[offset - 1 - backslashes] === "\\") {
          backslashes++;
        }
        if (backslashes % 2 === 1) {
          // The first character is an escape's letter, not a character of the text.
          return match;
        }
        changed = true;
        return `\\u${match.charCodeAt(0).toString(16).padStart(4, "0")}${match.slice(1)}`;
      });
    }
    if (!changed) {
      break;
    }
  }
  return hidden;
};

const written = hideCredentialShapes(`${JSON.stringify(fixture, null, 2)}\n`);
if (JSON.stringify(JSON.parse(written)) !== JSON.stringify(fixture)) {
  throw new Error("the written fixture does not read back as the cases");
}
for (const shape of CREDENTIAL_SHAPES) {
  shape.lastIndex = 0;
  if (shape.test(written)) {
    throw new Error(`the written fixture still holds ${shape}`);
  }
}

fs.mkdirSync(path.dirname(outPath), { recursive: true });
fs.writeFileSync(outPath, written, "utf8");
process.stdout.write(
  `Wrote ${outPath} (${fixture.keys.length} keys, ${fixture.strings.length} strings, ${fixture.bodies.length} bodies, ${RANDOM_STRING_COUNT} + ${RANDOM_BODY_COUNT} random)\n`,
);
