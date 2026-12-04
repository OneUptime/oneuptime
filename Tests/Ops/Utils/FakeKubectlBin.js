"use strict";

/**
 * The fake kubectl's process: one run per call HelmChart/Public/diagnose.sh
 * makes, as `node FakeKubectlBin.js <folder> <kubectl's arguments>`. It
 * answers from <folder>/cluster.json (Tests/Ops/Utils/FakeKubectl.js writes
 * it), as kubectl answers from a cluster: jsonpath and tables of the objects
 * there, logs, exec, auth can-i, top, and kubectl's own errors.
 *
 * Every call is logged, its first line to <folder>/calls.log, and recorded
 * under <folder>/replay, its arguments' md5 naming its answer, so a kubectl
 * written in bash alone can give the same answers where there is no node: in
 * the bash:3.2 and bash:4.2 containers Tests/Ops/DiagnoseOldBash.test.js
 * runs the script in.
 */

const crypto = require("crypto");
const fs = require("fs");
const path = require("path");
const { jsonPath } = require("./KubectlJsonPath");

const folder = process.argv[2];
const args = process.argv.slice(3);
const joined = args.join(" ");
const cluster = JSON.parse(
  fs.readFileSync(path.join(folder, "cluster.json"), "utf8"),
);

let stdout = "";
let stderr = "";

const finish = (exit) => {
  const key = crypto.createHash("md5").update(joined).digest("hex");
  const replay = path.join(folder, "replay");

  fs.appendFileSync(
    path.join(folder, "calls.log"),
    `${joined.split("\n")[0]}\n`,
  );
  fs.mkdirSync(replay, { recursive: true });
  fs.writeFileSync(path.join(replay, `${key}.out`), stdout);
  fs.writeFileSync(path.join(replay, `${key}.err`), stderr);
  fs.writeFileSync(path.join(replay, `${key}.exit`), String(exit));
  process.stdout.write(stdout);
  process.stderr.write(stderr);
  process.exitCode = exit;
};

const fail = (message, exit) => {
  stderr += `${message}\n`;
  finish(exit === undefined ? 1 : exit);
};

// kubectl's flags that take a value, and those that do not.
const VALUED = [
  "--context",
  "-n",
  "--namespace",
  "-l",
  "--selector",
  "-c",
  "--container",
  "-o",
  "--output",
  "--field-selector",
  "--sort-by",
  "--tail",
  "--subresource",
  "--request-timeout",
  "--raw",
];

const parse = () => {
  const flags = {};
  const positional = [];
  let command = [];

  for (let at = 0; at < args.length; at++) {
    const arg = args[at];

    if (arg === "--") {
      command = args.slice(at + 1);
      break;
    }

    const equals = arg.indexOf("=");
    const name =
      arg.startsWith("-") && equals !== -1 ? arg.slice(0, equals) : arg;

    if (VALUED.includes(name)) {
      flags[name] =
        equals !== -1 && name !== arg ? arg.slice(equals + 1) : args[++at];
    } else if (arg.startsWith("-")) {
      flags[name] = equals !== -1 ? arg.slice(equals + 1) : true;
    } else {
      positional.push(arg);
    }
  }

  return {
    flags: flags,
    positional: positional,
    command: command,
    namespace: flags["-n"] || flags["--namespace"] || "default",
    allNamespaces: Boolean(flags["-A"] || flags["--all-namespaces"]),
    selector: flags["-l"] || flags["--selector"] || "",
    output: flags["-o"] || flags["--output"] || "",
    container: flags["-c"] || flags["--container"] || "",
  };
};

const RESOURCES = {
  pod: "pods",
  pods: "pods",
  po: "pods",
  event: "events",
  events: "events",
  ev: "events",
  pvc: "pvcs",
  persistentvolumeclaim: "pvcs",
  persistentvolumeclaims: "pvcs",
  node: "nodes",
  nodes: "nodes",
  no: "nodes",
  hpa: "hpas",
  horizontalpodautoscaler: "hpas",
  horizontalpodautoscalers: "hpas",
  secret: "secrets",
  secrets: "secrets",
};

const KIND = {
  pods: "Pod",
  events: "Event",
  pvcs: "PersistentVolumeClaim",
  nodes: "Node",
  hpas: "HorizontalPodAutoscaler",
  secrets: "Secret",
};

const CLUSTER_SCOPED = ["nodes"];

const matchesSelector = (object, selector) => {
  const labels = (object.metadata && object.metadata.labels) || {};

  return selector
    .split(",")
    .filter(Boolean)
    .every((term) => {
      const [key, value] = term.split("=");

      return labels[key] === value;
    });
};

const fieldOf = (object, dotted) => {
  return dotted.split(".").reduce((value, key) => {
    return value && typeof value === "object" ? value[key] : undefined;
  }, object);
};

const matchesFields = (object, fieldSelector) => {
  return String(fieldSelector || "")
    .split(",")
    .filter(Boolean)
    .every((term) => {
      const [key, value] = term.split("=");

      return String(fieldOf(object, key)) === value;
    });
};

const secretsAsObjects = () => {
  return Object.entries(cluster.secrets || {}).map(([where, data]) => {
    const [namespace, name] = where.split("/");

    return {
      apiVersion: "v1",
      kind: "Secret",
      metadata: { name: name, namespace: namespace },
      data: Object.fromEntries(
        Object.entries(data).map(([key, value]) => {
          return [key, Buffer.from(value).toString("base64")];
        }),
      ),
    };
  });
};

const objectsOf = (resource) => {
  if (resource === "secrets") {
    return secretsAsObjects();
  }

  return cluster[resource] || [];
};

const ageOf = (object) => {
  const created = Date.parse(
    (object.metadata && object.metadata.creationTimestamp) || "",
  );

  if (Number.isNaN(created)) {
    return "<unknown>";
  }

  const minutes = Math.max(0, Math.floor((Date.now() - created) / 60000));

  return minutes < 120 ? `${minutes}m` : `${Math.floor(minutes / 60)}h`;
};

// What kubectl get <resource> prints without -o jsonpath: a table, roughly.
const tableOf = (resource, items, wide) => {
  const rows = [];

  if (resource === "pods") {
    rows.push(
      ["NAME", "READY", "STATUS", "RESTARTS", "AGE"].concat(
        wide ? ["IP", "NODE"] : [],
      ),
    );
    for (const pod of items) {
      const statuses = (pod.status && pod.status.containerStatuses) || [];
      const ready = statuses.filter((status) => {
        return status.ready;
      }).length;
      const waiting = statuses
        .map((status) => {
          return status.state && status.state.waiting
            ? status.state.waiting.reason
            : "";
        })
        .find(Boolean);
      const restarts = statuses.reduce((sum, status) => {
        return sum + (status.restartCount || 0);
      }, 0);

      rows.push(
        [
          pod.metadata.name,
          `${ready}/${(pod.spec.containers || []).length}`,
          waiting || pod.status.reason || pod.status.phase,
          String(restarts),
          ageOf(pod),
        ].concat(wide ? ["10.0.0.10", pod.spec.nodeName || "<none>"] : []),
      );
    }
  } else if (resource === "pvcs") {
    rows.push(["NAME", "STATUS", "VOLUME", "CAPACITY", "STORAGECLASS", "AGE"]);
    for (const claim of items) {
      rows.push([
        claim.metadata.name,
        claim.status.phase,
        claim.spec.volumeName || "",
        (claim.status.capacity || {}).storage || "",
        claim.spec.storageClassName || "",
        ageOf(claim),
      ]);
    }
  } else if (resource === "events") {
    rows.push(["LAST SEEN", "TYPE", "REASON", "OBJECT", "MESSAGE"]);
    for (const event of items) {
      rows.push([
        ageOf(event),
        event.type,
        event.reason,
        `${event.involvedObject.kind.toLowerCase()}/${event.involvedObject.name}`,
        event.message,
      ]);
    }
  } else {
    rows.push(["NAME", "AGE"]);
    for (const object of items) {
      rows.push([object.metadata.name, ageOf(object)]);
    }
  }

  return `${rows
    .map((row) => {
      return row.join("   ");
    })
    .join("\n")}\n`;
};

const get = (request) => {
  const resource = RESOURCES[request.positional[1]];

  if (request.flags["--raw"]) {
    const raw = request.flags["--raw"];

    if (raw === "/version") {
      stdout +=
        '{\n  "major": "1",\n  "minor": "31",\n  "gitVersion": "v1.31.4"\n}\n';
      return finish(0);
    }

    const stats = /^\/api\/v1\/nodes\/([^/]+)\/proxy\/stats\/summary$/.exec(
      raw,
    );

    if (stats && cluster.kubeletStats && cluster.kubeletStats[stats[1]]) {
      stdout += JSON.stringify(cluster.kubeletStats[stats[1]]);
      return finish(0);
    }

    return fail(
      `Error from server (Forbidden): nodes "${stats ? stats[1] : raw}" is forbidden: User "fake" cannot get resource "nodes/proxy" in API group "" at the cluster scope`,
    );
  }

  if (!resource) {
    return fail(
      `error: the server doesn't have a resource type "${request.positional[1]}"`,
    );
  }

  const name = request.positional[2];
  const scoped = !CLUSTER_SCOPED.includes(resource);
  const items = objectsOf(resource).filter((object) => {
    return (
      (!scoped ||
        request.allNamespaces ||
        object.metadata.namespace === request.namespace) &&
      (!name || object.metadata.name === name) &&
      matchesSelector(object, request.selector) &&
      matchesFields(object, request.flags["--field-selector"])
    );
  });

  if (name && items.length === 0) {
    return fail(
      `Error from server (NotFound): ${resource === "pvcs" ? "persistentvolumeclaims" : resource} "${name}" not found`,
    );
  }

  const value = name
    ? items[0]
    : { apiVersion: "v1", kind: "List", items: items };

  if (request.output.startsWith("jsonpath=")) {
    stdout += jsonPath(request.output.slice("jsonpath=".length), value);
    return finish(0);
  }

  if (request.output === "name") {
    stdout += items
      .map((object) => {
        return `${KIND[resource].toLowerCase()}/${object.metadata.name}\n`;
      })
      .join("");
    return finish(0);
  }

  if (request.output === "json") {
    stdout += `${JSON.stringify(value, null, 2)}\n`;
    return finish(0);
  }

  if (items.length === 0) {
    stderr += request.allNamespaces
      ? "No resources found\n"
      : `No resources found in ${request.namespace} namespace.\n`;
    return finish(0);
  }

  stdout += tableOf(resource, items, request.output === "wide");
  return finish(0);
};

const logs = (request) => {
  const pod = request.positional[1];
  const previous = Boolean(request.flags["--previous"] || request.flags["-p"]);
  const keys = [
    `${pod}/${request.container}${previous ? ":previous" : ""}`,
    `${pod}${previous ? ":previous" : ""}`,
  ];
  const text = keys
    .map((key) => {
      return (cluster.logs || {})[key];
    })
    .find((found) => {
      return found !== undefined;
    });

  if (text === undefined) {
    return fail(
      previous
        ? `Error from server (BadRequest): previous terminated container "${request.container || pod}" in pod "${pod}" not found`
        : `Error from server (NotFound): pods "${pod}" not found`,
    );
  }

  const tail = Number(request.flags["--tail"] || 0);
  const lines = text.split("\n");

  if (lines[lines.length - 1] === "") {
    lines.pop();
  }

  stdout += `${(tail > 0 ? lines.slice(-tail) : lines).join("\n")}\n`;
  return finish(0);
};

const exec = (request) => {
  const pod = request.positional[1];
  const command = request.command.join(" ");
  const rule = (cluster.exec || []).find((entry) => {
    return (
      new RegExp(entry.pod).test(pod) &&
      new RegExp(entry.command || "").test(command)
    );
  });

  if (!rule) {
    fs.appendFileSync(
      path.join(folder, "unanswered.log"),
      `${pod}: ${command.split("\n")[0]}\n`,
    );
    return fail(
      `OCI runtime exec failed: exec failed: unable to start container process: exec: "${request.command[0]}": executable file not found in $PATH: unknown\ncommand terminated with exit code 126`,
      126,
    );
  }

  stdout += rule.stdout || "";
  stderr += rule.stderr || "";
  return finish(rule.exit || 0);
};

const main = () => {
  const request = parse();
  const verb = request.positional[0];

  for (const failure of cluster.failures || []) {
    if (new RegExp(failure.match).test(joined)) {
      stdout += failure.stdout || "";
      stderr += failure.stderr ? `${failure.stderr}\n` : "";
      return finish(failure.exit === undefined ? 1 : failure.exit);
    }
  }

  if (verb === "version" && request.flags["--client"]) {
    stdout += "Client Version: v1.31.4\n";
    return finish(0);
  }

  if (verb === "config") {
    if (request.positional[1] === "current-context") {
      stdout += `${cluster.context || "fake-context"}\n`;
      return finish(0);
    }

    if (request.positional[1] === "view") {
      stdout += cluster.contextNamespace || "";
      return finish(0);
    }

    return fail(`error: unknown command "config ${request.positional[1]}"`);
  }

  if (cluster.unreachable) {
    return fail(cluster.unreachable);
  }

  if (verb === "auth" && request.positional[1] === "can-i") {
    const subresource = request.flags["--subresource"];
    const key = `${request.positional[2]} ${request.positional[3]}${subresource ? `/${subresource}` : ""}${request.allNamespaces ? " -A" : ""}`;
    const answer = (cluster.canI || {})[key] || "yes";

    stdout += `${answer}\n`;
    return finish(answer === "yes" ? 0 : 1);
  }

  if (verb === "get") {
    return get(request);
  }

  if (verb === "logs") {
    return logs(request);
  }

  if (verb === "exec") {
    return exec(request);
  }

  if (verb === "top") {
    const text = (cluster.top || {})[request.positional[1]];

    if (text === undefined) {
      return fail("error: Metrics API not available");
    }

    stdout += text;
    return finish(0);
  }

  return fail(`fake kubectl: nothing answers "${joined.split("\n")[0]}"`);
};

main();
