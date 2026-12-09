// What a service's log says about the datastore it waits for, for npm run doctor.

/*
 * While the app starts, it waits for PostgreSQL, Valkey and ClickHouse until
 * each answers (#12920). Each round it logs one line that says which one, at
 * what address, why it did not answer, what to check, and when it tries
 * again (packages/Common/Server/Infrastructure/DatastoreWait.ts):
 *
 *   Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
 *
 * The cause ends at the first ". " (it never holds one); what to check, when
 * there is something, starts with "Check" and names the setting in config.env
 * and in the Helm chart. HelmChart/Public/diagnose.sh reads the same line.
 */

const DATASTORE_WAIT_LINE =
  /Waiting for (PostgreSQL|Valkey|ClickHouse) at (\S+): (.+?)\.(?: (Check .+?\.))? Trying again in (\d+) s\./;

// The Docker Compose service each datastore runs as, when it is bundled.
const DATASTORE_SERVICES = {
  PostgreSQL: "postgres",
  Valkey: "valkey",
  ClickHouse: "clickhouse",
};

/*
 * The last such line of a log's lines, read: { datastore, address, cause,
 * check, retrySeconds }, or null when there is none.
 */
const datastoreWaitOf = (lines) => {
  const all = Array.isArray(lines) ? lines : [];

  for (let index = all.length - 1; index >= 0; index--) {
    const match = String(all[index] || "").match(DATASTORE_WAIT_LINE);

    if (match) {
      return {
        datastore: match[1],
        address: match[2],
        cause: match[3],
        check: match[4] || "",
        retrySeconds: Number(match[5]),
      };
    }
  }

  return null;
};

/*
 * The lines after the last such line, or all of them when there is none:
 * what the service said since it last waited for a datastore. The app
 * applies its migrations once connected to PostgreSQL, in the round that
 * connects, so a migration said before its last wait was cut short, and the
 * wait is what it does now; one said after it is what it does now
 * (MigrationProgress.js, #12884).
 */
const linesSinceDatastoreWait = (lines) => {
  const all = Array.isArray(lines) ? lines : [];

  for (let index = all.length - 1; index >= 0; index--) {
    if (DATASTORE_WAIT_LINE.test(String(all[index] || ""))) {
      return all.slice(index + 1);
    }
  }

  return all;
};

// What to check, as it reads where OneUptime runs with Docker Compose.
const composeCheckOf = (check) => {
  return String(check || "").replace(/ \(Helm: [^)]*\)/g, "");
};

/*
 * The finding for a service whose log says it waits for a datastore, made
 * with the doctor's own `finding` - or null when its log says no such thing.
 * `level` is the doctor's: "fix" for a service that fails its health check,
 * "warn" for one that is still starting.
 */
const datastoreWaitFindingOf = (service, lines, level, finding) => {
  const wait = datastoreWaitOf(lines);

  if (!wait) {
    return null;
  }

  const datastoreService = DATASTORE_SERVICES[wait.datastore];
  const check = composeCheckOf(wait.check);
  const fix = check
    ? `${check} Then run npm start. ${wait.datastore}'s own log: npm run logs --services=${datastoreService}.`
    : `Wait a minute, then run npm run doctor again. ${wait.datastore}'s own log: npm run logs --services=${datastoreService}.`;

  return finding(
    { id: "service-waiting-for-datastore", component: service },
    level,
    `The ${service} service is waiting for ${wait.datastore} at ${wait.address}: ${wait.cause}. Its last lines:`,
    fix,
    lines,
  );
};

module.exports = {
  DATASTORE_WAIT_LINE,
  datastoreWaitOf,
  linesSinceDatastoreWait,
  composeCheckOf,
  datastoreWaitFindingOf,
};
