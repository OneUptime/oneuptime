"use strict";

/**
 * The bundled ClickHouse's health check, which Docker runs every ten seconds
 * for as long as the container runs (#12143).
 *
 * It used to be `clickhouse-client --query 'SELECT 1'`: a start of the whole
 * ClickHouse binary in client mode, a login and a query, which the server
 * also writes to system.query_log (two rows a check, 17,280 a day). Measured
 * on clickhouse/clickhouse-server:26.7.38.18, run as Docker runs a check
 * (docker exec, 30 checks each, the idle server's own 58 ms of CPU a second
 * taken off): 91-95 ms of the container's CPU and 173-183 ms a check. Now it
 * asks the server's own /ping over HTTP, as Helm's probes do: 28-44 ms of CPU
 * and 104-124 ms a check, no login, nothing in query_log. While the image
 * creates its database on a first start, the temporary server it runs listens
 * on 127.0.0.1, where both checks reach it alike.
 *
 *   - Both compose files run it the same way, without a shell, with the
 *     timing they had, and the files that extend the base take it unchanged.
 *   - Nothing the compose ClickHouse loads moves its HTTP port off the
 *     image's 8123.
 *   - With RUN_COMPOSE_DATABASE_RUNTIME_TESTS=1 (Ops Config Test), the
 *     ClickHouse docker-compose.yml runs comes up healthy on it, each check
 *     that passed printed /ping's answer, and system.query_log holds no
 *     `SELECT 1`. The check it replaced leaves two rows a check there.
 */

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  REPO_ROOT,
  hasDockerCompose,
  readCompose,
  renderCompose,
} = require("./Utils/ComposePorts");
const ReplacePlaceholderSecrets = require("../../Scripts/Install/ReplacePlaceholderSecrets");

const CHECK = [
  "CMD",
  "wget",
  "-q",
  "-O",
  "-",
  "http://127.0.0.1:8123/ping",
  "http://127.0.0.1:9182/ready",
];
const TIMING = {
  interval: "10s",
  timeout: "5s",
  retries: 5,
  start_period: "15s",
};

const base = readCompose("docker-compose.base.yml");
const quickstart = readCompose("compose.quickstart.yml");

describe("the check as the compose files write it", () => {
  test.each([
    ["docker-compose.base.yml", base],
    ["compose.quickstart.yml", quickstart],
  ])(
    "%s asks the server's /ping over HTTP, with the timing it had",
    (_file, compose) => {
      const { test: check, ...timing } =
        compose.services.clickhouse.healthcheck;

      expect(check).toEqual(CHECK);
      expect(timing).toEqual(TIMING);
    },
  );

  test.each([
    ["docker-compose.base.yml", base],
    ["compose.quickstart.yml", quickstart],
  ])(
    "%s starts no clickhouse-client and reads no password for it",
    (_file, compose) => {
      const check = compose.services.clickhouse.healthcheck.test.join(" ");

      expect(check).not.toContain("clickhouse-client");
      expect(check).not.toContain("SELECT");
      expect(check).not.toContain("PASSWORD");
    },
  );

  test.each(["docker-compose.yml", "Scripts/Dev/docker-compose.dev.yml"])(
    "%s takes the check from docker-compose.base.yml, and does not replace it",
    (file) => {
      const clickhouse = readCompose(file).services.clickhouse;

      expect(clickhouse.extends.service).toBe("clickhouse");
      expect(clickhouse.healthcheck).toBeUndefined();
    },
  );

  test("Helm's probes ask the same /ping", () => {
    const statefulSet = fs.readFileSync(
      path.join(
        REPO_ROOT,
        "HelmChart",
        "Public",
        "oneuptime",
        "templates",
        "clickhouse-statefulset.yaml",
      ),
      "utf8",
    );

    expect(statefulSet).toContain("path: /ping");
  });
});

describe("the port the check asks", () => {
  // What a compose ClickHouse loads besides the image's own configuration.
  function baseConfigFiles() {
    return base.services.clickhouse.volumes
      .filter((volume) => {
        return typeof volume === "string" && volume.startsWith("./Clickhouse/");
      })
      .map((volume) => {
        return fs.readFileSync(
          path.join(REPO_ROOT, volume.split(":")[0]),
          "utf8",
        );
      });
  }

  function quickstartConfigFiles() {
    return quickstart.services.clickhouse.configs.map((config) => {
      return quickstart.configs[config.source].content;
    });
  }

  test.each([
    ["docker-compose.base.yml", baseConfigFiles],
    ["compose.quickstart.yml", quickstartConfigFiles],
  ])(
    "nothing %s gives ClickHouse moves its HTTP port off the image's 8123, or where it listens",
    (_file, configFiles) => {
      const files = configFiles();

      expect(files.length).toBeGreaterThan(0);
      for (const contents of files) {
        expect(contents).not.toMatch(/<http_port>|<listen_host>/);
      }
    },
  );

  test.each([
    [
      "Clickhouse/config.d/cluster.xml",
      () => {
        return fs.readFileSync(
          path.join(REPO_ROOT, "Clickhouse", "config.d", "cluster.xml"),
          "utf8",
        );
      },
    ],
    [
      "compose.quickstart.yml clickhouse_cluster",
      () => {
        return quickstart.configs.clickhouse_cluster.content;
      },
    ],
  ])(
    "%s enables only the embedded Keeper /ready endpoint on port 9182",
    (_label, readCluster) => {
      const xml = readCluster();

      expect(xml).toContain("<http_control>");
      expect(xml).toContain("<port>9182</port>");
      expect(xml).toContain("<endpoint>/ready</endpoint>");
      expect(xml).toContain("<type>ready</type>");
      // Least privilege: do not mount dashboard, commands, storage or jemalloc.
      for (const disallowed of [
        "<type>dashboard</type>",
        "<type>commands</type>",
        "<type>storage</type>",
        "<type>jemalloc</type>",
        "<defaults",
      ]) {
        expect(xml).not.toContain(disallowed);
      }
    },
  );
});

const REQUIRE_DOCKER = process.env.RUN_COMPOSE_DATABASE_RUNTIME_TESTS === "1";
const describeWithCompose =
  REQUIRE_DOCKER || hasDockerCompose() ? describe : describe.skip;

describeWithCompose("the check as Compose renders the stack", () => {
  test.each([
    "docker-compose.yml",
    "Scripts/Dev/docker-compose.dev.yml",
    "compose.quickstart.yml",
  ])("%s", (file) => {
    const { test: check, ...timing } = renderCompose([file]).services.clickhouse
      .healthcheck;

    expect(check).toEqual(CHECK);
    expect(timing).toEqual(TIMING);
  });
});

const describeRuntime = REQUIRE_DOCKER ? describe : describe.skip;

describeRuntime("the ClickHouse docker-compose.yml runs, for real", () => {
  jest.setTimeout(10 * 60 * 1000);

  const project = `oneuptime-ops-clickhouse-check-${process.pid}-${crypto
    .randomBytes(3)
    .toString("hex")}`;
  const TEMPLATE = fs.readFileSync(
    path.join(REPO_ROOT, "config.example.env"),
    "utf8",
  );
  let directory;
  let settings;
  let health;
  let selectOnes;

  function compose(args) {
    const result = spawnSync(
      "docker",
      [
        "compose",
        "--project-directory",
        REPO_ROOT,
        "-f",
        path.join(REPO_ROOT, "docker-compose.yml"),
        ...args,
      ],
      {
        cwd: REPO_ROOT,
        encoding: "utf8",
        maxBuffer: 64 * 1024 * 1024,
        timeout: 8 * 60 * 1000,
        env: { ...process.env, ...Object.fromEntries(settings) },
      },
    );

    return {
      status: result.status,
      stdout: result.stdout || "",
      output: `${result.stdout || ""}${result.stderr || ""}`,
    };
  }

  function query(sql) {
    const result = compose([
      "exec",
      "-T",
      "clickhouse",
      "clickhouse-client",
      "--user",
      settings.get("CLICKHOUSE_USER") || "default",
      "--password",
      settings.get("CLICKHOUSE_PASSWORD"),
      "--query",
      sql,
    ]);

    if (result.status !== 0) {
      throw new Error(`${sql} failed: ${result.output}`);
    }
    return result.stdout.trim();
  }

  beforeAll(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-ops-ch-"));
    // config.env as the README copies it; npm start exports it.
    settings = ReplacePlaceholderSecrets.readSettings(
      `${TEMPLATE}\nCOMPOSE_PROJECT_NAME=${project}\n`,
    );

    const up = compose([
      "up",
      "-d",
      "--wait",
      "--wait-timeout",
      "300",
      "clickhouse",
    ]);
    if (up.status !== 0) {
      throw new Error(`compose up failed: ${up.output}`);
    }
    const id = compose(["ps", "-q", "clickhouse"]).stdout.trim();
    const inspected = spawnSync(
      "docker",
      ["inspect", "-f", "{{json .State.Health}}", id],
      { encoding: "utf8" },
    );
    health = JSON.parse(inspected.stdout);

    query("SYSTEM FLUSH LOGS");
    selectOnes = query(
      "SELECT count() FROM system.query_log WHERE query = 'SELECT 1'",
    );
  });

  afterAll(() => {
    if (settings) {
      compose(["down", "-v", "--remove-orphans"]);
    }
    if (directory) {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("it comes up healthy on /ping's answer", () => {
    expect(health.Status).toBe("healthy");
    /*
     * A check before the server listens fails (wget's 4), inside
     * start_period; every one that passed read the answer.
     */
    const passed = health.Log.filter((check) => {
      return check.ExitCode === 0;
    });
    expect(passed.length).toBeGreaterThan(0);
    expect(health.Log[health.Log.length - 1].ExitCode).toBe(0);
    for (const check of passed) {
      expect(check.Output.startsWith("Ok.\n")).toBe(true);
      const keeperStatus = JSON.parse(check.Output.slice("Ok.\n".length));
      expect(keeperStatus.status).toBe("ok");
      expect(keeperStatus.details.hasLeader).toBe(true);
    }
  });

  test("its checks leave nothing in system.query_log", () => {
    expect(selectOnes).toBe("0");
  });
});
