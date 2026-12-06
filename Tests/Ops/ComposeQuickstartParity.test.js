"use strict";

/**
 * The quickstart's services run with the full install's settings (#12838).
 *
 * compose.quickstart.yml runs OneUptime without a clone of the repository,
 * set up with a .env file beside it. It was written by hand, and had drifted
 * from the full install: its app passed 63 settings to the full install's
 * 272, so GLOBAL_EMAIL_* and most others put in .env reached no container,
 * and defaults differed (WORKER_CONCURRENCY 5 against 100). Its probe ran
 * without the full install's hardening. Scripts/Install/GenerateQuickstart.js
 * now writes the settings of its app, ingress, probe-1 and global-runner
 * from docker-compose.base.yml, each with the default config.example.env
 * gives it.
 *
 * These hold compose.quickstart.yml to what the script writes; render both
 * stacks and fail on any setting of those services that differs, but for
 * the ones ALLOWED_DIFFERENCES names and explains; check that a setting put
 * in .env reaches the service the setting of the same name in config.env
 * reaches in the full install; and hold the quickstart's probe to the full
 * install's hardening.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const {
  REPO_ROOT,
  configExampleSettings,
  hasDockerCompose,
} = require("./Utils/ComposePorts");
const {
  SERVICES,
  SECRETS_FROM_VOLUMES,
  BEGIN_LINE,
  END_LINE,
  withDefaults,
  writtenSettings,
  settingsBlock,
  withSettingsBlock,
  generatedQuickstart,
} = require("../../Scripts/Install/GenerateQuickstart");

const REQUIRE_DOCKER = process.env.RUN_COMPOSE_DATABASE_RUNTIME_TESTS === "1";
const describeWithCompose =
  REQUIRE_DOCKER || hasDockerCompose() ? describe : describe.skip;

const QUICKSTART_PATH = path.join(REPO_ROOT, "compose.quickstart.yml");
const QUICKSTART_PROFILE = "compose.quickstart.seccomp.json";
const PROBE_PROFILE_PATH = path.join(
  REPO_ROOT,
  "packages",
  "Probe",
  "seccomp_profile.json",
);

const SERVICE_NAMES = SERVICES.map((entry) => {
  return entry.service;
});

/*
 * The settings a service of the quickstart may have otherwise than the full
 * install's, each with the services it may differ in, and why. Every other
 * setting of app, ingress, probe-1 and global-runner is the same in both.
 */
const ALLOWED_DIFFERENCES = {
  /*
   * The quickstart's services read these from the secret volumes that
   * init-secrets fills on the first start (with a value from .env, when it
   * has one), in their commands: they are in no service's environment. The
   * full install's come from config.env.
   */
  ONEUPTIME_SECRET: ["app", "ingress"],
  ENCRYPTION_SECRET: ["app", "ingress"],
  DATABASE_PASSWORD: ["app", "ingress"],
  CLICKHOUSE_PASSWORD: ["app", "ingress"],
  VALKEY_PASSWORD: ["app", "ingress"],
  REDIS_PASSWORD: ["app", "ingress"],
  REGISTER_PROBE_KEY: ["app", "probe-1"],
  GLOBAL_RUNNER_KEY: ["app", "ingress"],
  PROBE_KEY: ["probe-1"],
  ONEUPTIME_RUNNER_KEY: ["global-runner"],
  /*
   * config.example.env ships a public placeholder, which npm start replaces
   * in config.env. A placeholder is never a default in the quickstart:
   * without a token in .env, the app makes one of its own and logs it.
   */
  ONEUPTIME_SETUP_TOKEN: ["app", "ingress"],
  /*
   * The full install's probe is on the server's network, and reaches
   * OneUptime at localhost. The quickstart's is on the quickstart's own
   * network, and reaches it through the ingress, by its name.
   */
  ONEUPTIME_URL: ["probe-1"],
  /*
   * The quickstart takes OTLP over gRPC without TLS on 4317 only while .env
   * sets ONEUPTIME_OTLP_GRPC_PORT, as its header says (#12977): it has no
   * npm start to say that an OpenTelemetry Collector of the server's holds
   * 4317 already, and Docker would refuse to start the ingress then. The
   * full install's config.example.env opens it, and npm start checks the
   * port first. ${ONEUPTIME_OTLP_GRPC_PORT:+true} takes no default of the
   * template's (GenerateQuickstart.js).
   */
  NGINX_OTLP_GRPC: ["ingress"],
  /*
   * How the server tells the quickstart from the full install (#12839):
   * Server Setup sends the quickstart's admin to its own backup steps, as
   * it has no npm run backup (ServerInstallKind).
   */
  INSTALLED_WITH: ["app"],
};

function isAllowedDifference(service, name) {
  return (ALLOWED_DIFFERENCES[name] || []).includes(service);
}

// Only PATH and HOME: no setting of the shell's, or of the tests' config.env.
function cleanEnvironment(settings) {
  return Object.assign(
    { PATH: process.env.PATH, HOME: process.env.HOME || "" },
    settings || {},
  );
}

function composeConfig(files, projectDirectory, env, configFlags) {
  const args = ["compose", "--project-directory", projectDirectory];

  for (const file of files) {
    args.push("-f", file);
  }

  args.push("config", ...(configFlags || []), "--format", "json");

  const result = spawnSync("docker", args, {
    cwd: projectDirectory,
    env: env,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });

  if (result.status !== 0) {
    throw new Error(
      `docker compose config failed (${result.status}): ${result.stderr}`,
    );
  }

  return { config: JSON.parse(result.stdout), stderr: result.stderr || "" };
}

/*
 * The full install as npm start renders it: config.example.env's settings,
 * as a new config.env has them, with `settings` over them.
 */
function renderFullInstall(settings, configFlags) {
  return composeConfig(
    [path.join(REPO_ROOT, "docker-compose.yml")],
    REPO_ROOT,
    cleanEnvironment(
      Object.assign(
        Object.fromEntries(configExampleSettings()),
        settings || {},
      ),
    ),
    configFlags,
  );
}

/*
 * The quickstart as its header says to run it: downloaded into a folder of
 * its own, with `dotEnv` (the text of a .env file) beside it, or no .env.
 */
function renderQuickstart(dotEnv, configFlags) {
  const folder = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-quickstart-"),
  );

  try {
    const file = path.join(folder, "compose.quickstart.yml");

    fs.copyFileSync(QUICKSTART_PATH, file);

    if (dotEnv !== undefined) {
      fs.writeFileSync(path.join(folder, ".env"), dotEnv);
    }

    return composeConfig([file], folder, cleanEnvironment(), configFlags);
  } finally {
    fs.rmSync(folder, { recursive: true, force: true });
  }
}

// Every setting of the four services that differs, but those allowed.
function differences(fullInstall, quickstart) {
  const found = [];

  for (const service of SERVICE_NAMES) {
    const theirs = fullInstall.services[service].environment || {};
    const ours = quickstart.services[service].environment || {};
    const names = new Set([...Object.keys(theirs), ...Object.keys(ours)]);

    for (const name of [...names].sort()) {
      if (theirs[name] !== ours[name] && !isAllowedDifference(service, name)) {
        found.push(
          `${service} ${name}: ${JSON.stringify(theirs[name])} in the full install, ${JSON.stringify(ours[name])} in the quickstart`,
        );
      }
    }
  }

  return found;
}

// The names of the settings a value of a compose file reads: ${NAME...} and $NAME, never $$.
function addNamesReadBy(value, names) {
  if (typeof value === "string") {
    const reference = /(\$+)\{?([A-Za-z_][A-Za-z0-9_]*)/g;
    let match = reference.exec(value);

    while (match) {
      if (match[1].length % 2 === 1) {
        names.add(match[2]);
      }

      match = reference.exec(value);
    }
  } else if (Array.isArray(value)) {
    for (const item of value) {
      addNamesReadBy(item, names);
    }
  } else if (value && typeof value === "object") {
    for (const item of Object.values(value)) {
      addNamesReadBy(item, names);
    }
  }

  return names;
}

describe("Scripts/Install/GenerateQuickstart.js", () => {
  const template = new Map([
    ["HOST", "localhost"],
    ["WORKER_CONCURRENCY", "100"],
    ["GLOBAL_EMAIL_SMTP_HOST", ""],
    ["ONEUPTIME_SECRET", "please-change-this-to-random-value"],
    ["GLOBAL_PROBE_1_KEY", "probe-1-please-change-this-to-random-value"],
    ["SMS_PRICE", "cost $5"],
  ]);

  test("gives a setting the template's value as its default", () => {
    expect(withDefaults("${HOST}", template)).toBe("${HOST:-localhost}");
    expect(withDefaults("${WORKER_CONCURRENCY:-5}", template)).toBe(
      "${WORKER_CONCURRENCY:-100}",
    );
    expect(withDefaults("$HOST", template)).toBe("${HOST:-localhost}");
    expect(withDefaults("http://${HOST}:${APP_PORT:-3002}/", template)).toBe(
      "http://${HOST:-localhost}:${APP_PORT:-3002}/",
    );
  });

  test("keeps the compose file's default when the template leaves the setting empty, or has none", () => {
    expect(withDefaults("${GLOBAL_EMAIL_SMTP_HOST:-smtp}", template)).toBe(
      "${GLOBAL_EMAIL_SMTP_HOST:-smtp}",
    );
    expect(withDefaults("${GLOBAL_EMAIL_SMTP_HOST}", template)).toBe(
      "${GLOBAL_EMAIL_SMTP_HOST:-}",
    );
    expect(withDefaults("${NOT_IN_THE_TEMPLATE}", template)).toBe(
      "${NOT_IN_THE_TEMPLATE:-}",
    );
    expect(withDefaults("${NOT_IN_THE_TEMPLATE:-7}", template)).toBe(
      "${NOT_IN_THE_TEMPLATE:-7}",
    );
  });

  test("never makes a public placeholder a default", () => {
    expect(withDefaults("${ONEUPTIME_SECRET}", template)).toBe(
      "${ONEUPTIME_SECRET:-}",
    );
    expect(withDefaults("${GLOBAL_PROBE_1_KEY:-${PROBE_KEY}}", template)).toBe(
      "${GLOBAL_PROBE_1_KEY:-${PROBE_KEY:-}}",
    );
  });

  test("follows a setting's older name inside its default, and keeps $$ and ${NAME-default}", () => {
    expect(
      withDefaults("${GLOBAL_PROBE_1_HOST:-${HOST:-oneuptime}}", template),
    ).toBe("${GLOBAL_PROBE_1_HOST:-${HOST:-localhost}}");
    expect(withDefaults("$${HOST} and $$5", template)).toBe("$${HOST} and $$5");
    expect(withDefaults("${HOST-}", template)).toBe("${HOST-localhost}");
    expect(withDefaults("${NOT_IN_THE_TEMPLATE-x}", template)).toBe(
      "${NOT_IN_THE_TEMPLATE-x}",
    );
    // A $ in the template's value is a literal $ in Compose's default.
    expect(withDefaults("${SMS_PRICE}", template)).toBe(
      "${SMS_PRICE:-cost $$5}",
    );
  });

  test("writes ${NAME:+value} as it is, with the defaults of what value reads: NAME takes none of the template's", () => {
    expect(withDefaults("${GLOBAL_EMAIL_SMTP_HOST:+true}", template)).toBe(
      "${GLOBAL_EMAIL_SMTP_HOST:+true}",
    );
    // Compose has no form for the template's value as NAME's default here.
    expect(withDefaults("${HOST:+on}", template)).toBe("${HOST:+on}");
    expect(withDefaults("${NOT_IN_THE_TEMPLATE+x}", template)).toBe(
      "${NOT_IN_THE_TEMPLATE+x}",
    );
    expect(
      withDefaults("${NO_PROXY:-}${NO_PROXY:+,}localhost,${HOST}", template),
    ).toBe("${NO_PROXY:-}${NO_PROXY:+,}localhost,${HOST:-localhost}");
    expect(withDefaults("${SMS_PRICE:+${HOST}}", template)).toBe(
      "${SMS_PRICE:+${HOST:-localhost}}",
    );
  });

  test("refuses what it cannot write as a default, rather than write it wrong", () => {
    expect(() => {
      return withDefaults("${HOST:?HOST is required}", template);
    }).toThrow(/only forms/);
    expect(() => {
      return withDefaults("${HOST", template);
    }).toThrow(/No "}" closes/);
    expect(() => {
      return withDefaults("${A_SETTING}", new Map([["A_SETTING", "{x}"]]));
    }).toThrow(/holds a "}"/);
  });

  test("leaves out what the quickstart's services read from its secret volumes", () => {
    const written = writtenSettings(
      {
        ONEUPTIME_SECRET: "${ONEUPTIME_SECRET}",
        DATABASE_PASSWORD: "${DATABASE_PASSWORD}",
        PROBE_KEY: "${GLOBAL_PROBE_1_KEY:-${PROBE_KEY}}",
        HOST: "${HOST}",
        // A name with no value takes it from the environment.
        WORKER_CONCURRENCY: null,
        PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED: "true",
      },
      template,
    );

    expect(written).toEqual({
      HOST: "${HOST:-localhost}",
      WORKER_CONCURRENCY: "${WORKER_CONCURRENCY:-100}",
      PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED: "true",
    });

    for (const secret of SECRETS_FROM_VOLUMES) {
      expect(writtenSettings({ [secret]: "x" }, template)).toEqual({});
    }
  });

  test("names alone a setting by name the template does not have, so it is left out of the container unless .env sets it, as in the full install (#12878)", () => {
    expect(
      writtenSettings(
        { NOT_IN_THE_TEMPLATE: null, WORKER_CONCURRENCY: null },
        template,
      ),
    ).toEqual({
      NOT_IN_THE_TEMPLATE: null,
      // One the template has takes its value, as a new config.env gives it.
      WORKER_CONCURRENCY: "${WORKER_CONCURRENCY:-100}",
    });
  });

  test("writes what app and ingress have alike once, and each service's own settings in an anchor of its own", () => {
    const config = {
      services: {
        app: { environment: { HOST: "${HOST}", PORT: "3002" } },
        ingress: { environment: { HOST: "${HOST}", PORT: "7849" } },
        "probe-1": { environment: { HOST: "${HOST}" } },
        "global-runner": { environment: { ONEUPTIME_URL: "http://app" } },
      },
    };
    const block = settingsBlock(config, template);
    const parsed = yaml.load(`${block}\nservices: {}\n`);

    expect(block.startsWith(`${BEGIN_LINE}\n`)).toBe(true);
    expect(block.endsWith(`\n${END_LINE}`)).toBe(true);
    expect(block).toContain(
      'x-common-env: &common-env\n  HOST: "${HOST:-localhost}"\n',
    );
    expect(parsed["x-app-env"]).toEqual({
      HOST: "${HOST:-localhost}",
      PORT: "3002",
    });
    expect(parsed["x-ingress-env"]).toEqual({
      HOST: "${HOST:-localhost}",
      PORT: "7849",
    });
    expect(parsed["x-probe-1-env"]).toEqual({ HOST: "${HOST:-localhost}" });
    expect(parsed["x-global-runner-env"]).toEqual({
      ONEUPTIME_URL: "http://app",
    });

    expect(() => {
      return settingsBlock({ services: { app: {} } }, template);
    }).toThrow(/no ingress service/);
  });

  test("replaces only its own block of the file, and refuses a file without one", () => {
    const contents = `# header\n${BEGIN_LINE}\nold\n${END_LINE}\nservices: {}\n`;

    expect(withSettingsBlock(contents, `${BEGIN_LINE}\nnew\n${END_LINE}`)).toBe(
      `# header\n${BEGIN_LINE}\nnew\n${END_LINE}\nservices: {}\n`,
    );
    expect(() => {
      return withSettingsBlock("services: {}\n", "x");
    }).toThrow(/has no block/);
  });
});

describe("compose.quickstart.yml", () => {
  const raw = fs.readFileSync(QUICKSTART_PATH, "utf8");
  const quickstart = yaml.load(raw);

  test("the probe's seccomp profile beside it is the full install's, byte for byte", () => {
    expect(
      fs.readFileSync(path.join(REPO_ROOT, QUICKSTART_PROFILE), "utf8"),
    ).toBe(fs.readFileSync(PROBE_PROFILE_PATH, "utf8"));
  });

  test("its download command fetches the profile with it, into the same folder", () => {
    const download = raw.split("\n").find((line) => {
      return /^#\s+curl .*compose\.quickstart\.yml/.test(line);
    });

    expect(download).toContain(
      `https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/${QUICKSTART_PROFILE}`,
    );
  });

  /*
   * Docker reads the profile when it creates a container, from the folder
   * the compose file is in. init-secrets names it too, and every other
   * service waits for init-secrets, so an update that downloaded only
   * compose.quickstart.yml stops at the first container it creates, before
   * any running one is replaced.
   */
  test("init-secrets, which every other service waits for, names the profile too", () => {
    expect(quickstart.services["init-secrets"].security_opt).toEqual([
      `seccomp=./${QUICKSTART_PROFILE}`,
    ]);

    /*
     * But the doctor (#12818): its profile keeps `up` from creating it, and
     * it must run on an install whose init-secrets failed, to say so.
     */
    expect(quickstart.services.doctor.profiles).toEqual(["doctor"]);

    for (const [name, service] of Object.entries(quickstart.services)) {
      if (name !== "init-secrets" && name !== "doctor") {
        expect({ name, waitsFor: service.depends_on["init-secrets"] }).toEqual({
          name,
          waitsFor: { condition: "service_completed_successfully" },
        });
      }
    }
  });

  test("its services take the written settings, and set nothing of their own but probe-1's address and the app's mark", () => {
    for (const entry of SERVICES) {
      const environment = quickstart.services[entry.service].environment;
      const anchor = quickstart[`x-${entry.anchor}`];

      expect(anchor).toBeDefined();

      // js-yaml merges the anchor in: the service's own keys are the extra ones.
      const own = Object.keys(environment).filter((name) => {
        return !(name in anchor) || environment[name] !== anchor[name];
      });

      expect({ service: entry.service, own }).toEqual({
        service: entry.service,
        own:
          {
            app: ["INSTALLED_WITH"],
            "probe-1": ["ONEUPTIME_URL"],
          }[entry.service] || [],
      });
    }

    expect(quickstart.services.app.environment.INSTALLED_WITH).toBe(
      "docker-compose-quickstart",
    );
  });
});

describeWithCompose("the quickstart against the full install", () => {
  test("compose.quickstart.yml is what Scripts/Install/GenerateQuickstart.js writes: run it and commit the file", () => {
    expect(
      generatedQuickstart() === fs.readFileSync(QUICKSTART_PATH, "utf8"),
    ).toBe(true);
  });

  test("with nothing set, every setting of app, ingress, probe-1 and global-runner is the full install's but those allowed", () => {
    const fullInstall = renderFullInstall();
    const quickstart = renderQuickstart();

    expect([fullInstall.stderr, quickstart.stderr]).toEqual(["", ""]);
    expect(differences(fullInstall.config, quickstart.config)).toEqual([]);

    // A difference allowed is one that still is, so the list stays true.
    const stale = [];

    for (const [name, services] of Object.entries(ALLOWED_DIFFERENCES)) {
      for (const service of services) {
        const theirs = fullInstall.config.services[service].environment || {};
        const ours = quickstart.config.services[service].environment || {};

        if (theirs[name] === ours[name]) {
          stale.push(`${service} ${name}`);
        }
      }
    }

    expect(stale).toEqual([]);
  });

  test("a setting put in .env reaches the services that config.env's reaches in the full install, as the same value", () => {
    const names = new Set();

    for (const { config } of [
      renderFullInstall(undefined, ["--no-interpolate"]),
      renderQuickstart(undefined, ["--no-interpolate"]),
    ]) {
      for (const service of SERVICE_NAMES) {
        addNamesReadBy(config.services[service].environment, names);
      }
    }

    // A number of its own for each: some are ports and counts elsewhere.
    const settings = {};

    [...names].sort().forEach((name, index) => {
      settings[name] = String(20000 + index);
    });

    const dotEnv = Object.entries(settings)
      .map(([name, value]) => {
        return `${name}=${value}\n`;
      })
      .join("");

    const fullInstall = renderFullInstall(settings);
    const quickstart = renderQuickstart(dotEnv);

    expect(names.size).toBeGreaterThan(250);
    expect([fullInstall.stderr, quickstart.stderr]).toEqual(["", ""]);
    expect(differences(fullInstall.config, quickstart.config)).toEqual([]);
  });

  test("GLOBAL_EMAIL_* in .env reach the app, as they do the full install's from config.env", () => {
    const email = {
      GLOBAL_EMAIL_SERVER_TYPE: "custom-smtp",
      GLOBAL_EMAIL_FROM_EMAIL: "alerts@example.com",
      GLOBAL_EMAIL_FROM_NAME: "OneUptime Alerts",
      GLOBAL_EMAIL_SMTP_HOST: "smtp.example.com",
      GLOBAL_EMAIL_SMTP_PORT: "587",
      GLOBAL_EMAIL_SMTP_REQUIRE_TLS: "true",
      GLOBAL_EMAIL_SMTP_USERNAME: "alerts@example.com",
      // A $ or a # in single quotes, as the quickstart's header says.
      GLOBAL_EMAIL_SMTP_PASSWORD: "p@ss$word #1",
    };
    const dotEnv = [
      "GLOBAL_EMAIL_SERVER_TYPE=custom-smtp",
      "GLOBAL_EMAIL_FROM_EMAIL=alerts@example.com",
      'GLOBAL_EMAIL_FROM_NAME="OneUptime Alerts"',
      "GLOBAL_EMAIL_SMTP_HOST=smtp.example.com",
      "GLOBAL_EMAIL_SMTP_PORT=587",
      "GLOBAL_EMAIL_SMTP_REQUIRE_TLS=true",
      "GLOBAL_EMAIL_SMTP_USERNAME=alerts@example.com",
      "GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'",
      "",
    ].join("\n");

    const app = renderQuickstart(dotEnv).config.services.app.environment;
    const fullInstallApp =
      renderFullInstall(email).config.services.app.environment;

    for (const [name, value] of Object.entries(email)) {
      // `docker compose config` writes a literal $ as $$.
      const rendered = value.replace(/\$/g, "$$$$");

      expect({ name, quickstart: app[name] }).toEqual({
        name,
        quickstart: rendered,
      });
      expect({ name, fullInstall: fullInstallApp[name] }).toEqual({
        name,
        fullInstall: rendered,
      });
    }
  });

  test("probe-1 runs hardened as the full install's: capabilities dropped, no new privileges, the probe's seccomp profile, Chromium's sandbox on", () => {
    const theirs = renderFullInstall().config.services["probe-1"];
    const ours = renderQuickstart().config.services["probe-1"];

    expect(ours.cap_drop).toEqual(["ALL"]);
    expect(ours.cap_add).toEqual(theirs.cap_add);
    expect(ours.cap_drop).toEqual(theirs.cap_drop);
    expect(ours.security_opt).toEqual([
      "no-new-privileges:true",
      `seccomp=./${QUICKSTART_PROFILE}`,
    ]);
    expect(theirs.security_opt).toEqual([
      "no-new-privileges:true",
      "seccomp=./packages/Probe/seccomp_profile.json",
    ]);
    expect(ours.privileged).toBeUndefined();
    expect(ours.user).toBe(theirs.user);
    expect(
      ours.environment.PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED,
    ).toBe("true");
    expect(
      theirs.environment.PROBE_SYNTHETIC_MONITOR_CHROMIUM_SANDBOX_ENABLED,
    ).toBe("true");
  });
});
