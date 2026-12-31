"use strict";

/**
 * What the chart lets each container do: nothing it does not need by default
 * (#17125), which passes Pod Security "baseline" (#16332), and under
 * platform.preset (#12859) every pod the chart renders passes "restricted".
 *
 * A namespace that enforces restricted refused every pod the chart ran, and
 * even baseline refused the probe, which added NET_RAW for ping: the probe
 * Deployment made no pod, and monitors stopped being checked. platform.preset
 * (templates/_security-context.tpl) gives each pod what restricted,
 * OpenShift's restricted-v2 SCC and GKE Autopilot ask for. These tests render
 * the whole chart under each preset, with everything a preset can run turned
 * on (the operators of highAvailability and the database moves included, with
 * the values docs/configuration.md gives them under "Pod Security"), and hold
 * every pod spec to the rules of
 * https://kubernetes.io/docs/concepts/security/pod-security-standards/ as
 * Kubernetes 1.37 checks them:
 *
 *   - restricted and gke-autopilot: every container runs as a user Kubernetes
 *     can check is not root, by number (an image's USER node is a name, and
 *     the kubelet refuses to start a runAsNonRoot container whose user it
 *     cannot check);
 *   - openshift: no pod asks for a user, group or fsGroup, which
 *     restricted-v2 assigns from the namespace's range and refuses outside it.
 *
 * Those renders must reach every template of the chart that writes a pod: the
 * critical workers and the CloudNativePG backup report, which no render
 * turned on, ran without the preset's contexts and nothing said so.
 *
 * Without a preset, every pod passes baseline, and restricted's rules find what
 * is left on purpose, which the tests below list pod by pod: a template that
 * leaves a container more than that, or gives a pod a token it has no use for,
 * fails here.
 *
 * tests/platform-preset_test.yaml and tests/container-hardening_test.yaml in the
 * chart hold each pod's contexts, the Jobs that render only against a cluster,
 * the guards and NOTES. HelmChart/Tests/suites/container-hardening.sh asks
 * Kubernetes itself, and runs the databases.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const { REPO_ROOT } = require("./Utils/ComposePorts");

const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
const CONFIGURATION_DOC = path.join(CHART, "docs", "configuration.md");

// --- Pod Security Standards --------------------------------------------------

// The capabilities baseline lets a container add: what a container runtime
// gives every container, but for NET_RAW.
const BASELINE_ADDED_CAPABILITIES = [
  "AUDIT_WRITE",
  "CHOWN",
  "DAC_OVERRIDE",
  "FOWNER",
  "FSETID",
  "KILL",
  "MKNOD",
  "NET_BIND_SERVICE",
  "SETFCAP",
  "SETGID",
  "SETPCAP",
  "SETUID",
  "SYS_CHROOT",
];

// Restricted lets it add this one.
const RESTRICTED_ADDED_CAPABILITIES = ["NET_BIND_SERVICE"];

// The sysctls every level allows ("safe" sysctls).
const SAFE_SYSCTLS = new Set([
  "kernel.shm_rmid_forced",
  "net.ipv4.ip_local_port_range",
  "net.ipv4.ip_unprivileged_port_start",
  "net.ipv4.tcp_syncookies",
  "net.ipv4.ping_group_range",
  "net.ipv4.ip_local_reserved_ports",
  "net.ipv4.tcp_keepalive_time",
  "net.ipv4.tcp_fin_timeout",
  "net.ipv4.tcp_keepalive_intvl",
  "net.ipv4.tcp_keepalive_probes",
]);

const RESTRICTED_VOLUME_TYPES = new Set([
  "configMap",
  "csi",
  "downwardAPI",
  "emptyDir",
  "ephemeral",
  "persistentVolumeClaim",
  "projected",
  "secret",
]);

const SECCOMP_TYPES = new Set(["RuntimeDefault", "Localhost"]);

const SELINUX_TYPES = new Set([
  "",
  "container_t",
  "container_init_t",
  "container_kvm_t",
  "container_engine_t",
]);

function containersOf(spec) {
  return [
    ...(spec.initContainers || []),
    ...(spec.containers || []),
    ...(spec.ephemeralContainers || []),
  ];
}

// The checks and hooks of a container that name the host they ask.
function handlersOf(container) {
  const { postStart, preStop } = container.lifecycle || {};

  return [
    container.livenessProbe,
    container.readinessProbe,
    container.startupProbe,
    postStart,
    preStop,
  ].filter(Boolean);
}

// What Pod Security baseline refuses in a pod spec, one line each.
function baselineProblemsOf(spec) {
  const problems = [];
  const pod = spec.securityContext || {};

  for (const field of ["hostNetwork", "hostPID", "hostIPC"]) {
    if (spec[field]) {
      problems.push(`sets ${field}`);
    }
  }

  if ((pod.windowsOptions || {}).hostProcess) {
    problems.push("is a Windows HostProcess pod");
  }

  for (const volume of spec.volumes || []) {
    if (volume.hostPath) {
      problems.push(`volume ${volume.name} is a hostPath volume`);
    }
  }

  for (const sysctl of pod.sysctls || []) {
    if (!SAFE_SYSCTLS.has(sysctl.name)) {
      problems.push(`sets the unsafe sysctl ${sysctl.name}`);
    }
  }

  if (pod.seLinuxOptions) {
    if (!SELINUX_TYPES.has(pod.seLinuxOptions.type || "")) {
      problems.push(`SELinux type ${pod.seLinuxOptions.type}`);
    }

    if (pod.seLinuxOptions.user || pod.seLinuxOptions.role) {
      problems.push("sets an SELinux user or role");
    }
  }

  if ((pod.appArmorProfile || {}).type === "Unconfined") {
    problems.push("runs AppArmor unconfined");
  }

  if ((pod.seccompProfile || {}).type === "Unconfined") {
    problems.push("runs with no seccomp profile (Unconfined)");
  }

  for (const container of containersOf(spec)) {
    const own = container.securityContext || {};
    const name = `container ${container.name}`;

    if (own.privileged) {
      problems.push(`${name} is privileged`);
    }

    if ((own.seccompProfile || {}).type === "Unconfined") {
      problems.push(`${name} runs with no seccomp profile (Unconfined)`);
    }

    for (const added of (own.capabilities || {}).add || []) {
      if (!BASELINE_ADDED_CAPABILITIES.includes(added)) {
        problems.push(`${name} adds the ${added} capability`);
      }
    }

    if (own.procMount && own.procMount !== "Default") {
      problems.push(`${name} sets procMount ${own.procMount}`);
    }

    if ((own.windowsOptions || {}).hostProcess) {
      problems.push(`${name} is a Windows HostProcess container`);
    }

    if (own.seLinuxOptions) {
      if (!SELINUX_TYPES.has(own.seLinuxOptions.type || "")) {
        problems.push(`${name} SELinux type ${own.seLinuxOptions.type}`);
      }

      if (own.seLinuxOptions.user || own.seLinuxOptions.role) {
        problems.push(`${name} sets an SELinux user or role`);
      }
    }

    if ((own.appArmorProfile || {}).type === "Unconfined") {
      problems.push(`${name} runs AppArmor unconfined`);
    }

    for (const port of container.ports || []) {
      if (port.hostPort) {
        problems.push(`${name} uses host port ${port.hostPort}`);
      }
    }

    for (const { httpGet, tcpSocket } of handlersOf(container)) {
      const host = (httpGet || tcpSocket || {}).host;

      if (host) {
        problems.push(`${name} has a check of its own on the host ${host}`);
      }
    }
  }

  return problems;
}

// What Pod Security restricted refuses in a pod spec: what baseline refuses,
// and what it asks for on top.
function restrictedProblemsOf(spec) {
  const problems = baselineProblemsOf(spec);
  const pod = spec.securityContext || {};

  for (const volume of spec.volumes || []) {
    const type = Object.keys(volume).find((key) => {
      return key !== "name";
    });

    if (type !== "hostPath" && !RESTRICTED_VOLUME_TYPES.has(type)) {
      problems.push(`volume ${volume.name} is a ${type} volume`);
    }
  }

  if (pod.runAsUser === 0) {
    problems.push("runs as root (runAsUser 0)");
  }

  for (const container of containersOf(spec)) {
    const own = container.securityContext || {};
    const name = `container ${container.name}`;

    if (own.allowPrivilegeEscalation !== false) {
      problems.push(`${name} does not set allowPrivilegeEscalation: false`);
    }

    const runAsNonRoot =
      own.runAsNonRoot !== undefined ? own.runAsNonRoot : pod.runAsNonRoot;

    if (runAsNonRoot !== true) {
      problems.push(`${name} does not run with runAsNonRoot: true`);
    }

    if (own.runAsUser === 0) {
      problems.push(`${name} runs as root (runAsUser 0)`);
    }

    const seccomp = (own.seccompProfile || pod.seccompProfile || {}).type;

    if (!SECCOMP_TYPES.has(seccomp)) {
      problems.push(
        `${name} has no RuntimeDefault or Localhost seccomp profile`,
      );
    }

    const capabilities = own.capabilities || {};

    if (!(capabilities.drop || []).includes("ALL")) {
      problems.push(`${name} does not drop ALL capabilities`);
    }

    for (const added of capabilities.add || []) {
      if (
        BASELINE_ADDED_CAPABILITIES.includes(added) &&
        !RESTRICTED_ADDED_CAPABILITIES.includes(added)
      ) {
        problems.push(`${name} adds the ${added} capability`);
      }
    }
  }

  return problems;
}

// --- Rendering ---------------------------------------------------------------

const HELM = spawnSync("helm", ["version", "--short"], { encoding: "utf8" });
const HELM_MISSING = Boolean(HELM.error) || HELM.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "The chart's pods were not checked against Pod Security: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

/*
 * The YAML values docs/configuration.md gives, under "Pod Security" or another
 * heading, that start with this chart key or comment: what the guard asks for,
 * and what the renders below use.
 */
function documentedValues(start, heading = "Pod Security") {
  const text = fs.readFileSync(CONFIGURATION_DOC, "utf8");
  const section = text.split(`\n### ${heading}\n`)[1].split("\n### ")[0];
  const blocks = [...section.matchAll(/```yaml\n([\s\S]*?)```/g)].map(
    (match) => {
      return match[1];
    },
  );
  const block = blocks.find((candidate) => {
    return candidate.startsWith(start);
  });

  if (!block) {
    throw new Error(
      `docs/configuration.md gives no ${start} values under "${heading}"`,
    );
  }

  return yaml.load(block);
}

// Everything a preset can run (nginx.sysctlTuning and cronJobs.e2e it refuses).
function everything(preset) {
  return {
    platform: { preset },
    worker: { enabled: true, keda: { enabled: true } },
    // On from scale: medium up. Left out here, its pods ran without the
    // preset's contexts and nothing said so.
    criticalWorker: { enabled: true },
    telemetryWriter: { enabled: true },
    ingest: { enabled: true },
    home: { enabled: true },
    sipVoiceGateway: { enabled: true },
    pgbouncer: { enabled: true },
    clamav: { enabled: true },
    testServer: { enabled: true },
    keda: { enabled: true },
    cronJobs: { cleanup: { enabled: true } },
    vllm: {
      enabled: true,
      podSecurityContext: { runAsUser: 2000, runAsGroup: 2000, fsGroup: 2000 },
    },
    encryptionSecretRotation: {
      runJob: true,
      previousSecret: { existingSecret: { name: "previous-encryption" } },
    },
  };
}

/*
 * highAvailability, with its operators (KEDA, CloudNativePG and Altinity's
 * ClickHouse operator) and the values docs/configuration.md gives them for
 * the preset, and CloudNativePG's backups on, whose CronJob reports them to
 * OneUptime. With `moving`, each database moves onto its operator: the
 * cutover's Jobs.
 */
function highAvailability(preset, moving = false) {
  const step = moving
    ? { migrateFrom: "standalone", migrateStep: "cutover" }
    : {};
  const values = {
    ...everything(preset),
    highAvailability: true,
    postgresOperator: {
      cnpg: { enabled: true, backup: { enabled: true }, ...step },
    },
    clickhouseOperator: { altinity: { enabled: true, ...step } },
  };

  if (preset === "restricted") {
    Object.assign(values, documentedValues("altinity-clickhouse-operator:"));
  }

  if (preset === "openshift") {
    Object.assign(values, documentedValues("cloudnative-pg:"));
  }

  return values;
}

// What Argo CD renders: the Jobs that make the keys and sync the volumes.
function argoCd(preset) {
  return { ...everything(preset), gitops: "argocd" };
}

const rendered = new Map();

/*
 * Each pod spec of the chart rendered with these values: where it is (kind,
 * name, and a ClickHouse pod template's name), the template it came from,
 * and the spec.
 */
function podSpecsOf(values) {
  const key = JSON.stringify(values);

  if (rendered.has(key)) {
    return rendered.get(key);
  }

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "pod-security-"));
  const file = path.join(dir, "values.json");

  try {
    fs.writeFileSync(file, JSON.stringify(values));

    const result = spawnSync(
      "helm",
      [
        "template",
        "oneuptime",
        CHART,
        "--namespace",
        "oneuptime",
        "--values",
        file,
      ],
      { encoding: "utf8", maxBuffer: 128 * 1024 * 1024 },
    );

    expect({
      status: result.status,
      error: result.status === 0 ? "" : result.stderr,
    }).toEqual({ status: 0, error: "" });

    const specs = [];

    for (const text of result.stdout.split(/^---$/m)) {
      const source = (/^# Source: (\S+)/m.exec(text) || [])[1] || "";
      const document = yaml.load(text);

      if (!document || !document.spec) {
        continue;
      }

      const add = (suffix, spec) => {
        specs.push({
          where: `${document.kind}/${document.metadata.name}${suffix}`,
          source,
          spec: spec || {},
        });
      };

      switch (document.kind) {
        case "Pod":
          add("", document.spec);
          break;
        case "Deployment":
        case "StatefulSet":
        case "DaemonSet":
        case "ReplicaSet":
        case "Job":
          add("", document.spec.template.spec);
          break;
        case "CronJob":
          add("", document.spec.jobTemplate.spec.template.spec);
          break;
        case "ClickHouseInstallation":
        case "ClickHouseKeeperInstallation":
          for (const template of (document.spec.templates || {}).podTemplates ||
            []) {
            add(` pod template ${template.name}`, template.spec);
          }
          break;
        default:
          break;
      }
    }

    rendered.set(key, specs);

    return specs;
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

function problemsByPod(specs, problemsOf = restrictedProblemsOf) {
  const problems = {};

  for (const { where, spec } of specs) {
    const found = problemsOf(spec);

    if (found.length > 0) {
      problems[where] = found;
    }
  }

  return problems;
}

/*
 * The templates of the chart that write a pod, which a render below must
 * reach but for these: the critical workers and the CloudNativePG backup
 * report ran without the preset's contexts while no render turned them on.
 */
const NOT_RENDERED_UNDER_A_PRESET = {
  "templates/e2e-cron.yml":
    "cronJobs.e2e, which platform-preset-guard.yaml refuses under a preset",
  "templates/storage-grow.yaml":
    "rendered only against a cluster, as tests/platform-preset_test.yaml renders it",
};

// The chart's templates that write a pod, by path: a workload, a ClickHouse
// installation's pod templates, or a Deployment through oneuptime.deployment.
function podTemplates() {
  const found = [];
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);

      if (entry.isDirectory()) {
        walk(full);
      } else if (/\.ya?ml$/.test(entry.name)) {
        const text = fs.readFileSync(full, "utf8");

        if (
          /^\s*kind: (Deployment|StatefulSet|DaemonSet|Job|CronJob|Pod|ClickHouseInstallation|ClickHouseKeeperInstallation)\s*$/m.test(
            text,
          ) ||
          text.includes('include "oneuptime.deployment"')
        ) {
          found.push(path.relative(CHART, full).split(path.sep).join("/"));
        }
      }
    }
  };

  walk(path.join(CHART, "templates"));
  return found.sort();
}

// The pods of the chart's own templates, not of its subcharts (the operators).
function chartsOwn(specs) {
  return specs.filter(({ source }) => {
    return source.startsWith("oneuptime/templates/");
  });
}

/*
 * The containers that run with runAsNonRoot but without a user number. The
 * kubelet can only check a number is not root, and does not start such a
 * container when its image's USER is a name, as OneUptime's images' node is.
 * KEDA's own images run as a number (USER 65532:65532), so its pods need none.
 */
function unnumberedUsers(specs) {
  const unnumbered = [];

  for (const { where, source, spec } of specs) {
    if (source.startsWith("oneuptime/charts/keda/")) {
      continue;
    }

    const pod = spec.securityContext || {};

    for (const container of containersOf(spec)) {
      const own = container.securityContext || {};
      const runAsNonRoot =
        own.runAsNonRoot !== undefined ? own.runAsNonRoot : pod.runAsNonRoot;
      const user = own.runAsUser !== undefined ? own.runAsUser : pod.runAsUser;

      if (runAsNonRoot === true && !(Number.isInteger(user) && user > 0)) {
        unnumbered.push(`${where} container ${container.name}`);
      }
    }
  }

  return unnumbered;
}

// Each user, group or fsGroup a pod or container asks for.
function fixedIdentities(specs) {
  const fixed = [];

  for (const { where, spec } of specs) {
    const contexts = [
      ["pod", spec.securityContext || {}],
      ...containersOf(spec).map((container) => {
        return [`container ${container.name}`, container.securityContext || {}];
      }),
    ];

    for (const [name, context] of contexts) {
      for (const field of ["runAsUser", "runAsGroup", "fsGroup"]) {
        if (context[field] !== undefined && context[field] !== null) {
          fixed.push(`${where} ${name} ${field}`);
        }
      }
    }
  }

  return fixed;
}

function names(specs) {
  return specs.map(({ where }) => {
    return where;
  });
}

// Every render below, of a preset.
function allRenders(preset) {
  return [
    everything(preset),
    highAvailability(preset),
    highAvailability(preset, true),
    argoCd(preset),
  ];
}

const PRESETS = ["restricted", "gke-autopilot", "openshift"];

// --- Tests -------------------------------------------------------------------

describeWithHelm("platform.preset passes Pod Security restricted", () => {
  test("the check finds what restricted refuses with the preset none, so it checks something", () => {
    const problems = problemsByPod(podSpecsOf(everything("none")));

    expect(problems["Deployment/oneuptime-probe-one"]).toEqual(
      expect.arrayContaining([
        "container oneuptime-probe-one does not run with runAsNonRoot: true",
      ]),
    );
    expect(problems["Deployment/oneuptime-app"]).toEqual(
      expect.arrayContaining([
        "container oneuptime-app does not set allowPrivilegeEscalation: false",
      ]),
    );
  });

  test.each(PRESETS)("%s: renders the pods the checks below read", (preset) => {
    const rendered = names(podSpecsOf(everything(preset)));

    expect(rendered).toEqual(
      expect.arrayContaining([
        "Deployment/oneuptime-app",
        "Deployment/oneuptime-nginx",
        "Deployment/oneuptime-probe-one",
        "Deployment/oneuptime-worker",
        "Deployment/oneuptime-critical-worker",
        "Deployment/oneuptime-global-runner",
        "Deployment/oneuptime-telemetry-writer",
        "Deployment/oneuptime-ingest",
        "Deployment/oneuptime-home",
        "Deployment/oneuptime-sip-voice-gateway",
        "Deployment/oneuptime-test-server",
        "Deployment/oneuptime-clamav",
        "Deployment/oneuptime-pgbouncer",
        "Deployment/keda-operator",
        "StatefulSet/oneuptime-postgresql",
        "StatefulSet/oneuptime-clickhouse-shard0",
        "StatefulSet/oneuptime-valkey",
        "StatefulSet/oneuptime-vllm",
        "Job/oneuptime-migrate-1",
        "Job/oneuptime-rotate-encryption-secret-1",
        "CronJob/cleanup-crashloopbackoff-pods",
        "CronJob/cleanup-completed-pods",
        "CronJob/oneuptime-doctor",
        "Pod/oneuptime-test",
      ]),
    );
    expect(names(podSpecsOf(highAvailability(preset)))).toEqual(
      expect.arrayContaining([
        "Deployment/oneuptime-cloudnative-pg",
        "CronJob/oneuptime-postgresql-cnpg-backup-report",
        "Deployment/oneuptime-altinity-clickhouse-operator",
        "Job/oneuptime-altinity-clickhouse-operator-crd-install",
        "ClickHouseInstallation/oneuptime-clickhouse-altinity pod template clickhouse-pod-template",
        "StatefulSet/oneuptime-clickhouse-keeper",
        "StatefulSet/oneuptime-valkey",
      ]),
    );
    expect(names(podSpecsOf(highAvailability(preset, true)))).toEqual(
      expect.arrayContaining([
        "Job/oneuptime-postgresql-move",
        "Job/oneuptime-clickhouse-move",
      ]),
    );
    expect(names(podSpecsOf(argoCd(preset)))).toEqual(
      expect.arrayContaining([
        "Job/oneuptime-secrets-generate",
        "Job/oneuptime-storage-sync",
      ]),
    );
  });

  test("the renders reach every template of the chart that writes a pod, but the one a preset refuses and the one only a cluster renders", () => {
    const sources = new Set();

    for (const preset of PRESETS) {
      for (const values of allRenders(preset)) {
        for (const { source } of podSpecsOf(values)) {
          sources.add(source.replace(/^oneuptime\//, ""));
        }
      }
    }

    const templates = podTemplates();

    expect(templates.length).toBeGreaterThan(25);
    expect(
      templates.filter((template) => {
        return !sources.has(template) && !NOT_RENDERED_UNDER_A_PRESET[template];
      }),
    ).toEqual([]);
  });

  test.each(PRESETS)(
    "%s: every pod the chart runs passes restricted, under highAvailability, while the databases move and as Argo CD renders it",
    (preset) => {
      for (const values of allRenders(preset)) {
        expect(problemsByPod(chartsOwn(podSpecsOf(values)))).toEqual({});
      }
    },
  );

  test.each(PRESETS)("%s: KEDA's pods pass restricted", (preset) => {
    expect(problemsByPod(podSpecsOf(everything(preset)))).toEqual({});
  });

  /*
   * Under openshift and gke-autopilot the operators keep their own contexts,
   * which restricted-v2 and GKE Autopilot admit as they are.
   */
  test("restricted: the operators of highAvailability pass it too, with the values docs/configuration.md gives Altinity's", () => {
    expect(problemsByPod(podSpecsOf(highAvailability("restricted")))).toEqual(
      {},
    );
    expect(
      problemsByPod(podSpecsOf(highAvailability("restricted", true))),
    ).toEqual({});
  });

  test.each(["restricted", "gke-autopilot"])(
    "%s: every container that runs with runAsNonRoot runs as a user number",
    (preset) => {
      for (const values of allRenders(preset)) {
        expect(unnumberedUsers(podSpecsOf(values))).toEqual([]);
      }
    },
  );

  test("openshift: no pod asks for a user, group or fsGroup, which restricted-v2 assigns", () => {
    for (const values of allRenders("openshift")) {
      // vLLM's are the person's own (vllm.podSecurityContext), not the chart's.
      values.vllm.podSecurityContext = { runAsNonRoot: true };

      expect(fixedIdentities(podSpecsOf(values))).toEqual([]);
    }
  });
});

// --- Without a preset --------------------------------------------------------

/*
 * What Pod Security restricted would still refuse of the chart's own pods
 * without a preset, and why each has it. docs/configuration.md says so under
 * "What each container may do".
 */

// Their images start as root, give their volume to a user of their own, and
// become that user: an install's volumes keep the owner their files have.
function startsAsRoot(...containers) {
  return containers.flatMap((container) => {
    return [
      `container ${container} does not run with runAsNonRoot: true`,
      `container ${container} does not drop ALL capabilities`,
    ];
  });
}

const LEFT_BY_DEFAULT = {
  // The launcher that gives each step a user of its own is setuid root.
  "Deployment/oneuptime-global-runner": [
    "container oneuptime-global-runner does not set allowPrivilegeEscalation: false",
    "container oneuptime-global-runner does not drop ALL capabilities",
  ],
  "Deployment/oneuptime-clamav": startsAsRoot("clamav"),
  "StatefulSet/oneuptime-clickhouse-keeper": startsAsRoot("clickhouse-keeper"),
  "StatefulSet/oneuptime-clickhouse-shard0": startsAsRoot(
    "clickhouse-config-init",
    "clickhouse",
  ),
  "ClickHouseInstallation/oneuptime-clickhouse-altinity pod template clickhouse-pod-template":
    startsAsRoot("clickhouse"),
  "StatefulSet/oneuptime-postgresql": startsAsRoot(
    "check-data-version",
    "postgresql",
  ),
  // Its image runs as root, and what a GPU's libraries ask of the kernel
  // differs by vendor.
  "StatefulSet/oneuptime-vllm": [
    "container vllm does not run with runAsNonRoot: true",
    "container vllm has no RuntimeDefault or Localhost seccomp profile",
    "container vllm does not drop ALL capabilities",
  ],
};

// The capabilities a container runtime gives every container, which those
// that start as root keep the first of these lists of.
const START_NEEDS = [
  "CHOWN",
  "DAC_OVERRIDE",
  "FOWNER",
  "FSETID",
  "KILL",
  "SETGID",
  "SETUID",
];
const NEVER_NEEDED = [
  "AUDIT_WRITE",
  "MKNOD",
  "NET_BIND_SERVICE",
  "NET_RAW",
  "SETFCAP",
  "SETPCAP",
  "SYS_CHROOT",
];

// The containers whose root file system stays writable, and why.
const WRITES_TO_ITS_ROOT = {
  "Deployment/oneuptime-home oneuptime-home":
    "pulls the blog into a folder of its image",
  "Deployment/oneuptime-global-runner oneuptime-global-runner":
    "its steps install what they need",
  "Deployment/oneuptime-probe-one browser-runner": "Chromium's profile",
  "Deployment/oneuptime-sip-voice-gateway sip-voice-gateway":
    "the speech it renders",
  "Deployment/oneuptime-test-server oneuptime-test-server":
    "a development tool",
  "Deployment/oneuptime-clamav clamav": "its image's entrypoint",
  "StatefulSet/oneuptime-clickhouse-shard0 clickhouse-config-init":
    "ClickHouse's image",
  "StatefulSet/oneuptime-clickhouse-shard0 clickhouse": "ClickHouse's image",
  "ClickHouseInstallation/oneuptime-clickhouse-altinity pod template clickhouse-pod-template clickhouse":
    "ClickHouse's image",
  "StatefulSet/oneuptime-clickhouse-keeper clickhouse-keeper":
    "ClickHouse's image",
  "StatefulSet/oneuptime-postgresql check-data-version": "PostgreSQL's image",
  "StatefulSet/oneuptime-postgresql postgresql": "PostgreSQL's image",
  "StatefulSet/oneuptime-valkey valkey":
    "a snapshot, which valkey.commonConfiguration can turn on",
  "StatefulSet/oneuptime-vllm vllm": "vLLM's image",
  "CronJob/cleanup-crashloopbackoff-pods cleanup": "kubectl's cache",
  "CronJob/cleanup-completed-pods cleanup": "kubectl's cache",
  "Job/oneuptime-clickhouse-move move": "kubectl's cache",
  "Job/oneuptime-postgresql-move move": "kubectl's cache",
  "Job/oneuptime-secrets-generate generate": "kubectl's cache",
  "Job/oneuptime-storage-sync sync": "kubectl's cache",
};

// The pods that ask the Kubernetes API something, each with a service account
// of its own whose Role says what.
const ASKS_KUBERNETES = [
  "CronJob/cleanup-completed-pods",
  "CronJob/cleanup-crashloopbackoff-pods",
  "CronJob/oneuptime-doctor",
  "CronJob/oneuptime-postgresql-cnpg-backup-report",
  "Job/oneuptime-clickhouse-move",
  "Job/oneuptime-postgresql-move",
  "Job/oneuptime-secrets-generate",
  "Job/oneuptime-storage-sync",
];

describeWithHelm("without a preset, a container has what it needs", () => {
  const everyPod = () => {
    return allRenders("").flatMap((values) => {
      return chartsOwn(podSpecsOf(values));
    });
  };

  const only = (table, found) => {
    return Object.fromEntries(
      Object.entries(table).filter(([key]) => {
        return found.has(key);
      }),
    );
  };

  test("baseline takes every pod, the operators' and what every option turns on included (#16332)", () => {
    for (const values of allRenders("")) {
      expect(problemsByPod(podSpecsOf(values), baselineProblemsOf)).toEqual({});
    }
  });

  test("baseline takes the end-to-end tests' pods too, and refuses nginx's with nginx.sysctlTuning, as the documentation says", () => {
    expect(
      problemsByPod(
        podSpecsOf({
          cronJobs: { e2e: { enabled: true } },
          nginx: { sysctlTuning: { enabled: true } },
        }),
        baselineProblemsOf,
      ),
    ).toEqual({
      "Deployment/oneuptime-nginx": ["container sysctl-tuning is privileged"],
    });
  });

  test("baseline refuses a probe the values give NET_RAW, so the check above checks something", () => {
    const values = {
      probeContainerSecurityContext: {
        capabilities: { add: ["NET_BIND_SERVICE", "NET_RAW"] },
      },
    };

    expect(problemsByPod(podSpecsOf(values), baselineProblemsOf)).toEqual({
      "Deployment/oneuptime-probe-one": [
        "container oneuptime-probe-one adds the NET_RAW capability",
      ],
    });
  });

  test("restricted would refuse the pods listed above, for the reasons listed, and no other", () => {
    const seen = new Set();

    for (const values of allRenders("")) {
      const specs = chartsOwn(podSpecsOf(values));

      names(specs).forEach((name) => {
        seen.add(name);
      });
      expect(problemsByPod(specs)).toEqual(
        only(LEFT_BY_DEFAULT, new Set(names(specs))),
      );
    }

    // Each entry is of a pod the chart still renders.
    expect(
      Object.keys(LEFT_BY_DEFAULT).filter((name) => {
        return !seen.has(name);
      }),
    ).toEqual([]);
  });

  test("a container that keeps some capabilities drops NET_RAW and every other one it has no use for", () => {
    const keeps = [];

    for (const { where, spec } of everyPod()) {
      for (const container of containersOf(spec)) {
        const { drop = [] } =
          (container.securityContext || {}).capabilities || {};

        if (drop.includes("ALL") || container.name === "vllm") {
          continue;
        }

        keeps.push(`${where} ${container.name}`);
        expect({
          container: `${where} ${container.name}`,
          missing: NEVER_NEEDED.filter((capability) => {
            return !drop.includes(capability);
          }),
        }).toEqual({ container: `${where} ${container.name}`, missing: [] });

        // The Runner's launcher becomes another user and ends its processes;
        // the databases also give their volume to theirs.
        expect(
          START_NEEDS.filter((capability) => {
            return !drop.includes(capability);
          }),
        ).toEqual(
          container.name === "oneuptime-global-runner"
            ? ["KILL", "SETGID", "SETUID"]
            : START_NEEDS,
        );
      }
    }

    expect(keeps.length).toBeGreaterThan(0);
  });

  test("the containers that write to their root file system are the ones listed above, and the others have a /tmp", () => {
    const writable = new Set();

    for (const { where, spec } of everyPod()) {
      for (const container of containersOf(spec)) {
        const name = `${where} ${container.name}`;

        if (!(container.securityContext || {}).readOnlyRootFilesystem) {
          writable.add(name);
          continue;
        }

        const mounts = (container.volumeMounts || []).map(({ mountPath }) => {
          return mountPath;
        });
        // The waits for a database, the backup report and the test pod write
        // nothing.
        const writesNothing = /^(wait-for-|report$|oneuptime-test$)/.test(
          container.name,
        );

        expect({ name, tmp: writesNothing || mounts.includes("/tmp") }).toEqual(
          { name, tmp: true },
        );
      }
    }

    expect([...writable].sort()).toEqual(
      Object.keys(WRITES_TO_ITS_ROOT).sort(),
    );
  });

  test("only the pods that ask the Kubernetes API something get a token for it", () => {
    const withToken = new Set();

    for (const { where, spec } of everyPod()) {
      if (spec.automountServiceAccountToken !== false) {
        withToken.add(where);
        // Never the namespace's default account, whose rights are not the
        // chart's to say.
        expect({
          where,
          account: Boolean(spec.serviceAccountName),
        }).toEqual({ where, account: true });
      }
    }

    // An Altinity installation's pods are the operator's: no such field.
    withToken.delete(
      "ClickHouseInstallation/oneuptime-clickhouse-altinity pod template clickhouse-pod-template",
    );
    expect([...withToken].sort()).toEqual(ASKS_KUBERNETES);
  });

  test("every container that runs with runAsNonRoot runs as a user number", () => {
    for (const values of allRenders("")) {
      expect(unnumberedUsers(podSpecsOf(values))).toEqual([]);
    }
  });

  test("the documentation lists the users the containers run as", () => {
    const text = fs.readFileSync(CONFIGURATION_DOC, "utf8");
    const section = text
      .split("\n### What each container may do\n")[1]
      .split("\n### ")[0];
    const rows = Object.fromEntries(
      [...section.matchAll(/^\| ([^|]+) \| `(\d+)` \|/gm)].map((match) => {
        return [match[1], Number(match[2])];
      }),
    );
    const userOf = (where, container) => {
      const pod = everyPod().find((spec) => {
        return spec.where === where;
      });

      return containersOf(pod.spec).find(({ name }) => {
        return name === container;
      }).securityContext.runAsUser;
    };

    expect(rows).toEqual({
      "OneUptime's services, the migrate Job, the doctor CronJob, the `helm test` pod":
        userOf("Deployment/oneuptime-app", "oneuptime-app"),
      nginx: userOf("Deployment/oneuptime-nginx", "oneuptime-nginx"),
      PgBouncer: userOf("Deployment/oneuptime-pgbouncer", "pgbouncer"),
      "The probe": userOf(
        "Deployment/oneuptime-probe-one",
        "oneuptime-probe-one",
      ),
      "The probe's browser runner": userOf(
        "Deployment/oneuptime-probe-one",
        "browser-runner",
      ),
      "The chart's kubectl Jobs, Home, the SIP voice gateway": userOf(
        "Deployment/oneuptime-home",
        "oneuptime-home",
      ),
      Valkey: userOf("StatefulSet/oneuptime-valkey", "valkey"),
      "The global Runner": userOf(
        "Deployment/oneuptime-global-runner",
        "oneuptime-global-runner",
      ),
    });
  });
});

// --- A probe in a release of its own ------------------------------------------

describeWithHelm("a probe in a namespace of its own (#16332)", () => {
  const HEADING = "A probe in a namespace of its own";

  const probeAlone = (values = {}) => {
    return podSpecsOf({
      ...documentedValues("# probe-values.yaml\n", HEADING),
      ...values,
    });
  };

  test("the values the documentation gives run the probe and nothing else", () => {
    expect(names(probeAlone())).toEqual(["Deployment/oneuptime-probe-one"]);
  });

  test("it reaches the first release's app, and registers with that release's key", () => {
    const [{ spec }] = probeAlone();
    const env = Object.fromEntries(
      spec.containers[0].env.map(({ name, value, valueFrom }) => {
        return [name, valueFrom ? valueFrom.secretKeyRef : value];
      }),
    );
    // The address the first release gives its own probe.
    const [own] = podSpecsOf({})
      .filter(({ where }) => {
        return where === "Deployment/oneuptime-probe-one";
      })
      .map((probe) => {
        return probe.spec.containers[0].env.find(({ name }) => {
          return name === "ONEUPTIME_URL";
        }).value;
      });

    expect(env.ONEUPTIME_URL).toBe(own);
    expect(env.REGISTER_PROBE_KEY).toEqual({
      name: "oneuptime-register-probe-key",
      key: "register-probe-key",
    });
  });

  test("a namespace that enforces baseline takes it, and one that enforces restricted takes it with the preset", () => {
    expect(problemsByPod(probeAlone(), baselineProblemsOf)).toEqual({});
    expect(
      problemsByPod(probeAlone({ platform: { preset: "restricted" } })),
    ).toEqual({});
  });
});
