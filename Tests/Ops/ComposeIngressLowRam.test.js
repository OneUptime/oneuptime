"use strict";

/**
 * docker-compose.low-ram.yml gives the ingress the memory it needs to start,
 * and holds nginx in it to two workers (#12494).
 *
 * The overlay held the ingress to 256m. Measured on release 18.3.0, that is
 * less than the ingress needs to start: the kernel killed it within seconds,
 * on 4 cores and on 32, and every request to OneUptime failed while it
 * restarted. Its Node.js sidecar's heap was three quarters of the limit, at
 * least 256 MB, so at 256m the heap alone was allowed the whole container
 * (the sidecar is Rust now, rust/bins/oneuptime-ingress). And nginx starts a
 * worker per CPU core (packages/Nginx/run.sh), about 7 MiB each, so the
 * ingress needs more on a server with more cores. Measured with the sidecar waiting for requests,
 * as `docker stats` reports it, the mean of five readings 30 s apart:
 *
 *   - 384m, 2 or 4 workers: started and stayed up, 323 and 325 MiB at rest;
 *   - 512m, 2 workers: 348 MiB at rest; 4 workers: 359 MiB;
 *   - 512m, 32 workers: killed as it started;
 *   - 768m, 32 workers: 570 MiB at rest.
 *
 * Its peak (memory.peak) reached the limit in some runs: that is page cache,
 * which the kernel takes back before it kills anything.
 *
 * So the overlay holds the ingress to 512m and nginx to two workers, unless
 * config.env's NGINX_WORKER_PROCESSES says otherwise. docker-compose.base.yml
 * passes that setting on too, empty when unset, so without the overlay nginx
 * keeps a worker per core. IngressLowRamRuntime.test.js starts the image
 * under the overlay's limit.
 *
 * Read from `docker compose config` where the Docker CLI is installed (the
 * Ops Config Test workflow has it), and from the files themselves elsewhere.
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

const SETTING = "NGINX_WORKER_PROCESSES";
const LOW_RAM = "docker-compose.low-ram.yml";
const LOW_RAM_STACK = ["docker-compose.yml", LOW_RAM];
const MEBIBYTE = 1024 * 1024;

/*
 * The overlay's limit; the smallest limit the ingress was seen to start in;
 * and what it used at rest under the overlay's, with two workers and four.
 */
const LIMIT_MIB = 512;
const SMALLEST_LIMIT_IT_STARTED_IN_MIB = 384;
const MEASURED_AT_REST_MIB = { twoWorkers: 348, fourWorkers: 359 };

const DOCS_ROOT = path.join(
  REPO_ROOT,
  "packages",
  "App",
  "FeatureSet",
  "Docs",
  "Content",
);
const PERSIAN_DIGITS = "۰۱۲۳۴۵۶۷۸۹";

const describeWithCompose = hasDockerCompose() ? describe : describe.skip;

// Runs packages/Nginx/run.sh's detect_worker_processes with `env` alone.
function detectWorkerProcesses(env) {
  const source = fs.readFileSync(
    path.join(REPO_ROOT, "packages", "Nginx", "run.sh"),
    "utf8",
  );
  const start = source.indexOf("detect_worker_processes() {");
  const end = source.indexOf("\n}\n", start);

  expect(start).toBeGreaterThan(-1);
  expect(end).toBeGreaterThan(start);

  const result = spawnSync(
    "bash",
    [
      "--norc",
      "-c",
      `${source.slice(start, end + 3)}\ndetect_worker_processes`,
    ],
    { encoding: "utf8", env: { PATH: process.env.PATH, ...env } },
  );

  expect(result.status).toBe(0);
  return result.stdout.trim();
}

// The names of the services whose environment sets the setting, sorted.
function servicesWithSetting(services) {
  return Object.keys(services)
    .filter((name) => {
      const environment = services[name].environment;

      return Boolean(
        environment &&
          !Array.isArray(environment) &&
          Object.prototype.hasOwnProperty.call(environment, SETTING),
      );
    })
    .sort();
}

describe("docker-compose.low-ram.yml's ingress", () => {
  const ingress = readCompose(LOW_RAM).services.ingress;

  test("is held to 512m, not the 256m it could not start in", () => {
    expect(ingress.mem_limit).toBe(`${LIMIT_MIB}m`);
  });

  test("the limit leaves 128 MiB over the smallest the ingress started in, and over what it used at rest with two workers or four", () => {
    const match = /^(\d+)m$/.exec(String(ingress.mem_limit));

    expect(match).not.toBeNull();
    const limit = Number(match[1]);

    expect(limit - SMALLEST_LIMIT_IT_STARTED_IN_MIB).toBeGreaterThanOrEqual(
      128,
    );
    for (const atRest of Object.values(MEASURED_AT_REST_MIB)) {
      expect(limit - atRest).toBeGreaterThanOrEqual(128);
    }
  });

  test("holds nginx to two workers, unless config.env's NGINX_WORKER_PROCESSES sets another count", () => {
    expect(ingress.environment).toEqual({ [SETTING]: `\${${SETTING}:-2}` });
  });

  test("its comment says why, with what was measured", () => {
    const text = fs.readFileSync(path.join(REPO_ROOT, LOW_RAM), "utf8");
    const block = text.slice(text.indexOf("\n  ingress:\n"));

    for (const fact of [
      "#12494",
      "384m",
      "348 MiB",
      "570 MiB",
      "359 MiB",
      SETTING,
    ]) {
      expect(block).toContain(fact);
    }
    expect(text).toContain("Holds nginx in the ingress to two workers");
  });

  test("no other service of the overlay gets the setting", () => {
    expect(servicesWithSetting(readCompose(LOW_RAM).services)).toEqual([
      "ingress",
    ]);
  });
});

describe("docker-compose.base.yml's ingress", () => {
  const base = readCompose("docker-compose.base.yml");

  test("passes config.env's NGINX_WORKER_PROCESSES on, empty when it is unset", () => {
    expect(base.services.ingress.environment[SETTING]).toBe(`\${${SETTING}:-}`);
  });

  test("no other service of it gets the setting", () => {
    expect(servicesWithSetting(base.services)).toEqual(["ingress"]);
  });

  /*
   * npm start sized the Node.js sidecar's heap instead (NODE_MAX_HEAP_MB,
   * from INGRESS_NODE_MAX_HEAP_MB), which the Rust sidecar does not read.
   */
  test("has no memory limit of its own", () => {
    expect(base.services.ingress.mem_limit).toBeUndefined();
  });
});

describe("config.example.env", () => {
  const template = fs.readFileSync(
    path.join(REPO_ROOT, "config.example.env"),
    "utf8",
  );

  test("ships NGINX_WORKER_PROCESSES empty, so a new config.env keeps a worker per core, and the overlay its two", () => {
    expect(configExampleSettings().get(SETTING)).toBe("");
  });

  test("says what it takes, what empty does, and what the overlay holds it to", () => {
    const lines = template.split("\n");
    const at = lines.indexOf(`${SETTING}=`);
    let first = at;

    while (first > 0 && lines[first - 1].startsWith("#")) {
      first--;
    }
    const comment = lines.slice(first, at).join(" ");

    expect(at).toBeGreaterThan(0);
    expect(comment).toContain("a number or auto");
    expect(comment).toContain("one for each CPU core");
    expect(comment).toContain("about 7 MiB each");
    expect(comment).toContain("docker-compose.low-ram.yml holds it to 2");
  });
});

describe("the ingress reads the setting as the compose files hand it over", () => {
  test("2, as the overlay sets it, starts two workers", () => {
    expect(detectWorkerProcesses({ [SETTING]: "2" })).toBe("2");
  });

  test("another count from config.env is kept, and auto is a worker per core", () => {
    expect(detectWorkerProcesses({ [SETTING]: "4" })).toBe("4");
    expect(detectWorkerProcesses({ [SETTING]: "auto" })).toBe("auto");
  });

  test("empty, as docker-compose.base.yml passes an unset one, follows the CPU limit: 2 workers for 2 CPUs", () => {
    const directory = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-ingress-workers-"),
    );

    try {
      const cpuMax = path.join(directory, "cpu.max");

      fs.writeFileSync(cpuMax, "200000 100000\n");
      expect(
        detectWorkerProcesses({
          [SETTING]: "",
          NGINX_CGROUP_V2_CPU_MAX: cpuMax,
        }),
      ).toBe("2");
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});

describeWithCompose(
  "docker compose config hands the ingress its limit and its workers",
  () => {
    function ingressOf(files, extraEnv) {
      return renderCompose(files, extraEnv).services.ingress;
    }

    test("under the overlay, with config.example.env: 512 MiB and two workers", () => {
      const ingress = ingressOf(LOW_RAM_STACK);

      expect(ingress.mem_limit).toBe(String(LIMIT_MIB * MEBIBYTE));
      expect(ingress.environment[SETTING]).toBe("2");
    });

    test("under the overlay, config.env's count wins: 4, 1 or auto", () => {
      for (const count of ["4", "1", "auto"]) {
        expect(
          ingressOf(LOW_RAM_STACK, { [SETTING]: count }).environment[SETTING],
        ).toBe(count);
      }
    });

    test("under the overlay, a config.env from before the setting gets two workers, and Compose warns of nothing", () => {
      expect(
        ingressOf(LOW_RAM_STACK, { [SETTING]: undefined }).environment[SETTING],
      ).toBe("2");

      const args = ["compose", "--project-directory", REPO_ROOT];

      for (const file of LOW_RAM_STACK) {
        args.push("-f", path.join(REPO_ROOT, file));
      }
      args.push("config", "--quiet");

      const result = spawnSync("docker", args, {
        cwd: REPO_ROOT,
        env: Object.fromEntries(
          Object.entries({
            ...process.env,
            ...Object.fromEntries(configExampleSettings()),
          }).filter(([name]) => {
            return name !== SETTING;
          }),
        ),
        encoding: "utf8",
      });

      expect(result.status).toBe(0);
      expect(result.stderr).not.toContain(SETTING);
    });

    test("without the overlay, the ingress has no limit and nginx a worker per core, unless config.env sets a count", () => {
      const ingress = ingressOf(["docker-compose.yml"]);

      expect(ingress.mem_limit).toBeUndefined();
      expect(ingress.environment[SETTING]).toBe("");
      expect(
        ingressOf(["docker-compose.yml"], { [SETTING]: "4" }).environment[
          SETTING
        ],
      ).toBe("4");
      expect(
        ingressOf(["docker-compose.yml"], { [SETTING]: undefined }).environment[
          SETTING
        ],
      ).toBe("");
    });

    test("only the ingress gets it, in either stack", () => {
      for (const files of [["docker-compose.yml"], LOW_RAM_STACK]) {
        expect(
          servicesWithSetting(
            renderCompose(files, { [SETTING]: "4" }).services,
          ),
        ).toEqual(["ingress"]);
      }
    });
  },
);

describe("the Docker Compose guide, in every language", () => {
  const languages = fs.readdirSync(DOCS_ROOT).sort();

  /*
   * The paragraph after the low-RAM overlay's command, digits made Latin:
   * npm start, after the config.env lines that turn the overlay on (#12848).
   */
  function paragraphAfterCommand(language) {
    const text = fs.readFileSync(
      path.join(DOCS_ROOT, language, "installation", "docker-compose.md"),
      "utf8",
    );
    const command =
      "ONEUPTIME_COMPOSE_OVERLAY=low-ram\nSERVER_PRODUCTS=monitoring-and-status-pages\n```\n\n```bash\nnpm start\n```\n\n";
    const at = text.indexOf(command);

    expect(at).toBeGreaterThan(-1);

    const rest = text.slice(at + command.length);

    return rest.slice(0, rest.indexOf("\n")).replace(/[۰-۹]/g, (digit) => {
      return String(PERSIAN_DIGITS.indexOf(digit));
    });
  }

  test("is in all 17 languages", () => {
    expect(languages).toHaveLength(17);
  });

  test.each(languages)(
    "%s: says the overlay holds the ingress to 512 MiB, names NGINX_WORKER_PROCESSES and config.env, and what four workers took",
    (language) => {
      const paragraph = paragraphAfterCommand(language);
      // French writes mebibytes as Mio, Russian as МиБ.
      const unit = { fr: "Mio", ru: "МиБ" }[language] || "MiB";

      expect(paragraph).toContain("`ingress`");
      expect(paragraph).toContain(`512 ${unit}`);
      expect(paragraph).toContain(`7 ${unit}`);
      expect(paragraph).toContain(`359 ${unit}`);
      expect(paragraph).toContain(`\`${SETTING}\``);
      expect(paragraph).toContain("`config.env`");
      expect(paragraph).toContain("18.3.0");
    },
  );
});
