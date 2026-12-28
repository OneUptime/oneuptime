"use strict";

/**
 * The ClickHouse and Valkey docker-compose.yml runs, keeping to the memory
 * limits npm start writes into config.env, for real (#12131).
 *
 * On a server where Docker has less than 16 GB, npm start sizes a limit for
 * each service (Scripts/Install/MemoryBudget.js): ClickHouse's in bytes,
 * CLICKHOUSE_MAX_SERVER_MEMORY_USAGE, which its config drop-in
 * (Clickhouse/config.d/memory-and-concurrency.xml) reads as
 * max_server_memory_usage beside the ratio it had, and Valkey's maxmemory.
 * This starts both from docker-compose.yml with config.env as npm start
 * leaves it on an 8 GB server, then as config.example.env ships it, which a
 * server of 16 GB or more keeps:
 *
 *   - ClickHouse keeps to the smaller of the cap and its share of the
 *     memory it sees, and to its share alone with the setting empty;
 *   - Valkey's maxmemory is the sized 448mb, and 2gb with the setting empty.
 *
 * Needs Docker, and pulls the ClickHouse and Valkey images docker-compose.yml
 * runs. Ops Config Test runs it with RUN_COMPOSE_DATABASE_RUNTIME_TESTS=1;
 * without it the suite is skipped. The project has a name of its own and is
 * removed with its volume; neither datastore publishes a port.
 */

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const { REPO_ROOT } = require("./Utils/ComposePorts");
const { sizeMemoryBudget } = require("../../Scripts/Install/MemoryBudget");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");

const RUN = process.env.RUN_COMPOSE_DATABASE_RUNTIME_TESTS === "1";
const describeRuntime = RUN ? describe : describe.skip;

const EIGHT_GB_SERVER = 8.1 * 1000 * 1000 * 1000;
const MEBIBYTE = 1024 * 1024;
const TEMPLATE = fs.readFileSync(
  path.join(REPO_ROOT, "config.example.env"),
  "utf8",
);

jest.setTimeout(10 * 60 * 1000);

function docker(args, options) {
  const result = spawnSync("docker", args, {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    timeout: 8 * 60 * 1000,
    ...(options || {}),
  });

  return {
    status: result.status,
    stdout: result.stdout || "",
    stderr: result.stderr || "",
    output: `${result.stdout || ""}${result.stderr || ""}`,
  };
}

describeRuntime(
  "ClickHouse and Valkey from docker-compose.yml keep to the limits in config.env",
  () => {
    const project = `oneuptime-ops-memory-${process.pid}-${crypto
      .randomBytes(3)
      .toString("hex")}`;
    let directory;
    let configFile;
    const sized = {};
    const shipped = {};

    // config.env as `npm start` exports it, over this process's environment.
    function env() {
      return {
        ...process.env,
        ...Object.fromEntries(
          readSettings(fs.readFileSync(configFile, "utf8")),
        ),
      };
    }

    function compose(args) {
      return docker(
        [
          "compose",
          "--project-directory",
          REPO_ROOT,
          "-f",
          path.join(REPO_ROOT, "docker-compose.yml"),
          ...args,
        ],
        { cwd: REPO_ROOT, env: env() },
      );
    }

    function startWith(config) {
      fs.writeFileSync(
        configFile,
        `${config}\nCOMPOSE_PROJECT_NAME=${project}\n`,
      );

      const up = compose([
        "up",
        "-d",
        "--wait",
        "--wait-timeout",
        "300",
        "clickhouse",
        "valkey",
      ]);

      if (up.status !== 0) {
        throw new Error(`compose up failed: ${up.output}`);
      }
    }

    function read() {
      const settings = readSettings(fs.readFileSync(configFile, "utf8"));
      const clickhouse = compose([
        "exec",
        "-T",
        "clickhouse",
        "clickhouse-client",
        "--user",
        "default",
        "--password",
        settings.get("CLICKHOUSE_PASSWORD"),
        "--query",
        "SELECT value FROM system.server_settings WHERE name = 'max_server_memory_usage'",
      ]);
      const valkey = compose([
        "exec",
        "-T",
        "valkey",
        "valkey-cli",
        "--no-auth-warning",
        "-a",
        settings.get("VALKEY_PASSWORD"),
        "CONFIG",
        "GET",
        "maxmemory",
      ]);

      if (clickhouse.status !== 0 || valkey.status !== 0) {
        throw new Error(
          `reading the limits failed: ${clickhouse.output}${valkey.output}`,
        );
      }

      return {
        clickhouse: Number(clickhouse.stdout.trim()),
        valkey: Number(valkey.stdout.trim().split("\n").pop()),
      };
    }

    beforeAll(() => {
      directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-ops-mem-"));
      configFile = path.join(directory, "config.env");

      startWith(sizeMemoryBudget(TEMPLATE, EIGHT_GB_SERVER).contents);
      Object.assign(sized, read());

      startWith(TEMPLATE);
      Object.assign(shipped, read());
    });

    afterAll(() => {
      if (configFile && fs.existsSync(configFile)) {
        compose(["down", "-v", "--remove-orphans"]);
      }
      docker(["volume", "rm", "-f", `${project}_clickhouse`]);
      docker(["network", "rm", `${project}_oneuptime`]);
      if (directory) {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    });

    test("ClickHouse keeps to the smaller of npm start's cap and its share of the memory", () => {
      const cap = 2560 * MEBIBYTE;

      expect(shipped.clickhouse).toBeGreaterThan(0);
      expect(sized.clickhouse).toBe(Math.min(cap, shipped.clickhouse));
    });

    test("Valkey's maxmemory is npm start's 448mb, and 2gb with the setting empty", () => {
      expect(sized.valkey).toBe(448 * MEBIBYTE);
      expect(shipped.valkey).toBe(2048 * MEBIBYTE);
    });
  },
);
