#!/usr/bin/env node

/*
 * Is every sha256 the OpenStack agent's installers pin the one upstream
 * publishes for the archive they download? (#13457)
 *
 *   node Scripts/Release/OpenStackAgentChecksums.js check
 *
 * An install without Docker downloads release archives:
 * agents/OpenStackAgent/install.sh the OpenTelemetry Collector's (contrib)
 * and openstack-exporter's, install-logs.sh and install-traces.sh the
 * collector's, each for the machine's amd64 or arm64. Each refuses an archive
 * whose sha256 is not the one it pins. #13273 moved COLLECTOR_VERSION to
 * 0.166.0 and kept 0.165.0's checksums, so every install and upgrade without
 * Docker stopped at the download. Nothing fast saw it: the Tests/Ops suites
 * serve archives of their own and rewrite the pins to match them, and the one
 * check that downloads the real archives, the OpenStack E2E, is path-filtered
 * and takes about an hour.
 *
 * This reads each installer's versions and pins, and compares every pin with
 * upstream's sha256 of the archive the installer downloads: the collector's
 * from the <archive>.sha256 its release publishes beside each archive, the
 * exporter's from its release's checksums file. It downloads no archive, and
 * takes seconds. It fails when a pin differs, naming the file, the pin and
 * both values, and when upstream cannot be read: a download that fails is
 * tried again (DEFAULT_DELAYS), but a pin it could not compare never passes.
 *
 * The OpenStack Agent Checksums workflow runs it on every pull request that
 * changes the installers or this check, and every week: a release upstream
 * published again with other archives would fail installs with nothing here
 * changed. Tests/Ops/OpenStackAgentChecksums.test.js tests it, with the
 * downloads stubbed.
 */

"use strict";

const fs = require("fs");
const path = require("path");

const { parseSums } = require("./ReleaseAssets");

const REPOSITORY_ROOT = path.resolve(__dirname, "..", "..");

// The machines an install without Docker runs on, as the installers name
// them in ${RELEASE_ARCH}.
const ARCHITECTURES = ["amd64", "arm64"];

/*
 * The releases the installers pin: the variable that holds the version, the
 * one that holds each architecture's sha256, the URL the installers download
 * the archive from (as they write it), and where upstream publishes its
 * sha256: in a checksums file of the same release, or, with none, beside
 * the archive as <archive>.sha256.
 */
const RELEASES = {
  collector: {
    name: "the OpenTelemetry Collector",
    version: "COLLECTOR_VERSION",
    sha256: {
      amd64: "COLLECTOR_SHA256_AMD64",
      arm64: "COLLECTOR_SHA256_ARM64",
    },
    url: "https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${COLLECTOR_VERSION}/otelcol-contrib_${COLLECTOR_VERSION}_linux_${RELEASE_ARCH}.tar.gz",
    checksumsFile: null,
  },
  exporter: {
    name: "openstack-exporter",
    version: "EXPORTER_VERSION",
    sha256: {
      amd64: "EXPORTER_SHA256_AMD64",
      arm64: "EXPORTER_SHA256_ARM64",
    },
    url: "https://github.com/openstack-exporter/openstack-exporter/releases/download/v${EXPORTER_VERSION}/openstack-exporter_${EXPORTER_VERSION}_linux_${RELEASE_ARCH}.tar.gz",
    // GoReleaser's: a "<sha256>  <archive>" line for each archive.
    checksumsFile: "openstack-exporter_${EXPORTER_VERSION}_checksums.txt",
  },
};

// Each installer that pins a release, and the releases it pins.
const INSTALLERS = [
  {
    file: "agents/OpenStackAgent/install.sh",
    releases: ["collector", "exporter"],
  },
  {
    file: "agents/OpenStackAgent/install-logs.sh",
    releases: ["collector"],
  },
  {
    file: "agents/OpenStackAgent/install-traces.sh",
    releases: ["collector"],
  },
];

// The seconds between one try of a download and the next: three more tries
// after the first.
const DEFAULT_DELAYS = [5, 15, 30];
// How long one try may take, in milliseconds.
const TRY_TIMEOUT = 20000;

const USER_AGENT = "oneuptime-openstack-agent-checksums";

// A version as the installers write it, without the "v" of its tag.
const VERSION_SHAPE = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?$/;
// A sha256 as sha256sum prints it, which is what the installers compare.
const SHA256_SHAPE = /^[0-9a-f]{64}$/;
// A value bash takes as it is: "...", '...' or a bare word, and a comment.
const BASH_LITERAL = /^(?:"([^"]*)"|'([^']*)'|([^\s"'#]*))[ \t]*(?:#.*)?$/;
// A file that holds one sha256 and nothing else, as the collector's do.
const SHA256_ALONE = /^\s*([0-9a-fA-F]{64})\s*$/;

// A template with each ${NAME} of `values` put in.
function fill(template, values) {
  let text = template;
  for (const [name, value] of Object.entries(values)) {
    text = text.split(`\${${name}}`).join(value);
  }
  return text;
}

/*
 * The value of a variable an installer sets once, on a line of its own, as
 * NAME="value", NAME='value' or NAME=value. One set twice, or to something
 * bash would expand, is refused: the check must read the value the installer
 * uses. Returns { value, line }.
 */
function readVariable(text, file, variable, shape, shapeWords) {
  const assignment = new RegExp(`^[ \\t]*(?:export[ \\t]+)?${variable}=(.*)$`);
  const found = [];
  String(text)
    .split(/\r?\n/)
    .forEach((line, index) => {
      const match = assignment.exec(line);
      if (match) {
        found.push({ raw: match[1], line: index + 1 });
      }
    });
  if (found.length === 0) {
    throw new Error(`${file} does not set ${variable}`);
  }
  if (found.length > 1) {
    throw new Error(
      `${file} sets ${variable} on ${found.length} lines (${found
        .map((assigned) => {
          return assigned.line;
        })
        .join(", ")}), and the check needs the one value the installer uses`,
    );
  }
  const [{ raw, line }] = found;
  const literal = BASH_LITERAL.exec(raw);
  const value = literal
    ? [literal[1], literal[2], literal[3]].find((part) => {
        return part !== undefined;
      })
    : undefined;
  if (value === undefined || !shape.test(value)) {
    throw new Error(
      `${file} line ${line} sets ${variable}=${raw.trim()}, and it must be ${shapeWords}`,
    );
  }
  return { value, line };
}

// Whether the installer downloads from the URL, on a line that is no comment.
function downloadsFrom(text, url) {
  return String(text)
    .split(/\r?\n/)
    .some((line) => {
      return !/^\s*#/.test(line) && line.includes(url);
    });
}

/*
 * Every pin of one installer: the file and line that set it, its variable
 * and value, and the archive it is for, with the URL of upstream's
 * checksums for it.
 */
function parseInstaller(text, file, releaseKeys) {
  const pins = [];
  for (const key of releaseKeys) {
    const release = RELEASES[key];
    if (!downloadsFrom(text, release.url)) {
      throw new Error(
        `${file} does not download ${release.name} from ${release.url}, where this check finds upstream's checksums: when the URL moves, move it in RELEASES in Scripts/Release/OpenStackAgentChecksums.js too`,
      );
    }
    const { value: version } = readVariable(
      text,
      file,
      release.version,
      VERSION_SHAPE,
      "an exact version, as 0.166.0",
    );
    for (const arch of ARCHITECTURES) {
      const variable = release.sha256[arch];
      const { value, line } = readVariable(
        text,
        file,
        variable,
        SHA256_SHAPE,
        "a sha256 as sha256sum prints it: 64 lowercase hex digits",
      );
      const archiveUrl = fill(release.url, {
        [release.version]: version,
        RELEASE_ARCH: arch,
      });
      const folder = archiveUrl.slice(0, archiveUrl.lastIndexOf("/") + 1);
      const archive = archiveUrl.slice(folder.length);
      pins.push({
        file,
        line,
        variable,
        sha256: value,
        release: key,
        version,
        arch,
        archive,
        checksums: release.checksumsFile
          ? `${folder}${fill(release.checksumsFile, { [release.version]: version })}`
          : `${archiveUrl}.sha256`,
      });
    }
  }
  return pins;
}

function readPins(root = REPOSITORY_ROOT) {
  return INSTALLERS.flatMap(({ file, releases }) => {
    return parseInstaller(
      fs.readFileSync(path.join(root, file), "utf8"),
      file,
      releases,
    );
  });
}

/*
 * Upstream's sha256 of an archive, from what its checksums URL served: a
 * file that holds the sha256 alone, or "<sha256>  <file>" lines. Lowercase,
 * as sha256sum prints it; null when it has none for the archive.
 */
function upstreamSha256(text, archive) {
  const alone = SHA256_ALONE.exec(String(text));
  if (alone) {
    return alone[1].toLowerCase();
  }
  return parseSums(text).get(archive) || null;
}

// What went wrong with a try, for a message.
function said(answer) {
  return answer.status === 0
    ? `no answer: ${answer.text}`
    : `HTTP ${answer.status}`;
}

/*
 * The text at a URL. A try that gets no answer, or an answer other than a
 * success, is tried again after each of `delays` seconds; a 404 or 410 fails
 * at once, as asking again would not make the file be there.
 */
async function download(
  url,
  { fetchImpl = fetch, wait = sleep, delays = DEFAULT_DELAYS, log = () => {} },
) {
  for (let attempt = 0; ; attempt++) {
    let answer;
    try {
      const response = await fetchImpl(url, {
        headers: { "User-Agent": USER_AGENT },
        signal: AbortSignal.timeout(TRY_TIMEOUT),
      });
      answer = {
        ok: response.ok,
        status: response.status,
        text: await response.text(),
      };
    } catch (error) {
      const cause = error.cause ? ` (${error.cause.code || error.cause})` : "";
      answer = { ok: false, status: 0, text: `${error.message}${cause}` };
    }
    if (answer.ok) {
      return answer.text;
    }
    if (answer.status === 404 || answer.status === 410) {
      throw new Error(`upstream publishes no ${url} (${said(answer)})`);
    }
    if (attempt >= delays.length) {
      throw new Error(
        `could not read ${url} (${said(answer)}), in ${delays.length + 1} tries`,
      );
    }
    log(
      `Reading ${url} failed (${said(answer)}); trying again in ${delays[attempt]}s.`,
    );
    await wait(delays[attempt]);
  }
}

function sleep(seconds) {
  return new Promise((resolve) => {
    setTimeout(resolve, seconds * 1000);
  });
}

/*
 * Each pin against upstream's sha256 of its archive. `upstream` maps each
 * checksums URL to what reading it gave: { text } or { problem }. Each pin
 * comes back with `upstream`, the sha256 upstream publishes, and `matches`,
 * or with `problem`, why it could not be compared.
 */
function comparePins(pins, upstream) {
  return pins.map((pin) => {
    const answer = upstream.get(pin.checksums) || {
      problem: `${pin.checksums} was not read`,
    };
    if (answer.problem) {
      return { ...pin, matches: false, problem: answer.problem };
    }
    const sha256 = upstreamSha256(answer.text, pin.archive);
    if (!sha256) {
      return {
        ...pin,
        matches: false,
        problem: `${pin.checksums} holds no sha256 of ${pin.archive}`,
      };
    }
    return { ...pin, upstream: sha256, matches: sha256 === pin.sha256 };
  });
}

// What to say of a pin that is not upstream's sha256: a sentence, and the
// values it compared.
function describeProblem(result) {
  if (result.problem) {
    return {
      sentence: `${result.variable} could not be compared with upstream's sha256 of ${result.archive}: ${result.problem}.`,
      details: [],
    };
  }
  return {
    sentence: `${result.variable} is not upstream's sha256 of ${result.archive}, so the installer refuses that archive.`,
    details: [
      `pinned:   ${result.sha256}`,
      `upstream: ${result.upstream} (${result.checksums})`,
    ],
  };
}

/*
 * An error annotation on the pin's line, for a run in GitHub Actions.
 * Workflow commands take %, CR and LF escaped, and "," and ":" in a
 * property's value too.
 */
function annotation(file, line, message) {
  const data = (text) => {
    return String(text)
      .replaceAll("%", "%25")
      .replaceAll("\r", "%0D")
      .replaceAll("\n", "%0A");
  };
  const property = (text) => {
    return data(text).replaceAll(":", "%3A").replaceAll(",", "%2C");
  };
  return `::error file=${property(file)},line=${line}::${data(message)}`;
}

/*
 * Runs a command; returns its exit code. `tools` stands in for the world in
 * tests: root, out, err, env, fetchImpl, wait.
 */
async function main(argv, tools = {}) {
  const out = tools.out || process.stdout;
  const err = tools.err || process.stderr;
  const env = tools.env || process.env;
  const say = (line) => {
    out.write(`${line}\n`);
  };
  const complain = (line) => {
    err.write(`${line}\n`);
  };

  if (argv.length !== 1 || argv[0] !== "check") {
    complain("Usage:\n  OpenStackAgentChecksums.js check");
    return 2;
  }

  let pins;
  try {
    pins = readPins(tools.root);
  } catch (error) {
    complain(`OpenStackAgentChecksums: ${error.message}`);
    return 1;
  }

  // Each checksums file once, however many pins it has the sha256 for.
  const upstream = new Map();
  for (const url of new Set(
    pins.map((pin) => {
      return pin.checksums;
    }),
  )) {
    try {
      upstream.set(url, {
        text: await download(url, {
          fetchImpl: tools.fetchImpl,
          wait: tools.wait,
          log: say,
        }),
      });
    } catch (error) {
      upstream.set(url, { problem: error.message });
    }
  }

  const results = comparePins(pins, upstream);
  for (const result of results) {
    if (result.matches) {
      say(
        `${result.file}: ${result.variable} is upstream's sha256 of ${result.archive}`,
      );
      continue;
    }
    const { sentence, details } = describeProblem(result);
    complain(
      [
        `${result.file} line ${result.line}: ${sentence}`,
        ...details.map((detail) => {
          return `  ${detail}`;
        }),
      ].join("\n"),
    );
    if (env.GITHUB_ACTIONS === "true") {
      complain(
        annotation(result.file, result.line, [sentence, ...details].join("\n")),
      );
    }
  }

  const differ = results.filter((result) => {
    return !result.matches && !result.problem;
  }).length;
  const uncompared = results.filter((result) => {
    return result.problem;
  }).length;
  const installers = new Set(
    results.map((result) => {
      return result.file;
    }),
  ).size;
  if (differ === 0 && uncompared === 0) {
    say(
      `Every sha256 the OpenStack agent's installers pin is the one upstream publishes: ${results.length} pins, in ${installers} installers.`,
    );
    return 0;
  }
  if (differ > 0) {
    complain(
      `${differ} of ${results.length} pins differ from upstream's sha256. Set each to the upstream value above: a new COLLECTOR_VERSION or EXPORTER_VERSION needs that version's checksums.`,
    );
  }
  if (uncompared > 0) {
    complain(
      `${uncompared} of ${results.length} pins could not be compared with upstream's sha256, as each line above says. The check fails rather than pass a pin it did not compare.`,
    );
  }
  return 1;
}

if (require.main === module) {
  main(process.argv.slice(2)).then(
    (code) => {
      process.exitCode = code;
    },
    (error) => {
      process.stderr.write(`OpenStackAgentChecksums: ${error.message}\n`);
      process.exitCode = 1;
    },
  );
}

module.exports = {
  ARCHITECTURES,
  DEFAULT_DELAYS,
  INSTALLERS,
  RELEASES,
  annotation,
  comparePins,
  download,
  main,
  parseInstaller,
  readPins,
  upstreamSha256,
};
