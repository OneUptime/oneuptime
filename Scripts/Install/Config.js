"use strict";

/*
 * npm run config -- check (#12879): what OneUptime makes of each setting
 * it is given, said without starting anything.
 *
 * WHY
 *
 * A setting OneUptime cannot read showed only once it ran, if at all: a
 * name it does not know (PORT=4000, PROVISON_SSL=true) did nothing, and a
 * value it cannot read (DISABLE_INSTANCE_CHECK_IN=yes) left the default,
 * said in the server's log. This says both before a start or an upgrade,
 * each with the line to write instead:
 *
 *   - a name no part of OneUptime reads, with the one probably meant
 *     (ConfigSettings.js, as npm start says it);
 *   - a value OneUptime cannot read, or reads but spells another way
 *     (SettingValues.js, from the list of every setting);
 *   - settings that must agree: HOST, HTTP_PROTOCOL and PROVISION_SSL, the
 *     ports, Let's Encrypt's, the secrets still at the template's
 *     placeholder (the doctor's checks of config.env, Doctor.js), and the
 *     session replay budget against the disk ClickHouse keeps it on.
 *
 * `npm run config -- check --kubernetes [--namespace oneuptime] [--context
 * name]` reads, with kubectl, the environment the Helm chart gave each of
 * OneUptime's containers, extraEnv's entries among them, and says the same
 * of the names and values there.
 *
 * It exits 0 unless something must be fixed (1), or it could not read what
 * it was to check (2).
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, like
 * the rest of Scripts/Install.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const { readSettings } = require("./ReplacePlaceholderSecrets");
const {
  closestName,
  knownSettingNames,
  settingNameFindings,
} = require("./ConfigSettings");
const {
  isRegisteredName,
  listed,
  readSettingRegistry,
  readSettingValue,
  settingAgreementFindings,
} = require("./SettingValues");
const { configFindings, finding, linesOf, summaryOf } = require("./Doctor");
const { diskAt } = require("./DataDisk");
// One setting changed as by hand, and the commands of ./oneuptime (#12840).
const { setSetting } = require("./EditConfig");
const {
  writeFileAtomically,
  notWrittenReasonOf,
  notWrittenFixOf,
} = require("./WriteConfig");
const { operatorLogOf } = require("./OneUptimeCommand");
// Whose config.env is, when the user running this may not read it (#13237).
const { readConfigFile } = require("./ConfigFileAccess");
const { servicesUsingOf } = require("./DoctorFixes");
// "a", "a and b", "a, b and c": the workloads a name or a value is in.
const { listed: listedAll } = require("./StartOutput");

const CONFIG_FILE = "config.env";
const REFERENCE_URL =
  "https://oneuptime.com/docs/self-hosted/settings-reference";
// The label the Helm chart gives each of OneUptime's workloads.
const WORKLOAD_SELECTOR = "app.kubernetes.io/part-of=oneuptime";
// OneUptime's own images: the datastores' containers read settings of their own.
const ONEUPTIME_IMAGE = /(^|\/)oneuptime\//;

const USAGE = [
  "Usage:",
  "  npm run config -- check                 check config.env in this folder",
  "  npm run config -- check --file <path>   check another config.env",
  "  npm run config -- check --kubernetes [--namespace <name>] [--context <name>]",
  "                                          check what the Helm chart gave OneUptime's containers",
  "  npm run config -- get <NAME>            print a setting of config.env",
  "  npm run config -- set <NAME> <value>    change a setting of config.env",
].join("\n");

// The value given after an option: --namespace oneuptime or --namespace=oneuptime.
const optionOf = (argv, option) => {
  for (let index = 0; index < argv.length; index++) {
    if (argv[index] === option) {
      return argv[index + 1];
    }

    if (argv[index].indexOf(`${option}=`) === 0) {
      return argv[index].slice(option.length + 1);
    }
  }

  return undefined;
};

const ORDER = { fix: 0, warn: 1, note: 2 };

// The id, and what it is about, of a finding another module made (DoctorFinding.js, #12821).
const identityOf = (entry) => {
  return { id: entry.id, component: entry.component };
};

// What needs fixing first, then what is worth a look, then the notes: each in the order found.
const inOrder = (findings) => {
  return findings
    .filter((entry) => {
      return entry.level in ORDER;
    })
    .map((entry, index) => {
      return { entry: entry, index: index };
    })
    .sort((a, b) => {
      return ORDER[a.entry.level] - ORDER[b.entry.level] || a.index - b.index;
    })
    .map((item) => {
      return item.entry;
    });
};

/*
 * Pure: config.env's settings in, everything to say of them out, as the
 * doctor's findings. `disk` is the disk Docker keeps ClickHouse's data on
 * (DataDisk.diskAt's), or null when that cannot be told.
 */
const configCheckFindings = (settings, context) => {
  const given = context || {};
  const registry =
    given.registry === undefined ? readSettingRegistry() : given.registry;
  // A name OneUptime does not read first: what it holds does not matter until it is right.
  const findings = settingNameFindings(settings, given.known || null).map(
    (entry) => {
      return finding(identityOf(entry), entry.level, entry.message, entry.fix);
    },
  );

  for (const entry of configFindings(settings, given.interfaces || {})) {
    findings.push(entry);
  }

  // ClickHouse on this server only: another one's disk is not this one's.
  const clickHouseHost = String(settings.get("CLICKHOUSE_HOST") || "").trim();
  const disk =
    clickHouseHost === "" || clickHouseHost === "clickhouse"
      ? given.disk || null
      : null;

  for (const entry of settingAgreementFindings(settings, registry, {
    disk: disk,
  })) {
    findings.push(
      finding(identityOf(entry), entry.level, entry.message, entry.fix),
    );
  }

  return inOrder(findings);
};

/*
 * Pure: OneUptime's workloads on Kubernetes, as `kubectl get deployments,
 * statefulsets -o json` lists them, in; each of OneUptime's containers out
 * as { workload, env: [{ name, value }] }, where value is null for one
 * read from a Secret or a ConfigMap (valueFrom).
 */
const containersOfWorkloads = (list) => {
  const containers = [];
  const items = (list && Array.isArray(list.items) && list.items) || [];

  for (const item of items) {
    const name = (item.metadata && item.metadata.name) || "?";
    const spec =
      item.spec && item.spec.template && item.spec.template.spec
        ? item.spec.template.spec
        : {};

    for (const container of spec.containers || []) {
      if (!ONEUPTIME_IMAGE.test(String(container.image || ""))) {
        continue;
      }

      containers.push({
        workload: name,
        env: (container.env || [])
          .filter((entry) => {
            return entry && typeof entry.name === "string";
          })
          .map((entry) => {
            return {
              name: entry.name,
              value:
                entry.valueFrom !== undefined
                  ? null
                  : String(entry.value === undefined ? "" : entry.value),
            };
          }),
      });
    }
  }

  return containers;
};

/*
 * Pure: OneUptime's containers on Kubernetes (containersOfWorkloads's) and
 * the list in, what to say of their settings: each name OneUptime does not
 * read, as an extraEnv entry gives it, and each value it cannot read or
 * spells another way, said once with the workloads it is in. A secret's
 * value is never said.
 */
const kubernetesFindings = (containers, registry) => {
  if (!registry) {
    return [];
  }

  const known = new Set(registry.byName.keys());
  const unknown = new Map();
  const values = new Map();

  for (const container of containers) {
    for (const entry of container.env) {
      if (!isRegisteredName(registry, entry.name)) {
        unknown.set(
          entry.name,
          (unknown.get(entry.name) || []).concat(container.workload),
        );
        continue;
      }

      const setting = registry.byName.get(entry.name);

      if (!setting || entry.value === null) {
        continue;
      }

      const key = `${entry.name}\n${entry.value}`;

      if (!values.has(key)) {
        values.set(key, {
          setting: setting,
          value: entry.value,
          workloads: [],
        });
      }

      if (values.get(key).workloads.indexOf(container.workload) === -1) {
        values.get(key).workloads.push(container.workload);
      }
    }
  }

  const findings = [];

  for (const [name, workloads] of unknown) {
    const closest = closestName(name, known);
    const where = `in the environment of ${listedAll(
      workloads.filter((workload, index) => {
        return workloads.indexOf(workload) === index;
      }),
    )}`;

    findings.push(
      finding(
        { id: "setting-unknown", component: name },
        "warn",
        closest
          ? `${name} ${where} is not a setting OneUptime reads, so it does nothing. Did you mean ${closest}?`
          : `${name} ${where} is not a setting OneUptime reads, so it does nothing.`,
        closest
          ? `Rename ${name} to ${closest} in extraEnv in your values.yaml, then run helm upgrade.`
          : `Check the name against ${REFERENCE_URL}, or delete it from extraEnv in your values.yaml, then run helm upgrade.`,
      ),
    );
  }

  for (const entry of values.values()) {
    const setting = entry.setting;
    const read = readSettingValue(setting, entry.value);
    const isSecret = Boolean(setting.secret);
    const shown = isSecret
      ? setting.name
      : `${setting.name}=${entry.value.trim()}`;
    const where = `in the environment of ${listedAll(entry.workloads)}`;
    const helmValue = Array.isArray(setting.helm)
      ? setting.helm[0]
      : setting.helm;
    const inValues = helmValue
      ? `${helmValue} (or ${setting.name} in extraEnv) in your values.yaml`
      : `${setting.name} in extraEnv in your values.yaml`;

    if (read.state === "invalid") {
      const fallback =
        setting.default !== undefined && setting.default !== ""
          ? isSecret
            ? "its default"
            : setting.default
          : "nothing";

      findings.push(
        finding(
          { id: "invalid-environment-config", component: setting.name },
          "warn",
          `${shown} ${where} is not a value OneUptime reads (${read.reason}), so it uses ${fallback} instead.`,
          `Set ${inValues} to ${listed(read.expected)}, then run helm upgrade.`,
        ),
      );
    } else if (read.state === "respelled" && !isSecret) {
      findings.push(
        finding(
          { id: "setting-value-respelled", component: setting.name },
          "note",
          `${shown} ${where} works, as ${read.value}.`,
          `Write it ${read.value} in your values.yaml, as OneUptime spells it.`,
        ),
      );
    }
  }

  return inOrder(findings);
};

const defaultRunCommand = (command, args, options) => {
  return spawnSync(command, args, Object.assign({ encoding: "utf8" }, options));
};

// The directory Docker keeps its data in, ClickHouse's among it; null when Docker does not say.
const dockerRootOf = (runCommand) => {
  const result = runCommand("docker", [
    "info",
    "--format",
    "{{.DockerRootDir}}",
  ]);

  if (!result || result.error || result.status !== 0) {
    return null;
  }

  return String(result.stdout || "").trim() || null;
};

const print = (log, heading, findings) => {
  log(heading);

  for (const entry of findings) {
    log(linesOf(entry).join("\n"));
  }

  log("");
  log(summaryOf(findings));
};

const exitCodeOf = (findings) => {
  return findings.some((entry) => {
    return entry.level === "fix";
  })
    ? 1
    : 0;
};

const checkKubernetes = (argv, given, log) => {
  const runCommand = given.runCommand || defaultRunCommand;
  const namespace = optionOf(argv, "--namespace");
  const context = optionOf(argv, "--context");
  const args = ["get", "deployments,statefulsets", "-l", WORKLOAD_SELECTOR];

  if (namespace) {
    args.push("--namespace", namespace);
  }

  if (context) {
    args.push("--context", context);
  }

  args.push("-o", "json");

  const result = runCommand("kubectl", args);

  if (!result || result.error || result.status !== 0) {
    const said = String(
      (result && (result.stderr || (result.error && result.error.message))) ||
        "",
    )
      .trim()
      .split("\n")[0];

    log(
      `kubectl could not list OneUptime's workloads${said ? ` (${said})` : ""}. Check that kubectl reaches the cluster, and give --namespace and --context as for helm.`,
    );
    return 2;
  }

  let list;

  try {
    list = JSON.parse(String(result.stdout || ""));
  } catch (error) {
    log("kubectl's answer was not the list of workloads it was asked for.");
    return 2;
  }

  const containers = containersOfWorkloads(list);

  if (containers.length === 0) {
    log(
      `No OneUptime workloads in ${namespace ? `the ${namespace} namespace` : "kubectl's namespace"}. Give the namespace OneUptime is installed in with --namespace.`,
    );
    return 2;
  }

  const findings = kubernetesFindings(containers, readSettingRegistry());

  print(
    log,
    `Checking the settings of ${containers.length} OneUptime ${containers.length === 1 ? "container" : "containers"}${namespace ? ` in ${namespace}` : ""}:`,
    findings,
  );

  return exitCodeOf(findings);
};

const checkConfigFile = (argv, given, log) => {
  const cwd = given.cwd || process.cwd();
  const runCommand = given.runCommand || defaultRunCommand;
  const file = optionOf(argv, "--file") || CONFIG_FILE;
  let contents = null;

  if (file === CONFIG_FILE) {
    contents = configContentsOf(
      given,
      log,
      "npm run config -- check",
      `There is no ${CONFIG_FILE} in ${cwd}. Run this in the folder OneUptime is installed in, or give the file with --file.`,
    );
  } else {
    try {
      contents = fs.readFileSync(path.resolve(cwd, file), "utf8");
    } catch (error) {
      log(`${file} could not be read (${error.code || error.message}).`);
    }
  }

  if (contents === null) {
    return 2;
  }

  const settings = readSettings(contents);
  const root = dockerRootOf(runCommand);
  const findings = configCheckFindings(settings, {
    interfaces:
      given.interfaces === undefined
        ? os.networkInterfaces()
        : given.interfaces,
    known: knownSettingNames(cwd, settings),
    disk: root ? diskAt(runCommand, root) : null,
  });

  print(log, `Checking ${file}:`, findings);

  return exitCodeOf(findings);
};

/*
 * npm run config -- get <NAME> and set <NAME> <value> (#12840): one setting
 * of config.env, read as WithConfig.sh reads it, the line that sets it
 * last, or changed as an operator would by hand (EditConfig.js): its
 * comments and order stay. A name no part of OneUptime reads is refused,
 * with the one probably meant.
 */
/*
 * config.env's text, or null once it has said why it could not be read
 * (#13237): whose it is when it is there but this user may not read it, as
 * npm start and npm run doctor say, with `command` for its owner to run;
 * `missing` (that there is none) only when there is none; and the error's
 * code otherwise.
 */
const configContentsOf = (given, log, command, missing) => {
  const cwd = given.cwd || process.cwd();
  const read = readConfigFile(
    path.resolve(cwd, CONFIG_FILE),
    command,
    missing ||
      `There is no ${CONFIG_FILE} in ${cwd}. Run this in the folder OneUptime is installed in.`,
    { fileSystem: given.fileSystem, uid: given.uid, platform: given.platform },
  );

  if (read.said) {
    for (const line of read.said) {
      log(line);
    }

    return null;
  }

  return read.contents;
};

const getConfigSetting = (argv, given, log) => {
  const name = argv[1];
  const contents = name
    ? configContentsOf(given, log, "npm run config -- get")
    : null;

  if (!name) {
    log(USAGE);
    return 2;
  }

  if (contents === null) {
    return 2;
  }

  const settings = readSettings(contents);

  if (!settings.has(name)) {
    log(`${name} is not set in ${CONFIG_FILE}, so OneUptime uses its default.`);
    return 1;
  }

  log(settings.get(name));
  return 0;
};

/*
 * The services npm start recreates for the setting set changed: those whose
 * environment sets it, or whose definition holds its new value, in what
 * `docker compose config` renders with config.env, as the doctor's --fix
 * finds them (DoctorFixes.js). None when Docker Compose cannot say.
 */
const servicesReadingOf = (change, settings, given) => {
  const runCommand = given.runCommand || defaultRunCommand;
  const rendered = runCommand(
    "sh",
    [
      path.join(__dirname, "WithConfig.sh"),
      "docker",
      "compose",
      "config",
      "--format",
      "json",
    ],
    { cwd: given.cwd || process.cwd(), timeout: 60000 },
  );

  if (!rendered || rendered.error || rendered.status !== 0) {
    return [];
  }

  return servicesUsingOf(rendered.stdout, [change], settings);
};

/*
 * When a change set made applies: once OneUptime starts with it. A setting
 * that is only a starting value is changed on a page of the Admin Dashboard
 * instead, once that page is saved, or as soon as the server has started
 * once with it (startingValueOf and isReadOnce in the list, #20666).
 */
const appliesWhenOf = (change, settings, given) => {
  const registry = readSettingRegistry();
  const setting = (registry && registry.byName.get(change.key)) || {};
  const page = setting.startingValueOf;

  if (setting.isReadOnce) {
    return `Only a new server reads it, once: on one that has started before, change it in the Admin Dashboard, at ${page}.`;
  }

  const services = servicesReadingOf(change, settings, given);
  const one = services.length === 1;
  const recreated =
    services.length > 0
      ? `the ${listedAll(services)} ${one ? "service" : "services"}, as ${one ? "it reads" : "they read"} it`
      : "the containers whose settings changed";

  return `It applies once OneUptime starts with it: run npm start, which recreates ${recreated}.${page ? ` Once it is saved in the Admin Dashboard, at ${page}, change it there.` : ""}`;
};

const setConfigSetting = (argv, given, log) => {
  const cwd = given.cwd || process.cwd();
  const name = argv[1];
  const value = argv[2];

  if (!name || value === undefined || argv.length > 3) {
    log(USAGE);
    return 2;
  }

  const contents = configContentsOf(given, log, "npm run config -- set");

  if (contents === null) {
    return 2;
  }

  const settings = readSettings(contents);
  const known = knownSettingNames(cwd, settings);

  if (known && !known.has(name)) {
    const meant = closestName(name, known);

    log(
      `No part of OneUptime reads a setting named ${name}${meant ? `: you probably mean ${meant}` : ""}, so ${CONFIG_FILE} is unchanged. Every setting: ${REFERENCE_URL}`,
    );
    return 2;
  }

  if (/[\r\n]/.test(value)) {
    log(
      `A value of ${CONFIG_FILE} is one line, so ${name} is unchanged: give it without a line break.`,
    );
    return 2;
  }

  if (settings.get(name) === value) {
    log(`${name} is ${value} in ${CONFIG_FILE} already.`);
    return 0;
  }

  const changed = setSetting(contents, name, value);

  // Whole or not at all: a full disk leaves config.env as it was (#13029).
  try {
    writeFileAtomically(path.resolve(cwd, CONFIG_FILE), changed);
  } catch (error) {
    log(
      `${CONFIG_FILE} could not be changed, so ${name} is as it was: ${notWrittenReasonOf(error)}. ${notWrittenFixOf(error, "npm run config -- set")}`,
    );
    return 1;
  }

  log(
    `${name}=${value} in ${CONFIG_FILE}. ${appliesWhenOf({ key: name, value: value }, readSettings(changed), given)}`,
  );
  return 0;
};

const run = (argvGiven, givenOptions) => {
  const argv = argvGiven || process.argv.slice(2);
  const given = givenOptions || {};
  // The commands it names are ./oneuptime's when ./oneuptime runs it (#12840).
  const log = operatorLogOf(
    given.log ||
      ((text) => {
        console.log(text);
      }),
    given.env || process.env,
  );

  if (argv[0] === "get") {
    return getConfigSetting(argv, given, log);
  }

  if (argv[0] === "set") {
    return setConfigSetting(argv, given, log);
  }

  if (argv[0] !== "check") {
    log(USAGE);
    return argv.length === 0 || argv[0] === "--help" ? 0 : 2;
  }

  return argv.indexOf("--kubernetes") !== -1
    ? checkKubernetes(argv, given, log)
    : checkConfigFile(argv, given, log);
};

/*
 * Run as a script (`node ./Scripts/Install/Config.js check` from the
 * repository root) by npm run config. Requiring it, as the tests do, only
 * exports the functions.
 */
if (require.main === module) {
  process.exitCode = run();
}

module.exports = {
  REFERENCE_URL,
  WORKLOAD_SELECTOR,
  configCheckFindings,
  containersOfWorkloads,
  kubernetesFindings,
  run,
};
