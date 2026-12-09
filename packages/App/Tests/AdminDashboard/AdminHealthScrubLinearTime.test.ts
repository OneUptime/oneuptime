import { describe, expect, test } from "@jest/globals";
import {
  scrubSecretsFromMessage,
  scrubSecretsFromText,
} from "../../API/AdminHealthProbes";
import { FastestRun, fastestRun } from "Common/Tests/Helpers/FastestRun";

/*
 * ---------------------------------------------------------------------------
 * THE HEALTH PAGE'S SECRET SCRUB READS A TEXT IN TIME IN LINE WITH ITS
 * LENGTH, AND MASKS WHAT IT MASKED BEFORE.
 *
 * scrubSecretsFromText runs over the failed jobs' messages and stacks and
 * the log lines the instance health page shows - text that quotes what
 * requests and jobs carried. The password of a connection string is looked
 * for from a scheme of at most 64 characters, and a JWT once per run of the
 * characters it is made of, so 400,000 characters of the most awkward text
 * are read in well under two seconds - and every password and token is
 * still masked, the text around it as it was.
 *
 * So is a message (scrubSecretsFromMessage, #13393), whose rule for a
 * setting tells a word of a sentence from a value: the shapes a keyword,
 * a separator and a long value that is almost a word make are read in
 * well under two seconds too. And so are the shapes of a ClickHouse
 * user's password, an S3 call's secret key and a run of keywords (#13399),
 * of "Bearer" and what follows it (#13400), and of the password, the key
 * or the session token a table function, a table engine or a database
 * engine is called with, and an Azure connection string's key (#13408).
 * ---------------------------------------------------------------------------
 */

const LENGTH: number = 400000;

const repeat: (unit: string, length: number) => string = (
  unit: string,
  length: number,
): string => {
  return unit.repeat(Math.ceil(length / unit.length)).slice(0, length);
};

const SHAPES: Array<[string, string]> = [
  ["letters", repeat("a", LENGTH)],
  ["letters and dots", repeat("a.", LENGTH)],
  ["a scheme and a user with no password", "a://" + repeat("b", LENGTH)],
  [
    "a scheme, a user and a password with no end",
    "a://b:" + repeat("c", LENGTH),
  ],
  ["token starts between hyphens", repeat("-eyJ-", LENGTH)],
  ["short token starts after hyphens", repeat("eyJab-", LENGTH)],
  ["token starts run together", repeat("eyJ", LENGTH)],
  // A user's password and an S3 call's secret key, their quotes never closed (#13399).
  ["a user's password with no end", "IDENTIFIED BY '" + repeat("a", LENGTH)],
  [
    "a user's password of doubled quotes",
    "IDENTIFIED BY '" + repeat("''", LENGTH),
  ],
  ["a type's password, again and again", repeat("x_password BY '", LENGTH)],
  ["a list's password, again and again", repeat(", BY '", LENGTH)],
  [
    "an S3 call's secret key with no end",
    "s3('a', 'b', '" + repeat("c", LENGTH),
  ],
  ["S3 calls run together", repeat("s3('a','b',", LENGTH)],
  [
    "a cluster's S3 call with doubled quotes",
    "s3Cluster(c, 'a', 'b', '" + repeat("''", LENGTH),
  ],
  // Keywords after a keyword, and after a name that ends in one.
  ["a run of keywords", "token " + repeat("secret = ", LENGTH)],
  [
    "a name's keyword and a run of keywords",
    "x_token " + repeat("token ", LENGTH),
  ],
  ["a name's keyword and BY, again and again", repeat("x_token by ", LENGTH)],
  // Bearer and what follows it (#13400).
  ["Bearer, again and again", repeat("Bearer ", LENGTH)],
  ["Bearer and a long word", "Bearer " + repeat("a", LENGTH) + "1"],
  ["Bearer and a word of many parts", "Bearer " + repeat("a-", LENGTH) + "1"],
  ["Bearer and a token, again and again", repeat("Bearer abcdefgh1 ", LENGTH)],
  /*
   * The password, key and session token of a table function, a table
   * engine and a database engine, and a connection string's key (#13408).
   */
  [
    "a table function's password with no end",
    "mysql('a', 'b', 'c', 'd', '" + repeat("e", LENGTH),
  ],
  ["table function calls run together", repeat("mysql('a',", LENGTH)],
  ["table function calls of bare arguments", repeat("mysql(a,a,a,a,", LENGTH)],
  ["a backquote never closed", "mysql(`" + repeat("a", LENGTH)],
  [
    "a database engine's password of doubled quotes",
    "CREATE DATABASE d ENGINE = MySQL('a', 'b', 'c', '" + repeat("''", LENGTH),
  ],
  [
    "four arguments, doubled quotes and no closing bracket",
    "MySQL('a', 'b', 'c', '" + repeat("''", LENGTH) + "' x",
  ],
  ["database and a long name", "database " + repeat("a", LENGTH)],
  [
    "database on cluster, again and again",
    repeat("database d on cluster ", LENGTH),
  ],
  ["a Redis engine, again and again", repeat("engine = redis(", LENGTH)],
  [
    "ExternalDistributed and bare arguments",
    "ExternalDistributed(" + repeat("a,", LENGTH),
  ],
  [
    "remote and a table function with no end",
    "remote('a', f(" + repeat("x", LENGTH),
  ],
  [
    "remote and dotted names, again and again",
    repeat("remote(a, b.c, ", LENGTH),
  ],
  [
    "remote and a quoted name of dots with no end",
    "remote('a', '" + repeat("b.", LENGTH),
  ],
  [
    "remote and an opening quote, again and again",
    repeat("remote(a, '", LENGTH),
  ],
  [
    "an S3 call's session token with no end",
    "s3('a', 'b', 'c', '" + repeat("d", LENGTH),
  ],
  [
    "an S3 call's session token of letters and doubled quotes",
    "s3('a', 'b', 'c', '" + repeat("d''", LENGTH),
  ],
  [
    "S3 calls of four arguments run together",
    repeat("s3('a','b','c','d',", LENGTH),
  ],
  [
    "S3 session tokens, one a line, never closed",
    repeat("s3('a','b','c','x\n", LENGTH),
  ],
  [
    "an Azure account key with no end",
    "azureBlobStorage('a', 'b', 'c', 'd', '" + repeat("e", LENGTH),
  ],
  [
    "Azure cluster calls run together",
    repeat("azureBlobStorageCluster(a,b,c,d,e,", LENGTH),
  ],
  ["AccountKey=, again and again", repeat("AccountKey=", LENGTH)],
  [
    "account_key and a run of keywords",
    "account_key " + repeat("account_key = ", LENGTH),
  ],
];

// The shapes a keyword, its separator and a value that is almost a word make.
const MESSAGE_SHAPES: Array<[string, string]> = [
  ["a keyword and a long word", "token " + repeat("a", LENGTH)],
  [
    "a keyword and a long word ending in a symbol",
    "token " + repeat("a", LENGTH) + "#",
  ],
  [
    "a keyword and a word of many parts",
    "token " + repeat("a-_.'", LENGTH) + "#",
  ],
  [
    "a keyword and a long run of hyphens",
    "token a" + repeat("-", LENGTH) + "#",
  ],
  [
    "a keyword and a long run of punctuation",
    "token a" + repeat(".'", LENGTH) + "#",
  ],
  [
    "a keyword and letters with marks",
    "token " + repeat("e\u0301", LENGTH) + "1",
  ],
  ["keywords and spaces", repeat("token ", LENGTH)],
  ["keywords and words", repeat("password is ", LENGTH)],
  ["keywords run together", repeat("token", LENGTH)],
  ["keywords and colons", repeat('token":', LENGTH)],
  ["a keyword, spaces and no value", "token" + repeat(" ", LENGTH)],
  ["keywords and quotes never closed", repeat("password 'a ", LENGTH)],
  ["a keyword and opening brackets", "token " + repeat("(", LENGTH)],
  [
    "the start of a keyword, again and again",
    repeat("secret_access_ke", LENGTH),
  ],
  // A keyword that ends a longer word, then a space (#13400).
  ["a name's keyword and opening brackets", "getToken " + repeat("(", LENGTH)],
  ["a name's keyword and a long word", "getToken " + repeat("a", LENGTH) + "1"],
  ["names' keywords and spaces", repeat("getToken ", LENGTH)],
];

describe("scrubSecretsFromText reads a long text in time in line with its length", () => {
  test.each(SHAPES)("%s", (_label: string, text: string) => {
    const timed: FastestRun<void> = fastestRun({
      run: (): void => {
        scrubSecretsFromText(text);
      },
      limitInMs: 2000,
    });

    expect(timed.inMs).toBeLessThan(2000);
  });
});

describe("scrubSecretsFromMessage reads a long text in time in line with its length", () => {
  test.each([...SHAPES, ...MESSAGE_SHAPES])(
    "%s",
    (_label: string, text: string) => {
      const timed: FastestRun<void> = fastestRun({
        run: (): void => {
          scrubSecretsFromMessage(text);
        },
        limitInMs: 2000,
      });

      expect(timed.inMs).toBeLessThan(2000);
    },
  );
});

describe("scrubSecretsFromText masks what it masked before", () => {
  const TOKEN: string =
    "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";

  test.each([
    [
      "a connection string's password",
      "connect postgres://oneuptime:hunter2@db:5432/x failed",
      "connect postgres://oneuptime:***REDACTED***@db:5432/x failed",
    ],
    [
      "a password holding an @",
      "mongodb+srv://admin:p@ss@cluster0.example.net/db",
      "mongodb+srv://admin:***REDACTED***@cluster0.example.net/db",
    ],
    [
      "a scheme glued to the text before it",
      "url=1postgres://u:secret@h/db",
      "url=1postgres://u:***REDACTED***@h/db",
    ],
    [
      "a long run of letters before the scheme",
      `${"x".repeat(100)}postgres://u:secret@h/db`,
      `${"x".repeat(100)}postgres://u:***REDACTED***@h/db`,
    ],
    ["a token", `jwt ${TOKEN} rejected`, "jwt ***REDACTED-JWT*** rejected"],
    [
      "a token after a hyphen",
      `session-${TOKEN} rejected`,
      "session-***REDACTED-JWT*** rejected",
    ],
    [
      "two tokens",
      `${TOKEN},${TOKEN}`,
      "***REDACTED-JWT***,***REDACTED-JWT***",
    ],
    [
      "a token with a header of kilobytes",
      `t=${"eyJ" + "x5cMIIC".repeat(700)}.eyJzdWIiOiIxIn0.abc123 end`,
      "t=***REDACTED-JWT*** end",
    ],
  ])("%s", (_label: string, text: string, masked: string) => {
    expect(scrubSecretsFromText(text)).toBe(masked);
    // A message hides them as text does.
    expect(scrubSecretsFromMessage(text)).toBe(masked);
  });
});
