"use strict";

/**
 * The Time Zone Data workflow (issue #9999): is OneUptime's time zone data
 * as new as IANA's latest tz database release, and if it is not, is there a
 * release to move to (#11829)?
 *
 * British Columbia moved to permanent UTC-7 in tzdata 2026b (April 2026),
 * and OneUptime still carried 2024b in November, an hour off for everyone
 * there; nothing said its copies of the tz database had fallen behind.
 * Scripts/TimeZoneData/CheckTimeZoneData.js reads IANA's latest release,
 * the one each copy carries and, for a copy that is behind, what its project
 * has released since. ReportTimeZoneData.js keeps one issue while there is
 * something to do:
 *
 *   - releases order by year, then letters (2026f after 2026b, 2027a after
 *     2026z), and IANA's release and its date are read from its version
 *     file and NEWS;
 *   - a copy behind with a release to move to is "behind" for the grace
 *     period after that release came out, then "overdue", which fails the
 *     run;
 *   - one whose project has not released the data is "waiting", which fails
 *     nothing and keeps no issue open - this was red every Monday for data
 *     ClickHouse had not released - until it has lasted half a year: a
 *     project may have stopped, as chrono-tz did at 2025b (#14528);
 *   - a copy, or what its project has released, that could not be read fails
 *     the run: never "nothing to do";
 *   - no data reaches a ClickHouse line that is no longer supported, so only
 *     the lines ClickHouse still supports count, and the check says when the pinned
 *     one is not among them and which to move to;
 *   - the issue opens on the first day there is something to do, is
 *     rewritten while there is, and closes, saying why, once there is not;
 *     only an issue with exactly its title counts;
 *   - the copies read are the jiff-tzdb the Cargo lockfiles pin (the
 *     server's, which rust/crates/ou-tz reads; no lockfile builds chrono-tz,
 *     stuck at 2025b, any more: #14528), the moment-timezone the Common
 *     lockfile pins (the browser bundles') and docker-compose.base.yml's
 *     ClickHouse, read from mirror.gcr.io - not its Postgres, which cuts
 *     nothing in a zone (a status page's days reach it as instants,
 *     #10039), and no Node.js image: the server is Rust, and no image that
 *     still runs Node.js shows a time.
 *
 * And the workflow around them: weekly and by hand, the report on main
 * only and the only job that may write issues. Nothing here reaches the
 * network or Docker.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const yaml = require("js-yaml");
const {
  CARGO_LOCKFILES,
  GRACE_DAYS,
  WAIT_DAYS,
  assess,
  clickhouseMoves,
  clickhouseReleases,
  clickhouseSupport,
  compareReleases,
  composeImage,
  crateReleases,
  issueBody,
  jiffTzdbReleaseFromTzname,
  jiffTzdbVersionsFromCargoLock,
  mirrorImage,
  momentTimezoneVersionFromLockfile,
  npmReleases,
  parseRelease,
  readIanaRelease,
  readSource,
  sourcesToRead,
} = require("../../Scripts/TimeZoneData/CheckTimeZoneData.js");
const {
  ISSUE_LABELS,
  ISSUE_TITLE,
  closingComment,
  findOpenIssue,
  issueAction,
  reportTimeZoneData,
} = require("../../Scripts/TimeZoneData/ReportTimeZoneData.js");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const WORKFLOW = path.join(
  REPO_ROOT,
  ".github",
  "workflows",
  "time-zone-data.yml",
);

const NEWS = [
  "News for the tz database",
  "",
  "Release 2026f - 2026-10-27 23:16:49 -0700",
  "",
  "  Briefly:",
  "    Cuba will not fall back 2026-11-01; stays on -04 through 2027-11-07.",
  "",
  "Release 2026e - 2026-09-29 10:01:02 -0700",
  "",
  "Release 2026b - 2026-04-22 12:00:00 -0700",
  "",
  "    British Columbia moved to permanent -07 on 2026-03-09.",
].join("\n");

const LATEST = {
  version: "2026f",
  date: "2026-10-27",
  published: "2026-10-28T06:16:49.000Z",
};

/*
 * A copy as readSource gives it: behind with nothing to move to, unless
 * `more` says otherwise.
 */
function source(name, release, more) {
  return {
    name: name,
    role: `${name}'s role`,
    where: `${name}'s place`,
    update: `update ${name}.`,
    release: release,
    error: release ? null : "docker: not found",
    available: null,
    looked: [],
    ...more,
  };
}

// The same, with a release to move to.
function movable(name, release, date) {
  return source(name, release, {
    available: { version: "9.9.9", date: date, line: null, newest: "9.9.9" },
  });
}

function checkOf(sources, now) {
  return assess({
    latest: LATEST,
    sources: sources,
    now: now,
    graceDays: GRACE_DAYS,
    waitDays: WAIT_DAYS,
  });
}

function statusesOf(check) {
  return check.sources.map((candidate) => {
    return candidate.status;
  });
}

// ClickHouse's SECURITY.md, as utils/security-generator writes it.
const SECURITY = [
  "The following versions of ClickHouse server are currently supported with security updates:",
  "",
  "| Version | Supported |",
  "|:-|:-|",
  "| 26.12 | ✔️ |",
  "| 26.11 | ✔️ |",
  "| 26.10 | ✔️ |",
  "| 26.9 | ❌ |",
  "| 26.8 | ✔️ |",
  "| 26.7 | ❌ |",
  "| 26.3 | ✔️ |",
  "| 25.* | ❌ |",
  "",
  "## Reporting a Vulnerability",
].join("\n");

// ClickHouse's utils/list-versions/version_date.tsv: newest first.
const VERSION_DATES = [
  "v26.12.11.7-stable\t2026-12-29",
  "v26.12.1.2964-stable\t2026-12-19",
  "v26.11.34.11-stable\t2026-12-29",
  "v26.10.42.50-stable\t2026-12-29",
  "v26.9.59.12-stable\t2026-12-17",
  "v26.8.80.15-lts\t2026-12-29",
  "v26.8.9.4-lts\t2026-09-12",
  "v26.8.10.3-lts\t2026-09-13",
  "v26.7.37.6-stable\t2026-10-22",
  "v26.3.87.14-lts\t2026-12-29",
  "",
].join("\n");

// A fake gh: answers `issue list` with `issues`, records every call.
function fakeGh(issues) {
  const calls = [];
  const gh = (args) => {
    calls.push(args);

    if (args[0] === "issue" && args[1] === "list") {
      return JSON.stringify(issues);
    }

    return "";
  };

  return { gh, calls };
}

describe("tz database releases", () => {
  test("read as a year and letters, and nothing else", () => {
    expect(parseRelease("2026f")).toEqual({ year: 2026, letters: "f" });
    expect(parseRelease(" 2024b\n")).toEqual({ year: 2024, letters: "b" });
    expect(parseRelease("2026")).toBeNull();
    expect(parseRelease("f")).toBeNull();
    expect(parseRelease("")).toBeNull();
    expect(parseRelease(null)).toBeNull();
    expect(parseRelease("2026F")).toBeNull();
  });

  test.each([
    ["2026b", "2026f", -1],
    ["2026f", "2026b", 1],
    ["2026f", "2026f", 0],
    ["2025z", "2026a", -1],
    ["2027a", "2026z", 1],
    ["2024b", "2026b", -1],
    // A release past z, should one come: longer letters are later.
    ["2026z", "2026aa", -1],
  ])("%s against %s is %i", (a, b, expected) => {
    expect(compareReleases(a, b)).toBe(expected);
  });

  test("a value that is not a release is refused, not ordered", () => {
    expect(() => {
      return compareReleases("2026f", "latest");
    }).toThrow("Not a tz database release: latest");
  });

  test("IANA's latest release is its version file's, dated by its NEWS line", () => {
    expect(readIanaRelease("2026f\n", NEWS)).toEqual(LATEST);
    expect(readIanaRelease("2026b", NEWS)).toEqual({
      version: "2026b",
      date: "2026-04-22",
      published: "2026-04-22T19:00:00.000Z",
    });
  });

  test("a version file that names no release, or no NEWS line for it, is an error", () => {
    expect(() => {
      return readIanaRelease("<html>", NEWS);
    }).toThrow("IANA's version file does not name a release");
    expect(() => {
      return readIanaRelease("2027a", NEWS);
    }).toThrow("IANA's NEWS has no line for release 2027a.");
  });
});

describe("what the check reads", () => {
  test("moment-timezone's version is the one packages/Common's lockfile installs", () => {
    const lockfile = fs.readFileSync(
      path.join(REPO_ROOT, "packages", "Common", "package-lock.json"),
      "utf8",
    );
    const packageJson = JSON.parse(
      fs.readFileSync(
        path.join(REPO_ROOT, "packages", "Common", "package.json"),
        "utf8",
      ),
    );

    const version = momentTimezoneVersionFromLockfile(lockfile);

    expect(version).toMatch(/^\d+\.\d+\.\d+$/);
    expect(packageJson.dependencies["moment-timezone"]).toBe(`^${version}`);
    expect(() => {
      return momentTimezoneVersionFromLockfile('{"packages": {}}');
    }).toThrow("no moment-timezone");
  });

  test("jiff-tzdb's versions are the ones a Cargo.lock builds from crates.io", () => {
    const lockfile = [
      "version = 4",
      "",
      "[[package]]",
      'name = "jiff"',
      'version = "1.1.1"',
      'source = "registry+https://github.com/rust-lang/crates.io-index"',
      "",
      "[[package]]",
      'name = "jiff-tzdb"',
      'version = "1.0.0"',
      'source = "registry+https://github.com/rust-lang/crates.io-index"',
      'checksum = "12e71a1b68a875a44a33bb7a1dd84392cb77145a3367a552a3cfe6a4f5cf3afc"',
      "",
      "[[package]]",
      'name = "jiff-tzdb"',
      'version = "0.1.4"',
      'source = "registry+https://github.com/rust-lang/crates.io-index"',
      "",
      "[[package]]",
      'name = "jiff-tzdb-platform"',
      'version = "1.0.0"',
      'source = "registry+https://github.com/rust-lang/crates.io-index"',
      "",
      "[[package]]",
      'name = "jiff-tzdb"',
      'version = "1.1.0"',
      'source = "git+https://github.com/BurntSushi/jiff#abc"',
    ].join("\n");

    // A git checkout is not a crates.io crate: the check could not read it.
    expect(jiffTzdbVersionsFromCargoLock(lockfile)).toEqual(["0.1.4", "1.0.0"]);
    expect(
      jiffTzdbVersionsFromCargoLock('[[package]]\nname = "jiff"\n'),
    ).toEqual([]);
  });

  test("both Cargo lockfiles the images are built from pin one jiff-tzdb, the one Cargo.toml asks for and ou-tz reads", () => {
    const manifest = fs.readFileSync(
      path.join(REPO_ROOT, "rust", "Cargo.toml"),
      "utf8",
    );
    const wanted = /^jiff-tzdb = "(\d+)\.(\d+)"/m.exec(manifest);

    expect(CARGO_LOCKFILES).toEqual(["rust/Cargo.lock", "ee/Rust/Cargo.lock"]);
    expect(wanted).not.toBeNull();
    for (const lockfile of CARGO_LOCKFILES) {
      const versions = jiffTzdbVersionsFromCargoLock(
        fs.readFileSync(path.join(REPO_ROOT, lockfile), "utf8"),
      );

      expect({ lockfile, versions: versions.length }).toEqual({
        lockfile,
        versions: 1,
      });
      expect(versions[0].startsWith(`${wanted[1]}.${wanted[2]}.`)).toBe(true);
    }

    // The crate every zone of the server comes from reads that copy.
    expect(
      fs.readFileSync(
        path.join(REPO_ROOT, "rust", "crates", "ou-tz", "Cargo.toml"),
        "utf8",
      ),
    ).toMatch(/^jiff-tzdb\.workspace = true$/m);
  });

  test("no Cargo lockfile builds chrono-tz, whose data stopped at 2025b (#14528)", () => {
    /*
     * The check reads jiff-tzdb's release only: a crate that brought
     * chrono-tz back would work out times with data nothing checks.
     */
    for (const lockfile of CARGO_LOCKFILES) {
      expect({
        lockfile,
        chronoTz: /^name = "chrono-tz"$/m.test(
          fs.readFileSync(path.join(REPO_ROOT, lockfile), "utf8"),
        ),
      }).toEqual({ lockfile, chronoTz: false });
    }
  });

  test("jiff-tzdb's release is the VERSION of its tzname.rs", () => {
    expect(
      jiffTzdbReleaseFromTzname(
        'pub(super) static VERSION: &str = "2026f";\n\npub(super) static TZNAME_TO_OFFSET: &[(&str, core::ops::Range<usize>)] = &[',
      ),
    ).toBe("2026f");
    expect(() => {
      return jiffTzdbReleaseFromTzname(
        "pub(super) static TZNAME_TO_OFFSET: &[(&str, core::ops::Range<usize>)] = &[",
      );
    }).toThrow("names no VERSION");
  });

  test("a Docker Hub image is read from mirror.gcr.io, another registry's from that registry", () => {
    expect(mirrorImage("clickhouse/clickhouse-server:26.7.38.18")).toBe(
      "mirror.gcr.io/clickhouse/clickhouse-server:26.7.38.18",
    );
    expect(mirrorImage("postgres:15")).toBe(
      "mirror.gcr.io/library/postgres:15",
    );
    expect(mirrorImage("public.ecr.aws/docker/library/node:26")).toBe(
      "public.ecr.aws/docker/library/node:26",
    );
    expect(mirrorImage("localhost:5000/clickhouse:1")).toBe(
      "localhost:5000/clickhouse:1",
    );
  });

  test("a Compose service's image is read from its own block", () => {
    const compose = [
      "services:",
      "  clickhouse:",
      "    # a comment",
      "    image: clickhouse/clickhouse-server:26.7.38.18",
      "  postgres:",
      '    image: "postgres:15"',
      "  valkey:",
      "    restart: always",
      "  other:",
      "    image: other:1",
    ].join("\n");

    expect(composeImage(compose, "clickhouse")).toBe(
      "clickhouse/clickhouse-server:26.7.38.18",
    );
    expect(composeImage(compose, "postgres")).toBe("postgres:15");
    expect(() => {
      return composeImage(compose, "valkey");
    }).toThrow("docker-compose.base.yml's valkey names no image.");
    expect(() => {
      return composeImage(compose, "missing");
    }).toThrow("no service missing");
  });

  test("the copies are the server's jiff-tzdb, the browser's moment-timezone and Compose's ClickHouse - not Postgres, nor Node.js", () => {
    const sources = sourcesToRead();
    const names = sources.map((candidate) => {
      return candidate.name;
    });
    const compose = fs.readFileSync(
      path.join(REPO_ROOT, "docker-compose.base.yml"),
      "utf8",
    );
    const jiffTzdb = jiffTzdbVersionsFromCargoLock(
      fs.readFileSync(path.join(REPO_ROOT, "rust", "Cargo.lock"), "utf8"),
    )[0];

    expect(names).toEqual([
      `jiff-tzdb ${jiffTzdb}`,
      expect.stringMatching(/^moment-timezone \d+\.\d+\.\d+$/),
      `ClickHouse ${composeImage(compose, "clickhouse").split(":").pop()}`,
    ]);
    // The server's and the Enterprise Edition's binaries carry the same one.
    expect(sources[0].where).toBe("rust/Cargo.lock, ee/Rust/Cargo.lock");
    /*
     * Postgres cuts no day in a zone: a status page's days reach it as
     * instants worked out with jiff-tzdb's data (#10039), so its zoneinfo is
     * no copy to keep current. Nor is Node.js's ICU: the server is Rust, and
     * the images that still run Node.js (the browser runner, the SIP voice
     * gateway) show no time.
     */
    expect(
      names.some((name) => {
        return name.startsWith("Postgres") || name.startsWith("Node.js");
      }),
    ).toBe(false);

    for (const candidate of sources) {
      expect(typeof candidate.read).toBe("function");
      expect(typeof candidate.look).toBe("function");
      expect(candidate.role).toBeTruthy();
      expect(candidate.update).toMatch(/\.$/);
      // Where the pin is, which the issue sends people to.
      for (const file of candidate.where.split(", ")) {
        const text = fs.readFileSync(path.join(REPO_ROOT, file), "utf8");

        expect({
          file,
          pin: text.includes(candidate.name.split(" ").pop()),
        }).toEqual({ file, pin: true });
      }
    }
  });

  test("ClickHouse is the patch the Helm chart pins too", () => {
    const compose = fs.readFileSync(
      path.join(REPO_ROOT, "docker-compose.base.yml"),
      "utf8",
    );
    const values = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime", "values.yaml"),
        "utf8",
      ),
    );
    const tag = composeImage(compose, "clickhouse").split(":").pop();

    // A patch, not a line: the line's early builds lack 2026b (#9999).
    expect(tag).toMatch(/^\d+\.\d+\.\d+\.\d+$/);
    expect(values.clickhouse.image.tag).toBe(tag);
    expect(values.clickhouseOperator.altinity.image.tag).toBe(tag);
    expect(values.clickhouseOperator.altinity.keeper.image.tag).toBe(
      `${tag}-alpine`,
    );
  });
});

describe("what each project has released", () => {
  test("moment-timezone's releases and their days are read from npm's document, without pre-releases and deprecated ones", () => {
    const document = {
      "dist-tags": { latest: "0.6.10" },
      versions: {
        "0.6.10": {},
        "0.6.9": {},
        "0.7.0-beta.1": {},
        "0.6.8": { deprecated: "broken data" },
      },
      time: {
        created: "2013-11-05T19:06:31.000Z",
        "0.6.8": "2026-11-01T10:00:00.000Z",
        "0.6.9": "2026-11-02T10:00:00.000Z",
        "0.6.10": "2026-11-20T10:00:00.000Z",
      },
    };

    // By number: 0.6.10 is after 0.6.9.
    expect(npmReleases(JSON.stringify(document))).toEqual([
      { version: "0.6.9", date: "2026-11-02T10:00:00.000Z" },
      { version: "0.6.10", date: "2026-11-20T10:00:00.000Z" },
    ]);
  });

  test("jiff-tzdb's are read from crates.io's index, without yanked ones", () => {
    const line = (vers, pubtime, yanked) => {
      return JSON.stringify({ name: "jiff-tzdb", vers, pubtime, yanked });
    };

    expect(
      crateReleases(
        [
          line("0.1.10", "2026-11-14T17:39:05Z", false),
          line("1.0.0", "2026-11-15T21:46:36Z", false),
          line("1.0.1", "2027-01-05T12:00:00Z", true),
          line("1.0.2", "2027-01-06T12:00:00Z", false),
          "",
        ].join("\n"),
      ).map((release) => {
        return `${release.version} ${release.date}`;
      }),
    ).toEqual([
      "0.1.10 2026-11-14T17:39:05Z",
      "1.0.0 2026-11-15T21:46:36Z",
      "1.0.2 2027-01-06T12:00:00Z",
    ]);
  });

  test("ClickHouse's are read from the list it keeps, with their line and whether it has long-term support", () => {
    const releases = clickhouseReleases(VERSION_DATES);

    expect(releases).toHaveLength(10);
    expect(releases[0].version).toBe("26.3.87.14");
    // 26.8.10.3 is after 26.8.9.4, and the newest of all is last.
    expect(
      releases
        .filter((release) => {
          return release.line === "26.8";
        })
        .map((release) => {
          return release.version;
        }),
    ).toEqual(["26.8.9.4", "26.8.10.3", "26.8.80.15"]);
    expect(releases[releases.length - 1]).toEqual({
      version: "26.12.11.7",
      date: "2026-12-29",
      tag: "v26.12.11.7-stable",
      line: "26.12",
      longTerm: false,
    });
  });

  test.each([
    ["npm's document", npmReleases, "{}", "lists no release"],
    [
      "npm's document",
      npmReleases,
      '{"versions": {"0.6.9": {}}}',
      "gives no day for 0.6.9",
    ],
    ["crates.io's index", crateReleases, "", "lists no release"],
    [
      "crates.io's index",
      crateReleases,
      '{"vers": "1.0.0", "yanked": false}',
      "gives no day for 1.0.0",
    ],
    [
      "ClickHouse's list",
      clickhouseReleases,
      "404: Not Found",
      "lists no release",
    ],
    [
      "ClickHouse's SECURITY.md",
      clickhouseSupport,
      "# Security\n\nMoved to the docs.",
      "lists no supported line",
    ],
    [
      "ClickHouse's SECURITY.md",
      clickhouseSupport,
      "| 26.8 | until August |",
      "lists no supported line",
    ],
    [
      "ClickHouse's SECURITY.md",
      clickhouseSupport,
      "| 26.12 | ✔️ |\n| 26.8 | partly |",
      'says "partly" for 26.8',
    ],
  ])(
    "%s, written otherwise than expected, is an error, not an empty answer (%#)",
    (name, read, text, message) => {
      expect(() => {
        return read(text);
      }).toThrow(message);
    },
  );
});

describe("where a ClickHouse pin can go", () => {
  const support = clickhouseSupport(SECURITY);
  const releases = clickhouseReleases(VERSION_DATES);
  const linesOf = (moves) => {
    return moves.lines.map((candidate) => {
      return candidate.line;
    });
  };

  test("off a line that is no longer supported, it is to the newest with long-term support first, never to an older one", () => {
    const moves = clickhouseMoves("26.7.38.18", support, releases);

    expect(moves.supported).toBe(false);
    expect(moves.supportedLines).toEqual([
      "26.12",
      "26.11",
      "26.10",
      "26.8",
      "26.3",
    ]);
    // 26.3 has long-term support too, but ClickHouse does not go back.
    expect(linesOf(moves)).toEqual(["26.8", "26.12", "26.11", "26.10"]);
    expect(moves.lines[0].longTerm).toBe(true);
    expect(
      moves.lines[0].releases.map((release) => {
        return release.version;
      }),
    ).toEqual(["26.8.9.4", "26.8.10.3", "26.8.80.15"]);
  });

  test("on a line that is still supported, it is to its own later releases first", () => {
    const moves = clickhouseMoves("26.8.10.3", support, releases);

    expect(moves.supported).toBe(true);
    expect(linesOf(moves)).toEqual(["26.8", "26.12", "26.11", "26.10"]);
    expect(
      moves.lines[0].releases.map((release) => {
        return release.version;
      }),
    ).toEqual(["26.8.80.15"]);
    expect(linesOf(clickhouseMoves("26.11.34.11", support, releases))).toEqual([
      "26.12",
    ]);
    expect(linesOf(clickhouseMoves("26.12.11.7", support, releases))).toEqual(
      [],
    );
  });

  test("a year ClickHouse writes off as a whole counts for each of its lines", () => {
    expect(clickhouseMoves("25.7.4.11", support, releases).supported).toBe(
      false,
    );
  });

  test("a line the table does not name, or no way off a dead one, is an error", () => {
    expect(() => {
      return clickhouseMoves("27.1.1.1", support, releases);
    }).toThrow("SECURITY.md does not name 27.1");
    expect(() => {
      return clickhouseMoves(
        "26.9.59.12",
        clickhouseSupport("| 26.9 | ❌ |\n| 26.8 | ✔️ |"),
        releases,
      );
    }).toThrow("no longer fixes 26.9, and its version_date.tsv lists no later");
  });
});

/*
 * ClickHouse's copy read through the check's own code, over ClickHouse's
 * files and GitHub's API as they answer. The pin is Compose's, so the lines
 * are of the year after it: they stay later when it moves.
 */
describe("ClickHouse's newer releases", () => {
  const pinned = composeImage(
    fs.readFileSync(path.join(REPO_ROOT, "docker-compose.base.yml"), "utf8"),
    "clickhouse",
  )
    .split(":")
    .pop();
  const pinnedLine = pinned.split(".").slice(0, 2).join(".");
  const year = Number(pinned.split(".")[0]) + 1;
  const longTerm = `${year}.3`;
  const newest = `${year}.4`;
  // Twenty releases of the line with long-term support, one a day.
  const days = Array.from({ length: 20 }, (_, index) => {
    return index + 1;
  });
  const versionDates = [
    `v${newest}.2.5-stable\t2099-04-20`,
    ...[...days].reverse().map((day) => {
      return `v${longTerm}.${day}.7-lts\t2099-03-${String(day).padStart(2, "0")}`;
    }),
  ].join("\n");

  let asked;

  // `dataOf` is the tz release a tag is built with; `broken` a URL's part.
  function serve({ dataOf, broken }) {
    asked = [];
    jest.spyOn(global, "setTimeout").mockImplementation((callback) => {
      callback();
    });
    jest.spyOn(global, "fetch").mockImplementation(async (url) => {
      const text = () => {
        if (url.endsWith("/SECURITY.md")) {
          return `| ${newest} | ✔️ |\n| ${longTerm} | ✔️ |\n| ${pinnedLine} | ❌ |`;
        }

        if (url.endsWith("/version_date.tsv")) {
          return versionDates;
        }

        const tag = /\/contents\/contrib\/cctz\?ref=v(.+)-\w+$/.exec(url);

        if (tag) {
          asked.push(tag[1]);
          return JSON.stringify({ type: "submodule", sha: tag[1] });
        }

        return `${dataOf(/\/cctz\/(.+)\/testdata\/version$/.exec(url)[1])}\n`;
      };
      const ok = !(broken && url.includes(broken));

      return { ok, status: ok ? 200 : 503, text };
    });
  }

  function readClickhouse(release) {
    const clickhouse = sourcesToRead().find((candidate) => {
      return candidate.name.startsWith("ClickHouse");
    });

    return readSource(
      {
        ...clickhouse,
        read: () => {
          return release;
        },
      },
      { ...LATEST, version: "2099a" },
    );
  }

  const dayOf = (version) => {
    return version.startsWith(`${longTerm}.`)
      ? Number(version.split(".")[2])
      : 0;
  };

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("none carries the data: it says which it read, and there is nothing to move to", async () => {
    serve({
      dataOf: () => {
        return "2026e";
      },
    });

    const read = await readClickhouse("2026e");

    expect(read.error).toBeNull();
    expect(read.available).toBeNull();
    expect(read.looked).toEqual([`${longTerm}.20.7`, `${newest}.2.5`]);
    expect(read.line).toEqual({
      pinned: pinnedLine,
      supported: false,
      supportedLines: [newest, longTerm],
      moveTo: { line: longTerm, longTerm: true, newest: `${longTerm}.20.7` },
    });
  });

  test("some do: it finds the first, whose day the grace period counts from, without reading them all", async () => {
    serve({
      dataOf: (version) => {
        return dayOf(version) >= 14 ? "2099a" : "2026e";
      },
    });

    const read = await readClickhouse("2026e");

    expect(read.available).toEqual({
      version: `${longTerm}.14.7`,
      date: "2099-03-14",
      line: longTerm,
      newest: `${longTerm}.20.7`,
    });
    expect(asked.length).toBeLessThan(8);
  });

  test("only a line without long-term support does: that is the one to move to", async () => {
    serve({
      dataOf: (version) => {
        return version.startsWith(`${newest}.`) ? "2099b" : "2026e";
      },
    });

    expect((await readClickhouse("2026e")).available).toEqual({
      version: `${newest}.2.5`,
      date: "2099-04-20",
      line: newest,
      newest: `${newest}.2.5`,
    });
  });

  test("a copy that is current asks for no release, but its line is still read", async () => {
    serve({});

    const read = await readClickhouse("2099a");

    expect(asked).toEqual([]);
    expect(read.available).toBeUndefined();
    expect(read.line.supported).toBe(false);
    expect(checkOf([read], "2099-04-20T00:00:00.000Z").toDo).toBe(0);
  });

  test.each(["SECURITY.md", "version_date.tsv", "api.github.com", "testdata"])(
    "%s does not answer: the run fails and the issue says so, never that there is nothing to do",
    async (broken) => {
      serve({
        broken,
        dataOf: () => {
          return "2026e";
        },
      });

      const read = await readClickhouse("2026e");

      expect(read.error).toContain(broken);
      expect(read.error).toContain("it answered 503");

      const check = checkOf([read], "2026-11-19T12:00:00.000Z");

      expect(statusesOf(check)).toEqual(["unread"]);
      expect(check.fails).toBe(true);
      expect(issueAction(null, check)).toBe("create");
    },
  );

  test("a network's bad moment is asked again", async () => {
    serve({
      dataOf: () => {
        return "2026e";
      },
    });

    const answer = global.fetch.getMockImplementation();

    global.fetch.mockImplementationOnce(async () => {
      throw new TypeError("fetch failed", { cause: new Error("ECONNRESET") });
    });
    global.fetch.mockImplementation(answer);

    expect((await readClickhouse("2026e")).error).toBeNull();
  });

  test("GitHub's token goes to GitHub's API, and nowhere else", async () => {
    const before = process.env.GH_TOKEN;

    process.env.GH_TOKEN = "a-token";
    try {
      serve({
        dataOf: () => {
          return "2026e";
        },
      });
      await readClickhouse("2026e");
    } finally {
      if (before === undefined) {
        delete process.env.GH_TOKEN;
      } else {
        process.env.GH_TOKEN = before;
      }
    }

    const withToken = global.fetch.mock.calls.filter(([, options]) => {
      return options.headers.Authorization === "Bearer a-token";
    });

    expect(withToken.length).toBeGreaterThan(0);
    for (const [url, options] of global.fetch.mock.calls) {
      expect({ url, token: Boolean(options.headers.Authorization) }).toEqual({
        url,
        token: url.startsWith("https://api.github.com/"),
      });
    }
  });
});

describe("each copy against IANA's latest release", () => {
  test("a copy with the latest release is current, and nothing fails", () => {
    const check = checkOf(
      [source("moment-timezone", "2026f"), source("ClickHouse", "2026f")],
      "2026-12-30T00:00:00.000Z",
    );

    expect(statusesOf(check)).toEqual(["current", "current"]);
    expect(check.lagging).toBe(0);
    expect(check.toDo).toBe(0);
    expect(check.fails).toBe(false);
  });

  test("a copy behind with no release to move to is waiting: nothing to do, and nothing fails (#11829)", () => {
    // Two months after IANA's release, as on every red Monday.
    const check = checkOf(
      [source("moment-timezone", "2026f"), source("ClickHouse", "2026e")],
      "2026-12-29T00:00:00.000Z",
    );

    expect(statusesOf(check)).toEqual(["current", "waiting"]);
    expect(check.lagging).toBe(1);
    expect(check.toDo).toBe(0);
    expect(check.fails).toBe(false);
  });

  test("a project that has not followed IANA for half a year is something to do, though no pin can move", () => {
    const waiting = checkOf(
      [source("chrono-tz", "2025b")],
      "2027-04-26T06:16:48.000Z",
    );
    const stalled = checkOf(
      [source("chrono-tz", "2025b")],
      "2027-04-26T06:16:50.000Z",
    );

    expect(WAIT_DAYS).toBe(180);
    expect(statusesOf(waiting)).toEqual(["waiting"]);
    expect(waiting.sources[0].until).toBe("2027-04-26T06:16:49.000Z");
    expect(statusesOf(stalled)).toEqual(["stalled"]);
    expect(stalled.toDo).toBe(1);
    // Red would ask, every week, for a release nobody here can make.
    expect(stalled.fails).toBe(false);
  });

  test("a copy with a release to move to is behind, not failing, for the grace period after that release", () => {
    const check = checkOf(
      [
        source("moment-timezone", "2026f"),
        // Out ten weeks after IANA's: the month to move starts there.
        movable("ClickHouse", "2026e", "2027-01-05"),
      ],
      "2027-02-03T12:00:00.000Z",
    );

    expect(statusesOf(check)).toEqual(["current", "behind"]);
    expect(check.lagging).toBe(1);
    expect(check.toDo).toBe(1);
    expect(check.fails).toBe(false);
    expect(check.sources[1].until).toBe("2027-02-04T00:00:00.000Z");
  });

  test("a pin that has not moved after the grace period is overdue, and fails the run", () => {
    const check = checkOf(
      [
        movable("jiff-tzdb", "2026e", "2026-11-14T17:39:05Z"),
        movable("ClickHouse", "2025a", "2027-01-05"),
      ],
      "2027-02-05T00:00:00.000Z",
    );

    expect(statusesOf(check)).toEqual(["overdue", "overdue"]);
    expect(check.fails).toBe(true);
  });

  test("a copy that could not be read fails the run at once", () => {
    const check = checkOf(
      [source("moment-timezone", "2026f"), source("ClickHouse", null)],
      "2026-11-19T12:00:00.000Z",
    );

    expect(check.sources[1].status).toBe("unread");
    expect(check.lagging).toBe(0);
    expect(check.toDo).toBe(1);
    expect(check.fails).toBe(true);
  });

  test("a copy behind that nobody looked for a release of is unread, not waiting", () => {
    const check = checkOf(
      [source("ClickHouse", "2026e", { available: undefined })],
      "2026-11-19T12:00:00.000Z",
    );

    expect(statusesOf(check)).toEqual(["unread"]);
    expect(check.fails).toBe(true);
  });

  test("a copy newer than IANA's release (read before the version file moved) is current", () => {
    expect(
      checkOf([source("moment-timezone", "2027a")], "2026-11-19T12:00:00.000Z")
        .sources[0].status,
    ).toBe("current");
  });

  test("the grace period is a month: long enough to move a pin", () => {
    expect(GRACE_DAYS).toBe(30);
  });
});

describe("the issue's text", () => {
  const line = {
    pinned: "26.7",
    supported: false,
    supportedLines: ["26.12", "26.11", "26.10", "26.8", "26.3"],
    moveTo: { line: "26.8", longTerm: true, newest: "26.8.80.15" },
  };
  const check = checkOf(
    [
      source("moment-timezone 0.6.6", "2026f"),
      source("jiff-tzdb 1.0.0", "2026e", {
        available: {
          version: "1.0.1",
          date: "2026-11-14T17:39:05Z",
          line: null,
          newest: "1.0.2",
        },
      }),
      source("ClickHouse 26.7.38.18", "2026e", {
        line,
        looked: ["26.8.80.15", "26.12.11.7", "26.11.34.11"],
      }),
      source("Postgres 15", null),
    ],
    "2026-11-19T12:00:00.000Z",
  );
  const body = issueBody(check);
  const nothingToDo = issueBody(
    checkOf([check.sources[0], check.sources[2]], "2026-12-29T12:00:00.000Z"),
  );

  test("names IANA's latest release, its date, and how many copies are older", () => {
    expect(body).toContain(
      "IANA's latest time zone database release is **2026f**, of 2026-10-27. 2 of the 4 copies",
    );
    expect(body).not.toContain("There is nothing to do");
  });

  test("has a row for every copy, with its release and status", () => {
    expect(body).toContain(
      "| moment-timezone 0.6.6 | moment-timezone 0.6.6's role | 2026f | Current |",
    );
    expect(body).toContain(
      "| jiff-tzdb 1.0.0 | jiff-tzdb 1.0.0's role | 2026e | Behind |",
    );
    expect(body).toContain(
      "| ClickHouse 26.7.38.18 | ClickHouse 26.7.38.18's role | 2026e | Not released yet |",
    );
    expect(body).toContain(
      "| Postgres 15 | Postgres 15's role | ? | Could not be read |",
    );
  });

  test("says what to move each pin to, and how", () => {
    expect(body).toContain(
      "- **jiff-tzdb 1.0.0** (jiff-tzdb 1.0.0's place): 1.0.1, of 2026-11-14, is the first release with 2026f, and 1.0.2 the newest. To move there, update jiff-tzdb 1.0.0. The workflow fails from 2026-12-14 if it has not moved.",
    );
    expect(body).not.toContain("update moment-timezone 0.6.6");
  });

  test("keeps what there is only to wait for apart from what there is to do", () => {
    const [toDo, waiting] = body
      .split("### To do")[1]
      .split("### Waiting for a release");

    expect(toDo).toContain("**jiff-tzdb 1.0.0**");
    expect(toDo).toContain("**Postgres 15**");
    expect(toDo).toContain("`docker: not found`");
    expect(toDo).not.toContain("**ClickHouse 26.7.38.18**");
    expect(waiting).toContain(
      "- **ClickHouse 26.7.38.18** (ClickHouse 26.7.38.18's place): no release carries 2026f yet (read: 26.8.80.15, 26.12.11.7 and 26.11.34.11). If there is still none on 2027-04-26",
    );
    expect(waiting).not.toContain("update ClickHouse 26.7.38.18");
  });

  test("with a copy behind and no release to move to, says that there is nothing to do yet", () => {
    expect(nothingToDo).toContain(
      "1 of the 2 copies of the tz database OneUptime computes and shows times with is older. There is nothing to do yet: no release carries the new data.",
    );
    expect(nothingToDo).not.toContain("### To do");
    expect(
      issueBody(checkOf([check.sources[0]], "2026-12-29T12:00:00.000Z")),
    ).toContain(
      "0 of the 1 copies of the tz database OneUptime computes and shows times with are older. There is nothing to do.",
    );
  });

  test("says when ClickHouse no longer supports the pinned line, and which line to move to", () => {
    for (const text of [body, nothingToDo]) {
      expect(text).toContain("### ClickHouse 26.7 gets no fixes any more");
      expect(text).toContain(
        "ClickHouse fixes 26.12, 26.11, 26.10, 26.8 and 26.3",
      );
      expect(text).toContain(
        "The line to move to is **26.8**, the newest with long-term support, now at 26.8.80.15.",
      );
    }
    expect(
      issueBody(
        checkOf(
          [
            source("ClickHouse 26.8.80.15", "2026f", {
              line: { ...line, pinned: "26.8", supported: true },
            }),
          ],
          "2026-12-29T12:00:00.000Z",
        ),
      ),
    ).not.toContain("gets no fixes any more");
  });

  test.each([
    [
      "its own line",
      { ...line, pinned: "26.8", supported: true },
      "26.8",
      "is the first release of its 26.8 line with 2026f, and 26.8.99.1 the newest. To move there",
    ],
    [
      "another line, and its own is still supported",
      { ...line, pinned: "26.6", supported: true },
      "26.8",
      "the newest. 26.6, the line pinned, has no release with it yet, but still gets fixes, so one may come. To move there",
    ],
    [
      "another line, and its own is not supported any more",
      line,
      "26.8",
      "the newest. 26.7, the line pinned, will never have one. To move there",
    ],
  ])(
    "a ClickHouse release to move to, of %s",
    (name, pinnedLine, moveLine, expected) => {
      expect(
        issueBody(
          checkOf(
            [
              source("ClickHouse", "2026e", {
                line: pinnedLine,
                available: {
                  version: "26.8.95.3",
                  date: "2027-01-20",
                  line: moveLine,
                  newest: "26.8.99.1",
                },
              }),
            ],
            "2027-01-25T12:00:00.000Z",
          ),
        ),
      ).toContain(expected);
    },
  );

  test("a project that has stopped following IANA: says what can be done all the same", () => {
    expect(
      issueBody(
        checkOf([source("chrono-tz 0.10.4", "2025b")], "2027-06-01T00:00:00Z"),
      ),
    ).toContain(
      "no release carries 2026f, more than 180 days after IANA's. Ask its project for one, or read the zones from another copy",
    );
  });

  test("a project whose releases could not be read: says what its copy carries, and what went wrong", () => {
    expect(
      issueBody(
        checkOf(
          [
            source("ClickHouse", "2026e", {
              error: "https://api.github.com/x could not be read:\nit `broke`.",
            }),
          ],
          "2026-11-19T12:00:00.000Z",
        ),
      ),
    ).toContain(
      "carries 2026e, and what its project has released since could not be read, so nobody knows whether there is something to do: `https://api.github.com/x could not be read: it broke .`.",
    );
  });

  test("says when the workflow fails, and names the tests that pin British Columbia", () => {
    expect(body).toContain(
      "fails once a release with the new data has been out for 30 days",
    );
    expect(body).toContain(
      "`packages/Common/Tests/Types/TimezoneBritishColumbia.test.ts` (moment-timezone)",
    );
    expect(body).toContain(
      "`rust/crates/ou-tz/tests/british_columbia.rs` (the server's, jiff-tzdb)",
    );
    for (const test of [
      "packages/Common/Tests/Types/TimezoneBritishColumbia.test.ts",
      "rust/crates/ou-tz/tests/british_columbia.rs",
    ]) {
      expect({
        test,
        exists: fs.existsSync(path.join(REPO_ROOT, test)),
      }).toEqual({ test, exists: true });
    }
  });
});

describe("the one issue", () => {
  const behind = checkOf(
    [
      source("moment-timezone", "2026f"),
      movable("ClickHouse", "2026e", "2026-11-10"),
    ],
    "2026-11-19T12:00:00.000Z",
  );
  const current = checkOf(
    [source("moment-timezone", "2026f"), source("ClickHouse", "2026f")],
    "2026-12-19T12:00:00.000Z",
  );
  const waiting = checkOf(
    [source("moment-timezone", "2026f"), source("ClickHouse", "2026e")],
    "2026-12-19T12:00:00.000Z",
  );
  const stalled = checkOf(
    [source("moment-timezone", "2026f"), source("ClickHouse", "2026e")],
    "2027-12-19T12:00:00.000Z",
  );
  const unread = checkOf(
    [source("moment-timezone", "2026f"), source("ClickHouse", null)],
    "2026-11-19T12:00:00.000Z",
  );

  test.each([
    [null, behind, "create"],
    [42, behind, "update"],
    [null, unread, "create"],
    [42, current, "close"],
    [null, current, "nothing"],
    // Behind, with no release to move to: no issue asks for the impossible.
    [42, waiting, "close"],
    [null, waiting, "nothing"],
    [null, stalled, "create"],
    [42, stalled, "update"],
    // A check that does not say what there is to do is not one with nothing.
    [null, { sources: [] }, "create"],
  ])("open issue %p: %#", (openIssue, check, action) => {
    expect(issueAction(openIssue, check)).toBe(action);
  });

  test("only an open issue with exactly its title counts", () => {
    expect(
      findOpenIssue(
        fakeGh([
          { number: 7, title: `Re: ${ISSUE_TITLE}` },
          { number: 8, title: ISSUE_TITLE },
        ]).gh,
      ),
    ).toBe(8);
    expect(
      findOpenIssue(fakeGh([{ number: 7, title: `${ISSUE_TITLE}?` }]).gh),
    ).toBeNull();
    expect(findOpenIssue(fakeGh([]).gh)).toBeNull();
  });

  test("a pin to move and no issue: it opens one, labelled as a follow-up bug", () => {
    const { gh, calls } = fakeGh([]);
    const bodyFile = path.join(os.tmpdir(), "issue.md");

    expect(reportTimeZoneData({ check: behind, gh, bodyFile })).toEqual({
      action: "create",
      openIssue: null,
    });
    expect(calls[1]).toEqual([
      "issue",
      "create",
      "--title",
      ISSUE_TITLE,
      "--body-file",
      bodyFile,
      "--label",
      "follow-up",
      "--label",
      "bug",
    ]);
    expect(ISSUE_LABELS).toEqual(["follow-up", "bug"]);
  });

  test("an issue open and a pin still to move: it rewrites the text", () => {
    const { gh, calls } = fakeGh([{ number: 12, title: ISSUE_TITLE }]);

    reportTimeZoneData({ check: behind, gh, bodyFile: "issue.md" });

    expect(calls[1]).toEqual([
      "issue",
      "edit",
      "12",
      "--body-file",
      "issue.md",
    ]);
  });

  test("every copy current and an issue open: it closes it, saying so", () => {
    const { gh, calls } = fakeGh([{ number: 12, title: ISSUE_TITLE }]);

    reportTimeZoneData({ check: current, gh, bodyFile: "issue.md" });

    expect(calls[1].slice(0, 3)).toEqual(["issue", "close", "12"]);
    expect(calls[1][4]).toContain("carries 2026f, IANA's latest release");
  });

  test("no release to move to and an issue open: it closes it, and does not claim that every copy is current", () => {
    const { gh, calls } = fakeGh([{ number: 12, title: ISSUE_TITLE }]);

    reportTimeZoneData({ check: waiting, gh, bodyFile: "issue.md" });

    expect(calls[1].slice(0, 3)).toEqual(["issue", "close", "12"]);
    expect(calls[1][4]).toBe(closingComment(waiting));
    expect(closingComment(waiting)).toBe(
      "There is nothing to do about this for now. ClickHouse carries 2026e, and no release to move to carries 2026f yet. The weekly Time Zone Data check opens an issue again once there is something to do.",
    );
    // A dead line is what the next data will not come to.
    expect(
      closingComment({
        ...waiting,
        sources: [
          {
            ...waiting.sources[1],
            line: {
              pinned: "26.7",
              supported: false,
              moveTo: { line: "26.8" },
            },
          },
        ],
      }),
    ).toContain(
      "ClickHouse 26.7 gets no fixes any more, so the data will only come with a move to a later line: 26.8, as things stand.",
    );
  });

  test("nothing to do and no issue: nothing is written", () => {
    for (const check of [current, waiting]) {
      const { gh, calls } = fakeGh([]);

      reportTimeZoneData({ check, gh, bodyFile: "issue.md" });

      expect(calls).toHaveLength(1);
    }
  });
});

describe("the workflow", () => {
  const workflow = yaml.load(fs.readFileSync(WORKFLOW, "utf8"));
  const on = workflow.on || workflow[true];

  test("runs weekly, by hand, and for a pull request that changes the check", () => {
    expect(on.schedule).toHaveLength(1);
    expect(on.schedule[0].cron).toMatch(/^\d+ \d+ \* \* \d$/);
    expect(on).toHaveProperty("workflow_dispatch");
    expect(on.pull_request.paths).toEqual(
      expect.arrayContaining([
        ".github/workflows/time-zone-data.yml",
        "Scripts/TimeZoneData/**",
      ]),
    );
    expect(on).not.toHaveProperty("push");
  });

  test("reads the repository and nothing more, but in the report job", () => {
    expect(workflow.permissions).toEqual({ contents: "read" });
    expect(workflow.jobs.check.permissions).toBeUndefined();
    expect(workflow.jobs.report.permissions).toEqual({
      contents: "read",
      issues: "write",
    });
  });

  test("runs the check, keeps its output for the report, and reports on main only", () => {
    const checkSteps = JSON.stringify(workflow.jobs.check.steps);

    expect(checkSteps).toContain("Scripts/TimeZoneData/CheckTimeZoneData.js");
    expect(checkSteps).toContain("time-zone-data-check");
    // GitHub's API answers a runner without a token a few times an hour.
    expect(
      workflow.jobs.check.steps.find((step) => {
        return step.id === "check";
      }).env,
    ).toEqual({ GH_TOKEN: "${{ github.token }}" });
    expect(workflow.jobs.report.needs).toBe("check");
    expect(workflow.jobs.report.if).toContain(
      "github.ref == 'refs/heads/main'",
    );
    expect(workflow.jobs.report.if).toContain(
      "github.event_name != 'pull_request'",
    );
    expect(workflow.jobs.report.if).toContain("!cancelled()");
    expect(JSON.stringify(workflow.jobs.report.steps)).toContain(
      "Scripts/TimeZoneData/ReportTimeZoneData.js",
    );
  });

  test("reads ClickHouse's pinned patch from mirror.gcr.io, nothing from Docker Hub without an account", () => {
    const clickhouse = sourcesToRead().find((candidate) => {
      return candidate.name.startsWith("ClickHouse");
    });

    // A patch is never pushed again: the mirror's copy is the one people pull.
    expect(clickhouse.image).toMatch(
      /^mirror\.gcr\.io\/clickhouse\/clickhouse-server:\d+\.\d+\.\d+\.\d+$/,
    );
    // The image is named in the script, not mirrored for the whole job.
    expect(JSON.stringify(workflow.jobs.check.steps)).not.toContain(
      "docker-hub-mirror",
    );
  });
});
