"use strict";

/**
 * Whether an older release runs on the database today's release leaves, by
 * the migrations the releases really had (#18703). npm run rollback refused
 * every release before 18.7.0: it looked in git for the files of the
 * migrations of the releases before 18.8, which 18.8 does not have, and took
 * each one it did not find for one that breaks the older release.
 *
 * What those migrations take away stands in a record beside the list of
 * them. NpmRollback.test.js has the rest of the check, with made-up releases.
 *
 * The two tables read here, and that record, hold `oneuptime rollback` to the
 * same answers (rust/crates/ou-ops/tests/ops/rollback_check.rs, #18707).
 */

const fs = require("fs");
const path = require("path");
const zlib = require("zlib");
const {
  MIGRATIONS_FOLDER,
  TAKE_AWAY_FILE,
  checkGoingBack,
  whySqlBreaks,
} = require("../../Scripts/Install/RollbackCheck");
const {
  NODE_MIGRATIONS_FILES,
  OWN_MIGRATIONS_FOLDER,
} = require("../../Scripts/Install/ReleaseMigrations");
const MigrationContract = require("../../Scripts/Postgres/MigrationContract");

const { contractChangesOf, statementsOf } = MigrationContract;
const REPO_ROOT = path.resolve(__dirname, "..", "..");

const read = (file) => {
  return fs.readFileSync(path.join(REPO_ROOT, file), "utf8");
};

const RECORD = JSON.parse(read(TAKE_AWAY_FILE));
const { releases: RELEASES } = JSON.parse(
  read("Tests/Ops/Fixtures/MigrationsOfOlderReleases.json"),
);

// The finished list, by the names a database records.
const LISTED = read(NODE_MIGRATIONS_FILES[0])
  .trim()
  .split("\n")
  .map((line) => {
    return line.split("\t")[1].trim();
  });

// The server's own migrations, by file: the last ones of the finished list are SQL there too.
const OWN = fs
  .readdirSync(path.join(REPO_ROOT, OWN_MIGRATIONS_FOLDER))
  .filter((file) => {
    return !LISTED.includes(file.replace(/^(\d{13})-(.+)\.sql$/, "$2$1"));
  });

const recordedNameOf = (file) => {
  return (
    RECORD.filesNamedOtherwise[file] ||
    file.replace(/^(\d{13})-(.+)\.ts$/, "$2$1")
  );
};

const fileOf = (name) => {
  const otherwise = Object.entries(RECORD.filesNamedOtherwise).find((entry) => {
    return entry[1] === name;
  });

  return otherwise ? otherwise[0] : name.replace(/^(.+)(\d{13})$/, "$2-$1.ts");
};

// The files of a release's migrations: what no later release brought, and what it brought itself.
const filesAt = (version) => {
  const index = RELEASES.findIndex((release) => {
    return release.version === version;
  });
  const later = new Set(
    RELEASES.slice(index + 1).flatMap((release) => {
      return release.brought;
    }),
  );
  const files = LISTED.map(fileOf).concat(
    RELEASES.slice(0, index + 1).flatMap((release) => {
      return release.brought;
    }),
  );

  return Array.from(new Set(files)).filter((file) => {
    return !later.has(file);
  });
};

/*
 * git, as a checkout of today's release sees it: HEAD is this folder, and a
 * tag of a release from before 18.8 has the files of its migrations.
 * `unreadable`: the files git cannot show.
 */
const gitOf = (unreadable) => {
  return (args) => {
    const answer = (stdout) => {
      return { status: 0, stdout: stdout };
    };

    if (args[0] === "ls-tree") {
      const folder = args[args.length - 1];

      if (args[2] !== "HEAD") {
        return answer(
          folder === `${MIGRATIONS_FOLDER}/`
            ? filesAt(args[2])
                .map((file) => {
                  return `${folder}${file}\n`;
                })
                .join("")
            : "",
        );
      }

      return answer(
        fs.existsSync(path.join(REPO_ROOT, folder))
          ? fs
              .readdirSync(path.join(REPO_ROOT, folder))
              .map((file) => {
                return `${folder}${file}\n`;
              })
              .join("")
          : "",
      );
    }

    const file = args[1].replace(/^HEAD:/, "");

    return args[1] === file ||
      (unreadable || []).includes(path.posix.basename(file)) ||
      !fs.existsSync(path.join(REPO_ROOT, file))
      ? { status: 128, stdout: "" }
      : answer(read(file));
  };
};

const goingBackTo = (version, unreadable, from) => {
  return checkGoingBack({
    runGit: gitOf(unreadable),
    cwd: "/x",
    from: from
      ? { version: from, ref: from }
      : { version: "18.8.0", ref: "HEAD" },
    to: { version: version, ref: version },
  });
};

describe("going back from today's release, by the migrations the releases had (#18703)", () => {
  // The last one is the first release with the Rust server: it has no tag of the older kind.
  test.each(RELEASES.slice(0, -1))(
    "to $version: only a migration that takes away what it uses stops it, by its name",
    ({ version, breaking }) => {
      const has = new Set(filesAt(version).map(recordedNameOf));

      expect(goingBackTo(version)).toEqual({
        checked: true,
        reason: null,
        since:
          OWN.length +
          LISTED.filter((name) => {
            return !has.has(name);
          }).length,
        breaking: breaking,
        unread: [],
      });
    },
  );

  test("the table has the first of each minor release of 18, and those of 17", () => {
    const versions = RELEASES.map((release) => {
      return release.version;
    });

    expect(versions).toEqual(
      expect.arrayContaining(
        ["17.0.0", "17.1.0", "17.2.0", "17.3.0"].concat(
          [0, 1, 2, 3, 4, 5, 6, 7].map((minor) => {
            return `18.${minor}.0`;
          }),
        ),
      ),
    );
  });

  test("the one migration of 18.7.4 that the finished list lacks takes nothing away", () => {
    expect(RECORD.alsoRan.map(fileOf)).toEqual(
      RELEASES.find((release) => {
        return release.version === "18.7.4";
      }).brought,
    );
    expect(goingBackTo("18.7.0", [], "18.7.4")).toEqual({
      checked: true,
      reason: null,
      since: 1,
      breaking: [],
      unread: [],
    });
  });

  test("one of the server's own that git cannot show is said to be unread, and nothing is said to break the release", () => {
    const own = OWN[OWN.length - 1];
    const check = goingBackTo("18.3.0", [own]);

    expect(check.breaking).toEqual([]);
    expect(check.unread).toEqual([own]);
  });
});

describe("what the migrations of the releases before 18.8 take away (typeorm_migrations_take_away.json)", () => {
  const TYPE_CHANGE = "changes a column's type";
  // What each of them takes away by the SQL it ran, which the server runs for older databases.
  const bySql = new Map(
    JSON.parse(
      zlib
        .gunzipSync(
          fs.readFileSync(
            path.join(
              REPO_ROOT,
              "rust/crates/ou-db-pg/baseline/typeorm_bridge.json.gz",
            ),
          ),
        )
        .toString("utf8"),
    ).map((migration) => {
      const sql = migration.steps
        .filter((step) => {
          return step.sql;
        })
        .map((step) => {
          return `${step.sql};`;
        });

      return [
        migration.name,
        contractChangesOf({
          up: statementsOf(sql),
          down: [],
          marker: null,
          markerProblem: null,
        }),
      ];
    }),
  );
  const isTypeChange = (change) => {
    return change.kind === TYPE_CHANGE;
  };

  test("is what their SQL drops and renames, what a loop wrote included", () => {
    const dropping = Array.from(bySql).filter((entry) => {
      return !entry[1].every(isTypeChange);
    });

    expect(dropping.length).toBeGreaterThan(70);

    for (const [name, changes] of dropping) {
      const first = changes.find((change) => {
        return !isTypeChange(change);
      });

      expect(`${name}: ${RECORD.takeAway[name]}`).toContain(
        `${name}: ${first.says}`,
      );
    }
  });

  test("names nothing else but types that change, and one column that code renamed", () => {
    const others = Object.keys(RECORD.takeAway).filter((name) => {
      return (bySql.get(name) || []).every(isTypeChange);
    });
    const words = others.map((name) => {
      return RECORD.takeAway[name];
    });

    expect(
      words.filter((says) => {
        return !says.startsWith("changes the type of the column ");
      }),
    ).toEqual([
      'renames the column "telemetryServiceId" of "TelemetryException" to "serviceId"',
    ]);
  });

  test("leaves out a type's change only where the column holds longer text", () => {
    const leftOut = Array.from(bySql).filter((entry) => {
      return entry[1].length > 0 && !RECORD.takeAway[entry[0]];
    });

    expect(leftOut.length).toBeGreaterThan(20);

    for (const [name, changes] of leftOut) {
      for (const change of changes) {
        expect(`${name} ${change.says}`).toMatch(
          / to (?:text|character varying(?:\(\d+\))?)$/,
        );
      }
    }
  });

  test("every name is one of the finished list", () => {
    const listed = new Set(LISTED);
    const names = Object.keys(RECORD.takeAway).concat(
      Object.values(RECORD.filesNamedOtherwise),
    );

    expect(
      names.filter((name) => {
        return !listed.has(name);
      }),
    ).toEqual([]);
  });
});

describe("a migration in SQL is judged as oneuptime rollback judges it (#18707)", () => {
  const { cases } = JSON.parse(
    read("Tests/Ops/Fixtures/SqlMigrationsJudged.json"),
  );

  test.each(cases)("$name", ({ sql, version, why }) => {
    expect(whySqlBreaks(sql, version, MigrationContract)).toBe(why || null);
  });
});
