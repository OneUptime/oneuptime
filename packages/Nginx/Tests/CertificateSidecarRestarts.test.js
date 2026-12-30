/**
 * nginx and the certificate sidecar in one container (#12140).
 *
 * run.sh starts nginx and, beside it, the sidecar that copies the
 * certificates to disk for nginx. It used to wait for either of them to exit
 * and then exit itself, as PID 1, so the sidecar's exit ended the container,
 * and nginx and all traffic with it. The sidecar, then a Node.js program that
 * read the database, exited when PostgreSQL did not answer as it started, so
 * with PostgreSQL down the ingress restarted every 50 seconds, and was down
 * for 6 to 9 seconds each time. The kernel killed it first when the container
 * ran out of memory, as it was the larger of the two.
 *
 * Now the container lives as long as nginx: it exits when nginx exits, with
 * nginx's status. When the sidecar exits, nginx keeps serving with the
 * certificates on disk, and run.sh starts the sidecar again: 5 seconds
 * later, then 10, 20, 40, and every 60 after that, and 5 again once a run
 * has lasted five minutes.
 *
 * The sidecar (oneuptime-ingress, rust/crates/ou-ingress) copies the
 * certificates from the app first. When it cannot ask the app, it exits with
 * SIDECAR_FALL_BACK_STATUS, and run.sh starts it to copy them from the
 * database (oneuptime-ingress --from-database) instead, at once, for as long
 * as the container runs.
 *
 * These run run.sh's own functions in bash, with small scripts in place of
 * nginx, the sidecar and the wait before a restart, which records the delay
 * it was asked for and waits 50 ms instead.
 */

const assert = require("node:assert/strict");
const { spawn, spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const { NGINX_DIRECTORY } = require("./NginxConfigParser");
const { wait } = require("./RealNginx");

const RUN_SCRIPT_PATH = path.join(NGINX_DIRECTORY, "run.sh");
// The certificate sidecar run.sh starts: its exit statuses.
const SIDECAR_LIB_PATH = path.join(
  NGINX_DIRECTORY,
  "..",
  "..",
  "rust",
  "crates",
  "ou-ingress",
  "src",
  "lib.rs",
);

// run.sh tells which child exited with `wait -n -p`, which bash has had
// since 5.1. The image's bash is 5.3.
const bashSkipReason = (() => {
  const probe = spawnSync(
    "bash",
    ["-c", 'true & ended=""; wait -n -p ended; [ -n "$ended" ]'],
    { encoding: "utf8" },
  );
  if (probe.error) {
    return "bash not on PATH";
  }
  return probe.status === 0
    ? false
    : "this bash has no `wait -n -p` (bash 5.1+), which run.sh uses";
})();

const REAL_SLEEP = bashSkipReason
  ? "sleep"
  : spawnSync("bash", ["-c", "command -v sleep"], {
      encoding: "utf8",
    }).stdout.trim();

function runShFunction(name) {
  const source = fs.readFileSync(RUN_SCRIPT_PATH, "utf8");
  const start = source.indexOf(`\n${name}() {`);
  const end = source.indexOf("\n}\n", start);
  assert.ok(start !== -1 && end !== -1, `${name}() missing in run.sh`);
  return source.slice(start + 1, end + 3);
}

/*
 * nginx: runs until the test writes a status to nginx-exit, or until SIGQUIT,
 * after which it finishes in 200 ms, as nginx finishes its requests. In Node.js,
 * as bash starts its background jobs with SIGQUIT ignored, and a bash script
 * cannot catch a signal it started with ignored. nginx sets its own handler.
 * It says it started once its handlers are in place.
 */
const NGINX_STUB = `#!${process.execPath}
const fs = require("node:fs");
const path = require("node:path");
const log = (line) => {
  fs.appendFileSync(path.join(process.env.STUB_DIR, "log"), line + "\\n");
};
process.on("SIGQUIT", () => {
  log("nginx QUIT");
  setTimeout(() => {
    log("nginx exited");
    process.exit(0);
  }, 200);
});
process.on("SIGTERM", () => {
  log("nginx TERM");
  process.exit(0);
});
log("nginx started " + process.pid);
const exitFile = path.join(process.env.STUB_DIR, "nginx-exit");
setInterval(() => {
  if (fs.existsSync(exitFile)) {
    const status = Number(fs.readFileSync(exitFile, "utf8"));
    log("nginx exits " + status);
    process.exit(status);
  }
}, 50);
`;

/*
 * The sidecar: its Nth run follows line N of sidecar-plan: "exit <status>",
 * "killed" (SIGKILL, as the kernel's out-of-memory killer sends), or
 * "run <seconds>" and then exit 1. With no line it runs until SIGTERM. Each
 * run records which sidecar it was started as, "app" or "database", in
 * sidecar-kinds, when it was started as one.
 */
const SIDECAR_STUB = `#!/bin/bash
log() { echo "$*" >> "$STUB_DIR/log"; }
run=$(( $(cat "$STUB_DIR/sidecar-runs" 2>/dev/null || echo 0) + 1 ))
echo "$run" > "$STUB_DIR/sidecar-runs"
[ -z "$1" ] || echo "$run $1" >> "$STUB_DIR/sidecar-kinds"
log "sidecar $run started $$"
trap 'log "sidecar $run TERM"; exit 0' TERM
plan=$(sed -n "\${run}p" "$STUB_DIR/sidecar-plan" 2>/dev/null)
case "$plan" in
  exit\\ *) exit "\${plan#exit }" ;;
  killed) kill -KILL $$ ;;
  run\\ *) "$REAL_SLEEP" "\${plan#run }" & wait $!; exit 1 ;;
esac
while true; do
  "$REAL_SLEEP" 0.05 &
  wait $!
done
`;

// The wait before the sidecar starts again: records the delay, and its PID.
const SLEEP_STUB = `#!/bin/bash
echo "$1 $$" >> "$STUB_DIR/delays"
exec "$REAL_SLEEP" "\${STUB_SLEEP_SECONDS:-0.05}"
`;

function makeStubs(sidecarPlan = []) {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "oneuptime-sidecar-restarts-"),
  );
  const bin = path.join(directory, "bin");
  fs.mkdirSync(bin);
  fs.writeFileSync(path.join(bin, "nginx"), NGINX_STUB, { mode: 0o755 });
  fs.writeFileSync(path.join(bin, "sleep"), SLEEP_STUB, { mode: 0o755 });
  fs.writeFileSync(path.join(directory, "sidecar"), SIDECAR_STUB, {
    mode: 0o755,
  });
  fs.writeFileSync(
    path.join(directory, "sidecar-plan"),
    sidecarPlan.map((line) => `${line}\n`).join(""),
  );
  return { directory, bin };
}

function readLines(stubs, name) {
  try {
    return fs
      .readFileSync(path.join(stubs.directory, name), "utf8")
      .split("\n")
      .filter(Boolean);
  } catch {
    return [];
  }
}

function logOf(stubs) {
  return readLines(stubs, "log");
}

// The delays the restarts waited for, and the PIDs of those waits.
function delaysOf(stubs) {
  return readLines(stubs, "delays").map((line) => {
    const [seconds, pid] = line.split(" ");
    return { seconds, pid: Number(pid) };
  });
}

// Running, and not a zombie: a process that exited counts as gone.
function isRunning(pid) {
  try {
    const stat = fs.readFileSync(`/proc/${pid}/stat`, "utf8");
    const state = stat.slice(
      stat.lastIndexOf(")") + 2,
      stat.lastIndexOf(")") + 3,
    );
    return state !== "Z" && state !== "X";
  } catch {
    return false;
  }
}

// run.sh's nginx and sidecar, in a bash of their own, as PID 1 runs them.
function startRunSh(stubs, environment = {}) {
  const script = [
    runShFunction("start_sidecar"),
    runShFunction("term_handler"),
    runShFunction("run_nginx_and_sidecar"),
    "run_nginx_and_sidecar",
  ].join("\n");
  const child = spawn("bash", ["-c", script], {
    env: {
      PATH: `${stubs.bin}${path.delimiter}${process.env.PATH}`,
      STUB_DIR: stubs.directory,
      REAL_SLEEP,
      NGINX_CONF_PATH: "/dev/null",
      SIDECAR_START_CMD: `exec '${path.join(stubs.directory, "sidecar")}'`,
      ...environment,
    },
    stdio: ["ignore", "ignore", "pipe"],
  });
  let stderr = "";
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (chunk) => {
    stderr += chunk;
  });
  const exited = new Promise((resolve) => {
    child.on("exit", (code, signal) => {
      resolve({ code, signal, at: Date.now() });
    });
  });
  return {
    child,
    exited,
    stderr: () => {
      return stderr;
    },
  };
}

async function until(description, check, timeoutMilliseconds = 15000) {
  const deadline = Date.now() + timeoutMilliseconds;
  for (;;) {
    const value = check();
    if (value) {
      return value;
    }
    if (Date.now() > deadline) {
      throw new Error(`Timed out waiting for ${description}`);
    }
    await wait(25);
  }
}

// How run.sh exited, within 10 seconds.
async function exitOf(run) {
  let timer;
  const timedOut = new Promise((resolve, reject) => {
    timer = setTimeout(() => {
      reject(new Error("run.sh did not exit within 10 seconds"));
    }, 10000);
  });
  try {
    return await Promise.race([run.exited, timedOut]);
  } finally {
    clearTimeout(timer);
  }
}

// Whatever a failed test left running, and the stubs' directory.
function cleanUp(stubs, run) {
  if (run.child.exitCode === null && run.child.signalCode === null) {
    run.child.kill("SIGKILL");
  }
  const pids = [
    ...logOf(stubs).map((line) => {
      return Number(line.match(/started (\d+)$/)?.[1]);
    }),
    ...delaysOf(stubs).map((delay) => {
      return delay.pid;
    }),
  ].filter(Boolean);
  for (const pid of pids) {
    try {
      process.kill(pid, "SIGKILL");
    } catch {
      // Already gone.
    }
  }
  fs.rmSync(stubs.directory, { recursive: true, force: true });
}

// nginx, ready for its signals, and the sidecar's run `sidecarRun`, started.
function started(stubs, sidecarRun) {
  const log = logOf(stubs);
  return (
    log.some((line) => {
      return line.startsWith("nginx started ");
    }) &&
    log.some((line) => {
      return line.startsWith(`sidecar ${sidecarRun} started `);
    })
  );
}

function nginxPidOf(stubs) {
  const startedLines = logOf(stubs).filter((line) => {
    return line.startsWith("nginx started ");
  });
  assert.equal(startedLines.length, 1, `nginx started once: ${startedLines}`);
  return Number(startedLines[0].split(" ")[2]);
}

function exitStatusesIn(stderr) {
  return [
    ...stderr.matchAll(
      /the certificate sidecar exited with status (\d+) after/g,
    ),
  ].map((match) => {
    return match[1];
  });
}

test(
  "when the sidecar exits, nginx keeps running, and the sidecar starts again 5, 10, 20, 40, then 60 seconds later",
  { skip: bashSkipReason },
  async () => {
    // Run 2 is killed, as for memory; run 7 runs on.
    const stubs = makeStubs([
      "exit 1",
      "killed",
      "exit 0",
      "exit 2",
      "exit 1",
      "exit 1",
    ]);
    const run = startRunSh(stubs);
    try {
      await until("nginx, and the sidecar's seventh run", () => {
        return started(stubs, 7);
      });

      assert.deepEqual(
        delaysOf(stubs).map((delay) => {
          return delay.seconds;
        }),
        ["5", "10", "20", "40", "60", "60"],
      );
      assert.deepEqual(exitStatusesIn(run.stderr()), [
        "1",
        "137",
        "0",
        "2",
        "1",
        "1",
      ]);
      assert.match(
        run.stderr(),
        /the certificate sidecar exited with status 1 after \d+s\. nginx keeps serving with the certificates on disk, and the sidecar starts again in 5s\./,
      );

      // The same nginx throughout, and run.sh still running.
      const nginxPid = nginxPidOf(stubs);
      assert.ok(isRunning(nginxPid), "nginx is still running");
      assert.equal(run.child.exitCode, null, "run.sh is still running");
      assert.ok(
        !logOf(stubs).some((line) => {
          return (
            line.startsWith("nginx QUIT") || line.startsWith("nginx exits")
          );
        }),
        `nginx was not stopped: ${logOf(stubs).join(" | ")}`,
      );

      run.child.kill("SIGTERM");
      const exit = await exitOf(run);
      assert.equal(exit.code, 0);
      assert.ok(logOf(stubs).includes("nginx QUIT"));
      assert.ok(logOf(stubs).includes("sidecar 7 TERM"));
    } finally {
      cleanUp(stubs, run);
    }
  },
);

test(
  "a sidecar that ran for five minutes starts again 5 seconds after it exits",
  { skip: bashSkipReason },
  async () => {
    /*
     * Five minutes is NGINX_SIDECAR_STEADY_SECONDS here: 2 seconds. bash
     * counts whole seconds, so a quick run counts 0 or 1, and run 4's 3.2
     * seconds count 3 or 4.
     */
    const stubs = makeStubs([
      "exit 1",
      "exit 1",
      "exit 1",
      "run 3.2",
      "exit 1",
    ]);
    const run = startRunSh(stubs, { NGINX_SIDECAR_STEADY_SECONDS: "2" });
    try {
      await until("nginx, and the sidecar's sixth run", () => {
        return started(stubs, 6);
      });

      assert.deepEqual(
        delaysOf(stubs).map((delay) => {
          return delay.seconds;
        }),
        ["5", "10", "20", "5", "10"],
      );
      assert.ok(isRunning(nginxPidOf(stubs)), "nginx is still running");
    } finally {
      cleanUp(stubs, run);
    }
  },
);

test(
  "when nginx exits, the container exits with nginx's status, and the sidecar is stopped",
  { skip: bashSkipReason },
  async () => {
    const stubs = makeStubs([]);
    const run = startRunSh(stubs);
    try {
      await until("nginx and the sidecar", () => {
        return started(stubs, 1);
      });

      const asked = Date.now();
      fs.writeFileSync(path.join(stubs.directory, "nginx-exit"), "3");
      const exit = await exitOf(run);
      assert.equal(exit.code, 3);
      assert.ok(
        exit.at - asked < 3000,
        `run.sh exited ${exit.at - asked} ms after nginx was told to exit`,
      );
      assert.match(
        run.stderr(),
        /nginx exited with status 3, and the container exits with it\./,
      );
      await until("the sidecar's SIGTERM", () => {
        return logOf(stubs).includes("sidecar 1 TERM");
      });
    } finally {
      cleanUp(stubs, run);
    }
  },
);

test(
  "when nginx exits while the sidecar waits to start again, the container exits then, not at the end of the wait",
  { skip: bashSkipReason },
  async () => {
    const stubs = makeStubs(["exit 1"]);
    const run = startRunSh(stubs, { STUB_SLEEP_SECONDS: "30" });
    try {
      await until("nginx and the sidecar", () => {
        return started(stubs, 1);
      });
      const [delay] = await until("the wait before a restart", () => {
        return delaysOf(stubs).length ? delaysOf(stubs) : null;
      });
      assert.equal(delay.seconds, "5");

      const asked = Date.now();
      fs.writeFileSync(path.join(stubs.directory, "nginx-exit"), "4");
      const exit = await exitOf(run);
      assert.equal(exit.code, 4);
      assert.ok(
        exit.at - asked < 3000,
        `run.sh exited ${exit.at - asked} ms after nginx was told to exit`,
      );
      await until("the wait to end", () => {
        return !isRunning(delay.pid);
      });
      assert.ok(
        !logOf(stubs).some((line) => {
          return line.startsWith("sidecar 2 started");
        }),
      );
    } finally {
      cleanUp(stubs, run);
    }
  },
);

// SIGQUIT is the nginx image's STOPSIGNAL: what Docker and Kubernetes stop the container with.
for (const signal of ["SIGTERM", "SIGQUIT"]) {
  test(
    `on ${signal}, nginx gets SIGQUIT and finishes, the sidecar gets SIGTERM, and the container exits 0`,
    { skip: bashSkipReason },
    async () => {
      const stubs = makeStubs([]);
      const run = startRunSh(stubs);
      try {
        await until("nginx and the sidecar", () => {
          return started(stubs, 1);
        });

        run.child.kill(signal);
        const exit = await exitOf(run);
        assert.equal(exit.code, 0);
        // Read as run.sh exited: it waited for nginx to finish.
        const log = logOf(stubs);
        assert.ok(log.includes("nginx QUIT"), log.join(" | "));
        assert.ok(log.includes("nginx exited"), log.join(" | "));
        assert.ok(log.includes("sidecar 1 TERM"), log.join(" | "));
        assert.ok(!log.includes("nginx TERM"), log.join(" | "));
      } finally {
        cleanUp(stubs, run);
      }
    },
  );
}

test(
  "on SIGTERM while the sidecar waits to start again, the container exits then, and the sidecar does not start",
  { skip: bashSkipReason },
  async () => {
    const stubs = makeStubs(["exit 1"]);
    const run = startRunSh(stubs, { STUB_SLEEP_SECONDS: "30" });
    try {
      await until("nginx and the sidecar", () => {
        return started(stubs, 1);
      });
      const [delay] = await until("the wait before a restart", () => {
        return delaysOf(stubs).length ? delaysOf(stubs) : null;
      });

      const asked = Date.now();
      run.child.kill("SIGTERM");
      const exit = await exitOf(run);
      assert.equal(exit.code, 0);
      assert.ok(
        exit.at - asked < 3000,
        `run.sh exited ${exit.at - asked} ms after SIGTERM`,
      );
      const log = logOf(stubs);
      assert.ok(log.includes("nginx QUIT"), log.join(" | "));
      assert.ok(log.includes("nginx exited"), log.join(" | "));
      await until("the wait to end", () => {
        return !isRunning(delay.pid);
      });
      await wait(200);
      assert.ok(
        !logOf(stubs).some((line) => {
          return line.startsWith("sidecar 2 started");
        }),
      );
    } finally {
      cleanUp(stubs, run);
    }
  },
);

/*
 * The two sidecars (#12140): from the app, oneuptime-ingress, which run.sh
 * starts first, and from the database, oneuptime-ingress --from-database,
 * which it starts instead once the first exits with SIDECAR_FALL_BACK_STATUS:
 * it cannot ask the app.
 */
const FALL_BACK_STATUS = (() => {
  const match = /^SIDECAR_FALL_BACK_STATUS=(\d+)$/m.exec(
    fs.readFileSync(RUN_SCRIPT_PATH, "utf8"),
  );
  return match ? match[1] : "SIDECAR_FALL_BACK_STATUS missing in run.sh";
})();

function startRunShWithBothSidecars(stubs, environment = {}) {
  const sidecar = path.join(stubs.directory, "sidecar");
  return startRunSh(stubs, {
    SIDECAR_START_CMD: `exec '${sidecar}' app`,
    SIDECAR_FROM_DATABASE_START_CMD: `exec '${sidecar}' database`,
    SIDECAR_FALL_BACK_STATUS: FALL_BACK_STATUS,
    ...environment,
  });
}

function kindsOf(stubs) {
  return readLines(stubs, "sidecar-kinds");
}

const SWITCH_MESSAGE =
  "run.sh: the certificate sidecar cannot ask the app for the certificates, so it copies them from the database instead, for as long as this container runs.";

function switchesIn(stderr) {
  return stderr.split("\n").filter((line) => {
    return line === SWITCH_MESSAGE;
  }).length;
}

test(
  "when the sidecar from the app cannot ask it, the sidecar from the database starts at once, and is the one that starts again from then on",
  { skip: bashSkipReason },
  async () => {
    const stubs = makeStubs([`exit ${FALL_BACK_STATUS}`, "exit 1"]);
    const run = startRunShWithBothSidecars(stubs);
    try {
      await until("nginx, and the sidecar's third run", () => {
        return started(stubs, 3);
      });

      assert.deepEqual(kindsOf(stubs), ["1 app", "2 database", "3 database"]);
      // The database's started without a wait; its exit is restarted as before.
      assert.deepEqual(
        delaysOf(stubs).map((delay) => {
          return delay.seconds;
        }),
        ["5"],
      );
      assert.equal(switchesIn(run.stderr()), 1);
      assert.deepEqual(exitStatusesIn(run.stderr()), ["1"]);
      assert.ok(isRunning(nginxPidOf(stubs)), "nginx is still running");
      assert.equal(run.child.exitCode, null, "run.sh is still running");

      run.child.kill("SIGTERM");
      const exit = await exitOf(run);
      assert.equal(exit.code, 0);
      assert.ok(logOf(stubs).includes("sidecar 3 TERM"));
    } finally {
      cleanUp(stubs, run);
    }
  },
);

test(
  "when the sidecar from the app exits otherwise, it starts again from the app, as any sidecar starts again",
  { skip: bashSkipReason },
  async () => {
    const stubs = makeStubs(["exit 1", "killed"]);
    const run = startRunShWithBothSidecars(stubs);
    try {
      await until("nginx, and the sidecar's third run", () => {
        return started(stubs, 3);
      });

      assert.deepEqual(kindsOf(stubs), ["1 app", "2 app", "3 app"]);
      assert.deepEqual(
        delaysOf(stubs).map((delay) => {
          return delay.seconds;
        }),
        ["5", "10"],
      );
      assert.equal(switchesIn(run.stderr()), 0);
    } finally {
      cleanUp(stubs, run);
    }
  },
);

test(
  "the sidecar from the database exiting with the fall-back status starts again as after any exit, from the database",
  { skip: bashSkipReason },
  async () => {
    const stubs = makeStubs([
      `exit ${FALL_BACK_STATUS}`,
      `exit ${FALL_BACK_STATUS}`,
    ]);
    const run = startRunShWithBothSidecars(stubs);
    try {
      await until("nginx, and the sidecar's third run", () => {
        return started(stubs, 3);
      });

      assert.deepEqual(kindsOf(stubs), ["1 app", "2 database", "3 database"]);
      assert.deepEqual(
        delaysOf(stubs).map((delay) => {
          return delay.seconds;
        }),
        ["5"],
      );
      assert.equal(switchesIn(run.stderr()), 1);
      assert.deepEqual(exitStatusesIn(run.stderr()), [FALL_BACK_STATUS]);
    } finally {
      cleanUp(stubs, run);
    }
  },
);

test(
  "on SIGTERM just after the switch, the sidecar from the database gets SIGTERM, and the container exits 0",
  { skip: bashSkipReason },
  async () => {
    const stubs = makeStubs([`exit ${FALL_BACK_STATUS}`]);
    const run = startRunShWithBothSidecars(stubs);
    try {
      await until("nginx, and the sidecar from the database", () => {
        return started(stubs, 2);
      });
      assert.deepEqual(kindsOf(stubs), ["1 app", "2 database"]);

      run.child.kill("SIGTERM");
      const exit = await exitOf(run);
      assert.equal(exit.code, 0);
      const log = logOf(stubs);
      assert.ok(log.includes("nginx QUIT"), log.join(" | "));
      assert.ok(log.includes("sidecar 2 TERM"), log.join(" | "));
    } finally {
      cleanUp(stubs, run);
    }
  },
);

test("run.sh ends by running nginx and the sidecar, from the app first, and from the database once it exits with its fall-back status", () => {
  const source = fs.readFileSync(RUN_SCRIPT_PATH, "utf8");
  const lines = source.split("\n").filter((line) => {
    return line.trim() && !line.trim().startsWith("#");
  });
  assert.deepEqual(lines.slice(-5), [
    'SIDECAR_FROM_APP_START_CMD="exec oneuptime-ingress"',
    'SIDECAR_FROM_DATABASE_START_CMD="exec oneuptime-ingress --from-database"',
    `SIDECAR_FALL_BACK_STATUS=${FALL_BACK_STATUS}`,
    "SIDECAR_START_CMD=$SIDECAR_FROM_APP_START_CMD",
    "run_nginx_and_sidecar",
  ]);

  // The status oneuptime-ingress exits with when it cannot ask the app.
  const sidecar = fs.readFileSync(SIDECAR_LIB_PATH, "utf8");
  assert.match(
    sidecar,
    new RegExp(
      `^pub const FALL_BACK_EXIT_STATUS: i32 = ${FALL_BACK_STATUS};$`,
      "m",
    ),
  );

  // Outside the function, nothing waits on the children, as `wait -n` did.
  const outside = source.slice(0, source.indexOf("\nstart_sidecar() {"));
  assert.doesNotMatch(outside, /^\s*wait\b/m);
});

test("the ingress image holds oneuptime-ingress where run.sh starts it, on PATH, and run.sh in its working directory", () => {
  const dockerfile = fs.readFileSync(
    path.join(NGINX_DIRECTORY, "Dockerfile.tpl"),
    "utf8",
  );
  assert.match(
    dockerfile,
    /^COPY --from=rust-build \/src\/rust\/target\/release\/oneuptime-ingress \/usr\/local\/bin\/oneuptime-ingress$/m,
  );
  assert.match(
    dockerfile,
    /^RUN cargo build --release --locked --bin oneuptime-ingress$/m,
  );
  assert.match(
    dockerfile,
    /^COPY \.\/packages\/Nginx\/run\.sh \/usr\/src\/app\/run\.sh$/m,
  );
  assert.match(dockerfile, /^WORKDIR \/usr\/src\/app$/m);
});
