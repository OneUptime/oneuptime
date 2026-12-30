"use strict";

/**
 * Scripts/Install/WaitForNodeQueues.js, a step of `npm start` before anything
 * is stopped (#16933).
 *
 * The releases written in Node.js keep their jobs in Valkey, and this release
 * keeps its own in PostgreSQL: a job still queued when npm run update stopped
 * the old release was lost, with it the SLA, the reminders and the channels of
 * an incident created just before. npm start now waits up to two minutes for
 * the release that runs to do its jobs, says which of those that are left the
 * new release goes on with, and asks before it leaves any behind.
 *
 * Docker is a fake here. What the step runs inside the app container is run
 * for real, by the Node.js of the tests, with a fake of that release's modules
 * whose Valkey holds what the test wrote into a file.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawn, spawnSync } = require("child_process");
const {
  QUEUES_SCRIPT_FILE,
  WAIT_SECONDS,
  waitForNodeQueues,
} = require("../../Scripts/Install/WaitForNodeQueues");
const { startStepsOf } = require("../../Scripts/Install/Upgrade");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const STEP = "node ./Scripts/Install/WaitForNodeQueues.js";

/*
 * The old release's modules the script reads its queues with, and the client
 * of its Valkey: VALKEY_FILE holds the lists and sorted sets by key, or
 * { "refuses": "<why>" }.
 */
const NODE_RELEASE = {
  "node_modules/Common/Server/Infrastructure/Redis.js": `
    exports.default = {
      getBullMQOptions: () => { return { host: "valkey" }; },
      isQueueValkeySeparate: () => { return process.env.IS_SEPARATE === "yes"; },
    };`,
  "node_modules/Common/Server/Infrastructure/Queue.js": `
    exports.QueueName = {
      Worker: "Worker", Workflow: "Workflow", Telemetry: "Telemetry",
      RecordCreatedFollowUp: "RecordCreatedFollowUp",
      AuditLogWrite: "AuditLogWrite",
    };`,
  "node_modules/ioredis/index.js": `
    const fs = require("fs");
    const read = () => { return JSON.parse(fs.readFileSync(process.env.VALKEY_FILE, "utf8")); };
    module.exports = class {
      constructor(options) { this.options = options; }
      on() {}
      async connect() {
        if (this.options.host !== "valkey") { throw new Error("no such host"); }
        if (read().refuses) { throw new Error(read().refuses); }
      }
      async lrange(key, from, to) { return (read()[key] || []).slice(from, to + 1); }
      async zrange(key, from, to) { return (read()[key] || []).slice(from, to + 1); }
      async llen(key) { return (read()[key] || []).length; }
      async zcard(key) { return (read()[key] || []).length; }
    };`,
};

let folder;
let valkeyFile;

beforeEach(() => {
  folder = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-node-queues-"));
  valkeyFile = path.join(folder, "valkey.json");
  fs.writeFileSync(
    path.join(folder, "config.env"),
    "HOST=oneuptime.example.com\n",
  );

  for (const [file, text] of Object.entries(NODE_RELEASE)) {
    fs.mkdirSync(path.dirname(path.join(folder, file)), { recursive: true });
    fs.writeFileSync(path.join(folder, file), text);
  }

  valkeyHolds({});
});

afterEach(() => {
  fs.rmSync(folder, { recursive: true, force: true });
});

const valkeyHolds = (keys) => {
  fs.writeFileSync(valkeyFile, JSON.stringify(keys));
};

const containerEnv = (given) => {
  return Object.assign({}, process.env, { VALKEY_FILE: valkeyFile }, given);
};

/*
 * A Docker whose app container runs `runs` ("node", the release of today
 * "rust", or nothing at all "none"), and whose Compose gives the new
 * release's app `environment`. The waits it is asked for are kept in `waits`;
 * `whileWaiting` is what happens during one.
 */
const fakeDocker = (given) => {
  const waits = [];
  const runCommand = (command, args) => {
    const line = [command].concat(args.slice(0, 5)).join(" ");

    if (line === "docker compose config --format json") {
      return {
        status: 0,
        stdout: JSON.stringify({
          name: "oneuptime",
          services: { app: { environment: given.environment || {} } },
        }),
      };
    }

    expect(line).toBe("docker compose exec -T app node");
    waits.push(Number(args[7]));

    if (given.runs === "none") {
      return { status: 1, stderr: 'service "app" is not running' };
    }

    if (given.runs === "rust") {
      return {
        status: 127,
        stderr: 'exec: "node": executable file not found in $PATH',
      };
    }

    if (waits.length > 1) {
      (given.whileWaiting || (() => {}))();
    }

    return spawnSync(process.execPath, ["-e", args[6]], {
      cwd: folder,
      encoding: "utf8",
      env: containerEnv({ IS_SEPARATE: given.isSeparate ? "yes" : "" }),
    });
  };

  return { runCommand: runCommand, waits: waits };
};

const waitIn = (given) => {
  const lines = [];
  const questions = [];
  const docker = fakeDocker(given);
  const result = waitForNodeQueues({
    cwd: folder,
    env: {},
    log: (line) => {
      lines.push(line);
    },
    runCommand: docker.runCommand,
    isInteractive: given.answer !== undefined,
    prompt: (question) => {
      questions.push(question);
      return given.answer;
    },
  });

  return { result, lines, questions, waits: docker.waits };
};

const WITH_VALKEY = { VALKEY_HOST: "valkey" };

describe("npm start on a server that runs a release written in Node.js (#16933)", () => {
  test("waits for the one job that is queued, and goes on once it is done", () => {
    valkeyHolds({ "bull:RecordCreatedFollowUp:wait": ["record-1"] });

    const { result, lines, waits } = waitIn({
      runs: "node",
      environment: WITH_VALKEY,
      whileWaiting: () => {
        valkeyHolds({});
      },
    });

    expect(result).toEqual({ ok: true, action: "empty" });
    expect(waits).toEqual([0, WAIT_SECONDS]);
    expect(lines).toEqual([
      "  ! OneUptime still has 1 queued job (RecordCreatedFollowUp 1). Waiting up to 2 minutes for it to do them before the new release replaces it.",
      "  ✓ OneUptime has no queued jobs left to do.",
    ]);
  });

  test("names the queues that are not empty after the wait, and asks before it leaves their jobs behind", () => {
    valkeyHolds({
      "bull:Worker:active": ["mail-1", "mail-2"],
      "bull:Telemetry:prioritized": ["logs-1"],
    });

    const stopped = waitIn({
      runs: "node",
      environment: WITH_VALKEY,
      answer: "n",
    });

    expect(stopped.result).toEqual({ ok: false, action: "stopped" });
    expect(stopped.questions).toEqual(["Go on with the update? [Y/n]: "]);
    expect(stopped.lines.slice(1)).toEqual([
      "  ✓ The new release goes on with 1 queued job (Telemetry 1).",
      "  ! The new release does not do 2 queued jobs (Worker 2): messages they were to send are not sent, and data they were to save is not saved.",
      "  ✗ Stopped before the new release was started: the release that runs goes on with its jobs. Run npm start to look again and go on with the update.",
    ]);

    const goesOn = waitIn({
      runs: "node",
      environment: WITH_VALKEY,
      answer: "y",
    });

    expect(goesOn.result).toEqual({ ok: true, action: "confirmed" });

    // Nobody to ask: said, and gone on with.
    const alone = waitIn({ runs: "node", environment: WITH_VALKEY });

    expect(alone.result).toEqual({ ok: true, action: "left-behind" });
    expect(alone.questions).toEqual([]);
    expect(alone.lines).toEqual(stopped.lines.slice(0, 3));
  });

  test("asks nothing when the new release goes on with all that is left", () => {
    valkeyHolds({
      "bull:RecordCreatedFollowUp:delayed": ["record-1"],
      "bull:Telemetry:wait": ["logs-1"],
      "bull:Workflow:active": ["run-1"],
    });

    const { result, questions } = waitIn({
      runs: "node",
      environment: WITH_VALKEY,
      answer: "n",
    });

    expect(result).toEqual({ ok: true, action: "taken-over" });
    expect(questions).toEqual([]);
  });

  test.each([
    [
      "VALKEY_HOST is empty in config.env",
      { environment: { VALKEY_HOST: "", REDIS_HOST: "" } },
      "With VALKEY_HOST empty in config.env it does not read the old queues: set it to the Valkey OneUptime uses now for this update",
    ],
    [
      "the jobs lie in a Valkey of their own",
      { environment: WITH_VALKEY, isSeparate: true },
      "It does not read the Valkey VALKEY_QUEUE_HOST names.",
    ],
  ])(
    "%s: every job would be left behind, and it says why",
    (_case, given, why) => {
      valkeyHolds({ "bull:Telemetry:wait": ["logs-1"] });

      const { result, lines } = waitIn(
        Object.assign({ runs: "node", answer: "n" }, given),
      );

      expect(result.action).toBe("stopped");
      expect(lines[1]).toContain("does not do 1 queued job (Telemetry 1)");
      expect(lines[1]).toContain(why);
    },
  );

  test("neither a schedule's next run nor a workflow that sleeps is waited for", () => {
    valkeyHolds({
      "bull:Worker:delayed": ["repeat:abc:1"],
      "bull:Worker:wait": ["repeat:def:2"],
      "bull:Workflow:delayed": ["run-1-resume-2"],
    });

    const { result, lines, waits } = waitIn({
      runs: "node",
      environment: WITH_VALKEY,
    });

    expect(result).toEqual({ ok: true, action: "empty" });
    expect(waits).toEqual([0]);
    expect(lines).toEqual(["  ✓ OneUptime has no queued jobs left to do."]);
  });

  test("a Valkey that does not answer is said, and does not stop the update", () => {
    valkeyHolds({ refuses: "connect ECONNREFUSED 172.18.0.2:6379" });

    const { result, lines } = waitIn({ runs: "node" });

    expect(result).toEqual({ ok: true, action: "unknown" });
    expect(lines).toEqual([
      "  ! Could not see whether OneUptime has queued jobs left to do: connect ECONNREFUSED 172.18.0.2:6379. Going on: the new release does not do every one of them.",
    ]);
  });

  test("failed AuditLogWrite jobs kept for retry are counted and taken over when Valkey is reachable (#21809)", () => {
    valkeyHolds({ "bull:AuditLogWrite:failed": ["audit-1", "audit-2"] });

    const reachable = waitIn({
      runs: "node",
      environment: WITH_VALKEY,
    });

    expect(reachable.result).toEqual({ ok: true, action: "taken-over" });
    expect(reachable.lines[1]).toContain(
      "The new release goes on with 2 queued jobs (AuditLogWrite 2).",
    );

    const unreachable = waitIn({
      runs: "node",
      environment: {},
      answer: "n",
    });

    expect(unreachable.result).toEqual({ ok: false, action: "stopped" });
    expect(unreachable.lines[1]).toContain(
      "does not do 2 queued jobs (AuditLogWrite 2)",
    );
  });
});

test.each([
  ["runs this release", "rust"],
  ["is not running", "none"],
])(
  "an app that %s has nothing to wait for, and nothing is said",
  (_case, runs) => {
    const { result, lines } = waitIn({ runs: runs });

    expect(result).toEqual({ ok: true, action: "nothing-to-wait-for" });
    expect(lines).toEqual([]);
  },
);

test("inside the container, it looks again until the jobs are done, no longer than it was told", async () => {
  valkeyHolds({ "bull:Worker:wait": ["mail-1"] });

  const answerWithin = (seconds, change) => {
    return new Promise((resolve) => {
      const started = Date.now();
      let said = "";
      const container = spawn(
        process.execPath,
        ["-e", fs.readFileSync(QUEUES_SCRIPT_FILE, "utf8"), String(seconds)],
        { cwd: folder, env: containerEnv({}) },
      );

      container.stdout.on("data", (chunk) => {
        said += chunk;
      });
      container.on("close", () => {
        resolve({ said: said.trim(), took: Date.now() - started });
      });

      if (change) {
        setTimeout(change, 500);
      }
    });
  };

  const left = await answerWithin(1);

  expect(left.said).toBe(
    'oneuptime-queues-answer:{"queues":{"Worker":1},"isSeparate":false}',
  );

  const done = await answerWithin(60, () => {
    valkeyHolds({});
  });

  expect(done.said).toBe(
    'oneuptime-queues-answer:{"queues":{},"isSeparate":false}',
  );
  expect(done.took).toBeLessThan(30 * 1000);
});

test("npm start and npm run upgrade run it before any container is stopped", () => {
  const before = startStepsOf(REPO_ROOT, fs).before;

  expect(before).toContain(STEP);
  expect(before.indexOf(STEP)).toBeLessThan(
    before.indexOf("node ./Scripts/Install/StopTurnedOffServices.js"),
  );
});
