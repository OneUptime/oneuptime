"use strict";

/**
 * Runs HelmChart/Public/configure.sh against a fake cluster, for
 * Tests/Ops/HelmConfigure.test.js: nothing reaches a cluster or the network.
 *
 * runConfigure writes the cluster as JSON, and puts a kubectl and a getent of
 * its own first on the script's PATH. They answer from the JSON as kubectl and
 * the resolver do: -o jsonpath of the objects there (with the evaluator of
 * Tests/Ops/Utils/KubectlJsonPath.js, so a template that names a field wrongly
 * finds nothing here too), -o name, and kubectl's errors, as kubectl 1.31
 * words them, for a kind the API server does not serve, an object that is not
 * there, a list RBAC refuses and a cluster that does not answer. Every call is
 * logged, so a test can hold the script to reading alone.
 *
 * The cluster, every key optional:
 *
 *   context          the kubectl context (kind-oneuptime); null: none, as in a
 *                    pod, whose service account kubectl reads only while no
 *                    flag, such as a time limit, changes its configuration
 *   unreachable      true: every call fails as kubectl does for a cluster
 *                    that does not answer
 *   openshift        true: the API serves security.openshift.io
 *   nodes, services, storageclasses, ingressclasses, namespaces
 *                    Kubernetes objects (node(), service() and the others
 *                    below make them)
 *   gateways, gatewayclasses, clusterissuers, ipaddresspools, ciliumpools
 *                    objects of the kinds CRDs add: undefined when the CRD is
 *                    not installed, so kubectl knows no such kind
 *   crds             the names of the CustomResourceDefinitions installed
 *   refused          what RBAC refuses, as "<verb> <resource>": "list nodes",
 *                    "list storageclasses", "get namespaces"
 *   dns              { name: [addresses] } for getent ahosts
 *
 * Run as `node FakeConfigureCluster.js kubectl|getent <folder> <arguments>`,
 * this file is that kubectl or getent, answering from <folder>/cluster.json.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");
const CONFIGURE = path.join(REPO_ROOT, "HelmChart", "Public", "configure.sh");
const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
const USER = "dev@example.com";

/*
 * The kinds configure.sh asks for, by the name it gives kubectl: the key of
 * the cluster that holds them, RBAC's resource and group, whether a namespace
 * holds them, and whether a CRD adds them (undefined in the cluster: the API
 * server does not serve them).
 */
const core = (key, kind, group, namespaced) => {
  return { key, kind, group, namespaced, resource: key, custom: false };
};
const custom = (key, kind, resource, group, namespaced) => {
  return { key, kind, group, namespaced, resource, custom: true };
};
const KINDS = {
  nodes: core("nodes", "Node", "", false),
  services: core("services", "Service", "", true),
  namespace: core("namespaces", "Namespace", "", false),
  namespaces: core("namespaces", "Namespace", "", false),
  storageclasses: core(
    "storageclasses",
    "StorageClass",
    "storage.k8s.io",
    false,
  ),
  ingressclasses: core(
    "ingressclasses",
    "IngressClass",
    "networking.k8s.io",
    false,
  ),
  customresourcedefinitions: {
    ...core("crds", "CustomResourceDefinition", "apiextensions.k8s.io", false),
    resource: "customresourcedefinitions",
  },
  "ipaddresspools.metallb.io": custom(
    "ipaddresspools",
    "IPAddressPool",
    "ipaddresspools",
    "metallb.io",
    true,
  ),
  "ciliumloadbalancerippools.cilium.io": custom(
    "ciliumpools",
    "CiliumLoadBalancerIPPool",
    "ciliumloadbalancerippools",
    "cilium.io",
    false,
  ),
  "gateways.gateway.networking.k8s.io": custom(
    "gateways",
    "Gateway",
    "gateways",
    "gateway.networking.k8s.io",
    true,
  ),
  "gatewayclasses.gateway.networking.k8s.io": custom(
    "gatewayclasses",
    "GatewayClass",
    "gatewayclasses",
    "gateway.networking.k8s.io",
    false,
  ),
  "clusterissuers.cert-manager.io": custom(
    "clusterissuers",
    "ClusterIssuer",
    "clusterissuers",
    "cert-manager.io",
    false,
  ),
};

// --- Objects, as the API server returns them --------------------------------

// A GiB, in the KiB a node's allocatable memory is written in.
const KIB_PER_GIB = 1024 * 1024;

/*
 * A node: `cpu` and `memory` allocatable (a CPU quantity, and KiB or a
 * quantity), `provider` its providerID's scheme ("gce" for gce://...),
 * `taints` their effects, `unschedulable` cordoned, `ready` false for
 * NotReady, `os` the kubernetes.io/os label the kubelet gives every node
 * (linux unless given; null for none).
 */
const node = (name, options) => {
  const settings = options || {};
  const memory =
    settings.memory === undefined ? 16 * KIB_PER_GIB : settings.memory;
  const os = settings.os === undefined ? "linux" : settings.os;

  return {
    metadata: {
      name: name,
      ...(os === null ? {} : { labels: { "kubernetes.io/os": os } }),
    },
    spec: {
      ...(settings.provider
        ? { providerID: `${settings.provider}://project/zone/${name}` }
        : {}),
      ...(settings.unschedulable ? { unschedulable: true } : {}),
      ...(settings.taints
        ? {
            taints: settings.taints.map((effect) => {
              return { key: "dedicated", value: "other", effect: effect };
            }),
          }
        : {}),
    },
    status: {
      allocatable: {
        cpu: String(settings.cpu === undefined ? 4 : settings.cpu),
        memory: typeof memory === "number" ? `${memory}Ki` : memory,
      },
      conditions: [
        { type: "MemoryPressure", status: "False" },
        { type: "Ready", status: settings.ready === false ? "False" : "True" },
      ],
    },
  };
};

const storageClass = (name, provisioner, isDefault) => {
  return {
    metadata: {
      name: name,
      ...(isDefault
        ? {
            annotations: {
              "storageclass.kubernetes.io/is-default-class": "true",
            },
          }
        : {}),
    },
    provisioner: provisioner,
  };
};

const ingressClass = (name, controller, isDefault) => {
  return {
    metadata: {
      name: name,
      ...(isDefault
        ? {
            annotations: {
              "ingressclass.kubernetes.io/is-default-class": "true",
            },
          }
        : {}),
    },
    spec: { controller: controller },
  };
};

// A LoadBalancer Service with `address`, or none yet (<pending>).
const loadBalancer = (namespace, name, address) => {
  return {
    metadata: { namespace: namespace, name: name },
    spec: { type: "LoadBalancer" },
    status: {
      loadBalancer: address ? { ingress: [{ ip: address }] } : {},
    },
  };
};

const gateway = (namespace, name, className) => {
  return {
    metadata: { namespace: namespace, name: name },
    spec: { gatewayClassName: className },
  };
};

const named = (name, namespace) => {
  return {
    metadata: namespace ? { namespace: namespace, name: name } : { name: name },
  };
};

// A namespace enforcing the Pod Security level `enforce`, or none.
const namespace = (name, enforce) => {
  return {
    metadata: {
      name: name,
      labels: {
        "kubernetes.io/metadata.name": name,
        ...(enforce ? { "pod-security.kubernetes.io/enforce": enforce } : {}),
      },
    },
  };
};

// --- The fake kubectl and getent -------------------------------------------

const answer = (stdout, stderr, exit) => {
  process.stdout.write(stdout || "");
  process.stderr.write(stderr ? `${stderr}\n` : "");
  process.exitCode = exit || 0;
};

const parseArguments = (args) => {
  const flags = {};
  const positional = [];
  const withValue = [
    "--context",
    "-o",
    "--output",
    "-n",
    "--namespace",
    "--raw",
  ];

  for (let at = 0; at < args.length; at++) {
    const arg = args[at];
    const equals = arg.indexOf("=");

    if (withValue.includes(arg)) {
      flags[arg === "--output" ? "-o" : arg] = args[++at];
    } else if (arg.startsWith("--") && equals !== -1) {
      flags[arg.slice(0, equals)] = arg.slice(equals + 1);
    } else if (arg.startsWith("-")) {
      flags[arg === "-A" ? "--all-namespaces" : arg] = true;
    } else {
      positional.push(arg);
    }
  }

  return { flags, positional };
};

const forbidden = (verb, kind, name, namespaceName) => {
  const what = `${kind.resource}${kind.group ? `.${kind.group}` : ""}`;
  const scope = namespaceName
    ? `in the namespace "${namespaceName}"`
    : "at the cluster scope";

  return `Error from server (Forbidden): ${name ? `${what.split(".")[0]} "${name}"` : what} is forbidden: User "${USER}" cannot ${verb} resource "${kind.resource}" in API group "${kind.group}" ${scope}`;
};

const kubectl = (cluster, args) => {
  const { flags, positional } = parseArguments(args);
  const refused = cluster.refused || [];

  if (positional[0] === "config" && positional[1] === "current-context") {
    return cluster.context === null
      ? answer("", "error: current-context is not set", 1)
      : answer(`${cluster.context || "kind-oneuptime"}\n`);
  }

  if (cluster.unreachable) {
    return answer(
      "",
      "The connection to the server 127.0.0.1:6443 was refused - did you specify the right host or port?",
      1,
    );
  }

  if (cluster.context === null && flags["--request-timeout"]) {
    return answer(
      "",
      "The connection to the server localhost:8080 was refused - did you specify the right host or port?",
      1,
    );
  }

  if (positional[0] === "api-resources") {
    const group = flags["--api-group"];

    return answer(
      group === "security.openshift.io" && cluster.openshift
        ? "securitycontextconstraints.security.openshift.io\n"
        : "",
    );
  }

  if (positional[0] !== "get") {
    return answer(
      "",
      `fake kubectl: configure.sh does not ${positional[0]}`,
      3,
    );
  }

  if (flags["--raw"] === "/version") {
    return answer('{"major":"1","minor":"31","gitVersion":"v1.31.0"}');
  }

  const kind = KINDS[positional[1]];

  if (!kind) {
    return answer(
      "",
      `error: the server doesn't have a resource type "${positional[1]}"`,
      1,
    );
  }

  if (
    kind.custom &&
    cluster[kind.key] === undefined &&
    !(kind.key === "gatewayclasses" && cluster.gateways !== undefined)
  ) {
    return answer(
      "",
      `error: the server doesn't have a resource type "${positional[1].split(".")[0]}"`,
      1,
    );
  }

  const name = positional[2];
  const verb = name ? "get" : "list";

  if (refused.includes(`${verb} ${kind.resource}`)) {
    return answer(
      "",
      forbidden(
        verb,
        kind,
        name,
        kind.namespaced && !flags["--all-namespaces"]
          ? flags["-n"] || "default"
          : kind.key === "namespaces" && name
            ? name
            : "",
      ),
      1,
    );
  }

  const items =
    kind.key === "crds"
      ? (cluster.crds || []).map((crd) => {
          return named(crd);
        })
      : cluster[kind.key] || [];
  let subject;

  if (name) {
    subject = items.find((item) => {
      return item.metadata.name === name;
    });

    if (!subject) {
      return answer(
        "",
        `Error from server (NotFound): ${kind.resource}${kind.group ? `.${kind.group}` : ""} "${name}" not found`,
        1,
      );
    }
  } else {
    subject = { apiVersion: "v1", kind: "List", items: items };
  }

  const output = flags["-o"] || "";

  if (output.startsWith("jsonpath=")) {
    const { jsonPath } = require("./KubectlJsonPath");

    return answer(jsonPath(output.slice("jsonpath=".length), subject));
  }

  if (output === "name") {
    const prefix = `${kind.kind.toLowerCase()}${kind.group ? `.${kind.group}` : ""}`;

    return answer(
      (name ? [subject] : items)
        .map((item) => {
          return `${prefix}/${item.metadata.name}\n`;
        })
        .join(""),
    );
  }

  return answer(
    "",
    `fake kubectl: configure.sh does not ask for -o ${output}`,
    3,
  );
};

const getent = (cluster, args) => {
  const addresses = (cluster.dns || {})[args[1]];

  if (args[0] !== "ahosts" || !addresses || !addresses.length) {
    return answer("", "", 2);
  }

  return answer(
    addresses
      .map((address) => {
        return `${address}      STREAM ${args[1]}\n${address}      DGRAM  \n${address}      RAW    \n`;
      })
      .join(""),
  );
};

if (require.main === module) {
  const [tool, folder, ...args] = process.argv.slice(2);
  const cluster = JSON.parse(
    fs.readFileSync(path.join(folder, "cluster.json"), "utf8"),
  );

  if (tool === "kubectl") {
    fs.appendFileSync(path.join(folder, "calls.log"), `${args.join(" ")}\n`);
    kubectl(cluster, args);
  } else {
    getent(cluster, args);
  }
}

// --- Running configure.sh --------------------------------------------------

const readIfThere = (file) => {
  return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : null;
};

/*
 * Runs configure.sh in a folder of its own, against `cluster`, with `env`
 * (ONEUPTIME_* and nothing of this process's but PATH and HOME) and `args`,
 * answering the lines of `answers` when given, and unattended otherwise.
 * `files` are written into its folder first. ONEUPTIME_CHART is the
 * repository's chart unless `env` says otherwise. `piped` runs it as
 * `curl ... | bash` does, from bash's input.
 *
 * Returns its exit status and output, and what it wrote: the values file's
 * text, the secrets script's, the files of its folder, and the kubectl calls,
 * one line each.
 */
const runConfigure = (options) => {
  const settings = options || {};
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "configure-sh-"));
  const bin = path.join(dir, "bin");
  const work = path.join(dir, "work");

  fs.mkdirSync(bin);
  fs.mkdirSync(work);
  fs.writeFileSync(
    path.join(dir, "cluster.json"),
    JSON.stringify(settings.cluster || {}),
  );
  ["kubectl", "getent"].forEach((tool) => {
    fs.writeFileSync(
      path.join(bin, tool),
      `#!/usr/bin/env bash\nexec '${process.execPath}' '${__filename}' ${tool} '${dir}' "$@"\n`,
      { mode: 0o755 },
    );
  });
  Object.entries(settings.files || {}).forEach(([file, text]) => {
    fs.writeFileSync(path.join(work, file), text);
  });

  let input = path.join(dir, "no-one-to-ask");

  if (settings.answers) {
    input = path.join(dir, "answers");
    fs.writeFileSync(input, `${settings.answers.join("\n")}\n`);
  }

  const script = settings.script || CONFIGURE;
  const result = spawnSync(
    "bash",
    settings.piped ? [] : [script, ...(settings.args || [])],
    {
      cwd: work,
      env: {
        PATH: `${bin}${path.delimiter}${process.env.PATH}`,
        HOME: process.env.HOME || dir,
        NO_COLOR: "1",
        ONEUPTIME_CHART: CHART,
        ONEUPTIME_CONFIGURE_INPUT: input,
        ...(settings.env || {}),
      },
      input: settings.piped ? fs.readFileSync(script, "utf8") : "",
      encoding: "utf8",
      timeout: 120 * 1000,
    },
  );
  const calls = readIfThere(path.join(dir, "calls.log"));
  const run = {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
    output: `${result.stdout}${result.stderr}`,
    values: readIfThere(path.join(work, "values.yaml")),
    secrets: readIfThere(path.join(work, "oneuptime-secrets.sh")),
    files: fs.readdirSync(work).sort(),
    calls: calls ? calls.trim().split("\n") : [],
  };

  if (result.error) {
    throw result.error;
  }

  fs.rmSync(dir, { recursive: true, force: true });
  return run;
};

module.exports = {
  CHART,
  CONFIGURE,
  KIB_PER_GIB,
  gateway,
  ingressClass,
  loadBalancer,
  named,
  namespace,
  node,
  runConfigure,
  storageClass,
};
