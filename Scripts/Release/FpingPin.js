#!/usr/bin/env node

/*
 * fping in the probe's image, which rust/Dockerfile.probe builds from its
 * source, pinned to an exact version and its archive's SHA-256 (#16332).
 *
 *   node Scripts/Release/FpingPin.js [--keep-issue]
 *       Whether a newer fping is out, from its GitHub releases. --keep-issue
 *       keeps the one issue that says so, as the weekly Release Toolchain Pins
 *       workflow runs it (GH_TOKEN and GH_REPO set): opened when the pin is
 *       behind, rewritten while it is, closed once it is not. It fails only
 *       when the release cannot be read.
 *
 * No package brings this program, so no `apt-get upgrade` moves it. And a scan
 * tells of a vulnerability in it only where somebody published one, which
 * nobody has done for fping so far.
 *
 * Tests/Ops/ProbeFping.test.js tests it.
 */

"use strict";

const fs = require("fs");
const path = require("path");
const { DOCKERFILE, pinnedFping } = require("../Security/AddFping");
const { fetchJson, writeIssue } = require("./ReleaseToolchain");

const REPOSITORY_ROOT = path.resolve(__dirname, "..", "..");
const REPOSITORY = "schweikert/fping";
const NEWEST_RELEASE = `https://api.github.com/repos/${REPOSITORY}/releases/latest`;

const ISSUE = {
  title: "Probe image: the pinned fping is behind",
  labels: ["follow-up", "enhancement"],
  closing: "The probe's fping is at its newest release again.",
};

/*
 * [{ pinned, newest, sha256 }] when the newest release is another than the
 * pinned one, else []. GitHub gives each file of a release its SHA-256.
 */
async function findStalePin(pinned, options) {
  const release = await fetchJson(NEWEST_RELEASE, options);
  const tag = /^v(\d+(?:\.\d+)+)$/.exec(release.tag_name);
  if (!tag) {
    throw new Error(
      `the newest release of ${REPOSITORY} is ${JSON.stringify(release.tag_name)}, which is no version`,
    );
  }
  const newest = tag[1];
  if (newest === pinned) {
    return [];
  }
  const archive = (release.assets || []).find((asset) => {
    return asset.name === `fping-${newest}.tar.gz`;
  });
  const digest = /^sha256:([0-9a-f]{64})$/.exec(archive ? archive.digest : "");
  return [{ pinned, newest, sha256: digest ? digest[1] : null }];
}

function renderIssue([pin], runUrl) {
  if (!pin) {
    return "";
  }
  const { pinned, newest, sha256 } = pin;
  const workflow = runUrl
    ? `[Release Toolchain Pins](${runUrl})`
    : "Release Toolchain Pins";
  return [
    `The probe's image has fping ${pinned}, and fping ${newest} is out.`,
    "",
    `\`${DOCKERFILE}\` builds it from its source, so a fix in it reaches the probes only once the pin moves.`,
    "",
    `**To move it:** read [what changed](https://github.com/${REPOSITORY}/releases/tag/v${newest}), then set both lines in \`${DOCKERFILE}\`, in a pull request of its own:`,
    "",
    "```dockerfile",
    `ARG FPING_VERSION=${newest}`,
    `ARG FPING_SHA256=${sha256 || `<the SHA-256 of fping-${newest}.tar.gz>`}`,
    "```",
    "",
    "The checksum is GitHub's. fping.org/dist has the same archive to compare. The Build workflow then runs the new fping in the probe's image, with and without raw sockets (`Tests/Ops/ProbeImageRuntime.test.js`).",
    "",
    `This issue is kept by the ${workflow} workflow, which closes it once the pin is at the newest release.`,
  ].join("\n");
}

/*
 * Runs the command; returns its exit code. `tools` stands in for the world in
 * tests: root, out, err, env, fetchImpl, gh.
 */
async function main(argv, tools = {}) {
  const env = tools.env || process.env;
  const say = (line) => {
    (tools.out || process.stdout).write(`${line}\n`);
  };
  if (argv.length > 1 || (argv.length === 1 && argv[0] !== "--keep-issue")) {
    (tools.err || process.stderr).write("Usage: FpingPin.js [--keep-issue]\n");
    return 2;
  }

  const pinned = pinnedFping(
    fs.readFileSync(
      path.join(tools.root || REPOSITORY_ROOT, DOCKERFILE),
      "utf8",
    ),
  );
  const stale = await findStalePin(pinned, {
    token: env.GH_TOKEN || env.GITHUB_TOKEN,
    fetchImpl: tools.fetchImpl,
  });
  say(
    stale.length === 0
      ? `fping ${pinned} is its newest release.`
      : `fping: ${pinned} -> ${stale[0].newest}`,
  );
  if (argv.length === 1) {
    say(writeIssue({ stale, render: renderIssue, issue: ISSUE, tools }));
  }
  return 0;
}

if (require.main === module) {
  main(process.argv.slice(2)).then(
    (code) => {
      process.exitCode = code;
    },
    (error) => {
      process.stderr.write(`FpingPin: ${error.message}\n`);
      process.exitCode = 1;
    },
  );
}

module.exports = { ISSUE, findStalePin, main, renderIssue };
