/*
 * Is OneUptime's time zone data as new as IANA's latest tz database release,
 * and if it is not, is there a release to move to?
 *
 *   node Scripts/TimeZoneData/CheckTimeZoneData.js [--output <directory>]
 *
 * OneUptime computes and shows times with three copies of the tz database,
 * each updated on its own schedule (issue #9999: British Columbia moved to
 * permanent UTC-7 in tzdata 2026b, and OneUptime still carried 2024b seven
 * months later):
 *
 *   - jiff-tzdb's bundled data (rust/Cargo.lock, ee/Rust/Cargo.lock), which
 *     the server reads through rust/crates/ou-tz to work out every rotation,
 *     handoff, restriction, maintenance window, report, summary and status
 *     page day, and to write dates in the reader's zone (issue #14528: it
 *     was chrono-tz's, stuck at 2025b);
 *   - moment-timezone's bundled data (packages/Common), with which the
 *     browser bundles show and take times in the reader's zone;
 *   - ClickHouse's built-in data, which cuts charts' days in the reader's
 *     zone (docker-compose.base.yml's image, as the Helm chart pins too).
 *
 * Node.js's ICU is no longer one. The server has been Rust since the Node.js
 * server was removed (9d77202ce4e is the last commit that had it): the
 * images that still run Node.js, the browser runner and the SIP voice
 * gateway, compute and show no times, and the others build with it only.
 *
 * Postgres's zoneinfo is no copy OneUptime reads either: the server cuts a
 * status page's uptime days with jiff-tzdb's data and hands them to it as
 * instants (issue #10039), so no zone reaches the database, whichever
 * Postgres - a node's old image, a managed one - runs it.
 *
 * It reads IANA's latest release (data.iana.org) and the release each copy
 * carries (jiff-tzdb's from the crate the Cargo lockfiles pin, moment's from
 * the npm package the lockfile pins, ClickHouse's by running the image). For
 * a copy that is behind it then reads the later releases of its project:
 * crates.io's, npm's, and those of the lines ClickHouse still supports. A pin
 * can only move to a release that exists, so what follows depends on it
 * (#11829):
 *
 *   - a release carries the new data: the pin is to be moved, and the check
 *     exits 1 once that release has been out for longer than GRACE_DAYS;
 *   - none does: there is nothing to move to, and nothing fails. But a
 *     project may never follow (chrono-tz stopped at 2025b, and the server
 *     was an hour off in British Columbia: #14528), so WAIT_DAYS after
 *     IANA's release it is something to do too: ask it, or replace it;
 *   - something could not be read: that is no answer, and it exits 1.
 *
 * ClickHouse supports a line ("26.7") for a few months, one with long-term
 * support for a year, and no new data reaches it after that. So the check
 * says when the pinned line is no longer supported, and which to move to.
 *
 * It writes check.json and issue.md to --output (default
 * output/time-zone-data), for ReportTimeZoneData.js, which keeps an issue
 * while there is something to do. GH_TOKEN, when set, reads GitHub's API.
 *
 * Plain CommonJS with no dependencies: the Time Zone Data workflow runs it
 * on a bare runner. Its pure functions are exported for
 * Tests/Ops/TimeZoneData.test.js.
 */
const childProcess = require("child_process");
const fs = require("fs");
const os = require("os");
const path = require("path");

const REPOSITORY = path.resolve(__dirname, "..", "..");

// How long a release with IANA's latest data may be out before the check
// fails for the pin that has not moved to it.
const GRACE_DAYS = 30;

/*
 * How long a project may take to release IANA's data before waiting for it
 * is no longer enough. The ones that do follow took up to 98 (moment-timezone
 * for 2025c) and 71 (jiff-tzdb for 2026b).
 */
const WAIT_DAYS = 180;

const IANA_VERSION_URL = "https://data.iana.org/time-zones/tzdb/version";
const IANA_NEWS_URL = "https://data.iana.org/time-zones/tzdb/NEWS";

const MOMENT_TIMEZONE_URL = "https://registry.npmjs.org/moment-timezone";
const JIFF_TZDB_URL = "https://index.crates.io/ji/ff/jiff-tzdb";

const GITHUB_API = "https://api.github.com";
const CLICKHOUSE_FILES = "https://raw.githubusercontent.com/ClickHouse";
const CLICKHOUSE_SUPPORT_URL = `${CLICKHOUSE_FILES}/ClickHouse/master/SECURITY.md`;
const CLICKHOUSE_RELEASES_URL = `${CLICKHOUSE_FILES}/ClickHouse/master/utils/list-versions/version_date.tsv`;

const DAY_MS = 24 * 60 * 60 * 1000;

const RELEASE = /^(\d{4})([a-z]+)$/;

// A release ("2026f") as its year and letters, or null.
function parseRelease(version) {
  const match = RELEASE.exec(String(version || "").trim());

  if (!match) {
    return null;
  }

  return { year: Number(match[1]), letters: match[2] };
}

/*
 * -1, 0 or 1 as release `a` is older than, the same as or newer than `b`.
 * Releases are a year and letters: 2026f after 2026b, 2027a after 2026z.
 */
function compareReleases(a, b) {
  const left = parseRelease(a);
  const right = parseRelease(b);

  if (!left || !right) {
    throw new Error(`Not a tz database release: ${!left ? a : b}`);
  }

  if (left.year !== right.year) {
    return left.year < right.year ? -1 : 1;
  }

  if (left.letters.length !== right.letters.length) {
    return left.letters.length < right.letters.length ? -1 : 1;
  }

  if (left.letters === right.letters) {
    return 0;
  }

  return left.letters < right.letters ? -1 : 1;
}

/*
 * IANA's latest release and the day it was published, from the tzdb
 * directory's `version` file and the first "Release" line of its NEWS:
 * "Release 2026f - 2026-10-27 23:16:49 -0700".
 */
function readIanaRelease(versionText, newsText) {
  const version = String(versionText || "").trim();

  if (!parseRelease(version)) {
    throw new Error(`IANA's version file does not name a release: ${version}`);
  }

  const line = new RegExp(
    `^Release ${version} - (\\d{4}-\\d{2}-\\d{2})(?: (\\d{2}:\\d{2}:\\d{2}) ([+-]\\d{4}))?`,
    "m",
  ).exec(String(newsText || ""));

  if (!line) {
    throw new Error(`IANA's NEWS has no line for release ${version}.`);
  }

  const zone = line[3] ? `${line[3].slice(0, 3)}:${line[3].slice(3)}` : "Z";
  const published = new Date(`${line[1]}T${line[2] || "00:00:00"}${zone}`);

  // The day as IANA dates it, and the instant, for the grace period.
  return {
    version: version,
    date: line[1],
    published: published.toISOString(),
  };
}

// The moment-timezone version packages/Common's lockfile installs.
function momentTimezoneVersionFromLockfile(lockfileText) {
  const lockfile = JSON.parse(lockfileText);
  const entry = (lockfile.packages || {})["node_modules/moment-timezone"];

  if (!entry || !entry.version) {
    throw new Error(
      "packages/Common/package-lock.json has no moment-timezone.",
    );
  }

  return entry.version;
}

// The Cargo workspaces whose binaries the images ship: the server's, and
// the Enterprise Edition's.
const CARGO_LOCKFILES = ["rust/Cargo.lock", "ee/Rust/Cargo.lock"];

/*
 * The jiff-tzdb versions a Cargo.lock builds from crates.io: one, unless two
 * crates ask for versions that cannot be one.
 */
function jiffTzdbVersionsFromCargoLock(lockfileText) {
  const versions = new Set();

  for (const block of String(lockfileText).split(/^\[\[package\]\]$/m)) {
    const name = /^name = "([^"]+)"$/m.exec(block);
    const version = /^version = "([^"]+)"$/m.exec(block);
    const source = /^source = "([^"]+)"$/m.exec(block);

    if (
      name &&
      name[1] === "jiff-tzdb" &&
      version &&
      source &&
      source[1].startsWith("registry+")
    ) {
      versions.add(version[1]);
    }
  }

  return [...versions].sort();
}

/*
 * The tz release a jiff-tzdb crate bundles: the VERSION of its tzname.rs,
 * which is jiff_tzdb::VERSION (and ou_tz::tzdb_version()).
 */
function jiffTzdbReleaseFromTzname(tznameText) {
  const match = /static VERSION: &str = "([^"]+)";/.exec(
    String(tznameText || ""),
  );

  if (!match) {
    throw new Error("jiff-tzdb's tzname.rs names no VERSION.");
  }

  return match[1];
}

/*
 * A Docker Hub image as mirror.gcr.io serves it:
 * "clickhouse/clickhouse-server:26.7.38.18" is
 * "mirror.gcr.io/clickhouse/clickhouse-server:26.7.38.18", and "postgres:15"
 * is "mirror.gcr.io/library/postgres:15". An image another registry serves
 * is pulled from it.
 */
function mirrorImage(image) {
  const [first, ...rest] = String(image).split("/");

  if (rest.length > 0 && /[.:]/.test(first)) {
    return image;
  }

  return `mirror.gcr.io/${rest.length > 0 ? image : `library/${image}`}`;
}

// What the compose files write in front of an image's name (#12978): empty, as CI runs them.
const IMAGE_REGISTRY_PREFIX = "${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}";

// The image a Compose service runs: "clickhouse" -> its `image:`.
function composeImage(composeText, service) {
  const lines = String(composeText).split("\n");
  const start = lines.findIndex((line) => {
    return new RegExp(`^  ${service}:\\s*$`).test(line);
  });

  if (start === -1) {
    throw new Error(`docker-compose.base.yml has no service ${service}.`);
  }

  for (let index = start + 1; index < lines.length; index++) {
    const line = lines[index];

    if (/^  \S/.test(line)) {
      break;
    }

    const image = /^\s{4}image:\s*["']?([^\s"']+)/.exec(line);

    if (image) {
      return image[1].split(IMAGE_REGISTRY_PREFIX).join("");
    }
  }

  throw new Error(`docker-compose.base.yml's ${service} names no image.`);
}

// A version of numbers: "0.6.6", "26.7.38.18". Not a pre-release.
const VERSION = /^\d+(?:\.\d+)+$/;

// Below, at or above 0 as version `a` is older than, the same as or newer
// than `b`, number by number.
function compareVersions(a, b) {
  const left = String(a).split(".").map(Number);
  const right = String(b).split(".").map(Number);

  for (let index = 0; index < Math.max(left.length, right.length); index++) {
    const difference = (left[index] || 0) - (right[index] || 0);

    if (difference !== 0) {
      return difference;
    }
  }

  return 0;
}

/*
 * A project's releases, { version, date }, oldest first. One without its day,
 * or no release at all, means `where` was not read as it is written.
 */
function inOrder(releases, where) {
  if (releases.length === 0) {
    throw new Error(`${where} lists no release.`);
  }

  for (const release of releases) {
    if (Number.isNaN(Date.parse(release.date))) {
      throw new Error(`${where} gives no day for ${release.version}.`);
    }
  }

  return [...releases].sort((a, b) => {
    return compareVersions(a.version, b.version);
  });
}

// An npm package's releases, from the registry's document of it.
function npmReleases(documentText) {
  const document = JSON.parse(documentText);

  return inOrder(
    Object.entries(document.versions || {})
      .filter(([version, manifest]) => {
        return VERSION.test(version) && !manifest.deprecated;
      })
      .map(([version]) => {
        return { version, date: (document.time || {})[version] };
      }),
    "npm's registry",
  );
}

// A crate's releases, from crates.io's index: a JSON object on every line.
function crateReleases(indexText) {
  return inOrder(
    String(indexText)
      .split("\n")
      .filter(Boolean)
      .map((line) => {
        return JSON.parse(line);
      })
      .filter((release) => {
        return VERSION.test(release.vers) && !release.yanked;
      })
      .map((release) => {
        return { version: release.vers, date: release.pubtime };
      }),
    "crates.io's index",
  );
}

// The line a ClickHouse version is of: "26.7.38.18" is of "26.7".
function clickhouseLine(version) {
  return String(version).split(".").slice(0, 2).join(".");
}

/*
 * ClickHouse's releases, from the list it keeps of them:
 * "v26.8.80.15-lts<tab>2026-12-29".
 */
function clickhouseReleases(listText) {
  return inOrder(
    [
      ...String(listText).matchAll(
        /^(v(\d+(?:\.\d+){3})-(\w+))\t(\d{4}-\d{2}-\d{2})$/gm,
      ),
    ].map(([, tag, version, kind, date]) => {
      return {
        version: version,
        date: date,
        tag: tag,
        line: clickhouseLine(version),
        longTerm: kind === "lts",
      };
    }),
    "ClickHouse's version_date.tsv",
  );
}

/*
 * Whether ClickHouse still fixes each line, from the table of its
 * SECURITY.md: "| 26.8 | ✔️ |", "| 26.7 | ❌ |", "| 25.* | ❌ |".
 */
function clickhouseSupport(securityText) {
  const support = new Map();

  for (const [, line, mark] of String(securityText).matchAll(
    /^\|\s*(\d+\.(?:\d+|\*))\s*\|\s*(\S+)\s*\|\s*$/gm,
  )) {
    if (!/^[✔✅❌]/u.test(mark)) {
      throw new Error(`ClickHouse's SECURITY.md says "${mark}" for ${line}.`);
    }

    support.set(line, !mark.startsWith("❌"));
  }

  if (![...support.values()].includes(true)) {
    throw new Error("ClickHouse's SECURITY.md lists no supported line.");
  }

  return support;
}

/*
 * Where a ClickHouse pin can go: { supported, supportedLines, lines }.
 *
 *   - supported: whether ClickHouse still fixes the pinned line;
 *   - supportedLines: every line it fixes, newest first;
 *   - lines: the ones to move to, best first, each { line, longTerm,
 *     releases } with its releases after the pinned one, oldest first. The
 *     pinned line comes first while it is supported; then the lines with
 *     long-term support, a year of it; then the others, a few months. None
 *     is older: ClickHouse does not go back a line.
 */
function clickhouseMoves(pinned, support, releases) {
  const pinnedLine = clickhouseLine(pinned);
  const supported =
    support.get(pinnedLine) ?? support.get(`${pinnedLine.split(".")[0]}.*`);

  if (supported === undefined) {
    throw new Error(`ClickHouse's SECURITY.md does not name ${pinnedLine}.`);
  }

  const supportedLines = [...support.keys()]
    .filter((line) => {
      return support.get(line);
    })
    .sort((a, b) => {
      return compareVersions(b, a);
    });

  const lines = supportedLines
    .map((line) => {
      const later = releases.filter((release) => {
        return (
          release.line === line && compareVersions(release.version, pinned) > 0
        );
      });

      return {
        line: line,
        longTerm: later.some((release) => {
          return release.longTerm;
        }),
        releases: later,
      };
    })
    .filter((candidate) => {
      return candidate.releases.length > 0;
    });

  const rank = (candidate) => {
    if (candidate.line === pinnedLine) {
      return 0;
    }

    return candidate.longTerm ? 1 : 2;
  };

  // A stable sort: newest first within a rank, as they are now.
  lines.sort((a, b) => {
    return rank(a) - rank(b);
  });

  if (!supported && lines.length === 0) {
    throw new Error(
      `ClickHouse no longer fixes ${pinnedLine}, and its version_date.tsv lists no later release of a line it does.`,
    );
  }

  return { supported, supportedLines, lines };
}

/*
 * The first of a project's releases, oldest first, that carries `wanted` or
 * later data, or null when the newest does not. `readData` reads the tz
 * release of one. The data only gets newer from a release to the next, so
 * this halves the list: ClickHouse releases a line every day.
 */
async function firstWith(releases, wanted, readData) {
  const carries = async (release) => {
    return compareReleases(await readData(release), wanted) >= 0;
  };

  let first = releases.length - 1;

  if (first < 0 || !(await carries(releases[first]))) {
    return null;
  }

  let low = 0;

  while (low < first) {
    const middle = Math.floor((low + first) / 2);

    if (await carries(releases[middle])) {
      first = middle;
    } else {
      low = middle + 1;
    }
  }

  return releases[first];
}

/*
 * Where a copy behind `wanted` can go, among a project's lines of releases,
 * best line first (moment-timezone and jiff-tzdb have one): { available,
 * looked }. `available` is null when no release carries it, else { version,
 * date } of the first that does, with the newest release of its line, which
 * is the one to take; `looked` are the newest releases read.
 */
async function lookForData(lines, wanted, readData) {
  const looked = [];

  for (const { line, releases } of lines) {
    const newest = releases[releases.length - 1];
    const first = await firstWith(releases, wanted, readData);

    if (first) {
      return {
        available: {
          version: first.version,
          date: first.date,
          line: line || null,
          newest: newest.version,
        },
        looked: looked,
      };
    }

    if (newest) {
      looked.push(newest.version);
    }
  }

  return { available: null, looked: looked };
}

/*
 * One copy, read: the source without its functions, the tz release it
 * carries, where it can go if that is behind `latest`, and for ClickHouse
 * how its line stands. `error` is what kept any of it from being read.
 */
async function readSource(source, latest) {
  const { read, look, readLine, ...rest } = source;
  const result = { ...rest, release: null, error: null };

  try {
    const release = String((await read()) || "").trim();

    if (!parseRelease(release)) {
      throw new Error(`"${release}" is not a tz database release.`);
    }

    result.release = release;

    if (readLine) {
      result.line = await readLine();
    }

    if (compareReleases(release, latest.version) < 0) {
      Object.assign(result, await look(latest.version));
    }
  } catch (caught) {
    result.error = String((caught && caught.message) || caught).slice(0, 500);
  }

  return result;
}

/*
 * Each copy against IANA's latest:
 *
 *   - "current";
 *   - "waiting": behind, and no release carries the data yet; "stalled"
 *     once that has lasted for longer than waitDays;
 *   - "behind": behind, and a release to move to exists; "overdue" once it
 *     has been out for longer than graceDays;
 *   - "unread": the copy, or what its project has released, could not be
 *     read, so nobody knows which of these it is.
 */
function assess(data) {
  const now = new Date(data.now).getTime();
  const after = (date, days) => {
    return new Date(new Date(date).getTime() + days * DAY_MS).toISOString();
  };

  const sources = data.sources.map((source) => {
    if (source.error || !parseRelease(source.release)) {
      return { ...source, status: "unread" };
    }

    if (compareReleases(source.release, data.latest.version) >= 0) {
      return { ...source, status: "current" };
    }

    // Nobody looked for a release: not the same as there being none.
    if (source.available === undefined) {
      return { ...source, status: "unread" };
    }

    if (source.available === null) {
      const until = after(data.latest.published, data.waitDays);

      return {
        ...source,
        until: until,
        status: now > new Date(until).getTime() ? "stalled" : "waiting",
      };
    }

    const until = after(source.available.date, data.graceDays);

    return {
      ...source,
      until: until,
      status: now > new Date(until).getTime() ? "overdue" : "behind",
    };
  });

  const count = (...statuses) => {
    return sources.filter((source) => {
      return statuses.includes(source.status);
    }).length;
  };

  return {
    latest: data.latest,
    graceDays: data.graceDays,
    waitDays: data.waitDays,
    sources: sources,
    lagging: count("behind", "overdue", "waiting", "stalled"),
    toDo: sources.length - count("current", "waiting"),
    fails: count("overdue", "unread") > 0,
  };
}

const STATUS_WORDS = {
  current: "Current",
  waiting: "Not released yet",
  stalled: "Still not released",
  behind: "Behind",
  overdue: "Behind for too long",
  unread: "Could not be read",
};

// "26.12, 26.11 and 26.8".
function listed(items) {
  return items.length < 2
    ? items.join("")
    : `${items.slice(0, -1).join(", ")} and ${items[items.length - 1]}`;
}

// The release that carries the new data, and the one to take.
function availableText(source, latest) {
  const { version, date, line, newest } = source.available;
  const parts = [
    `${version}, of ${String(date).slice(0, 10)}, is the first release${line ? ` of its ${line} line` : ""} with ${latest.version}${newest === version ? "" : `, and ${newest} the newest`}`,
  ];

  if (line && line !== source.line.pinned) {
    parts.push(
      source.line.supported
        ? `${source.line.pinned}, the line pinned, has no release with it yet, but still gets fixes, so one may come`
        : `${source.line.pinned}, the line pinned, will never have one`,
    );
  }

  return parts.join(". ");
}

// What there is to do, or to wait for, about one copy that is not current.
function sourceText(source, check) {
  const { latest } = check;
  const until = source.until ? source.until.slice(0, 10) : "";
  const text = {
    unread: () => {
      return `${source.release ? `carries ${source.release}, and what its project has released since could not be read` : "could not be read"}, so nobody knows whether there is something to do: \`${String(
        source.error,
      )
        .replace(/[`\s]+/g, " ")
        .trim()}\`.`;
    },
    waiting: () => {
      return `no release carries ${latest.version} yet${source.looked.length > 0 ? ` (read: ${listed(source.looked)})` : ""}. If there is still none on ${until}, that is something to do too: a project may have stopped following IANA.`;
    },
    stalled: () => {
      return `no release carries ${latest.version}, more than ${check.waitDays} days after IANA's${source.looked.length > 0 ? ` (read: ${listed(source.looked)})` : ""}. Ask its project for one, or read the zones from another copy, as the server did when chrono-tz stopped at 2025b (#14528).`;
    },
    behind: () => {
      return `${availableText(source, latest)}. To move there, ${source.update} The workflow fails from ${until} if it has not moved.`;
    },
    overdue: () => {
      return `${availableText(source, latest)}. To move there, ${source.update} The workflow has failed since ${until}.`;
    },
  }[source.status];

  return `- **${source.name}** (${source.where}): ${text()}`;
}

/*
 * The text of the run's summary and of the issue: every copy and its release,
 * what there is to do, what there is to wait for, and a pinned ClickHouse
 * line that is no longer supported.
 */
function issueBody(check) {
  const { latest, sources } = check;
  const withStatus = (...statuses) => {
    return sources.filter((source) => {
      return statuses.includes(source.status);
    });
  };
  let standing = "";

  if (check.toDo === 0) {
    standing =
      check.lagging > 0
        ? " There is nothing to do yet: no release carries the new data."
        : " There is nothing to do.";
  }

  const lines = [
    `IANA's latest time zone database release is **${latest.version}**, of ${latest.date}. ${check.lagging} of the ${sources.length} copies of the tz database OneUptime computes and shows times with ${check.lagging === 1 ? "is" : "are"} older.${standing}`,
    "",
    "| Copy | What it does | Release | Status |",
    "| --- | --- | --- | --- |",
  ];

  for (const source of sources) {
    lines.push(
      `| ${source.name} | ${source.role} | ${source.release || "?"} | ${STATUS_WORDS[source.status]} |`,
    );
  }

  lines.push("");
  lines.push(
    `A copy behind IANA's latest release computes or shows times wrong wherever that release changed a zone's rules (see the release notes: https://www.iana.org/time-zones). The Time Zone Data workflow keeps an issue while there is something to do about that, fails once a release with the new data has been out for ${check.graceDays} days, and closes the issue once nothing is left to do.`,
  );

  for (const [title, listedSources] of [
    ["To do", withStatus("unread", "overdue", "behind", "stalled")],
    ["Waiting for a release", withStatus("waiting")],
  ]) {
    if (listedSources.length > 0) {
      lines.push("", `### ${title}`, "");
      lines.push(
        ...listedSources.map((source) => {
          return sourceText(source, check);
        }),
      );
    }
  }

  for (const { name, line } of sources) {
    if (line && !line.supported) {
      const { moveTo } = line;

      lines.push(
        "",
        `### ClickHouse ${line.pinned} gets no fixes any more`,
        "",
        `ClickHouse fixes ${listed(line.supportedLines)} (its [SECURITY.md](https://github.com/ClickHouse/ClickHouse/blob/master/SECURITY.md)), so no later time zone data reaches ${name}, nor any other fix. The line to move to is **${moveTo.line}**, the newest${moveTo.longTerm ? " with long-term support" : ""}, now at ${moveTo.newest}. \`SUPPORTED_DATASTORE_VERSIONS\` (packages/Common/Types/Datastore/SupportedVersions.ts) and the upgrade guide's "Supported versions" move with it.`,
      );
    }
  }

  if (check.toDo > 0) {
    lines.push("");
    lines.push(
      "The tests that pin British Columbia's 2026b change (issue #9999): `packages/Common/Tests/Types/TimezoneBritishColumbia.test.ts` (moment-timezone) and `rust/crates/ou-tz/tests/british_columbia.rs` (the server's, jiff-tzdb).",
    );
  }

  return `${lines.join("\n")}\n`;
}

// ---- Reading the copies: the network and Docker, run by main() only.

function run(command, args, options = {}) {
  return childProcess
    .execFileSync(command, args, {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
      timeout: 10 * 60 * 1000,
      ...options,
    })
    .trim();
}

// The text at a URL, asked for up to three times: a check that fails for a
// network's bad moment sends someone to look for nothing.
async function fetchText(url) {
  const headers = {};

  if (process.env.GH_TOKEN && url.startsWith(`${GITHUB_API}/`)) {
    headers.Authorization = `Bearer ${process.env.GH_TOKEN}`;
  }

  for (let attempt = 1; ; attempt++) {
    try {
      const response = await fetch(url, {
        headers: headers,
        redirect: "follow",
        signal: AbortSignal.timeout(60 * 1000),
      });

      if (!response.ok) {
        throw new Error(`it answered ${response.status}`);
      }

      return await response.text();
    } catch (error) {
      if (attempt === 3) {
        throw new Error(
          `${url} could not be read: ${(error.cause && error.cause.message) || error.message}.`,
        );
      }

      await new Promise((resolve) => {
        setTimeout(resolve, 5 * 1000);
      });
    }
  }
}

/*
 * The tz release a ClickHouse release is built with: `testdata/version` of
 * the cctz that its tag holds as a submodule, which is where its build takes
 * TZDATA_VERSION from (contrib/cctz-cmake/CMakeLists.txt). So no image has to
 * be pulled for each line, and for each release of one.
 */
async function clickhouseDataRelease(release) {
  const submodule = JSON.parse(
    await fetchText(
      `${GITHUB_API}/repos/ClickHouse/ClickHouse/contents/contrib/cctz?ref=${release.tag}`,
    ),
  );

  if (submodule.type !== "submodule") {
    throw new Error(`ClickHouse ${release.version} has no contrib/cctz.`);
  }

  return (
    await fetchText(
      `${CLICKHOUSE_FILES}/cctz/${submodule.sha}/testdata/version`,
    )
  ).trim();
}

// The tz release a moment-timezone version bundles, from its npm package.
function momentDataRelease(version) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "moment-tz-"));

  try {
    const tarball = run(
      "npm",
      [
        "pack",
        `moment-timezone@${version}`,
        "--silent",
        "--pack-destination",
        directory,
      ],
      { cwd: directory },
    )
      .split("\n")
      .pop();

    run(
      "tar",
      [
        "-xzf",
        path.join(directory, tarball),
        "-C",
        directory,
        "package/data/packed/latest.json",
      ],
      { cwd: directory },
    );

    const data = JSON.parse(
      fs.readFileSync(
        path.join(directory, "package", "data", "packed", "latest.json"),
        "utf8",
      ),
    );

    return data.version;
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

// The tz release a jiff-tzdb version bundles, from its crate on crates.io.
function jiffTzdbDataRelease(version) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "jiff-tzdb-"));
  const crate = path.join(directory, `jiff-tzdb-${version}.crate`);
  const member = `jiff-tzdb-${version}/tzname.rs`;

  try {
    run("curl", [
      "--fail",
      "--silent",
      "--show-error",
      "--location",
      "--retry",
      "3",
      "--output",
      crate,
      `https://static.crates.io/crates/jiff-tzdb/jiff-tzdb-${version}.crate`,
    ]);
    run("tar", ["-xzf", crate, "-C", directory, member]);

    return jiffTzdbReleaseFromTzname(
      fs.readFileSync(path.join(directory, member), "utf8"),
    );
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

function dockerRun(image, entrypoint, args) {
  return run("docker", [
    "run",
    "--rm",
    "--pull",
    "always",
    "--entrypoint",
    entrypoint,
    image,
    ...args,
  ]);
}

// What to read, and how to read it.
function sourcesToRead() {
  const lockfile = fs.readFileSync(
    path.join(REPOSITORY, "packages", "Common", "package-lock.json"),
    "utf8",
  );
  const compose = fs.readFileSync(
    path.join(REPOSITORY, "docker-compose.base.yml"),
    "utf8",
  );
  const momentVersion = momentTimezoneVersionFromLockfile(lockfile);
  const clickhouseImage = composeImage(compose, "clickhouse");
  const clickhouseVersion = clickhouseImage.split(":").pop();
  const after = (releases, pinned) => {
    return releases.filter((release) => {
      return compareVersions(release.version, pinned) > 0;
    });
  };
  const readClickhouseMoves = async () => {
    return clickhouseMoves(
      clickhouseVersion,
      clickhouseSupport(await fetchText(CLICKHOUSE_SUPPORT_URL)),
      clickhouseReleases(await fetchText(CLICKHOUSE_RELEASES_URL)),
    );
  };

  // Each jiff-tzdb version, and the lockfiles that pin it.
  const jiffTzdbLockfiles = new Map();

  for (const lockfilePath of CARGO_LOCKFILES) {
    const versions = jiffTzdbVersionsFromCargoLock(
      fs.readFileSync(path.join(REPOSITORY, lockfilePath), "utf8"),
    );

    if (versions.length === 0) {
      throw new Error(`${lockfilePath} has no jiff-tzdb.`);
    }

    for (const version of versions) {
      jiffTzdbLockfiles.set(version, [
        ...(jiffTzdbLockfiles.get(version) || []),
        lockfilePath,
      ]);
    }
  }

  return [
    ...[...jiffTzdbLockfiles].map(([version, lockfiles]) => {
      return {
        name: `jiff-tzdb ${version}`,
        role: "The server's rotations, handoffs, restrictions, maintenance windows, reports, summaries and status page days, and the dates it writes in the reader's zone",
        where: lockfiles.join(", "),
        update:
          "run `cargo update -p jiff-tzdb` in rust/ and ee/Rust/: rust/crates/ou-tz reads it.",
        read: () => {
          return jiffTzdbDataRelease(version);
        },
        look: async (wanted) => {
          const releases = crateReleases(await fetchText(JIFF_TZDB_URL));

          return lookForData(
            [{ releases: after(releases, version) }],
            wanted,
            (release) => {
              return jiffTzdbDataRelease(release.version);
            },
          );
        },
      };
    }),
    {
      name: `moment-timezone ${momentVersion}`,
      role: "Times the Dashboard, status pages and the other browser bundles show and take in the reader's zone",
      where: "packages/Common/package.json",
      update:
        "bump it in packages/Common/package.json and in the lockfile of every package that links Common.",
      read: () => {
        return momentDataRelease(momentVersion);
      },
      look: async (wanted) => {
        const releases = npmReleases(await fetchText(MOMENT_TIMEZONE_URL));

        return lookForData(
          [{ releases: after(releases, momentVersion) }],
          wanted,
          (release) => {
            return momentDataRelease(release.version);
          },
        );
      },
    },
    {
      name: `ClickHouse ${clickhouseVersion}`,
      role: "Charts' days, weeks and months in the reader's zone",
      where: "docker-compose.base.yml, HelmChart/Public/oneuptime/values.yaml",
      update: `change the pin wherever \`git grep -F ${clickhouseVersion}\` finds it: Docker Compose, the Helm chart's clickhouse and clickhouseOperator images, the Rust workflow, the scanner's Dockerfile and the docs.`,
      // A pinned patch, never pushed again, so mirror.gcr.io's copy is the
      // one people pull, without Docker Hub's anonymous pull limit.
      image: mirrorImage(clickhouseImage),
      read: () => {
        return dockerRun(mirrorImage(clickhouseImage), "clickhouse", [
          "local",
          "-q",
          "SELECT value FROM system.build_options WHERE name = 'TZDATA_VERSION'",
        ]);
      },
      readLine: async () => {
        const { supported, supportedLines, lines } =
          await readClickhouseMoves();
        const [best] = lines;

        return {
          pinned: clickhouseLine(clickhouseVersion),
          supported: supported,
          supportedLines: supportedLines,
          moveTo: best
            ? {
                line: best.line,
                longTerm: best.longTerm,
                newest: best.releases[best.releases.length - 1].version,
              }
            : null,
        };
      },
      look: async (wanted) => {
        const { lines } = await readClickhouseMoves();

        return lookForData(lines, wanted, clickhouseDataRelease);
      },
    },
  ];
}

async function main() {
  const outputIndex = process.argv.indexOf("--output");
  const output =
    outputIndex !== -1 && process.argv[outputIndex + 1]
      ? path.resolve(process.argv[outputIndex + 1])
      : path.join(REPOSITORY, "output", "time-zone-data");

  const latest = readIanaRelease(
    await fetchText(IANA_VERSION_URL),
    await fetchText(IANA_NEWS_URL),
  );

  const sources = [];

  for (const source of sourcesToRead()) {
    sources.push(await readSource(source, latest));
  }

  const check = assess({
    latest: latest,
    sources: sources,
    now: new Date().toISOString(),
    graceDays: GRACE_DAYS,
    waitDays: WAIT_DAYS,
  });

  fs.mkdirSync(output, { recursive: true });
  fs.writeFileSync(
    path.join(output, "check.json"),
    `${JSON.stringify(check, null, 2)}\n`,
  );
  fs.writeFileSync(path.join(output, "issue.md"), issueBody(check));

  if (process.env.GITHUB_STEP_SUMMARY) {
    fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, issueBody(check));
  }

  console.log(issueBody(check));

  if (check.fails) {
    console.error(
      `A copy of the tz database has not moved to a release with ${latest.version} that has been out for more than ${GRACE_DAYS} days, or something could not be read: see "To do" above.`,
    );
    process.exitCode = 1;
  }
}

module.exports = {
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
};

if (require.main === module) {
  main().catch((error) => {
    console.error(error);
    process.exit(1);
  });
}
