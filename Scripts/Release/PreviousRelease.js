// The release before a version: the newest release of OneUptime below it
// (#12888). release.yml's test-previous-release-on-new-schema runs that
// release on the schema the version's migrations leave.
//
//   node Scripts/Release/PreviousRelease.js <version> [--remote <name>]
//
// prints it (18.3.0) and exits 0. A published release has a tag of its
// version, X.Y.Z (draft-github-release publishes it with one), so this is the
// greatest such tag of the remote (origin) below <version>, as
// `git ls-remote --tags --refs` lists them: the run's checkout is shallow
// and holds no tags. Exits 1 when there is none or the tags cannot be read,
// and 64 on a version that is no release.

const { spawnSync } = require("child_process");

const RELEASE = /^(\d+)\.(\d+)\.(\d+)$/;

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

// The release versions `git ls-remote --tags --refs` lists: ["18.3.0", ...].
const releasesOf = (lsRemote) => {
  return String(lsRemote || "")
    .split("\n")
    .map((line) => {
      const ref = line.trim().split(/\s+/)[1] || "";

      return ref.replace(/^refs\/tags\//, "");
    })
    .filter((tag) => {
      return numbersOf(tag) !== null;
    });
};

// The newest of `releases` below `version`, or null.
const previousRelease = (version, releases) => {
  const target = numbersOf(version);

  if (!target) {
    return null;
  }

  return releases.reduce((best, release) => {
    const numbers = numbersOf(release);

    if (!numbers || compare(numbers, target) >= 0) {
      return best;
    }

    return best === null || compare(numbers, numbersOf(best)) > 0
      ? release
      : best;
  }, null);
};

const listTags = (remote) => {
  const result = spawnSync("git", ["ls-remote", "--tags", "--refs", remote], {
    encoding: "utf8",
  });

  if (result.error || result.status !== 0) {
    throw new Error(
      `git ls-remote --tags --refs ${remote} failed: ${(result.error && result.error.message) || String(result.stderr || "").trim()}`,
    );
  }

  return result.stdout;
};

// Runs it: argv as the script takes it; tools.listTags for tests.
const run = (argv, tools) => {
  const given = tools || {};
  const out = given.out || process.stdout;
  const err = given.err || process.stderr;
  const at = argv.indexOf("--remote");
  const remote = at === -1 ? "origin" : argv[at + 1];
  const version = argv.find((arg, index) => {
    return !arg.startsWith("--") && (at === -1 || index !== at + 1);
  });

  if (!numbersOf(version) || !remote) {
    err.write(
      "Usage: node Scripts/Release/PreviousRelease.js <X.Y.Z> [--remote <name>]\n",
    );
    return 64;
  }

  let releases;

  try {
    releases = releasesOf((given.listTags || listTags)(remote));
  } catch (error) {
    err.write(`Could not read the release tags: ${error.message}\n`);
    return 1;
  }

  const previous = previousRelease(version, releases);

  if (!previous) {
    err.write(`${remote} has no release tag below ${version}.\n`);
    return 1;
  }

  out.write(`${previous}\n`);
  return 0;
};

module.exports = { releasesOf, previousRelease, run };

if (require.main === module) {
  process.exitCode = run(process.argv.slice(2));
}
