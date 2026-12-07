"use strict";

/**
 * Scripts/Install/EncryptionKeyCheck.js: whether ENCRYPTION_SECRET is the
 * key a backup was encrypted with, asked by restore.sh before anything is
 * dropped (#12874).
 *
 * It reads what `pg_restore --data-only --table=...` writes of the dump on
 * its standard input, and answers 0 (the key check, or the credentials,
 * decrypt with ENCRYPTION_SECRET), 3 (they do not: restore.sh stops) or 2
 * (it cannot tell). packages/Common's InstanceEncryptionKeyCheckService
 * tests hold it to the server's own encryption; these hold it to the
 * format pg_restore writes and to its answers.
 */

const crypto = require("crypto");
const path = require("path");
const { spawnSync } = require("child_process");

const SCRIPT = path.resolve(
  __dirname,
  "..",
  "..",
  "Scripts",
  "Install",
  "EncryptionKeyCheck.js",
);
const {
  ENCRYPTION_KEY_CHECK_TEXT,
  KEY_CHECK_TABLE,
  SAMPLE_TABLES,
  MAX_SAMPLE,
  EXIT_MATCHES,
  EXIT_CANNOT_TELL,
  EXIT_DOES_NOT_MATCH,
  passphraseOf,
  decryptStrict,
  readDump,
  judge,
  keyFileAnswer,
} = require(SCRIPT);

/*
 * "smtp-password", encrypted by crypto-js's AES.encrypt with the passphrase
 * of ENCRYPTION_SECRET "right-key", as OneUptime stores a credential
 * (packages/Common/Tests/Server/Utils/EncryptionStrictRead.test.ts).
 */
const CRYPTO_JS_CIPHERTEXT = "U2FsdGVkX1/932khQ76vKEDlpBEyKKqv/2G5r1IB0oY=";

// `text` encrypted as OpenSSL's salted AES-256-CBC, with the passphrase of `secret`.
const encrypt = (text, secret) => {
  const passphrase = passphraseOf(secret);
  const salt = crypto.randomBytes(8);
  const md5 = (data) => {
    return crypto.createHash("md5").update(data).digest();
  };
  const first = md5(Buffer.concat([passphrase, salt]));
  const second = md5(Buffer.concat([first, passphrase, salt]));
  const third = md5(Buffer.concat([second, passphrase, salt]));
  const cipher = crypto.createCipheriv(
    "aes-256-cbc",
    Buffer.concat([first, second]),
    third,
  );

  return Buffer.concat([
    Buffer.from("Salted__", "latin1"),
    salt,
    cipher.update(text, "utf8"),
    cipher.final(),
  ]).toString("base64");
};

// What pg_restore writes of a table's data: its COPY, rows of tab-separated fields, and \. .
const tableData = (table, columns, rows) => {
  return [
    "--",
    `-- Data for Name: ${table}; Type: TABLE DATA; Schema: public; Owner: postgres`,
    "--",
    "",
    `COPY public.${/^[a-z_]+$/.test(table) ? table : `"${table}"`} (${columns
      .map((column) => {
        return /^[a-z_]+$/.test(column) ? column : `"${column}"`;
      })
      .join(", ")}) FROM stdin;`,
    ...rows.map((row) => {
      return row.join("\t");
    }),
    "\\.",
    "",
    "",
  ].join("\n");
};

const DUMP_HEADER = [
  "--",
  "-- PostgreSQL database dump",
  "--",
  "",
  "-- Dumped from database version 15.10",
  "-- Dumped by pg_dump version 15.10",
  "",
  "SET statement_timeout = 0;",
  "SET client_encoding = 'UTF8';",
  "SELECT pg_catalog.set_config('search_path', '', false);",
  "",
].join("\n");

const keyCheckData = (keyCheck) => {
  return tableData(
    KEY_CHECK_TABLE,
    ["_id", "createdAt", "updatedAt", "deletedAt", "version", "keyCheck"],
    [
      [
        "00000000-0000-0000-0000-000000000000",
        "2026-12-01 10:00:00.123+00",
        "2026-12-01 10:00:00.123+00",
        "\\N",
        "1",
        keyCheck,
      ],
    ],
  );
};

const globalConfigData = (credentials) => {
  return tableData(
    "GlobalConfig",
    ["_id", "createdAt", "smtpHost", "smtpPassword", "twilioAuthToken"],
    credentials.map((credential, index) => {
      return [
        `1111111${index}-0000-0000-0000-000000000000`,
        "2026-01-01 00:00:00+00",
        "smtp.example.com",
        credential,
        "\\N",
      ];
    }),
  );
};

const runScript = (input, secret) => {
  return spawnSync(process.execPath, [SCRIPT], {
    input: input,
    encoding: "utf8",
    env: Object.assign(
      { PATH: process.env.PATH },
      secret === undefined ? {} : { ENCRYPTION_SECRET: secret },
    ),
  });
};

describe("the restore's key check decrypts as OneUptime does", () => {
  test("a credential crypto-js encrypted reads with its key, and not with another", () => {
    expect(
      decryptStrict(CRYPTO_JS_CIPHERTEXT, passphraseOf("right-key")),
    ).toBe("smtp-password");
    expect(
      decryptStrict(CRYPTO_JS_CIPHERTEXT, passphraseOf("wrong-key")),
    ).toBe(null);
  });

  test("an empty ENCRYPTION_SECRET is OneUptime's: \"secret\"", () => {
    expect(passphraseOf("")).toEqual(passphraseOf("secret"));
    expect(passphraseOf(undefined)).toEqual(passphraseOf("secret"));
    expect(passphraseOf(" secret")).not.toEqual(passphraseOf("secret"));
  });

  test("what is not a value a key wrote reads as nothing, not as text", () => {
    const passphrase = passphraseOf("right-key");

    for (const value of [
      "",
      "smtp-password",
      "U2FsdGVkX1",
      CRYPTO_JS_CIPHERTEXT.slice(0, -4),
      `${CRYPTO_JS_CIPHERTEXT}\n`,
      Buffer.from("Not salted at all, 32 bytes long").toString("base64"),
      null,
    ]) {
      expect(decryptStrict(value, passphrase)).toBe(null);
    }
  });

  test("a wrong key reads none of 200 values, where the lenient read would give \"\"", () => {
    const passphrase = passphraseOf("wrong-key");

    for (let index = 0; index < 200; index++) {
      expect(
        decryptStrict(encrypt(`credential-${index}`, "right-key"), passphrase),
      ).toBe(null);
    }
  });
});

describe("it reads what pg_restore writes", () => {
  test("the key check, and the credentials of the other tables, whatever their order", () => {
    const keyCheck = encrypt(ENCRYPTION_KEY_CHECK_TEXT, "right-key");
    const dump = readDump(
      [
        DUMP_HEADER,
        globalConfigData([CRYPTO_JS_CIPHERTEXT, "\\N"]),
        keyCheckData(keyCheck),
        "--\n-- PostgreSQL database dump complete\n--\n",
      ].join(""),
    );

    expect(dump).toEqual({
      keyCheck: keyCheck,
      sample: [CRYPTO_JS_CIPHERTEXT],
    });
  });

  test("a backup made before the check: credentials only, at most MAX_SAMPLE", () => {
    const credentials = [];

    for (let index = 0; index < MAX_SAMPLE + 5; index++) {
      credentials.push(encrypt(`password-${index}`, "right-key"));
    }

    const dump = readDump(DUMP_HEADER + globalConfigData(credentials));

    expect(dump.keyCheck).toBe(null);
    expect(dump.sample).toEqual(credentials.slice(0, MAX_SAMPLE));
  });

  test("nothing, or a check that is NULL: no check and no credential", () => {
    expect(readDump("")).toEqual({ keyCheck: null, sample: [] });
    expect(readDump(DUMP_HEADER + keyCheckData("\\N"))).toEqual({
      keyCheck: null,
      sample: [],
    });
  });

  test("the tables restore.sh asks pg_restore for are those the server samples first", () => {
    expect(KEY_CHECK_TABLE).toBe("InstanceEncryptionKeyCheck");
    expect(SAMPLE_TABLES.length).toBeGreaterThan(0);
    expect(new Set(SAMPLE_TABLES).size).toBe(SAMPLE_TABLES.length);
  });
});

describe("what it answers", () => {
  const withCheck = (secret) => {
    return readDump(
      DUMP_HEADER +
        keyCheckData(encrypt(ENCRYPTION_KEY_CHECK_TEXT, secret)) +
        // A credential under another key says nothing once there is a check.
        globalConfigData([encrypt("password", "a-third-key")]),
    );
  };
  const withCredentials = (secrets) => {
    return readDump(
      DUMP_HEADER +
        globalConfigData(
          secrets.map((secret, index) => {
            return encrypt(`password-${index}`, secret);
          }),
        ),
    );
  };

  test("the check decides: its key matches, another does not", () => {
    expect(judge(withCheck("right-key"), "right-key").exitCode).toBe(
      EXIT_MATCHES,
    );
    expect(judge(withCheck("right-key"), "wrong-key")).toEqual({
      exitCode: EXIT_DOES_NOT_MATCH,
      line: "This backup's key check does not decrypt with ENCRYPTION_SECRET in config.env.",
    });
    // A check of another text is not a check this key wrote.
    expect(
      judge(
        { keyCheck: encrypt("something-else", "right-key"), sample: [] },
        "right-key",
      ).exitCode,
    ).toBe(EXIT_DOES_NOT_MATCH);
  });

  test("without a check, the credentials: all read matches, none read does not, some read cannot tell", () => {
    expect(
      judge(withCredentials(["right-key", "right-key"]), "right-key"),
    ).toEqual({
      exitCode: EXIT_MATCHES,
      line: "ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: the 2 stored credentials read decrypt with it.",
    });
    expect(
      judge(withCredentials(["right-key", "right-key"]), "wrong-key"),
    ).toEqual({
      exitCode: EXIT_DOES_NOT_MATCH,
      line: "None of the 2 stored credentials read from this backup decrypt with ENCRYPTION_SECRET in config.env.",
    });
    expect(
      judge(withCredentials(["right-key", "old-key", "right-key"]), "right-key"),
    ).toEqual({
      exitCode: EXIT_CANNOT_TELL,
      line: "1 of the 3 stored credentials read from this backup do not decrypt with ENCRYPTION_SECRET in config.env, and the others do: they will read as empty after the restore.",
    });
  });

  test("nothing to read: it cannot tell, and never says it matches", () => {
    expect(judge({ keyCheck: null, sample: [] }, "right-key")).toEqual({
      exitCode: EXIT_CANNOT_TELL,
      line: "This backup holds no key check and no stored credential to read, so it cannot say whether ENCRYPTION_SECRET in config.env is its key.",
    });
  });
});

describe("restore.sh runs it with config.env's ENCRYPTION_SECRET", () => {
  const dump =
    DUMP_HEADER +
    keyCheckData(encrypt(ENCRYPTION_KEY_CHECK_TEXT, "right-key")) +
    globalConfigData([CRYPTO_JS_CIPHERTEXT]);

  test("the backup's key: exit 0, and one line", () => {
    const result = runScript(dump, "right-key");

    expect(result.status).toBe(EXIT_MATCHES);
    expect(result.stdout).toBe(
      "ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: its key check decrypts with it.\n",
    );
  });

  test("another key: exit 3", () => {
    const result = runScript(dump, "wrong-key");

    expect(result.status).toBe(EXIT_DOES_NOT_MATCH);
    expect(result.stdout).toContain(
      "does not decrypt with ENCRYPTION_SECRET in config.env",
    );
  });

  test("no ENCRYPTION_SECRET is OneUptime's empty one, \"secret\"", () => {
    const shipped =
      DUMP_HEADER + keyCheckData(encrypt(ENCRYPTION_KEY_CHECK_TEXT, "secret"));

    expect(runScript(shipped, undefined).status).toBe(EXIT_MATCHES);
    expect(runScript(shipped, "").status).toBe(EXIT_MATCHES);
  });

  test("a dump pg_restore could not read - nothing on its standard input: exit 2", () => {
    const result = runScript("", "right-key");

    expect(result.status).toBe(EXIT_CANNOT_TELL);
    expect(result.stdout).toContain("cannot say whether ENCRYPTION_SECRET");
  });

  /*
   * With ENCRYPTION_SECRET_FILE in config.env (#12881), the app reads the
   * key from a file inside its container, such as a Docker secret, and
   * config.env holds none: a check with config.env's empty key would stop
   * every restore. It cannot tell instead, and says why: restore.sh then
   * reminds, and goes on.
   */
  test("with the key in the file ENCRYPTION_SECRET_FILE names: exit 2, naming the file", () => {
    const result = spawnSync(process.execPath, [SCRIPT], {
      input: dump,
      encoding: "utf8",
      env: {
        PATH: process.env.PATH,
        ENCRYPTION_SECRET: "",
        ENCRYPTION_SECRET_FILE: "/run/secrets/encryption_secret",
      },
    });

    expect(result.status).toBe(EXIT_CANNOT_TELL);
    expect(result.stdout).toBe(
      "ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE in config.env names, inside OneUptime's containers, so this backup's key was not checked: make sure that file holds the key of the installation that made this backup.\n",
    );
  });

  test("keyFileAnswer is null without ENCRYPTION_SECRET_FILE, or with it empty", () => {
    expect(keyFileAnswer({ ENCRYPTION_SECRET: "right-key" })).toBeNull();
    expect(keyFileAnswer({ ENCRYPTION_SECRET_FILE: "  " })).toBeNull();
    expect(
      keyFileAnswer({ ENCRYPTION_SECRET_FILE: " /run/secrets/key " }).exitCode,
    ).toBe(EXIT_CANNOT_TELL);
  });
});
