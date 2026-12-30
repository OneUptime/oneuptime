"use strict";

/**
 * The fake kubectl's process: one run per call HelmChart/Public/diagnose.sh
 * makes, as `node FakeKubectlBin.js <folder> <kubectl's arguments>`. It
 * answers from <folder>/cluster.json (Tests/Ops/Utils/FakeKubectl.js writes
 * it), as kubectl answers from a cluster: jsonpath and tables of the objects
 * there, logs, exec, auth can-i, top, and kubectl's own errors.
 *
 * cluster.json also says what Kubernetes refuses, as kubectl 1.31 words it:
 * `refused` lists "<verb> <resource>" (a group after a dot, a subresource
 * after a slash: "create pods/exec", "get secrets", "list
 * pods.metrics.k8s.io"), and "<verb> <resource> -A" for a list across every
 * namespace alone. `rules`, when given, are a Role's: what they do not
 * allow, in the namespace, is refused too. `contexts` names the contexts
 * --context may name, and `unreachable` is the error of a cluster that does
 * not answer. `inPod` runs kubectl as in a pod: with no context, and with the
 * pod's service account, which it reads only while no flag changes its
 * configuration.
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

// The user kubectl signs in as, in its refusals.
const USER = "jane@example.com";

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
  "--since",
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
  // Every cluster serves these, so one the cluster has none of is not found,
  // never an unknown resource type (the routing checks tell the two apart).
  service: "services",
  services: "services",
  svc: "services",
  deployment: "deployments",
  deployments: "deployments",
  deploy: "deployments",
  // What diagnose.sh --bundle lists of the release, beside its Jobs (#12797).
  statefulset: "statefulsets",
  statefulsets: "statefulsets",
  sts: "statefulsets",
  ingress: "ingresses",
  ingresses: "ingresses",
  ing: "ingresses",
  storageclass: "storageclasses",
  storageclasses: "storageclasses",
  sc: "storageclasses",
  // The migrate Job, and the ReplicaSets a rollout is between (#12807).
  job: "jobs",
  jobs: "jobs",
  replicaset: "replicasets",
  replicasets: "replicasets",
  rs: "replicasets",
};

const KIND = {
  pods: "Pod",
  events: "Event",
  pvcs: "PersistentVolumeClaim",
  nodes: "Node",
  hpas: "HorizontalPodAutoscaler",
  secrets: "Secret",
  services: "Service",
  deployments: "Deployment",
  statefulsets: "StatefulSet",
  ingresses: "Ingress",
  storageclasses: "StorageClass",
  jobs: "Job",
  replicasets: "ReplicaSet",
};

const CLUSTER_SCOPED = ["nodes", "storageclasses"];

// How RBAC names each: its resource and API group.
const RBAC_NAME = {
  pods: { resource: "pods", group: "" },
  events: { resource: "events", group: "" },
  pvcs: { resource: "persistentvolumeclaims", group: "" },
  nodes: { resource: "nodes", group: "" },
  hpas: { resource: "horizontalpodautoscalers", group: "autoscaling" },
  secrets: { resource: "secrets", group: "" },
  services: { resource: "services", group: "" },
  deployments: { resource: "deployments", group: "apps" },
  statefulsets: { resource: "statefulsets", group: "apps" },
  ingresses: { resource: "ingresses", group: "networking.k8s.io" },
  storageclasses: { resource: "storageclasses", group: "storage.k8s.io" },
  jobs: { resource: "jobs", group: "batch" },
  replicasets: { resource: "replicasets", group: "apps" },
};

// "<verb> <resource>.<group>", as `refused` lists it.
const refusalKey = (verb, resource, group) => {
  return `${verb} ${resource}${group ? `.${group}` : ""}`;
};

// Whether a Role's rule lets "<verb> <resource>.<group>" happen to `name`.
const allows = (rule, key, name) => {
  const [verb, what] = key.split(" ");
  const slash = what.indexOf("/");
  const base = slash === -1 ? what : what.slice(0, slash);
  const dot = base.indexOf(".");
  const resource =
    (dot === -1 ? base : base.slice(0, dot)) +
    (slash === -1 ? "" : what.slice(slash));
  const group = dot === -1 ? "" : base.slice(dot + 1);
  const has = (list, value) => {
    return (list || []).includes("*") || (list || []).includes(value);
  };
  const names = rule.resourceNames || [];

  return (
    has(rule.verbs, verb) &&
    has(rule.apiGroups, group) &&
    has(rule.resources, resource) &&
    (names.length === 0 || (name !== undefined && names.includes(name)))
  );
};

/*
 * Whether RBAC refuses "<verb> <resource>.<group>": `refused` lists it, or
 * `rules` (a Role's) are given and none of them allows it. A Role holds in
 * its own namespace alone, so with `rules` a list across every namespace,
 * or of a cluster-scoped resource, is refused.
 */
const isRefused = (key, allNamespaces, name, clusterScoped) => {
  const refused = cluster.refused || [];

  if (
    refused.includes(key) ||
    (allNamespaces && refused.includes(`${key} -A`))
  ) {
    return true;
  }

  if (!cluster.rules) {
    return false;
  }

  return (
    Boolean(allNamespaces || clusterScoped) ||
    !cluster.rules.some((rule) => {
      return allows(rule, key, name);
    })
  );
};

/*
 * What a call asks RBAC for, or null for what every user may: the client's
 * own version, its kubeconfig, /version, and auth can-i itself.
 */
const accessOf = (request) => {
  const verb = request.positional[0];
  const where = { namespace: request.namespace, all: request.allNamespaces };

  if (verb === "get" && request.flags["--raw"]) {
    const node = /^\/api\/v1\/nodes\/([^/]+)\/proxy\//.exec(
      request.flags["--raw"],
    );

    return node
      ? {
          verb: "get",
          resource: "nodes/proxy",
          group: "",
          name: node[1],
          clusterScoped: true,
        }
      : null;
  }

  if (verb === "get" && RESOURCES[request.positional[1]]) {
    const kind = RESOURCES[request.positional[1]];

    return Object.assign({}, RBAC_NAME[kind], where, {
      verb: request.positional[2] ? "get" : "list",
      name: request.positional[2],
      clusterScoped: CLUSTER_SCOPED.includes(kind),
    });
  }

  // kubectl describe pod reads the pod, then the events about it.
  if (verb === "describe") {
    return Object.assign({}, where, {
      verb: "get",
      resource: "pods",
      group: "",
      name: request.positional[2],
    });
  }

  if (verb === "logs") {
    return Object.assign({}, where, {
      verb: "get",
      resource: "pods/log",
      group: "",
      name: request.positional[1],
    });
  }

  if (verb === "exec") {
    return Object.assign({}, where, {
      verb: "create",
      resource: "pods/exec",
      group: "",
      name: request.positional[1],
    });
  }

  if (verb === "top") {
    const kind = request.positional[1] === "nodes" ? "nodes" : "pods";

    return Object.assign({}, where, {
      verb: "list",
      resource: kind,
      group: "metrics.k8s.io",
      clusterScoped: kind === "nodes",
    });
  }

  return null;
};

// kubectl's words for a refusal.
const refusalOf = (access) => {
  const kind = access.resource.split("/")[0];
  const what = `${kind}${access.group && !access.resource.includes("/") ? `.${access.group}` : ""}`;
  const scope =
    access.clusterScoped || access.all
      ? "at the cluster scope"
      : `in the namespace "${access.namespace}"`;

  return `Error from server (Forbidden): ${what}${access.name ? ` "${access.name}"` : ""} is forbidden: User "${USER}" cannot ${access.verb} resource "${access.resource}" in API group "${access.group}" ${scope}`;
};

// The pod a call names, in its namespace.
const podNamed = (request, name) => {
  return (cluster.pods || []).find((pod) => {
    return (
      pod.metadata.name === name && pod.metadata.namespace === request.namespace
    );
  });
};

/*
 * What kubectl prints before running in, or reading the log of, a pod of
 * more than one container when -c names none: the chart's app, worker and
 * ClickHouse pods each wait for something in an init container.
 */
const defaultedNotice = (request, pod) => {
  const containers = pod.spec.containers.map((container) => {
    return container.name;
  });
  const inits = (pod.spec.initContainers || []).map((container) => {
    return `${container.name} (init)`;
  });

  if (request.container || containers.length + inits.length < 2) {
    return "";
  }

  return `Defaulted container "${containers[0]}" out of: ${containers.concat(inits).join(", ")}\n`;
};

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

      // A field the object does not have is empty: spec.nodeName= is a pod
      // no node was found for.
      const field = fieldOf(object, key);

      return (
        String(field === undefined || field === null ? "" : field) === value
      );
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
      `Error from server (Forbidden): nodes "${stats ? stats[1] : raw}" is forbidden: User "${USER}" cannot get resource "nodes/proxy" in API group "" at the cluster scope`,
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

/*
 * A log's lines as { time, text }: cluster.logs holds a log as its text, or
 * as a list of lines, each its text or { time, text }. A line with no time
 * was logged a minute before kubectl is asked (#12811).
 */
const logEntriesOf = (log) => {
  const loggedAt = new Date(Date.now() - 60 * 1000).toISOString();

  if (Array.isArray(log)) {
    return log.map((line) => {
      return typeof line === "string"
        ? { time: loggedAt, text: line }
        : { time: line.time || loggedAt, text: line.text };
    });
  }

  const lines = log.split("\n");

  if (lines[lines.length - 1] === "") {
    lines.pop();
  }

  return lines.map((text) => {
    return { time: loggedAt, text: text };
  });
};

// kubectl logs --since: a Go duration, such as 90m, 1h30m or 1.5h, in ms.
const sinceOf = (duration) => {
  const units = { h: 3600 * 1000, m: 60 * 1000, s: 1000 };
  let total = 0;

  String(duration).replace(/(\d+(?:\.\d+)?)([hms])/g, (all, count, unit) => {
    total += Number(count) * units[unit];
    return all;
  });

  return total;
};

const logs = (request) => {
  const pod = request.positional[1];
  const previous = Boolean(request.flags["--previous"] || request.flags["-p"]);
  const object = podNamed(request, pod);

  if (!object) {
    return fail(`Error from server (NotFound): pods "${pod}" not found`);
  }

  stderr += defaultedNotice(request, object);

  const container = request.container || object.spec.containers[0].name;
  // A log held under the pod's name alone is its first container's.
  const first = container === object.spec.containers[0].name;
  const keys = [`${pod}/${container}${previous ? ":previous" : ""}`].concat(
    first ? [`${pod}${previous ? ":previous" : ""}`] : [],
  );
  const text = keys
    .map((key) => {
      return (cluster.logs || {})[key];
    })
    .find((found) => {
      return found !== undefined;
    });
  const state = (object.status.initContainerStatuses || [])
    .concat(object.status.containerStatuses || [])
    .find((entry) => {
      return entry.name === container;
    });
  const neverRan =
    state &&
    state.state &&
    state.state.waiting &&
    !(state.lastState && state.lastState.terminated);

  if (text === undefined && previous) {
    return fail(
      `Error from server (BadRequest): previous terminated container "${container}" in pod "${pod}" not found`,
    );
  }

  // As the kubelet answers for a container that has not started.
  if (text === undefined && neverRan) {
    return fail(
      `Error from server (BadRequest): container "${container}" in pod "${pod}" is waiting to start: ${state.state.waiting.reason}`,
    );
  }

  // A container that logged nothing.
  let entries = text === undefined ? [] : logEntriesOf(text);

  if (request.flags["--since"]) {
    const from = Date.now() - sinceOf(request.flags["--since"]);

    entries = entries.filter((entry) => {
      return new Date(entry.time).getTime() >= from;
    });
  }

  const tail = Number(request.flags["--tail"] || 0);

  if (tail > 0) {
    entries = entries.slice(-tail);
  }

  stdout += entries
    .map((entry) => {
      return `${request.flags["--timestamps"] ? `${entry.time} ` : ""}${entry.text}\n`;
    })
    .join("");
  return finish(0);
};

/*
 * What kubectl describe pod prints, roughly: the pod, each container's
 * state, restarts and environment - a value as the pod gives it, and an
 * entry from a Secret as kubectl names it, never its value - and the
 * events about the pod.
 */
const describe = (request) => {
  const name = request.positional[2];
  const object = podNamed(request, name);

  if (request.positional[1] !== "pod" || !object) {
    return fail(`Error from server (NotFound): pods "${name}" not found`);
  }

  const lines = [
    `Name:             ${object.metadata.name}`,
    `Namespace:        ${object.metadata.namespace}`,
    `Status:           ${object.status.phase}`,
    "Containers:",
  ];
  const statuses = object.status.containerStatuses || [];

  for (const container of object.spec.containers) {
    const status =
      statuses.find((entry) => {
        return entry.name === container.name;
      }) || {};
    const state = Object.keys(status.state || {})[0] || "unknown";

    lines.push(`  ${container.name}:`);
    lines.push(`    Image:          ${container.image}`);
    lines.push(
      `    State:          ${state[0].toUpperCase()}${state.slice(1)}`,
    );
    if (state === "waiting" && status.state.waiting.reason) {
      lines.push(`      Reason:       ${status.state.waiting.reason}`);
    }
    lines.push(`    Ready:          ${status.ready ? "True" : "False"}`);
    lines.push(`    Restart Count:  ${status.restartCount || 0}`);
    lines.push("    Environment:");
    for (const entry of container.env || []) {
      const from = entry.valueFrom && entry.valueFrom.secretKeyRef;

      lines.push(
        from
          ? `      ${entry.name}:  <set to the key '${from.key}' in secret '${from.name}'>  Optional: false`
          : `      ${entry.name}:  ${entry.value}`,
      );
    }
  }

  lines.push("Events:");
  lines.push("  Type     Reason   Age   From     Message");
  for (const event of cluster.events || []) {
    if (event.involvedObject.name === name) {
      lines.push(
        `  ${event.type}  ${event.reason}  ${ageOf(event)}  kubelet  ${event.message}`,
      );
    }
  }

  stdout += `${lines.join("\n")}\n`;
  return finish(0);
};

const exec = (request) => {
  const pod = request.positional[1];
  const command = request.command.join(" ");
  const object = podNamed(request, pod);

  if (!object) {
    return fail(`Error from server (NotFound): pods "${pod}" not found`);
  }

  stderr += defaultedNotice(request, object);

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

  const context = request.flags["--context"];
  const contexts = cluster.inPod
    ? []
    : cluster.contexts || [cluster.context || "fake-context"];

  if (context !== undefined && !contexts.includes(context)) {
    return fail(`error: context "${context}" does not exist`);
  }

  if (verb === "config") {
    if (request.positional[1] === "current-context") {
      if (cluster.inPod) {
        return fail("error: current-context is not set");
      }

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

  // With a time limit its configuration is no longer the default one, and kubectl asks localhost rather than the pod's cluster (#22198).
  if (
    cluster.inPod &&
    Number.parseInt(request.flags["--request-timeout"], 10)
  ) {
    return fail(
      "The connection to the server localhost:8080 was refused - did you specify the right host or port?",
    );
  }

  if (verb === "auth" && request.positional[1] === "can-i") {
    const subresource = request.flags["--subresource"];
    const key = `${request.positional[2]} ${request.positional[3]}${subresource ? `/${subresource}` : ""}`;
    const refused = isRefused(key, request.allNamespaces);

    stdout += refused ? "no\n" : "yes\n";
    return finish(refused ? 1 : 0);
  }

  const access = accessOf(request);

  if (
    access &&
    isRefused(
      refusalKey(access.verb, access.resource, access.group),
      access.all,
      access.name,
      access.clusterScoped,
    )
  ) {
    if (verb === "exec" || verb === "logs") {
      const object = podNamed(request, access.name);

      stderr += object ? defaultedNotice(request, object) : "";
    }

    return fail(refusalOf(access));
  }

  if (verb === "get") {
    return get(request);
  }

  if (verb === "describe") {
    return describe(request);
  }

  if (verb === "version") {
    stdout +=
      "Client Version: v1.31.4\nKustomize Version: v5.4.2\nServer Version: v1.31.4\n";
    return finish(0);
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

    if (request.positional[1] !== "pods") {
      stdout += text;
      return finish(0);
    }

    // The rows of the namespace's pods, of those -l picks when it is given.
    stdout += text
      .split("\n")
      .filter((line) => {
        const name = line.split(/\s+/)[0];

        return (cluster.pods || []).some((pod) => {
          return (
            pod.metadata.name === name &&
            pod.metadata.namespace === request.namespace &&
            matchesSelector(pod, request.selector)
          );
        });
      })
      .map((line) => {
        return `${line}\n`;
      })
      .join("");
    return finish(0);
  }

  return fail(`fake kubectl: nothing answers "${joined.split("\n")[0]}"`);
};

main();
