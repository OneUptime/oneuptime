import { describe, expect, test } from "@jest/globals";
import {
  redactDdlSecrets,
  scrubSecretsFromMessage,
  scrubSecretsFromText,
} from "../../API/AdminHealthProbes";
import {
  SECRET_PATTERNS,
  SecretTextRule,
} from "Common/Server/Utils/SecretPatterns";

/*
 * ---------------------------------------------------------------------------
 * A MESSAGE KEEPS ITS WORDS, AND SQL ITS SECRETS HIDDEN AS EVER (#13393).
 *
 * SecretPatterns.json's credentialSetting rule hides what follows a keyword
 * ("password", "secret", "token", "credential" ...) and a space, as SQL
 * writes a value: PASSWORD 'x'. Run on a sentence, it hid the next word, so
 * Admin Health read "ENCRYPTION_SECRET '***REDACTED***' not set". A message
 * a person reads now goes through scrubSecretsFromMessage, which hides a
 * value after "=", a quoted value and one that looks like a secret, and
 * keeps a word of the sentence. SQL, commands and data keep
 * scrubSecretsFromText and redactDdlSecrets, which hide what they hid.
 * ---------------------------------------------------------------------------
 */

// The sentences of the issue.
const ISSUE_SENTENCES: Array<string> = [
  "ENCRYPTION_SECRET is not set, so OneUptime cannot start.",
  "The order failed: the token is invalid or expired.",
  'password authentication failed for user "oneuptime"',
];

describe("scrubSecretsFromMessage keeps the words of a message", () => {
  test.each(ISSUE_SENTENCES)("%s", (sentence: string) => {
    expect(scrubSecretsFromMessage(sentence)).toBe(sentence);
  });

  test.each([
    // What the datastores and providers say.
    "default: Authentication failed: password is incorrect, or there is no user with such name.",
    "WRONGPASS invalid username-password pair or user is disabled.",
    "Invalid login: 535-5.7.8 Username and Password not accepted.",
    "AADSTS7000215: Invalid client secret provided. Ensure the secret being sent in the request is the client secret value, not the client secret ID, for a secret added to app 'x'.",
    "invalid_grant: Token has been expired or revoked.",
    // OneUptime's own words, a cause after a colon, and an aside in brackets.
    "GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY is not set: Amazon SES is signed in to with an access key.",
    "Telegram did not accept the bot token: HTTP 401 (Unauthorized).",
    "Telegram did not accept the bot token (HTTP 401, Unauthorized).",
    "Could not refresh the token: socket hang up",
    "Slack did not accept the token: invalid_auth",
    "the secret ENCRYPTION_SECRET is not set",
    // A hyphen, an apostrophe, a dash, an ampersand, another script and a name.
    "the token isn't valid: it was self-signed",
    "the token - which expired - was refused",
    "the password & token are wrong",
    "the token für Grafana ist ungültig",
    "the password OneUptime connects with was refused",
    // A keyword that ends a sentence or a clause.
    "Bad or missing Server API token.",
    "the token, which expired, was refused",
  ])("%s", (sentence: string) => {
    expect(scrubSecretsFromMessage(sentence)).toBe(sentence);
  });

  test("an empty message is left as it is", () => {
    expect(scrubSecretsFromMessage("")).toBe("");
  });
});

describe("scrubSecretsFromMessage hides the secret a message holds", () => {
  test.each([
    // After "=", whatever the value is.
    ["password=hunter2", "password = '***REDACTED***'"],
    ["password = hunter", "password = '***REDACTED***'"],
    ["DATABASE_PASSWORD=plainword", "DATABASE_PASSWORD = '***REDACTED***'"],
    ["the url was ?token=abc123", "the url was ?token = '***REDACTED***'"],
    // After ":", a value that looks like a secret or is quoted.
    ["token: abc123", "token: '***REDACTED***'"],
    ["password: hunter2", "password: '***REDACTED***'"],
    [
      "      ONEUPTIME_SECRET:  cluster-key-value-123",
      "      ONEUPTIME_SECRET: '***REDACTED***'",
    ],
    ["password: 'two words'", "password: '***REDACTED***'"],
    // A member of JSON, a dictionary's key.
    ['{"password":"hunter"}', "{\"password\": '***REDACTED***'}"],
    ["{'token': 'abc'}", "{'token': '***REDACTED***'}"],
    // A quoted value after a space, as SQL writes one.
    ["password 'hunter'", "password '***REDACTED***'"],
    ['the secret "two words" leaked', "the secret '***REDACTED***' leaked"],
    ["private_key `ssh-rsa-key-body`", "private_key '***REDACTED***'"],
    // After a space, a value that looks like a secret: a digit or a symbol.
    [
      "login with password hunter2 failed",
      "login with password '***REDACTED***' failed",
    ],
    ["token P@ss!word sent", "token '***REDACTED***' sent"],
    ["password 'hunt", "password '***REDACTED***'"],
    // A keyword taken for a word does not hide the secret after it.
    ["the API token secret abc123", "the API token secret '***REDACTED***'"],
    // What every scrub hides besides.
    [
      "connect postgres://oneuptime:hunter@db:5432/x failed",
      "connect postgres://oneuptime:***REDACTED***@db:5432/x failed",
    ],
    ["key AKIAIOSFODNN7EXAMPLE refused", "key ***REDACTED*** refused"],
    [
      "sent Authorization: Bearer abc.def.ghi",
      "sent Authorization: Bearer ***REDACTED***",
    ],
    [
      "jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl rejected",
      "jwt ***REDACTED-JWT*** rejected",
    ],
  ])("%s", (message: string, scrubbed: string) => {
    expect(scrubSecretsFromMessage(message)).toBe(scrubbed);
  });

  test("every keyword of credentialSetting hides what follows it in a message, and keeps a word", () => {
    const rule: SecretTextRule | undefined = SECRET_PATTERNS.secretsInText.find(
      (entry: SecretTextRule): boolean => {
        return entry.name === "credentialSetting";
      },
    );
    // The first group of the pattern that is keywords alone, after the word boundary before it.
    const KEYWORD_GROUP: RegExp = /\(((?:[a-z_]+\|)+[a-z_]+)\)/;
    const keywords: Array<string> = (
      KEYWORD_GROUP.exec(rule?.pattern || "")?.[1] || ""
    ).split("|");

    expect(keywords.length).toBeGreaterThan(10);

    for (const keyword of keywords) {
      const cases: Array<[string, string]> = [
        [`${keyword}=abc123`, `${keyword} = '***REDACTED***'`],
        [`${keyword}: abc123`, `${keyword}: '***REDACTED***'`],
        [`${keyword} 'abc'`, `${keyword} '***REDACTED***'`],
        [`${keyword} abc123`, `${keyword} '***REDACTED***'`],
        [`${keyword} is not set`, `${keyword} is not set`],
        [
          `${keyword.toUpperCase()} is not set`,
          `${keyword.toUpperCase()} is not set`,
        ],
      ];

      for (const [message, scrubbed] of cases) {
        expect({ message, scrubbed: scrubSecretsFromMessage(message) }).toEqual(
          { message, scrubbed },
        );
      }
    }
  });
});

/*
 * SQL as a query's text, a table's DDL or a mutation's command writes it:
 * scrubSecretsFromText and redactDdlSecrets hide what they hid before the
 * message's scrub was split from them - the word after a keyword too. And
 * the forms SQL gives a secret in, quoted or after "=", are hidden in a
 * message as well: an exception that quotes a statement keeps none.
 */
describe("SQL keeps its secrets hidden, exactly as before", () => {
  const SQL: Array<[string, string]> = [
    [
      "CREATE USER x PASSWORD 'hunter2'",
      "CREATE USER x PASSWORD '***REDACTED***'",
    ],
    [
      "ALTER ROLE oneuptime WITH LOGIN PASSWORD 'it''s secret'",
      "ALTER ROLE oneuptime WITH LOGIN PASSWORD '***REDACTED***'",
    ],
    [
      "CREATE TABLE logs ENGINE = S3('https://bucket.s3.amazonaws.com/x', 'AKIAIOSFODNN7EXAMPLE') SETTINGS SECRET_ACCESS_KEY 'y'",
      "CREATE TABLE logs ENGINE = S3('https://bucket.s3.amazonaws.com/x', '***REDACTED***') SETTINGS SECRET_ACCESS_KEY '***REDACTED***'",
    ],
    [
      "INSERT INTO FUNCTION s3(backups, access_key_id = 'AKIAIOSFODNN7EXAMPLE', secret_access_key = 'wJalrXUtnFEMI/K7MDENG') SELECT 1",
      "INSERT INTO FUNCTION s3(backups, access_key_id = '***REDACTED***', secret_access_key = '***REDACTED***') SELECT 1",
    ],
    [
      "SOURCE(POSTGRESQL(host 'db' user 'oneuptime' password=z db 'x'))",
      "SOURCE(POSTGRESQL(host 'db' user 'oneuptime' password = '***REDACTED***' db 'x'))",
    ],
    // A ClickHouse user's password, whatever its type, and an S3 secret key (#13399).
    [
      "CREATE USER app IDENTIFIED WITH sha256_password BY 'hunter2'",
      "CREATE USER app IDENTIFIED WITH sha256_password BY '***REDACTED***'",
    ],
    [
      "ALTER USER app IDENTIFIED BY 'it''s new', bcrypt_password BY 'two-2', BY 'three-3'",
      "ALTER USER app IDENTIFIED BY '***REDACTED***', bcrypt_password BY '***REDACTED***', BY '***REDACTED***'",
    ],
    [
      "SELECT * FROM s3('https://bucket.s3.amazonaws.com/x.csv', 'AKIAIOSFODNN7EXAMPLE', 'wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY')",
      "SELECT * FROM s3('https://bucket.s3.amazonaws.com/x.csv', '***REDACTED***', '***REDACTED***')",
    ],
    [
      "CREATE TABLE t (a String) ENGINE = S3('https://b.s3.amazonaws.com/t.csv', 'key-id', 'engine-secret-9', 'CSV')",
      "CREATE TABLE t (a String) ENGINE = S3('https://b.s3.amazonaws.com/t.csv', 'key-id', '***REDACTED***', 'CSV')",
    ],
    [
      "SELECT * FROM s3Cluster('default', 'https://b/x.csv', 'minio', 'Minio_P@ssw0rd', 'CSV')",
      "SELECT * FROM s3Cluster('default', 'https://b/x.csv', 'minio', '***REDACTED***', 'CSV')",
    ],
  ];

  test.each(SQL)("as text: %s", (sql: string, scrubbed: string) => {
    expect(scrubSecretsFromText(sql)).toBe(scrubbed);
    expect(redactDdlSecrets(sql)).toBe(scrubbed);
  });

  test.each(SQL)("quoted in a message: %s", (sql: string, scrubbed: string) => {
    expect(scrubSecretsFromMessage(`Code: 62. DB::Exception: ${sql}`)).toBe(
      `Code: 62. DB::Exception: ${scrubbed}`,
    );
  });

  test("as text, the word after a keyword is hidden as it always was", () => {
    expect(scrubSecretsFromText("ALTER USER x PASSWORD hunter")).toBe(
      "ALTER USER x PASSWORD '***REDACTED***'",
    );

    for (const sentence of ISSUE_SENTENCES) {
      expect(scrubSecretsFromText(sentence)).not.toBe(sentence);
    }

    expect(scrubSecretsFromText(ISSUE_SENTENCES[0]!)).toBe(
      "ENCRYPTION_SECRET '***REDACTED***' not set, so OneUptime cannot start.",
    );
  });
});

/*
 * A STACK FRAME KEEPS ITS LOCATION, AND "BEARER" ITS WORD (#13400).
 *
 * In a message, "(" after a space and a keyword that ends a longer word -
 * a function's name, as validateToken - opens a stack frame's location,
 * not a value; and "Bearer" hides what follows it when that reads as a
 * token, not as a word. A token is hidden as ever, and text that may hold
 * SQL, a command or data hides both as it always did.
 */
describe("scrubSecretsFromMessage keeps a stack frame's location and the word after Bearer (#13400)", () => {
  test.each([
    "A Bearer token is required",
    "at validateToken (/app/x.js:1:2)",
    "    at Object.getAccessToken (/usr/src/app/Server/Utils/Auth.ts:42:17)",
    "at async refreshToken (node:internal/process/task_queues:95:5)",
    "Missing Bearer token in the Authorization header",
    "the Bearer scheme is not supported",
  ])("%s", (message: string) => {
    expect(scrubSecretsFromMessage(message)).toBe(message);
  });

  test.each([
    [
      "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl",
      "Authorization: Bearer ***REDACTED***",
    ],
    [
      "upstream refused Bearer 3f9a2b7c4d5e6f708192a3b4c5d6e7f8",
      "upstream refused Bearer ***REDACTED***",
    ],
    [
      "sent bearer tok_live_51HxYz rejected",
      "sent bearer ***REDACTED*** rejected",
    ],
    [
      "the job failed: Bearer dXNlcjpwYXNz was refused",
      "the job failed: Bearer ***REDACTED*** was refused",
    ],
    // After a keyword that ends a longer word, a value that opens with no "(" is hidden as ever.
    [
      "githubToken ghp_16C7e42F292c6912E7710c838347Ae178B4a was refused",
      "githubToken '***REDACTED***' was refused",
    ],
    ["clientSecret 'two words'", "clientSecret '***REDACTED***'"],
  ])("%s", (message: string, scrubbed: string) => {
    expect(scrubSecretsFromMessage(message)).toBe(scrubbed);
  });

  test("as text, both are hidden as they always were", () => {
    expect(scrubSecretsFromText("at validateToken (/app/x.js:1:2)")).toBe(
      "at validateToken '***REDACTED***')",
    );
    expect(scrubSecretsFromText("A Bearer token is required")).toBe(
      "A Bearer ***REDACTED*** '***REDACTED***' required",
    );
  });
});
