"use strict";

/**
 * The ingress image starts, and stays up, within docker-compose.low-ram.yml's
 * memory limit, for real (#12494).
 *
 * The overlay held the ingress to 256m, which the ingress could not start
 * in: the kernel killed it within seconds of every start, and every request
 * to OneUptime failed while it restarted. Nothing had run the image under
 * the limit. This starts it as the overlay does - its environment, memory
 * limit and sysctls as `docker compose config` renders them for
 * docker-compose.yml with the overlay - against a PostgreSQL of its own,
 * and checks that:
 *
 *   - /status/ready answers, asked as the Compose healthcheck asks it;
 *   - a minute later it still runs and still answers, and the kernel killed
 *     no process of it (the cgroup's memory.events), not even an nginx
 *     worker that nginx would have started again;
 *   - nginx runs the two workers the overlay holds it to.
 *
 * Without swap: the container may use no more memory than its limit, so a
 * server without swap, as many are, runs it the same.
 *
 * In a stack the App applies the schema and the ingress waits for it
 * (SchemaMigrationWait). Here the image applies it first, in a run of its
 * own without the limit (RUN_DATABASE_MIGRATIONS_ON_BOOT=true), so the run
 * under the limit starts as it does in a stack.
 *
 * Needs Docker, the image, and the PostgreSQL image docker-compose.yml
 * runs. The Build workflow's ingress job builds the image on every release
 * and runs this with RUN_INGRESS_IMAGE_RUNTIME_TESTS=1
 * INGRESS_IMAGE=oneuptime-nginx:ci; without RUN_INGRESS_IMAGE_RUNTIME_TESTS
 * the suite is skipped. Locally:
 *
 *   RUN_INGRESS_IMAGE_RUNTIME_TESTS=1 INGRESS_IMAGE=oneuptime/nginx:release npx jest IngressLowRamRuntime
 *
 * Its containers and network have names of their own, which
 * OPS_RUNTIME_NAME_PREFIX (default oneuptime-ops) starts, and are removed
 * with PostgreSQL's volume.
 */

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const yaml = require("js-yaml");
const { spawnSync } = require("child_process");
const { REPO_ROOT, renderCompose } = require("./Utils/ComposePorts");

const RUN = process.env.RUN_INGRESS_IMAGE_RUNTIME_TESTS === "1";
// The tag the Build workflow's ingress job gives the image it built.
const CI_IMAGE = "oneuptime-nginx:ci";
const IMAGE = process.env.INGRESS_IMAGE || CI_IMAGE;
const NAME_PREFIX = process.env.OPS_RUNTIME_NAME_PREFIX || "oneuptime-ops";
const describeRuntime = RUN ? describe : describe.skip;

const LOW_RAM_STACK = ["docker-compose.yml", "docker-compose.low-ram.yml"];
const MEBIBYTE = 1024 * 1024;
const READY_TIMEOUT_MS = 8 * 60 * 1000;
const SETTLE_MS = 60 * 1000;

jest.setTimeout(2 * READY_TIMEOUT_MS + SETTLE_MS + 4 * 60 * 1000);

describe("the Build workflow runs these checks", () => {
  test("its ingress job runs the suite on the image it built, with Node.js and the Ops tests' packages installed first", () => {
    const job = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, ".github", "workflows", "build.yml"),
        "utf8",
      ),
    ).jobs["docker-build-nginx"];
    const steps = job.steps.map((step) => {
      return {
        uses: step.uses || "",
        command: [step.run, step.with && step.with.command]
          .filter(Boolean)
          .join("\n"),
        workingDirectory: (step.with && step.with["working-directory"]) || "",
      };
    });
    const indexOf = (predicate) => {
      return steps.findIndex(predicate);
    };
    const build = indexOf((step) => {
      return (
        step.command.includes("docker build") &&
        step.command.includes(`-t ${CI_IMAGE} `)
      );
    });
    const node = indexOf((step) => {
      return step.uses.startsWith("actions/setup-node@");
    });
    const install = indexOf((step) => {
      return (
        step.uses === "./.github/actions/npm-install" &&
        step.workingDirectory === "Tests/Ops"
      );
    });
    const runtime = indexOf((step) => {
      return (
        step.command.includes("RUN_INGRESS_IMAGE_RUNTIME_TESTS=1") &&
        step.command.includes(`INGRESS_IMAGE=${CI_IMAGE} `) &&
        step.command.includes("IngressLowRamRuntime")
      );
    });

    expect(build).toBeGreaterThanOrEqual(0);
    expect(node).toBeGreaterThanOrEqual(0);
    expect(install).toBeGreaterThan(node);
    expect(runtime).toBeGreaterThan(build);
    expect(runtime).toBeGreaterThan(install);
  });
});

function docker(args, options) {
  const result = spawnSync("docker", args, {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    timeout: READY_TIMEOUT_MS,
    ...(options || {}),
  });

  return {
    status: result.status,
    stdout: result.stdout || "",
    stderr: result.stderr || "",
    output: `${result.stdout || ""}${result.stderr || ""}`,
  };
}

function sleep(milliseconds) {
  return new Promise((resolve) => {
    setTimeout(resolve, milliseconds);
  });
}

// Runs docker, and throws with what it said when it fails.
function run(args) {
  const result = docker(args);

  if (result.status !== 0) {
    throw new Error(
      `docker ${args.join(" ")} failed (${result.status}):\n${result.output}`,
    );
  }

  return result.stdout;
}

// Writes `environment` as a file for `docker run --env-file`.
function writeEnvFile(file, environment) {
  fs.writeFileSync(
    file,
    `${Object.entries(environment)
      .map(([name, value]) => {
        return `${name}=${value === null || value === undefined ? "" : value}`;
      })
      .join("\n")}\n`,
  );
}

describeRuntime(
  "the ingress image under docker-compose.low-ram.yml's limit",
  () => {
    const suffix = `${process.pid}-${crypto.randomBytes(3).toString("hex")}`;
    const network = `${NAME_PREFIX}-ingress-lowram-${suffix}`;
    const postgres = `${network}-postgres`;
    const migrate = `${network}-migrate`;
    const ingress = `${network}-ingress`;
    let directory;
    let readyCommand;
    let limitBytes;
    let readings;

    // State, as `docker inspect` gives it, of a container.
    function stateOf(name) {
      return JSON.parse(run(["inspect", "--format", "{{json .State}}", name]));
    }

    // Asks the container's /status/ready as the Compose healthcheck does.
    function isReady(name) {
      return (
        docker(["exec", name, "sh", "-c", readyCommand], { timeout: 30 * 1000 })
          .status === 0
      );
    }

    // Waits until `check` passes, and stops waiting if the container stopped.
    async function waitFor(name, what, check) {
      const deadline = Date.now() + READY_TIMEOUT_MS;

      while (Date.now() < deadline) {
        const state = stateOf(name);

        if (!state.Running) {
          throw new Error(
            `${name} stopped before ${what} (exit ${state.ExitCode}, OOMKilled ${state.OOMKilled}):\n${
              docker(["logs", "--tail", "40", name]).output
            }`,
          );
        }

        if (check()) {
          return;
        }

        await sleep(3000);
      }

      throw new Error(
        `${name}: not ${what} within ${READY_TIMEOUT_MS / 1000} s:\n${
          docker(["logs", "--tail", "40", name]).output
        }`,
      );
    }

    // A file of the container's cgroup, or "" when it cannot be read.
    function cgroupFile(name, file) {
      const result = docker(["exec", name, "cat", `/sys/fs/cgroup/${file}`]);

      return result.status === 0 ? result.stdout : "";
    }

    beforeAll(async () => {
      run(["image", "inspect", IMAGE]);

      const config = renderCompose(LOW_RAM_STACK, {
        DATABASE_PASSWORD: crypto.randomBytes(12).toString("hex"),
      });
      const service = config.services.ingress;
      const database = config.services.postgres;
      const environment = {
        ...service.environment,
        // Nothing here to send it to.
        DISABLE_TELEMETRY: "true",
      };

      limitBytes = Number(service.mem_limit);
      expect(service.healthcheck.test[0]).toBe("CMD-SHELL");
      // Compose writes $ as $$ in what it renders.
      readyCommand = service.healthcheck.test[1].split("$$").join("$");

      directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-ingress-"));
      const envFile = path.join(directory, "ingress.env");
      const migrateEnvFile = path.join(directory, "migrate.env");

      writeEnvFile(envFile, environment);
      writeEnvFile(migrateEnvFile, {
        ...environment,
        RUN_DATABASE_MIGRATIONS_ON_BOOT: "true",
      });

      run(["network", "create", network]);
      run([
        "run",
        "-d",
        "--name",
        postgres,
        "--network",
        network,
        "--network-alias",
        service.environment.DATABASE_HOST,
        "-e",
        `POSTGRES_USER=${database.environment.POSTGRES_USER}`,
        "-e",
        `POSTGRES_PASSWORD=${database.environment.POSTGRES_PASSWORD}`,
        "-e",
        `POSTGRES_DB=${database.environment.POSTGRES_DB}`,
        database.image,
      ]);
      // Over TCP, which PostgreSQL's image opens only once its setup is done.
      await waitFor(postgres, "accepting connections", () => {
        return (
          docker([
            "exec",
            postgres,
            "pg_isready",
            "-h",
            "127.0.0.1",
            "-U",
            database.environment.POSTGRES_USER,
            "-d",
            database.environment.POSTGRES_DB,
          ]).status === 0
        );
      });

      run([
        "run",
        "-d",
        "--name",
        migrate,
        "--network",
        network,
        "--env-file",
        migrateEnvFile,
        IMAGE,
      ]);
      await waitFor(migrate, "ready", () => {
        return isReady(migrate);
      });
      run(["rm", "-f", migrate]);

      run([
        "run",
        "-d",
        "--name",
        ingress,
        "--network",
        network,
        "--memory",
        String(limitBytes),
        "--memory-swap",
        String(limitBytes),
        ...Object.entries(service.sysctls || {}).flatMap(([name, value]) => {
          return ["--sysctl", `${name}=${value}`];
        }),
        "--env-file",
        envFile,
        IMAGE,
      ]);
      await waitFor(ingress, "ready", () => {
        return isReady(ingress);
      });
      await sleep(SETTLE_MS);

      readings = {
        state: stateOf(ingress),
        ready: isReady(ingress),
        events: cgroupFile(ingress, "memory.events"),
        peak: Number(cgroupFile(ingress, "memory.peak").trim()),
        stat: cgroupFile(ingress, "memory.stat"),
        workers: Number(
          docker([
            "exec",
            ingress,
            "sh",
            "-c",
            'n=0; for p in /proc/[0-9]*; do case "$(tr "\\0" " " < $p/cmdline 2>/dev/null)" in "nginx: worker process"*) n=$((n + 1));; esac; done; echo $n',
          ]).stdout.trim(),
        ),
      };

      /*
       * For the job's log: what the ingress took of its limit. The peak
       * counts the page cache too, which the kernel takes back before it
       * kills anything; anon is what it cannot.
       */
      const mebibytesOf = (name) => {
        const match = new RegExp(`^${name} (\\d+)$`, "m").exec(readings.stat);

        return match ? Math.round(Number(match[1]) / MEBIBYTE) : "?";
      };

      process.stdout.write(
        `the ingress under ${limitBytes / MEBIBYTE} MiB: at most ${Math.round(
          readings.peak / MEBIBYTE,
        )} MiB, now ${mebibytesOf("anon")} MiB anon and ${mebibytesOf(
          "file",
        )} MiB page cache, ${readings.workers} nginx workers\n`,
      );
    });

    afterAll(() => {
      for (const name of [ingress, migrate, postgres]) {
        docker(["rm", "-f", "-v", name]);
      }
      docker(["network", "rm", network]);

      if (directory) {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    });

    test("runs under the overlay's 512 MiB, without swap", () => {
      expect(limitBytes).toBe(512 * MEBIBYTE);
    });

    test("a minute after it was ready, it still runs and still answers", () => {
      expect(readings.state.Running).toBe(true);
      expect(readings.state.OOMKilled).toBe(false);
      expect(readings.ready).toBe(true);
    });

    test("the kernel killed no process of it, not even an nginx worker", () => {
      const killed = /^oom_kill (\d+)$/m.exec(readings.events);

      expect(killed).not.toBeNull();
      expect(Number(killed[1])).toBe(0);
    });

    test("nginx runs the two workers the overlay holds it to", () => {
      expect(readings.workers).toBe(2);
    });
  },
);
