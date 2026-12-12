"use strict";

/**
 * npm run config -- check (Scripts/Install/Config.js, #12879): what
 * OneUptime makes of each setting it is given, said without starting
 * anything, each with the line to write instead. On Docker Compose it reads
 * config.env; with --kubernetes, the environment the Helm chart gave each
 * of OneUptime's containers, read with kubectl.
 *
 * The config.env of the issue is checked by running the script as npm
 * does, with no docker on its PATH; the rest with stubs. Nothing here
 * reaches Docker, a cluster or the network.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  WORKLOAD_SELECTOR,
  configCheckFindings,
  containersOfWorkloads,
  kubernetesFindings,
  run,
} = require("../../Scripts/Install/Config");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const { readSettingRegistry } = require("../../Scripts/Install/SettingValues");
const {
  composeFilesIn,
  knownSettingNames,
} = require("../../Scripts/Install/ConfigSettings");
const { USERS, othersConfig } = require("./Utils/ConfigFileSystems");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const CONFIG_SCRIPT = path.join(REPO_ROOT, "Scripts", "Install", "Config.js");
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);

/*
 * config.env as a self-hoster has it after npm start: each placeholder
 * given its own value, HOST a domain, and the custom domains' CNAME target
 * that domain.
 */
const startedConfig = (changes) => {
  let text = TEMPLATE.replace(
    /please-change-this-to-random-value/g,
    "3f9c0a7d1e5b8c2f4a6d9e0b",
  )
    .replace(/^HOST=.*$/m, "HOST=oneuptime.acme.org")
    .replace(
      /^STATUS_PAGE_CNAME_RECORD=.*$/m,
      "STATUS_PAGE_CNAME_RECORD=oneuptime.acme.org",
    )
    .replace(
      /^DASHBOARD_CNAME_RECORD=.*$/m,
      "DASHBOARD_CNAME_RECORD=oneuptime.acme.org",
    );

  for (const name of Object.keys(changes)) {
    const line = new RegExp(`^${name}=.*$`, "m");

    text = line.test(text)
      ? text.replace(line, `${name}=${changes[name]}`)
      : `${text}\n${name}=${changes[name]}\n`;
  }

  return text;
};

// The lines of the output that are findings: each starts with its mark.
const findingLinesOf = (output) => {
  return output.split("\n").filter((line) => {
    return /^ {2}[✗!•] /.test(line);
  });
};

describe("npm run config -- check on Docker Compose", () => {
  let folder;

  beforeAll(() => {
    folder = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-config-check-"));
  });

  afterAll(() => {
    fs.rmSync(folder, { recursive: true, force: true });
  });

  test("PORT=4000, DISABLE_INSTANCE_CHECK_IN=yes and LOG_LEVEL=debug: three findings with the right spellings, and exit 0", () => {
    const file = path.join(folder, "three.env");

    fs.writeFileSync(
      file,
      startedConfig({
        PORT: "4000",
        DISABLE_INSTANCE_CHECK_IN: "yes",
        LOG_LEVEL: "debug",
      }),
    );

    // No docker on its PATH: the disk ClickHouse keeps its data on is not known, and not said.
    const result = spawnSync(
      process.execPath,
      [CONFIG_SCRIPT, "check", "--file", file],
      {
        cwd: REPO_ROOT,
        encoding: "utf8",
        env: { PATH: path.dirname(process.execPath) },
      },
    );

    expect(result.stderr).toBe("");
    expect(findingLinesOf(result.stdout)).toEqual([
      "  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?",
      "  ! DISABLE_INSTANCE_CHECK_IN=yes in config.env is not a value OneUptime reads (expected true or false), so it uses false instead.",
      "  • LOG_LEVEL=debug in config.env works, as DEBUG.",
    ]);
    expect(result.stdout).toContain(
      "Fix: Rename PORT to ONEUPTIME_HTTP_PORT in config.env, then run npm start.",
    );
    expect(result.stdout).toContain(
      "Fix: Write DISABLE_INSTANCE_CHECK_IN=true or DISABLE_INSTANCE_CHECK_IN=false in config.env, then run npm start.",
    );
    expect(result.stdout).toContain(
      "Fix: Write it LOG_LEVEL=DEBUG, as OneUptime spells it.",
    );
    expect(result.stdout).toContain("Nothing to fix. 2 things worth a look.");
    expect(result.status).toBe(0);
  });

  // The id npm run doctor -- --json names each by (DoctorFinding.js, #12821), and the setting it is about.
  test("each of the three has its id: the server's own for a value it cannot read", () => {
    const settings = readSettings(
      startedConfig({
        PORT: "4000",
        DISABLE_INSTANCE_CHECK_IN: "yes",
        LOG_LEVEL: "debug",
      }),
    );

    expect(
      configCheckFindings(settings, {
        known: knownSettingNames(REPO_ROOT, settings),
      }).map((entry) => {
        return [entry.id, entry.component];
      }),
    ).toEqual([
      ["setting-unknown", "PORT"],
      ["invalid-environment-config", "DISABLE_INSTANCE_CHECK_IN"],
      ["setting-value-respelled", "LOG_LEVEL"],
    ]);
  });

  /*
   * Every checkout holds docker-compose.rust.yml, the Rust preview's own
   * stack, whose ${PORT} is the port it publishes. Counted, it made PORT in
   * config.env look like a setting OneUptime reads (#2195). It counts only
   * when COMPOSE_FILE names it, as for an install that runs it.
   */
  test("the Rust preview's compose file names no install's setting, unless COMPOSE_FILE names it", () => {
    const checkout = fs.mkdtempSync(path.join(folder, "checkout-"));

    for (const name of [
      "docker-compose.yml",
      "docker-compose.override.yml",
      "docker-compose.rust.yml",
    ]) {
      fs.writeFileSync(path.join(checkout, name), "services: {}\n");
    }

    const namesOf = (settings) => {
      return composeFilesIn(checkout, settings).map((file) => {
        return path.basename(file);
      });
    };

    expect(namesOf(new Map())).toEqual([
      "docker-compose.override.yml",
      "docker-compose.yml",
    ]);
    expect(
      namesOf(
        new Map([
          ["COMPOSE_FILE", "docker-compose.yml:docker-compose.rust.yml"],
        ]),
      ),
    ).toEqual([
      "docker-compose.override.yml",
      "docker-compose.yml",
      "docker-compose.rust.yml",
    ]);
    expect(knownSettingNames(REPO_ROOT, new Map()).has("PORT")).toBe(false);
  });

  /*
   * #13036: a switch for one run of a command is read from the shell that
   * command runs in, never from config.env, where it did nothing and
   * nothing said so. npm start and npm run doctor say the same
   * (settingNameFindings, ConfigSettings.js).
   */
  test("a switch for one run of a command in config.env is said, with the command to give it to; an empty one, and ONEUPTIME_SKIP_PREFLIGHT, which npm start reads there, are not (#13036)", () => {
    const file = path.join(folder, "one-run.env");
    const changes = {
      ONEUPTIME_UPDATE_TO: "18.3.0",
      ONEUPTIME_UPDATE_BUNDLE: "/srv/air gap/oneuptime-18.3.0",
      ONEUPTIME_UPGRADE_ACCEPT_FINDINGS: "true",
      ONEUPTIME_SKIP_BACKUP: "",
      ONEUPTIME_SKIP_PREFLIGHT: "true",
    };

    fs.writeFileSync(file, startedConfig(changes));

    const result = spawnSync(
      process.execPath,
      [CONFIG_SCRIPT, "check", "--file", file],
      {
        cwd: REPO_ROOT,
        encoding: "utf8",
        env: { PATH: path.dirname(process.execPath) },
      },
    );

    expect(result.stderr).toBe("");
    expect(findingLinesOf(result.stdout)).toEqual([
      "  ! ONEUPTIME_UPDATE_TO in config.env does nothing: npm run update reads it only from the shell it runs in, for that one run, as in ONEUPTIME_UPDATE_TO=18.3.0 npm run update.",
      "  ! ONEUPTIME_UPDATE_BUNDLE in config.env does nothing: npm run update reads it only from the shell it runs in, for that one run, as in ONEUPTIME_UPDATE_BUNDLE='/srv/air gap/oneuptime-18.3.0' npm run update.",
      "  ! ONEUPTIME_UPGRADE_ACCEPT_FINDINGS in config.env does nothing: npm run upgrade reads it only from the shell it runs in, for that one run, as in ONEUPTIME_UPGRADE_ACCEPT_FINDINGS=true npm run upgrade.",
    ]);
    expect(result.stdout).toContain(
      "Fix: Delete ONEUPTIME_UPDATE_TO from config.env, and give it to the run that needs it: ONEUPTIME_UPDATE_TO=18.3.0 npm run update.",
    );
    expect(result.status).toBe(0);

    const settings = readSettings(startedConfig(changes));

    expect(
      configCheckFindings(settings, {
        known: knownSettingNames(REPO_ROOT, settings),
      }).map((entry) => {
        return [entry.id, entry.component];
      }),
    ).toEqual([
      ["setting-for-one-run", "ONEUPTIME_UPDATE_TO"],
      ["setting-for-one-run", "ONEUPTIME_UPDATE_BUNDLE"],
      ["setting-for-one-run", "ONEUPTIME_UPGRADE_ACCEPT_FINDINGS"],
    ]);
  });

  test("each switch for one run the list names is one a script reads from the shell alone, and its command is an npm script (#13036)", () => {
    const registry = readSettingRegistry();
    const oneRun = registry.settings.filter((setting) => {
      return setting.forOneRunOf;
    });
    const scripts = JSON.parse(
      fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
    ).scripts;

    expect(
      oneRun
        .map((setting) => {
          return setting.name;
        })
        .sort(),
    ).toEqual([
      "ONEUPTIME_ALLOW_MAJOR_SKIP",
      "ONEUPTIME_RUN_BACKUP",
      "ONEUPTIME_SETUP_WAIT_SECONDS",
      "ONEUPTIME_SKIP_BACKUP",
      "ONEUPTIME_UPDATE_BUNDLE",
      "ONEUPTIME_UPDATE_TO",
      "ONEUPTIME_UPGRADE_ACCEPT_FINDINGS",
    ]);

    for (const setting of oneRun) {
      const script = setting.forOneRunOf.replace(/^npm run /, "");

      expect({ name: setting.name, script, exists: script in scripts }).toEqual(
        { name: setting.name, script, exists: true },
      );
      // ONEUPTIME_SKIP_PREFLIGHT is read from config.env too, so it is no switch for one run.
      expect(setting.readBy).toContain("scripts");
    }

    expect(registry.byName.get("ONEUPTIME_SKIP_PREFLIGHT").forOneRunOf).toBe(
      undefined,
    );
  });

  test("config.env as npm start leaves it says nothing", () => {
    const file = path.join(folder, "started.env");
    const said = [];

    fs.writeFileSync(file, startedConfig({}));

    expect(
      run(["check", "--file", file], {
        cwd: REPO_ROOT,
        interfaces: {},
        runCommand: () => {
          return { status: 1, stdout: "", stderr: "" };
        },
        log: (text) => {
          said.push(text);
        },
      }),
    ).toBe(0);
    expect(findingLinesOf(said.join("\n"))).toEqual([]);
    expect(said[said.length - 1]).toBe("Everything looks right.");
  });

  test("a secret still at the template's placeholder must be fixed: exit 1", () => {
    const file = path.join(folder, "template.env");
    const said = [];

    fs.writeFileSync(
      file,
      TEMPLATE.replace(/^HOST=.*$/m, "HOST=oneuptime.acme.org"),
    );

    expect(
      run(["check", "--file", file], {
        cwd: REPO_ROOT,
        interfaces: {},
        runCommand: () => {
          return { status: 1 };
        },
        log: (text) => {
          said.push(text);
        },
      }),
    ).toBe(1);
    expect(said.join("\n")).toContain(
      "still the placeholder config.example.env ships",
    );
  });

  test("no config.env: says where it looked, and exit 2", () => {
    const said = [];

    expect(
      run(["check"], {
        cwd: folder,
        log: (text) => {
          said.push(text);
        },
      }),
    ).toBe(2);
    expect(said.join("\n")).toContain(`There is no config.env in ${folder}`);
  });

  /*
   * A config.env that is there is never called missing (#13237): one this
   * user may not read is said to be whose, with what to run, as npm start
   * and npm run doctor say it; any other error is named.
   */
  describe("a config.env that is there but cannot be read (#13237)", () => {
    let own;

    beforeEach(() => {
      own = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-config-check-"));
    });

    afterEach(() => {
      fs.rmSync(own, { recursive: true, force: true });
    });

    const check = (options) => {
      const said = [];
      const code = run(
        ["check"],
        Object.assign(
          {
            cwd: own,
            log: (text) => {
              said.push(text);
            },
          },
          options,
        ),
      );

      return { code: code, said: said };
    };

    test("another user's, private to them: says whose it is and what to run, not that there is none, and exit 2", () => {
      fs.writeFileSync(path.join(own, "config.env"), startedConfig({}));

      expect(check({ fileSystem: othersConfig(own), uid: USERS.bob })).toEqual({
        code: 2,
        said: [
          "config.env is here, but bob cannot read it: it belongs to alice, with mode 600. It holds OneUptime's passwords and keys, so only its owner reads it.",
          "    Run npm run config -- check as alice, or make config.env yours: sudo chown bob config.env",
        ],
      });
    });

    test("a folder by its name: names the error, and exit 2", () => {
      fs.mkdirSync(path.join(own, "config.env"));

      expect(check({})).toEqual({
        code: 2,
        said: ["config.env could not be read (EISDIR)."],
      });
    });
  });

  test("anything but check shows how to run it", () => {
    const said = [];

    expect(
      run(["chek"], {
        log: (text) => {
          said.push(text);
        },
      }),
    ).toBe(2);
    expect(said.join("\n")).toContain("npm run config -- check");
  });
});

describe("the session replay budget against ClickHouse's disk", () => {
  const SMALL_DISK = {
    freeBytes: 800 * 1000 * 1000,
    totalBytes: 30 * 1000 * 1000 * 1000,
    mountPoint: "/var/lib/docker",
  };

  test("a day of one project's recordings that could fill the disk is said", () => {
    const findings = configCheckFindings(readSettings(startedConfig({})), {
      disk: SMALL_DISK,
      known: null,
    });

    expect(
      findings.filter((entry) => {
        return entry.message.indexOf("SESSION_REPLAY_MAX_BYTES") === 0;
      }),
    ).toEqual([
      {
        // Its id, as npm run doctor -- --json names it (#12821).
        id: "session-replay-budget-exceeds-disk",
        level: "warn",
        message:
          "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY lets one project's session recordings take 1.1 GB a day, and the disk ClickHouse keeps them on (/var/lib/docker) has 800 MB free: one day of them could fill it, and stop the databases on it.",
        fix: "Set SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY in config.env to a small part of the disk's free space, in bytes, then run npm start.",
        details: [],
      },
    ]);
  });

  test("not when recordings are off, when ClickHouse is another server's, or when the disk is not known", () => {
    const budgetFindings = (changes, disk) => {
      return configCheckFindings(readSettings(startedConfig(changes)), {
        disk: disk,
        known: null,
      }).filter((entry) => {
        return entry.message.indexOf("SESSION_REPLAY_MAX_BYTES") === 0;
      });
    };

    expect(
      budgetFindings({ SESSION_REPLAY_INGEST_ENABLED: "false" }, SMALL_DISK),
    ).toEqual([]);
    expect(
      budgetFindings({ CLICKHOUSE_HOST: "clickhouse.internal" }, SMALL_DISK),
    ).toEqual([]);
    expect(budgetFindings({}, null)).toEqual([]);
    expect(
      budgetFindings(
        { SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY: "104857600" },
        SMALL_DISK,
      ),
    ).toEqual([]);
  });
});

describe("npm run config -- check --kubernetes", () => {
  const workloads = {
    items: [
      {
        metadata: { name: "oneuptime-app" },
        spec: {
          template: {
            spec: {
              containers: [
                {
                  image: "oneuptime/app:18.4.0",
                  env: [
                    { name: "LOG_LEVEL", value: "debug" },
                    { name: "DISABLE_INSTANCE_CHECK_IN", value: "yes" },
                    { name: "PROVISON_SSL", value: "true" },
                    { name: "DATABASE_PASSWORD", value: "hunter2-not-shown" },
                    {
                      name: "ONEUPTIME_SECRET",
                      valueFrom: {
                        secretKeyRef: {
                          name: "oneuptime",
                          key: "oneuptime-secret",
                        },
                      },
                    },
                  ],
                },
              ],
            },
          },
        },
      },
      {
        metadata: { name: "oneuptime-worker" },
        spec: {
          template: {
            spec: {
              containers: [
                {
                  image: "docker.io/oneuptime/app:18.4.0",
                  env: [{ name: "LOG_LEVEL", value: "debug" }],
                },
              ],
            },
          },
        },
      },
      {
        metadata: { name: "oneuptime-postgresql" },
        spec: {
          template: {
            spec: {
              containers: [
                {
                  image: "postgres:17",
                  env: [{ name: "POSTGRES_PASSWORD", value: "x" }],
                },
              ],
            },
          },
        },
      },
    ],
  };

  test("reads OneUptime's containers only, and a value from a Secret as none", () => {
    const containers = containersOfWorkloads(workloads);

    expect(
      containers.map((container) => {
        return container.workload;
      }),
    ).toEqual(["oneuptime-app", "oneuptime-worker"]);
    expect(containers[0].env[4]).toEqual({
      name: "ONEUPTIME_SECRET",
      value: null,
    });
  });

  test("an extraEnv name OneUptime does not read, a value it cannot read and one it spells another way", () => {
    const findings = kubernetesFindings(
      containersOfWorkloads(workloads),
      readSettingRegistry(),
    );

    expect(
      findings.map((entry) => {
        return [entry.level, entry.message, entry.fix];
      }),
    ).toEqual([
      [
        "warn",
        "PROVISON_SSL in the environment of oneuptime-app is not a setting OneUptime reads, so it does nothing. Did you mean PROVISION_SSL?",
        "Rename PROVISON_SSL to PROVISION_SSL in extraEnv in your values.yaml, then run helm upgrade.",
      ],
      [
        "warn",
        "DISABLE_INSTANCE_CHECK_IN=yes in the environment of oneuptime-app is not a value OneUptime reads (expected true or false), so it uses false instead.",
        "Set instanceCheckIn.disabled (or DISABLE_INSTANCE_CHECK_IN in extraEnv) in your values.yaml to true or false, then run helm upgrade.",
      ],
      [
        "note",
        "LOG_LEVEL=debug in the environment of oneuptime-app and oneuptime-worker works, as DEBUG.",
        "Write it DEBUG in your values.yaml, as OneUptime spells it.",
      ],
    ]);
    // Each with its id and the setting it is about, as on Docker Compose (#12821).
    expect(
      findings.map((entry) => {
        return [entry.id, entry.component];
      }),
    ).toEqual([
      ["setting-unknown", "PROVISON_SSL"],
      ["invalid-environment-config", "DISABLE_INSTANCE_CHECK_IN"],
      ["setting-value-respelled", "LOG_LEVEL"],
    ]);
    expect(JSON.stringify(findings)).not.toContain("hunter2");
  });

  test("asks kubectl for OneUptime's workloads in the namespace and context given", () => {
    const calls = [];
    const said = [];
    const code = run(
      ["check", "--kubernetes", "--namespace", "oneuptime", "--context=prod"],
      {
        runCommand: (command, args) => {
          calls.push([command].concat(args).join(" "));
          return { status: 0, stdout: JSON.stringify(workloads), stderr: "" };
        },
        log: (text) => {
          said.push(text);
        },
      },
    );

    expect(calls).toEqual([
      `kubectl get deployments,statefulsets -l ${WORKLOAD_SELECTOR} --namespace oneuptime --context prod -o json`,
    ]);
    expect(said[0]).toBe(
      "Checking the settings of 2 OneUptime containers in oneuptime:",
    );
    expect(said[said.length - 1]).toBe(
      "Nothing to fix. 2 things worth a look.",
    );
    expect(code).toBe(0);
  });

  test("kubectl that cannot reach the cluster, or no OneUptime there: exit 2", () => {
    const said = [];
    const log = (text) => {
      said.push(text);
    };

    expect(
      run(["check", "--kubernetes"], {
        runCommand: () => {
          return {
            status: 1,
            stdout: "",
            stderr: "The connection was refused\n",
          };
        },
        log: log,
      }),
    ).toBe(2);
    expect(said.join("\n")).toContain(
      "kubectl could not list OneUptime's workloads (The connection was refused).",
    );
    expect(
      run(["check", "--kubernetes", "--namespace", "elsewhere"], {
        runCommand: () => {
          return { status: 0, stdout: JSON.stringify({ items: [] }) };
        },
        log: log,
      }),
    ).toBe(2);
    expect(said.join("\n")).toContain(
      "No OneUptime workloads in the elsewhere namespace.",
    );
  });
});
