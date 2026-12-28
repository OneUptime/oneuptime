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
 * now writes the settings of its app, ingress, probe-1, browser-runner and
 * global-runner from docker-compose.base.yml, each with the default
 * config.example.env gives it.
 *
 * These hold compose.quickstart.yml to what the script writes; render both
 * stacks and fail on any setting of those services that differs, but for
 * the ones ALLOWED_DIFFERENCES names and explains; check that a setting put
 * in .env reaches the service the setting of the same name in config.env
 * reaches in the full install; and hold the quickstart's probe to the full
 * install's hardening.
 *
 * Settings were not all (#13117, #13060): TRUSTED_CA_CERTIFICATES_FILE,
 * SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE reached the quickstart's
 * containers, but name files of the server that only the full install
 * mounted, and its Valkey and ClamAV were not the full install's. So these
 * check too that every file a setting names is mounted where each service
 * that reads it reads it, and that Valkey and ClamAV run as in the full
 * install.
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
  MOUNTS,
  STAND_IN,
  MOUNTS_BEGIN_LINE,
  MOUNTS_END_LINE,
  SERVICES_BEGIN_LINE,
  SERVICES_END_LINE,
  withDefaults,
  writtenSettings,
  settingsBlock,
  withSettingsBlock,
  quickstartSourceOf,
  quickstartMounts,
  mountsBlock,
  withMountsBlock,
  withMountAliases,
  withNamedVolumes,
  writtenServiceLines,
  writtenServices,
  withWrittenServices,
  DOCTOR_ENTRYPOINT,
  withDoctorEntrypoint,
  generatedQuickstart,
} = require("../../Scripts/Install/GenerateQuickstart");
const { pathInIngress } = require("../../packages/Nginx/HostCertificate");

const REQUIRE_DOCKER = process.env.RUN_COMPOSE_DATABASE_RUNTIME_TESTS === "1";
const describeWithCompose =
  REQUIRE_DOCKER || hasDockerCompose() ? describe : describe.skip;

const QUICKSTART_PATH = path.join(REPO_ROOT, "compose.quickstart.yml");
const QUICKSTART_PROFILE = "compose.quickstart.seccomp.json";
const PROBE_PROFILE_PATH = path.join(
  REPO_ROOT,
  "packages",
  "BrowserRunner",
  "seccomp_profile.json",
);

const SERVICE_NAMES = SERVICES.map((entry) => {
  return entry.service;
});

// How the quickstart's Valkey reads its password, from the server-secrets volume.
const READ_PASSWORD =
  'VALKEY_PASSWORD="$$(cat /run/oneuptime-secrets/VALKEY_PASSWORD)";';

/*
 * The settings a service of the quickstart may have otherwise than the full
 * install's, each with the services it may differ in, and why. Every other
 * setting of app, ingress, probe-1, browser-runner and global-runner is the
 * same in both.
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
   * And its browser-runner is on that network too, where the probe reaches it
   * by its name, not at the server's own 127.0.0.1 (#16934).
   */
  PROBE_BROWSER_RUNNER_URL: ["probe-1"],
  BIND_HOST: ["browser-runner"],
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
  /*
   * The distroless Rust app, Rust probe, and Rust runner read secrets directly
   * from *_FILE paths (ou-config) instead of running a shell wrapper around
   * Node.js.
   */
  ONEUPTIME_SECRET_FILE: ["app"],
  ENCRYPTION_SECRET_FILE: ["app"],
  DATABASE_PASSWORD_FILE: ["app"],
  CLICKHOUSE_PASSWORD_FILE: ["app"],
  VALKEY_PASSWORD_FILE: ["app"],
  REGISTER_PROBE_KEY_FILE: ["app", "probe-1"],
  GLOBAL_RUNNER_KEY_FILE: ["app"],
  PROBE_KEY_FILE: ["probe-1"],
  ONEUPTIME_RUNNER_KEY_FILE: ["global-runner"],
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
  const folder = fs.realpathSync(
    fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-quickstart-")),
  );

  try {
    const file = path.join(folder, "compose.quickstart.yml");

    fs.copyFileSync(QUICKSTART_PATH, file);

    if (dotEnv !== undefined) {
      fs.writeFileSync(path.join(folder, ".env"), dotEnv);
    }

    return Object.assign(
      composeConfig([file], folder, cleanEnvironment(), configFlags),
      // Where it was, which a path in .env is read from.
      { folder },
    );
  } finally {
    fs.rmSync(folder, { recursive: true, force: true });
  }
}

/*
 * The settings that name a file of the server: each that Compose reads, by
 * Scripts/Install/SettingRegistry.json, and whose name ends in _FILE. For
 * each, the paths the guide gives it, and where each service that reads the
 * file reads it, in its container (#13117).
 */
const FILES_SETTINGS_NAME = {
  // Node.js, where NODE_EXTRA_CA_CERTS points, in each service that sets it.
  TRUSTED_CA_CERTIFICATES_FILE: {
    values: ["./certs/ca-certificates.pem", "/srv/pki/corp-root-ca.pem"],
    readers: (config) => {
      return Object.keys(config.services).filter((name) => {
        return Boolean(
          (config.services[name].environment || {}).NODE_EXTRA_CA_CERTS,
        );
      });
    },
    readAt: (service) => {
      return service.environment.NODE_EXTRA_CA_CERTS;
    },
  },
  // The ingress, which serves HOST with it (Nginx/HostCertificate.js).
  SSL_CERTIFICATE_FILE: {
    values: ["./certs/oneuptime.crt"],
    readers: () => {
      return ["ingress"];
    },
    readAt: (service, value) => {
      return pathInIngress(value);
    },
  },
  SSL_CERTIFICATE_KEY_FILE: {
    values: ["./certs/oneuptime.key"],
    readers: () => {
      return ["ingress"];
    },
    readAt: (service, value) => {
      return pathInIngress(value);
    },
  },
};

/*
 * The file of the server that `file`, a path in the container of `service`
 * (rendered), is, through a bind mount of it: { file, readOnly }, or null
 * when no mount has it.
 */
function serverFileOf(service, file) {
  for (const volume of service.volumes || []) {
    if (volume.type !== "bind") {
      continue;
    }

    if (file === volume.target) {
      return { file: volume.source, readOnly: volume.read_only === true };
    }

    if (file.startsWith(`${volume.target}/`)) {
      return {
        file: path.posix.join(
          volume.source,
          file.slice(volume.target.length + 1),
        ),
        readOnly: volume.read_only === true,
      };
    }
  }

  return null;
}

/*
 * Each service of `config` (rendered from `folder`) that reads the file
 * `name` names when set to `value`, and whether it has that file, read-only,
 * where it reads it.
 */
function filesRead(config, folder, name, value) {
  const entry = FILES_SETTINGS_NAME[name];
  const expected = path.posix.isAbsolute(value)
    ? value
    : path.posix.join(folder, value);

  return entry
    .readers(config)
    .sort()
    .map((reader) => {
      const service = config.services[reader];
      const found = serverFileOf(service, entry.readAt(service, value));

      return {
        reader,
        mounted: Boolean(found && found.file === expected && found.readOnly),
      };
    });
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
        "browser-runner": { environment: { PORT: "4100" } },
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
    expect(parsed["x-browser-runner-env"]).toEqual({ PORT: "4100" });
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

  /*
   * The full install's mounts, as `docker compose config --no-interpolate`
   * gives them: from its folder, even before a ${...}.
   */
  const ROOT = "/srv/oneuptime";
  const CA_MOUNT = {
    type: "bind",
    source: `${ROOT}/\${TRUSTED_CA_CERTIFICATES_FILE:-./certs/README.md}`,
    target: "/etc/oneuptime/trusted-ca-certificates.pem",
    read_only: true,
  };
  const CERTS_MOUNT = {
    type: "bind",
    source: `${ROOT}/certs`,
    target: "/etc/oneuptime/certs",
    read_only: true,
  };
  const mountedConfig = (overrides) => {
    return {
      services: Object.assign(
        {
          app: { volumes: [CA_MOUNT] },
          ingress: { volumes: [CA_MOUNT, CERTS_MOUNT] },
          "probe-1": { volumes: [CA_MOUNT] },
          "browser-runner": { volumes: [CA_MOUNT] },
          "global-runner": { volumes: [CA_MOUNT] },
        },
        overrides || {},
      ),
    };
  };

  test("mounts the file a setting names from the folder the quickstart is in, with its seccomp profile, always there, standing in for none, and a folder beside it as Docker makes it (#13117)", () => {
    const [file, folder] = MOUNTS;

    expect(STAND_IN).toBe(`./${QUICKSTART_PROFILE}`);
    expect(quickstartSourceOf(file, CA_MOUNT.source, ROOT)).toBe(
      `\${TRUSTED_CA_CERTIFICATES_FILE:-./${QUICKSTART_PROFILE}}`,
    );
    expect(quickstartSourceOf(folder, CERTS_MOUNT.source, ROOT)).toBe(
      "./certs",
    );
    // What it cannot mount from beside the file, it refuses.
    expect(() => {
      return quickstartSourceOf(file, `${ROOT}/certs/ca.pem`, ROOT);
    }).toThrow(/a setting names/);
    expect(() => {
      return quickstartSourceOf(folder, "/etc/ssl/certs", ROOT);
    }).toThrow(/a folder beside the compose file/);
    expect(() => {
      return quickstartSourceOf(folder, `${ROOT}/\${CERTS:-./certs}`, ROOT);
    }).toThrow(/a folder beside the compose file/);
  });

  test("gives each service the mounts the full install's has, and the doctor and init-secrets the file too, in one order", () => {
    expect(quickstartMounts(mountedConfig(), ROOT)).toEqual({
      sources: {
        "trusted-ca-certificates-file": `\${TRUSTED_CA_CERTIFICATES_FILE:-./${QUICKSTART_PROFILE}}`,
        "certs-folder": "./certs",
      },
      services: {
        app: ["trusted-ca-certificates-file"],
        ingress: ["trusted-ca-certificates-file", "certs-folder"],
        "probe-1": ["trusted-ca-certificates-file"],
        "browser-runner": ["trusted-ca-certificates-file"],
        "global-runner": ["trusted-ca-certificates-file"],
        "init-secrets": ["trusted-ca-certificates-file"],
        doctor: ["trusted-ca-certificates-file"],
      },
    });

    // Named volumes of the full install's are no mount of the server's.
    expect(
      quickstartMounts(
        mountedConfig({
          app: {
            volumes: [
              { type: "volume", source: "data", target: "/data" },
              CA_MOUNT,
            ],
          },
        }),
        ROOT,
      ).services.app,
    ).toEqual(["trusted-ca-certificates-file"]);
  });

  test("stops at a mount of the full install's it does not know, one it no longer has, and one that allows writes", () => {
    expect(() => {
      return quickstartMounts(
        mountedConfig({
          app: {
            volumes: [
              CA_MOUNT,
              {
                type: "bind",
                source: `${ROOT}/plugins`,
                target: "/etc/oneuptime/plugins",
                read_only: true,
              },
            ],
          },
        }),
        ROOT,
      );
    }).toThrow(/say in GenerateQuickstart.js's MOUNTS/);
    expect(() => {
      return quickstartMounts(
        mountedConfig({ ingress: { volumes: [CA_MOUNT] } }),
        ROOT,
      );
    }).toThrow(/mounts nothing at \/etc\/oneuptime\/certs any more/);
    expect(() => {
      return quickstartMounts(
        mountedConfig({
          app: { volumes: [Object.assign({}, CA_MOUNT, { read_only: false })] },
        }),
        ROOT,
      );
    }).toThrow(/with writes allowed/);
    expect(() => {
      return quickstartMounts({ services: {} }, ROOT);
    }).toThrow(/no app service/);
  });

  test("writes each mount once, as an anchor: the file a setting names never made by Docker, the folder made when it is not there", () => {
    const block = mountsBlock(mountedConfig(), ROOT);
    const parsed = yaml.load(`${block}\nservices: {}\n`);

    expect(block.startsWith(`${MOUNTS_BEGIN_LINE}\n`)).toBe(true);
    expect(block.endsWith(`\n${MOUNTS_END_LINE}`)).toBe(true);
    expect(parsed["x-trusted-ca-certificates-file"]).toEqual({
      type: "bind",
      source: `\${TRUSTED_CA_CERTIFICATES_FILE:-./${QUICKSTART_PROFILE}}`,
      target: "/etc/oneuptime/trusted-ca-certificates.pem",
      read_only: true,
      bind: { create_host_path: false },
    });
    expect(parsed["x-certs-folder"]).toEqual({
      type: "bind",
      source: "./certs",
      target: "/etc/oneuptime/certs",
      read_only: true,
      bind: { create_host_path: true },
    });

    // After the settings in a file from before it; in its own place after.
    const before = `${BEGIN_LINE}\nx: 1\n${END_LINE}\n\nservices: {}\n`;
    const once = withMountsBlock(before, block);

    expect(once).toBe(
      `${BEGIN_LINE}\nx: 1\n${END_LINE}\n\n${block}\n\nservices: {}\n`,
    );
    expect(withMountsBlock(once, block)).toBe(once);
  });

  test("ends each service's volumes with the aliases of its mounts, keeps its own, and is the same when run again", () => {
    const contents = [
      "services:",
      "  app:",
      "    image: app",
      "    volumes:",
      "      - server-secrets:/run/oneuptime-secrets:ro",
      "      - *certs-folder",
      "      - *something-else",
      "    command: run",
      "",
      "  doctor:",
      "    volumes:",
      "      - server-secrets:/run/oneuptime-secrets:ro",
      "",
      "volumes:",
      "  server-secrets:",
      "",
    ].join("\n");
    const written = withMountAliases(contents, {
      app: ["trusted-ca-certificates-file"],
      doctor: ["trusted-ca-certificates-file"],
    });

    expect(written).toBe(
      [
        "services:",
        "  app:",
        "    image: app",
        "    volumes:",
        "      - server-secrets:/run/oneuptime-secrets:ro",
        // An alias of its own stays; one of MOUNTS it no longer takes goes.
        "      - *something-else",
        "      - *trusted-ca-certificates-file",
        "    command: run",
        "",
        "  doctor:",
        "    volumes:",
        "      - server-secrets:/run/oneuptime-secrets:ro",
        "      - *trusted-ca-certificates-file",
        "",
        "volumes:",
        "  server-secrets:",
        "",
      ].join("\n"),
    );
    expect(
      withMountAliases(written, {
        app: ["trusted-ca-certificates-file"],
        doctor: ["trusted-ca-certificates-file"],
      }),
    ).toBe(written);
    expect(() => {
      return withMountAliases(contents, { probe: ["certs-folder"] });
    }).toThrow(/no list of volumes in a probe service/);
  });

  test("declares the named volumes the written services keep their data in, once", () => {
    const contents = "services: {}\nvolumes:\n  postgres:\n\nnetworks: {}\n";
    const written = withNamedVolumes(contents, [
      "valkey",
      "postgres",
      "clamav",
    ]);

    expect(written).toBe(
      "services: {}\nvolumes:\n  postgres:\n  valkey:\n  clamav:\n\nnetworks: {}\n",
    );
    expect(withNamedVolumes(written, ["valkey", "clamav"])).toBe(written);
  });

  test("sets the doctor service's entrypoint to the distroless Rust binary (zero node)", () => {
    const legacy = [
      "services:",
      "  doctor:",
      "    image: oneuptime/app:release",
      '    entrypoint: ["node", "/usr/src/Scripts/Install/QuickstartDoctor.js"]',
      "    logging: *default-logging",
      "",
    ].join("\n");
    const written = withDoctorEntrypoint(legacy);

    expect(written).toContain(`    entrypoint: ${DOCTOR_ENTRYPOINT}`);
    expect(written).not.toContain('"node"');
    expect(withDoctorEntrypoint(written)).toBe(written);
    expect(() => {
      return withDoctorEntrypoint("services:\n  app:\n    image: app\n");
    }).toThrow(/no doctor service/);
  });

  // The full install's Valkey and ClamAV, rendered without interpolation.
  const FULL_VALKEY = {
    command:
      'sh -c \'exec valkey-server --requirepass "$$VALKEY_PASSWORD" --save "" --appendonly "$${VALKEY_APPEND_ONLY:-no}" --appendfsync everysec --dir /data --tcp-keepalive 60\'',
    environment: {
      VALKEY_APPEND_ONLY: "${VALKEY_APPEND_ONLY:-no}",
      VALKEY_MAX_MEMORY: "${VALKEY_MAX_MEMORY:-2gb}",
      VALKEY_PASSWORD: "${VALKEY_PASSWORD:-${REDIS_PASSWORD:-}}",
    },
    healthcheck: {
      interval: "10s",
      retries: 5,
      start_period: "10s",
      test: [
        "CMD-SHELL",
        'if [ -n "$$VALKEY_PASSWORD" ]; then REDISCLI_AUTH="$$VALKEY_PASSWORD" valkey-cli ping; else valkey-cli ping; fi | grep -qx PONG',
      ],
      timeout: "5s",
    },
    image: "${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}valkey/valkey:9.1-alpine",
    logging: {
      driver: "json-file",
      options: { "max-file": "3", "max-size": "50m" },
    },
    networks: { oneuptime: { aliases: ["redis"] } },
    restart: "always",
    stop_grace_period: "60s",
    volumes: [{ source: "valkey", target: "/data", type: "volume" }],
  };
  const FULL_CLAMAV = {
    image: "${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}clamav/clamav:1.4",
    logging: FULL_VALKEY.logging,
    networks: { oneuptime: null },
    profiles: ["clamav"],
    restart: "always",
    stop_grace_period: "30s",
    volumes: [{ source: "clamav", target: "/var/lib/clamav", type: "volume" }],
  };
  const LOGGING_ANCHOR =
    'x-logging: &default-logging\n  driver: "json-file"\n  options:\n    max-size: "50m"\n    max-file: "3"\n';

  // A written service, as Compose reads it.
  const parsedService = (name, lines) => {
    return yaml.load(`${LOGGING_ANCHOR}services:\n${lines.join("\n")}\n`)
      .services[name];
  };

  test("writes Valkey as the full install runs it, with its password read from the server-secrets volume, and VALKEY_APPEND_ONLY read from .env (#13060)", () => {
    const valkey = parsedService(
      "valkey",
      writtenServiceLines("valkey", FULL_VALKEY, template),
    );

    expect(valkey.image).toBe(FULL_VALKEY.image);
    expect(valkey.command).toBe(
      `sh -c '${READ_PASSWORD} ${FULL_VALKEY.command.slice("sh -c '".length)}`,
    );
    // The password is no setting of the quickstart's.
    expect(valkey.environment).toEqual({
      VALKEY_APPEND_ONLY: "${VALKEY_APPEND_ONLY:-no}",
      VALKEY_MAX_MEMORY: "${VALKEY_MAX_MEMORY:-2gb}",
    });
    expect(valkey.volumes).toEqual([
      "valkey:/data",
      "server-secrets:/run/oneuptime-secrets:ro",
    ]);
    expect(valkey.healthcheck).toEqual({
      test: [
        "CMD-SHELL",
        `${READ_PASSWORD} ${FULL_VALKEY.healthcheck.test[1]}`,
      ],
      interval: "10s",
      timeout: "5s",
      retries: 5,
      start_period: "10s",
    });
    expect(valkey.networks).toEqual({ oneuptime: { aliases: ["redis"] } });
    expect(valkey.depends_on).toEqual({
      "init-secrets": { condition: "service_completed_successfully" },
    });
    expect(valkey.logging).toEqual({
      driver: "json-file",
      options: { "max-size": "50m", "max-file": "3" },
    });
  });

  test("writes a distroless CMD healthcheck when no secret files need to be sourced (#14271)", () => {
    const distroless = {
      image: "${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}oneuptime/app:release",
      healthcheck: {
        interval: "15s",
        retries: 5,
        start_period: "30s",
        test: ["CMD", "/usr/local/bin/oneuptime-healthcheck"],
        timeout: "5s",
      },
      logging: FULL_VALKEY.logging,
      networks: { oneuptime: null },
      restart: "always",
      stop_grace_period: "30s",
    };
    const written = parsedService(
      "app",
      writtenServiceLines("app", distroless, template),
    );

    expect(written.healthcheck).toEqual({
      test: ["CMD", "/usr/local/bin/oneuptime-healthcheck"],
      interval: "15s",
      timeout: "5s",
      retries: 5,
      start_period: "30s",
    });

    expect(() => {
      writtenServiceLines(
        "valkey",
        Object.assign({}, FULL_VALKEY, {
          healthcheck: distroless.healthcheck,
        }),
        template,
      );
    }).toThrow(/CMD healthcheck/);
  });

  test("writes ClamAV under its profile, with its volume, waiting for init-secrets as every service does (#13060)", () => {
    const clamav = parsedService(
      "clamav",
      writtenServiceLines("clamav", FULL_CLAMAV, template),
    );

    expect(clamav).toEqual({
      image: FULL_CLAMAV.image,
      profiles: ["clamav"],
      restart: "always",
      stop_grace_period: "30s",
      networks: ["oneuptime"],
      depends_on: {
        "init-secrets": { condition: "service_completed_successfully" },
      },
      volumes: ["clamav:/var/lib/clamav"],
      logging: {
        driver: "json-file",
        options: { "max-size": "50m", "max-file": "3" },
      },
    });

    const written = writtenServices(
      { services: { valkey: FULL_VALKEY, clamav: FULL_CLAMAV } },
      template,
    );

    expect(written.volumes).toEqual(["valkey", "clamav"]);
    expect(written.block.startsWith(`${SERVICES_BEGIN_LINE}\n`)).toBe(true);
    expect(written.block.endsWith(`\n${SERVICES_END_LINE}`)).toBe(true);
  });

  test("stops at what it does not write of a service of the full install's, rather than leave it out", () => {
    expect(() => {
      return writtenServiceLines(
        "valkey",
        Object.assign({}, FULL_VALKEY, { ulimits: { nofile: 65535 } }),
        template,
      );
    }).toThrow(/has ulimits, which GenerateQuickstart.js does not write/);
    expect(() => {
      return writtenServiceLines(
        "valkey",
        Object.assign({}, FULL_VALKEY, {
          environment: { ONEUPTIME_SECRET: "${ONEUPTIME_SECRET}" },
        }),
        template,
      );
    }).toThrow(/add it to SECRET_FILES/);
    expect(() => {
      return writtenServiceLines(
        "clamav",
        Object.assign({}, FULL_CLAMAV, {
          volumes: [
            {
              type: "bind",
              source: "/srv/clamd.conf",
              target: "/etc/clamav/clamd.conf",
            },
          ],
        }),
        template,
      );
    }).toThrow(/writes only named volumes/);
    expect(() => {
      return writtenServiceLines(
        "clamav",
        Object.assign({}, FULL_CLAMAV, {
          logging: { driver: "syslog" },
        }),
        template,
      );
    }).toThrow(/logs otherwise/);
  });

  test("puts the written services in the place of a hand-written valkey, then in their own block", () => {
    const contents = [
      "services:",
      "  init-secrets:",
      "    image: alpine",
      "",
      "  valkey:",
      "    image: valkey",
      "    command: >-",
      "      sh -c 'exec valkey-server",
      "      --appendonly no'",
      "",
      "  app:",
      "    image: app",
      "",
    ].join("\n");
    const block = `${SERVICES_BEGIN_LINE}\n  valkey:\n    image: valkey\n${SERVICES_END_LINE}`;
    const once = withWrittenServices(contents, block);

    expect(once).toBe(
      [
        "services:",
        "  init-secrets:",
        "    image: alpine",
        "",
        block,
        "",
        "  app:",
        "    image: app",
        "",
      ].join("\n"),
    );
    expect(withWrittenServices(once, block)).toBe(once);
    expect(() => {
      return withWrittenServices("services:\n  app:\n    image: app\n", block);
    }).toThrow(/nor a valkey service/);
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

  test("its services take the written settings, and set nothing of their own but where probe-1 and its browsers find each other and the app, and the app's mark", () => {
    for (const entry of SERVICES) {
      const environment = quickstart.services[entry.service].environment;
      const anchor = quickstart[`x-${entry.anchor}`];

      expect(anchor).toBeDefined();

      // js-yaml merges the anchor in: the service's own keys are the extra ones.
      const own = Object.keys(environment).filter((name) => {
        return !(name in anchor) || environment[name] !== anchor[name];
      });

      expect({ service: entry.service, own: own.sort() }).toEqual({
        service: entry.service,
        own: (
          {
            app: [
              "CLICKHOUSE_PASSWORD_FILE",
              "DATABASE_PASSWORD_FILE",
              "ENCRYPTION_SECRET_FILE",
              "GLOBAL_RUNNER_KEY_FILE",
              "INSTALLED_WITH",
              "ONEUPTIME_SECRET_FILE",
              "REGISTER_PROBE_KEY_FILE",
              "VALKEY_PASSWORD_FILE",
            ],
            "probe-1": [
              "ONEUPTIME_URL",
              "PROBE_BROWSER_RUNNER_URL",
              "PROBE_KEY_FILE",
              "REGISTER_PROBE_KEY_FILE",
            ],
            "browser-runner": ["BIND_HOST"],
            "global-runner": ["ONEUPTIME_RUNNER_KEY_FILE"],
          }[entry.service] || []
        ).sort(),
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

  test("with nothing set, every setting of app, ingress, probe-1, browser-runner and global-runner is the full install's but those allowed", () => {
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

  test("probe-1 runs hardened as the full install's: capabilities dropped but the two it uses, the probe's seccomp profile, Chromium's sandbox on", () => {
    const theirs = renderFullInstall().config.services["probe-1"];
    const ours = renderQuickstart().config.services["probe-1"];

    expect(ours.cap_drop).toEqual(["ALL"]);
    expect(ours.cap_add).toEqual(["NET_RAW", "NET_BIND_SERVICE"]);
    expect(ours.cap_add).toEqual(theirs.cap_add);
    expect(ours.cap_drop).toEqual(theirs.cap_drop);
    // Without no-new-privileges: Docker 25 and older then keep both
    // capabilities from a program of the probe's user, and it cannot ping
    // (#17751). The image holds nothing that takes other rights
    // (ProbeImageRuntime.test.js).
    expect(ours.security_opt).toEqual([`seccomp=./${QUICKSTART_PROFILE}`]);
    expect(theirs.security_opt).toEqual([
      "seccomp=./packages/BrowserRunner/seccomp_profile.json",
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

  test("every file of the server the full install mounts in app, ingress, probe-1 and global-runner, the quickstart mounts there too, read-only (#13117)", () => {
    const theirs = renderFullInstall().config;
    const ours = renderQuickstart().config;
    const missing = [];

    for (const service of SERVICE_NAMES) {
      for (const volume of theirs.services[service].volumes || []) {
        if (volume.type !== "bind") {
          continue;
        }

        const mounted = (ours.services[service].volumes || []).find(
          (candidate) => {
            return (
              candidate.type === "bind" &&
              candidate.target === volume.target &&
              candidate.read_only === true
            );
          },
        );

        if (!mounted) {
          missing.push(`${service} ${volume.target}`);
        }
      }
    }

    expect(missing).toEqual([]);
  });

  test("every file a setting names is mounted, read-only, where each service that reads it reads it, as in the full install (#13117)", () => {
    const registry = JSON.parse(
      fs.readFileSync(
        path.join(REPO_ROOT, "Scripts", "Install", "SettingRegistry.json"),
        "utf8",
      ),
    );
    const named = registry.settings
      .filter((setting) => {
        return (
          (setting.readBy || []).includes("compose") &&
          setting.name.endsWith("_FILE")
        );
      })
      .map((setting) => {
        return setting.name;
      })
      .sort();

    // A new one needs a line in FILES_SETTINGS_NAME: where it is read.
    expect(named).toEqual(Object.keys(FILES_SETTINGS_NAME).sort());

    for (const name of named) {
      for (const value of FILES_SETTINGS_NAME[name].values) {
        // The doctor too, which its profile keeps out of `up`.
        const quickstart = renderQuickstart(
          `COMPOSE_PROFILES=doctor\n${name}=${value}\n`,
        );
        const fullInstall = renderFullInstall({ [name]: value });
        const ours = filesRead(
          quickstart.config,
          quickstart.folder,
          name,
          value,
        );
        const theirs = filesRead(fullInstall.config, REPO_ROOT, name, value);

        expect({ name, value, stderr: quickstart.stderr }).toEqual({
          name,
          value,
          stderr: "",
        });
        expect({ name, value, ours }).toEqual({
          name,
          value,
          ours: ours.map(({ reader }) => {
            return { reader, mounted: true };
          }),
        });
        // The same check holds the full install to what its guide says.
        expect({ name, value, theirs }).toEqual({
          name,
          value,
          theirs: theirs.map(({ reader }) => {
            return { reader, mounted: true };
          }),
        });

        if (name === "TRUSTED_CA_CERTIFICATES_FILE") {
          expect(
            ours.map(({ reader }) => {
              return reader;
            }),
          ).toEqual([
            "app",
            "browser-runner",
            "doctor",
            "global-runner",
            "ingress",
            "probe-1",
          ]);
        }
      }
    }
  });

  /*
   * One download still runs: a file no setting names is the probe's
   * seccomp profile, which the quickstart needs beside it anyway, and the
   * certs folder is one Docker makes. A file a setting names Docker never
   * makes, as a folder in its place: the start stops at init-secrets,
   * which every other service waits for, before any running container is
   * replaced.
   */
  test("needs no file beside it but the seccomp profile: Docker makes the certs folder, and never a file a setting names", () => {
    const { config, folder } = renderQuickstart("COMPOSE_PROFILES=doctor\n");
    const sources = new Set();

    for (const service of Object.values(config.services)) {
      for (const volume of service.volumes || []) {
        if (volume.type === "bind") {
          sources.add(path.posix.relative(folder, volume.source));
        }
      }
    }

    expect([...sources].sort()).toEqual(["certs", QUICKSTART_PROFILE]);

    const raw = yaml.load(fs.readFileSync(QUICKSTART_PATH, "utf8"));

    expect(raw["x-certs-folder"].bind).toEqual({ create_host_path: true });
    expect(raw["x-trusted-ca-certificates-file"].bind).toEqual({
      create_host_path: false,
    });
    expect(
      raw.services["init-secrets"].volumes.map((volume) => {
        return volume.target || volume;
      }),
    ).toContain("/etc/oneuptime/trusted-ca-certificates.pem");
    // The key of HOST's certificate is in the folder: the ingress alone takes it.
    expect(
      Object.keys(raw.services).filter((name) => {
        return (raw.services[name].volumes || []).some((volume) => {
          return volume.target === "/etc/oneuptime/certs";
        });
      }),
    ).toEqual(["ingress"]);
  });

  test("its Valkey runs as the full install's, with its password from the server-secrets volume, and VALKEY_APPEND_ONLY in .env turns its append-only file on (#13060)", () => {
    const theirs = renderFullInstall({ COMPOSE_PROFILES: "ha" }).config.services
      .valkey;
    const ours = renderQuickstart("COMPOSE_PROFILES=ha\n").config.services
      .valkey;
    const kept = renderQuickstart(
      "COMPOSE_PROFILES=ha\nVALKEY_APPEND_ONLY=yes\n",
    ).config.services.valkey;

    expect(ours.image).toBe(theirs.image);
    expect(ours.command.slice(0, 2)).toEqual(theirs.command.slice(0, 2));
    expect(ours.command[2]).toBe(`${READ_PASSWORD} ${theirs.command[2]}`);
    expect(theirs.command[2]).toContain(
      '--appendonly "$${VALKEY_APPEND_ONLY:-no}" --appendfsync everysec --dir /data',
    );

    const theirSettings = Object.assign({}, theirs.environment);

    delete theirSettings.VALKEY_PASSWORD;
    expect(ours.environment).toEqual(theirSettings);
    expect(ours.environment.VALKEY_APPEND_ONLY).toBe("no");
    expect(kept.environment.VALKEY_APPEND_ONLY).toBe("yes");

    const dataOf = (service) => {
      return service.volumes
        .filter((volume) => {
          return volume.type === "volume" && volume.target === "/data";
        })
        .map((volume) => {
          return volume.source;
        });
    };

    expect(dataOf(ours)).toEqual(["valkey"]);
    expect(dataOf(theirs)).toEqual(["valkey"]);
  });

  test("COMPOSE_PROFILES=clamav and CLAMAV_HOST=clamav in .env start the bundled ClamAV and point OneUptime at it, as in the full install (#13060)", () => {
    expect(renderQuickstart().config.services.clamav).toBeUndefined();

    const settings = {
      COMPOSE_PROFILES: "clamav",
      CLAMAV_HOST: "clamav",
      CLAMAV_PRIVATE_MIRROR: "https://clamav-mirror.internal.gov",
      CLAMAV_DISABLE_FRESHCLAM: "true",
    };
    const ours = renderQuickstart(
      [
        "COMPOSE_PROFILES=clamav",
        "CLAMAV_HOST=clamav",
        "CLAMAV_PRIVATE_MIRROR=https://clamav-mirror.internal.gov",
        "CLAMAV_DISABLE_FRESHCLAM=true",
        "",
      ].join("\n"),
    ).config;
    const theirs = renderFullInstall(settings).config;
    const namedVolumes = (service) => {
      return service.volumes
        .filter((volume) => {
          return volume.type === "volume";
        })
        .map((volume) => {
          return `${volume.type} ${volume.source}:${volume.target}`;
        });
    };
    const bindTargets = (service) => {
      return service.volumes
        .filter((volume) => {
          return volume.type === "bind";
        })
        .map((volume) => {
          return volume.target;
        });
    };

    expect(ours.services.clamav.image).toBe(theirs.services.clamav.image);
    expect(namedVolumes(ours.services.clamav)).toEqual(
      namedVolumes(theirs.services.clamav),
    );
    expect(namedVolumes(ours.services.clamav)).toEqual([
      "volume clamav:/var/lib/clamav",
    ]);
    expect(bindTargets(ours.services.clamav)).toEqual(
      bindTargets(theirs.services.clamav),
    );
    expect(bindTargets(ours.services.clamav)).toContain(
      "/etc/oneuptime/trusted-ca-certificates.pem",
    );
    expect(ours.services.clamav.environment).toEqual(
      theirs.services.clamav.environment,
    );
    expect(ours.services.clamav.environment.CLAMAV_PRIVATE_MIRROR).toBe(
      "https://clamav-mirror.internal.gov",
    );
    expect(ours.services.clamav.environment.CLAMAV_NO_FRESHCLAMD).toBe("true");
    expect(ours.services.app.environment.CLAMAV_HOST).toBe("clamav");
    expect(ours.volumes.clamav).toBeDefined();
    expect(
      renderQuickstart("COMPOSE_PROFILES=ha\n").config.volumes.valkey,
    ).toBeDefined();
  });
});
