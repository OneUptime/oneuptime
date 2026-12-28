// Gives config.env a random value for every internal secret it still holds
// as a placeholder.

const crypto = require("crypto");
const fs = require("fs");
const { ok, warn: warnLine, listed } = require("./StartOutput");
const { writeFileAtomically } = require("./WriteConfig");
const {
  VAPID_PUBLIC_KEY_SETTING,
  VAPID_PRIVATE_KEY_SETTING,
  generateVapidKeys,
  needsVapidKeys,
} = require("./VapidKeys");

/*
 * THE SECRETS THIS MAY SET
 *
 * config.example.env ships every secret as a placeholder
 * ("please-change-this-to-random-value"), and the README's Docker Compose
 * install copies it as it is. OneUptime refuses such a value wherever it
 * would let a caller in as one of its own services
 * (Common/Server/EnvironmentConfig.isShippedSecretValue), so an install that
 * kept one has to get a real value from somewhere - and with Docker Compose
 * that is config.env, which every container reads.
 *
 * Only secrets that OneUptime's own containers share, and that nothing stored
 * depends on, are set here: any start may replace their placeholder, and the
 * containers it recreates all get the new value together. That is not true of
 * PostgreSQL's password - PostgreSQL takes DATABASE_PASSWORD only when it
 * creates its database, so GenerateDatabasePassword.js, a step of the start
 * script before this one, sets it before that and only then - nor of
 * ENCRYPTION_SECRET, whose change makes what was encrypted with it
 * unreadable, so the same step sets it on a new install only.
 *
 *   - ONEUPTIME_SECRET: the cluster key OneUptime's own services present
 *     to each other (Common/Server/Middleware/ClusterKeyAuthorization). The
 *     bundled global Runner does not hold it.
 *   - REGISTER_PROBE_KEY: what a probe presents to register as a global probe
 *     (Telemetry/API/ProbeIngest/Register). The server refuses a shipped value.
 *   - GLOBAL_PROBE_1_KEY, GLOBAL_PROBE_2_KEY: the bundled global probes' own
 *     keys. A probe re-registers with its key on every start, so a fresh value
 *     is picked up with no monitoring gap (Register rekeys the same-named
 *     global probe in place). ProbeService.verifyProbeKey refuses a shipped
 *     value, so a probe left on a placeholder key cannot authenticate.
 *   - GLOBAL_RUNNER_KEY: the bundled global Runner's key. The app keeps the
 *     global Runner's row from it on every boot and the global-runner service
 *     presents it on every request, so both pick up a fresh value together;
 *     a shipped value keeps the global Runner off (SeedBundledGlobalRunner)
 *     and never authenticates (RunnerService.findByIdAndKey).
 *   - ONEUPTIME_SETUP_TOKEN: what the sign-up that creates a new server's
 *     first account, its admin, must hold (#12837,
 *     Common/Server/Utils/FirstAdmin/FirstAdminSetupToken). npm start prints
 *     the sign-up link that holds it (Tests/Scripts/status-check.sh). Nothing
 *     is stored from it, and a server that has an account does not use it.
 *     The server never takes a shipped value as its token: it uses one of
 *     its own, and writes the link that holds it to the app's log.
 *   - CLICKHOUSE_PASSWORD and VALKEY_PASSWORD, below: the passwords of the
 *     ClickHouse and Valkey that Docker Compose runs.
 *
 * npm start also gives config.env a browser push key pair, VAPID_PUBLIC_KEY
 * and VAPID_PRIVATE_KEY, while both are empty (addVapidKeys, VapidKeys.js):
 * not a placeholder replaced, but a pair made once and kept for good.
 */
const GENERATED_SECRETS = [
  "ONEUPTIME_SECRET",
  "REGISTER_PROBE_KEY",
  "GLOBAL_PROBE_1_KEY",
  "GLOBAL_PROBE_2_KEY",
  "GLOBAL_RUNNER_KEY",
  "ONEUPTIME_SETUP_TOKEN",
];

/*
 * THE PASSWORDS OF THE DATASTORES DOCKER COMPOSE RUNS
 *
 * The ClickHouse and the Valkey that docker-compose.yml runs take their
 * password from config.env every time their container starts, not only when
 * their data is created: the clickhouse-server image writes CLICKHOUSE_PASSWORD
 * into the server's users config at each start, outside the data volume, and
 * Valkey is started with --requirepass and keeps nothing on disk. The start
 * that writes a new value recreates them and every container that signs in
 * to them together, so any start may replace a placeholder - an existing
 * install's too - and ClickHouse keeps its data.
 *
 * That holds only while config.env points at those services. A password for
 * a ClickHouse or a cache OneUptime does not run (CLICKHOUSE_HOST,
 * VALKEY_HOST) belongs to that server, so it is left as it is and the
 * operator is told.
 *
 * Valkey was called Redis: REDIS_PASSWORD and REDIS_HOST are its older names,
 * which Compose falls back to (`${VALKEY_PASSWORD:-${REDIS_PASSWORD:-}}`), so
 * every name of the password that holds a placeholder gets the one new value.
 */
const BUNDLED_DATASTORE_PASSWORDS = [
  {
    datastore: "ClickHouse",
    passwordSettings: ["CLICKHOUSE_PASSWORD"],
    hostSettings: ["CLICKHOUSE_HOST"],
    bundledHosts: ["clickhouse"],
  },
  {
    datastore: "Valkey",
    passwordSettings: ["VALKEY_PASSWORD", "REDIS_PASSWORD"],
    hostSettings: ["VALKEY_HOST", "REDIS_HOST"],
    // The compose service, and the network alias it answers to as well.
    bundledHosts: ["valkey", "redis"],
    // Empty VALKEY_HOST runs single-node in-process cache without Valkey, so
    // still replace the public placeholder in case --profile ha is enabled later.
    allowEmptyHost: true,
  },
];

/*
 * A value OneUptime treats as shipped: "secret", which the code used to fall
 * back to, or anything containing the placeholder text config.example.env
 * uses. The same rule as isShippedSecretValue, except that an empty value is
 * left alone here: an operator who blanked a setting meant to.
 */
const SHIPPED_FALLBACK = "secret";
const PLACEHOLDER_MARK = "please-change-this";

const isCommentLine = (line) => {
  const trimmed = line.trim();
  return trimmed.startsWith("#") || trimmed.startsWith("//");
};

/*
 * The KEY of a KEY=value line, or null, as WithConfig.sh reads it for
 * Compose: the whitespace around it dropped, and an "export " before it
 * too. Read without the export, `export HOST=...` was a setting Compose
 * got and every check of npm start missed, and npm run update appended the
 * template's HOST after it, which then won (MergeEnvTemplate.js).
 */
const assignedKeyOf = (line) => {
  if (isCommentLine(line) || !line.includes("=")) {
    return null;
  }

  return line
    .split("=")[0]
    .trim()
    .replace(/^export[ \t]+/, "");
};

// The value of a KEY=value line, without surrounding whitespace or quotes.
const unquotedValueOf = (line) => {
  const value = line.slice(line.indexOf("=") + 1).trim();

  if (
    value.length >= 2 &&
    (value[0] === '"' || value[0] === "'") &&
    value[value.length - 1] === value[0]
  ) {
    return value.slice(1, -1).trim();
  }

  return value;
};

const isPlaceholderValue = (value) => {
  return value === SHIPPED_FALLBACK || value.includes(PLACEHOLDER_MARK);
};

/*
 * THE SECRETS ONEUPTIME READS FROM A FILE INSTEAD (#12881)
 *
 * With NAME_FILE set, OneUptime reads NAME from that file
 * (Common/Server/Utils/SecretFiles.ts). With Docker Compose, of the secrets
 * npm start and npm run doctor look at, only ENCRYPTION_SECRET and
 * LETS_ENCRYPT_ACCOUNT_KEY can be the file's alone: the app reads them, and
 * the ingress ENCRYPTION_SECRET, which the Hardening Guide gives the same
 * file. With their NAME_FILE set, nothing uses what config.env holds for
 * them, so nothing here gives them a value or judges the one they hold. The
 * others it can read from a file, other containers read from config.env as
 * well - ONEUPTIME_SECRET the ingress, REGISTER_PROBE_KEY the probes,
 * CLICKHOUSE_PASSWORD and VALKEY_PASSWORD the ClickHouse and Valkey Compose
 * runs, DATABASE_PASSWORD its PostgreSQL - so they keep their values of
 * their own, and their checks.
 */
const READ_FROM_FILE_INSTEAD = [
  "ENCRYPTION_SECRET",
  "LETS_ENCRYPT_ACCOUNT_KEY",
];

// Whether nothing uses config.env's `name`: OneUptime reads it from NAME_FILE.
const isConfigValueUnused = (settings, name) => {
  return (
    READ_FROM_FILE_INSTEAD.indexOf(name) !== -1 &&
    String(settings.get(`${name}_FILE`) || "").trim() !== ""
  );
};

/*
 * config.env's settings, as `npm start` exports them: comments skipped,
 * surrounding quotes removed, and the last assignment of a name wins.
 */
const readSettings = (contents) => {
  const settings = new Map();

  for (const rawLine of contents.split("\n")) {
    const line = rawLine.endsWith("\r") ? rawLine.slice(0, -1) : rawLine;
    const key = assignedKeyOf(line);

    if (key) {
      settings.set(key, unquotedValueOf(line));
    }
  }

  return settings;
};

/*
 * The value Compose uses for a setting known by several names: the first
 * name that is set and not empty, as `${NEW:-${OLD}}` reads them.
 */
const effectiveValue = (settings, names) => {
  for (const name of names) {
    const value = settings.get(name);

    if (value) {
      return value;
    }
  }

  return "";
};

// Whether config.env points this datastore at the service Docker Compose runs.
const isBundledDatastore = (settings, entry) => {
  return entry.bundledHosts.includes(
    effectiveValue(settings, entry.hostSettings).toLowerCase(),
  );
};

/*
 * What to do with each datastore's password, from config.env's settings:
 *
 *   - "generate": it is a placeholder and config.env points at the datastore
 *     Docker Compose runs, so every name of it that holds a placeholder gets
 *     one new value;
 *   - "external": it is a placeholder, but for a datastore OneUptime does not
 *     run, so it is left as it is and the operator is told;
 *   - nothing at all when the password is the operator's own, or empty.
 */
const datastorePasswordDecisions = (settings) => {
  return BUNDLED_DATASTORE_PASSWORDS.map((entry) => {
    const password = effectiveValue(settings, entry.passwordSettings);

    if (!password || !isPlaceholderValue(password)) {
      return { entry: entry, decision: "nothing" };
    }

    const host = effectiveValue(settings, entry.hostSettings);

    return {
      entry: entry,
      decision:
        (entry.allowEmptyHost && !host) || isBundledDatastore(settings, entry)
          ? "generate"
          : "external",
    };
  });
};

const LETS_ENCRYPT_ACCOUNT_KEY_SETTING = "LETS_ENCRYPT_ACCOUNT_KEY";

// 256 bits from the CSPRNG, as 64 lowercase hex characters.
const generateSecret = () => {
  return crypto.randomBytes(32).toString("hex");
};

/*
 * An ACME account key for Let's Encrypt: an RSA-2048 PKCS#8 PEM private key,
 * base64-encoded so it fits on one line in config.env — the exact format
 * GreenlockUtil.orderAndStoreCertificate decodes for acme-client. npm start
 * writes none into config.env (#13274): the server makes its own.
 */
const generateLetsEncryptAccountKey = () => {
  const pair = crypto.generateKeyPairSync("rsa", {
    modulusLength: 2048,
    privateKeyEncoding: {
      type: "pkcs8",
      format: "pem",
    },
    publicKeyEncoding: {
      type: "spki",
      format: "pem",
    },
  });

  return Buffer.from(pair.privateKey, "utf8").toString("base64");
};

/*
 * Whether `value` is a base64-encoded PEM private key (as acme-client expects
 * in LETS_ENCRYPT_ACCOUNT_KEY) and not a shipped placeholder.
 */
const isValidLetsEncryptAccountKey = (value) => {
  const trimmed = String(value || "").trim();

  if (!trimmed || isPlaceholderValue(trimmed)) {
    return false;
  }

  // Must look like base64 (no PEM headers raw on disk, no whitespace inside).
  if (!/^[A-Za-z0-9+/=]+$/.test(trimmed)) {
    return false;
  }

  let decoded;

  try {
    decoded = Buffer.from(trimmed, "base64").toString("utf8");
  } catch (_error) {
    return false;
  }

  const normalized = decoded.replace(/\\n/g, "\n");

  return (
    /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----/.test(normalized) &&
    /-----END [A-Z0-9 ]*PRIVATE KEY-----/.test(normalized)
  );
};

/*
 * Pure: config.env's contents in, the contents with every listed secret that
 * still holds a placeholder set to a random value out, plus the names it set
 * and the datastore passwords it left for the operator (a placeholder for a
 * datastore OneUptime does not run). A name assigned more than once gets one
 * value, and so do all the names of one datastore's password, so whichever
 * line the shell reads last, the containers agree.
 *
 * LETS_ENCRYPT_ACCOUNT_KEY is the server's to make, as on Kubernetes
 * (#13274): left empty, OneUptime makes its Let's Encrypt account key on
 * first use and keeps it in its database, encrypted with ENCRYPTION_SECRET,
 * so a backup of the database keeps it too
 * (GreenlockUtil.getOrCreateAcmeAccountKeyInBase64). A key written here
 * took the place of the one the server kept, and moved the install to a new
 * ACME account without a word, whose renewals an ACME server that binds one
 * account, or a CAA record that names the old one, refuses. So none is
 * written: a shipped placeholder, which the server would use as its key, is
 * cleared (`cleared`), an empty setting stays empty, and a key config.env
 * holds stays as it is.
 *
 * Everything else - comments, other settings, a value an operator chose, a
 * blank value, an ACME account key OneUptime reads from a file
 * (isConfigValueUnused), line endings - is returned exactly as it came, so a
 * second run changes nothing.
 */
const replacePlaceholderSecrets = (contents, makeSecret = generateSecret) => {
  const settings = readSettings(contents);
  const decisions = datastorePasswordDecisions(settings);
  const acmeKeyInConfig = !isConfigValueUnused(
    settings,
    LETS_ENCRYPT_ACCOUNT_KEY_SETTING,
  );

  // Each setting this run may set, with the group whose one value it takes.
  const groupOf = {};

  for (const key of GENERATED_SECRETS) {
    groupOf[key] = key;
  }

  for (const { entry, decision } of decisions) {
    if (decision === "generate") {
      for (const name of entry.passwordSettings) {
        groupOf[name] = entry.datastore;
      }
    }
  }

  const lines = contents.split("\n");
  const newValues = {};
  const replaced = [];
  const cleared = [];

  const replacedLines = lines.map((line) => {
    const key = assignedKeyOf(line);

    if (!key) {
      return line;
    }

    const lineEnding = line.endsWith("\r") ? "\r" : "";
    const body = lineEnding ? line.slice(0, -1) : line;

    if (key === LETS_ENCRYPT_ACCOUNT_KEY_SETTING) {
      if (!acmeKeyInConfig || !isPlaceholderValue(unquotedValueOf(body))) {
        return line;
      }

      if (!cleared.includes(key)) {
        cleared.push(key);
      }

      return `${body.slice(0, body.indexOf("=") + 1)}${lineEnding}`;
    }

    if (!groupOf[key]) {
      return line;
    }

    if (!isPlaceholderValue(unquotedValueOf(body))) {
      return line;
    }

    const group = groupOf[key];

    if (!newValues[group]) {
      newValues[group] = makeSecret();
    }

    if (!replaced.includes(key)) {
      replaced.push(key);
    }

    return `${body.slice(0, body.indexOf("=") + 1)}${newValues[group]}${lineEnding}`;
  });

  const leftForOperator = decisions
    .filter(({ decision }) => {
      return decision === "external";
    })
    .map(({ entry }) => {
      return entry;
    });

  return {
    contents: replacedLines.join("\n"),
    replaced: replaced,
    cleared: cleared,
    leftForOperator: leftForOperator,
  };
};

/*
 * Pure: config.env's contents in; out, the contents with a browser push key
 * pair of the install's own in VAPID_PUBLIC_KEY and VAPID_PRIVATE_KEY, and
 * whether it made one (#12843). Only while both, and VAPID_PRIVATE_KEY_FILE,
 * are empty (VapidKeys.js says why): a key that is set is never replaced, so
 * a second run changes nothing. And only into the two lines
 * config.example.env ships: a config.env without either is the operator's
 * own and is not added to - the app makes a pair of its own then. Every
 * assignment of a key gets the one value; everything else is returned
 * exactly as it came. npm start's step alone: `npm run doctor -- --fix`
 * replaces placeholders, and an empty pair is none.
 */
const addVapidKeys = (contents, makeVapidKeys = generateVapidKeys) => {
  const keys = [VAPID_PUBLIC_KEY_SETTING, VAPID_PRIVATE_KEY_SETTING];
  const lines = contents.split("\n");
  const hasLine = (key) => {
    return lines.some((line) => {
      return assignedKeyOf(line) === key;
    });
  };

  if (!needsVapidKeys(readSettings(contents)) || !keys.every(hasLine)) {
    return { contents: contents, made: false };
  }

  const keyPair = makeVapidKeys();
  const values = {};

  values[VAPID_PUBLIC_KEY_SETTING] = keyPair.publicKey;
  values[VAPID_PRIVATE_KEY_SETTING] = keyPair.privateKey;

  const written = lines.map((line) => {
    const key = assignedKeyOf(line);

    if (keys.indexOf(key) === -1) {
      return line;
    }

    const lineEnding = line.endsWith("\r") ? "\r" : "";
    const body = lineEnding ? line.slice(0, -1) : line;

    return `${body.slice(0, body.indexOf("=") + 1)}${values[key]}${lineEnding}`;
  });

  return { contents: written.join("\n"), made: true };
};

// The line printed when addVapidKeys made the pair.
const describeMadeVapidKeys = () => {
  return ok(
    `Gave config.env a browser push key pair of its own (${VAPID_PUBLIC_KEY_SETTING} and ${VAPID_PRIVATE_KEY_SETTING}), ` +
      "so people can get alerts and on-call pages as browser notifications. Keep the pair: " +
      "a browser registered for notifications with it gets none once it changes.",
  );
};

/*
 * The line printed when config.env was not given the pair - it could not be
 * made, or config.env could not be written and the pair was all it would
 * have changed: OneUptime makes a pair of its own as it starts.
 */
const describeNoVapidKeys = (error) => {
  const reason = error && error.message ? error.message : String(error);

  return warnLine(
    `config.env was not given a browser push key pair: ${reason}. ` +
      "OneUptime makes a pair of its own as it starts, and keeps it in its database.",
  );
};

/*
 * The line printed when replacePlaceholderSecrets cleared the placeholder in
 * LETS_ENCRYPT_ACCOUNT_KEY (#13274), which the server would have used as its
 * Let's Encrypt account key.
 */
const describeClearedAcmeKey = () => {
  return ok(
    `Cleared ${LETS_ENCRYPT_ACCOUNT_KEY_SETTING} in config.env, which held the public placeholder from config.example.env: ` +
      "OneUptime makes its own Let's Encrypt account key and keeps it in its database.",
  );
};

/*
 * The line printed when config.env could not be written and the placeholder
 * in LETS_ENCRYPT_ACCOUNT_KEY was all it would have cleared.
 */
const describeUnclearedAcmeKey = (error) => {
  const reason = error && error.message ? error.message : String(error);

  return warnLine(
    `config.env could not be written (${reason}), so ${LETS_ENCRYPT_ACCOUNT_KEY_SETTING} still holds the public placeholder from config.example.env, ` +
      `which OneUptime would use as its Let's Encrypt account key. Clear it (${LETS_ENCRYPT_ACCOUNT_KEY_SETTING}=): OneUptime then makes its own.`,
  );
};

// The datastore whose password `name` is, or null for a key.
const datastoreOf = (name) => {
  const entry = BUNDLED_DATASTORE_PASSWORDS.find((candidate) => {
    return candidate.passwordSettings.includes(name);
  });

  return entry ? entry.datastore : null;
};

/*
 * The line printed when replacePlaceholderSecrets set something, as a line
 * of the list `npm start` prints first (Scripts/Install/StartOutput.js).
 */
const describeReplacedSecrets = (replaced) => {
  const datastores = [];

  for (const name of replaced) {
    const datastore = datastoreOf(name);

    if (datastore && !datastores.includes(datastore)) {
      datastores.push(datastore);
    }
  }

  let message =
    `Gave ${listed(replaced)} ${replaced.length === 1 ? "its own random value" : "their own random values"} in config.env, ` +
    "in place of the public placeholders from config.example.env.";

  if (datastores.length > 0) {
    const one = datastores.length === 1;

    message +=
      ` The bundled ${listed(datastores)} ${one ? "takes its new password" : "take their new passwords"} as this start recreates ${one ? "it" : "them"}; ` +
      `anything else that signs in to ${one ? "it" : "them"} needs the new value from config.env.`;
  }

  return ok(message);
};

/*
 * The line printed for a datastore password that is a placeholder, for a
 * datastore OneUptime does not run.
 */
const describeExternalDatastorePassword = (entry) => {
  const setting = entry.passwordSettings[0];
  const host = entry.hostSettings[0];

  return warnLine(
    `${setting} in config.env is still the placeholder from config.example.env, which is public, ` +
      `and ${host} points at a ${entry.datastore} that Docker Compose does not run, so it was left as it is. ` +
      `Give that ${entry.datastore} a long random password, and set ${setting} to it.`,
  );
};

// The line printed when config.env could not be read ("read") or written ("written").
const describeUnchangedConfig = (action, error) => {
  const reason = error && error.message ? error.message : String(error);

  return warnLine(
    `config.env could not be ${action} (${reason}), so its placeholder secrets were not given random values. ` +
      "OneUptime starts anyway, but the bundled probes and global Runner do not register while REGISTER_PROBE_KEY, " +
      "GLOBAL_PROBE_1_KEY, GLOBAL_PROBE_2_KEY or GLOBAL_RUNNER_KEY still holds the " +
      "placeholder from config.example.env: set each to a long random value (openssl rand -hex 32 makes one).",
  );
};

/*
 * Sets every listed secret in config.env that still holds a placeholder,
 * clears a placeholder in LETS_ENCRYPT_ACCOUNT_KEY, and gives it a browser
 * push key pair while it has none (addVapidKeys).
 *
 * Never throws. A config.env it cannot read or write is left as it was and
 * reported: OneUptime's own services do not need the new value (they use a
 * key of the installation's own, and a browser push key pair of its own), only
 * the bundled probes and global Runner do, so neither `npm start` nor
 * `npm run update` stops over it. `options` replaces the file system, the
 * output and the pair's maker for the tests. Returns the names of the
 * placeholders it replaced.
 */
const init = (options = {}) => {
  const path = options.path || "./config.env";
  const fileSystem = options.fileSystem || fs;
  const log = options.log || console.log;
  const warn = options.warn || console.error;

  if (!fileSystem.existsSync(path)) {
    return [];
  }

  let result;
  let vapid;

  try {
    result = replacePlaceholderSecrets(fileSystem.readFileSync(path, "utf8"));
  } catch (error) {
    warn(describeUnchangedConfig("read", error));
    return [];
  }

  for (const entry of result.leftForOperator) {
    warn(describeExternalDatastorePassword(entry));
  }

  try {
    vapid = addVapidKeys(result.contents, options.makeVapidKeys);
  } catch (error) {
    warn(describeNoVapidKeys(error));
    vapid = { contents: result.contents, made: false };
  }

  if (
    result.replaced.length === 0 &&
    result.cleared.length === 0 &&
    !vapid.made
  ) {
    return [];
  }

  try {
    writeFileAtomically(path, vapid.contents, { fileSystem: fileSystem });
  } catch (error) {
    if (result.replaced.length > 0) {
      warn(describeUnchangedConfig("written", error));
    } else if (result.cleared.length > 0) {
      warn(describeUnclearedAcmeKey(error));
    } else {
      warn(describeNoVapidKeys(error));
    }
    return [];
  }

  if (result.replaced.length > 0) {
    log(describeReplacedSecrets(result.replaced));
  }

  if (result.cleared.length > 0) {
    log(describeClearedAcmeKey());
  }

  if (vapid.made) {
    log(describeMadeVapidKeys());
  }

  return result.replaced;
};

/*
 * Run as a script (`node ./Scripts/Install/ReplacePlaceholderSecrets.js` from
 * the repository root) by `npm start` (a step of the start script, not a
 * prestart hook: npm skips pre- and post-scripts when ignore-scripts is set,
 * as many hardened servers do, and the placeholder keys must be replaced on
 * every install; `npm run update` ends with `npm run start`) and by
 * Scripts/Install/configure.sh, which `npm run dev`
 * runs. Requiring it, as the tests do, only exports the functions.
 */
if (require.main === module) {
  init();
}

module.exports = {
  GENERATED_SECRETS,
  BUNDLED_DATASTORE_PASSWORDS,
  LETS_ENCRYPT_ACCOUNT_KEY_SETTING,
  SHIPPED_FALLBACK,
  PLACEHOLDER_MARK,
  isPlaceholderValue,
  isConfigValueUnused,
  isValidLetsEncryptAccountKey,
  generateLetsEncryptAccountKey,
  assignedKeyOf,
  readSettings,
  datastorePasswordDecisions,
  replacePlaceholderSecrets,
  addVapidKeys,
  describeReplacedSecrets,
  describeClearedAcmeKey,
  describeUnclearedAcmeKey,
  describeMadeVapidKeys,
  describeNoVapidKeys,
  describeExternalDatastorePassword,
  describeUnchangedConfig,
  init,
};
