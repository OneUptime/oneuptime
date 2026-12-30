/*
 * npm run upgrade (Scripts/Install/Upgrade.js, #12894): one command that
 * checks before anything changes and names what stops it, backs up, applies
 * the new release's migrations while the release that runs still serves,
 * starts the new release, and checks it again.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  UPGRADE_COMMAND,
  MIGRATE_COMMAND,
  PULL_COMMAND,
  parseUpgradeFlags,
  startStepsOf,
  doctorFindingsOf,
  run,
} = require("../../Scripts/Install/Upgrade");
const Update = require("../../Scripts/Install/Update");
const {
  LEDGER_PATH,
  formatLedger,
} = require("../../Scripts/Install/BreakingChanges");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);

const DOCTOR = ["./Scripts/Install/Doctor.js", "--json"];

// What npm run doctor -- --json prints, with these findings.
const doctorReport = (findings) => {
  return {
    status: 0,
    stdout: JSON.stringify({
      schemaVersion: 1,
      tool: "npm-run-doctor",
      findings: findings.map((found) => {
        return Object.assign(
          { source: "server", component: null, fix: null, details: null },
          found,
        );
      }),
      exitCode: 0,
    }),
  };
};

const EMAIL = {
  id: "setup-email",
  level: "warn",
  title: "Email is not set up.",
};
const VALKEY = {
  id: "valkey-memory",
  level: "fix",
  title: "Valkey is short of memory.",
};
const PROBE = {
  id: "global-probe-behind",
  level: "fix",
  title: "A global probe is behind.",
};

/*
 * npm run upgrade with every effect stubbed: Update.js's run calls
 * beforeChanges with `facts` and goes on as it says; the doctor answers
 * `before`, then `after`; a command fails when `fails` names it.
 */
async function upgrade(given) {
  const options = given || {};
  const lines = [];
  const commands = [];
  // Each command on the terminal, with the environment it ran in.
  const ran = [];
  const updates = [];
  let doctorRuns = 0;
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-upgrade-"),
  );

  fs.writeFileSync(
    path.join(directory, "package.json"),
    JSON.stringify({ scripts: { start: ROOT_PACKAGE.scripts.start } }),
  );

  const fails = options.fails || [];
  const commandOf = (command, args) => {
    return [command].concat(args).join(" ");
  };
  let clock = 0;

  try {
    const code = await run({
      cwd: directory,
      env: options.env || {},
      argv: options.argv || [],
      log: (line) => {
        lines.push(line);
      },
      now: () => {
        clock += 60 * 1000;
        return clock;
      },
      runUpdate: async (updateOptions) => {
        updates.push(updateOptions);

        const goesOn = await updateOptions.beforeChanges(
          Object.assign(
            {
              from: "18.3.0",
              runs: true,
              targetVersion: "18.4.0",
              pendingMigrations: () => {
                return options.pending === undefined ? 3 : options.pending;
              },
            },
            options.facts || {},
          ),
        );

        return goesOn && !options.updateFails ? 0 : 1;
      },
      readCommand: (command, args) => {
        commands.push(commandOf(command, args));

        if (args.join(" ") === DOCTOR.join(" ")) {
          doctorRuns++;
          const findings =
            doctorRuns === 1 ? options.before || [] : options.after || [];

          return findings === "broken"
            ? { status: 2, stdout: "not json" }
            : doctorReport(findings);
        }

        return { status: 0, stdout: "" };
      },
      runCommand: (command, args, inFolder) => {
        const text = commandOf(command, args);

        commands.push(text);
        ran.push({ text: text, env: (inFolder && inFolder.env) || {} });

        return {
          status: fails.some((part) => {
            return text.includes(part);
          })
            ? 1
            : 0,
        };
      },
    });

    return {
      code: code,
      text: lines.join("\n"),
      commands: commands,
      ran: ran,
      updates: updates,
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

const indexOfCommand = (commands, part) => {
  return commands.findIndex((command) => {
    return command.includes(part);
  });
};

describe("npm run upgrade's script", () => {
  test("is Upgrade.js alone, so its arguments reach it", () => {
    expect(ROOT_PACKAGE.scripts.upgrade).toBe(
      "node ./Scripts/Install/Upgrade.js",
    );
  });

  test("leaves npm run update, npm start and npm run rollback as they were", () => {
    /*
     * Update.js pulls, as this does, and says where things stand when it
     * cannot (#13109); with a release bundle, its images are loaded
     * instead of pulled (#12978).
     */
    expect(ROOT_PACKAGE.scripts.update).toBe(
      "node ./Scripts/Install/Update.js && npm run start && node ./Scripts/Install/OldImages.js --after-update",
    );
    expect(ROOT_PACKAGE.scripts.start).toContain("docker compose up");
  });

  test("splits npm start where the containers start: its checks before, the start and its own checks after", () => {
    const steps = startStepsOf(REPO_ROOT, fs);

    expect(steps.before).toEqual([
      "node ./Scripts/Install/Preflight.js",
      "node ./Scripts/Install/GenerateDatabasePassword.js",
      "node ./Scripts/Install/ReplacePlaceholderSecrets.js",
      "node ./Scripts/Install/FollowIngressPort.js",
      "node ./Scripts/Install/PointCnameRecordsAtHost.js",
      // A Valkey config.env names and nothing starts (#17210).
      "node ./Scripts/Install/MissingValkey.js",
      // Before anything is stopped: the pooler this release cannot use (#17259).
      "node ./Scripts/Install/CheckConnectionPooler.js",
      // Waits for the jobs of a release written in Node.js (#16933).
      "node ./Scripts/Install/WaitForNodeQueues.js",
      // Stops the containers of services config.env turns off (#13069).
      "node ./Scripts/Install/StopTurnedOffServices.js",
      "node ./Scripts/Install/CheckIngressPorts.js",
    ]);
    expect(steps.from[0]).toContain("docker compose up --remove-orphans -d");
    expect(steps.from).toContain(
      "node ./Scripts/Install/Doctor.js --after-start",
    );
    expect(steps.before.concat(steps.from).join(" && ")).toBe(
      ROOT_PACKAGE.scripts.start,
    );
  });

  test("applies the migrations with a one-off container of the new app image, beside what runs", () => {
    expect(MIGRATE_COMMAND).toEqual([
      "./Scripts/Install/WithConfig.sh",
      "docker",
      "compose",
      "run",
      "--rm",
      "--no-deps",
      "-T",
      "-e",
      "ONEUPTIME_ALLOW_MAJOR_SKIP",
      "app",
      "migrate",
    ]);
    expect(PULL_COMMAND.slice(1)).toEqual(["docker", "compose", "pull"]);
  });

  test("takes --accept-findings or ONEUPTIME_UPGRADE_ACCEPT_FINDINGS", () => {
    expect(parseUpgradeFlags([], {}).acceptFindings).toBe(false);
    expect(parseUpgradeFlags(["--accept-findings"], {}).acceptFindings).toBe(
      true,
    );
    expect(
      parseUpgradeFlags([], { ONEUPTIME_UPGRADE_ACCEPT_FINDINGS: "true" })
        .acceptFindings,
    ).toBe(true);
  });
});

describe("before anything changes", () => {
  test("refuses to start when npm run doctor finds something to fix, and names it", async () => {
    const result = await upgrade({ before: [EMAIL, VALKEY] });

    expect(result.code).toBe(1);
    expect(result.text).toContain(
      "✗ npm run upgrade did not start: npm run doctor finds 1 thing to fix first: Valkey is short of memory. Nothing was changed.",
    );
    expect(result.text).toContain(
      "ONEUPTIME_UPGRADE_ACCEPT_FINDINGS=true npm run upgrade",
    );
    expect(indexOfCommand(result.commands, "docker compose pull")).toBe(-1);
    expect(indexOfCommand(result.commands, "app migrate")).toBe(-1);
  });

  test("goes on with the findings accepted, and says so", async () => {
    const result = await upgrade({
      before: [VALKEY],
      env: { ONEUPTIME_UPGRADE_ACCEPT_FINDINGS: "true" },
    });

    expect(result.code).toBe(0);
    expect(result.text).toContain(
      "npm run doctor finds 1 thing to fix, accepted for this upgrade: Valkey is short of memory.",
    );
  });

  test("names how many migrations the new release applies", async () => {
    const result = await upgrade({ pending: 3 });

    expect(result.text).toContain(
      "18.4.0 has 3 schema migrations to apply, before it starts, while 18.3.0 still serves.",
    );
  });

  test("does nothing when the newest release already runs", async () => {
    const result = await upgrade({
      facts: { from: "18.4.0", targetVersion: "18.4.0" },
    });

    expect(result.code).toBe(0);
    expect(result.text).toContain(
      "OneUptime 18.4.0 runs here already, the newest release this checkout follows: there is nothing to upgrade.",
    );
    expect(result.commands).toEqual([]);
  });

  test("stops where Update.js stops - a guard, the backup, the checkout - with nothing pulled", async () => {
    const result = await upgrade({ updateFails: true });

    expect(result.code).toBe(1);
    expect(indexOfCommand(result.commands, "docker compose pull")).toBe(-1);
  });

  test("backs up unless ONEUPTIME_SKIP_BACKUP says not to", async () => {
    const backingUp = await upgrade({});
    const skipping = await upgrade({ env: { ONEUPTIME_SKIP_BACKUP: "true" } });

    expect(backingUp.updates[0].env.ONEUPTIME_RUN_BACKUP).toBe("true");
    expect(skipping.updates[0].env.ONEUPTIME_RUN_BACKUP).toBeUndefined();
    expect(backingUp.updates[0].heading).toBe(false);
  });

  // What Update.js says to run again names npm run upgrade (#13098, #13038).
  test("hands Update.js its command, npm run upgrade", async () => {
    const result = await upgrade({});

    expect(UPGRADE_COMMAND).toBe("npm run upgrade");
    expect(result.updates[0].command).toBe(UPGRADE_COMMAND);
  });

  /*
   * Update.js's breaking-changes question (#12885), with Update.js itself
   * running and git and the release that runs stood in for: "n" stops the
   * upgrade before anything changes, and says to run npm run upgrade again.
   * npm run update, which it said before, skips the upgrade's own steps:
   * OneUptime Health checked first, the migrations while the old release
   * serves, the comparison afterwards (#13098).
   */
  test("n at the breaking-changes question stops the upgrade, and names npm run upgrade to run again", async () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-upgrade-breaking-"),
    );
    const head = "a".repeat(40);
    const latest = "b".repeat(40);
    const ledger = formatLedger({
      through: "18.4.0",
      releases: [
        {
          version: "18.4.0",
          breakingChanges: [
            "Retention: Notification logs are deleted after 30 days (48cce9c)",
          ],
        },
      ],
    });
    // A checkout on the release branch, behind its upstream at 18.4.0, which ships `ledger`.
    const rules = [
      ["symbolic-ref", "release\n"],
      ["rev-parse --abbrev-ref", "origin/release\n"],
      ["rev-parse HEAD", `${head}\n`],
      ["rev-parse @{u}", `${latest}\n`],
      [`merge-base --is-ancestor ${latest} HEAD`, null],
      [`merge-base --is-ancestor HEAD ${latest}`, ""],
      [`show ${latest}:package.json`, JSON.stringify({ version: "18.4.0" })],
      [`show ${latest}:${LEDGER_PATH}`, ledger],
    ];
    const gitCalls = [];
    const lines = [];
    const asked = [];
    const commands = [];

    fs.writeFileSync(
      path.join(directory, "package.json"),
      JSON.stringify({
        version: "18.0.0",
        scripts: { start: ROOT_PACKAGE.scripts.start },
      }),
    );
    fs.writeFileSync(
      path.join(directory, "config.env"),
      "HOST=oneuptime.example.com\n",
    );

    try {
      const code = await run({
        cwd: directory,
        env: {},
        argv: [],
        log: (line) => {
          lines.push(line);
        },
        now: () => {
          return 0;
        },
        runUpdate: (updateOptions) => {
          return Update.run(
            Object.assign({}, updateOptions, {
              runGit: (args) => {
                const command = args.join(" ");
                const rule = rules.find(([prefix]) => {
                  return command === prefix || command.startsWith(`${prefix} `);
                });

                gitCalls.push(command);

                if (rule && rule[1] === null) {
                  return { status: 1, stdout: "" };
                }

                return { status: 0, stdout: rule ? rule[1] : "" };
              },
              getRunningVersion: () => {
                return "18.0.0";
              },
              checkBeforeUpdate: () => {
                return true;
              },
              isInteractive: true,
              prompt: (question) => {
                asked.push(question);
                return "n";
              },
              runBackup: () => {
                throw new Error("Nothing is backed up");
              },
            }),
          );
        },
        readCommand: (command, args) => {
          commands.push([command].concat(args).join(" "));
          return { status: 0, stdout: "" };
        },
        runCommand: (command, args) => {
          commands.push([command].concat(args).join(" "));
          return { status: 0 };
        },
      });

      expect(code).toBe(1);
      expect(asked).toEqual(["Go on with the upgrade? [Y/n]: "]);
      expect(lines.slice(-1)).toEqual([
        "  ✗ Upgrade stopped before anything was backed up, pulled or restarted, and the checkout is where it was. Once the breaking changes are taken care of, run npm run upgrade again.",
      ]);
      expect(lines.join("\n")).not.toContain("npm run update");
      // Nothing asked of the doctor, pulled, migrated or moved.
      expect(commands).toEqual([]);
      expect(
        gitCalls.filter((call) => {
          return /^(merge|checkout|reset) /.test(call);
        }),
      ).toEqual([]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});

describe("the upgrade, in order", () => {
  test("pulls, runs npm start's checks, migrates while the old release serves, then starts the new one", async () => {
    const result = await upgrade({ before: [EMAIL], after: [EMAIL] });

    expect(result.code).toBe(0);

    const pull = indexOfCommand(result.commands, "docker compose pull");
    const preflight = indexOfCommand(result.commands, "Preflight.js");
    const migrate = indexOfCommand(result.commands, "app migrate");
    const up = indexOfCommand(result.commands, "docker compose up");
    const doctorAfterStart = indexOfCommand(
      result.commands,
      "Doctor.js --after-start",
    );
    const oldImages = indexOfCommand(
      result.commands,
      "OldImages.js --after-update",
    );

    expect(pull).toBeGreaterThan(0);
    expect(preflight).toBeGreaterThan(pull);
    expect(migrate).toBeGreaterThan(preflight);
    expect(up).toBeGreaterThan(migrate);
    expect(doctorAfterStart).toBeGreaterThan(up);
    expect(oldImages).toBeGreaterThan(doctorAfterStart);
    expect(result.text).toContain(
      "4. Applying 18.4.0's migrations, while 18.3.0 still serves:",
    );
    expect(result.text).toContain(
      "npm run doctor finds what it found before the upgrade.",
    );
    expect(result.text).toContain(
      "OneUptime Health > Health log in the Admin Dashboard keeps a report of this upgrade",
    );
  });

  test("says what came and what went, and the way back when something to fix came", async () => {
    const result = await upgrade({
      before: [VALKEY],
      after: [PROBE],
      argv: ["--accept-findings"],
    });

    expect(result.code).toBe(0);
    expect(result.text).toContain(
      "Cleared since the upgrade: Valkey is short of memory.",
    );
    expect(result.text).toContain(
      "✗ New since the upgrade: A global probe is behind. npm run doctor says more.",
    );
    expect(result.text).toContain("To go back to 18.3.0: npm run rollback");
  });

  test("leaves the old release running when the images cannot be pulled", async () => {
    const result = await upgrade({ fails: ["docker compose pull"] });

    expect(result.code).toBe(1);
    // In npm run update's words, for the same pull (PullImages.js, #13109).
    expect(result.text.split("\n").slice(-1)).toEqual([
      "  ✗ 18.4.0's images could not be pulled, so OneUptime 18.3.0 still runs as it was; this checkout and config.env are 18.4.0's now. Once Docker can pull them (it says why above), run npm run upgrade again.",
    ]);
    expect(indexOfCommand(result.commands, "app migrate")).toBe(-1);
  });

  test("pulls as its own step 3: Update.js checks what the pull needs, and leaves the pull to it (#13109)", async () => {
    const result = await upgrade({});

    expect(result.code).toBe(0);
    expect(
      result.updates.map((options) => {
        return options.pull;
      }),
    ).toEqual([false]);
    expect(
      result.commands.filter((command) => {
        return command.includes("docker compose pull");
      }),
    ).toEqual([`sh ${PULL_COMMAND.join(" ")}`]);
  });

  test("with nothing running, a pull that fails says that nothing was started", async () => {
    const result = await upgrade({
      fails: ["docker compose pull"],
      facts: { runs: false },
    });

    expect(result.code).toBe(1);
    expect(result.text.split("\n").slice(-1)).toEqual([
      "  ✗ 18.4.0's images could not be pulled, so nothing was started or restarted; this checkout and config.env are 18.4.0's now. Once Docker can pull them (it says why above), run npm run upgrade again.",
    ]);
  });

  test("pulls nothing from a release bundle: Update.js loaded its images (#12978)", async () => {
    const result = await upgrade({
      env: { ONEUPTIME_UPDATE_BUNDLE: "/srv/oneuptime-bundle-18.4.0" },
    });

    expect(result.code).toBe(0);
    expect(indexOfCommand(result.commands, "docker compose pull")).toBe(-1);
    expect(result.text).toContain(
      "3. 18.4.0's images came in the release bundle: nothing to pull.",
    );
    expect(indexOfCommand(result.commands, "app migrate")).toBeGreaterThan(-1);
  });

  test("starts nothing new when the migrations fail, and names the way to stay", async () => {
    const result = await upgrade({ fails: ["app migrate"] });

    expect(result.code).toBe(1);
    expect(result.text).toContain(
      "18.4.0's migrations did not finish, so 18.4.0 was not started, and OneUptime 18.3.0 still runs.",
    );
    expect(result.text).toContain(
      "ONEUPTIME_ROLLBACK_TO=18.3.0 npm run rollback",
    );
    expect(indexOfCommand(result.commands, "docker compose up")).toBe(-1);
  });

  /*
   * ONEUPTIME_ALLOW_MAJOR_SKIP=true npm run upgrade: Update.js let the skip
   * through, then the migrations' own check (App/Migrate.ts) refused it,
   * with the Helm chart's advice, in a container Compose had not handed the
   * variable (#13238).
   */
  test("runs the migrations with ONEUPTIME_ALLOW_MAJOR_SKIP, which let Update.js skip a major version (#13238)", async () => {
    const result = await upgrade({
      env: { ONEUPTIME_ALLOW_MAJOR_SKIP: "true" },
    });

    expect(result.code).toBe(0);
    expect(result.updates[0].env.ONEUPTIME_ALLOW_MAJOR_SKIP).toBe("true");

    const migration = result.ran.find((command) => {
      return command.text.includes("app migrate");
    });

    expect(migration.text).toBe(
      "sh ./Scripts/Install/WithConfig.sh docker compose run --rm --no-deps -T -e ONEUPTIME_ALLOW_MAJOR_SKIP app migrate",
    );
    expect(migration.env.ONEUPTIME_ALLOW_MAJOR_SKIP).toBe("true");
  });

  /*
   * The command itself, through config.env's loader, with a `docker` that
   * says what it is given: `-e NAME` makes docker compose run hand the
   * container NAME's value from the environment it runs in, and nothing
   * when that has none.
   */
  test("hands docker compose run ONEUPTIME_ALLOW_MAJOR_SKIP from npm run upgrade's environment, through config.env's loader (#13238)", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-upgrade-migrate-"),
    );
    const bin = path.join(directory, ".bin");

    try {
      fs.mkdirSync(path.join(directory, "Scripts", "Install"), {
        recursive: true,
      });
      fs.copyFileSync(
        path.join(REPO_ROOT, "Scripts", "Install", "WithConfig.sh"),
        path.join(directory, "Scripts", "Install", "WithConfig.sh"),
      );
      fs.writeFileSync(path.join(directory, "config.env"), "APP_TAG=18.4.0\n", {
        mode: 0o600,
      });
      fs.mkdirSync(bin);
      fs.writeFileSync(
        path.join(bin, "docker"),
        '#!/bin/sh\nprintf "%s\\n" "$*" "${ONEUPTIME_ALLOW_MAJOR_SKIP-unset}"\n',
        { mode: 0o755 },
      );

      const migrate = (env) => {
        return spawnSync("sh", MIGRATE_COMMAND, {
          cwd: directory,
          encoding: "utf8",
          env: Object.assign(
            { PATH: `${bin}${path.delimiter}${process.env.PATH}` },
            env,
          ),
        });
      };

      const allowed = migrate({ ONEUPTIME_ALLOW_MAJOR_SKIP: "true" });

      expect(allowed.status).toBe(0);
      expect(allowed.stdout).toBe(
        "compose run --rm --no-deps -T -e ONEUPTIME_ALLOW_MAJOR_SKIP app migrate\ntrue\n",
      );
      expect(migrate({}).stdout).toBe(
        "compose run --rm --no-deps -T -e ONEUPTIME_ALLOW_MAJOR_SKIP app migrate\nunset\n",
      );
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("stops before the migrations when npm start's checks do", async () => {
    const result = await upgrade({ fails: ["Preflight.js"] });

    expect(result.code).toBe(1);
    expect(indexOfCommand(result.commands, "app migrate")).toBe(-1);
    expect(result.text).toContain("so OneUptime 18.3.0 still runs");
  });

  test("names the way back when the new release does not start", async () => {
    const result = await upgrade({ fails: ["npm run status-check"] });

    expect(result.code).toBe(1);
    expect(result.text).toContain(
      "18.4.0 did not start as it should: npm start says why above. To go back to 18.3.0: npm run rollback",
    );
  });

  test("goes on without the comparison when npm run doctor cannot say", async () => {
    const result = await upgrade({ before: "broken", after: [] });

    expect(result.code).toBe(0);
    expect(result.text).toContain(
      "npm run doctor could not say what OneUptime Health finds",
    );
  });
});

describe("reading npm run doctor's report", () => {
  test("keeps what needs attention: fix and warn", () => {
    const read = doctorFindingsOf(
      () => {
        return doctorReport([
          EMAIL,
          { id: "ok-thing", level: "ok", title: "Fine." },
          { id: "a-note", level: "note", title: "A note." },
        ]);
      },
      { cwd: REPO_ROOT },
    );

    expect(read.findings).toEqual([
      {
        key: "setup-email||Email is not set up.",
        id: "setup-email",
        level: "warn",
        title: "Email is not set up.",
      },
    ]);
  });

  test("says when it printed no report", () => {
    expect(
      doctorFindingsOf(
        () => {
          return { status: 2, stdout: "" };
        },
        { cwd: REPO_ROOT },
      ).error,
    ).toBe("npm run doctor -- --json printed no report");
  });
});
