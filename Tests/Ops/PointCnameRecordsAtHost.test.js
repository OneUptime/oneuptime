"use strict";

/**
 * Scripts/Install/PointCnameRecordsAtHost.js, a step of `npm start` before
 * Compose starts anything. The installer makes the same change
 * (HomeInstallScript.test.js), and so does `npm run doctor -- --fix`
 * (Doctor.test.js), with this module.
 *
 * A project that adds a custom domain is told to point a CNAME record at
 * STATUS_PAGE_CNAME_RECORD or DASHBOARD_CNAME_RECORD, which
 * config.example.env ships as oneuptime.yourcompany.com: until someone
 * changed them, every project was told to point there, and the readiness
 * check failed on it (#12849). npm start now sets each that still holds the
 * placeholder to HOST's name when HOST is a domain name, and never changes a
 * value of the operator's own.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { writtenWhole } = require("./Utils/ConfigFileSystems");
const { spawnSync } = require("child_process");
const {
  SHIPPED_CNAME_PLACEHOLDER,
  CNAME_RECORD_SETTINGS,
  cnameTargetOfHost,
  pointCnameRecordsAtHost,
  describePointed,
  init,
} = require("../../Scripts/Install/PointCnameRecordsAtHost");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const {
  installModulesRequiredBy,
  copyInstallModule,
} = require("./Utils/InstallModules");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT_PATH = "./Scripts/Install/PointCnameRecordsAtHost.js";
const STEP = `node ${SCRIPT_PATH}`;
const COMPOSE_UP_STEP =
  "sh ./Scripts/Install/DoctorOnFailure.sh sh ./Scripts/Install/WithConfig.sh sh ./Scripts/Install/StartBeside.sh docker compose up ";
// A step of the start script, as `node ./Scripts/Install/<file>` names it.
const INSTALL_STEP_IN_SCRIPT =
  /(?:node|sh) \.\/(Scripts\/Install\/[\w.-]+\.(?:js|sh))/g;
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);
const DOMAIN = "oneuptime.example.com";

function withSetting(contents, key, value) {
  const lines = contents.split("\n");
  const index = lines.findIndex((line) => {
    return line.startsWith(`${key}=`);
  });

  if (index === -1) {
    lines.push(`${key}=${value}`);
  } else {
    lines[index] = `${key}=${value}`;
  }

  return lines.join("\n");
}

// The lines of `after` that are not the line at the same place in `before`.
function changedLines(before, after) {
  const old = before.split("\n");

  return after.split("\n").filter((line, index) => {
    return line !== old[index];
  });
}

describe("the template", () => {
  test("ships both settings as the placeholder the step looks for", () => {
    const settings = readSettings(TEMPLATE);

    for (const name of CNAME_RECORD_SETTINGS) {
      expect({ name, value: settings.get(name) }).toEqual({
        name,
        value: SHIPPED_CNAME_PLACEHOLDER,
      });
    }
  });
});

describe("HOST's name, as the target of a CNAME record", () => {
  test.each([
    [DOMAIN, DOMAIN],
    [`${DOMAIN}:8080`, DOMAIN],
    [` ${DOMAIN} `, DOMAIN],
    ["OneUptime.Example.com", "OneUptime.Example.com"],
    // An address is no target for a CNAME record.
    ["localhost", null],
    ["LOCALHOST:8080", null],
    ["127.0.0.1", null],
    ["203.0.113.5:8080", null],
    ["[::1]", null],
    ["[2001:db8::1]:8443", null],
    ["", null],
    [undefined, null],
  ])("HOST=%p: %p", (host, target) => {
    expect(cnameTargetOfHost(host)).toBe(target);
  });
});

describe("config.env's CNAME records", () => {
  test("a new install on a domain name: both are HOST's name, and no other line changes", () => {
    const before = withSetting(TEMPLATE, "HOST", DOMAIN);
    const result = pointCnameRecordsAtHost(before);

    expect(result.pointed).toEqual(CNAME_RECORD_SETTINGS);
    expect(result.target).toBe(DOMAIN);
    expect(result.contents.split("\n")).toHaveLength(before.split("\n").length);
    expect(changedLines(before, result.contents)).toEqual([
      `STATUS_PAGE_CNAME_RECORD=${DOMAIN}`,
      `DASHBOARD_CNAME_RECORD=${DOMAIN}`,
    ]);
  });

  test("HOST's port is no part of the name", () => {
    const result = pointCnameRecordsAtHost(
      withSetting(TEMPLATE, "HOST", `${DOMAIN}:8080`),
    );

    expect(readSettings(result.contents).get("STATUS_PAGE_CNAME_RECORD")).toBe(
      DOMAIN,
    );
  });

  test("a value the operator set is never changed: an address of their own, or none (custom domains off)", () => {
    const own = withSetting(
      withSetting(TEMPLATE, "HOST", DOMAIN),
      "STATUS_PAGE_CNAME_RECORD",
      "custom-domains.example.net",
    );
    const one = pointCnameRecordsAtHost(own);

    expect(one.pointed).toEqual(["DASHBOARD_CNAME_RECORD"]);
    expect(readSettings(one.contents).get("STATUS_PAGE_CNAME_RECORD")).toBe(
      "custom-domains.example.net",
    );

    const neither = withSetting(own, "DASHBOARD_CNAME_RECORD", "");
    const none = pointCnameRecordsAtHost(neither);

    expect(none.pointed).toEqual([]);
    expect(none.contents).toBe(neither);
  });

  test.each(["localhost", "203.0.113.5", "[2001:db8::1]:8080"])(
    "HOST=%s: nothing changes",
    (host) => {
      const before = withSetting(TEMPLATE, "HOST", host);
      const result = pointCnameRecordsAtHost(before);

      expect(result).toEqual({ contents: before, pointed: [], target: null });
    },
  );

  test("finds the placeholder quoted, in capitals and after export, and keeps each line's ending", () => {
    const before = [
      `HOST="${DOMAIN}"\r`,
      'export STATUS_PAGE_CNAME_RECORD="OneUptime.YourCompany.com"\r',
      `DASHBOARD_CNAME_RECORD = ${SHIPPED_CNAME_PLACEHOLDER}\r`,
      "",
    ].join("\n");

    expect(pointCnameRecordsAtHost(before).contents).toBe(
      [
        `HOST="${DOMAIN}"\r`,
        `export STATUS_PAGE_CNAME_RECORD=${DOMAIN}\r`,
        `DASHBOARD_CNAME_RECORD =${DOMAIN}\r`,
        "",
      ].join("\n"),
    );
  });

  test("a second run changes nothing", () => {
    const once = pointCnameRecordsAtHost(
      withSetting(TEMPLATE, "HOST", DOMAIN),
    ).contents;

    expect(pointCnameRecordsAtHost(once)).toEqual({
      contents: once,
      pointed: [],
      target: DOMAIN,
    });
  });
});

describe("what npm start says", () => {
  test("a ✓ line of its list, with what it set, the name and the placeholder it replaced", () => {
    expect(describePointed(CNAME_RECORD_SETTINGS, DOMAIN)).toBe(
      `  ✓ Pointed custom domains' CNAME records at HOST: STATUS_PAGE_CNAME_RECORD and DASHBOARD_CNAME_RECORD are now ${DOMAIN} in config.env, in place of the placeholder ${SHIPPED_CNAME_PLACEHOLDER}.`,
    );
    expect(describePointed(["DASHBOARD_CNAME_RECORD"], DOMAIN)).toContain(
      `DASHBOARD_CNAME_RECORD is now ${DOMAIN} in config.env`,
    );
  });
});

describe("init", () => {
  function fileSystemWith(contents, fails) {
    const state = { contents: contents, writes: 0 };

    // Written as WriteConfig.js writes config.env (#13029).
    return writtenWhole(
      Object.assign(state, {
        existsSync: () => {
          return contents !== null;
        },
        readFileSync: () => {
          if (fails === "read") {
            throw new Error("EACCES: permission denied");
          }

          return state.contents;
        },
        writeFileSync: (_path, next) => {
          state.writes += 1;

          if (fails === "write") {
            throw new Error("EROFS: read-only file system");
          }

          state.contents = next;
        },
      }),
    );
  }

  test("writes and says what it set", () => {
    const files = fileSystemWith(withSetting(TEMPLATE, "HOST", DOMAIN));
    const logged = [];

    expect(
      init({
        fileSystem: files,
        log: (line) => {
          logged.push(line);
        },
      }),
    ).toEqual(CNAME_RECORD_SETTINGS);
    expect(files.writes).toBe(1);
    expect(logged).toEqual([describePointed(CNAME_RECORD_SETTINGS, DOMAIN)]);
  });

  test("a stock config.env, on localhost, is not written, and nothing is said", () => {
    const files = fileSystemWith(TEMPLATE);
    const logged = [];

    expect(
      init({
        fileSystem: files,
        log: (line) => {
          logged.push(line);
        },
      }),
    ).toEqual([]);
    expect(files.writes).toBe(0);
    expect(logged).toEqual([]);
  });

  test("no config.env, or one it cannot read or write: nothing, and never a throw", () => {
    for (const files of [
      fileSystemWith(null),
      fileSystemWith(withSetting(TEMPLATE, "HOST", DOMAIN), "read"),
      fileSystemWith(withSetting(TEMPLATE, "HOST", DOMAIN), "write"),
    ]) {
      expect(init({ fileSystem: files, log: () => {} })).toEqual([]);
    }
  });
});

describe("npm start", () => {
  test("runs it once, as a command of its own script, before Compose starts anything", () => {
    const steps = ROOT_PACKAGE.scripts.start.split(" && ");
    const at = steps.indexOf(STEP);

    expect(at).toBeGreaterThan(0);
    expect(
      steps.filter((step) => {
        return step === STEP;
      }),
    ).toHaveLength(1);
    expect(at).toBeLessThan(
      steps.findIndex((step) => {
        return step.startsWith(COMPOSE_UP_STEP);
      }),
    );
    expect(ROOT_PACKAGE.scripts.prestart).toBeUndefined();
  });

  /*
   * npm itself runs the root package's start script in a throwaway copy of
   * the repository's layout - its install steps, a config.env with HOST a
   * domain name - with a `docker` on PATH that records its calls, and what
   * Compose is given for both settings when it starts.
   */
  test("on a new install with HOST a domain name, Compose starts with both at HOST's name", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-npm-start-cname-"),
    );
    const calls = path.join(directory, "docker-calls.log");

    try {
      fs.mkdirSync(path.join(directory, "Scripts", "Install"), {
        recursive: true,
      });
      for (const match of ROOT_PACKAGE.scripts.start.matchAll(
        INSTALL_STEP_IN_SCRIPT,
      )) {
        fs.copyFileSync(
          path.join(REPO_ROOT, match[1]),
          path.join(directory, match[1]),
        );
      }
      // The modules the steps require besides one another (Utils/InstallModules.js).
      for (const file of installModulesRequiredBy(
        fs.readdirSync(path.join(directory, "Scripts", "Install")),
      )) {
        copyInstallModule(directory, file);
      }
      fs.writeFileSync(
        path.join(directory, "config.env"),
        withSetting(TEMPLATE, "HOST", DOMAIN),
      );
      fs.writeFileSync(
        path.join(directory, "package.json"),
        JSON.stringify({
          name: "npm-start-cname-records",
          version: "1.0.0",
          private: true,
          scripts: {
            start: ROOT_PACKAGE.scripts.start,
            "status-check": "echo status-check >> docker-calls.log",
          },
        }),
      );
      fs.mkdirSync(path.join(directory, "bin"));
      fs.writeFileSync(
        path.join(directory, "bin", "docker"),
        [
          "#!/bin/sh",
          `echo "$*" >> "${calls}"`,
          'case "$*" in',
          '  "compose run "*) echo oneuptime-database:created ;;',
          `  "compose up "*) echo "compose was given $STATUS_PAGE_CNAME_RECORD $DASHBOARD_CNAME_RECORD" >> "${calls}" ;;`,
          "esac",
          "exit 0",
          "",
        ].join("\n"),
        { mode: 0o755 },
      );

      const env = {};
      for (const [key, value] of Object.entries(process.env)) {
        if (!key.toLowerCase().startsWith("npm_")) {
          env[key] = value;
        }
      }
      env.PATH = `${path.join(directory, "bin")}${path.delimiter}${process.env.PATH}`;
      env.npm_config_update_notifier = "false";
      // The checks of the server have suites of their own (Preflight.test.js).
      env.ONEUPTIME_SKIP_PREFLIGHT = "true";

      const result = spawnSync("npm", ["start"], {
        cwd: directory,
        env,
        encoding: "utf8",
        timeout: 120 * 1000,
      });
      const output = `${result.stdout || ""}${result.stderr || ""}`;
      const recorded = fs.readFileSync(calls, "utf8").trim().split("\n");
      const settings = readSettings(
        fs.readFileSync(path.join(directory, "config.env"), "utf8"),
      );

      expect({ status: result.status }).toEqual({ status: 0 });
      expect(output).toContain(describePointed(CNAME_RECORD_SETTINGS, DOMAIN));
      expect(recorded).toContain(`compose was given ${DOMAIN} ${DOMAIN}`);
      expect(settings.get("STATUS_PAGE_CNAME_RECORD")).toBe(DOMAIN);
      expect(settings.get("DASHBOARD_CNAME_RECORD")).toBe(DOMAIN);
      // After it only which services config.env turns off (StopTurnedOffServices.js --after-start).
      expect(recorded.slice(-2)).toEqual([
        "status-check",
        "compose config --format json",
      ]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("run as a script, it exits 0 even when config.env is not a file", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-point-cname-"),
    );

    try {
      fs.mkdirSync(path.join(directory, "Scripts", "Install"), {
        recursive: true,
      });
      for (const file of [
        "PointCnameRecordsAtHost.js",
        ...installModulesRequiredBy(["PointCnameRecordsAtHost.js"]),
      ]) {
        copyInstallModule(directory, file);
      }
      fs.mkdirSync(path.join(directory, "config.env"));

      const result = spawnSync(process.execPath, [SCRIPT_PATH], {
        cwd: directory,
        encoding: "utf8",
      });

      expect(result.status).toBe(0);
      expect(result.stdout).toBe("");
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});
