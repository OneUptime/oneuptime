/*
 * What every doctor says of OneUptime's answer to its own checks (POST
 * /api/admin/health/doctor), on Docker Compose and on Kubernetes: one
 * renderer, so a fix is made once (#12819).
 *
 * WHY
 *
 * `npm run doctor` (Doctor.js), `oneuptime doctor --kubernetes`
 * (KubernetesDoctor.js, in the CLI's bundle), HelmChart/Public/diagnose.sh
 * and the standalone quickstart's doctor (QuickstartDoctor.js, #12818) each
 * turned the server's answer into findings, and the copies drifted:
 * diagnose.sh said "the app answered HTTP 404" where npm run doctor said the
 * server was too old to answer, and dropped the links to where each finding
 * is fixed; the quickstart's dropped the server's notes and guides. Now each
 * of them calls this file. diagnose.sh, which runs where only bash and
 * kubectl are, holds a copy made from it, inside the script it runs in the
 * app pod: DiagnoseServerScript.js writes that copy, and
 * Tests/Ops/DiagnoseServerScript.test.js fails while it differs. The app's
 * image carries this file and the modules it requires for the quickstart's
 * doctor (packages/App/Dockerfile.tpl), and Tests/Ops/QuickstartDoctor.test.js
 * fails while it lacks one.
 *
 * The findings are the same on every target - their ids, levels and the
 * server's own words - and so is where each is fixed. Only the doctor's
 * own words differ: how to read the app's log, update OneUptime or set its
 * key, which `words` holds (composeWordsOf, quickstartWordsOf,
 * kubernetesWordsOf).
 *
 * CommonJS with no dependencies but its neighbours, and no syntax newer
 * than Node.js 12, as the other install scripts. diagnose.sh's copy runs
 * inside a single-quoted shell string: DiagnoseServerScript.js writes each
 * apostrophe of a string here as \x27, and its comments not at all.
 */

const { finding } = require("./DoctorFinding");
const { listed } = require("./StartOutput");
const { uncheckedNotesOf } = require("./UncheckedChecks");

// The guides a finding's guidePath is on.
const GUIDES_ORIGIN = "https://oneuptime.com";

// Where the products to run are chosen, and what SERVER_PRODUCTS takes.
const PRODUCTS_GUIDE = `${GUIDES_ORIGIN}/docs/installation/docker-compose#run-only-what-you-need`;
const PRODUCTS_ADMIN_PATH = "/admin/settings/products";

// How many products a line names before "and N more".
const PRODUCTS_NAMED = 6;

/*
 * The doctor's own words on Docker Compose: how `npm run doctor` says to
 * read the app's log, update OneUptime and set its key, about config.env.
 * given: { configFile, answerSeconds (how long the server had to answer) }.
 */
const composeWordsOf = (given) => {
  const configFile = (given && given.configFile) || "config.env";

  return {
    answerSeconds: (given && given.answerSeconds) || 10,
    notAnsweringFix:
      "Read the app's log with npm run logs --services=app, then run npm run doctor again.",
    tooOldFix:
      "Update OneUptime with npm run update, then run npm run doctor again.",
    keyRefused: `OneUptime did not accept ONEUPTIME_SECRET from ${configFile}, so it runs with another one and the doctor cannot ask it how it is.`,
    keyRefusedFix: `Run npm start, so OneUptime runs with the settings in ${configFile}.`,
    keyPlaceholder:
      "OneUptime runs with an ONEUPTIME_SECRET that is empty or still a value OneUptime ships, which it refuses from every caller, so the doctor cannot ask it how it is.",
    keyPlaceholderFix: `Set ONEUPTIME_SECRET in ${configFile} to a long random value (openssl rand -hex 32) and run npm start, so OneUptime runs with it.`,
    unreadableFix: "Read the app's log with npm run logs --services=app.",
    uncheckedFix: null,
    productsSetBy: `set by SERVER_PRODUCTS in ${configFile}`,
    productsUnknown: `SERVER_PRODUCTS in ${configFile}`,
    productsUnknownFix: `Use everything, monitoring-and-status-pages, incident-response, or product keys such as monitors,incidents,status-pages, then run npm start. See ${PRODUCTS_GUIDE}`,
    ingestionUnneededFix: `set DISABLE_TELEMETRY_INGESTION=true in ${configFile}, then run npm start.`,
  };
};

/*
 * The doctor's own words on the standalone quickstart (#12818), whose
 * doctor runs beside compose.quickstart.yml: its commands, and .env where
 * the full install has config.env. init-secrets keeps the cluster key in
 * the server-secrets volume - ONEUPTIME_SECRET from .env, when .env sets
 * it - and the app and the ingress read it there only as they start, so a
 * key changed since takes new containers of both: `up -d` alone keeps the
 * running ones. given: { answerSeconds }.
 */
const quickstartWordsOf = (given) => {
  const compose = "docker compose -f compose.quickstart.yml";
  const doctor = `${compose} run --rm doctor`;
  const appLog = `${compose} logs app --tail=200`;
  const withTheKey = `${compose} up -d --force-recreate app ingress`;

  return {
    answerSeconds: (given && given.answerSeconds) || 20,
    notAnsweringFix: `Read the app's log: ${appLog}, then run ${doctor} again.`,
    // As the Docker Compose guide's "Update the quickstart" says: the file
    // carries each release's settings and their defaults, which the new
    // images need, so it is downloaded again first.
    tooOldFix: `Back up, then update: download compose.quickstart.yml and compose.quickstart.seccomp.json again, then run ${compose} pull and ${compose} up -d.`,
    keyRefused:
      "OneUptime did not accept the cluster key in the server-secrets volume, so it runs with another one and the doctor cannot ask it how it is.",
    keyRefusedFix: `Run ${withTheKey}, so OneUptime runs with the key in the volume, or with ONEUPTIME_SECRET from .env.`,
    keyPlaceholder:
      "OneUptime runs with an ONEUPTIME_SECRET that is empty or still a value OneUptime ships, which it refuses from every caller, so the doctor cannot ask it how it is.",
    keyPlaceholderFix: `Set ONEUPTIME_SECRET in .env to a long random value (openssl rand -hex 32) and run ${withTheKey}, so OneUptime runs with it.`,
    unreadableFix: `Read the app's log: ${appLog}`,
    uncheckedFix: null,
    productsSetBy: "set by SERVER_PRODUCTS in .env",
    productsUnknown: "SERVER_PRODUCTS in .env",
    productsUnknownFix: `Use everything, monitoring-and-status-pages, incident-response, or product keys such as monitors,incidents,status-pages, then run ${compose} up -d. See ${PRODUCTS_GUIDE}`,
    ingestionUnneededFix: `set DISABLE_TELEMETRY_INGESTION=true in .env, then run ${compose} up -d.`,
  };
};

/*
 * The doctor's own words on Kubernetes, about the Helm release. given:
 * { namespace, release, kubectl (the kubectl a person types against this
 * cluster: "kubectl", or with --context), doctor (what runs the doctor
 * again: "oneuptime doctor --kubernetes", or diagnose.sh's "this script"),
 * answerSeconds }.
 */
const kubernetesWordsOf = (given) => {
  const namespace = (given && given.namespace) || "oneuptime";
  const release = (given && given.release) || "oneuptime";
  const kubectl = (given && given.kubectl) || "kubectl";
  const doctor = (given && given.doctor) || "oneuptime doctor --kubernetes";
  const appLog = `${kubectl} -n ${namespace} logs deploy/${release}-app --tail=200`;

  return {
    answerSeconds: (given && given.answerSeconds) || 20,
    notAnsweringFix: `Read the app pod's log: ${appLog}. Then run ${doctor} again.`,
    tooOldFix: `Upgrade OneUptime to the latest chart with helm upgrade, then run ${doctor} again.`,
    keyRefused:
      "OneUptime did not accept the ONEUPTIME_SECRET its own app pod runs with, so the doctor cannot ask it how it is: its pods run with different keys.",
    keyRefusedFix: `Restart the app so every pod runs with the same key: ${kubectl} -n ${namespace} rollout restart deploy/${release}-app. Then run ${doctor} again.`,
    keyPlaceholder:
      "Could not ask OneUptime how it is: oneuptimeSecret (ONEUPTIME_SECRET in the app pod) is empty or still a value OneUptime ships, and OneUptime refuses that value from every caller.",
    keyPlaceholderFix: `Set oneuptimeSecret in your Helm values to a long random value, such as the output of openssl rand -hex 32, or put one in the Secret that externalSecrets.oneuptimeSecret names. Then run helm upgrade, and ${doctor} again.`,
    unreadableFix: `Read the app pod's log: ${appLog}.`,
    uncheckedFix: `See Admin > OneUptime Health, and read the app pod's log: ${appLog}`,
    productsSetBy:
      "set by products.onThisServer in your Helm values (SERVER_PRODUCTS)",
    productsUnknown:
      "SERVER_PRODUCTS (products.onThisServer in your Helm values)",
    productsUnknownFix: `Use everything, monitoring-and-status-pages, incident-response, or product keys such as monitors,incidents,status-pages, then run helm upgrade. See ${PRODUCTS_GUIDE}`,
    ingestionUnneededFix:
      "set telemetry.disableIngestion: true in your Helm values, then run helm upgrade.",
  };
};

// What came back, in a few words: "HTTP 502", "connection refused".
const answerOf = (response) => {
  if (!response) {
    return "no answer";
  }

  if (response.error) {
    const words = {
      ECONNREFUSED: "connection refused",
      ENOTFOUND: "the name does not resolve",
      EAI_AGAIN: "the name does not resolve",
      ETIMEDOUT: "no answer in time",
      ECONNRESET: "the connection was closed",
      EHOSTUNREACH: "the host cannot be reached",
    };

    return words[response.error] || response.error;
  }

  return `HTTP ${response.status}`;
};

// A path the server's answer gives, "/admin/...": the answer came over the network.
const answeredPathOf = (value) => {
  const text = typeof value === "string" ? value.trim() : "";

  return text.indexOf("/") === 0 ? text : null;
};

/*
 * Where a finding the server answered is fixed: its page of the Admin
 * Dashboard, on the OneUptime at publicUrl, else its guide; null when it
 * names neither. Every doctor links a finding so - the CLI's server-health
 * check too (packages/CLI/Utils/ServerHealth.ts).
 */
const serverLinkOf = (entry, publicUrl) => {
  const adminPath = answeredPathOf(entry && entry.adminPath);

  if (adminPath) {
    return `${publicUrl || ""}${adminPath}`;
  }

  const guidePath = answeredPathOf(entry && entry.guidePath);

  return guidePath ? `${GUIDES_ORIGIN}${guidePath}` : null;
};

// The fix line of a finding the server answered: its fix and where to make it.
const serverFixOf = (entry, publicUrl) => {
  const where = serverLinkOf(entry, publicUrl);

  if (String(entry.id || "").indexOf("setup-") === 0 && where) {
    return answeredPathOf(entry.adminPath)
      ? `Set it up at ${where}`
      : `See ${where}`;
  }

  if (entry.fixSentence && where) {
    return `${entry.fixSentence} ${where}`;
  }

  return entry.fixSentence || where;
};

/*
 * Where a finding the server answered is explained, with the commands that
 * confirm and fix it (#12794): its guide, on a line of its own, unless its
 * fix line ends with it already.
 */
const serverGuideOf = (entry, fix) => {
  const guidePath = answeredPathOf(entry.guidePath);
  const guide = guidePath ? `${GUIDES_ORIGIN}${guidePath}` : null;

  return guide && String(fix || "").indexOf(guide) === -1 ? guide : null;
};

/*
 * Pure: what to say about the server's own answer to POST
 * /api/admin/health/doctor: each of its findings, or why it did not answer.
 * response: { status, body, json }, { error } (an error code) or
 * { skipped: true } (asked inside the app's container or pod, which runs
 * with a key it refuses from every caller). publicUrl: where people open
 * OneUptime, for the Admin Dashboard's pages; words: the doctor's own
 * (composeWordsOf, the default, quickstartWordsOf or kubernetesWordsOf).
 */
const serverFindings = (response, publicUrl, words) => {
  const said = words || composeWordsOf();

  if (!response || response.error) {
    /*
     * Asked only once OneUptime is up (#12760): it did not say how it is,
     * as when a datastore hangs. Nothing found here is no all-clear: it
     * would end in "Everything looks right."
     */
    return [
      finding(
        "server-not-answering",
        "fix",
        response && response.error === "ETIMEDOUT"
          ? `OneUptime did not answer its own health check within ${said.answerSeconds} seconds, so the doctor could not tell how its databases, migrations, queues and setup are. A datastore may be hanging.`
          : `OneUptime did not answer its own health check (${answerOf(response)}), so the doctor could not tell how its databases, migrations, queues and setup are.`,
        said.notAnsweringFix,
      ),
    ];
  }

  if (response.status === 404) {
    return [
      finding(
        "server-too-old",
        "warn",
        "This version of OneUptime cannot tell the doctor how its databases, migrations, queues and setup are.",
        said.tooOldFix,
      ),
    ];
  }

  if (response.status === 400 || response.status === 401) {
    return [
      finding(
        "server-key-refused",
        "warn",
        said.keyRefused,
        said.keyRefusedFix,
      ),
    ];
  }

  // A key the app refuses from every caller, which the script that asks held back (DoctorInAppContainer.js).
  if (response.skipped) {
    return [
      finding(
        "server-key-placeholder",
        "warn",
        said.keyPlaceholder,
        said.keyPlaceholderFix,
      ),
    ];
  }

  if (response.status !== 200 || !response.json) {
    return [
      finding(
        "server-answer-unreadable",
        "warn",
        `OneUptime could not say how its databases, migrations, queues and setup are (${answerOf(response)}).`,
        said.unreadableFix,
      ),
    ];
  }

  const answer = response.json;
  const findings = [];
  // Info (#12885): worth knowing, nothing to fix - a note, after the rest.
  const notes = [];

  for (const entry of Array.isArray(answer.findings) ? answer.findings : []) {
    if (
      !entry ||
      !entry.sentence ||
      (entry.level !== "fix" &&
        entry.level !== "warn" &&
        entry.level !== "info")
    ) {
      continue;
    }

    const fix = entry.level === "info" ? null : serverFixOf(entry, publicUrl);
    const guide = serverGuideOf(entry, fix);
    // Lines under it, as written: a newer release's breaking changes.
    const details = (Array.isArray(entry.details) ? entry.details : [])
      .filter((line) => {
        return typeof line === "string" && line.trim();
      })
      .map((line) => {
        return `- ${line.trim()}`;
      });

    // With the server's own id, which --json keeps (#12821), and its guide (#12794).
    (entry.level === "info" ? notes : findings).push(
      Object.assign(
        finding(
          { id: entry.id, component: entry.title },
          entry.level === "info" ? "note" : entry.level,
          `${entry.title ? `${entry.title}: ` : ""}${entry.sentence}`,
          fix,
          details,
        ),
        { source: "server", sentence: entry.sentence },
        guide ? { guide: guide } : {},
      ),
    );
  }

  /*
   * The checks that could not run and are no finding of their own, a note
   * for each reason (#12759, UncheckedChecks): while one is, nothing says
   * the server is all right.
   */
  for (const note of uncheckedNotesOf(answer)) {
    findings.push(
      Object.assign(
        finding(
          "server-checks-not-run",
          "note",
          note.message,
          said.uncheckedFix,
        ),
        {
          uncheckedCount: note.count,
          serverCheckedCount: note.checkedCount,
        },
      ),
    );
  }

  if (findings.length === 0) {
    /*
     * The queues are moving only when the server read that a server takes
     * jobs from each of them and their scheduled jobs are on time (#12927):
     * it lists "queue-workers" as checked. Where Valkey refuses CLIENT
     * LIST, or from a server older than that check, nobody knows.
     */
    const isQueueWorkersChecked =
      Array.isArray(answer.checked) &&
      answer.checked.indexOf("queue-workers") !== -1;

    findings.push(
      finding(
        "server-healthy",
        "ok",
        isQueueWorkersChecked
          ? "PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up."
          : "PostgreSQL, ClickHouse and Valkey answer, migrations are complete and the server is set up.",
      ),
    );

    if (!isQueueWorkersChecked) {
      findings.push(
        finding(
          "queue-workers-unchecked",
          "note",
          "Whether a server takes jobs from the background queues could not be read: Valkey may not list its connections (CLIENT LIST), or OneUptime is older than this check.",
        ),
      );
    }
  }

  const version = answer.version || {};

  if (version.current && !version.isUpdateAvailable) {
    findings.push(
      finding(
        "version-current",
        "ok",
        version.latest
          ? `OneUptime ${version.current}, the latest release.`
          : `OneUptime ${version.current}.`,
      ),
    );
  }

  return findings.concat(notes);
};

// "Logs", "Logs and Traces", "Logs, Metrics and Traces", "A, B, C, D, E, F and 3 more".
const productList = (products) => {
  const titles = products.map((entry) => {
    return String(entry.title || entry.product || "");
  });

  if (titles.length > PRODUCTS_NAMED) {
    return `${titles.slice(0, PRODUCTS_NAMED).join(", ")} and ${titles.length - PRODUCTS_NAMED} more`;
  }

  return listed(titles);
};

/*
 * Pure: which products the server switches off (#7481), from the server's
 * answer (`products`, Common's InstallationHealthUtil.getProducts), so that
 * "where did Logs go?" is answered on the command line too. A product an
 * admin switched off is a choice, not a fault: notes, shown whenever there
 * are any and never counted. Only what SERVER_PRODUCTS got wrong, while it
 * is what applies, is worth a look. An older server says nothing of them.
 */
const productsFindings = (products, publicUrl, words) => {
  if (!products || typeof products !== "object") {
    return [];
  }

  const said = words || composeWordsOf();
  const findings = [];
  const switchedOff = Array.isArray(products.switchedOff)
    ? products.switchedOff
    : [];
  const offByIngestion = Array.isArray(products.offByIngestion)
    ? products.offByIngestion
    : [];
  const unknownNames = Array.isArray(products.unknownNames)
    ? products.unknownNames.filter((name) => {
        return typeof name === "string" && name;
      })
    : [];
  const isSaved = products.source === "saved";

  if (switchedOff.length === 0) {
    findings.push(
      finding(
        "products-all-on",
        "ok",
        "Products: every product is switched on.",
      ),
    );
  } else {
    const count = `${products.onCount} of ${products.switchableCount} on`;
    const where = isSaved
      ? `set in the Admin Dashboard${publicUrl ? ` at ${publicUrl}${PRODUCTS_ADMIN_PATH}` : ""}`
      : said.productsSetBy;

    findings.push(
      finding(
        "products-switched-off",
        "note",
        products.presetTitle
          ? `Products: ${products.presetTitle} (${count}), ${where}.`
          : `Products: ${count}, ${where}. Switched off: ${productList(switchedOff)}.`,
      ),
    );
  }

  // Once an admin saved the page, SERVER_PRODUCTS no longer applies.
  if (!isSaved && unknownNames.length > 0) {
    findings.push(
      finding(
        "products-unknown-names",
        "warn",
        `${said.productsUnknown} names what OneUptime does not know, so it left ${unknownNames.length === 1 ? "it" : "them"} out: ${unknownNames.join(", ")}.`,
        said.productsUnknownFix,
      ),
    );
  }

  if (products.isTelemetryIngestionStopped && offByIngestion.length > 0) {
    findings.push(
      finding(
        "telemetry-ingestion-stopped",
        "note",
        `Telemetry ingestion is stopped (DISABLE_TELEMETRY_INGESTION=true), so ${productList(offByIngestion)} ${offByIngestion.length === 1 ? "is" : "are"} off for every project.`,
      ),
    );
  }

  if (products.shouldSuggestStoppingIngestion) {
    findings.push(
      finding(
        "telemetry-ingestion-unneeded",
        "note",
        `Every telemetry product is switched off, but telemetry ingestion still runs. You can also stop it to save memory: ${said.ingestionUnneededFix}`,
      ),
    );
  }

  return findings;
};

module.exports = {
  GUIDES_ORIGIN,
  PRODUCTS_GUIDE,
  PRODUCTS_ADMIN_PATH,
  PRODUCTS_NAMED,
  composeWordsOf,
  quickstartWordsOf,
  kubernetesWordsOf,
  answerOf,
  serverLinkOf,
  serverFixOf,
  serverGuideOf,
  serverFindings,
  productList,
  productsFindings,
};
