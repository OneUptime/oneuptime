"use strict";

/**
 * Regression suite for Docker Compose zero-friction deployment, low-RAM OOM
 * fixes, datastore parameterization, graceful stop periods, healthchecks,
 * scale profiles, and standalone quickstart (#11754).
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  REPO_ROOT,
  configExampleSettings,
  hasDockerCompose,
  readCompose,
  renderCompose,
} = require("./Utils/ComposePorts");
const { parseXml } = require("./Utils/Xml");
const {
  withoutRegistryPrefix,
} = require("../../Scripts/Install/ImageRegistry");

const REQUIRE_DOCKER = process.env.RUN_COMPOSE_DATABASE_RUNTIME_TESTS === "1";
const describeWithCompose =
  REQUIRE_DOCKER || hasDockerCompose() ? describe : describe.skip;

function readText(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

function unescapeComposeDollars(str) {
  return str.split("$$").join("$");
}

// "15s", "20m", "1m30s" in seconds, the way Compose reads a duration.
function durationSeconds(duration) {
  const units = { h: 3600, m: 60, s: 1 };
  const parts = String(duration).match(/\d+[hms]/g);

  if (!parts || parts.join("") !== String(duration)) {
    throw new Error(`Cannot read the duration ${duration}`);
  }

  return parts.reduce((total, part) => {
    return total + Number(part.slice(0, -1)) * units[part.slice(-1)];
  }, 0);
}

function renderWithProfiles(files, profiles, extraEnv) {
  const env = Object.assign(
    { PATH: process.env.PATH, HOME: process.env.HOME || "" },
    Object.fromEntries(configExampleSettings()),
    extraEnv || {},
  );
  const args = ["compose", "--project-directory", REPO_ROOT];

  for (const file of files) {
    args.push("-f", path.join(REPO_ROOT, file));
  }

  for (const profile of profiles || []) {
    args.push("--profile", profile);
  }

  args.push("config", "--format", "json");

  const result = spawnSync("docker", args, {
    cwd: REPO_ROOT,
    env,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });

  if (result.status !== 0) {
    throw new Error(
      `docker compose config failed (${result.status}): ${result.stderr}`,
    );
  }

  return {
    config: JSON.parse(result.stdout),
    stderr: result.stderr || "",
  };
}

describe("1. Low-RAM Valkey OOM fix & REDISCLI_AUTH healthcheck", () => {
  const base = readCompose("docker-compose.base.yml");
  const lowRam = readCompose("docker-compose.low-ram.yml");

  test("valkey evaluates VALKEY_MAX_MEMORY and VALKEY_PASSWORD inside container startup via sh -c + exec", () => {
    const valkey = base.services.valkey;

    expect(valkey.environment.VALKEY_MAX_MEMORY).toBe(
      "${VALKEY_MAX_MEMORY:-2gb}",
    );
    expect(valkey.environment.VALKEY_PASSWORD).toBe(
      "${VALKEY_PASSWORD:-${REDIS_PASSWORD:-}}",
    );
    expect(valkey.command).toContain("exec valkey-server");
    expect(valkey.command).toContain(
      '--maxmemory "$${VALKEY_MAX_MEMORY:-2gb}"',
    );
    expect(valkey.command).toContain("umask 077;");
    expect(valkey.command).toContain("requirepass");
    expect(valkey.command).not.toContain("--requirepass");
    expect(lowRam.services.valkey.environment.VALKEY_MAX_MEMORY).toBe("256mb");
  });

  test("shell execution of valkey command honors container VALKEY_MAX_MEMORY=256mb over default 2gb and keeps password off argv", () => {
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-vk-cmd-"));

    try {
      const argsFile = path.join(tmpDir, "args.txt");
      const confCopy = path.join(tmpDir, "valkey.conf.copy");
      fs.writeFileSync(
        path.join(tmpDir, "valkey-server"),
        `#!/bin/sh\nfor a in "$@"; do printf '%s\\n' "$a"; done > "$ARGS_FILE"\ncp "$1" "$CONF_COPY"\n`,
        { mode: 0o755 },
      );

      // Extract the script body passed to `sh -c '...'` from docker-compose.base.yml.
      const match = base.services.valkey.command.match(/sh -c '([\s\S]+)'$/);
      expect(match).not.toBeNull();
      const containerScript = unescapeComposeDollars(match[1]);

      const run = spawnSync("sh", ["-c", containerScript], {
        encoding: "utf8",
        env: {
          PATH: `${tmpDir}${path.delimiter}${process.env.PATH}`,
          ARGS_FILE: argsFile,
          CONF_COPY: confCopy,
          VALKEY_PASSWORD: "secret-value",
          VALKEY_MAX_MEMORY: "256mb",
        },
      });

      expect(run.status).toBe(0);
      const argv = fs.readFileSync(argsFile, "utf8").trim().split("\n");
      expect(argv[0]).toBe("/tmp/valkey.conf");
      const maxmemIdx = argv.indexOf("--maxmemory");
      expect(maxmemIdx).toBeGreaterThan(-1);
      expect(argv[maxmemIdx + 1]).toBe("256mb");

      // Password must NOT appear in process argv; it is written into /tmp/valkey.conf.
      expect(argv).not.toContain("--requirepass");
      expect(argv).not.toContain("secret-value");
      expect(fs.readFileSync(confCopy, "utf8").trim()).toBe(
        'requirepass "secret-value"',
      );
    } finally {
      fs.rmSync("/tmp/valkey.conf", { force: true });
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  test("valkey healthcheck uses REDISCLI_AUTH (never -a argv) and enforces PONG", () => {
    const [kind, cmd] = base.services.valkey.healthcheck.test;
    expect(kind).toBe("CMD-SHELL");
    expect(cmd).toContain('REDISCLI_AUTH="$$VALKEY_PASSWORD"');
    expect(cmd).not.toMatch(/\s-a\s/);

    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-vk-hc-"));

    try {
      const argvLog = path.join(tmpDir, "argv.txt");
      const authLog = path.join(tmpDir, "auth.txt");
      fs.writeFileSync(
        path.join(tmpDir, "valkey-cli"),
        [
          "#!/bin/sh",
          'printf "%s\\n" "$@" > "$ARGV_LOG"',
          'printf "%s" "${REDISCLI_AUTH:-}" > "$AUTH_LOG"',
          'if [ "${STUB_EXPECTED_PASS:-}" != "${REDISCLI_AUTH:-}" ]; then',
          '  echo "NOAUTH Authentication required."',
          "  exit 0",
          "fi",
          'echo "PONG"',
        ].join("\n"),
        { mode: 0o755 },
      );

      const containerCmd = unescapeComposeDollars(cmd);

      const ok = spawnSync("sh", ["-c", containerCmd], {
        encoding: "utf8",
        env: {
          PATH: `${tmpDir}${path.delimiter}${process.env.PATH}`,
          ARGV_LOG: argvLog,
          AUTH_LOG: authLog,
          VALKEY_PASSWORD: "s3cr3t-password",
          STUB_EXPECTED_PASS: "s3cr3t-password",
        },
      });
      expect(ok.status).toBe(0);
      expect(fs.readFileSync(argvLog, "utf8").trim()).toBe("ping");
      expect(fs.readFileSync(authLog, "utf8")).toBe("s3cr3t-password");

      const badAuth = spawnSync("sh", ["-c", containerCmd], {
        encoding: "utf8",
        env: {
          PATH: `${tmpDir}${path.delimiter}${process.env.PATH}`,
          ARGV_LOG: argvLog,
          AUTH_LOG: authLog,
          VALKEY_PASSWORD: "wrong-password",
          STUB_EXPECTED_PASS: "s3cr3t-password",
        },
      });
      expect(badAuth.status).not.toBe(0);

      const emptyPass = spawnSync("sh", ["-c", containerCmd], {
        encoding: "utf8",
        env: {
          PATH: `${tmpDir}${path.delimiter}${process.env.PATH}`,
          ARGV_LOG: argvLog,
          AUTH_LOG: authLog,
          VALKEY_PASSWORD: "",
          STUB_EXPECTED_PASS: "",
        },
      });
      expect(emptyPass.status).toBe(0);
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });
});

describe("2. Parameterized Postgres & ClickHouse tuning", () => {
  const base = readCompose("docker-compose.base.yml");
  const settings = configExampleSettings();

  test("Clickhouse/config.d/memory-and-concurrency.xml uses from_env + replace=1 with defaults", () => {
    const xml = readText("Clickhouse/config.d/memory-and-concurrency.xml");
    parseXml(xml, "Clickhouse/config.d/memory-and-concurrency.xml");

    expect(xml).toContain(
      '<max_concurrent_queries from_env="CLICKHOUSE_MAX_CONCURRENT_QUERIES" replace="1">10000</max_concurrent_queries>',
    );
    expect(xml).toContain(
      '<max_server_memory_usage_to_ram_ratio from_env="CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO" replace="1">0.8</max_server_memory_usage_to_ram_ratio>',
    );
    // An absolute cap beside the ratio, 0 (none) unless npm start sets one (#12131).
    expect(xml).toContain(
      '<max_server_memory_usage from_env="CLICKHOUSE_MAX_SERVER_MEMORY_USAGE" replace="1">0</max_server_memory_usage>',
    );
    expect(xml).toContain(
      '<mark_cache_size from_env="CLICKHOUSE_MARK_CACHE_SIZE" replace="1">536870912</mark_cache_size>',
    );
    expect(xml).toContain(
      '<index_mark_cache_size from_env="CLICKHOUSE_INDEX_MARK_CACHE_SIZE" replace="1">268435456</index_mark_cache_size>',
    );
  });

  test("docker-compose.base.yml exports non-empty ClickHouse tuning defaults", () => {
    const env = base.services.clickhouse.environment;
    expect(env.CLICKHOUSE_MAX_CONCURRENT_QUERIES).toBe(
      "${CLICKHOUSE_MAX_CONCURRENT_QUERIES:-10000}",
    );
    expect(env.CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO).toBe(
      "${CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO:-0.8}",
    );
    expect(env.CLICKHOUSE_MAX_SERVER_MEMORY_USAGE).toBe(
      "${CLICKHOUSE_MAX_SERVER_MEMORY_USAGE:-0}",
    );
    expect(env.CLICKHOUSE_MARK_CACHE_SIZE).toBe(
      "${CLICKHOUSE_MARK_CACHE_SIZE:-536870912}",
    );
    expect(env.CLICKHOUSE_INDEX_MARK_CACHE_SIZE).toBe(
      "${CLICKHOUSE_INDEX_MARK_CACHE_SIZE:-268435456}",
    );
  });

  test("config.example.env documents all Postgres and ClickHouse tuning vars as empty so overlays apply", () => {
    for (const key of [
      "POSTGRES_SHM_SIZE",
      "POSTGRES_MAX_CONNECTIONS",
      "POSTGRES_SHARED_BUFFERS",
      "POSTGRES_EFFECTIVE_CACHE_SIZE",
      "POSTGRES_WORK_MEM",
      "POSTGRES_MAINTENANCE_WORK_MEM",
      "POSTGRES_AUTOVACUUM_WORK_MEM",
      "POSTGRES_AUTOVACUUM_MAX_WORKERS",
      "CLICKHOUSE_MAX_CONCURRENT_QUERIES",
      "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO",
      "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE",
      "CLICKHOUSE_MARK_CACHE_SIZE",
      "CLICKHOUSE_INDEX_MARK_CACHE_SIZE",
      "CLICKHOUSE_BACKUP_DESTINATION",
    ]) {
      expect(settings.get(key)).toBe("");
    }
    expect(settings.get("CLICKHOUSE_NATIVE_BACKUP")).toBe("false");
  });
});

describe("3 & 4. stop_grace_period, healthchecks, and depends_on ordering", () => {
  const base = readCompose("docker-compose.base.yml");
  const prod = readCompose("docker-compose.yml");

  test("datastores and the app set stop_grace_period: 60s and the other runtime services 30s", () => {
    for (const datastore of ["postgres", "clickhouse", "valkey"]) {
      expect(base.services[datastore].stop_grace_period).toBe("60s");
    }

    // The app runs every queue worker: a minute to finish their jobs (#12921).
    expect(base.services.app.stop_grace_period).toBe("60s");

    for (const service of [
      "ingress",
      "probe-1",
      "probe-2",
      "global-runner",
      "home",
      "test-server",
      "clamav",
    ]) {
      expect(base.services[service].stop_grace_period).toBe("30s");
    }
  });

  /*
   * #12921: the app's shutdown gave itself 45 seconds whatever Docker gave
   * it, and Docker killed it at 30, before its later tiers - the buffers,
   * the pools, the last telemetry - had run. Each service that runs
   * OneUptime's code now ends its shutdown 5 seconds before Docker's kill.
   */
  test("each OneUptime service's shutdown deadline is its stop_grace_period less 5 seconds", () => {
    const scale = readCompose("docker-compose.scale.yml");
    const quickstart = readCompose("compose.quickstart.yml");

    const deadlineOf = (service) => {
      const graceSeconds = Number(
        String(service.stop_grace_period).replace(/s$/, ""),
      );
      return String((graceSeconds - 5) * 1000);
    };

    const services = [
      ...[
        "app",
        "ingress",
        "probe-1",
        "probe-2",
        "global-runner",
        "home",
        "test-server",
      ].map((name) => {
        return [`docker-compose.base.yml ${name}`, base.services[name]];
      }),
      ...["worker", "critical-worker", "telemetry-writer"].map((name) => {
        return [`docker-compose.scale.yml ${name}`, scale.services[name]];
      }),
      ...["app", "ingress", "probe-1", "global-runner"].map((name) => {
        return [`compose.quickstart.yml ${name}`, quickstart.services[name]];
      }),
    ];

    for (const [label, service] of services) {
      expect([
        label,
        service.environment.GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS,
      ]).toEqual([label, deadlineOf(service)]);
    }

    expect(
      base.services.app.environment.GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS,
    ).toBe("55000");
  });

  /*
   * #17767: a SIP Voice Gateway that is stopped lets the calls in progress go
   * on. Docker killed it after 30 seconds, and with it whoever was speaking.
   */
  test("the SIP Voice Gateway is stopped only after its calls had their time", () => {
    const config = readText("rust/crates/ou-sip-gateway/src/config.rs");
    const callsGoOnFor = config.match(
      /const CALLS_GO_ON_FOR: Duration = Duration::from_secs\((\d+)\);/,
    );
    expect(callsGoOnFor).not.toBeNull();

    // After that it signs off at the PBX and ends what is left.
    expect(
      durationSeconds(base.services["sip-voice-gateway"].stop_grace_period),
    ).toBeGreaterThanOrEqual(Number(callsGoOnFor[1]) + 15);
  });

  test("app, ingress, probe-1, probe-2, and global-runner define healthchecks", () => {
    expect(base.services.app.healthcheck.test).toEqual([
      "CMD",
      "/usr/local/bin/oneuptime-healthcheck",
    ]);
    expect(base.services.ingress.environment.PORT).toBe("7851");
    expect(base.services.ingress.healthcheck.test.join(" ")).toContain(
      "/status/ready",
    );
    expect(base.services["probe-1"].healthcheck.test).toEqual([
      "CMD",
      "/usr/local/bin/oneuptime-healthcheck",
    ]);
    expect(base.services["probe-2"].healthcheck.test).toEqual([
      "CMD",
      "/usr/local/bin/oneuptime-healthcheck",
    ]);
    expect(base.services["global-runner"].healthcheck.test.join(" ")).toContain(
      "/status/live",
    );
  });

  /*
   * #12924: an upgrade's schema migrations run as the app starts, before it
   * is ready, and one may retry its lock for
   * DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS. Marked unhealthy 4.5 minutes
   * after it started, the app stopped npm run update half way: Compose had
   * already removed ingress, probe-1 and global-runner, which it starts only
   * once the app is healthy.
   */
  test("the app's health check waits as long as an upgrade's migrations may take, and still turns healthy within 15 s of being ready", () => {
    const quickstart = readCompose("compose.quickstart.yml");
    const registry = JSON.parse(
      readText("Scripts/Install/SettingRegistry.json"),
    );
    const lockRetrySetting = registry.settings.find((setting) => {
      return setting.name === "DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS";
    });

    expect(lockRetrySetting).toBeDefined();

    const lockRetrySeconds = Number(lockRetrySetting.default) / 1000;

    for (const [label, check] of [
      ["docker-compose.base.yml", base.services.app.healthcheck],
      ["compose.quickstart.yml", quickstart.services.app.healthcheck],
    ]) {
      expect({
        label,
        startPeriod: check.start_period,
        // Room for the rest of the run after one migration's whole lock wait.
        outlastsALockWait:
          durationSeconds(check.start_period) >= 2 * lockRetrySeconds,
        // The first check that passes ends the start period.
        healthyWithin15sOfReady: durationSeconds(check.interval) <= 15,
        // Docker Engine 25 and later only: OneUptime runs on 20.10 and later.
        startInterval: check.start_interval,
        // An app never ready still turns unhealthy after these.
        retries: check.retries,
      }).toEqual({
        label,
        startPeriod: "20m",
        outlastsALockWait: true,
        healthyWithin15sOfReady: true,
        startInterval: undefined,
        retries: 10,
      });
    }

    // The quickstart's health checks are written by hand: the same there.
    expect(quickstart.services.app.healthcheck).toEqual(
      base.services.app.healthcheck,
    );
  });

  test("docker-compose.yml waits for app healthy before starting ingress, probe-1, and global-runner, declaring direct dependencies only", () => {
    expect(prod.services.app.depends_on).toEqual({
      postgres: { condition: "service_healthy" },
      clickhouse: { condition: "service_started" },
    });
    expect(prod.services.valkey.profiles).toEqual(["ha"]);
    expect(prod.services.ingress.depends_on).toEqual({
      postgres: { condition: "service_healthy" },
      app: { condition: "service_healthy" },
    });
    expect(prod.services["probe-1"].depends_on).toEqual({
      app: { condition: "service_healthy" },
      ingress: { condition: "service_healthy" },
    });
    expect(prod.services["global-runner"].depends_on).toEqual({
      app: { condition: "service_healthy" },
    });

    const dev = readCompose("Scripts/Dev/docker-compose.dev.yml");
    expect(dev.services.ingress.depends_on).toEqual({
      postgres: { condition: "service_healthy" },
      app: { condition: "service_healthy" },
    });
    expect(dev.services["probe-1"].depends_on).toEqual({
      app: { condition: "service_healthy" },
      ingress: { condition: "service_healthy" },
    });
    expect(dev.services["probe-2"].depends_on).toEqual({
      app: { condition: "service_healthy" },
      ingress: { condition: "service_healthy" },
    });
    expect(dev.services["global-runner"].depends_on).toEqual({
      app: { condition: "service_healthy" },
    });
  });

  // #17777: while ClickHouse or Valkey was away, `npm start` started no server.
  test("what checks and pages waits for PostgreSQL, and not until ClickHouse or Valkey is healthy", () => {
    const scale = readCompose("docker-compose.scale.yml");
    const quickstart = readCompose("compose.quickstart.yml");

    const services = {
      app: prod.services.app,
      worker: scale.services.worker,
      "critical-worker": scale.services["critical-worker"],
      "telemetry-writer": scale.services["telemetry-writer"],
      "quickstart app": quickstart.services.app,
    };

    for (const [name, { depends_on: waitsFor }] of Object.entries(services)) {
      expect({
        name,
        postgres: waitsFor.postgres.condition,
        clickhouse: waitsFor.clickhouse.condition,
        valkey: (waitsFor.valkey || { condition: "service_started" }).condition,
      }).toEqual({
        name,
        postgres: "service_healthy",
        clickhouse: "service_started",
        valkey: "service_started",
      });
    }
  });
});

describe("5 & 6. Scale profiles and standalone quickstart structure", () => {
  /*
   * Compose merges an override's list into the file's, and before 5.6 refuses
   * the whole configuration when the same item is then in it twice. An
   * override commonly has "no-new-privileges:true", so no file here may.
   */
  test("a server whose override file sets no-new-privileges:true still starts", () => {
    for (const file of [
      "docker-compose.base.yml",
      "docker-compose.scale.yml",
      "compose.quickstart.yml",
    ]) {
      const hardened = Object.values(readCompose(file).services)
        .map((service) => {
          return service.security_opt || [];
        })
        .filter((options) => {
          return options.join(" ").includes("no-new-privileges");
        });

      expect(hardened.length).toBeGreaterThan(0);

      for (const options of hardened) {
        expect(options).toContain("no-new-privileges=true");
        expect(options).not.toContain("no-new-privileges:true");
      }
    }
  });

  const scale = readCompose("docker-compose.scale.yml");
  const quickstart = readCompose("compose.quickstart.yml");
  const helmValues = readCompose("HelmChart/Public/oneuptime/values.yaml");

  test("docker-compose.scale.yml defines worker, telemetry-writer, and pgbouncer profiles cleanly", () => {
    expect(scale.services.worker.profiles).toEqual(["worker"]);
    expect(scale.services.worker.stop_grace_period).toBe("60s");
    expect(scale.services.worker.environment.DISABLE_QUEUE_WORKERS).toBe(
      "false",
    );
    expect(scale.services.worker.environment.RECEIVES_INGRESS_TRAFFIC).toBe(
      "false",
    );
    expect(
      scale.services.worker.environment.RUN_DATABASE_MIGRATIONS_ON_BOOT,
    ).toBe("false");

    // The critical queues' own workers (#12914): those queues alone, whatever config.env's WORKER_QUEUES says.
    const critical = scale.services["critical-worker"];
    expect(critical.profiles).toEqual(["critical-worker"]);
    expect(critical.extends).toEqual({
      file: "./docker-compose.base.yml",
      service: "app",
    });
    // As long as the worker's, to finish its jobs as it stops (#12921).
    expect(critical.stop_grace_period).toBe("60s");
    expect(critical.deploy.replicas).toBe("${CRITICAL_WORKER_REPLICAS:-2}");
    expect(critical.environment).toEqual(
      expect.objectContaining({
        APP_ROLE: "critical-worker",
        WORKER_QUEUES: "critical",
        DISABLE_QUEUE_WORKERS: "false",
        RECEIVES_INGRESS_TRAFFIC: "false",
        RUN_DATABASE_MIGRATIONS_ON_BOOT: "false",
      }),
    );
    expect(critical.healthcheck.test).toEqual([
      "CMD",
      "/usr/local/bin/oneuptime-healthcheck",
    ]);

    expect(scale.services["telemetry-writer"].profiles).toEqual([
      "telemetry-writer",
    ]);
    expect(scale.services["telemetry-writer"].stop_grace_period).toBe("60s");
    expect(
      scale.services["telemetry-writer"].environment.DISABLE_QUEUE_WORKERS,
    ).toBe("true");
    expect(
      scale.services["telemetry-writer"].environment.TELEMETRY_WRITER_URL,
    ).toBe("");
    expect(
      scale.services["telemetry-writer"].environment
        .RUN_DATABASE_MIGRATIONS_ON_BOOT,
    ).toBe("false");

    const pgb = scale.services.pgbouncer;
    expect(pgb.profiles).toEqual(["pgbouncer"]);
    expect(pgb.stop_grace_period).toBe("30s");
    expect(pgb.ports).toBeUndefined();
    expect(withoutRegistryPrefix(pgb.image)).toBe(
      `${helmValues.pgbouncer.image.repository}:${helmValues.pgbouncer.image.tag}`,
    );
    expect(pgb.command.join(" ")).toContain(
      `ignore_startup_parameters = ${helmValues.pgbouncer.ignoreStartupParameters}`,
    );
    expect(pgb.healthcheck.test.join(" ")).toContain("6432");
  });

  test("compose.quickstart.yml needs no clone: no file of the repository mounted, the probe's seccomp profile its one other file, and embedded valid ClickHouse XML configs", () => {
    const raw = readText("compose.quickstart.yml");

    /*
     * No bind mount of the repository's files (e.g., ./Clickhouse/...,
     * ./packages/...) anywhere. The certs folder, which Docker makes, and
     * the file TRUSTED_CA_CERTIFICATES_FILE names are mounted from the
     * quickstart's folder (#13117; ComposeQuickstartParity.test.js).
     */
    expect(raw).not.toMatch(/-\s+\.\/[^\s]+:/);
    expect(raw).not.toMatch(/seccomp=\.\/packages\//);

    /*
     * The one file it reads from its folder is the probe's seccomp profile,
     * downloaded beside it (#12838; ComposeQuickstartParity.test.js).
     */
    expect([...new Set(raw.match(/seccomp=\S+/g))]).toEqual([
      "seccomp=./compose.quickstart.seccomp.json",
    ]);
    expect(raw).not.toMatch(/^\s*(?:file|env_file):/m);

    // Embedded ClickHouse configs match the repo's XML drop-ins and parse cleanly.
    const configNames = [
      "clickhouse_cluster",
      "clickhouse_logger",
      "clickhouse_system_log_ttl",
      "clickhouse_memory_and_concurrency",
      "clickhouse_distributed_insert_tuning",
    ];
    for (const name of configNames) {
      expect(quickstart.configs[name]).toBeDefined();
      expect(typeof quickstart.configs[name].content).toBe("string");
      parseXml(
        quickstart.configs[name].content,
        `compose.quickstart.yml:${name}`,
      );
    }

    // Secrets are auto-generated and split into least-privilege per-service volumes.
    expect(quickstart.services["init-secrets"]).toBeDefined();
    expect(quickstart.services["init-secrets"].restart).toBe("no");
    expect(
      quickstart.services.postgres.environment.POSTGRES_PASSWORD_FILE,
    ).toBe("/run/oneuptime-secrets/DATABASE_PASSWORD");
    expect(quickstart.services.postgres.volumes).toContain(
      "postgres-secrets:/run/oneuptime-secrets:ro",
    );
    expect(quickstart.services.clickhouse.volumes).toContain(
      "clickhouse-secrets:/run/oneuptime-secrets:ro",
    );
    expect(quickstart.services.valkey.volumes).toContain(
      "valkey-secrets:/run/oneuptime-secrets:ro",
    );
    expect(quickstart.services.ingress.volumes).toContain(
      "ingress-secrets:/run/oneuptime-secrets:ro",
    );
    const ingressCommand = quickstart.services.ingress.command.join(" ");
    for (const forbidden of [
      "CLICKHOUSE_PASSWORD",
      "VALKEY_PASSWORD",
      "REDIS_PASSWORD",
      "REGISTER_PROBE_KEY",
      "GLOBAL_RUNNER_KEY",
    ]) {
      expect(ingressCommand).not.toContain(forbidden);
    }
    // The probe and the runner: separate per-agent secret volumes, plus the file of certificate authorities (#13117).
    expect(quickstart.services["probe-1"].volumes).toEqual([
      "agent-secrets:/run/oneuptime-agent-secrets:ro",
      "browser-runner-key:/run/oneuptime-browser-runner",
      quickstart["x-trusted-ca-certificates-file"],
    ]);
    expect(quickstart.services["global-runner"].volumes).toEqual([
      "runner-secrets:/run/oneuptime-runner-secrets:ro",
      quickstart["x-trusted-ca-certificates-file"],
    ]);
    expect(quickstart.services["global-runner"].cap_drop).toEqual(["ALL"]);
    expect(quickstart.services["global-runner"].cap_add).toEqual([
      "SETUID",
      "SETGID",
      "KILL",
    ]);
    expect(quickstart.services["global-runner"].security_opt).toBeUndefined();
    expect(quickstart.services.app.cap_drop).toEqual(["ALL"]);
    expect(quickstart.services.app.security_opt).toEqual([
      "no-new-privileges=true",
    ]);
    expect(quickstart.services.ingress.cap_drop).toEqual(["ALL"]);
    expect(quickstart.services.ingress.cap_add).toEqual([
      "CHOWN",
      "DAC_OVERRIDE",
      "SETUID",
      "SETGID",
    ]);
    expect(quickstart.services.ingress.security_opt).toEqual([
      "no-new-privileges=true",
    ]);

    // No datastore ports published; all services define stop_grace_period and healthchecks.
    for (const ds of ["postgres", "clickhouse", "valkey"]) {
      expect(quickstart.services[ds].ports).toBeUndefined();
      expect(quickstart.services[ds].stop_grace_period).toBe("60s");
      expect(quickstart.services[ds].healthcheck).toBeDefined();
    }
    for (const svc of [
      "app",
      "ingress",
      "probe-1",
      "browser-runner",
      "global-runner",
    ]) {
      expect(quickstart.services[svc].stop_grace_period).toBe(
        svc === "app" ? "60s" : "30s",
      );
      expect(quickstart.services[svc].healthcheck).toBeDefined();
    }
    expect(quickstart.services.valkey.healthcheck.test.join(" ")).toContain(
      "REDISCLI_AUTH=",
    );
    expect(quickstart.services.valkey.healthcheck.test.join(" ")).not.toMatch(
      /\s-a\s/,
    );
  });
});

describeWithCompose(
  "Rendered Compose validation via `docker compose config`",
  () => {
    test("default stack renders cleanly with parameterized Postgres/ClickHouse defaults and custom overrides", () => {
      const renderedDefault = renderCompose(["docker-compose.yml"]);
      const pgCmdDefault = renderedDefault.services.postgres.command.join(" ");

      expect(pgCmdDefault).toContain("max_connections=500");
      expect(pgCmdDefault).toContain("shared_buffers=256MB");
      expect(pgCmdDefault).toContain("effective_cache_size=3GB");
      expect(pgCmdDefault).toContain("work_mem=4MB");
      expect(pgCmdDefault).toContain("maintenance_work_mem=128MB");
      expect(pgCmdDefault).toContain("autovacuum_work_mem=128MB");
      expect(pgCmdDefault).toContain("autovacuum_max_workers=4");

      const renderedCustom = renderCompose(["docker-compose.yml"], {
        POSTGRES_SHARED_BUFFERS: "2GB",
        POSTGRES_MAX_CONNECTIONS: "800",
        CLICKHOUSE_MARK_CACHE_SIZE: "2147483648",
      });
      const pgCmdCustom = renderedCustom.services.postgres.command.join(" ");
      expect(pgCmdCustom).toContain("shared_buffers=2GB");
      expect(pgCmdCustom).toContain("max_connections=800");
      expect(
        renderedCustom.services.clickhouse.environment
          .CLICKHOUSE_MARK_CACHE_SIZE,
      ).toBe("2147483648");
    });

    test("low-ram stack renders cleanly with low-RAM Postgres, ClickHouse, and Valkey 256mb even with config.example.env exported", () => {
      const { config, stderr } = renderWithProfiles(
        ["docker-compose.yml", "docker-compose.low-ram.yml"],
        ["ha"],
      );

      expect(stderr).toBe("");
      expect(config.services.valkey.environment.VALKEY_MAX_MEMORY).toBe(
        "256mb",
      );
      expect(config.services.postgres.command.join(" ")).toContain(
        "shared_buffers=128MB",
      );
      expect(config.services.postgres.command.join(" ")).toContain(
        "effective_cache_size=384MB",
      );
      expect(config.services.postgres.command.join(" ")).toContain(
        "max_connections=100",
      );
      expect(config.services.postgres.command.join(" ")).toContain(
        "autovacuum_work_mem=32MB",
      );
      expect(config.services.postgres.command.join(" ")).toContain(
        "autovacuum_max_workers=2",
      );
      expect(
        config.services.clickhouse.environment.CLICKHOUSE_MARK_CACHE_SIZE,
      ).toBe("67108864");
      expect(
        config.services.clickhouse.environment.CLICKHOUSE_INDEX_MARK_CACHE_SIZE,
      ).toBe("33554432");
      expect(
        config.services.clickhouse.environment
          .CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO,
      ).toBe("0.7");
    });

    test("scale stack renders cleanly with worker, critical-worker, telemetry-writer, and pgbouncer profiles enabled and zero warnings", () => {
      const { config, stderr } = renderWithProfiles(
        ["docker-compose.yml", "docker-compose.scale.yml"],
        ["worker", "critical-worker", "telemetry-writer", "pgbouncer"],
        { WORKER_QUEUES: "-critical" },
      );

      expect(stderr).toBe("");
      expect(config.services.worker).toBeDefined();
      // The app and the workers leave the critical queues to the critical workers (#12914).
      expect(config.services.app.environment.WORKER_QUEUES).toBe("-critical");
      expect(config.services.worker.environment.WORKER_QUEUES).toBe(
        "-critical",
      );
      expect(config.services["critical-worker"].environment.WORKER_QUEUES).toBe(
        "critical",
      );
      expect(config.services["critical-worker"].environment.APP_ROLE).toBe(
        "critical-worker",
      );
      expect(config.services["critical-worker"].deploy.replicas).toBe(2);
      expect(config.services["telemetry-writer"]).toBeDefined();
      expect(config.services.pgbouncer).toBeDefined();
      expect(config.services.postgres.command.join(" ")).toContain(
        "shared_buffers=1GB",
      );
      expect(config.services.postgres.command.join(" ")).toContain(
        "effective_cache_size=6GB",
      );
      expect(
        config.services.clickhouse.environment.CLICKHOUSE_MARK_CACHE_SIZE,
      ).toBe("1073741824");
      expect(config.services.valkey.environment.VALKEY_MAX_MEMORY).toBe("4gb");
    });

    test("compose.quickstart.yml renders cleanly from an isolated empty directory with zero .env and zero warnings", () => {
      const tmpDir = fs.mkdtempSync(
        path.join(os.tmpdir(), "oneuptime-qs-cfg-"),
      );

      try {
        const target = path.join(tmpDir, "compose.quickstart.yml");
        fs.copyFileSync(path.join(REPO_ROOT, "compose.quickstart.yml"), target);

        const result = spawnSync(
          "docker",
          ["compose", "-f", target, "config", "--format", "json"],
          {
            cwd: tmpDir,
            env: { PATH: process.env.PATH, HOME: process.env.HOME || "" },
            encoding: "utf8",
            maxBuffer: 64 * 1024 * 1024,
          },
        );

        expect({ status: result.status, stderr: result.stderr }).toEqual({
          status: 0,
          stderr: "",
        });

        const rendered = JSON.parse(result.stdout);
        expect(Object.keys(rendered.services).sort()).toEqual([
          "app",
          "browser-runner",
          "clickhouse",
          "global-runner",
          "ingress",
          "init-secrets",
          "postgres",
          "probe-1",
        ]);
        expect(Object.keys(rendered.configs).sort()).toEqual([
          "clickhouse_cluster",
          "clickhouse_distributed_insert_tuning",
          "clickhouse_logger",
          "clickhouse_memory_and_concurrency",
          "clickhouse_shutdown",
          "clickhouse_system_log_ttl",
        ]);
      } finally {
        fs.rmSync(tmpDir, { recursive: true, force: true });
      }
    });
  },
);
