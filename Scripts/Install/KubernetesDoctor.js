/*
 * `oneuptime doctor --kubernetes`: the doctor of a OneUptime that runs on
 * Kubernetes, on any computer that has kubectl - Windows included - with
 * no bash, jq or curl (#12819).
 *
 * WHY
 *
 * HelmChart/Public/diagnose.sh checks a Helm release, but it is bash: on
 * Windows it does not run, and its findings were its own. This doctor runs
 * the checks people need first, with the ids, levels and words diagnose.sh
 * gives them, prints them as `npm run doctor` prints its own (DoctorOutput.js),
 * and prints the same JSON with --json (DoctorReport.js), so a script reads
 * one shape from either target:
 *
 *   - whether kubectl reaches the cluster, which namespace and release
 *     OneUptime runs as, and what Kubernetes lets this kubeconfig do there;
 *   - each pod: containers that cannot start, crash, are killed for memory,
 *     restart or are not ready, with how their last run ended and the last
 *     lines of its log; evicted pods; volumes that would not mount; the
 *     conditions of the nodes they run on;
 *   - the migrate Job of an upgrade: failed, slow or trying again;
 *   - PersistentVolumeClaims that never bound, and why;
 *   - HorizontalPodAutoscalers at their maximum;
 *   - what the chart found in your values when it last rendered them;
 *   - OneUptime's own checks, asked inside the app pod with the key it runs
 *     with, which never leaves the pod (AppDoctorAnswer.js), and said by
 *     ServerFindings.js, as on Docker Compose;
 *   - whether the address people open reaches this OneUptime from this
 *     computer, with a certificate it trusts;
 *   - whether the gateway Service's OTLP over gRPC port (nginx.ports.otlpGrpc)
 *     answers with a grpc-status from inside the app pod, and from this
 *     computer when the Service has an external address (#13104);
 *   - with --logs, the errors each component logged.
 *
 * diagnose.sh also checks the datastores from inside their pods, resource
 * use, the ingress and the gateway, and writes a support bundle: it stays
 * for those.
 *
 * kubectl is how it talks to the cluster: it reads your kubeconfig, signs
 * in as your cloud's plugin does, and runs a command in a pod, which Node.js
 * alone cannot. It runs without a shell, with nothing on its standard input,
 * so a kubeconfig without credentials fails rather than waits.
 *
 * Exit codes, as diagnose.sh's: 0 when nothing is to fix, 1 when something
 * is, 2 when a check could not run (or none could) - one of its own, or one
 * of OneUptime's own (#13101). `npm run doctor` exits 0 and 1 the same way,
 * and 2 only when it could not finish: OneUptime's checks that could not
 * run are notes there.
 *
 * CommonJS with no dependencies but its neighbours, as the other install
 * scripts: the CLI's bundle holds it, and `node KubernetesDoctor.js` runs it
 * from a checkout of the repository.
 */

const { spawnSync } = require("child_process");
const http = require("http");
const https = require("https");
const { finding } = require("./DoctorFinding");
const { doctorReportOf, quietLinesOf } = require("./DoctorReport");
const { linesOf, summaryOf } = require("./DoctorOutput");
const {
  kubernetesWordsOf,
  productsFindings,
  serverFindings,
} = require("./ServerFindings");
const {
  appAnswerOf,
  appDoctorScript,
  markedAnswerOf,
} = require("./AppDoctorAnswer");
const {
  ASK_TIMEOUT_MS,
  PROXY_PROTOCOL_HEADER,
  TRACE_EXPORT_PATH,
  askOtlpGrpc,
  kubernetesOtlpGrpcEnvOf,
  kubernetesOtlpGrpcFindings,
  kubernetesOtlpGrpcFromHereFindings,
  kubernetesOtlpGrpcServiceOf,
} = require("./OtlpGrpcCheck");
const { uncheckedCountOf } = require("./UncheckedChecks");

// The command that runs this doctor again, in its fixes.
const DOCTOR_COMMAND = "oneuptime doctor --kubernetes";

// Where the Kubernetes guide explains what to check.
const KUBERNETES_DOCS_URL =
  "https://oneuptime.com/docs/installation/kubernetes#troubleshooting";

// How long one kubectl call may take, and one in the app pod (whose script gives up at 20 seconds).
const KUBECTL_TIMEOUT_MS = 60 * 1000;
const EXEC_TIMEOUT_MS = 40 * 1000;
const APP_ANSWER_SECONDS = 20;

// How many seconds a request from this computer to the address may take.
const ADDRESS_TIMEOUT_MS = 10 * 1000;

// The line the in-pod OTLP over gRPC probe prints its JSON answer on (#13104).
const OTLP_GRPC_ANSWER_MARK = "oneuptime-otlp-grpc-answer:";

// From this many restarts, a container that restarts is worth a look.
const RESTARTS_WORTH_A_LOOK = 5;
// A restart in the last hour is worth a look, a kill for memory in the last day.
const RECENT_RESTART_SECONDS = 60 * 60;
const RECENT_OOM_SECONDS = 24 * 60 * 60;
// A pod Running but not Ready for longer than this is to fix.
const NOT_READY_AFTER_SECONDS = 300;
// A migrate Job that runs longer than this is worth a look.
const MIGRATE_SLOW_AFTER_SECONDS = 900;
// A volume that would not mount in the last hour.
const RECENT_MOUNT_SECONDS = 60 * 60;

// How many lines of a stopped container's log are shown, and how many errors of a component's with --logs.
const CRASH_LOG_LINES = 20;
const LOG_ERRORS_SHOWN = 10;
// How far back --logs reads, unless --since says.
const DEFAULT_SINCE = "1h";

// A log line that reports an error, as npm run doctor and diagnose.sh find one.
const ERROR_WORDS =
  /(^|[^A-Za-z0-9_])(error|fatal|exception|panic|failed|unhandled)([^A-Za-z0-9_]|$)/i;
const STACK_FRAME = /^\s+at /;

/*
 * How the migrate Job's refusal of an upgrade that skips a major version
 * starts (#12864, packages/Common/Server/Utils/Database/MigratedVersion.ts),
 * and the major versions it says to take in turn ("v16 -> v17 -> v18"), as
 * diagnose.sh reads them.
 */
const MAJOR_SKIP_REFUSAL_WORDS = "Refusing to skip multiple major versions";
const MAJOR_SKIP_STEPS = /one major version at a time \((v\d+(?: -> v\d+)+)\)/;

const CRASHING_REASONS = [
  "CrashLoopBackOff",
  "RunContainerError",
  "Error",
  "OOMKilled",
  "ContainerCannotRun",
  "StartError",
];
const PULL_REASONS = [
  "ErrImagePull",
  "ImagePullBackOff",
  "ErrImageNeverPull",
  "InvalidImageName",
];
const NOT_CREATED_REASONS = [
  "CreateContainerConfigError",
  "CreateContainerError",
  "PreCreateHookError",
  "PreStartHookError",
  "PostStartHookError",
];

// What each access check needs, for the findings that name what it leaves out (diagnose.sh's).
const EXEC_CHECKS =
  "OneUptime's own checks, and the address people open as OneUptime knows it";
const LOGS_CHECKS =
  "each OneUptime component's log, and the log of a container that stopped";
const EVENTS_CHECKS =
  "why a pod waits for a node or is not ready, and volumes that would not mount";
const PVCS_CHECKS = "the PersistentVolumeClaims";

// npm run doctor's options that make no sense here: they fix, or find a reference in, a Docker Compose host.
const COMPOSE_OPTIONS = ["--fix", "--yes", "--reference"];

// One line of text, at most `limit` characters.
const oneLine = (text, limit) => {
  const line = String(text === undefined || text === null ? "" : text)
    .replace(/\s+/g, " ")
    .trim();

  return line.length > (limit || 300)
    ? `${line.slice(0, limit || 300)}...`
    : line;
};

// How long a number of seconds is, for a person: "12 minutes", "3 hours".
const spanWords = (seconds) => {
  if (seconds < 120) {
    return `${seconds} seconds`;
  }

  if (seconds < 7200) {
    return `${Math.floor(seconds / 60)} minutes`;
  }

  if (seconds < 172800) {
    return `${Math.floor(seconds / 3600)} hours`;
  }

  return `${Math.floor(seconds / 86400)} days`;
};

// Seconds from a Kubernetes time to now, or null for none.
const secondsSince = (time, now) => {
  const at = Date.parse(String(time || ""));

  if (Number.isNaN(at)) {
    return null;
  }

  return Math.max(0, Math.floor((now.getTime() - at) / 1000));
};

// A check that could not run: worth a look, and the report's `skipped`.
const skippedFinding = (id, component, message, fix) => {
  return Object.assign(
    finding({ id: id, component: component }, "warn", message, fix),
    {
      isSkipped: true,
    },
  );
};

/*
 * Pure: a --since kubectl reads, as diagnose.sh's logs_since_of: 30m, 6h,
 * 90s, days as hours (2d is 48h, which kubectl reads), or kubectl's own
 * 1h30m. null for anything else.
 */
const logsSinceOf = (given) => {
  const text = String(given || "");
  const simple = /^([0-9]+)([dhms])$/.exec(text);

  if (simple) {
    const count = Number(simple[1]);

    if (count === 0) {
      return null;
    }

    return simple[2] === "d" ? `${count * 24}h` : `${count}${simple[2]}`;
  }

  return /^([0-9]+(\.[0-9]+)?[hms])+$/.test(text) && /[1-9]/.test(text)
    ? text
    : null;
};

/*
 * Pure: a --since in words, as diagnose.sh's logs_window_words: "in the
 * last hour", "in the last 6 hours", "in the last 2 days", "in the last
 * 1h30m".
 */
const logsWindowWords = (since) => {
  const simple = /^([0-9]+)([hms])$/.exec(since);

  if (!simple) {
    return `in the last ${since}`;
  }

  let count = Number(simple[1]);
  let unit =
    simple[2] === "h" ? "hour" : simple[2] === "m" ? "minute" : "second";

  if (unit === "hour" && count >= 48 && count % 24 === 0) {
    count = count / 24;
    unit = "day";
  }

  return count === 1 ? `in the last ${unit}` : `in the last ${count} ${unit}s`;
};

/*
 * Pure: the options of a run, from its arguments: { namespace, release,
 * context, json, quiet, all, logs, since, component } or { problem, fix }
 * for one it does not take. --json wins over --quiet, as with npm run
 * doctor and diagnose.sh.
 */
const optionsOf = (argv) => {
  const options = {
    namespace: null,
    release: null,
    context: null,
    json: false,
    quiet: false,
    all: false,
    logs: false,
    since: DEFAULT_SINCE,
    component: null,
  };
  const valued = {
    "-n": "namespace",
    "--namespace": "namespace",
    "-r": "release",
    "--release": "release",
    "--context": "context",
    "--kube-context": "context",
    "--since": "since",
    "--component": "component",
  };

  for (let index = 0; index < argv.length; index += 1) {
    const argument = String(argv[index]);
    const equals = argument.indexOf("=");
    const name =
      argument.indexOf("--") === 0 && equals !== -1
        ? argument.slice(0, equals)
        : argument;

    if (valued[name]) {
      const value =
        name !== argument ? argument.slice(equals + 1) : argv[(index += 1)];

      if (
        value === undefined ||
        value === "" ||
        String(value).indexOf("-") === 0
      ) {
        return { problem: `${name} needs a value.` };
      }

      options[valued[name]] = String(value);

      // --since and --component read the logs too, as diagnose.sh's.
      if (name === "--since" || name === "--component") {
        options.logs = true;
      }

      continue;
    }

    if (argument === "--json") {
      options.json = true;
    } else if (argument === "--quiet") {
      options.quiet = true;
    } else if (argument === "--all") {
      options.all = true;
    } else if (argument === "--logs") {
      options.logs = true;
    } else if (argument === "--bundle") {
      return {
        problem:
          "--bundle is diagnose.sh's on Kubernetes: it gathers the pods' logs and descriptions, the Helm values and OneUptime's own report into one archive.",
        // From the OneUptime it checks, as the Kubernetes guide says: GitHub's copy names neither its host nor its release.
        fix: "Download diagnose.sh from your OneUptime, curl -fsSL https://<your OneUptime>/install/diagnose -o diagnose.sh (from https://oneuptime.com/install/diagnose while yours does not answer), run bash diagnose.sh --bundle, with -n and -r as here, and attach the archive it writes.",
      };
    } else if (COMPOSE_OPTIONS.indexOf(name) !== -1) {
      return {
        problem: `${name} is npm run doctor's, on Docker Compose, so it goes with oneuptime doctor --compose, not --kubernetes.`,
        fix: `Run ${DOCTOR_COMMAND} without it.`,
      };
    } else {
      return { problem: `${argument} is not an option of ${DOCTOR_COMMAND}.` };
    }
  }

  const since = logsSinceOf(options.since);

  if (since === null) {
    return {
      problem: `--since ${options.since} is not a time to read the logs from.`,
      fix: "Give how far back to read, such as --since 30m, --since 6h or --since 2d.",
    };
  }

  options.since = since;
  options.quiet = options.quiet && !options.json;

  return options;
};

/*
 * Runs kubectl, as spawnSync does: no shell, nothing on standard input,
 * found on the PATH of this process's environment, named so that the CLI's
 * tests can set it.
 */
const defaultKubectl = (args, options) => {
  return spawnSync("kubectl", args, {
    env: process.env,
    encoding: "utf8",
    input: "",
    stdio: ["pipe", "pipe", "pipe"],
    timeout: (options && options.timeout) || KUBECTL_TIMEOUT_MS,
    maxBuffer: 64 * 1024 * 1024,
    windowsHide: true,
  });
};

const succeeded = (result) => {
  return Boolean(result) && !result.error && result.status === 0;
};

// Why a kubectl call failed, in kubectl's own words: its first line.
const whyOf = (result) => {
  if (!result) {
    return "kubectl did not run";
  }

  if (result.error) {
    const code =
      result.error.code || result.error.message || String(result.error);

    if (code === "ENOENT") {
      return "kubectl is not on PATH";
    }

    return code === "ETIMEDOUT"
      ? "kubectl did not finish in time"
      : String(code);
  }

  // Not kubectl's notices: the container it chose, a warning, its own log lines (#13099).
  const said = String(result.stderr || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter((line) => {
      return (
        line && !/^(Defaulted container |Warning: |[IWEF]\d{4} )/.test(line)
      );
    })[0];

  return said ? oneLine(said, 300) : "kubectl gave no reason";
};

/*
 * Pure: why the app pod's own command (`runner`: oneuptime, or node on a
 * Node.js image before Rust's) could not run, which Kubernetes did not
 * refuse (that is access-exec-refused), from kubectl's words and the pod's
 * state, in diagnose.sh's words (#13099): { cause, fix }, `cause` the words
 * after the pod's name in a finding. Never the exec permission: the doctor
 * is run when the app is down, and a permission it has would not help.
 */
const appExecFailureOf = (pod, release, namespace, result, runner) => {
  const name = nameOf(pod);
  const node = (pod.spec && pod.spec.nodeName) || "";
  const ready = conditionOf(pod, "Ready");
  const container = ((pod.status && pod.status.containerStatuses) || []).find(
    (entry) => {
      return entry && entry.name === `${release}-app`;
    },
  );
  const waiting =
    (container &&
      container.state &&
      container.state.waiting &&
      container.state.waiting.reason) ||
    "";
  const said = whyOf(result);
  // How the command ended, when it printed nothing: killed for its memory, 137.
  const why = /^command terminated with exit code \d+$/.test(said)
    ? `${runner || "oneuptime"} printed nothing: ${said}`
    : said;
  const again = `Then run ${DOCTOR_COMMAND} again.`;

  if (/error dialing backend|no preferred addresses|:10250/.test(why)) {
    return {
      cause: `: the API server could not reach the Kubernetes node it runs on${node ? `, ${node}` : ""} (${why})`,
      fix: `Check that node: kubectl get node${node ? ` ${node}` : ""}, then kubectl describe node${node ? ` ${node}` : ""}. The API server reaches a pod's containers through its node's kubelet (port 10250), for kubectl exec and logs alike: a node that is down or NotReady, or a firewall in between, stops both. ${again}`,
    };
  }

  const cause = /container not found|is not running|stopped container/.test(why)
    ? `, whose app container is not running (${why})`
    : waiting
      ? `, whose app container is in ${waiting} (${why})`
      : ready && ready.status !== "True"
        ? `, which is not Ready (${why})`
        : null;

  if (!cause) {
    return {
      cause: ` (${why})`,
      fix: `Run ${DOCTOR_COMMAND} again. If it fails the same way, kubectl's error says what stopped it.`,
    };
  }

  return {
    cause: cause,
    fix: `Read why the app container is not running or not ready: kubectl -n ${namespace} describe pod ${name}, and its log, kubectl -n ${namespace} logs ${name} -c ${release}-app --previous (the run before its last restart). A crash-looping pod's own finding quotes the error it ended with. ${again}`,
  };
};

// Whether Kubernetes said no: RBAC, or a policy that turns exec away.
const isRefused = (result) => {
  return (
    Boolean(result) && String(result.stderr || "").indexOf("(Forbidden)") !== -1
  );
};

/*
 * Pure: whether an exec in the app pod failed because its image has no
 * `binary`, as diagnose.sh's app_exec_missing_binary: the Rust image has
 * the `oneuptime` binary and no Node.js, the Node.js images before it the
 * reverse. Never a refusal, nor a container that is not running.
 */
const isMissingBinary = (result, binary) => {
  if (!result || result.error || result.status === 0 || isRefused(result)) {
    return false;
  }

  const said = String(result.stderr || "");

  return (
    said.indexOf("executable file not found") !== -1 ||
    said.indexOf(`exec: "${binary}":`) !== -1 ||
    said.indexOf(`exec: '${binary}':`) !== -1 ||
    said.indexOf(`${binary}: not found`) !== -1 ||
    said.toLowerCase().indexOf(`${binary}: no such file or directory`) !== -1
  );
};

/*
 * Pure: the finding `oneuptime in-container otlp-grpc cluster` printed in
 * the app pod, a line in diagnose.sh's words (level|id|component|message|fix):
 * the finding kubernetesOtlpGrpcFindings makes of the Node.js probe's
 * answer, in the same words. Null when it printed no such line.
 */
const otlpGrpcFindingOf = (result) => {
  if (!result || result.error) {
    return null;
  }

  const line = String(result.stdout || "")
    .split("\n")
    .map((entry) => {
      return entry.trim();
    })
    .find((entry) => {
      return /^(ok|info|warn|fail)\|otlp-grpc-[a-z0-9-]+\|[a-z0-9-]+\|/.test(
        entry,
      );
    });

  if (!line) {
    return null;
  }

  const parts = line.split("|");

  return {
    id: parts[1],
    component: parts[2],
    level: parts[0],
    message: parts[3] || "",
    fix: parts.slice(4).join("|") || null,
    details: [],
  };
};

const jsonOf = (result) => {
  if (!succeeded(result)) {
    return null;
  }

  try {
    return JSON.parse(result.stdout);
  } catch (_error) {
    return null;
  }
};

const itemsOf = (json) => {
  return json && Array.isArray(json.items) ? json.items : [];
};

const labelsOf = (object) => {
  return (object && object.metadata && object.metadata.labels) || {};
};

const nameOf = (object) => {
  return (object && object.metadata && object.metadata.name) || "";
};

// Whether a pod is OneUptime's: labelled so, or of the release (its datastores' operators' pods too).
const isOneUptimePod = (pod, release) => {
  const labels = labelsOf(pod);

  return (
    labels.appname === "oneuptime" ||
    labels["app.kubernetes.io/instance"] === release ||
    labels["cnpg.io/cluster"] === `${release}-postgresql-cnpg` ||
    labels["clickhouse.altinity.com/chi"] === `${release}-clickhouse-altinity`
  );
};

// A pod's component: its app label without "<release>-" (app, probe-one), else what its operator names it.
const componentOf = (pod, release) => {
  const labels = labelsOf(pod);
  const app = String(labels.app || "");

  if (app.indexOf(`${release}-`) === 0) {
    return app.slice(release.length + 1);
  }

  if (labels["cnpg.io/cluster"] === `${release}-postgresql-cnpg`) {
    return "postgresql";
  }

  if (
    labels["clickhouse.altinity.com/chi"] === `${release}-clickhouse-altinity`
  ) {
    return "clickhouse";
  }

  return labels["app.kubernetes.io/name"] || app || nameOf(pod);
};

const conditionOf = (pod, type) => {
  const conditions =
    (pod &&
      pod.status &&
      Array.isArray(pod.status.conditions) &&
      pod.status.conditions) ||
    [];

  for (const condition of conditions) {
    if (condition && condition.type === type) {
      return condition;
    }
  }

  return null;
};

// The first pod of a component whose Ready condition is True, else the first Running one.
const readyPodOf = (pods, release, component) => {
  const running = pods.filter((pod) => {
    return (
      isOneUptimePod(pod, release) &&
      componentOf(pod, release) === component &&
      pod.status &&
      pod.status.phase === "Running" &&
      !pod.metadata.deletionTimestamp
    );
  });
  const ready = running.filter((pod) => {
    const condition = conditionOf(pod, "Ready");
    return condition && condition.status === "True";
  });

  return ready[0] || running[0] || null;
};

/*
 * Pure: the namespace's events, the latest first: { kind, name, reason,
 * time, message }. The scheduler's have an eventTime and no lastTimestamp.
 */
const eventsOf = (json) => {
  return itemsOf(json)
    .map((event) => {
      const involved = event.involvedObject || {};

      return {
        kind: involved.kind || "",
        name: involved.name || "",
        reason: event.reason || "",
        time:
          event.lastTimestamp ||
          event.eventTime ||
          event.firstTimestamp ||
          (event.metadata && event.metadata.creationTimestamp) ||
          "",
        message: oneLine(event.message, 300),
      };
    })
    .sort((a, b) => {
      return a.time < b.time ? 1 : a.time > b.time ? -1 : 0;
    });
};

// The message of the latest event about a kind's object, with a reason, whose message holds `holding`.
const latestEventOf = (events, kind, name, reason, holding) => {
  for (const event of events) {
    if (
      event.kind === kind &&
      event.name === name &&
      (!reason || event.reason === reason) &&
      (!holding || event.message.indexOf(holding) !== -1)
    ) {
      return event.message;
    }
  }

  return "";
};

/*
 * Why a container stopped, as lines under its finding: how its last run
 * ended, the message it left, and the last lines of that run's log, its
 * error lines first; and its first error line, for the finding to quote.
 * readLog(pod, container) is the log of its run before this one, or null.
 */
const crashCauseOf = (given) => {
  const details = [];
  const ended =
    given.endedSeconds === null ? "" : ` ${spanWords(given.endedSeconds)} ago`;

  if (ended || given.how) {
    details.push(
      `Its last run ended${ended}${given.how ? ` with ${given.how}` : ""}.`,
    );
  }

  const left = String(given.terminationMessage || "")
    .split("\n")
    .filter((line) => {
      return line.trim();
    })
    .slice(-5)
    .map((line) => {
      return oneLine(line, 300);
    });

  if (left.length > 0) {
    details.push("The message it left:");
    for (const line of left) {
      details.push(`  ${line}`);
    }
  }

  let errors = [];

  if (given.log === null) {
    details.push(given.logWhyNot || "Its log could not be read.");
  } else {
    const lines = String(given.log || "")
      .split("\n")
      .filter((line) => {
        return line.trim();
      });

    errors = lines.filter((line) => {
      return ERROR_WORDS.test(line) && !STACK_FRAME.test(line);
    });

    if (lines.length > 0) {
      details.push(
        `Its last lines, errors first (kubectl -n ${given.namespace} logs ${given.pod} -c ${given.container} --previous):`,
      );

      const shown = [];

      for (const line of errors
        .slice(0, 5)
        .concat(lines.slice(-CRASH_LOG_LINES))) {
        const text = oneLine(line, 300);

        if (shown.indexOf(text) === -1 && shown.length < CRASH_LOG_LINES) {
          shown.push(text);
        }
      }

      for (const line of shown) {
        details.push(`  ${line}`);
      }
    }
  }

  if (errors.length === 0) {
    errors = left.filter((line) => {
      return ERROR_WORDS.test(line);
    });
  }

  return {
    details: details,
    line: errors.length > 0 ? oneLine(errors[0], 300) : "",
  };
};

/*
 * Pure but for readCrash: what stops the namespace's pods, container by
 * container, as diagnose.sh's check_pod_signals finds it. given: { pods (the
 * namespace's), events (eventsOf), now, namespace, readCrash(pod, container,
 * statuses) ({ terminationMessage, log, logWhyNot }) }. Returns { findings,
 * nodes (the nodes the pods run on) }.
 */
const podSignalFindings = (given) => {
  const findings = [];
  const nodes = [];
  const waitingPods = [];
  const evicted = [];
  const ns = given.namespace;

  for (const pod of given.pods) {
    const name = nameOf(pod);
    const status = pod.status || {};
    const phase = status.phase || "";

    if (phase === "Failed" && status.reason === "Evicted") {
      evicted.push(`${name} (${oneLine(status.message, 200) || "evicted"})`);
    }

    // Finished, failed or going away: nothing of it to fix.
    if (
      phase === "Succeeded" ||
      phase === "Failed" ||
      pod.metadata.deletionTimestamp
    ) {
      continue;
    }

    if (phase === "Pending") {
      waitingPods.push(name);
    }

    if (
      pod.spec &&
      pod.spec.nodeName &&
      nodes.indexOf(pod.spec.nodeName) === -1
    ) {
      nodes.push(pod.spec.nodeName);
    }

    let isFlagged = false;
    const containers = [];

    for (const entry of status.initContainerStatuses || []) {
      containers.push({ isInit: true, entry: entry });
    }

    for (const entry of status.containerStatuses || []) {
      containers.push({ isInit: false, entry: entry });
    }

    for (const each of containers) {
      const entry = each.entry || {};
      const container = entry.name || "";
      const kind = each.isInit ? "Init container" : "Container";
      const state = entry.state || {};
      const lastState = (entry.lastState && entry.lastState.terminated) || {};
      const restarts = Number(entry.restartCount) || 0;
      let waiting = (state.waiting && state.waiting.reason) || "";
      const waitingMessage = (state.waiting && state.waiting.message) || "";
      const terminated = (state.terminated && state.terminated.reason) || "";
      const lastReason = lastState.reason || "";

      // An init container that failed holds the pod before it starts.
      if (each.isInit && terminated && terminated !== "Completed" && !waiting) {
        waiting = terminated;
      }

      let how =
        lastState.exitCode !== undefined && lastState.exitCode !== null
          ? `exit code ${lastState.exitCode}`
          : "";

      if (lastReason && lastReason !== "Error") {
        how = how ? `${how} (${lastReason})` : lastReason;
      }

      const endedSeconds = secondsSince(lastState.finishedAt, given.now);
      const times = restarts === 1 ? "once" : `${restarts} times`;
      const crashCause = () => {
        const read = given.readCrash(
          name,
          container,
          each.isInit ? "initContainerStatuses" : "containerStatuses",
        );

        return crashCauseOf({
          namespace: ns,
          pod: name,
          container: container,
          endedSeconds: endedSeconds,
          how: how,
          terminationMessage: lastState.message || "",
          log: read.log,
          logWhyNot: read.logWhyNot,
        });
      };
      let isCrashing = false;

      if (CRASHING_REASONS.indexOf(waiting) !== -1) {
        isFlagged = true;
        isCrashing = true;

        // One killed for its memory gets the OOMKilled finding below.
        if (lastReason !== "OOMKilled") {
          const cause = crashCause();
          const said = `${how ? `: its last run ended with ${how}` : ""}${cause.line ? `. Its log says: ${cause.line}` : ""}`;

          findings.push(
            each.isInit
              ? finding(
                  { id: "init-container-crashing", component: name },
                  "fix",
                  `${name}: ${kind} ${container} is in ${waiting}, so the pod never starts${said}`,
                  `Read why it stopped: kubectl -n ${ns} logs ${name} -c ${container} --previous. OneUptime's init containers wait for PostgreSQL, ClickHouse or Valkey: one that keeps failing has not reached them.`,
                  cause.details,
                )
              : finding(
                  { id: "container-crashing", component: name },
                  "fix",
                  `${name}: ${kind} ${container} is in ${waiting}${said}`,
                  `Read why it stopped: kubectl -n ${ns} logs ${name} -c ${container} --previous, and kubectl -n ${ns} describe pod ${name}. It is usually a setting or Secret it needs, a migration that failed, or a database it cannot reach.`,
                  cause.details,
                ),
          );
          continue;
        }
      }

      if (PULL_REASONS.indexOf(waiting) !== -1) {
        isFlagged = true;
        findings.push(
          finding(
            { id: "image-pull-failing", component: name },
            "fix",
            `${name}: ${kind} ${container} cannot pull its image (${waiting})${waitingMessage ? `: ${oneLine(waitingMessage, 300)}` : ""}`,
            `Check the image it names: image.tag and image.registry in values.yaml (global.imageRegistry when you mirror images, as an air-gapped install does), and that its node may pull from that registry (imagePullSecrets for a private one). kubectl -n ${ns} describe pod ${name} shows the pull error.`,
          ),
        );
        continue;
      }

      if (NOT_CREATED_REASONS.indexOf(waiting) !== -1) {
        isFlagged = true;
        findings.push(
          finding(
            { id: "container-not-created", component: name },
            "fix",
            `${name}: ${kind} ${container} could not be created (${waiting})${waitingMessage ? `: ${oneLine(waitingMessage, 300)}` : ""}`,
            `The message names what it lacks, often a Secret or ConfigMap key: kubectl -n ${ns} describe pod ${name} shows it.`,
          ),
        );
        continue;
      }

      // OOMKilled in the last day, whatever the restart count, or earlier with 5 restarts or more.
      if (lastReason === "OOMKilled") {
        if (
          (endedSeconds !== null && endedSeconds <= RECENT_OOM_SECONDS) ||
          restarts >= RESTARTS_WORTH_A_LOOK ||
          isCrashing
        ) {
          findings.push(
            finding(
              { id: "container-oom-killed", component: name },
              "fix",
              `${name}: OOMKilled, its memory limit is too low (${kind} ${container}${endedSeconds !== null ? `, killed ${spanWords(endedSeconds)} ago` : ""}, restarted ${times})`,
              "Raise the container's memory limit in values.yaml for this component and run helm upgrade. For clickhouse, postgresql and valkey, also raise their own memory settings where they have them.",
            ),
          );
          continue;
        }
      }

      // Restarted often, or in the last hour: then why it stopped, too.
      const isRecent =
        restarts >= 1 &&
        endedSeconds !== null &&
        endedSeconds <= RECENT_RESTART_SECONDS;

      if (restarts >= RESTARTS_WORTH_A_LOOK || isRecent) {
        const cause = isRecent ? crashCause() : { details: [], line: "" };

        findings.push(
          finding(
            { id: "container-restarting", component: name },
            "warn",
            `${name}: ${kind} ${container} restarted ${times} (last reason: ${lastReason || "unknown"})${isRecent ? `; it last stopped ${spanWords(endedSeconds)} ago${how ? ` with ${how}` : ""}` : ""}${cause.line ? `. Its log says: ${cause.line}` : ""}`,
            `Check kubectl -n ${ns} logs ${name} -c ${container} --previous and kubectl -n ${ns} describe pod ${name} for the termination cause.`,
            cause.details,
          ),
        );
      }
    }

    // Running but not Ready for over five minutes, with its readiness probe's last failure.
    const ready = conditionOf(pod, "Ready");
    const notReadyFor = ready
      ? secondsSince(ready.lastTransitionTime, given.now)
      : null;

    if (
      phase === "Running" &&
      !isFlagged &&
      ready &&
      ready.status === "False" &&
      notReadyFor !== null &&
      notReadyFor > NOT_READY_AFTER_SECONDS
    ) {
      const probe =
        latestEventOf(
          given.events,
          "Pod",
          name,
          "Unhealthy",
          "Readiness probe",
        ) ||
        (given.canListEvents
          ? `no event says why: kubectl -n ${ns} describe pod ${name} shows its readiness probe`
          : "its readiness probe's failures are in its events, which Kubernetes does not let you list");

      findings.push(
        finding(
          { id: "pod-not-ready", component: name },
          "fix",
          `${name} is Running but not Ready for ${spanWords(notReadyFor)}: ${probe}`,
          `It gets no traffic until its readiness probe passes. Its log says why: kubectl -n ${ns} logs ${name}. OneUptime's pods are not ready until PostgreSQL answers them as they start, and later while PostgreSQL cannot be reached. They do not wait for ClickHouse or Valkey: when one of those does not answer, the log and OneUptime Health name it.`,
        ),
      );
    }
  }

  if (evicted.length > 0) {
    const count = evicted.length;
    const shown =
      evicted.slice(0, 3).join("; ") +
      (count > 3 ? `; and ${count - 3} more` : "");

    findings.push(
      finding(
        { id: "pods-evicted", component: "pods" },
        "warn",
        `${count} ${count === 1 ? "pod was" : "pods were"} evicted from ${count === 1 ? "its node" : "their nodes"}: ${shown}`,
        `Kubernetes evicts pods when a node runs short of memory or disk: give OneUptime's components memory requests near what they use (resources.requests in values.yaml), or add nodes. Evicted pods stay listed until deleted: kubectl -n ${ns} delete pod --field-selector=status.phase=Failed`,
      ),
    );
  }

  // Volumes that would not mount or attach in the last hour: to fix while the pod still waits for them.
  const seen = [];

  for (const event of given.events) {
    if (
      event.kind !== "Pod" ||
      (event.reason !== "FailedMount" &&
        event.reason !== "FailedAttachVolume") ||
      seen.indexOf(`${event.name}/${event.reason}`) !== -1
    ) {
      continue;
    }

    seen.push(`${event.name}/${event.reason}`);

    const ago = secondsSince(event.time, given.now);

    if (ago === null || ago > RECENT_MOUNT_SECONDS) {
      continue;
    }

    findings.push(
      finding(
        { id: "volume-mount-failing", component: event.name },
        waitingPods.indexOf(event.name) !== -1 ? "fix" : "warn",
        `${event.name}: ${event.reason} ${spanWords(ago)} ago: ${event.message}`,
        `kubectl -n ${ns} describe pod ${event.name} names the volume, and kubectl -n ${ns} describe pvc its claim. A volume still attached to a node that went away, or a storage driver in trouble, are the usual causes.`,
      ),
    );
  }

  return { findings: findings, nodes: nodes };
};

/*
 * Pure: the conditions of the nodes OneUptime's pods run on: NotReady is to
 * fix, memory, disk or process ID pressure worth a look.
 */
const nodeFindings = (nodesJson, podNodes) => {
  const findings = [];

  for (const node of itemsOf(nodesJson)) {
    const name = nameOf(node);

    if (podNodes.indexOf(name) === -1) {
      continue;
    }

    const conditions = {};

    for (const condition of (node.status && node.status.conditions) || []) {
      conditions[condition.type] = condition.status;
    }

    if (conditions.Ready !== "True") {
      findings.push(
        finding(
          { id: "node-not-ready", component: `node/${name}` },
          "fix",
          `Node ${name}, which runs OneUptime's pods, is NotReady (Ready=${conditions.Ready || "missing"})`,
          `kubectl describe node ${name} says why: its kubelet stopped, its network, or its own memory or disk. Its pods are moved after about five minutes; until then they cannot be reached.`,
        ),
      );
    }

    if (conditions.MemoryPressure === "True") {
      findings.push(
        finding(
          { id: "node-memory-pressure", component: `node/${name}` },
          "warn",
          `Node ${name}, which runs OneUptime's pods, has MemoryPressure: it evicts pods to free memory`,
          "Give OneUptime's components memory requests near what they use (resources.requests in values.yaml), move the databases to nodes of their own, or add nodes.",
        ),
      );
    }

    if (conditions.DiskPressure === "True") {
      findings.push(
        finding(
          { id: "node-disk-pressure", component: `node/${name}` },
          "warn",
          `Node ${name}, which runs OneUptime's pods, has DiskPressure: it evicts pods and removes images to free its disk`,
          `Free space on the node's own disk (images, container logs, emptyDir volumes: kubectl describe node ${name}), or give it a larger one. Volumes of PersistentVolumeClaims are not on it.`,
        ),
      );
    }

    if (conditions.PIDPressure === "True") {
      findings.push(
        finding(
          { id: "node-pid-pressure", component: `node/${name}` },
          "warn",
          `Node ${name}, which runs OneUptime's pods, has PIDPressure: it is short of process IDs`,
          `kubectl describe node ${name}; find the pod that starts processes without end, or raise the node's pid limit.`,
        ),
      );
    }
  }

  return findings;
};

// The chart version that goes with an image of OneUptime: its tag (oneuptime/app:18.5.0), or "<chart version>".
const chartVersionOf = (image) => {
  let tag = String(image || "")
    .split("/")
    .pop()
    .split("@")[0];
  tag = tag.indexOf(":") === -1 ? "" : tag.slice(tag.lastIndexOf(":") + 1);
  tag = tag.replace(/^enterprise-/, "").replace(/^v/, "");

  return /^[0-9]+\.[0-9]+\.[0-9]+$/.test(tag) ? tag : "<chart version>";
};

/*
 * What to do about an upgrade the migrate Job refused as it skips a major
 * version (#12864), as OneUptime Health says it (#13116) and diagnose.sh's
 * major_steps_words: the same upgrade is refused again, so the major
 * versions are taken in turn, each with the latest chart of its own. steps:
 * the major versions the Job's log names, or "".
 */
const majorStepsWords = (given, steps) => {
  return `Upgrade one major version at a time${steps ? ` (${steps})` : ""}, with the latest chart of each in turn: helm upgrade ${given.release} oneuptime/oneuptime -n ${given.namespace} --version <chart version> --reset-then-reuse-values${given.context ? ` --kube-context ${given.context}` : ""}, and let its migrate Job finish before the next. Under Argo CD, set the chart version and sync, one major version at a time. To skip one anyway, with a backup you have checked, set migrate.allowMajorSkip: true for that upgrade.`;
};

/*
 * Pure but for readLog: the newest migrate Job of the release, as
 * diagnose.sh's check_migrate_job reads it. given: { jobs (kubectl's JSON),
 * now, namespace, release, kubectl, context, readLog(job) (the last lines
 * of its log, read for a Job that failed or runs on) }.
 */
const migrateJobFindings = (given) => {
  const jobs = itemsOf(given.jobs)
    .slice()
    .sort((a, b) => {
      const at = (a.metadata && a.metadata.creationTimestamp) || "";
      const bt = (b.metadata && b.metadata.creationTimestamp) || "";
      return at < bt ? 1 : at > bt ? -1 : 0;
    });
  const job = jobs[0];

  if (!job) {
    return [
      finding(
        "migrate-job-none",
        "note",
        "No migrate Job: Kubernetes deletes it a day after it finishes (migrate.ttlSecondsAfterFinished).",
      ),
    ];
  }

  const name = nameOf(job);
  const status = job.status || {};
  const failed = Number(status.failed) || 0;
  const tries = failed === 1 ? "once" : `${failed} times`;
  const ran = secondsSince(status.startTime, given.now);
  const conditions = (status.conditions || []).filter((condition) => {
    return condition && condition.status === "True";
  });
  const conditionOfType = (type) => {
    return conditions.filter((condition) => {
      return condition.type === type;
    })[0];
  };
  const image =
    job.spec &&
    job.spec.template &&
    job.spec.template.spec &&
    job.spec.template.spec.containers &&
    job.spec.template.spec.containers[0]
      ? job.spec.template.spec.containers[0].image
      : "";
  const rerun = `${given.kubectl} -n ${given.namespace} delete job ${name}, then helm upgrade ${given.release} oneuptime/oneuptime -n ${given.namespace} --version ${chartVersionOf(image)} --reset-then-reuse-values${given.context ? ` --kube-context ${given.context}` : ""}. Under Argo CD, delete the Job and sync.`;
  const failure = conditionOfType("Failed") || conditionOfType("FailureTarget");
  const isComplete = !failure && Boolean(conditionOfType("Complete"));
  // Its log's last error line, and its last line.
  const lines = isComplete
    ? []
    : (given.readLog ? given.readLog(name) : []).filter((line) => {
        return String(line).trim();
      });
  const errors = lines.filter((line) => {
    return ERROR_WORDS.test(line) && !STACK_FRAME.test(line);
  });
  const logLine =
    errors.length > 0 ? oneLine(errors[errors.length - 1], 300) : "";
  const lastLine =
    lines.length > 0 ? oneLine(lines[lines.length - 1], 300) : "";
  // Refused as it skips a major version (#12864): run again, it is refused again.
  const refusal = lines
    .filter((line) => {
      return String(line).indexOf(MAJOR_SKIP_REFUSAL_WORDS) !== -1;
    })
    .pop();
  const majorSteps = refusal
    ? (MAJOR_SKIP_STEPS.exec(String(refusal)) || [])[1] || ""
    : "";

  if (failure) {
    const reason = failure.reason || "";
    const hook =
      job.metadata &&
      job.metadata.annotations &&
      job.metadata.annotations["helm.sh/hook"];
    const stopped = hook
      ? `so helm stopped the upgrade at its migrations (a ${hook} hook, migrate.hook: true), before the new release's pods rolled out`
      : "so the upgrade stopped: the new release's pods wait for its migrations while the old ones keep serving";
    // A refusal to skip a major version is kept as well (#13116); an error
    // the Job could not write to PostgreSQL is in its log alone.
    const fix =
      reason === "DeadlineExceeded"
        ? "It ran longer than migrate.activeDeadlineSeconds lets it: raise that, or take it out of your values."
        : "Fix what the error names: its log says it, and OneUptime Health > Migrations keeps it once Kubernetes deletes the Job, unless the Job could not reach PostgreSQL.";

    return [
      finding(
        { id: "migrate-job-failed", component: `job/${name}` },
        "fix",
        `The migrate Job ${name} failed${reason ? ` (${reason})` : ""}, ${stopped}${logLine ? `. Its log says: ${logLine}` : ""}`,
        refusal
          ? `It refused the upgrade before it migrated anything, as it skips a major version, and refuses it again each time it runs. ${majorStepsWords(given, majorSteps)}`
          : `${fix} Then run the migrate Job again (restarting pods does not): ${rerun}`,
      ),
    ];
  }

  if (isComplete) {
    const done = secondsSince(status.completionTime, given.now);

    return [
      finding(
        "migrate-job-complete",
        "ok",
        `The migrate Job ${name} applied its release's migrations${done === null ? "" : ` ${spanWords(done)} ago`}.`,
      ),
    ];
  }

  if (ran !== null && ran > MIGRATE_SLOW_AFTER_SECONDS) {
    return [
      finding(
        { id: "migrate-job-slow", component: `job/${name}` },
        "warn",
        `The migrate Job ${name} has run for ${spanWords(ran)}${failed > 0 ? `, and its pods failed ${tries}` : ""}: until it is done, the new release's pods wait for its migrations while the old ones keep serving${lastLine ? `. The last line of its log: ${lastLine}` : ""}`,
        `Follow it: ${given.kubectl} -n ${given.namespace} logs -f job/${name}. A data migration of a large table can take this long; a log that has not moved for a while points at a lock or at a database that does not answer.`,
      ),
    ];
  }

  if (failed > 0) {
    return [
      finding(
        { id: "migrate-job-retrying", component: `job/${name}` },
        "warn",
        `The migrate Job ${name} is trying its migrations again: its pods failed ${tries}${logLine ? `. Its log says: ${logLine}` : ""}`,
        refusal
          ? `It refuses the upgrade before it migrates anything, as it skips a major version, and each of its tries, up to migrate.backoffLimit, refuses it again. ${majorStepsWords(given, majorSteps)}`
          : `Each try runs the migrations that are left, up to migrate.backoffLimit tries. An error that comes back the same way each time will not go away by itself: fix what it names, then run the migrate Job again: ${rerun}`,
      ),
    ];
  }

  return [
    finding(
      "migrate-job-running",
      "note",
      ran === null
        ? `The migrate Job ${name} is running: the new release's pods wait for its migrations.`
        : `The migrate Job ${name} has run for ${spanWords(ran)}: the new release's pods wait for its migrations.`,
    ),
  ];
};

/*
 * Pure: the PersistentVolumeClaims that never bound - the pod that mounts
 * one cannot start - and, for one that names no StorageClass, whether the
 * cluster has a default one to give it. classes: kubectl's JSON of the
 * StorageClasses, or null when they could not be read.
 */
const claimFindings = (given) => {
  const findings = [];
  const ns = given.namespace;
  let defaultWords = null;

  const defaultClassWords = () => {
    if (defaultWords !== null || !given.classes) {
      return defaultWords;
    }

    const names = [];

    for (const entry of itemsOf(given.classes)) {
      const annotations = (entry.metadata && entry.metadata.annotations) || {};

      if (
        annotations["storageclass.kubernetes.io/is-default-class"] === "true" ||
        annotations["storageclass.beta.kubernetes.io/is-default-class"] ===
          "true"
      ) {
        defaultWords = false;
        return defaultWords;
      }

      names.push(nameOf(entry));
    }

    if (names.length === 0) {
      defaultWords = {
        why: "and the cluster has none, so nothing makes a volume for it",
        fix: "Install a storage provisioner that makes a default StorageClass (your platform's CSI driver; on a single node, local-path-provisioner): Kubernetes gives that class to the claims that wait, and they bind. Or make a PersistentVolume with no class for each claim yourself.",
      };
      return defaultWords;
    }

    const pick = names.length === 1 ? names[0] : "<name>";

    defaultWords = {
      why: `so it waits for the cluster's default one, and none of the cluster's classes (${names.join(", ")}) is the default`,
      fix: `Make one the default, and Kubernetes gives it to the claims that wait: ${given.kubectl} patch storageclass ${pick} -p '{"metadata":{"annotations":{"storageclass.kubernetes.io/is-default-class":"true"}}}'. Or set global.storageClass: ${pick} in values.yaml and install again: a claim keeps the class it was made with, so after helm uninstall delete the claims that are Pending.`,
    };
    return defaultWords;
  };

  for (const claim of itemsOf(given.claims)) {
    if (!claim.status || claim.status.phase !== "Pending") {
      continue;
    }

    const name = nameOf(claim);
    const event = latestEventOf(given.events, "PersistentVolumeClaim", name);
    const hasClass =
      claim.spec &&
      Object.prototype.hasOwnProperty.call(claim.spec, "storageClassName");
    const waits = hasClass ? false : defaultClassWords();

    if (waits) {
      findings.push(
        finding(
          { id: "volume-claim-no-default-class", component: "storage" },
          "fix",
          `PersistentVolumeClaim ${name} is Pending, and so is the pod that mounts it: it names no StorageClass, ${waits.why}`,
          waits.fix,
        ),
      );
      continue;
    }

    findings.push(
      finding(
        { id: "volume-claim-pending", component: "storage" },
        "fix",
        `PersistentVolumeClaim ${name} is Pending${event ? `: ${event}` : ""}`,
        `kubectl -n ${ns} describe pvc ${name} says why: often no default StorageClass (set global.storageClass in values.yaml), a provisioner that failed, or no volume in the zone of the pod's node. The pod that mounts it cannot start until it binds.`,
      ),
    );
  }

  return findings;
};

// Pure: the HorizontalPodAutoscalers pinned at their maximum, which cannot scale further.
const autoscalingFindings = (hpas) => {
  const maxed = itemsOf(hpas)
    .filter((hpa) => {
      const current = Number(hpa.status && hpa.status.currentReplicas) || 0;
      const most = Number(hpa.spec && hpa.spec.maxReplicas) || 0;
      return current > 0 && current === most;
    })
    .map((hpa) => {
      return `${nameOf(hpa)} (${hpa.spec.maxReplicas} of ${hpa.spec.maxReplicas})`;
    });

  if (maxed.length === 0) {
    return [];
  }

  return [
    finding(
      { id: "autoscaling-at-max", component: "autoscaling" },
      "warn",
      `HorizontalPodAutoscalers pinned at maxReplicas, which cannot scale further: ${maxed.join(", ")}`,
      "Raise maxReplicas in values.yaml for the affected component, or find out why load stays at the cap.",
    ),
  ];
};

/*
 * Pure: what the chart found in your values when it last rendered them,
 * from its <release>-chart-findings ConfigMap: a line each,
 * level|id|sentence|fix, with the id OneUptime's own checks name it by.
 */
const chartFindingsOf = (text) => {
  const findings = [];

  for (const line of String(text || "").split("\n")) {
    const parts = line.split("|");
    const level = parts[0];

    if (level !== "fix" && level !== "warn") {
      continue;
    }

    const chartId = parts[1] || "";

    findings.push(
      finding(
        {
          id: `chart-configuration${chartId ? `-${chartId}` : ""}`,
          component: "Helm chart",
        },
        level,
        parts[2] || "",
        parts.slice(3).join("|") ||
          "Change it in your Helm values and run helm upgrade.",
      ),
    );
  }

  if (findings.length === 0) {
    findings.push(
      finding(
        "chart-configuration-ok",
        "ok",
        "The chart found nothing wrong with your values when it last rendered them.",
      ),
    );
  }

  return findings;
};

// The TLS errors of Node.js that mean this computer refuses the certificate.
const CERTIFICATE_ERRORS =
  /CERT|SELF_SIGNED|UNABLE_TO_VERIFY|UNABLE_TO_GET_ISSUER|ALTNAME|ERR_TLS/;

/*
 * Pure: whether HOST reaches this OneUptime from this computer, as a
 * browser here sees it - this computer's DNS and the certificate
 * authorities it trusts - from the answer to GET <HOST>/status-page-api/
 * custom-domain-readiness/<proof> (a proof only this installation accepts),
 * or to GET <HOST>/ without one. diagnose.sh's ids.
 */
const addressFromHereFindings = (base, host, proof, response) => {
  const dnsFix =
    "If people elsewhere can open it, this computer's DNS differs. If not, create a DNS record for the host that points at the external address of the load balancer or ingress people reach OneUptime through.";
  const reachFix = `Check that the load balancer or ingress for ${host} accepts connections on its port from the internet, and that nothing between blocks it.`;

  if (response && !response.error) {
    if (!proof) {
      return [
        finding(
          "address-answers-from-here",
          "ok",
          `From this computer, ${base} answers (HTTP ${response.status})${base.indexOf("https:") === 0 ? ", with a certificate this computer trusts" : ""}.`,
        ),
      ];
    }

    if (response.status === 200) {
      return [
        finding(
          "address-reaches-from-here",
          "ok",
          `From this computer, ${base} reaches this OneUptime.`,
        ),
      ];
    }

    return [
      finding(
        { id: "address-not-this-oneuptime-from-here", component: "Address" },
        "fix",
        `From this computer, ${base} answers (HTTP ${response.status}), but not as this OneUptime, so people who open it do not reach this installation.`,
        `Point ${host} at the external address of the load balancer or ingress people reach this OneUptime through, and check that it passes every request for ${host} on to OneUptime.`,
      ),
    ];
  }

  const code = (response && response.error) || "ERROR";
  const message = (response && response.message) || code;

  if (code === "ENOTFOUND" || code === "EAI_AGAIN") {
    return [
      finding(
        { id: "host-does-not-resolve-from-here", component: "Address" },
        "warn",
        `From this computer, ${host} does not resolve.`,
        dnsFix,
      ),
    ];
  }

  if (code === "ECONNREFUSED") {
    return [
      finding(
        { id: "address-refused-from-here", component: "Address" },
        "warn",
        `From this computer, nothing answers at ${base} (connection refused).`,
        reachFix,
      ),
    ];
  }

  if (code === "ETIMEDOUT") {
    return [
      finding(
        { id: "address-timed-out-from-here", component: "Address" },
        "warn",
        `From this computer, ${base} did not answer within ${ADDRESS_TIMEOUT_MS / 1000} seconds.`,
        reachFix,
      ),
    ];
  }

  if (CERTIFICATE_ERRORS.test(code)) {
    return [
      finding(
        { id: "certificate-refused-from-here", component: "HTTPS" },
        "fix",
        `From this computer, the certificate of ${base} is refused (${oneLine(message, 200)}), so browsers here warn about it.`,
        "With cert-manager, kubectl describe certificate -A shows why it was not issued or renewed. With ssl.provision, the worker and app pod logs say why: look for CoreSSL.",
      ),
    ];
  }

  return [
    finding(
      { id: "address-unreachable-from-here", component: "Address" },
      "warn",
      `From this computer, ${base} could not be opened (${oneLine(message, 200)}).`,
      reachFix,
    ),
  ];
};

/*
 * Self-contained Node.js script run inside the app pod (`kubectl exec <pod>
 * -- node -e <script> <host> <port> <proxyProtocol>`): makes OtlpGrpcCheck's
 * exact h2c unary TraceService/Export call (with optional PROXY UNKNOWN
 * header) and prints one marked JSON line (#13104). Built from
 * OtlpGrpcCheck's constants so it stays in sync with askOtlpGrpc and works
 * inside the CLI's bundle without reading a file beside it.
 */
const otlpGrpcProbeScript = () => {
  return [
    'const http2 = require("http2");',
    'const net = require("net");',
    "const address = process.argv[1];",
    "const port = Number(process.argv[2]);",
    'const proxyProtocol = process.argv[3] === "true";',
    `const path = ${JSON.stringify(TRACE_EXPORT_PATH)};`,
    `const timeoutMs = ${ASK_TIMEOUT_MS};`,
    `const proxyHeader = ${JSON.stringify(PROXY_PROTOCOL_HEADER)};`,
    `const mark = ${JSON.stringify(OTLP_GRPC_ANSWER_MARK)};`,
    "const emptyMessage = Buffer.from([0, 0, 0, 0, 0]);",
    'const urlHost = address.indexOf(":") === -1 ? address : "[" + address + "]";',
    "let settled = false;",
    "let session = null;",
    "let timer = null;",
    "const finish = (answer) => {",
    "  if (settled) { return; }",
    "  settled = true;",
    "  clearTimeout(timer);",
    "  if (session) { session.destroy(); }",
    "  console.log(mark + JSON.stringify(answer));",
    "  process.exit(0);",
    "};",
    'timer = setTimeout(() => { finish({ error: "ETIMEDOUT" }); }, timeoutMs);',
    "const connectOptions = proxyProtocol ? { createConnection: () => { const socket = net.connect({ host: address, port: port }); socket.write(proxyHeader); return socket; } } : {};",
    "try {",
    '  session = http2.connect("http://" + urlHost + ":" + port, connectOptions);',
    "} catch (error) {",
    '  finish({ error: (error && error.code) || "ERR_HTTP2_CONNECT" });',
    "}",
    "if (session) {",
    '  session.on("error", (error) => { finish({ error: (error && error.code) || "ERR_HTTP2_SESSION" }); });',
    "  let httpStatus = null;",
    "  let grpcStatus = null;",
    "  let stream;",
    "  try {",
    '    stream = session.request({ ":method": "POST", ":path": path, "content-type": "application/grpc", te: "trailers" });',
    "  } catch (error) {",
    '    finish({ error: (error && error.code) || "ERR_HTTP2_STREAM" });',
    "  }",
    "  if (stream) {",
    '    stream.on("response", (headers) => {',
    '      httpStatus = Number(headers[":status"]) || null;',
    '      if (headers["grpc-status"] !== undefined) { grpcStatus = String(headers["grpc-status"]); }',
    "    });",
    '    stream.on("trailers", (trailers) => {',
    '      if (trailers["grpc-status"] !== undefined) { grpcStatus = String(trailers["grpc-status"]); }',
    "    });",
    '    stream.on("data", () => {});',
    '    stream.on("end", () => { finish({ httpStatus: httpStatus, grpcStatus: grpcStatus }); });',
    '    stream.on("error", (error) => {',
    "      const cause = error && error.cause;",
    '      finish({ error: (cause && cause.code) || (error && error.code) || "ERR_HTTP2_STREAM" });',
    "    });",
    "    stream.end(emptyMessage);",
    "  }",
    "}",
  ].join("\n");
};

/*
 * Pure: what the in-pod OTLP over gRPC probe answered, from spawnSync's
 * result: { httpStatus, grpcStatus } or { error }. Null when no marked
 * JSON answer was printed.
 */
const otlpGrpcAnswerOf = (result) => {
  if (!result || result.error) {
    return null;
  }

  const answered = markedAnswerOf(result.stdout, OTLP_GRPC_ANSWER_MARK);

  if (!answered) {
    return null;
  }

  let answer;

  try {
    answer = JSON.parse(answered.word);
  } catch (_error) {
    return null;
  }

  if (!answer || typeof answer !== "object") {
    return null;
  }

  if (typeof answer.error === "string") {
    return { error: answer.error };
  }

  return {
    httpStatus:
      typeof answer.httpStatus === "number" ? answer.httpStatus : null,
    grpcStatus:
      answer.grpcStatus !== null && answer.grpcStatus !== undefined
        ? String(answer.grpcStatus)
        : null,
  };
};

// GET a URL from this computer, trusting what it trusts: { status } or { error, message }.
const defaultRequest = (url) => {
  return new Promise((resolve) => {
    let settled = false;
    const finish = (answer) => {
      if (!settled) {
        settled = true;
        resolve(answer);
      }
    };
    let request;

    try {
      const client = url.indexOf("https:") === 0 ? https : http;

      // agent: false - a socket of its own, closed once answered, so the CLI ends with the run.
      request = client.request(
        url,
        { method: "GET", timeout: ADDRESS_TIMEOUT_MS, agent: false },
        (response) => {
          response.resume();
          finish({ status: response.statusCode });
        },
      );
    } catch (error) {
      finish({
        error: (error && error.code) || "EINVAL",
        message: error && error.message,
      });
      return;
    }

    request.on("timeout", () => {
      request.destroy();
      finish({ error: "ETIMEDOUT" });
    });
    request.on("error", (error) => {
      finish({
        error: (error && error.code) || "ERROR",
        message: error && error.message,
      });
    });
    request.end();
  });
};

// A line that starts with its own date and time, which --logs then shows as written.
const DATED_LINE =
  /^[0-9]{4}[^0-9][0-9]{2}[^0-9][0-9]{2}[T ][0-9]{2}:[0-9]{2}:[0-9]{2}/;

/*
 * Pure: the errors of a log read with --timestamps, as --logs shows them,
 * as diagnose.sh's log_errors_of: the lines that report one, without the
 * stack frames under them, the last `most` of them with how many there
 * were. A JSON line of OneUptime's says its level, its reference and its
 * message; a line without a time of its own is given the kubelet's.
 * { count, last: [{ key, text }] }, key sorting them by time.
 */
const logErrorsOf = (log, most) => {
  const errors = [];

  for (const raw of String(log || "").split("\n")) {
    const space = raw.indexOf(" ");
    const time = space === -1 ? "" : raw.slice(0, space);
    let text = space === -1 ? raw : raw.slice(space + 1);

    if (!text.trim() || STACK_FRAME.test(text)) {
      continue;
    }

    if (text.charAt(0) === "{") {
      try {
        const line = JSON.parse(text);

        if (line && typeof line.message === "string") {
          text = `${line.level ? `${line.level} ` : ""}${line.reference ? `[ref ${line.reference}] ` : ""}${line.message}`;
        }
      } catch (_error) {
        // Not JSON after all: as written.
      }
    }

    if (!ERROR_WORDS.test(text)) {
      continue;
    }

    // kubelet leaves out the trailing zeros of a fraction of a second.
    const fraction =
      time.charAt(19) === "." ? time.slice(20).replace(/[^0-9].*$/, "") : "";
    const key = `${time.slice(0, 19)}.${`${fraction}000000000`.slice(0, 9)}`;

    text = oneLine(text, 300);

    if (!DATED_LINE.test(text)) {
      text =
        time.charAt(10) === "T"
          ? `${time.slice(0, 10)} ${time.slice(11, 19)} UTC  ${text}`
          : `${time}  ${text}`;
    }

    errors.push({ key: key, text: text });
  }

  return {
    count: errors.length,
    last: errors.slice(-(most || LOG_ERRORS_SHOWN)),
  };
};

/*
 * Pure: the logs --logs reads of a pod, as diagnose.sh's: each container's,
 * init containers' too - but not one that waits to start and never ran,
 * which has no log yet - and, of one that restarted and runs again, the run
 * the restart replaced, whose log says why it stopped. [{ container, who,
 * previous }], who being the pod for its first container, else
 * pod/container.
 */
const logReadsOf = (pod) => {
  const name = nameOf(pod);
  const status = (pod && pod.status) || {};
  const reads = [];
  const readsOf = (entry, who) => {
    const restarts = Number(entry.restartCount || 0);
    const waiting = Boolean(entry.state && entry.state.waiting);

    if (!waiting || restarts !== 0) {
      reads.push({ container: entry.name, who: who, previous: false });
    }

    if (!waiting && restarts !== 0) {
      reads.push({
        container: entry.name,
        who: `${who} (previous)`,
        previous: true,
      });
    }
  };
  const containers = Array.isArray(status.containerStatuses)
    ? status.containerStatuses
    : [];
  const initContainers = Array.isArray(status.initContainerStatuses)
    ? status.initContainerStatuses
    : [];

  initContainers.forEach((entry) => {
    readsOf(entry, `${name}/${entry.name}`);
  });
  containers.forEach((entry, index) => {
    readsOf(entry, index === 0 ? name : `${name}/${entry.name}`);
  });

  return reads;
};

/*
 * Runs every check and prints what it found. Returns the exit code.
 * Options, every effect passed in: argv, log (prints a line), kubectl(args,
 * { timeout }) (spawnSync's result), request(url) (GET from this computer),
 * now, appScript (the script asked in the app pod).
 */
const run = async (options) => {
  const given = options || {};
  const say = given.log || console.log;
  const kubectl = given.kubectl || defaultKubectl;
  const request = given.request || defaultRequest;
  const askOtlpGrpcFn = given.askOtlpGrpc || askOtlpGrpc;
  const now = given.now || new Date();
  const argv = given.argv || process.argv.slice(2);
  const parsed = optionsOf(argv);
  // Read from the arguments too, so an option refused still ends as asked.
  const asJson = Boolean(parsed.json) || argv.indexOf("--json") !== -1;
  const quiet =
    !asJson && (Boolean(parsed.quiet) || argv.indexOf("--quiet") !== -1);
  const findings = [];
  const add = (list) => {
    for (const entry of list) {
      findings.push(entry);
    }
  };
  let context = parsed.context || null;
  let namespace = parsed.namespace || null;
  let release = parsed.release || null;
  let host = null;
  let serverAnswer = null;

  // How the run ends: the report with --json, what needs attention with --quiet, else as printed.
  const ended = (code, endFindings, summary) => {
    const said = summary || summaryOf(endFindings);

    if (asJson) {
      say(
        JSON.stringify(
          doctorReportOf({
            tool: "oneuptime-doctor",
            checkedAt: now,
            target: {
              kind: "kubernetes",
              context: context,
              namespace: namespace,
              release: release,
              host: host,
            },
            findings: endFindings.filter((entry) => {
              return !entry.isSkipped;
            }),
            skipped: endFindings
              .filter((entry) => {
                return entry.isSkipped;
              })
              .map((entry) => {
                return {
                  id: entry.id,
                  component: entry.component,
                  title: entry.message,
                  fix: entry.fix,
                };
              }),
            answer: serverAnswer,
            summary: said,
            exitCode: code,
          }),
          null,
          2,
        ),
      );
    } else if (quiet) {
      const lines = quietLinesOf(endFindings, said, linesOf);

      if (lines.length > 0) {
        say(lines.join("\n"));
      }
    }

    return code;
  };

  // A run that stops before it checks anything, on this finding.
  const stop = (entry) => {
    if (!asJson && !quiet) {
      say(linesOf(entry).join("\n"));
      say("");
      say("Nothing could be checked.");
    }

    return ended(2, [entry], "Nothing could be checked.");
  };

  if (parsed.problem) {
    return stop(
      finding(
        "doctor-option-invalid",
        "fix",
        parsed.problem,
        parsed.fix || `Run ${DOCTOR_COMMAND} --help for the options it takes.`,
      ),
    );
  }

  const kube = (args, extra) => {
    return kubectl((context ? ["--context", context] : []).concat(args), extra);
  };
  const kc = (args, extra) => {
    return kube(["-n", namespace].concat(args), extra);
  };
  // The kubectl a person types in its fixes: with the context they named, as diagnose.sh's.
  const kubectlWords = parsed.context
    ? `kubectl --context ${parsed.context}`
    : "kubectl";

  // kubectl, and whether it runs.
  const version = kubectl(["version", "--client=true", "--output=json"]);

  if (version && version.error && version.error.code === "ENOENT") {
    return stop(
      skippedFinding(
        "kubectl-missing",
        "kubectl",
        "kubectl is not on PATH, so nothing could be checked",
        `Install kubectl, with access to the cluster OneUptime runs in, then run ${DOCTOR_COMMAND} again.`,
      ),
    );
  }

  if (!succeeded(version) && !succeeded(kubectl(["version", "--client"]))) {
    return stop(
      skippedFinding(
        "kubectl-not-working",
        "kubectl",
        `kubectl does not run (kubectl version --client failed: ${whyOf(version)}), so nothing could be checked`,
        `Run kubectl version --client and fix what it says, then run ${DOCTOR_COMMAND} again.`,
      ),
    );
  }

  if (!context) {
    const current = kubectl(["config", "current-context"]);
    context = succeeded(current)
      ? String(current.stdout || "").trim() || null
      : null;
  }

  // Whether the cluster answers at all, before anything is asked of it.
  const reached = kube(["get", "--raw", "/version", "--request-timeout=10s"]);

  if (!succeeded(reached)) {
    const why = whyOf(reached);

    if (/context ".*" does not exist/.test(why)) {
      return stop(
        skippedFinding(
          "kube-context-missing",
          "cluster",
          `kubectl has no context named ${context} (${why}), so nothing could be checked`,
          "kubectl config get-contexts lists the ones it has: pass one with --kube-context.",
        ),
      );
    }

    if (
      /Unauthorized|must be logged in|getting credentials|^error: EOF$/.test(
        why,
      )
    ) {
      return stop(
        skippedFinding(
          "cluster-credentials-refused",
          "cluster",
          `The cluster of context ${context || "unknown"} did not accept your credentials (${why}), so nothing could be checked`,
          `Sign in to it again, or renew the token your kubeconfig holds, and run ${DOCTOR_COMMAND} again.`,
        ),
      );
    }

    return stop(
      skippedFinding(
        "cluster-unreachable",
        "cluster",
        `The cluster of context ${context || "unknown"} cannot be reached (${why}), so nothing could be checked`,
        `Check that its address is right and reachable from here (a VPN, a bastion), and run ${DOCTOR_COMMAND} again.`,
      ),
    );
  }

  // The namespace OneUptime runs in: the one whose pods carry its label, when none was named.
  if (!namespace) {
    const everywhere = kube([
      "get",
      "pods",
      "-A",
      "-l",
      "appname=oneuptime",
      "-o",
      "json",
    ]);
    let found = [];
    let own = null;

    if (succeeded(everywhere)) {
      for (const pod of itemsOf(jsonOf(everywhere))) {
        const podNamespace = pod.metadata && pod.metadata.namespace;

        if (podNamespace && found.indexOf(podNamespace) === -1) {
          found.push(podNamespace);
        }
      }
    } else {
      const minified = kube([
        "config",
        "view",
        "--minify",
        "-o",
        "jsonpath={..namespace}",
      ]);
      own =
        (succeeded(minified) && String(minified.stdout || "").trim()) ||
        "default";

      if (
        itemsOf(
          jsonOf(
            kube([
              "-n",
              own,
              "get",
              "pods",
              "-l",
              "appname=oneuptime",
              "-o",
              "json",
            ]),
          ),
        ).length > 0
      ) {
        found = [own];
      }
    }

    if (found.length > 1) {
      return stop(
        skippedFinding(
          "namespace-ambiguous",
          "cluster",
          `OneUptime runs in more than one namespace (${found.sort().join(", ")}), so nothing was checked`,
          `Pass the one to check: ${DOCTOR_COMMAND} --namespace <name>`,
        ),
      );
    }

    if (found.length === 0) {
      return stop(
        skippedFinding(
          "namespace-not-found",
          "cluster",
          `Could not find the namespace OneUptime runs in${own ? `: Kubernetes did not let you list pods in every namespace (${whyOf(everywhere)}), and the context's namespace, ${own}, runs none of OneUptime's` : ""}, so nothing was checked`,
          `Pass --namespace <name>.`,
        ),
      );
    }

    namespace = found[0];
  }

  // What Kubernetes lets this kubeconfig do in the namespace: yes, no or unknown.
  const canI = (args) => {
    const answer = String(
      kube(["auth", "can-i"].concat(args, ["-n", namespace])).stdout || "",
    ).trim();
    return answer.indexOf("yes") === 0
      ? "yes"
      : answer.indexOf("no") === 0
        ? "no"
        : "unknown";
  };
  const refusedFinding = (id, what, asked, checks, why) => {
    return skippedFinding(
      id,
      "access",
      `Kubernetes does not let you ${what} in namespace ${namespace}${why ? ` (${why})` : ""}, so these were not checked: ${checks}`,
      `Ask your cluster's admin to let you ${what} in ${namespace} (the Role in the chart's docs/troubleshooting.md gives all the doctor needs), then run ${DOCTOR_COMMAND} again. To see what you may do: ${kubectlWords} auth can-i ${asked} -n ${namespace}`,
    );
  };

  if (canI(["list", "pods"]) === "no") {
    return stop(
      skippedFinding(
        "access-pods-refused",
        "access",
        `Kubernetes does not let you list pods in namespace ${namespace}, so nothing could be checked`,
        `Ask your cluster's admin for the Role in the chart's docs/troubleshooting.md, which gives all the doctor needs. To see what you may do: ${kubectlWords} auth can-i --list -n ${namespace}`,
      ),
    );
  }

  let canExec = canI(["create", "pods", "--subresource=exec"]) !== "no";
  let canReadLogs = canI(["get", "pods", "--subresource=log"]) !== "no";
  const canListEvents = canI(["list", "events"]) !== "no";
  const canListClaims = canI(["list", "persistentvolumeclaims"]) !== "no";

  if (!canExec) {
    add([
      refusedFinding(
        "access-exec-refused",
        "exec into pods",
        "create pods --subresource=exec",
        EXEC_CHECKS,
      ),
    ]);
  }

  if (!canReadLogs) {
    add([
      refusedFinding(
        "access-logs-refused",
        "read pod logs",
        "get pods --subresource=log",
        LOGS_CHECKS,
      ),
    ]);
  }

  if (!canListEvents) {
    add([
      refusedFinding(
        "access-events-refused",
        "list events",
        "list events",
        EVENTS_CHECKS,
      ),
    ]);
  }

  if (!canListClaims) {
    add([
      refusedFinding(
        "access-volumes-refused",
        "list PersistentVolumeClaims",
        "list persistentvolumeclaims",
        PVCS_CHECKS,
      ),
    ]);
  }

  // A check that meets a refusal it was not warned of says so once, and its kind is not tried again.
  const refusedOnce = (id, what, asked, checks, result) => {
    if (
      findings.some((entry) => {
        return entry.id === id;
      })
    ) {
      return;
    }

    add([refusedFinding(id, what, asked, checks, whyOf(result))]);
  };

  // The namespace's pods, read once.
  const podsRead = kc(["get", "pods", "-o", "json"]);
  const pods = itemsOf(jsonOf(podsRead));

  if (!release) {
    const appLabel = pods
      .map((pod) => {
        return String(labelsOf(pod).app || "");
      })
      .filter((app, index) => {
        return (
          labelsOf(pods[index]).appname === "oneuptime" && /-app$/.test(app)
        );
      })[0];

    release = appLabel ? appLabel.replace(/-app$/, "") : "oneuptime";
  }

  const words = kubernetesWordsOf({
    namespace: namespace,
    release: release,
    kubectl: kubectlWords,
    doctor: DOCTOR_COMMAND,
    answerSeconds: APP_ANSWER_SECONDS,
  });
  const events = canListEvents
    ? eventsOf(jsonOf(kc(["get", "events", "-o", "json"])))
    : [];
  const ours = pods.filter((pod) => {
    return isOneUptimePod(pod, release);
  });

  if (!succeeded(podsRead)) {
    add([
      skippedFinding(
        "pods-unchecked",
        "cluster",
        `Could not list OneUptime's pods in namespace ${namespace} (${whyOf(podsRead)}), so their health was not checked`,
        `Run ${kubectlWords} -n ${namespace} get pods and fix what it says, then run ${DOCTOR_COMMAND} again.`,
      ),
    ]);
  } else if (ours.length === 0) {
    add([
      finding(
        { id: "pods-missing", component: "cluster" },
        "fix",
        `No pods found with label appname=oneuptime or app.kubernetes.io/instance=${release} in namespace ${namespace}`,
        `Check that the Helm release is installed: helm -n ${namespace} list`,
      ),
    ]);
  } else {
    // Pending pods no node was found for.
    const pending = ours
      .filter((pod) => {
        return (
          pod.status &&
          pod.status.phase === "Pending" &&
          !(pod.spec && pod.spec.nodeName)
        );
      })
      .map(nameOf);

    if (pending.length > 0) {
      const scheduler = latestEventOf(
        events,
        "Pod",
        pending[0],
        "FailedScheduling",
      );

      add([
        finding(
          { id: "pods-pending", component: "scheduler" },
          "fix",
          `Pods are Pending and not scheduled: ${pending.join(", ")}${scheduler ? ` (the scheduler says: ${scheduler})` : ""}`,
          `Run kubectl -n ${namespace} describe pod <name> for each; common causes are too little CPU or memory in the cluster, or PersistentVolumeClaims that cannot bind. Add nodes or lower resource requests in values.yaml.`,
        ),
      ]);
    }

    // Each container's state; the log of one that stopped, while Kubernetes lets it be read.
    const signals = podSignalFindings({
      pods: pods,
      events: events,
      now: now,
      namespace: namespace,
      canListEvents: canListEvents,
      readCrash: (pod, container) => {
        if (!canReadLogs) {
          return {
            log: null,
            logWhyNot: `Its log was not read: Kubernetes does not let you read pod logs in ${namespace}.`,
          };
        }

        const read = kc([
          "logs",
          pod,
          "-c",
          container,
          "--previous",
          "--tail=200",
        ]);

        if (succeeded(read)) {
          return { log: read.stdout };
        }

        if (isRefused(read)) {
          canReadLogs = false;
          refusedOnce(
            "access-logs-refused",
            "read pod logs",
            "get pods --subresource=log",
            LOGS_CHECKS,
            read,
          );
          return {
            log: null,
            logWhyNot: "Its log was not read: Kubernetes refused it.",
          };
        }

        return {
          log: null,
          logWhyNot: `Its log could not be read: ${whyOf(read)}`,
        };
      },
    });

    add(signals.findings);

    // The nodes the pods run on: the cluster's, which a kubeconfig of one namespace may not read.
    if (signals.nodes.length > 0) {
      const nodesRead = kube(["get", "nodes", "-o", "json"]);

      if (succeeded(nodesRead)) {
        add(nodeFindings(jsonOf(nodesRead), signals.nodes));
      } else {
        add([
          finding(
            "nodes-unchecked",
            "note",
            `The nodes' conditions were not read: ${whyOf(nodesRead)}`,
          ),
        ]);
      }
    }
  }

  // The migrate Job of the last upgrade.
  const jobsRead = kc([
    "get",
    "jobs",
    "-l",
    `app=${release}-migrate`,
    "-o",
    "json",
  ]);

  if (!succeeded(jobsRead)) {
    if (isRefused(jobsRead)) {
      refusedOnce(
        "access-jobs-refused",
        "list Jobs",
        "list jobs.batch",
        "whether the migrate Job of an upgrade failed or runs on",
        jobsRead,
      );
    } else {
      add([
        skippedFinding(
          "migrate-jobs-unchecked",
          "migrate",
          `Could not list the migrate Jobs (${whyOf(jobsRead)})`,
          `Run ${DOCTOR_COMMAND} again. If it fails the same way, kubectl's error says what stopped it.`,
        ),
      ]);
    }
  } else {
    add(
      migrateJobFindings({
        jobs: jsonOf(jobsRead),
        now: now,
        namespace: namespace,
        release: release,
        kubectl: kubectlWords,
        context: parsed.context,
        // The end of the Job's log, read only for a Job that failed or runs on.
        readLog: (job) => {
          if (!canReadLogs) {
            return [];
          }

          const jobLog = kc(["logs", `job/${job}`, "--tail=30"]);

          return succeeded(jobLog)
            ? String(jobLog.stdout || "").split("\n")
            : [];
        },
      }),
    );
  }

  // The PersistentVolumeClaims.
  if (canListClaims) {
    const claimsRead = kc(["get", "pvc", "-o", "json"]);

    if (!succeeded(claimsRead)) {
      if (isRefused(claimsRead)) {
        refusedOnce(
          "access-volumes-refused",
          "list PersistentVolumeClaims",
          "list persistentvolumeclaims",
          PVCS_CHECKS,
          claimsRead,
        );
      } else {
        add([
          skippedFinding(
            "volumes-unchecked",
            "storage",
            `Could not list the PersistentVolumeClaims (${whyOf(claimsRead)})`,
            `Run ${DOCTOR_COMMAND} again. If it fails the same way, kubectl's error says what stopped it.`,
          ),
        ]);
      }
    } else {
      const claims = jsonOf(claimsRead);
      const isAnyPending = itemsOf(claims).some((claim) => {
        return claim.status && claim.status.phase === "Pending";
      });

      add(
        claimFindings({
          claims: claims,
          classes: isAnyPending
            ? jsonOf(kube(["get", "storageclass", "-o", "json"]))
            : null,
          events: events,
          namespace: namespace,
          kubectl: kubectlWords,
        }),
      );
    }
  }

  // The HorizontalPodAutoscalers.
  const hpasRead = kc(["get", "hpa", "-o", "json"]);

  if (!succeeded(hpasRead)) {
    if (isRefused(hpasRead)) {
      refusedOnce(
        "access-autoscalers-refused",
        "list HorizontalPodAutoscalers",
        "list horizontalpodautoscalers.autoscaling",
        "the HorizontalPodAutoscalers",
        hpasRead,
      );
    } else {
      add([
        skippedFinding(
          "autoscaling-unchecked",
          "autoscaling",
          `Could not list the HorizontalPodAutoscalers (${whyOf(hpasRead)})`,
          `Run ${DOCTOR_COMMAND} again. If it fails the same way, kubectl's error says what stopped it.`,
        ),
      ]);
    }
  } else {
    add(autoscalingFindings(jsonOf(hpasRead)));
  }

  // What the chart found in your values: said here, and so left out of OneUptime's own answer.
  const chartRead = kc([
    "get",
    "configmap",
    `${release}-chart-findings`,
    "-o",
    "json",
  ]);
  const chartFindingsSaid = succeeded(chartRead);

  if (chartFindingsSaid) {
    const configMap = jsonOf(chartRead) || {};
    add(
      chartFindingsOf((configMap.data && configMap.data["findings.txt"]) || ""),
    );
  } else {
    add([
      finding(
        "chart-configuration-unread",
        "note",
        `No ${release}-chart-findings ConfigMap could be read: the chart is from before it (the next helm upgrade adds it), or you may not read ConfigMaps in ${namespace}.`,
      ),
    ]);
  }

  // OneUptime's own checks, asked inside the app pod with the key it runs with (AppDoctorAnswer.js).
  const appPod = readyPodOf(pods, release, "app");
  let publicUrl = null;

  if (appPod) {
    const environment = {};

    for (const container of (appPod.spec && appPod.spec.containers) || []) {
      for (const variable of container.env || []) {
        if (
          variable &&
          typeof variable.value === "string" &&
          !(variable.name in environment)
        ) {
          environment[variable.name] = variable.value;
        }
      }
    }

    const hostSetting = String(environment.HOST || "").trim();
    const protocol =
      String(environment.HTTP_PROTOCOL || "http").trim() === "https"
        ? "https"
        : "http";

    if (
      hostSetting &&
      !/^(localhost|127\.0\.0\.1|\[::1\])(:[0-9]+)?$/.test(hostSetting)
    ) {
      host = hostSetting;
      publicUrl = `${protocol}://${hostSetting}`;
    }
  }

  // With no pods read, pods-unchecked said so above.
  let appExecFailed = false;

  /*
   * The app pod is asked with the Rust image's own binary (`oneuptime
   * in-container ...`), which has no Node.js; a Node.js image before it,
   * which has no such binary, with node -e. As diagnose.sh's
   * APP_POD_RUNTIME, the answer is kept: a Node.js pod is tried once.
   */
  let appRunner = "oneuptime";
  const execInApp = (inContainer, nodeArgs) => {
    if (appRunner === "oneuptime") {
      const asked = kc(
        ["exec", nameOf(appPod), "--", "oneuptime", "in-container"].concat(
          inContainer,
        ),
        {
          timeout: EXEC_TIMEOUT_MS,
        },
      );

      if (!isMissingBinary(asked, "oneuptime")) {
        return asked;
      }

      appRunner = "node";
    }

    return kc(["exec", nameOf(appPod), "--", "node", "-e"].concat(nodeArgs), {
      timeout: EXEC_TIMEOUT_MS,
    });
  };

  if (succeeded(podsRead) && !appPod) {
    add([
      finding(
        { id: "app-pod-missing", component: "app" },
        "fix",
        "No app pod is running, so OneUptime cannot say how it is",
        `kubectl -n ${namespace} describe pod -l app=${release}-app, and read its events and logs.`,
      ),
    ]);
  } else if (appPod && canExec) {
    const asked = execInApp(["doctor"], [given.appScript || appDoctorScript()]);
    const answer =
      asked && asked.error && asked.error.code === "ETIMEDOUT"
        ? { error: "ETIMEDOUT" }
        : appAnswerOf(asked);

    if (answer === null) {
      if (isRefused(asked)) {
        canExec = false;
        refusedOnce(
          "access-exec-refused",
          "exec into pods",
          "create pods --subresource=exec",
          EXEC_CHECKS,
          asked,
        );
      } else {
        appExecFailed = true;
        const failure = appExecFailureOf(
          appPod,
          release,
          namespace,
          asked,
          appRunner,
        );

        add([
          skippedFinding(
            "server-unchecked",
            "app",
            `Could not run ${appRunner} in the app pod ${nameOf(appPod)}${failure.cause}, so OneUptime could not say how its databases, migrations, queues and setup are`,
            failure.fix,
          ),
        ]);
      }
    } else {
      // The chart's findings, said above from its ConfigMap, are left out of the server's copy.
      add(
        serverFindings(answer, publicUrl, words).filter((entry) => {
          return !(
            chartFindingsSaid &&
            String(entry.id || "").indexOf("chart-configuration-") === 0
          );
        }),
      );

      if (answer.status === 200 && answer.json) {
        serverAnswer = answer.json;
        add(productsFindings(answer.json.products, publicUrl, words));
      }
    }
  }

  // The address people open, from this computer.
  if (publicUrl) {
    const proof =
      serverAnswer &&
      /^[0-9a-f]{32}\.[0-9a-f]{64}$/.test(
        String(serverAnswer.addressProof || ""),
      )
        ? serverAnswer.addressProof
        : null;
    const url = proof
      ? `${publicUrl}/status-page-api/custom-domain-readiness/${proof}`
      : `${publicUrl}/`;

    add(addressFromHereFindings(publicUrl, host, proof, await request(url)));
  }

  // The gateway Service's OTLP over gRPC port (nginx.ports.otlpGrpc, #13104).
  const nginxServiceRead = kc([
    "get",
    "service",
    `${release}-nginx`,
    "-o",
    "json",
  ]);

  if (!succeeded(nginxServiceRead)) {
    const serviceWhy = whyOf(nginxServiceRead);

    if (!/NotFound|not found/.test(serviceWhy)) {
      if (isRefused(nginxServiceRead)) {
        refusedOnce(
          "access-services-refused",
          "get Services",
          "get services",
          "the gateway Service's OTLP over gRPC port",
          nginxServiceRead,
        );
      } else {
        add([
          skippedFinding(
            "otlp-grpc-unchecked",
            "nginx",
            `Could not read the Service ${release}-nginx (${serviceWhy}), so its OTLP over gRPC port was not checked`,
            `Run ${DOCTOR_COMMAND} again. If it fails the same way, kubectl's error says what stopped it.`,
          ),
        ]);
      }
    }
  } else {
    const otlpService = kubernetesOtlpGrpcServiceOf(jsonOf(nginxServiceRead));

    if (otlpService) {
      const nginxPod =
        readyPodOf(pods, release, "nginx") ||
        ours.find((pod) => {
          return componentOf(pod, release) === "nginx";
        }) ||
        null;
      let otlpEnv;

      if (nginxPod) {
        otlpEnv = kubernetesOtlpGrpcEnvOf(nginxPod);
      } else {
        const nginxDeployRead = kc([
          "get",
          "deployment",
          `${release}-nginx`,
          "-o",
          "json",
        ]);

        otlpEnv = succeeded(nginxDeployRead)
          ? kubernetesOtlpGrpcEnvOf(jsonOf(nginxDeployRead))
          : { proxyProtocol: false, http2Off: false };
      }

      let http2OffReported = false;

      if (appPod && canExec && !appExecFailed) {
        const otlpGiven = {
          service: `${release}-nginx`,
          address: `${release}-nginx`,
          port: otlpService.port,
          namespace: namespace,
          release: release,
          kubectl: kubectlWords,
          http2Off: otlpEnv.http2Off,
          proxyProtocol: otlpEnv.proxyProtocol,
        };
        const otlpAsked = execInApp(
          [
            "otlp-grpc",
            "cluster",
            `${release}-nginx`,
            String(otlpService.port),
            release,
            namespace,
            kubectlWords,
            otlpEnv.proxyProtocol ? "true" : "false",
            otlpEnv.http2Off ? "true" : "false",
          ],
          [
            given.otlpGrpcScript || otlpGrpcProbeScript(),
            `${release}-nginx`,
            String(otlpService.port),
            otlpEnv.proxyProtocol ? "true" : "false",
          ],
        );
        let otlpFindings = null;

        if (
          otlpAsked &&
          otlpAsked.error &&
          otlpAsked.error.code === "ETIMEDOUT"
        ) {
          otlpFindings = kubernetesOtlpGrpcFindings(otlpGiven, {
            error: "ETIMEDOUT",
          });
        } else if (appRunner === "oneuptime") {
          // The binary says the finding itself, in the same words.
          const said = otlpGrpcFindingOf(otlpAsked);

          otlpFindings = said ? [said] : null;
        } else {
          const otlpAnswer = otlpGrpcAnswerOf(otlpAsked);

          otlpFindings = otlpAnswer
            ? kubernetesOtlpGrpcFindings(otlpGiven, otlpAnswer)
            : null;
        }

        if (otlpFindings === null) {
          if (isRefused(otlpAsked)) {
            canExec = false;
            refusedOnce(
              "access-exec-refused",
              "exec into pods",
              "create pods --subresource=exec",
              EXEC_CHECKS,
              otlpAsked,
            );
          } else {
            const failure = appExecFailureOf(
              appPod,
              release,
              namespace,
              otlpAsked,
              appRunner,
            );

            add([
              skippedFinding(
                "otlp-grpc-unchecked",
                "nginx",
                `Could not run ${appRunner} in the app pod ${nameOf(appPod)}${failure.cause}, so the gateway's OTLP over gRPC port (${release}-nginx:${otlpService.port}) was not checked`,
                failure.fix,
              ),
            ]);
          }
        } else {
          http2OffReported = otlpFindings.some((entry) => {
            return entry.id === "otlp-grpc-http2-off";
          });
          add(otlpFindings);
        }
      }

      if (otlpService.externalAddress && !http2OffReported) {
        const externalAnswer = await askOtlpGrpcFn({
          address: otlpService.externalAddress,
          port: otlpService.port,
        });

        add(
          kubernetesOtlpGrpcFromHereFindings(
            {
              service: `${release}-nginx`,
              address: otlpService.externalAddress,
              port: otlpService.port,
              namespace: namespace,
              release: release,
              kubectl: kubectlWords,
              proxyProtocol: otlpEnv.proxyProtocol,
            },
            externalAnswer,
          ),
        );
      }
    }
  }

  /*
   * With --logs, the errors each component logged in the window, as
   * diagnose.sh's --logs: of every container, init containers too, and of
   * the run a restart replaced, whose log says why it stopped.
   */
  const logLines = [];

  if (parsed.logs && canReadLogs && ours.length > 0) {
    const known = [];

    for (const pod of ours) {
      const component = componentOf(pod, release);

      if (known.indexOf(component) === -1) {
        known.push(component);
      }
    }

    known.sort();

    const components = parsed.component
      ? known.filter((component) => {
          return component === parsed.component;
        })
      : known;

    logLines.push(
      "",
      `Errors logged ${logsWindowWords(parsed.since)}${parsed.component ? ` by ${parsed.component}` : ""}:`,
    );

    if (components.length === 0) {
      const knownWords = known.join(", ") || "none";

      logLines.push(
        `  • No OneUptime pod is of component ${parsed.component}. Its components: ${knownWords}.`,
      );
      add([
        skippedFinding(
          "logs-component-unknown",
          "logs",
          `No OneUptime pod is of component ${parsed.component}, so no log was read`,
          `Run it again with --component and one of: ${knownWords}.`,
        ),
      ]);
    }

    for (const component of components) {
      const podsOf = ours.filter((pod) => {
        return componentOf(pod, release) === component;
      });
      let podsRead = 0;
      let count = 0;
      let last = [];

      for (const pod of podsOf) {
        const reads = logReadsOf(pod);

        if (reads.length > 0) {
          podsRead += 1;
        }

        for (const entry of reads) {
          const read = kc(
            [
              "logs",
              nameOf(pod),
              "-c",
              entry.container,
              "--timestamps",
              `--since=${parsed.since}`,
            ].concat(entry.previous ? ["--previous"] : []),
          );

          if (!succeeded(read)) {
            // The kubelet keeps one run before the last, while the pod lives.
            if (!(entry.previous && /not found/.test(whyOf(read)))) {
              logLines.push(
                `  • Could not read the log of ${entry.who}: ${whyOf(read)}`,
              );
            }

            continue;
          }

          const errors = logErrorsOf(read.stdout, LOG_ERRORS_SHOWN);
          count += errors.count;
          last = last.concat(
            errors.last.map((error) => {
              return Object.assign({ who: entry.who }, error);
            }),
          );
        }
      }

      const podWords = `${podsRead} ${podsRead === 1 ? "pod" : "pods"}`;

      if (count === 0) {
        logLines.push(`  ✓ ${component} (${podWords}): no errors`);
        continue;
      }

      logLines.push(
        `  ! ${component} (${podWords}): ${count === 1 ? "1 error" : `${count} errors`}${count > LOG_ERRORS_SHOWN ? `, the last ${LOG_ERRORS_SHOWN}` : ""}:`,
      );

      for (const entry of last
        .sort((a, b) => {
          return a.key < b.key ? -1 : a.key > b.key ? 1 : 0;
        })
        .slice(-LOG_ERRORS_SHOWN)) {
        logLines.push(`        ${entry.who}  ${entry.text}`);
      }
    }

    logLines.push(
      `  To read the logs whole: ${kubectlWords} logs -n ${namespace} -l appname=oneuptime --all-containers --prefix --timestamps --since=${parsed.since} --tail=-1`,
    );
  }

  const ofLevel = (level) => {
    return findings.filter((entry) => {
      return entry.level === level;
    });
  };
  const problems = ofLevel("fix").concat(ofLevel("warn"));
  const shown = problems
    .concat(ofLevel("note"))
    .concat(parsed.all ? ofLevel("ok") : []);
  // 2 when a check could not run: its own, or one of OneUptime's, which a note names (#13101).
  const code =
    ofLevel("fix").length > 0
      ? 1
      : findings.some((entry) => {
            return entry.isSkipped;
          }) || uncheckedCountOf(findings) > 0
        ? 2
        : 0;

  if (asJson || quiet) {
    return ended(code, findings);
  }

  say(
    `Checking OneUptime on Kubernetes: namespace ${namespace}, release ${release}${context ? `, context ${context}` : ""}.`,
  );

  for (const entry of shown) {
    say(linesOf(entry).join("\n"));
  }

  for (const line of logLines) {
    say(line);
  }

  say("");
  say(summaryOf(findings));

  if (problems.length > 0) {
    say(`The Kubernetes guide has more: ${KUBERNETES_DOCS_URL}`);
  }

  return code;
};

/*
 * Run as a script (`node Scripts/Install/KubernetesDoctor.js [options]`
 * from a checkout of the repository); the CLI's `oneuptime doctor
 * --kubernetes` calls run. Requiring it, as the tests do, only exports.
 */
if (require.main === module) {
  run()
    .then((code) => {
      process.exitCode = code;
    })
    .catch((error) => {
      process.exitCode = 2;
      console.log(
        `The doctor could not finish (${error && error.message ? error.message : error}).`,
      );
    });
}

module.exports = {
  DOCTOR_COMMAND,
  KUBERNETES_DOCS_URL,
  ERROR_WORDS,
  logsSinceOf,
  logsWindowWords,
  optionsOf,
  spanWords,
  isOneUptimePod,
  componentOf,
  readyPodOf,
  appExecFailureOf,
  isMissingBinary,
  eventsOf,
  crashCauseOf,
  podSignalFindings,
  nodeFindings,
  chartVersionOf,
  migrateJobFindings,
  claimFindings,
  autoscalingFindings,
  chartFindingsOf,
  addressFromHereFindings,
  OTLP_GRPC_ANSWER_MARK,
  otlpGrpcProbeScript,
  otlpGrpcAnswerOf,
  otlpGrpcFindingOf,
  logErrorsOf,
  logReadsOf,
  defaultKubectl,
  run,
};
