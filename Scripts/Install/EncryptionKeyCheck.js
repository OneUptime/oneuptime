// Says whether ENCRYPTION_SECRET is the key a backup was encrypted with (restore.sh calls it).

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
 * WHAT IT READS
 *
 * What pg_restore writes of a few tables of the dump, on its standard input:
 *
 *   docker run ... pg_restore --data-only --table=InstanceEncryptionKeyCheck
 *     --table=GlobalConfig ... <the dump> | node Scripts/Install/EncryptionKeyCheck.js
 *
 *   - the key check (InstanceEncryptionKeyCheck.keyCheck): a known text
 *     OneUptime encrypted with its key. It says yes or no for certain.
 *   - for a backup made before the check, the credentials of the tables
 *     given (a value that starts with ENCRYPTED_VALUE_PREFIX): each must
 *     decrypt to text with the key. A wrong key reads most of them as empty
 *     with the lenient decryption OneUptime used to read them with, so they
 *     are read here strictly, as SaltedAES.decryptStrict does: whole blocks,
 *     the padding OpenSSL checks, and UTF-8.
 *
 * It decrypts as Common/Server/Utils/Encryption does (salted AES-256-CBC,
 * OpenSSL's EVP_BytesToKey with MD5, the passphrase the hex SHA-256 of
 * ENCRYPTION_SECRET, which is "secret" when it is empty), and nothing is
 * written anywhere.
 *
 * WHAT IT ANSWERS: its exit status, and one line.
 *
 *   0  ENCRYPTION_SECRET is the backup's key.
 *   3  it is not - the check does not decrypt with it, or none of the
 *      credentials read do: restore.sh stops.
 *   2  it cannot tell: the backup holds no check and no credential, or the
 *      key reads some of its credentials and not the others, or config.env
 *      has the app read the key from a file (ENCRYPTION_SECRET_FILE).
 *
 * restore.sh runs it through Scripts/Install/WithConfig.sh, so config.env's
 * settings are in its environment. CommonJS with no dependencies and no
 * syntax newer than Node.js 12, as the other install scripts.
 */

// What the check holds once decrypted: Common/Server/Utils/EncryptionKeyCheck's ENCRYPTION_KEY_CHECK_TEXT.
const ENCRYPTION_KEY_CHECK_TEXT = "oneuptime-encryption-key-check";

// The table and column the check is kept in.
const KEY_CHECK_TABLE = "InstanceEncryptionKeyCheck";
const KEY_CHECK_COLUMN = "keyCheck";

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

/*
 * Pure: what pg_restore's script says - the key check, when the backup holds
 * one, and the credentials of the other tables, at most MAX_SAMPLE:
 * { keyCheck: string | null, sample: Array<string> }.
 */
const readDump = (script) => {
  let keyCheck = null;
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

      if (keyCheck === null && field && field !== "\\N") {
        keyCheck = field;
      }

      continue;
    }

    for (const field of fields) {
      if (sample.length < MAX_SAMPLE && field.startsWith(ENCRYPTED_VALUE_PREFIX)) {
        sample.push(field);
      }
    }
  }

  return { keyCheck: keyCheck, sample: sample };
};

/*
 * Pure: what a dump's check and credentials say of `secret`:
 * { exitCode, line }. A credential reads when it decrypts to text that is
 * not empty: OneUptime never stores a ciphertext of "".
 */
const judge = (dump, secret) => {
  const passphrase = passphraseOf(secret);

  if (dump.keyCheck !== null) {
    return decryptStrict(dump.keyCheck, passphrase) === ENCRYPTION_KEY_CHECK_TEXT
      ? {
          exitCode: EXIT_MATCHES,
          line: "ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: its key check decrypts with it.",
        }
      : {
          exitCode: EXIT_DOES_NOT_MATCH,
          line: "This backup's key check does not decrypt with ENCRYPTION_SECRET in config.env.",
        };
  }

  if (dump.sample.length === 0) {
    return {
      exitCode: EXIT_CANNOT_TELL,
      line: "This backup holds no key check and no stored credential to read, so it cannot say whether ENCRYPTION_SECRET in config.env is its key.",
    };
  }

  const unread = dump.sample.filter((ciphertext) => {
    return !decryptStrict(ciphertext, passphrase);
  }).length;

  if (unread === 0) {
    return {
      exitCode: EXIT_MATCHES,
      line: `ENCRYPTION_SECRET in config.env is the key this backup was encrypted with: the ${dump.sample.length} stored credentials read decrypt with it.`,
    };
  }

  /*
   * A wrong key reads next to none of them, so one that reads some is most
   * likely the backup's, with the rest written under another: not as
   * certain as the check, so not a reason to stop.
   */
  return unread === dump.sample.length
    ? {
        exitCode: EXIT_DOES_NOT_MATCH,
        line: `None of the ${dump.sample.length} stored credentials read from this backup decrypt with ENCRYPTION_SECRET in config.env.`,
      }
    : {
        exitCode: EXIT_CANNOT_TELL,
        line: `${unread} of the ${dump.sample.length} stored credentials read from this backup do not decrypt with ENCRYPTION_SECRET in config.env, and the others do: they will read as empty after the restore.`,
      };
};

/*
 * Pure: the answer when config.env names a file the app reads
 * ENCRYPTION_SECRET from (ENCRYPTION_SECRET_FILE, #12881), else null. The
 * key is then not in config.env, and the file's path is one inside the
 * app's containers, such as a Docker secret's, which this server need not
 * have: it cannot tell, and says why, so restore.sh reminds rather than
 * stops.
 */
const keyFileAnswer = (env) => {
  const file = String((env && env.ENCRYPTION_SECRET_FILE) || "").trim();

  if (!file) {
    return null;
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
};

if (require.main === module) {
  readStandardInput()
    .then((script) => {
      const answer =
        keyFileAnswer(process.env) ||
        judge(readDump(script), process.env.ENCRYPTION_SECRET);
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
