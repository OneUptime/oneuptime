"use strict";

/**
 * Scripts/Install/EncryptionKeyCheck.js: whether ENCRYPTION_SECRET is the
 * key a backup was encrypted with, asked by restore.sh before anything is
 * dropped (#12874).
 *
 * It reads what `pg_restore --data-only --table=...` writes of the dump on
 * its standard input, and answers 0 (the key check, or the credentials,
 * decrypt with the keys in config.env), 3 (they do not: restore.sh stops),
 * 4 (a backup made during a rotation of ENCRYPTION_SECRET, and config.env
 * holds only one of its two keys: restore.sh stops) or 2 (it cannot tell).
 * packages/Common's InstanceEncryptionKeyCheckService tests hold it to the
 * server's own encryption; these hold it to the format pg_restore writes
 * and to its answers.
 */

const crypto = require("crypto");
const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT = path.resolve(
  REPO_ROOT,
  "Scripts",
  "Install",
  "EncryptionKeyCheck.js",
);
const {
  ENCRYPTION_KEY_CHECK_TEXT,
  KEY_CHECK_TABLE,
  ROTATION_KEY_CHECK_COLUMN,
  PENDING_REHASH_TABLE,
  SAMPLE_TABLES,
  MAX_SAMPLE,
  EXIT_MATCHES,
  EXIT_CANNOT_TELL,
  EXIT_DOES_NOT_MATCH,
  EXIT_NEEDS_BOTH_KEYS,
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

/*
 * The key check's row. `rotationKeyCheck` is the column a rotation of
 * ENCRYPTION_SECRET writes (#12875): left out, the row is a backup's from
 * before that column; null is the column with nothing in it.
 */
const keyCheckData = (keyCheck, rotationKeyCheck) => {
  const withRotation = rotationKeyCheck !== undefined;

  return tableData(
    KEY_CHECK_TABLE,
    [
      "_id",
      "createdAt",
      "updatedAt",
      "deletedAt",
      "version",
      "keyCheck",
      ...(withRotation ? ["rotationKeyCheck"] : []),
    ],
    [
      [
        "00000000-0000-0000-0000-000000000000",
        "2026-12-01 10:00:00.123+00",
        "2026-12-01 10:00:00.123+00",
        "\\N",
        "1",
        keyCheck,
        ...(withRotation
          ? [rotationKeyCheck === null ? "\\N" : rotationKeyCheck]
          : []),
      ],
    ],
  );
};

// The rotation's list of credentials not hashed again yet, `count` rows of it.
const pendingRehashData = (count) => {
  const rows = [];

  for (let index = 0; index < count; index++) {
    rows.push([
      `2222222${index % 10}-0000-0000-0000-00000000000${index % 10}`,
      "2026-12-01 10:00:00+00",
      "2026-12-01 10:00:00+00",
      "\\N",
      "1",
      "\\N",
      "\\N",
      "\\N",
      "\\N",
      "\\N",
      "\\N",
      index % 2 === 0 ? "User" : "ApiKey",
      index % 2 === 0 ? "password" : "apiKey",
      `3333333${index % 10}-0000-0000-0000-00000000000${index % 10}`,
    ]);
  }

  return tableData(
    PENDING_REHASH_TABLE,
    [
      "_id",
      "createdAt",
      "updatedAt",
      "deletedAt",
      "version",
      "createdByActorType",
      "createdByActorId",
      "lastModifiedAt",
      "lastModifiedByActorType",
      "lastModifiedByActorId",
      "lastModifiedByUserId",
      "credentialTable",
      "credentialColumn",
      "credentialId",
    ],
    rows,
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

const runScript = (input, secret, previousSecret) => {
  return spawnSync(process.execPath, [SCRIPT], {
    input: input,
    encoding: "utf8",
    env: Object.assign(
      { PATH: process.env.PATH },
      secret === undefined ? {} : { ENCRYPTION_SECRET: secret },
      previousSecret === undefined
        ? {}
        : { ENCRYPTION_SECRET_PREVIOUS: previousSecret },
    ),
  });
};

describe("the restore's key check decrypts as OneUptime does", () => {
  test("a credential crypto-js encrypted reads with its key, and not with another", () => {
    expect(decryptStrict(CRYPTO_JS_CIPHERTEXT, passphraseOf("right-key"))).toBe(
      "smtp-password",
    );
    expect(decryptStrict(CRYPTO_JS_CIPHERTEXT, passphraseOf("wrong-key"))).toBe(
      null,
    );
  });

  test('an empty ENCRYPTION_SECRET is OneUptime\'s: "secret"', () => {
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

  test('a wrong key reads none of 200 values, where the lenient read would give ""', () => {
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
      rotationKeyCheck: null,
      hasRotationColumn: false,
      pendingRehash: 0,
      sample: [CRYPTO_JS_CIPHERTEXT],
    });
  });

  test("the key check of a rotation, and how many credentials its list holds, never as credentials (#13025)", () => {
    const keyCheck = encrypt(ENCRYPTION_KEY_CHECK_TEXT, "old-key");
    const rotationKeyCheck = encrypt(ENCRYPTION_KEY_CHECK_TEXT, "new-key");
    const dump = readDump(
      [
        DUMP_HEADER,
        keyCheckData(keyCheck, rotationKeyCheck),
        pendingRehashData(3),
        globalConfigData([CRYPTO_JS_CIPHERTEXT]),
      ].join(""),
    );

    expect(dump).toEqual({
      keyCheck: keyCheck,
      rotationKeyCheck: rotationKeyCheck,
      hasRotationColumn: true,
      pendingRehash: 3,
      sample: [CRYPTO_JS_CIPHERTEXT],
    });
    // No rotation yet: the column is there, and empty.
    expect(
      readDump(
        DUMP_HEADER + keyCheckData(keyCheck, null) + pendingRehashData(0),
      ),
    ).toEqual({
      keyCheck: keyCheck,
      rotationKeyCheck: null,
      hasRotationColumn: true,
      pendingRehash: 0,
      sample: [],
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
    const nothing = {
      keyCheck: null,
      rotationKeyCheck: null,
      hasRotationColumn: false,
      pendingRehash: 0,
      sample: [],
    };

    expect(readDump("")).toEqual(nothing);
    expect(readDump(DUMP_HEADER + keyCheckData("\\N"))).toEqual(nothing);
  });

  test("the tables restore.sh asks pg_restore for are those the server samples first", () => {
    expect(KEY_CHECK_TABLE).toBe("InstanceEncryptionKeyCheck");
    expect(SAMPLE_TABLES.length).toBeGreaterThan(0);
    expect(new Set(SAMPLE_TABLES).size).toBe(SAMPLE_TABLES.length);
    expect(SAMPLE_TABLES).not.toContain(PENDING_REHASH_TABLE);
  });

  // Rust's rehash_on_use & ou-ops encryption_secret name them so (#12875).
  test("the rotation's key check and list are where a rotation writes them", () => {
    expect(
      fs.readFileSync(
        path.join(REPO_ROOT, "rust/crates/ou-db-pg/src/rehash_on_use.rs"),
        "utf8",
      ),
    ).toContain(
      `pub const PENDING_REHASH_TABLE: &str = "${PENDING_REHASH_TABLE}";`,
    );
    const rotation = fs.readFileSync(
      path.join(REPO_ROOT, "rust/crates/ou-ops/src/encryption_secret.rs"),
      "utf8",
    );
    expect(rotation).toContain(
      `INSERT INTO "${KEY_CHECK_TABLE}" ("_id", "keyCheck", "${ROTATION_KEY_CHECK_COLUMN}", "version")`,
    );
    expect(rotation).toContain(
      `ON CONFLICT ("_id") DO UPDATE SET "${ROTATION_KEY_CHECK_COLUMN}" = EXCLUDED."${ROTATION_KEY_CHECK_COLUMN}"`,
    );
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
      judge(
        withCredentials(["right-key", "old-key", "right-key"]),
        "right-key",
      ),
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

/*
 * A rotation of ENCRYPTION_SECRET (#12875) runs OneUptime with the new key
 * as ENCRYPTION_SECRET and the one it replaces as ENCRYPTION_SECRET_PREVIOUS,
 * and encrypts the data again table by table. It writes the key check with
 * the new key only once it has finished; meanwhile rotationKeyCheck holds
 * the new one. A backup made in between holds values under both keys, and
 * restores with both, as OneUptime reads it (#13025).
 */
describe("a backup made during a rotation of ENCRYPTION_SECRET (#13025)", () => {
  const OLD = "old-key";
  const NEW = "new-key";
  const checkOf = (secret) => {
    return encrypt(ENCRYPTION_KEY_CHECK_TEXT, secret);
  };
  // A backup's dump: its key check, its rotation's (if any), and the rotation's list.
  const backup = (keyCheck, rotationKeyCheck, pendingRehash) => {
    return readDump(
      DUMP_HEADER +
        keyCheckData(
          checkOf(keyCheck),
          rotationKeyCheck ? checkOf(rotationKeyCheck) : null,
        ) +
        pendingRehashData(pendingRehash || 0),
    );
  };
  const BOTH_KEYS =
    "OneUptime reads the backup while both keys are set: keep both set, and once the restore is done, run npm run rotate-encryption-secret -- --apply, which encrypts again with ENCRYPTION_SECRET what the restored data holds under ENCRYPTION_SECRET_PREVIOUS.";

  test("made during the rotation, onto the config.env that has both keys: it matches, and says to keep both", () => {
    expect(judge(backup(OLD, NEW), NEW, OLD)).toEqual({
      exitCode: EXIT_MATCHES,
      line: `This backup was made during a rotation of ENCRYPTION_SECRET, and config.env holds both of its keys: its key check decrypts with ENCRYPTION_SECRET_PREVIOUS, the key the rotation replaced, and the rotation's key check with ENCRYPTION_SECRET, the key it went to. ${BOTH_KEYS}`,
    });
  });

  test("with only the key the rotation replaced as ENCRYPTION_SECRET - what restore.sh used to advise: it needs both keys, as what was encrypted again would read as empty", () => {
    const line =
      "This backup was made during a rotation of ENCRYPTION_SECRET, and config.env does not hold the key the rotation went to: its key check decrypts with ENCRYPTION_SECRET in config.env, the key the rotation replaced, and the rotation's key check with no key in config.env. What the rotation had already encrypted again would read as empty.";

    expect(judge(backup(OLD, NEW), OLD)).toEqual({
      exitCode: EXIT_NEEDS_BOTH_KEYS,
      line: line,
    });
    expect(judge(backup(OLD, NEW), OLD, "a-third-key").exitCode).toBe(
      EXIT_NEEDS_BOTH_KEYS,
    );
  });

  test("with only the key the rotation went to: it needs both keys, as what was not encrypted again yet would read as empty", () => {
    expect(judge(backup(OLD, NEW), NEW)).toEqual({
      exitCode: EXIT_NEEDS_BOTH_KEYS,
      line: "This backup was made during a rotation of ENCRYPTION_SECRET, and config.env does not hold the key the rotation replaced: the rotation's key check decrypts with ENCRYPTION_SECRET in config.env, the key it went to, and its key check with no key in config.env. What the rotation had not encrypted again yet would read as empty.",
    });
    expect(judge(backup(OLD, NEW), NEW, "a-third-key").exitCode).toBe(
      EXIT_NEEDS_BOTH_KEYS,
    );
  });

  test("a backup of the key config.env holds as ENCRYPTION_SECRET_PREVIOUS: it matches, saying which key, and that both stay", () => {
    expect(judge(backup(OLD), NEW, OLD)).toEqual({
      exitCode: EXIT_MATCHES,
      line: `ENCRYPTION_SECRET_PREVIOUS in config.env is the key this backup was encrypted with: its key check decrypts with it. ${BOTH_KEYS}`,
    });
    // A backup from before the rotation column, the same.
    expect(
      judge(readDump(DUMP_HEADER + keyCheckData(checkOf(OLD))), NEW, OLD)
        .exitCode,
    ).toBe(EXIT_MATCHES);
  });

  test("a rotation that had finished reads with its new key, as any backup", () => {
    expect(judge(backup(NEW, NEW), NEW)).toEqual({
      exitCode: EXIT_MATCHES,
      line: "ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: its key check decrypts with it.",
    });
  });

  test("neither key: it does not match, naming both, and what a rotation needs", () => {
    expect(judge(backup(OLD, NEW), "a-third-key", "a-fourth-key")).toEqual({
      exitCode: EXIT_DOES_NOT_MATCH,
      line: "This backup's key check decrypts with neither ENCRYPTION_SECRET nor ENCRYPTION_SECRET_PREVIOUS in config.env. The installation that made it had begun a rotation of ENCRYPTION_SECRET: if the rotation had not finished, the backup needs ENCRYPTION_SECRET_PREVIOUS too, as that installation had it.",
    });
    expect(judge(backup(OLD), "a-third-key")).toEqual({
      exitCode: EXIT_DOES_NOT_MATCH,
      line: "This backup's key check does not decrypt with ENCRYPTION_SECRET in config.env.",
    });
  });

  test("ENCRYPTION_SECRET_PREVIOUS empty, or ENCRYPTION_SECRET itself, is no key, as OneUptime reads it", () => {
    for (const previous of ["", NEW, undefined]) {
      expect(judge(backup(OLD), NEW, previous).exitCode).toBe(
        EXIT_DOES_NOT_MATCH,
      );
    }

    // An empty ENCRYPTION_SECRET is "secret", and so is no previous key.
    expect(judge(backup("secret"), "", "secret")).toEqual({
      exitCode: EXIT_MATCHES,
      line: "ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: its key check decrypts with it.",
    });
  });

  test("credentials not hashed again yet: ENCRYPTION_SECRET_PREVIOUS must stay set after the restore, or be set", () => {
    const listed =
      "This backup lists 3 passwords, API keys or tokens not presented since its rotation of ENCRYPTION_SECRET began, which may still be hashed with the key that rotation replaced:";

    // Made after the re-encryption, before ENCRYPTION_SECRET_PREVIOUS was taken out.
    expect(judge(backup(NEW, NEW, 3), NEW, OLD)).toEqual({
      exitCode: EXIT_MATCHES,
      line: `ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: its key check decrypts with it.\n${listed} keep ENCRYPTION_SECRET_PREVIOUS set to that key after the restore, until npm run rotate-encryption-secret lists nothing left to hash again (or you have reissued what it lists).`,
    });
    // restore.sh starts OneUptime on it, which, without the key, ends the rotation (#13025).
    expect(judge(backup(NEW, NEW, 3), NEW)).toEqual({
      exitCode: EXIT_MATCHES,
      line: `ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: its key check decrypts with it.\n${listed} each is refused, and a user signs in only after resetting their password, unless ENCRYPTION_SECRET_PREVIOUS in config.env is set to that key before the restore, and kept until npm run rotate-encryption-secret lists nothing left to hash again. OneUptime, started on the backup without it, ends the rotation and empties the list.`,
    });
    expect(judge(backup(OLD, NEW, 1), NEW, OLD).line).toContain(
      "\nThis backup lists 1 password, API key or token not presented since its rotation of ENCRYPTION_SECRET began,",
    );
    // Not when it stops: the keys come first.
    expect(judge(backup(OLD, NEW, 3), NEW).line).not.toContain(
      "This backup lists",
    );
  });

  /*
   * Once OneUptime has started without ENCRYPTION_SECRET_PREVIOUS after the
   * rotation finished, the rotation has ended: the list is empty and the
   * rotation's key check gone (RotationEnd). A backup made from then on is
   * a backup of the new key, and asks for no retired key.
   */
  test("a backup made after its rotation ended says nothing of the list, nor of the rotation (#13025)", () => {
    const plain =
      "ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: its key check decrypts with it.";
    const afterTheEnd = backup(NEW, null, 0);

    expect(afterTheEnd.rotationKeyCheck).toBeNull();
    expect(afterTheEnd.pendingRehash).toBe(0);
    expect(judge(afterTheEnd, NEW)).toEqual({
      exitCode: EXIT_MATCHES,
      line: plain,
    });
    expect(judge(afterTheEnd, NEW, OLD)).toEqual({
      exitCode: EXIT_MATCHES,
      line: plain,
    });

    // As restore.sh runs it: one line, and on.
    const restored = runScript(
      DUMP_HEADER + keyCheckData(checkOf(NEW), null) + pendingRehashData(0),
      NEW,
    );

    expect(restored.status).toBe(EXIT_MATCHES);
    expect(restored.stdout).toBe(`${plain}\n`);

    // Made before the end, in the rotation's last phase: it still asks.
    expect(judge(backup(NEW, NEW, 3), NEW).line).toContain(
      "\nThis backup lists 3 passwords, API keys or tokens",
    );
  });

  test("without a check, a credential either key reads reads", () => {
    const credentials = (secrets) => {
      return readDump(
        DUMP_HEADER +
          globalConfigData(
            secrets.map((secret, index) => {
              return encrypt(`password-${index}`, secret);
            }),
          ),
      );
    };

    expect(judge(credentials([NEW, OLD, NEW]), NEW, OLD)).toEqual({
      exitCode: EXIT_MATCHES,
      line: `The 3 stored credentials read from this backup decrypt with the keys in config.env, 1 of them only with ENCRYPTION_SECRET_PREVIOUS. ${BOTH_KEYS}`,
    });
    expect(judge(credentials([NEW, NEW]), NEW, OLD).line).toBe(
      "ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: the 2 stored credentials read decrypt with it.",
    );
    expect(judge(credentials([OLD, OLD]), NEW, "a-third-key")).toEqual({
      exitCode: EXIT_DOES_NOT_MATCH,
      line: "None of the 2 stored credentials read from this backup decrypt with ENCRYPTION_SECRET or ENCRYPTION_SECRET_PREVIOUS in config.env.",
    });
    expect(judge(credentials([NEW, "a-third-key"]), NEW, OLD)).toEqual({
      exitCode: EXIT_CANNOT_TELL,
      line: "1 of the 2 stored credentials read from this backup do not decrypt with ENCRYPTION_SECRET or ENCRYPTION_SECRET_PREVIOUS in config.env, and the others do: they will read as empty after the restore.",
    });
  });

  /*
   * restore.sh --rollback (#12887) restores a backup for the release that
   * made it, and that release reads it. One from before rotations - its
   * backup has no rotationKeyCheck column - reads ENCRYPTION_SECRET only:
   * a backup only ENCRYPTION_SECRET_PREVIOUS reads would start it with a
   * key it cannot read, so the check tries ENCRYPTION_SECRET only, as it
   * did before.
   */
  test("going back to a release from before rotations, ENCRYPTION_SECRET only, as that release reads it", () => {
    const beforeRotations = readDump(DUMP_HEADER + keyCheckData(checkOf(OLD)));

    expect(judge(beforeRotations, NEW, OLD, { rollback: true })).toEqual({
      exitCode: EXIT_DOES_NOT_MATCH,
      line: "This backup's key check does not decrypt with ENCRYPTION_SECRET in config.env. The release this rollback goes back to is from before rotations of ENCRYPTION_SECRET, and reads ENCRYPTION_SECRET only: ENCRYPTION_SECRET_PREVIOUS was not tried.",
    });
    expect(judge(beforeRotations, OLD, NEW, { rollback: true })).toEqual({
      exitCode: EXIT_MATCHES,
      line: "ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: its key check decrypts with it.",
    });
    // A release that knows rotations reads both; so does the installed one.
    expect(judge(backup(OLD), NEW, OLD, { rollback: true }).exitCode).toBe(
      EXIT_MATCHES,
    );
    expect(judge(beforeRotations, NEW, OLD).exitCode).toBe(EXIT_MATCHES);
    expect(judge(beforeRotations, NEW, OLD, { rollback: false }).exitCode).toBe(
      EXIT_MATCHES,
    );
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

  test("and its ENCRYPTION_SECRET_PREVIOUS: a backup made during a rotation matches with both keys, and needs both, exit 4 (#13025)", () => {
    const duringRotation =
      DUMP_HEADER +
      keyCheckData(
        encrypt(ENCRYPTION_KEY_CHECK_TEXT, "old-key"),
        encrypt(ENCRYPTION_KEY_CHECK_TEXT, "new-key"),
      ) +
      pendingRehashData(2);
    const both = runScript(duringRotation, "new-key", "old-key");

    expect(both.status).toBe(EXIT_MATCHES);
    expect(both.stdout).toContain(
      "This backup was made during a rotation of ENCRYPTION_SECRET, and config.env holds both of its keys:",
    );
    expect(both.stdout).toContain("\nThis backup lists 2 passwords,");
    expect(runScript(duringRotation, "old-key").status).toBe(
      EXIT_NEEDS_BOTH_KEYS,
    );
    expect(runScript(duringRotation, "new-key").status).toBe(
      EXIT_NEEDS_BOTH_KEYS,
    );
  });

  test("--rollback, for a release from before rotations: ENCRYPTION_SECRET only", () => {
    const beforeRotations =
      DUMP_HEADER + keyCheckData(encrypt(ENCRYPTION_KEY_CHECK_TEXT, "old-key"));
    const rollback = spawnSync(process.execPath, [SCRIPT, "--rollback"], {
      input: beforeRotations,
      encoding: "utf8",
      env: {
        PATH: process.env.PATH,
        ENCRYPTION_SECRET: "new-key",
        ENCRYPTION_SECRET_PREVIOUS: "old-key",
      },
    });

    expect(rollback.status).toBe(EXIT_DOES_NOT_MATCH);
    expect(rollback.stdout).toContain(
      "ENCRYPTION_SECRET_PREVIOUS was not tried.",
    );
    expect(runScript(beforeRotations, "new-key", "old-key").status).toBe(
      EXIT_MATCHES,
    );
  });

  test('no ENCRYPTION_SECRET is OneUptime\'s empty one, "secret"', () => {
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

  test("keyFileAnswer is null without ENCRYPTION_SECRET_FILE or ENCRYPTION_SECRET_PREVIOUS_FILE, or with them empty", () => {
    expect(keyFileAnswer({ ENCRYPTION_SECRET: "right-key" })).toBeNull();
    expect(
      keyFileAnswer({
        ENCRYPTION_SECRET_FILE: "  ",
        ENCRYPTION_SECRET_PREVIOUS_FILE: "  ",
      }),
    ).toBeNull();
    expect(
      keyFileAnswer({ ENCRYPTION_SECRET_FILE: " /run/secrets/key " }).exitCode,
    ).toBe(EXIT_CANNOT_TELL);
  });

  test("with ENCRYPTION_SECRET_PREVIOUS_FILE set, alone or alongside ENCRYPTION_SECRET_FILE: exit 2, naming the file(s) (#13039)", () => {
    const previousOnly = spawnSync(process.execPath, [SCRIPT], {
      input: dump,
      encoding: "utf8",
      env: {
        PATH: process.env.PATH,
        ENCRYPTION_SECRET: "new-key",
        ENCRYPTION_SECRET_PREVIOUS_FILE:
          "/run/secrets/encryption_secret_previous",
      },
    });

    expect(previousOnly.status).toBe(EXIT_CANNOT_TELL);
    expect(previousOnly.stdout).toBe(
      "ENCRYPTION_SECRET_PREVIOUS is read from /run/secrets/encryption_secret_previous, the file ENCRYPTION_SECRET_PREVIOUS_FILE in config.env names, inside OneUptime's containers, so this backup's keys were not checked: make sure ENCRYPTION_SECRET and that file hold the keys of the installation that made this backup.\n",
    );

    const bothFiles = spawnSync(process.execPath, [SCRIPT], {
      input: dump,
      encoding: "utf8",
      env: {
        PATH: process.env.PATH,
        ENCRYPTION_SECRET_FILE: "/run/secrets/encryption_secret",
        ENCRYPTION_SECRET_PREVIOUS_FILE:
          "/run/secrets/encryption_secret_previous",
      },
    });

    expect(bothFiles.status).toBe(EXIT_CANNOT_TELL);
    expect(bothFiles.stdout).toBe(
      "ENCRYPTION_SECRET is read from /run/secrets/encryption_secret (ENCRYPTION_SECRET_FILE) and ENCRYPTION_SECRET_PREVIOUS from /run/secrets/encryption_secret_previous (ENCRYPTION_SECRET_PREVIOUS_FILE) inside OneUptime's containers, so this backup's keys were not checked: make sure those files hold the keys of the installation that made this backup.\n",
    );
  });
});
