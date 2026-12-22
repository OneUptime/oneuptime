// The stable channel (#12895): the release that has been out
// STABLE_SOAK_DAYS days and needed no fix release in that time. The
// `stable` branch, the `stable` and `enterprise-stable` image tags and a
// label on its GitHub release point at it, and stable-channel.yml moves them
// once a day:
//
//   node Scripts/Release/StableChannel.js pick --releases <file> [--current <X.Y.Z>] [--now <ISO date>]
//
// reads the releases as `gh api --paginate .../releases` printed them, and
// the release the stable branch is at (origin/stable's package.json, unless
// --current names it), prints why it picks what it picks, and writes
// version=<the release to promote> to $GITHUB_OUTPUT: empty while stable
// stays where it is.
//
//   node Scripts/Release/StableChannel.js label --notes <file> --date <YYYY-MM-DD>
//
// prints the notes with the stable channel's label on top, once: the update
// check of an install on the stable channel looks for it
// (Common/Types/UpdateCheck/ReleaseChannel.ts).
//
// WHY
//
// Releases ship several times a day, and a minor release may carry breaking
// changes (RELEASING.md): an install that wants fewer, proven updates could
// only pin a version by hand and watch GitHub. It follows stable instead:
// APP_TAG=stable on Docker Compose, whose npm run update follows the stable
// branch, or the chart version of the newest stable release on Kubernetes.
// `release` stays the newest release, and a pinned version stays pinned.
//
//   - A release is proven once it has been out STABLE_SOAK_DAYS days and no
//     release of its major and minor version with a higher patch came out:
//     one that needed a fix release is never promoted - its fix may be,
//     once it has been out as long.
//   - Stable only moves forward: its branch moves by a fast-forward, never a
//     force, so `git merge --ff-only` (npm run update) always follows it.
//   - One major version at a time, and never into one without its must-do
//     list: a release of the next major needs the upgrade guide's
//     "## Upgrading from OneUptime M → M+1", with its "### What you need to
//     do for M+1", in that release itself. A release two majors on waits
//     until stable has crossed the one between.

const fs = require("fs");
const { spawnSync } = require("child_process");

const STABLE_BRANCH = "stable";
const STABLE_IMAGE_TAG = "stable";
const STABLE_SOAK_DAYS = 7;

// The images an install runs by APP_TAG (docker-compose.yml), and custom probes.
const STABLE_IMAGES = ["app", "probe", "runner", "nginx"];

/*
 * The images an install runs by APP_TAG that a release older than the image
 * never published (#13488): stable-channel.yml moves their tags only when
 * GHCR has the release's, and skips them, saying so, when it has not. The
 * SIP Voice Gateway is published from 18.5.0 on.
 */
const STABLE_IMAGES_IF_PUBLISHED = ["sip-voice-gateway", "browser-runner"];

// What marks a release as the stable channel's in its notes: the update check reads it.
const STABLE_LABEL_MARKER = "<!-- oneuptime:stable-channel -->";

const GUIDE =
  "packages/App/FeatureSet/Docs/Content/en/installation/upgrading.md";

const DAY_IN_MS = 24 * 60 * 60 * 1000;
const RELEASE = /^v?(\d+)\.(\d+)\.(\d+)$/;

const numbersOf = (version) => {
  const match = RELEASE.exec(String(version || "").trim());

  return match ? [Number(match[1]), Number(match[2]), Number(match[3])] : null;
};

const compare = (left, right) => {
  for (let index = 0; index < 3; index += 1) {
    if (left[index] !== right[index]) {
      return left[index] - right[index];
    }
  }

  return 0;
};

/*
 * A GitHub release as the pick reads it: { version, tag, publishedAt }, or
 * null for a draft, a pre-release, a tag that is no release or one with no
 * day it came out.
 */
const releaseOf = (json) => {
  if (
    !json ||
    typeof json !== "object" ||
    json.draft === true ||
    json.prerelease === true
  ) {
    return null;
  }

  const numbers = numbersOf(json.tag_name);
  const publishedAt = Date.parse(json.published_at);

  if (!numbers || !Number.isFinite(publishedAt)) {
    return null;
  }

  return {
    version: numbers.join("."),
    tag: String(json.tag_name).trim(),
    publishedAt: new Date(publishedAt),
  };
};

/*
 * The releases in what `gh api --paginate` printed: one JSON array a page,
 * back to back, or one release a line. Anything else is left out.
 */
const parseReleases = (text) => {
  const releases = [];
  const source = String(text || "");
  let index = 0;

  while (index < source.length) {
    const start = source.slice(index).search(/[[{]/);

    if (start === -1) {
      break;
    }

    let depth = 0;
    let inString = false;
    let end = -1;

    for (let at = index + start; at < source.length; at += 1) {
      const character = source[at];

      if (inString) {
        if (character === "\\") {
          at += 1;
        } else if (character === '"') {
          inString = false;
        }
      } else if (character === '"') {
        inString = true;
      } else if (character === "[" || character === "{") {
        depth += 1;
      } else if (character === "]" || character === "}") {
        depth -= 1;

        if (depth === 0) {
          end = at;
          break;
        }
      }
    }

    if (end === -1) {
      break;
    }

    let value = null;

    try {
      value = JSON.parse(source.slice(index + start, end + 1));
    } catch (_error) {
      value = null;
    }

    for (const item of Array.isArray(value) ? value : [value]) {
      const release = releaseOf(item);

      if (release) {
        releases.push(release);
      }
    }

    index = end + 1;
  }

  return releases;
};

/*
 * Whether the upgrade guide has the must-do list of `major`: its section
 * "## Upgrading from OneUptime 17 → 18", with "### What you need to do for
 * 18" (or, as 14's has it, "### What you need to do") under it.
 */
const hasMustDoList = (guide, major) => {
  const lines = String(guide || "").split("\n");
  const start = lines.indexOf(
    `## Upgrading from OneUptime ${major - 1} → ${major}`,
  );

  if (start === -1) {
    return false;
  }

  for (const line of lines.slice(start + 1)) {
    if (line.startsWith("## ")) {
      return false;
    }

    if (
      line.trim() === `### What you need to do for ${major}` ||
      line.trim() === "### What you need to do"
    ) {
      return true;
    }
  }

  return false;
};

/*
 * The release to promote: { version, reason }, with version null while
 * stable stays where it is.
 *
 *   releases   as releaseOf reads them
 *   current    the release stable is at, or null before the first
 *   now        a Date
 *   soakDays   STABLE_SOAK_DAYS unless given
 *   guideAt    (release) => the upgrade guide as that release ships it, or
 *              null; read only for a release of the next major
 */
const pickStableRelease = (options) => {
  const soakDays =
    options.soakDays === undefined ? STABLE_SOAK_DAYS : options.soakDays;
  const now = options.now instanceof Date ? options.now : new Date();
  const current = options.current ? numbersOf(options.current) : null;
  const guideAt =
    options.guideAt ||
    (() => {
      return null;
    });
  const releases = (options.releases || [])
    .filter((release) => {
      return release && numbersOf(release.version);
    })
    .sort((left, right) => {
      return compare(numbersOf(right.version), numbersOf(left.version));
    });

  const proven = releases.filter((release) => {
    const numbers = numbersOf(release.version);

    if (now.getTime() - release.publishedAt.getTime() < soakDays * DAY_IN_MS) {
      return false;
    }

    return !releases.some((other) => {
      const otherNumbers = numbersOf(other.version);

      return (
        otherNumbers[0] === numbers[0] &&
        otherNumbers[1] === numbers[1] &&
        otherNumbers[2] > numbers[2]
      );
    });
  });

  const waiting = [];

  for (const release of proven) {
    const numbers = numbersOf(release.version);

    if (current && compare(numbers, current) <= 0) {
      break;
    }

    if (current && numbers[0] > current[0] + 1) {
      waiting.push(
        `${release.version} waits until stable has crossed ${current[0] + 1}: one major version at a time.`,
      );
      continue;
    }

    if (current && numbers[0] > current[0]) {
      if (!hasMustDoList(guideAt(release), numbers[0])) {
        waiting.push(
          `${release.version} waits for ${numbers[0]}'s must-do list: its upgrade guide has no "## Upgrading from OneUptime ${current[0]} → ${numbers[0]}" with "### What you need to do for ${numbers[0]}".`,
        );
        continue;
      }
    }

    return {
      version: release.version,
      reason: [
        ...waiting,
        `${release.version} has been out ${soakDays} days or more with no fix release of ${numbers[0]}.${numbers[1]}: promoting it to stable${current ? `, from ${current.join(".")}` : ""}.`,
      ].join("\n"),
    };
  }

  return {
    version: null,
    reason: [
      ...waiting,
      current
        ? `Stable stays at ${current.join(".")}: no newer release has been out ${soakDays} days with no fix release.`
        : `No release has been out ${soakDays} days with no fix release yet: nothing to promote.`,
    ].join("\n"),
  };
};

/*
 * A release's notes with the stable channel's label on top, once: notes
 * that have it are returned as they are.
 */
const labelNotes = (notes, date, soakDays) => {
  const body = String(notes || "");

  if (body.includes(STABLE_LABEL_MARKER)) {
    return body;
  }

  return `${STABLE_LABEL_MARKER}\n> **Stable channel** since ${date}: out ${
    soakDays === undefined ? STABLE_SOAK_DAYS : soakDays
  } days with no fix release. Docker Compose installs with \`APP_TAG=${STABLE_IMAGE_TAG}\` run it.\n\n${body}`;
};

// What git printed for `git show <spec>`, or null.
const gitShow = (spec) => {
  const result = spawnSync("git", ["show", spec], {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });

  return result.error || result.status !== 0 ? null : result.stdout;
};

// The release the stable branch is at, as `git fetch` left origin/stable: null before the first.
const currentStable = (show) => {
  const text = (show || gitShow)(
    `refs/remotes/origin/${STABLE_BRANCH}:package.json`,
  );

  if (!text) {
    return null;
  }

  try {
    const numbers = numbersOf(JSON.parse(text).version);

    return numbers ? numbers.join(".") : null;
  } catch (_error) {
    return null;
  }
};

const flagOf = (argv, name) => {
  const at = argv.indexOf(name);

  return at === -1 ? undefined : argv[at + 1];
};

// Runs it: argv as the script takes it; tools.show, env, out and err for tests.
const run = (argv, tools) => {
  const given = tools || {};
  const out = given.out || process.stdout;
  const err = given.err || process.stderr;
  const env = given.env || process.env;
  const show = given.show || gitShow;
  const command = argv[0];

  if (command === "pick") {
    const file = flagOf(argv, "--releases");
    const now = flagOf(argv, "--now");

    if (!file || (now !== undefined && !Number.isFinite(Date.parse(now)))) {
      err.write(
        "Usage: node Scripts/Release/StableChannel.js pick --releases <file> [--current <X.Y.Z>] [--now <ISO date>]\n",
      );
      return 64;
    }

    const releases = parseReleases(fs.readFileSync(file, "utf8"));

    if (releases.length === 0) {
      err.write(`${file} holds no published release.\n`);
      return 1;
    }

    const picked = pickStableRelease({
      releases: releases,
      current: flagOf(argv, "--current") || currentStable(show),
      now: now === undefined ? new Date() : new Date(now),
      guideAt: (release) => {
        return show(`refs/tags/${release.tag}:${GUIDE}`);
      },
    });

    out.write(`${picked.reason}\n`);

    if (env.GITHUB_OUTPUT) {
      fs.appendFileSync(env.GITHUB_OUTPUT, `version=${picked.version || ""}\n`);
    }

    return 0;
  }

  if (command === "label") {
    const file = flagOf(argv, "--notes");
    const date = flagOf(argv, "--date");

    if (!file || !/^\d{4}-\d{2}-\d{2}$/.test(String(date || ""))) {
      err.write(
        "Usage: node Scripts/Release/StableChannel.js label --notes <file> --date <YYYY-MM-DD>\n",
      );
      return 64;
    }

    out.write(labelNotes(fs.readFileSync(file, "utf8"), date));
    return 0;
  }

  err.write(
    "Usage: node Scripts/Release/StableChannel.js pick|label ... (see its first lines)\n",
  );
  return 64;
};

module.exports = {
  STABLE_BRANCH,
  STABLE_IMAGE_TAG,
  STABLE_SOAK_DAYS,
  STABLE_IMAGES,
  STABLE_IMAGES_IF_PUBLISHED,
  STABLE_LABEL_MARKER,
  GUIDE,
  releaseOf,
  parseReleases,
  hasMustDoList,
  pickStableRelease,
  labelNotes,
  currentStable,
  run,
};

if (require.main === module) {
  process.exitCode = run(process.argv.slice(2));
}
