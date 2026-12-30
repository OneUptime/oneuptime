"use strict";

/**
 * npm run upgrade-postgres (Scripts/Install/UpgradePostgres.js, #12893):
 * moves the PostgreSQL Docker Compose runs from 15 to 17 with its data, and
 * leaves the old data where it was when anything fails.
 *
 * Docker is a stand-in here that keeps volumes, the postgres container and
 * the rows each volume holds, and answers the commands the script runs as
 * Docker Compose and PostgreSQL would. Nothing reaches a real Docker.
 *
 * And what keeps an install that ran 15 on 15 until it moves, and starts a
 * new one on 17: the compose file's defaults, the template, which names
 * POSTGRES_VERSION only in a comment, and npm start's check of the data's
 * version (PostgresDataVersion.js).
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const {
  DEFAULT_VERSION,
  TARGET_VERSION,
  COUNT_ROWS_QUERY,
  RESTORE_FLAGS,
  volumeFor,
  majorOf,
  usesBundledPostgres,
  rowCountsOf,
  rowCountDifferences,
  stampOf,
  upgradePostgres,
} = require("../../Scripts/Install/UpgradePostgres");
const {
  dataVolumeOf,
  postgresDataFindings,
  postgresGoingBackRefusal,
} = require("../../Scripts/Install/PostgresDataVersion");
const { mergeEnvTemplate } = require("../../Scripts/Install/MergeEnvTemplate");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");

const { fullDisk } = require("./Utils/ConfigFileSystems");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
// The copies of config.env in an install's folder (WriteConfig.js, #13029).
const copiesIn = (dir) => {
  return fs.readdirSync(dir).filter((name) => {
    return name.startsWith("config.env.");
  });
};
const read = (file) => {
  return fs.readFileSync(path.join(REPO_ROOT, file), "utf8");
};
const TEMPLATE = read("config.example.env");

const PROJECT = "oneuptime";
const OLD_VOLUME = `${PROJECT}_postgres`;
const NEW_VOLUME = `${PROJECT}_postgres-${TARGET_VERSION}`;
const ROWS = { "public.Project": 3, "public.Monitor": 12, "public.User": 4 };

const scratchDirs = [];

afterAll(() => {
  for (const dir of scratchDirs) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

// An install's folder, with config.env as it would hold.
const installFolder = (config) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "upgrade-postgres-"));
  scratchDirs.push(dir);
  fs.writeFileSync(path.join(dir, "config.env"), config);
  return dir;
};

const BEFORE_CONFIG = [
  "HOST=oneuptime.example.com",
  "DATABASE_HOST=postgres",
  "DATABASE_USERNAME=postgres",
  "DATABASE_NAME=oneuptimedb",
  "DATABASE_PASSWORD=a-password",
  "",
].join("\n");

/*
 * Docker, as far as the script asks it: volumes and the rows each holds,
 * the one postgres container and what runs it, the images here. `fail`
 * names a step that goes wrong: "restore", "count-after", "pull",
 * "new-start".
 */
const fakeDocker = (given) => {
  const options = given || {};
  const state = {
    volumes: new Map([[OLD_VOLUME, Object.assign({}, ROWS)]]),
    images: new Set([`postgres:${DEFAULT_VERSION}`]),
    postgres: null,
    stopped: false,
    calls: [],
  };

  for (const volume of options.volumes || []) {
    state.volumes.set(volume, {});
  }

  const answer = (status, stdout, stderr) => {
    return { status: status, stdout: stdout || "", stderr: stderr || "" };
  };

  const runCommand = (command, args, commandOptions) => {
    const env = commandOptions.env || {};
    const version = env.POSTGRES_VERSION || DEFAULT_VERSION;
    const volume = `${PROJECT}_${env.POSTGRES_VOLUME || "postgres"}`;
    const line = [command].concat(args).join(" ");

    state.calls.push({ line: line, version: version, volume: volume });

    if (command !== "docker") {
      return answer(127, "", "not found");
    }

    if (args[0] === "volume" && args[1] === "inspect") {
      return state.volumes.has(args[2]) ? answer(0, "[]") : answer(1);
    }

    if (args[0] === "volume" && args[1] === "rm") {
      state.volumes.delete(args[2]);
      return answer(0);
    }

    if (args[0] === "image" && args[1] === "inspect") {
      return state.images.has(args[2]) ? answer(0, "[]") : answer(1);
    }

    if (args[0] === "pull") {
      if (options.fail === "pull") {
        return answer(
          1,
          "",
          "dial tcp: lookup registry-1.docker.io: no such host",
        );
      }
      state.images.add(args[1]);
      return answer(0);
    }

    if (args[0] !== "compose") {
      return answer(1, "", `unexpected: ${line}`);
    }

    const sub = args.slice(1);

    if (sub[0] === "config") {
      return answer(
        0,
        JSON.stringify({
          name: PROJECT,
          services: { postgres: { image: `postgres:${version}` } },
          volumes: {
            postgres: { name: OLD_VOLUME },
            [`postgres-${TARGET_VERSION}`]: { name: NEW_VOLUME },
            clickhouse: { name: `${PROJECT}_clickhouse` },
          },
        }),
      );
    }

    if (sub[0] === "stop") {
      if (sub[1] === "postgres") {
        state.postgres = null;
      } else {
        state.stopped = true;
        state.postgres = null;
      }
      return answer(0);
    }

    if (sub[0] === "start") {
      state.stopped = false;
      return answer(0);
    }

    if (sub[0] === "rm") {
      state.postgres = null;
      return answer(0);
    }

    if (sub[0] === "up") {
      if (options.fail === "new-start" && version === TARGET_VERSION) {
        return answer(1, "", "postgres exited");
      }
      if (!state.volumes.has(volume)) {
        state.volumes.set(volume, {});
      }
      state.postgres = { version: version, volume: volume };
      return answer(0);
    }

    if (sub[0] === "exec") {
      if (!state.postgres) {
        return answer(1, "", "service postgres is not running");
      }

      const tool = sub[3];
      const rows = state.volumes.get(state.postgres.volume);

      if (tool === "pg_isready") {
        return answer(0, "127.0.0.1:5432 - accepting connections");
      }

      if (tool === "psql") {
        const sql = sub[sub.length - 1];

        if (sql === "SHOW server_version") {
          return answer(0, `${state.postgres.version}.10 (Debian)\n`);
        }

        if (sql === COUNT_ROWS_QUERY) {
          if (
            options.fail === "count-after" &&
            state.postgres.version === TARGET_VERSION
          ) {
            const fewer = Object.assign({}, rows, { "public.Monitor": 11 });
            return answer(
              0,
              Object.keys(fewer)
                .sort()
                .map((table) => {
                  return `${table}|${fewer[table]}`;
                })
                .join("\n"),
            );
          }

          return answer(
            0,
            Object.keys(rows)
              .sort()
              .map((table) => {
                return `${table}|${rows[table]}`;
              })
              .join("\n"),
          );
        }

        if (sql === "ANALYZE") {
          return answer(0, "");
        }
      }

      if (tool === "pg_dump") {
        fs.writeFileSync(commandOptions.stdoutFile, JSON.stringify(rows));
        return answer(0);
      }

      if (tool === "pg_restore") {
        if (options.fail === "restore") {
          return answer(
            1,
            "",
            'pg_restore: error: could not execute query: ERROR:  type "x" does not exist',
          );
        }
        Object.assign(
          rows,
          JSON.parse(fs.readFileSync(commandOptions.stdinFile, "utf8")),
        );
        return answer(0);
      }
    }

    return answer(1, "", `unexpected: ${line}`);
  };

  return { state: state, runCommand: runCommand };
};

const runUpgrade = (config, dockerOptions, fileSystem) => {
  const cwd = installFolder(config === undefined ? BEFORE_CONFIG : config);
  const docker = fakeDocker(dockerOptions);
  const said = [];
  const code = upgradePostgres({
    cwd: cwd,
    // A disk that fills up as config.env is written (#13029), or fs.
    fileSystem: fileSystem,
    env: { PATH: "/usr/bin" },
    runCommand: docker.runCommand,
    sleep: () => {},
    log: (text) => {
      said.push(text);
    },
    now: new Date("2026-12-04T02:15:30Z"),
  });

  return {
    code: code,
    cwd: cwd,
    docker: docker.state,
    output: said.join("\n"),
    config: fs.readFileSync(path.join(cwd, "config.env"), "utf8"),
    lines: docker.state.calls.map((call) => {
      return call.line;
    }),
  };
};

describe("npm run upgrade-postgres moves PostgreSQL 15's data to 17", () => {
  test("it is the command the guide names, and npm start starts OneUptime on what it moved", () => {
    expect(JSON.parse(read("package.json")).scripts["upgrade-postgres"]).toBe(
      "node ./Scripts/Install/UpgradePostgres.js && npm run start",
    );
    expect(TEMPLATE).toContain(`\n# POSTGRES_VERSION=${TARGET_VERSION}\n`);
    expect(DEFAULT_VERSION).toBe("15");
  });

  test("dumps with 15, restores into 17 on a new volume, and sets config.env only once every row is there", () => {
    const result = runUpgrade();

    expect(result.code).toBe(0);
    expect(readSettings(result.config).get("POSTGRES_VERSION")).toBe("17");
    expect(readSettings(result.config).get("POSTGRES_VOLUME")).toBe(
      "postgres-17",
    );
    // The old volume holds what it held, and the new one the same rows.
    expect(result.docker.volumes.get(OLD_VOLUME)).toEqual(ROWS);
    expect(result.docker.volumes.get(NEW_VOLUME)).toEqual(ROWS);
    expect(result.docker.postgres).toEqual({
      version: "17",
      volume: NEW_VOLUME,
    });

    const dump = path.join(
      result.cwd,
      "Backups",
      "postgres-15-before-17-2026-12-04T0215Z.dump",
    );
    expect(JSON.parse(fs.readFileSync(dump, "utf8"))).toEqual(ROWS);

    // The dump is made by the PostgreSQL that made the data, the restore by the new one.
    const calls = result.docker.calls;
    const dumped = calls.findIndex((call) => {
      return call.line.includes(" pg_dump ");
    });
    const restored = calls.findIndex((call) => {
      return call.line.includes(" pg_restore ");
    });
    expect(calls[dumped].version).toBe("15");
    expect(calls[dumped].volume).toBe(OLD_VOLUME);
    expect(calls[restored].version).toBe("17");
    expect(calls[restored].volume).toBe(NEW_VOLUME);
    expect(calls[restored].line).toContain(RESTORE_FLAGS.join(" "));
    expect(dumped).toBeLessThan(restored);
    expect(result.lines[dumped]).toBe(
      "docker compose exec -T postgres pg_dump --format=custom -U postgres -d oneuptimedb",
    );

    // OneUptime stops first, and the old volume is never removed.
    expect(result.lines).toContain("docker compose stop");
    expect(result.lines).not.toContain(`docker volume rm ${OLD_VOLUME}`);
    expect(result.output).toContain(
      `remove the volume with docker volume rm ${OLD_VOLUME}`,
    );

    // A copy of config.env as it was, naming PostgreSQL 15, should it be wanted back (#13029).
    const copies = copiesIn(result.cwd);

    expect(copies).toHaveLength(1);
    expect(fs.readFileSync(path.join(result.cwd, copies[0]), "utf8")).toBe(
      BEFORE_CONFIG,
    );
    expect(result.output).toContain(
      `and npm start starts OneUptime on it. ${copies[0]} holds config.env as it was before.`,
    );
  });

  test("a disk that fills up as config.env is written: config.env as it was, nothing of the write left, and PostgreSQL 15 started again (#13029)", () => {
    const disk = fullDisk();
    const result = runUpgrade(undefined, undefined, disk);

    expect(result.code).toBe(1);
    expect(disk.failed).toBe(1);
    expect(result.config).toBe(BEFORE_CONFIG);
    expect(copiesIn(result.cwd)).toEqual([]);
    expect(result.output).toContain(
      "config.env could not be written, so it is as it was: the disk it is on is full (ENOSPC).",
    );
    expect(result.docker.postgres).toEqual({
      version: "15",
      volume: OLD_VOLUME,
    });
    expect(result.docker.volumes.get(OLD_VOLUME)).toEqual(ROWS);
    expect(result.output).toContain(
      "Nothing changed: OneUptime runs on PostgreSQL 15 and the oneuptime_postgres volume again, as config.env says.",
    );
  });

  test("a restore that fails leaves 15's data and config.env as they were, and starts OneUptime on them again", () => {
    const result = runUpgrade(undefined, { fail: "restore" });

    expect(result.code).toBe(1);
    expect(result.config).toBe(BEFORE_CONFIG);
    expect(result.docker.volumes.get(OLD_VOLUME)).toEqual(ROWS);
    expect(result.docker.volumes.has(NEW_VOLUME)).toBe(false);
    expect(result.docker.postgres).toEqual({
      version: "15",
      volume: OLD_VOLUME,
    });
    expect(result.docker.stopped).toBe(false);
    expect(result.output).toContain(
      'pg_restore could not restore the dump: pg_restore: error: could not execute query: ERROR:  type "x" does not exist.',
    );
    expect(result.output).toContain(
      "Nothing changed: OneUptime runs on PostgreSQL 15 and the oneuptime_postgres volume again, as config.env says.",
    );
  });

  test("rows that differ after the restore are a failure too, and named", () => {
    const result = runUpgrade(undefined, { fail: "count-after" });

    expect(result.code).toBe(1);
    expect(result.config).toBe(BEFORE_CONFIG);
    expect(result.docker.volumes.get(OLD_VOLUME)).toEqual(ROWS);
    expect(result.docker.volumes.has(NEW_VOLUME)).toBe(false);
    expect(result.output).toContain(
      "PostgreSQL 17 holds other rows than 15 did, in 1 tables: public.Monitor: 12 before, 11 after.",
    );
  });

  test("a new PostgreSQL that does not start puts the old one back", () => {
    const result = runUpgrade(undefined, { fail: "new-start" });

    expect(result.code).toBe(1);
    expect(result.config).toBe(BEFORE_CONFIG);
    expect(result.docker.postgres).toEqual({
      version: "15",
      volume: OLD_VOLUME,
    });
    expect(result.docker.volumes.get(OLD_VOLUME)).toEqual(ROWS);
  });

  test("an image it cannot pull stops it before anything stops", () => {
    const result = runUpgrade(undefined, { fail: "pull" });

    expect(result.code).toBe(1);
    expect(result.config).toBe(BEFORE_CONFIG);
    expect(result.lines).not.toContain("docker compose stop");
    expect(result.output).toContain(
      "Docker could not pull postgres:17: dial tcp: lookup registry-1.docker.io: no such host. On a server with no way to the internet, load the image with docker load first. Nothing changed.",
    );
  });

  test("a new volume left by a move that did not finish stops it before anything stops", () => {
    const result = runUpgrade(undefined, { volumes: [NEW_VOLUME] });

    expect(result.code).toBe(1);
    expect(result.lines).not.toContain("docker compose stop");
    expect(result.output).toContain(
      `remove it with docker volume rm ${NEW_VOLUME}, then run npm run upgrade-postgres again. Nothing changed.`,
    );
  });

  test("a PostgreSQL of your own is yours to move, and one on 17 has nothing to move", () => {
    const own = runUpgrade(
      BEFORE_CONFIG.replace(
        "DATABASE_HOST=postgres",
        "DATABASE_HOST=db.example.com",
      ),
    );

    expect(own.code).toBe(1);
    expect(own.lines).toEqual([]);
    expect(own.output).toContain(
      "config.env points OneUptime at a PostgreSQL of your own (DATABASE_HOST=db.example.com)",
    );

    const moved = runUpgrade(
      `${BEFORE_CONFIG}POSTGRES_VERSION=17\nPOSTGRES_VOLUME=postgres-17\n`,
    );

    expect(moved.code).toBe(0);
    expect(moved.lines).toEqual([]);
  });

  test("PgBouncer in front of the bundled PostgreSQL is the bundled one", () => {
    expect(usesBundledPostgres(new Map([["DATABASE_HOST", "pgbouncer"]]))).toBe(
      true,
    );
    expect(
      usesBundledPostgres(
        new Map([
          ["DATABASE_HOST", "pgbouncer"],
          ["PGBOUNCER_BACKEND_HOST", "db.internal"],
        ]),
      ),
    ).toBe(false);
    expect(usesBundledPostgres(new Map())).toBe(true);
  });

  test("its helpers", () => {
    expect(majorOf("15.10 (Debian 15.10-1.pgdg120+1)")).toBe(15);
    expect(majorOf("")).toBeNull();
    expect(volumeFor("17")).toBe("postgres-17");
    expect(stampOf(new Date("2026-12-04T02:15:30.123Z"))).toBe(
      "2026-12-04T0215Z",
    );
    expect(rowCountsOf("public.A|3\npublic.B|0\n\n")).toEqual(
      new Map([
        ["public.A", 3],
        ["public.B", 0],
      ]),
    );
    expect(
      rowCountDifferences(
        new Map([
          ["public.A", 3],
          ["public.B", 1],
        ]),
        new Map([
          ["public.A", 3],
          ["public.C", 1],
        ]),
      ),
    ).toEqual([
      "public.B: 1 before, missing after",
      "public.C: not there before",
    ]);
  });
});

describe("an install made before POSTGRES_VERSION stays on 15 until it moves", () => {
  const compose = read("docker-compose.base.yml");

  test("docker-compose.base.yml runs 15 on the postgres volume when config.env names neither, and declares 17's volume", () => {
    // From the registry IMAGE_REGISTRY names, when config.env names one (#12978).
    expect(compose).toContain(
      "    image: ${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}postgres:${POSTGRES_VERSION:-15}\n",
    );
    expect(compose).toContain(
      "      - ${POSTGRES_VOLUME:-postgres}:/var/lib/postgresql/data\n",
    );
    expect(compose).toMatch(
      new RegExp(
        `\\nvolumes:\\n  postgres:\\n(?:  #.*\\n)*  ${volumeFor(TARGET_VERSION)}:\\n`,
      ),
    );
  });

  test("the template names POSTGRES_VERSION in a comment only, so npm run update's merge adds it to no config.env", () => {
    const template = readSettings(TEMPLATE);

    expect(template.has("POSTGRES_VERSION")).toBe(false);
    expect(template.has("POSTGRES_VOLUME")).toBe(false);
    expect(TEMPLATE).toContain(
      `\n# POSTGRES_VERSION=${TARGET_VERSION}\n# POSTGRES_VOLUME=postgres\n`,
    );

    // The merge of a release before this one adds what the template sets, as this one does.
    for (const before of ["", BEFORE_CONFIG]) {
      const merged = readSettings(mergeEnvTemplate(TEMPLATE, before).contents);

      expect(merged.has("POSTGRES_VERSION")).toBe(false);
      expect(merged.has("POSTGRES_VOLUME")).toBe(false);
    }

    // A value already there is the install's own.
    const moved = mergeEnvTemplate(
      TEMPLATE,
      `${BEFORE_CONFIG}POSTGRES_VERSION=17\n`,
    );
    expect(readSettings(moved.contents).get("POSTGRES_VERSION")).toBe("17");
  });

  test("backup.sh and restore.sh dump and restore with the image of the PostgreSQL that runs", () => {
    for (const file of ["backup.sh", "restore.sh"]) {
      const code = read(file);

      expect(code).toContain(
        'POSTGRES_IMAGE="${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}postgres:${POSTGRES_VERSION:-15}"',
      );
      expect(code).not.toMatch(/postgres:15 \/usr\/bin/);
    }
  });
});

describe("npm start sets POSTGRES_VERSION: 17 for a new install, the data's own major version for one whose data is another's", () => {
  const config = (version) => {
    return {
      name: PROJECT,
      services: {
        postgres: {
          image: `postgres:${version}`,
          volumes: [
            {
              type: "volume",
              source: "postgres",
              target: "/var/lib/postgresql/data",
            },
          ],
        },
      },
      volumes: { postgres: { name: OLD_VOLUME } },
    };
  };

  const check = (options) => {
    const dir = installFolder(options.contents || "POSTGRES_VERSION=17\n");
    const calls = [];
    const findings = postgresDataFindings({
      runCommand: (command, args) => {
        calls.push([command].concat(args).join(" "));

        if (args[0] === "volume") {
          if (options.volume === false) {
            return {
              status: 1,
              stdout: "",
              stderr: `Error response from daemon: get ${OLD_VOLUME}: no such volume`,
            };
          }
          if (options.volume === "unreadable") {
            return {
              status: 1,
              stdout: "",
              stderr:
                "permission denied while trying to connect to the Docker daemon socket",
            };
          }
          return { status: 0, stdout: "" };
        }
        if (args[0] === "compose") {
          return { status: 0, stdout: "abc123\n" };
        }
        if (args[0] === "inspect") {
          return { status: 0, stdout: "postgres:15\n" };
        }
        if (args[0] === "run") {
          if (options.runs) {
            return options.runs.shift();
          }
          return options.data
            ? { status: 0, stdout: `${options.data}\n` }
            : { status: 1, stdout: "" };
        }
        return { status: 1, stdout: "" };
      },
      config: options.config || config("17"),
      settings: new Map(options.settings || [["DATABASE_HOST", "postgres"]]),
      fileSystem: options.fileSystem || fs,
      configPath: path.join(dir, "config.env"),
    });

    return {
      findings: findings,
      calls: calls,
      config: fs.readFileSync(path.join(dir, "config.env"), "utf8"),
    };
  };

  test("17 named on 15's data: config.env says 15, and the line says why", () => {
    const result = check({ data: "15" });

    expect(result.config).toBe("POSTGRES_VERSION=15\n");
    // Its id is the same from run to run (#12821).
    expect(result.findings).toEqual([
      {
        id: "postgres-data-version",
        level: "warn",
        message:
          "The oneuptime_postgres volume holds PostgreSQL 15's data, which PostgreSQL 17 (POSTGRES_VERSION in config.env) does not start on: config.env says POSTGRES_VERSION=15 now. npm run upgrade-postgres moves the data to a newer major version, as the upgrade guide describes.",
      },
    ]);
    // Read only, never pulled, with no network.
    expect(result.calls).toContain(
      "docker run --rm --name oneuptime_postgres-version-check --pull never --network none --entrypoint cat --volume oneuptime_postgres:/data:ro postgres:17 /data/PG_VERSION",
    );
    // Nothing of an install's is removed when the version could be read.
    expect(
      result.calls.filter((call) => {
        return call.startsWith("docker rm");
      }),
    ).toEqual([]);
  });

  test("a check that Docker was too slow for leaves no container behind, which would keep the volume in use", () => {
    const remove = "docker rm --force oneuptime_postgres-version-check";
    // The time limit ended `docker run`, which says nothing then.
    const cut = {
      status: null,
      signal: "SIGTERM",
      error: Object.assign(new Error("spawnSync docker ETIMEDOUT"), {
        code: "ETIMEDOUT",
      }),
      stdout: "",
      stderr: "",
    };
    const taken = {
      status: 125,
      stdout: "",
      stderr:
        'docker: Error response from daemon: Conflict. The container name "/oneuptime_postgres-version-check" is already in use by container "47af40cbd28a". You have to remove (or rename) that container to be able to reuse that name.\n',
    };
    const readsAndRemovals = (result) => {
      return result.calls
        .filter((call) => {
          return /^docker (run|rm) /.test(call);
        })
        .map((call) => {
          return call === remove ? "rm" : /postgres:\d+/.exec(call)[0];
        });
    };

    // Each one that was cut short is removed at once, and nothing is said.
    const slow = check({ runs: [cut, cut] });

    expect(readsAndRemovals(slow)).toEqual([
      "postgres:17",
      "rm",
      "postgres:15",
      "rm",
    ]);
    expect(slow.findings).toEqual([]);

    // One that Docker made only after that is removed by the next npm start,
    // which reads the version all the same.
    const next = check({ runs: [taken, { status: 0, stdout: "15\n" }] });

    expect(readsAndRemovals(next)).toEqual([
      "postgres:17",
      "rm",
      "postgres:17",
    ]);
    expect(next.config).toBe("POSTGRES_VERSION=15\n");
  });

  test("a new install: no POSTGRES_VERSION and no volume yet, so config.env says 17 before PostgreSQL first starts", () => {
    const result = check({
      contents: "HOST=oneuptime.example.com\n",
      config: config(DEFAULT_VERSION),
      volume: false,
    });

    expect(result.config).toBe(
      `HOST=oneuptime.example.com\nPOSTGRES_VERSION=${TARGET_VERSION}\n`,
    );
    expect(result.findings).toEqual([
      {
        id: "postgres-new-install-version",
        level: "ok",
        message:
          "A new install: PostgreSQL 17 makes its data in the oneuptime_postgres volume, as config.env says now (POSTGRES_VERSION=17).",
      },
    ]);
    // Nothing is read from a volume that is not there.
    expect(
      result.calls.filter((call) => {
        return call.startsWith("docker run");
      }),
    ).toEqual([]);

    // An empty setting is none, as Docker Compose reads it.
    expect(
      check({
        contents: "POSTGRES_VERSION=\n",
        settings: [["POSTGRES_VERSION", ""]],
        config: config(DEFAULT_VERSION),
        volume: false,
      }).config,
    ).toBe(`POSTGRES_VERSION=${TARGET_VERSION}\n`);
  });

  test("a new install on a disk that fills up as config.env is written: config.env as it was, and the line says it starts on 15 (#13029)", () => {
    const disk = fullDisk();
    const result = check({
      contents: "HOST=oneuptime.example.com\n",
      config: config(DEFAULT_VERSION),
      volume: false,
      fileSystem: disk,
    });

    expect(disk.failed).toBe(1);
    expect(result.config).toBe("HOST=oneuptime.example.com\n");
    expect(result.findings).toEqual([
      {
        id: "postgres-new-install-version",
        level: "warn",
        message: `A new install starts on PostgreSQL ${TARGET_VERSION}, but config.env could not be written (ENOSPC: no space left on device, write), so it starts on ${DEFAULT_VERSION}. For ${TARGET_VERSION}, set POSTGRES_VERSION=${TARGET_VERSION} in config.env before OneUptime first starts.`,
      },
    ]);
  });

  test("a new install whose images come from the registry IMAGE_REGISTRY names runs the stock image there, so config.env says 17 the same (#12978)", () => {
    const moved = config(DEFAULT_VERSION);
    moved.services.postgres.image = `registry.example.com:5000/oneuptime/postgres:${DEFAULT_VERSION}`;

    const result = check({
      contents: "HOST=oneuptime.example.com\n",
      settings: [
        ["DATABASE_HOST", "postgres"],
        ["IMAGE_REGISTRY", "registry.example.com:5000/oneuptime"],
      ],
      config: moved,
      volume: false,
    });

    expect(result.config).toBe(
      `HOST=oneuptime.example.com\nPOSTGRES_VERSION=${TARGET_VERSION}\n`,
    );
    expect(
      result.findings.map((finding) => {
        return finding.id;
      }),
    ).toEqual(["postgres-new-install-version"]);

    // Under a registry config.env does not name, it is an image of one's own: nothing.
    const own = check({
      contents: "HOST=oneuptime.example.com\n",
      config: moved,
      volume: false,
    });

    expect(own.findings).toEqual([]);
    expect(own.config).toBe("HOST=oneuptime.example.com\n");
  });

  test("no volume yet, but a POSTGRES_VERSION of its own, an image of its own, or a volume Docker would not say is missing: nothing", () => {
    for (const options of [
      {
        settings: [
          ["DATABASE_HOST", "postgres"],
          ["POSTGRES_VERSION", "15"],
        ],
        config: config(DEFAULT_VERSION),
        volume: false,
      },
      { config: config("16"), volume: false },
      { config: config(DEFAULT_VERSION), volume: "unreadable" },
    ]) {
      const result = check({
        contents: "HOST=oneuptime.example.com\n",
        ...options,
      });

      expect(result.findings).toEqual([]);
      expect(result.config).toBe("HOST=oneuptime.example.com\n");
    }
  });

  test("the same major version, an unreadable volume, or a PostgreSQL of one's own: nothing", () => {
    expect(check({ data: "17" }).findings).toEqual([]);
    expect(check({}).findings).toEqual([]);
    expect(
      check({ data: "15", settings: [["DATABASE_HOST", "db.example.com"]] })
        .findings,
    ).toEqual([]);

    const postgis = config("17");
    postgis.services.postgres.image = "postgis/postgis:17-3.4";
    expect(check({ data: "15", config: postgis }).findings).toEqual([]);
  });

  test("the volume is the one the postgres service mounts its data from", () => {
    expect(dataVolumeOf(config("17"))).toBe(OLD_VOLUME);
    expect(dataVolumeOf({ services: {} })).toBeNull();
  });
});

describe("going back to a release from before POSTGRES_VERSION, which runs 15 on the postgres volume", () => {
  const OLD_COMPOSE = "services:\n  postgres:\n    image: postgres:15\n";
  const NEW_COMPOSE = read("docker-compose.base.yml");

  const refusal = (settings, shown) => {
    const asked = [];
    const said = postgresGoingBackRefusal({
      runGit: (args) => {
        asked.push(args.join(" "));
        return shown === null
          ? { status: 128, stdout: "", stderr: "fatal: bad object" }
          : { status: 0, stdout: shown };
      },
      cwd: "/srv/oneuptime",
      ref: "17.3.0",
      settings: new Map(settings),
      target: "17.3.0",
    });

    return { said: said, asked: asked };
  };

  test("after npm run upgrade-postgres: refused, as it would start on the data from before the move", () => {
    const result = refusal(
      [
        ["POSTGRES_VERSION", "17"],
        ["POSTGRES_VOLUME", "postgres-17"],
      ],
      OLD_COMPOSE,
    );

    expect(result.asked).toEqual(["show 17.3.0:docker-compose.base.yml"]);
    expect(result.said).toBe(
      "17.3.0 runs PostgreSQL 15 on the postgres volume, not PostgreSQL 17 on postgres-17, where npm run upgrade-postgres moved this install's data: it would start on the data as it was before the move, or on none, so nothing was updated or restarted.",
    );
  });

  test("an install that started on 17: refused, as 15 does not start on its data", () => {
    expect(refusal([["POSTGRES_VERSION", "17"]], OLD_COMPOSE).said).toBe(
      "17.3.0 runs PostgreSQL 15, which does not start on this install's PostgreSQL 17 data, so nothing was updated or restarted.",
    );
  });

  test("15 on the postgres volume, a release that reads POSTGRES_VERSION, a PostgreSQL of one's own, or a compose file that cannot be read: going back goes on", () => {
    expect(refusal([], OLD_COMPOSE)).toEqual({ said: null, asked: [] });
    expect(refusal([["POSTGRES_VERSION", "17"]], NEW_COMPOSE).said).toBeNull();
    expect(
      refusal(
        [
          ["POSTGRES_VERSION", "17"],
          ["DATABASE_HOST", "db.example.com"],
        ],
        OLD_COMPOSE,
      ).said,
    ).toBeNull();
    expect(refusal([["POSTGRES_VERSION", "17"]], null).said).toBeNull();
  });
});
