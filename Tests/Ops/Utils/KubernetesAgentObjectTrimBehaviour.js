"use strict";

/*
 * What the Kubernetes agent's transform/k8s-object-trim takes out of the
 * Kubernetes objects its cluster collector sends (issue #12451), for
 * agent-object-trim-behaviour.sh, which runs it in the collector the chart
 * ships.
 *
 * Every object the k8sobjects receiver pulls is one log record, its body the
 * object; a watched one (an Event) is the watch event, the object under
 * `object`. Two parts of it nothing in OneUptime reads go: the object's
 * metadata.managedFields and its kubectl.kubernetes.io/last-applied-
 * configuration annotation. Nothing else may change: not the object's other
 * annotations, not a pod template's own metadata, not a body that is not an
 * object, and the processor may log no error over a record it leaves alone.
 *
 * Not a test file itself (jest only collects *.test.js).
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");
const { componentTypeFor } = require("./CollectorComponentTypes");

const PROCESSOR = "transform/k8s-object-trim";
const PIPELINE = "logs";
const RECEIVER = "k8s_objects";
const CONFIG_MAP = "behaviour-kubernetes-agent-deployment";
const DEPLOYMENT = "behaviour-kubernetes-agent";
const LAST_APPLIED = "kubectl.kubernetes.io/last-applied-configuration";
const SCOPE =
  "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/k8sobjectsreceiver";
const OBSERVED_TIME_NANO = "1796204400000000000";

function fail(message) {
  console.error(`FAILED: ${message}`);
  process.exit(1);
}

function clone(value) {
  return JSON.parse(JSON.stringify(value));
}

// A copy of `object` without the key at the end of each path.
function without(object, ...paths) {
  const copy = clone(object);
  for (const keys of paths) {
    let parent = copy;
    for (const key of keys.slice(0, -1)) {
      parent = parent[key];
    }
    delete parent[keys[keys.length - 1]];
  }
  return copy;
}

// One client's record of the fields it set, as the API server keeps it.
function managedField(manager, time, fieldsV1, subresource) {
  return {
    manager,
    operation: "Update",
    apiVersion: "v1",
    time,
    fieldsType: "FieldsV1",
    fieldsV1,
    ...(subresource ? { subresource } : {}),
  };
}

// What `kubectl apply` (client-side) was given for the Deployment below.
const WEB_MANIFEST = {
  apiVersion: "apps/v1",
  kind: "Deployment",
  metadata: {
    annotations: {},
    labels: { app: "web" },
    name: "web",
    namespace: "shop",
  },
  spec: {
    replicas: 3,
    selector: { matchLabels: { app: "web" } },
    template: {
      metadata: { labels: { app: "web" } },
      spec: {
        containers: [
          {
            name: "web",
            image: "nginx:1.27",
            ports: [{ containerPort: 80 }],
          },
        ],
      },
    },
  },
};

const DEPLOYMENT_OBJECT = {
  apiVersion: "apps/v1",
  kind: "Deployment",
  metadata: {
    name: "web",
    namespace: "shop",
    uid: "5f0c2a8e-2b1d-4c3e-9f4a-000000000001",
    resourceVersion: "48213",
    generation: 3,
    creationTimestamp: "2026-11-30T09:12:44Z",
    labels: { app: "web" },
    annotations: {
      "deployment.kubernetes.io/revision": "3",
      [LAST_APPLIED]: `${JSON.stringify(WEB_MANIFEST)}\n`,
    },
    managedFields: [
      managedField("kubectl-client-side-apply", "2026-11-30T09:12:44Z", {
        "f:metadata": {
          "f:annotations": { ".": {}, [`f:${LAST_APPLIED}`]: {} },
          "f:labels": { ".": {}, "f:app": {} },
        },
        "f:spec": {
          "f:replicas": {},
          "f:selector": {},
          "f:template": {
            "f:metadata": { "f:labels": { ".": {}, "f:app": {} } },
          },
        },
      }),
      managedField(
        "kube-controller-manager",
        "2026-12-01T10:02:11Z",
        {
          "f:metadata": {
            "f:annotations": { "f:deployment.kubernetes.io/revision": {} },
          },
          "f:status": {
            "f:availableReplicas": {},
            "f:readyReplicas": {},
            "f:replicas": {},
          },
        },
        "status",
      ),
    ],
  },
  spec: {
    replicas: 3,
    selector: { matchLabels: { app: "web" } },
    template: {
      metadata: {
        labels: { app: "web" },
        // `kubectl rollout restart` writes this on the template: it stays.
        annotations: {
          "kubectl.kubernetes.io/restartedAt": "2026-12-01T10:00:00Z",
        },
      },
      spec: {
        containers: [
          {
            name: "web",
            image: "nginx:1.27",
            ports: [{ containerPort: 80, protocol: "TCP" }],
          },
        ],
      },
    },
  },
  status: {
    observedGeneration: 3,
    replicas: 3,
    readyReplicas: 3,
    availableReplicas: 3,
  },
};

// No annotations at all, as most pods have none.
const POD_OBJECT = {
  apiVersion: "v1",
  kind: "Pod",
  metadata: {
    name: "web-5d9c7b8f6-x2x7q",
    generateName: "web-5d9c7b8f6-",
    namespace: "shop",
    uid: "5f0c2a8e-2b1d-4c3e-9f4a-000000000002",
    resourceVersion: "48190",
    creationTimestamp: "2026-12-01T10:00:02Z",
    labels: { app: "web", "pod-template-hash": "5d9c7b8f6" },
    ownerReferences: [
      {
        apiVersion: "apps/v1",
        kind: "ReplicaSet",
        name: "web-5d9c7b8f6",
        uid: "5f0c2a8e-2b1d-4c3e-9f4a-000000000003",
        controller: true,
        blockOwnerDeletion: true,
      },
    ],
    managedFields: [
      managedField("kube-controller-manager", "2026-12-01T10:00:02Z", {
        "f:metadata": {
          "f:generateName": {},
          "f:labels": { ".": {}, "f:app": {}, "f:pod-template-hash": {} },
          "f:ownerReferences": { ".": {} },
        },
        "f:spec": { "f:containers": {} },
      }),
      managedField(
        "kubelet",
        "2026-12-01T10:00:09Z",
        { "f:status": { "f:conditions": {}, "f:containerStatuses": {} } },
        "status",
      ),
    ],
  },
  spec: {
    nodeName: "node-1",
    containers: [{ name: "web", image: "nginx:1.27" }],
  },
  status: {
    phase: "Running",
    podIP: "10.42.0.12",
    containerStatuses: [
      {
        name: "web",
        ready: true,
        restartCount: 0,
        state: { running: { startedAt: "2026-12-01T10:00:08Z" } },
      },
    ],
  },
};

// Annotations, none of them kubectl's.
const NODE_OBJECT = {
  apiVersion: "v1",
  kind: "Node",
  metadata: {
    name: "node-1",
    uid: "5f0c2a8e-2b1d-4c3e-9f4a-000000000004",
    resourceVersion: "48201",
    creationTimestamp: "2026-11-20T08:00:00Z",
    labels: {
      "kubernetes.io/hostname": "node-1",
      "node-role.kubernetes.io/control-plane": "true",
    },
    annotations: {
      "node.alpha.kubernetes.io/ttl": "0",
      "volumes.kubernetes.io/controller-managed-attach-detach": "true",
    },
    managedFields: [
      managedField(
        "kubelet",
        "2026-12-01T10:01:30Z",
        { "f:status": { "f:conditions": {}, "f:nodeInfo": {} } },
        "status",
      ),
    ],
  },
  spec: { podCIDR: "10.42.0.0/24" },
  status: {
    conditions: [{ type: "Ready", status: "True", reason: "KubeletReady" }],
    nodeInfo: { kubeletVersion: "v1.31.4" },
  },
};

// Nothing to take out.
const NAMESPACE_OBJECT = {
  apiVersion: "v1",
  kind: "Namespace",
  metadata: {
    name: "shop",
    uid: "5f0c2a8e-2b1d-4c3e-9f4a-000000000005",
    resourceVersion: "311",
    creationTimestamp: "2026-11-20T08:05:00Z",
    labels: { "kubernetes.io/metadata.name": "shop" },
  },
  spec: { finalizers: ["kubernetes"] },
  status: { phase: "Active" },
};

// Applied with kubectl and nothing else: kubectl's annotation is its only one.
const CLUSTER_ROLE_OBJECT = {
  apiVersion: "rbac.authorization.k8s.io/v1",
  kind: "ClusterRole",
  metadata: {
    name: "pod-reader",
    uid: "5f0c2a8e-2b1d-4c3e-9f4a-000000000006",
    resourceVersion: "512",
    creationTimestamp: "2026-11-21T12:00:00Z",
    annotations: {
      [LAST_APPLIED]: `${JSON.stringify({
        apiVersion: "rbac.authorization.k8s.io/v1",
        kind: "ClusterRole",
        metadata: { annotations: {}, name: "pod-reader" },
        rules: [
          { apiGroups: [""], resources: ["pods"], verbs: ["get", "list"] },
        ],
      })}\n`,
    },
  },
  rules: [{ apiGroups: [""], resources: ["pods"], verbs: ["get", "list"] }],
};

const EVENT_OBJECT = {
  apiVersion: "events.k8s.io/v1",
  kind: "Event",
  metadata: {
    name: "web-5d9c7b8f6-x2x7q.180a5",
    namespace: "shop",
    uid: "5f0c2a8e-2b1d-4c3e-9f4a-000000000007",
    resourceVersion: "48188",
    creationTimestamp: "2026-12-01T10:00:05Z",
    managedFields: [
      managedField("kubelet", "2026-12-01T10:00:05Z", {
        "f:note": {},
        "f:reason": {},
        "f:regarding": {},
        "f:type": {},
      }),
    ],
  },
  type: "Normal",
  reason: "Pulled",
  note: 'Container image "nginx:1.27" already present on machine',
  regarding: { kind: "Pod", namespace: "shop", name: "web-5d9c7b8f6-x2x7q" },
  reportingController: "kubelet",
};

// A watched object that carries both, as a watched compliance kind would.
const ROLE_BINDING_OBJECT = {
  apiVersion: "rbac.authorization.k8s.io/v1",
  kind: "RoleBinding",
  metadata: {
    name: "read-pods",
    namespace: "shop",
    uid: "5f0c2a8e-2b1d-4c3e-9f4a-000000000008",
    resourceVersion: "530",
    creationTimestamp: "2026-11-21T12:00:05Z",
    annotations: {
      "rbac.authorization.kubernetes.io/autoupdate": "true",
      [LAST_APPLIED]: `${JSON.stringify({
        apiVersion: "rbac.authorization.k8s.io/v1",
        kind: "RoleBinding",
        metadata: { name: "read-pods", namespace: "shop" },
      })}\n`,
    },
    managedFields: [
      managedField("kubectl-client-side-apply", "2026-11-21T12:00:05Z", {
        "f:roleRef": {},
        "f:subjects": {},
      }),
    ],
  },
  roleRef: {
    apiGroup: "rbac.authorization.k8s.io",
    kind: "ClusterRole",
    name: "pod-reader",
  },
  subjects: [{ kind: "ServiceAccount", name: "web", namespace: "shop" }],
};

/*
 * Every record, what goes in and what must come out. `resource` is the
 * k8s.resource.name the receiver stamps on a record of that kind.
 */
const CASES = [
  {
    name: "a pulled Deployment applied with kubectl: both go, its other annotation and its template's stay",
    resource: "deployments",
    body: DEPLOYMENT_OBJECT,
    expected: without(
      DEPLOYMENT_OBJECT,
      ["metadata", "managedFields"],
      ["metadata", "annotations", LAST_APPLIED],
    ),
  },
  {
    name: "a pulled Pod with no annotations: managedFields goes",
    resource: "pods",
    body: POD_OBJECT,
    expected: without(POD_OBJECT, ["metadata", "managedFields"]),
  },
  {
    name: "a pulled Node: managedFields goes, its annotations stay",
    resource: "nodes",
    body: NODE_OBJECT,
    expected: without(NODE_OBJECT, ["metadata", "managedFields"]),
  },
  {
    name: "a pulled Namespace with neither: as it came",
    resource: "namespaces",
    body: NAMESPACE_OBJECT,
    expected: NAMESPACE_OBJECT,
  },
  {
    name: "a pulled ClusterRole whose only annotation is kubectl's: an empty map stays",
    resource: "clusterroles",
    body: CLUSTER_ROLE_OBJECT,
    expected: without(CLUSTER_ROLE_OBJECT, [
      "metadata",
      "annotations",
      LAST_APPLIED,
    ]),
  },
  {
    name: "a watched Event: the Event's managedFields goes, the watch event's type stays",
    resource: "events",
    body: { type: "ADDED", object: EVENT_OBJECT },
    expected: {
      type: "ADDED",
      object: without(EVENT_OBJECT, ["metadata", "managedFields"]),
    },
  },
  {
    name: "a watched RoleBinding: both go, its other annotation stays",
    resource: "rolebindings",
    body: { type: "MODIFIED", object: ROLE_BINDING_OBJECT },
    expected: {
      type: "MODIFIED",
      object: without(
        ROLE_BINDING_OBJECT,
        ["metadata", "managedFields"],
        ["metadata", "annotations", LAST_APPLIED],
      ),
    },
  },
  {
    name: "a body that is text: as it came",
    resource: "events",
    body: "not an object",
    expected: "not an object",
  },
  {
    name: "a body whose metadata is text: as it came",
    resource: "pods",
    body: { kind: "Pod", metadata: "not a map" },
    expected: { kind: "Pod", metadata: "not a map" },
  },
  {
    name: "a body whose annotations are text: managedFields goes, the text stays",
    resource: "pods",
    body: {
      kind: "Pod",
      metadata: {
        name: "odd",
        annotations: "not a map",
        managedFields: [managedField("kubelet", "2026-12-01T10:00:00Z", {})],
      },
    },
    expected: {
      kind: "Pod",
      metadata: { name: "odd", annotations: "not a map" },
    },
  },
  {
    name: "a watch event whose object is text: as it came",
    resource: "events",
    body: { type: "DELETED", object: "not a map" },
    expected: { type: "DELETED", object: "not a map" },
  },
];

// An OTLP AnyValue for a JSON value, as the receiver builds a record's body.
function anyValue(value) {
  if (Array.isArray(value)) {
    return { arrayValue: { values: value.map(anyValue) } };
  }
  if (value && typeof value === "object") {
    return {
      kvlistValue: {
        values: Object.entries(value).map(([key, item]) => {
          return { key, value: anyValue(item) };
        }),
      },
    };
  }
  if (typeof value === "boolean") {
    return { boolValue: value };
  }
  if (typeof value === "number") {
    return Number.isInteger(value)
      ? { intValue: String(value) }
      : { doubleValue: value };
  }
  return { stringValue: String(value) };
}

// The JSON value of an OTLP AnyValue, as a file exporter writes it.
function plainValue(value) {
  if (!value || typeof value !== "object") {
    return null;
  }
  if ("kvlistValue" in value) {
    const object = {};
    for (const entry of value.kvlistValue.values || []) {
      object[entry.key] = plainValue(entry.value);
    }
    return object;
  }
  if ("arrayValue" in value) {
    return (value.arrayValue.values || []).map(plainValue);
  }
  if ("intValue" in value) {
    return Number(value.intValue);
  }
  if ("doubleValue" in value) {
    return Number(value.doubleValue);
  }
  if ("boolValue" in value) {
    return Boolean(value.boolValue);
  }
  if ("stringValue" in value) {
    return value.stringValue;
  }
  return null;
}

// JSON with every object's keys sorted: a map's order is not its content.
function canonical(value) {
  if (Array.isArray(value)) {
    return `[${value.map(canonical).join(",")}]`;
  }
  if (value && typeof value === "object") {
    return `{${Object.keys(value)
      .sort()
      .map((key) => {
        return `${JSON.stringify(key)}:${canonical(value[key])}`;
      })
      .join(",")}}`;
  }
  return JSON.stringify(value);
}

function payload() {
  return {
    resourceLogs: [
      {
        resource: { attributes: [] },
        scopeLogs: [
          {
            scope: { name: SCOPE },
            logRecords: CASES.map((item) => {
              return {
                observedTimeUnixNano: OBSERVED_TIME_NANO,
                attributes: [
                  { key: "event.domain", value: { stringValue: "k8s" } },
                  {
                    key: "k8s.resource.name",
                    value: { stringValue: item.resource },
                  },
                  { key: "case", value: { stringValue: item.name } },
                ],
                body: anyValue(item.body),
              };
            }),
          },
        ],
      },
    ],
  };
}

function readRenderedDeployment(renderedFile) {
  const docs = yaml
    .loadAll(fs.readFileSync(renderedFile, "utf8"))
    .filter(Boolean);
  const configMap = docs.find((doc) => {
    return doc.kind === "ConfigMap" && doc.metadata.name === CONFIG_MAP;
  });
  const deployment = docs.find((doc) => {
    return doc.kind === "Deployment" && doc.metadata.name === DEPLOYMENT;
  });
  if (!configMap || !deployment) {
    fail(`${renderedFile}: no cluster collector ConfigMap and Deployment`);
  }
  return {
    collector: yaml.load(configMap.data["otel-collector-config.yaml"]),
    image: deployment.spec.template.spec.containers[0].image,
  };
}

/*
 * The collector config that runs the processor, from a parsed cluster
 * collector config, after checking that its logs pipeline runs it where the
 * chart says: on what the k8sobjects receiver sends (named as the collector
 * `image` knows it; with no image, as the chart's pin does), before anything
 * but the memory limiter and the Route key's redaction.
 */
function behaviourConfig(collector, image) {
  const receiver = image ? componentTypeFor(RECEIVER, image) : RECEIVER;
  const pipeline = collector.service.pipelines[PIPELINE];
  if (!pipeline) {
    fail(`the cluster collector has no ${PIPELINE} pipeline`);
  }
  if (!pipeline.receivers.includes(receiver)) {
    fail(`${PIPELINE} receives from ${pipeline.receivers.join(", ")}`);
  }
  const before = pipeline.processors.slice(
    0,
    pipeline.processors.indexOf(PROCESSOR),
  );
  if (
    !pipeline.processors.includes(PROCESSOR) ||
    before[0] !== "memory_limiter" ||
    before.some((name) => {
      return !["memory_limiter", "transform/openshift-route-tls"].includes(
        name,
      );
    })
  ) {
    fail(`${PIPELINE} runs ${pipeline.processors.join(", ")}`);
  }
  if (!collector.processors[PROCESSOR]) {
    fail(`the cluster collector defines no ${PROCESSOR}`);
  }

  return {
    receivers: {
      otlpjsonfile: { include: ["/in/*.json"], start_at: "beginning" },
    },
    processors: { [PROCESSOR]: collector.processors[PROCESSOR] },
    exporters: { file: { path: "/out/logs.json" } },
    service: {
      pipelines: {
        logs: {
          receivers: ["otlpjsonfile"],
          processors: [PROCESSOR],
          exporters: ["file"],
        },
      },
    },
  };
}

function writeConfig(renderedFile, dir) {
  const { collector, image } = readRenderedDeployment(renderedFile);
  fs.writeFileSync(
    path.join(dir, "config.yaml"),
    yaml.dump(behaviourConfig(collector, image), { lineWidth: -1 }),
  );
  fs.writeFileSync(path.join(dir, "image"), image);
  fs.mkdirSync(path.join(dir, "in"), { recursive: true });
  fs.writeFileSync(
    path.join(dir, "in", "records.json"),
    `${JSON.stringify(payload())}\n`,
  );
}

/*
 * The records of a file exporter's output (one request per line), each with
 * its case, its body as JSON and its attributes.
 */
function readExported(file) {
  const text = fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
  const lines = text.split("\n");
  // A last line without its newline is still being written.
  lines.pop();
  const records = [];
  for (const line of lines.filter(Boolean)) {
    for (const resourceLogs of JSON.parse(line).resourceLogs || []) {
      for (const scopeLogs of resourceLogs.scopeLogs || []) {
        for (const record of scopeLogs.logRecords || []) {
          const attributes = {};
          for (const attribute of record.attributes || []) {
            attributes[attribute.key] = plainValue(attribute.value);
          }
          records.push({
            name: attributes.case,
            attributes,
            body: plainValue(record.body),
          });
        }
      }
    }
  }
  return records;
}

// What is wrong with an export: empty when every case came out as it must.
function problemsWith(records) {
  const problems = [];
  for (const item of CASES) {
    const found = records.filter((record) => {
      return record.name === item.name;
    });
    if (found.length !== 1) {
      problems.push(`${item.name}: came out ${found.length} times`);
      continue;
    }
    const record = found[0];
    if (canonical(record.body) !== canonical(item.expected)) {
      problems.push(
        `${item.name}: came out as ${JSON.stringify(record.body).slice(0, 300)}`,
      );
    }
    // log.file.name is the otlpjsonfile receiver's, which stands in for k8sobjects.
    const attributes = Object.keys(record.attributes).filter((key) => {
      return key !== "log.file.name";
    });
    if (
      record.attributes["k8s.resource.name"] !== item.resource ||
      record.attributes["event.domain"] !== "k8s" ||
      attributes.length !== 3
    ) {
      problems.push(
        `${item.name}: its attributes came out as ${JSON.stringify(record.attributes)}`,
      );
    }
  }
  const names = CASES.map((item) => {
    return item.name;
  });
  for (const record of records) {
    if (!names.includes(record.name)) {
      problems.push(`a record nobody sent came out: ${record.name}`);
    }
  }
  return problems;
}

function check(exported, label) {
  const records = readExported(exported);
  const problems = problemsWith(records);
  for (const item of CASES) {
    const bad = problems.some((problem) => {
      return problem.startsWith(`${item.name}:`);
    });
    console.log(`    ${bad ? "FAILED" : "ok    "} ${item.name}`);
  }
  if (problems.length > 0) {
    fail(`${label}: ${problems.join("; ")}`);
  }
}

module.exports = {
  PROCESSOR,
  PIPELINE,
  RECEIVER,
  LAST_APPLIED,
  CASES,
  anyValue,
  plainValue,
  canonical,
  payload,
  behaviourConfig,
  readExported,
  problemsWith,
};

if (require.main === module) {
  const [command, ...args] = process.argv.slice(2);
  if (command === "config") {
    writeConfig(args[0], args[1]);
  } else if (command === "count") {
    console.log(readExported(args[0]).length);
  } else if (command === "expected-count") {
    console.log(CASES.length);
  } else if (command === "check") {
    check(args[0], args[1]);
  } else {
    fail(`unknown command ${command}`);
  }
}
