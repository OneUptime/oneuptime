// Says whether config.env's ENCRYPTION_SECRET is the key a backup was encrypted with (restore.sh calls it).

const crypto = require("crypto");

/*
 * WHY
 *
 * ENCRYPTION_SECRET encrypts every credential OneUptime stores and keys the
 * hash every API, probe and ingestion key is found by. A backup restored
 * onto a server whose config.env holds another value reads its credentials
 * as empty, fails every password sign-in and refuses every key, and the app
 * then will not start (#12874). restore.sh used to end with a reminder to
 * check it. Now it asks this first, before anything is dropped, and stops
 * when the answer is no.
 *
 * A rotation of ENCRYPTION_SECRET (#12875, npm run rotate-encryption-secret)
 * runs OneUptime with the new key as ENCRYPTION_SECRET and the one it
 * replaces as ENCRYPTION_SECRET_PREVIOUS, and OneUptime reads what either
 * one encrypted. So does this, as PreviousEncryptionSecret reads it: unset,
 * empty, or the same as ENCRYPTION_SECRET, there is no previous key. A
 * backup made while the data was encrypted again holds values under both
 * keys, and restores with both (#13025): with one of them only, what the
 * other encrypted would read as empty.
 *
 * WHAT IT READS
 *
 * What pg_restore writes of a few tables of the dump, on its standard input:
 *
 *   docker run ... pg_restore --data-only --file=-
 *     --table=InstanceEncryptionKeyCheck
 *     --table=EncryptionSecretPendingRehash --table=GlobalConfig ...
 *     <the dump> | node Scripts/Install/EncryptionKeyCheck.js
 *
 *   - the key check (InstanceEncryptionKeyCheck.keyCheck): a known text
 *     OneUptime encrypted with its key. It says yes or no for certain. A
 *     rotation writes it again with the new key once it has finished.
 *   - the rotation's key check (rotationKeyCheck): the same text, encrypted
 *     with the key a rotation went to, written when it began. Under another
 *     key than the check, the rotation had not finished.
 *   - how many credentials the rotation's list holds
 *     (EncryptionSecretPendingRehash): passwords, API keys and tokens kept
 *     only as a hash of the key it replaced, and not presented since it
 *     began. Each works only while ENCRYPTION_SECRET_PREVIOUS is that key.
 *     The rotation ends when OneUptime starts without that key once it has
 *     finished: the list is emptied and the rotation's key check cleared
 *     (RotationEnd, #13025), so a backup made after that lists none.
 *   - for a backup made before the check, the credentials of the tables
 *     given (a value that starts with ENCRYPTED_VALUE_PREFIX): each must
 *     decrypt to text with a key. A wrong key reads most of them as empty
 *     with the lenient decryption OneUptime used to read them with, so they
 *     are read here strictly, as SaltedAES.decryptStrict does: whole blocks,
 *     the padding OpenSSL checks, and UTF-8.
 *
 * It decrypts as Common/Server/Utils/Encryption does (salted AES-256-CBC,
 * OpenSSL's EVP_BytesToKey with MD5, the passphrase the hex SHA-256 of
 * ENCRYPTION_SECRET, which is "secret" when it is empty), and nothing is
 * written anywhere.
 *
 * WHAT IT ANSWERS: its exit status, and a line (a second one when the
 * rotation's list holds credentials, and the restore goes on).
 *
 *   0  the keys in config.env read the backup: its check decrypts with
 *      ENCRYPTION_SECRET or ENCRYPTION_SECRET_PREVIOUS, the line says which,
 *      and a backup made during a rotation finds both of its keys.
 *   3  they do not - the check decrypts with neither, or none of the
 *      credentials read do: restore.sh stops.
 *   4  the backup was made during a rotation, and config.env holds only one
 *      of its two keys: restore.sh stops.
 *   2  it cannot tell: the backup holds no check and no credential, or the
 *      keys read some of its credentials and not the others, or config.env
 *      has the app read the key from a file (ENCRYPTION_SECRET_FILE).
 *
 * restore.sh runs it through Scripts/Install/WithConfig.sh, so config.env's
 * settings are in its environment. With --rollback (restore.sh --rollback),
 * the release that made the backup is the one that reads it: one from
 * before rotations reads ENCRYPTION_SECRET only, and so does the check.
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts.
 */

// What the check holds once decrypted: Common/Server/Utils/EncryptionKeyCheck's ENCRYPTION_KEY_CHECK_TEXT.
const ENCRYPTION_KEY_CHECK_TEXT = "oneuptime-encryption-key-check";

// The table and columns the checks are kept in.
const KEY_CHECK_TABLE = "InstanceEncryptionKeyCheck";
const KEY_CHECK_COLUMN = "keyCheck";
const ROTATION_KEY_CHECK_COLUMN = "rotationKeyCheck";

// The rotation's list of credentials not hashed again yet (Common/Server/Utils/EncryptionSecretRotation/RotationTables).
const PENDING_REHASH_TABLE = "EncryptionSecretPendingRehash";

/*
 * The tables restore.sh has pg_restore write besides the check, each in a
 * --table of its own, for a backup made before it: small ones whose
 * credentials are often set, the first tables
 * InstanceEncryptionKeyCheckService samples. Tests/Ops holds restore.sh's
 * list to this one.
 */
const SAMPLE_TABLES = [
  "GlobalConfig",
  "ProjectSMTPConfig",
  "ProjectCallSMSConfig",
  "Probe",
  "TelemetryIngestionKey",
  "ProjectOIDC",
  "GlobalOIDC",
  "WorkflowVariable",
  "MonitorSecret",
];

// How many credentials of those tables are read, at most.
const MAX_SAMPLE = 24;

// Common/Types/Database/EncryptedValue's ENCRYPTED_VALUE_PREFIX: "Salted__" in base64.
const ENCRYPTED_VALUE_PREFIX = "U2FsdGVkX1";

const EXIT_MATCHES = 0;
const EXIT_CANNOT_TELL = 2;
const EXIT_DOES_NOT_MATCH = 3;
const EXIT_NEEDS_BOTH_KEYS = 4;

// The names config.env gives the keys.
const SECRET = "ENCRYPTION_SECRET";
const PREVIOUS_SECRET = "ENCRYPTION_SECRET_PREVIOUS";

// What to do with a backup the previous key reads: OneUptime reads it with both keys.
const KEEP_BOTH_KEYS =
  "OneUptime reads the backup while both keys are set: keep both set, and once the restore is done, run npm run rotate-encryption-secret -- --apply, which encrypts again with ENCRYPTION_SECRET what the restored data holds under ENCRYPTION_SECRET_PREVIOUS.";

const SALTED_HEADER = Buffer.from("Salted__", "latin1");
const SALT_LENGTH = 8;
const BLOCK_LENGTH = 16;
const KEY_LENGTH = 32;
const CANONICAL_BASE64 = /^[A-Za-z0-9+/]+={0,2}$/;

// The passphrase Encryption derives from ENCRYPTION_SECRET.
const passphraseOf = (secret) => {
  return Buffer.from(
    crypto
      .createHash("sha256")
      .update(secret || "secret", "utf8")
      .digest("hex"),
    "utf8",
  );
};

const md5 = (data) => {
  return crypto.createHash("md5").update(data).digest();
};

/*
 * Pure: the text `ciphertext` decrypts to with `passphrase`, read strictly,
 * or null when it is not a value that passphrase encrypted.
 */
const decryptStrict = (ciphertext, passphrase) => {
  if (
    typeof ciphertext !== "string" ||
    ciphertext.length % 4 !== 0 ||
    !CANONICAL_BASE64.test(ciphertext)
  ) {
    return null;
  }

  const data = Buffer.from(ciphertext, "base64");
  const ciphertextStart = SALTED_HEADER.length + SALT_LENGTH;
  const ciphertextLength = data.length - ciphertextStart;

  if (
    ciphertextLength <= 0 ||
    ciphertextLength % BLOCK_LENGTH !== 0 ||
    !data.subarray(0, SALTED_HEADER.length).equals(SALTED_HEADER)
  ) {
    return null;
  }

  try {
    const salt = data.subarray(SALTED_HEADER.length, ciphertextStart);
    const first = md5(Buffer.concat([passphrase, salt]));
    const second = md5(Buffer.concat([first, passphrase, salt]));
    const third = md5(Buffer.concat([second, passphrase, salt]));
    const decipher = crypto.createDecipheriv(
      "aes-256-cbc",
      Buffer.concat([first, second], KEY_LENGTH),
      third,
    );
    const plain = Buffer.concat([
      decipher.update(data.subarray(ciphertextStart)),
      decipher.final(),
    ]);

    return new TextDecoder("utf-8", { fatal: true }).decode(plain);
  } catch (_error) {
    return null;
  }
};

const unquote = (name) => {
  const trimmed = String(name || "").trim();

  return trimmed.length > 1 && trimmed[0] === '"' && trimmed.endsWith('"')
    ? trimmed.slice(1, -1).replace(/""/g, '"')
    : trimmed;
};

// COPY public."Table" ("_id", "keyCheck") FROM stdin;
const COPY_LINE = /^COPY\s+(.+?)\s*\((.*)\)\s+FROM\s+stdin;\s*$/;

const isValue = (field) => {
  return Boolean(field) && field !== "\\N";
};

/*
 * Pure: what pg_restore's script says - the key check, when the backup holds
 * one, and its rotation's, whether its release had rotations at all (the
 * key check's table has the column), how many rows the rotation's list
 * holds, and the credentials of the other tables, at most MAX_SAMPLE:
 * { keyCheck: string | null, rotationKeyCheck: string | null,
 *   hasRotationColumn: boolean, pendingRehash: number,
 *   sample: Array<string> }.
 */
const readDump = (script) => {
  let keyCheck = null;
  let rotationKeyCheck = null;
  let hasRotationColumn = false;
  let pendingRehash = 0;
  const sample = [];
  let table = null;
  let columns = [];

  for (const line of String(script || "").split("\n")) {
    if (table === null) {
      const copy = COPY_LINE.exec(line);

      if (copy) {
        const names = copy[1].split(".");
        table = unquote(names[names.length - 1]);
        columns = copy[2].split(",").map(unquote);

        if (table === KEY_CHECK_TABLE) {
          hasRotationColumn = columns.indexOf(ROTATION_KEY_CHECK_COLUMN) !== -1;
        }
      }

      continue;
    }

    if (line === "\\.") {
      table = null;
      continue;
    }

    const fields = line.split("\t");

    if (table === KEY_CHECK_TABLE) {
      const field = fields[columns.indexOf(KEY_CHECK_COLUMN)];

      if (keyCheck === null && isValue(field)) {
        const rotationField =
          fields[columns.indexOf(ROTATION_KEY_CHECK_COLUMN)];

        keyCheck = field;
        rotationKeyCheck = isValue(rotationField) ? rotationField : null;
      }

      continue;
    }

    if (table === PENDING_REHASH_TABLE) {
      if (line) {
        pendingRehash++;
      }

      continue;
    }

    for (const field of fields) {
      if (
        sample.length < MAX_SAMPLE &&
        field.startsWith(ENCRYPTED_VALUE_PREFIX)
      ) {
        sample.push(field);
      }
    }
  }

  return {
    keyCheck: keyCheck,
    rotationKeyCheck: rotationKeyCheck,
    hasRotationColumn: hasRotationColumn,
    pendingRehash: pendingRehash,
    sample: sample,
  };
};

/*
 * Pure: the keys config.env holds, as OneUptime reads them: ENCRYPTION_SECRET
 * ("secret" when empty), then ENCRYPTION_SECRET_PREVIOUS unless it is unset,
 * empty, or ENCRYPTION_SECRET itself (PreviousEncryptionSecret).
 */
const keysOf = (secret, previousSecret) => {
  const keys = [{ name: SECRET, passphrase: passphraseOf(secret) }];
  const previous = typeof previousSecret === "string" ? previousSecret : "";

  if (previous && previous !== (secret || "secret")) {
    keys.push({ name: PREVIOUS_SECRET, passphrase: passphraseOf(previous) });
  }

  return keys;
};

// Pure: the name of the key in `keys` a check decrypts with, or null.
const keyOfCheck = (checkValue, keys) => {
  for (const key of keys) {
    if (
      decryptStrict(checkValue, key.passphrase) === ENCRYPTION_KEY_CHECK_TEXT
    ) {
      return key.name;
    }
  }

  return null;
};

// "ENCRYPTION_SECRET", or "ENCRYPTION_SECRET or ENCRYPTION_SECRET_PREVIOUS".
const keyNamesOf = (keys) => {
  return keys
    .map((key) => {
      return key.name;
    })
    .join(" or ");
};

// Pure: what a dump's key check, and its rotation's, say of the keys.
const judgeKeyCheck = (dump, keys) => {
  const rotationKeyCheck = dump.rotationKeyCheck || null;
  const checkKey = keyOfCheck(dump.keyCheck, keys);
  const rotationKey =
    rotationKeyCheck === null ? null : keyOfCheck(rotationKeyCheck, keys);

  if (checkKey === null && rotationKey !== null) {
    return {
      exitCode: EXIT_NEEDS_BOTH_KEYS,
      line: `This backup was made during a rotation of ENCRYPTION_SECRET, and config.env does not hold the key the rotation replaced: the rotation's key check decrypts with ${rotationKey} in config.env, the key it went to, and its key check with no key in config.env. What the rotation had not encrypted again yet would read as empty.`,
    };
  }

  if (checkKey === null) {
    const line =
      keys.length > 1
        ? "This backup's key check decrypts with neither ENCRYPTION_SECRET nor ENCRYPTION_SECRET_PREVIOUS in config.env."
        : "This backup's key check does not decrypt with ENCRYPTION_SECRET in config.env.";

    return {
      exitCode: EXIT_DOES_NOT_MATCH,
      line:
        rotationKeyCheck === null
          ? line
          : `${line} The installation that made it had begun a rotation of ENCRYPTION_SECRET: if the rotation had not finished, the backup needs ENCRYPTION_SECRET_PREVIOUS too, as that installation had it.`,
    };
  }

  if (rotationKeyCheck !== null && rotationKey === null) {
    return {
      exitCode: EXIT_NEEDS_BOTH_KEYS,
      line: `This backup was made during a rotation of ENCRYPTION_SECRET, and config.env does not hold the key the rotation went to: its key check decrypts with ${checkKey} in config.env, the key the rotation replaced, and the rotation's key check with no key in config.env. What the rotation had already encrypted again would read as empty.`,
    };
  }

  // Under two keys: the rotation had not finished, and config.env holds both.
  if (rotationKeyCheck !== null && rotationKey !== checkKey) {
    return {
      exitCode: EXIT_MATCHES,
      line: `This backup was made during a rotation of ENCRYPTION_SECRET, and config.env holds both of its keys: its key check decrypts with ${checkKey}, the key the rotation replaced, and the rotation's key check with ${rotationKey}, the key it went to. ${KEEP_BOTH_KEYS}`,
    };
  }

  return checkKey === SECRET
    ? {
        exitCode: EXIT_MATCHES,
        line: "ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: its key check decrypts with it.",
      }
    : {
        exitCode: EXIT_MATCHES,
        line: `ENCRYPTION_SECRET_PREVIOUS in config.env is the key this backup was encrypted with: its key check decrypts with it. ${KEEP_BOTH_KEYS}`,
      };
};

/*
 * Pure: what the credentials of a backup made before the check say of the
 * keys. A credential reads when it decrypts to text that is not empty:
 * OneUptime never stores a ciphertext of "".
 */
const judgeSample = (dump, keys) => {
  const named = keyNamesOf(keys);
  const count = dump.sample.length;

  if (count === 0) {
    return {
      exitCode: EXIT_CANNOT_TELL,
      line: `This backup holds no key check and no stored credential to read, so it cannot say whether ${named} in config.env is its key.`,
    };
  }

  let unread = 0;
  let onlyPrevious = 0;

  for (const ciphertext of dump.sample) {
    if (decryptStrict(ciphertext, keys[0].passphrase)) {
      continue;
    }

    if (keys.length > 1 && decryptStrict(ciphertext, keys[1].passphrase)) {
      onlyPrevious++;
    } else {
      unread++;
    }
  }

  if (unread === 0) {
    return {
      exitCode: EXIT_MATCHES,
      line:
        onlyPrevious === 0
          ? `ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: the ${count} stored credentials read decrypt with it.`
          : `The ${count} stored credentials read from this backup decrypt with the keys in config.env, ${onlyPrevious} of them only with ENCRYPTION_SECRET_PREVIOUS. ${KEEP_BOTH_KEYS}`,
    };
  }

  /*
   * A wrong key reads next to none of them, so keys that read some are most
   * likely the backup's, with the rest written under another: not as
   * certain as the check, so not a reason to stop.
   */
  return unread === count
    ? {
        exitCode: EXIT_DOES_NOT_MATCH,
        line: `None of the ${count} stored credentials read from this backup decrypt with ${named} in config.env.`,
      }
    : {
        exitCode: EXIT_CANNOT_TELL,
        line: `${unread} of the ${count} stored credentials read from this backup do not decrypt with ${named} in config.env, and the others do: they will read as empty after the restore.`,
      };
};

/*
 * Pure: what restoring a backup whose rotation lists `count` credentials
 * not hashed again yet asks of ENCRYPTION_SECRET_PREVIOUS. The list may
 * hold some that have changed since (a password reset), hence "may".
 * Without that key in config.env, it is to be set before the restore:
 * restore.sh starts OneUptime on the backup once it is restored, and
 * OneUptime started without it ends the rotation and empties the list
 * (RotationEnd, #13025), which npm run rotate-encryption-secret then
 * cannot list.
 */
const pendingRehashLine = (count, keys) => {
  const listed = `This backup lists ${count} ${count === 1 ? "password, API key or token" : "passwords, API keys or tokens"} not presented since its rotation of ENCRYPTION_SECRET began, which may still be hashed with the key that rotation replaced:`;

  return keys.length > 1
    ? `${listed} keep ENCRYPTION_SECRET_PREVIOUS set to that key after the restore, until npm run rotate-encryption-secret lists nothing left to hash again (or you have reissued what it lists).`
    : `${listed} each is refused, and a user signs in only after resetting their password, unless ENCRYPTION_SECRET_PREVIOUS in config.env is set to that key before the restore, and kept until npm run rotate-encryption-secret lists nothing left to hash again. OneUptime, started on the backup without it, ends the rotation and empties the list.`;
};

/*
 * Pure: what a dump says of config.env's ENCRYPTION_SECRET and
 * ENCRYPTION_SECRET_PREVIOUS: { exitCode, line }.
 *
 * Going back to the release that made the backup (restore.sh --rollback,
 * `options.rollback`), that release reads it. One from before rotations of
 * ENCRYPTION_SECRET - its backup's key check has no rotationKeyCheck
 * column - reads ENCRYPTION_SECRET only, and would start with a key it
 * cannot read on a backup only ENCRYPTION_SECRET_PREVIOUS reads: the check
 * then tries ENCRYPTION_SECRET only, as that release would.
 */
const judge = (dump, secret, previousSecret, options) => {
  const ignoresPrevious =
    Boolean(options && options.rollback) &&
    !dump.hasRotationColumn &&
    keysOf(secret, previousSecret).length > 1;
  const keys = keysOf(secret, ignoresPrevious ? undefined : previousSecret);
  const answer =
    dump.keyCheck !== null
      ? judgeKeyCheck(dump, keys)
      : judgeSample(dump, keys);
  const pendingRehash = dump.pendingRehash || 0;

  if (ignoresPrevious && answer.exitCode !== EXIT_MATCHES) {
    return {
      exitCode: answer.exitCode,
      line: `${answer.line} The release this rollback goes back to is from before rotations of ENCRYPTION_SECRET, and reads ENCRYPTION_SECRET only: ENCRYPTION_SECRET_PREVIOUS was not tried.`,
    };
  }

  if (answer.exitCode !== EXIT_MATCHES || pendingRehash === 0) {
    return answer;
  }

  return {
    exitCode: answer.exitCode,
    line: `${answer.line}\n${pendingRehashLine(pendingRehash, keys)}`,
  };
};

/*
 * Pure: the answer when config.env names a file the app reads
 * ENCRYPTION_SECRET or ENCRYPTION_SECRET_PREVIOUS from
 * (ENCRYPTION_SECRET_FILE, #12881; ENCRYPTION_SECRET_PREVIOUS_FILE, #13039),
 * else null. The key is then not in config.env, and the file's path is one
 * inside the app's containers, such as a Docker secret's, which this server
 * need not have: it cannot tell, and says why, so restore.sh reminds rather
 * than stops.
 */
const keyFileAnswer = (env) => {
  const file = String((env && env.ENCRYPTION_SECRET_FILE) || "").trim();
  const previousFile = String(
    (env && env.ENCRYPTION_SECRET_PREVIOUS_FILE) || "",
  ).trim();

  if (!file && !previousFile) {
    return null;
  }

  if (file && previousFile) {
    return {
      exitCode: EXIT_CANNOT_TELL,
      line: `ENCRYPTION_SECRET is read from ${file} (ENCRYPTION_SECRET_FILE) and ENCRYPTION_SECRET_PREVIOUS from ${previousFile} (ENCRYPTION_SECRET_PREVIOUS_FILE) inside OneUptime's containers, so this backup's keys were not checked: make sure those files hold the keys of the installation that made this backup.`,
    };
  }

  if (previousFile) {
    return {
      exitCode: EXIT_CANNOT_TELL,
      line: `ENCRYPTION_SECRET_PREVIOUS is read from ${previousFile}, the file ENCRYPTION_SECRET_PREVIOUS_FILE in config.env names, inside OneUptime's containers, so this backup's keys were not checked: make sure ENCRYPTION_SECRET and that file hold the keys of the installation that made this backup.`,
    };
  }

  return {
    exitCode: EXIT_CANNOT_TELL,
    line: `ENCRYPTION_SECRET is read from ${file}, the file ENCRYPTION_SECRET_FILE in config.env names, inside OneUptime's containers, so this backup's key was not checked: make sure that file holds the key of the installation that made this backup.`,
  };
};

const readStandardInput = () => {
  return new Promise((resolve, reject) => {
    const chunks = [];
    process.stdin.on("data", (chunk) => {
      chunks.push(chunk);
    });
    process.stdin.on("end", () => {
      resolve(Buffer.concat(chunks).toString("utf8"));
    });
    process.stdin.on("error", reject);
  });
};

module.exports = {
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
};

if (require.main === module) {
  readStandardInput()
    .then((script) => {
      const answer =
        keyFileAnswer(process.env) ||
        judge(
          readDump(script),
          process.env.ENCRYPTION_SECRET,
          process.env.ENCRYPTION_SECRET_PREVIOUS,
          { rollback: process.argv.slice(2).indexOf("--rollback") !== -1 },
        );
      console.log(answer.line);
      process.exitCode = answer.exitCode;
    })
    .catch((error) => {
      console.log(
        `Could not read the backup's key check: ${(error && error.message) || error}`,
      );
      process.exitCode = EXIT_CANNOT_TELL;
    });
}
