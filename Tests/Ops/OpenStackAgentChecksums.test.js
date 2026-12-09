/*
 * Scripts/Release/OpenStackAgentChecksums.js (#13457): is every sha256 the
 * OpenStack agent's installers pin the one upstream publishes for the
 * archive they download?
 *
 * #13273 moved COLLECTOR_VERSION to 0.166.0 in install.sh, install-logs.sh
 * and install-traces.sh and kept 0.165.0's checksums, so every install and
 * upgrade without Docker stopped at the download. The suites that run the
 * installers (OpenStackAgentWithoutDocker, OpenStackAgentLogs,
 * OpenStackAgentTraces) serve archives of their own and rewrite the pins to
 * match them, so none of them could see it; they hold the three installers
 * to the same values, which this does not repeat.
 *
 * Here the checker reads the real installers, and copies of them changed,
 * with upstream's checksum files stood in for: nothing here downloads. The
 * OpenStack Agent Checksums workflow, held to its purpose at the end, runs it
 * against upstream itself.
 */

"use strict";

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const {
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
} = require("../../Scripts/Release/OpenStackAgentChecksums");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT = "Scripts/Release/OpenStackAgentChecksums.js";
const WORKFLOW = ".github/workflows/openstack-agent-checksums.yml";
const AGENT_DIR = "agents/OpenStackAgent";

// What upstream publishes for the releases these tests name.
const UPSTREAM = {
  collector: {
    "0.165.0": {
      amd64: "bd6e73d94bf3359ad6fac25529a8ee308adb9b0b8a0e8af034ed3891fbe5aa33",
      arm64: "376420729c862230807bc89811d07d10031eaeca3f6481fe371a2bdcefd2c8fa",
    },
    "0.166.0": {
      amd64: "928cb39c115d428c53211818b7e33cd8b26810b8896dc74e0bd13b8d1457c391",
      arm64: "595e0f99e24d6e161f6fb4a0deea28ac18c4b93c5a4ee482fd3c0f85cbf15582",
    },
  },
  exporter: {
    "2.0.0-alpha": {
      amd64: "20c42022773fd2e8a41a609b698d3fe97843098ad81479c5e9decf58f349d002",
      arm64: "d41800fc6170a5d44027f8fc6a0037e915b6ea3887076e6b96b78e06ebfba9f2",
    },
  },
};

// Where upstream publishes each sha256: beside the collector's archive, and
// in the exporter's release's checksums file.
const COLLECTOR_SUMS = (version, arch) => {
  return `https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${version}/otelcol-contrib_${version}_linux_${arch}.tar.gz.sha256`;
};
const EXPORTER_SUMS = (version) => {
  return `https://github.com/openstack-exporter/openstack-exporter/releases/download/v${version}/openstack-exporter_${version}_checksums.txt`;
};

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

const scratchDirs = [];
afterAll(() => {
  for (const dir of scratchDirs) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
function scratch() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "openstack-checksums-"));
  scratchDirs.push(dir);
  return dir;
}

/*
 * A checkout of the installers, each changed by `edit` (text => text), for
 * main's `root`.
 */
function installersAt(
  edit = (text) => {
    return text;
  },
) {
  const root = scratch();
  fs.mkdirSync(path.join(root, AGENT_DIR), { recursive: true });
  for (const { file } of INSTALLERS) {
    fs.writeFileSync(path.join(root, file), edit(read(file), file));
  }
  return root;
}

// An installer's text with a variable set to another value, on its line.
function withValue(text, variable, value) {
  const line = new RegExp(`^${variable}=.*$`, "m");
  expect(text).toMatch(line);
  return text.replace(line, `${variable}="${value}"`);
}

// The installers as #13273 left them: the 0.166.0 collector, 0.165.0's sums.
function as13273LeftThem(text) {
  let changed = withValue(text, "COLLECTOR_VERSION", "0.166.0");
  changed = withValue(
    changed,
    "COLLECTOR_SHA256_AMD64",
    UPSTREAM.collector["0.165.0"].amd64,
  );
  changed = withValue(
    changed,
    "COLLECTOR_SHA256_ARM64",
    UPSTREAM.collector["0.165.0"].arm64,
  );
  if (/^EXPORTER_VERSION=/m.test(changed)) {
    changed = withValue(changed, "EXPORTER_VERSION", "2.0.0-alpha");
    changed = withValue(
      changed,
      "EXPORTER_SHA256_AMD64",
      UPSTREAM.exporter["2.0.0-alpha"].amd64,
    );
    changed = withValue(
      changed,
      "EXPORTER_SHA256_ARM64",
      UPSTREAM.exporter["2.0.0-alpha"].arm64,
    );
  }
  return changed;
}

/*
 * Upstream's checksum files as its releases publish them: a collector
 * archive's sha256 alone in <archive>.sha256 (64 bytes, no line break), the
 * exporter's in a "<sha256>  <archive>" line of the release's checksums
 * file, beside its other platforms'.
 */
function upstreamFiles({ collector = {}, exporter = {} }) {
  const files = {};
  for (const [version, sums] of Object.entries(collector)) {
    for (const arch of Object.keys(sums)) {
      files[COLLECTOR_SUMS(version, arch)] = sums[arch];
    }
  }
  for (const [version, sums] of Object.entries(exporter)) {
    files[EXPORTER_SUMS(version)] = [
      `${"0".repeat(64)}  openstack-exporter_${version}_darwin_amd64.tar.gz`,
      ...Object.keys(sums).map((arch) => {
        return `${sums[arch]}  openstack-exporter_${version}_linux_${arch}.tar.gz`;
      }),
      `${"1".repeat(64)}  openstack-exporter_${version}_linux_s390x.tar.gz`,
      "",
    ].join("\n");
  }
  return files;
}

// Upstream's files with the sha256 each pin of `pins` has: upstream agrees.
function filesAgreeingWith(pins) {
  const collector = {};
  const exporter = {};
  for (const pin of pins) {
    const sums = pin.release === "collector" ? collector : exporter;
    sums[pin.version] = { ...sums[pin.version], [pin.arch]: pin.sha256 };
  }
  return upstreamFiles({ collector, exporter });
}

/*
 * A stand-in for upstream's release downloads. Each URL answers with its
 * entry: text (200), { status, text }, an Error (no answer), or a list of
 * those, one per try, the last kept. A URL with none answers 404.
 */
function stubUpstream(answers) {
  const asked = [];
  const queues = new Map(
    Object.entries(answers).map(([url, answer]) => {
      return [url, [].concat(answer)];
    }),
  );
  const fetchImpl = async (url, options) => {
    asked.push({ url, options });
    const queue = queues.get(url) || [{ status: 404, text: "Not Found" }];
    const answer = queue.length > 1 ? queue.shift() : queue[0];
    if (answer instanceof Error) {
      throw answer;
    }
    const { status, text } =
      typeof answer === "string" ? { status: 200, text: answer } : answer;
    return {
      ok: status >= 200 && status < 300,
      status,
      text: async () => {
        return text || "";
      },
    };
  };
  return { fetchImpl, asked };
}

// The waits a run would make, made at once.
function noWaiting() {
  const waited = [];
  return {
    waited,
    wait: async (seconds) => {
      waited.push(seconds);
    },
  };
}

function capture() {
  let text = "";
  return {
    stream: {
      write: (chunk) => {
        text += chunk;
      },
    },
    text: () => {
      return text;
    },
  };
}

// main, with upstream stood in for and nothing waited for.
async function run(argv, { root, answers = {}, env = {} } = {}) {
  const out = capture();
  const err = capture();
  const upstream = stubUpstream(answers);
  const { wait, waited } = noWaiting();
  const code = await main(argv, {
    root,
    out: out.stream,
    err: err.stream,
    env,
    fetchImpl: upstream.fetchImpl,
    wait,
  });
  return {
    code,
    out: out.text(),
    err: err.text(),
    asked: upstream.asked.map(({ url }) => {
      return url;
    }),
    waited,
  };
}

/* ------------------------------------------------------- the pins it reads */

describe("the pins the installers set", () => {
  const pins = readPins();

  test("every installer's collector pins, and install.sh's exporter pins", () => {
    expect(
      pins.map((pin) => {
        return `${pin.file} ${pin.variable}`;
      }),
    ).toEqual([
      `${AGENT_DIR}/install.sh COLLECTOR_SHA256_AMD64`,
      `${AGENT_DIR}/install.sh COLLECTOR_SHA256_ARM64`,
      `${AGENT_DIR}/install.sh EXPORTER_SHA256_AMD64`,
      `${AGENT_DIR}/install.sh EXPORTER_SHA256_ARM64`,
      `${AGENT_DIR}/install-logs.sh COLLECTOR_SHA256_AMD64`,
      `${AGENT_DIR}/install-logs.sh COLLECTOR_SHA256_ARM64`,
      `${AGENT_DIR}/install-traces.sh COLLECTOR_SHA256_AMD64`,
      `${AGENT_DIR}/install-traces.sh COLLECTOR_SHA256_ARM64`,
    ]);
  });

  test("each from the line that sets it, with its installer's version", () => {
    for (const pin of pins) {
      const lines = read(pin.file).split("\n");
      expect(lines[pin.line - 1]).toBe(`${pin.variable}="${pin.sha256}"`);
      expect(lines).toContain(
        `${RELEASES[pin.release].version}="${pin.version}"`,
      );
    }
  });

  /*
   * A pin no installer of INSTALLERS names would go unchecked: a new
   * architecture's, or a new installer's.
   */
  test("are every sha256 a script of the agent pins", () => {
    const pinned = [];
    for (const name of fs.readdirSync(path.join(REPO_ROOT, AGENT_DIR), {
      recursive: true,
    })) {
      const file = `${AGENT_DIR}/${String(name).split(path.sep).join("/")}`;
      if (!file.endsWith(".sh")) {
        continue;
      }
      for (const match of read(file).matchAll(
        /^[ \t]*(?:export[ \t]+)?([A-Z][A-Z0-9_]*)=["']?[0-9a-fA-F]{64}["']?/gm,
      )) {
        pinned.push(`${file} ${match[1]}`);
      }
    }
    expect(pinned.sort()).toEqual(
      pins
        .map((pin) => {
          return `${pin.file} ${pin.variable}`;
        })
        .sort(),
    );
  });

  test("each for the archive its installer downloads, and upstream's checksums of it", () => {
    for (const pin of pins) {
      const release = RELEASES[pin.release];
      expect(read(pin.file)).toContain(`"${release.url}"`);
      expect(ARCHITECTURES).toContain(pin.arch);
      if (pin.release === "collector") {
        expect(pin.archive).toBe(
          `otelcol-contrib_${pin.version}_linux_${pin.arch}.tar.gz`,
        );
        // Published beside the archive: <archive>.sha256.
        expect(pin.checksums).toBe(COLLECTOR_SUMS(pin.version, pin.arch));
      } else {
        expect(pin.archive).toBe(
          `openstack-exporter_${pin.version}_linux_${pin.arch}.tar.gz`,
        );
        // The release's checksums file.
        expect(pin.checksums).toBe(EXPORTER_SUMS(pin.version));
      }
    }
  });
});

describe("parseInstaller: an installer's pins, as bash sets them", () => {
  const VERSION_LINE = 'COLLECTOR_VERSION="0.166.0"';
  const AMD64 = UPSTREAM.collector["0.166.0"].amd64;
  const ARM64 = UPSTREAM.collector["0.166.0"].arm64;

  // A collector-only installer of a few lines.
  function installer(lines = {}) {
    return [
      "#!/usr/bin/env bash",
      lines.version === undefined ? VERSION_LINE : lines.version,
      lines.amd64 === undefined
        ? `COLLECTOR_SHA256_AMD64="${AMD64}"`
        : lines.amd64,
      lines.arm64 === undefined
        ? `COLLECTOR_SHA256_ARM64="${ARM64}"`
        : lines.arm64,
      ...(lines.more || []),
      lines.download === undefined
        ? `RELEASE_URL="${RELEASES.collector.url}"`
        : lines.download,
      "",
    ].join("\n");
  }

  function parse(text) {
    return parseInstaller(text, "install-x.sh", ["collector"]);
  }

  test("reads the version and each architecture's sha256, with their lines", () => {
    expect(
      parse(installer()).map((pin) => {
        return [pin.variable, pin.line, pin.version, pin.arch, pin.sha256];
      }),
    ).toEqual([
      ["COLLECTOR_SHA256_AMD64", 3, "0.166.0", "amd64", AMD64],
      ["COLLECTOR_SHA256_ARM64", 4, "0.166.0", "arm64", ARM64],
    ]);
  });

  test.each([
    ['COLLECTOR_VERSION="0.166.0"'],
    ["COLLECTOR_VERSION='0.166.0'"],
    ["COLLECTOR_VERSION=0.166.0"],
    ['COLLECTOR_VERSION="0.166.0" # the newest'],
    ['    COLLECTOR_VERSION="0.166.0"'],
    ['export COLLECTOR_VERSION="0.166.0"'],
  ])("reads %s as bash does", (line) => {
    expect(parse(installer({ version: line }))[0].version).toBe("0.166.0");
  });

  test("reads a version with a pre-release, as openstack-exporter's", () => {
    expect(
      parse(installer({ version: 'COLLECTOR_VERSION="2.0.0-alpha"' }))[0]
        .archive,
    ).toBe("otelcol-contrib_2.0.0-alpha_linux_amd64.tar.gz");
  });

  test.each([
    [
      "no version",
      { version: "# COLLECTOR_VERSION is set by the caller" },
      "install-x.sh does not set COLLECTOR_VERSION",
    ],
    [
      "no arm64 pin",
      { arm64: "" },
      "install-x.sh does not set COLLECTOR_SHA256_ARM64",
    ],
    [
      "a version set twice",
      { more: ['    COLLECTOR_VERSION="0.167.0"'] },
      "install-x.sh sets COLLECTOR_VERSION on 2 lines (2, 5), and the check needs the one value the installer uses",
    ],
    [
      "a version the environment can change",
      { version: 'COLLECTOR_VERSION="${COLLECTOR_VERSION:-0.166.0}"' },
      'install-x.sh line 2 sets COLLECTOR_VERSION="${COLLECTOR_VERSION:-0.166.0}", and it must be an exact version',
    ],
    [
      "a version with its tag's v",
      { version: 'COLLECTOR_VERSION="v0.166.0"' },
      "and it must be an exact version",
    ],
    [
      "a version that is no version",
      { version: "COLLECTOR_VERSION=latest" },
      "install-x.sh line 2 sets COLLECTOR_VERSION=latest",
    ],
    [
      "a sha256 in capitals, which sha256sum never prints",
      { amd64: `COLLECTOR_SHA256_AMD64="${AMD64.toUpperCase()}"` },
      "install-x.sh line 3 sets COLLECTOR_SHA256_AMD64",
    ],
    [
      "a sha256 a digit short",
      { arm64: `COLLECTOR_SHA256_ARM64="${ARM64.slice(1)}"` },
      "and it must be a sha256 as sha256sum prints it: 64 lowercase hex digits",
    ],
    [
      "a sha256 bash would read from a file",
      { amd64: 'COLLECTOR_SHA256_AMD64="$(cat collector.sha256)"' },
      "install-x.sh line 3 sets COLLECTOR_SHA256_AMD64",
    ],
    [
      "a download from elsewhere",
      {
        download:
          'RELEASE_URL="https://mirror.example.com/otelcol-contrib_${COLLECTOR_VERSION}_linux_${RELEASE_ARCH}.tar.gz"',
      },
      "install-x.sh does not download the OpenTelemetry Collector from https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v${COLLECTOR_VERSION}/",
    ],
    [
      "the download's URL in a comment only",
      {
        download: `# It used to download "${RELEASES.collector.url}"`,
      },
      "move it in RELEASES in Scripts/Release/OpenStackAgentChecksums.js too",
    ],
  ])("refuses %s", (_what, lines, message) => {
    expect(() => {
      return parse(installer(lines));
    }).toThrow(message);
  });
});

/* -------------------------------------------------- what upstream publishes */

describe("upstreamSha256: upstream's sha256 of an archive", () => {
  const SUM = UPSTREAM.collector["0.166.0"].amd64;
  const ARCHIVE = "otelcol-contrib_0.166.0_linux_amd64.tar.gz";

  test.each([
    ["the sha256 alone, as the collector's <archive>.sha256 holds it", SUM],
    ["the sha256 alone, and a line break", `${SUM}\n`],
    ["the sha256 in capitals", SUM.toUpperCase()],
    ["sha256sum's line for the archive", `${SUM}  ${ARCHIVE}\n`],
    ["its binary-mode line", `${SUM} *${ARCHIVE}\n`],
    [
      "the archive's line of a checksums file",
      `${"0".repeat(64)}  otelcol-contrib_0.166.0_darwin_amd64.tar.gz\n${SUM}  ${ARCHIVE}\n`,
    ],
  ])("reads %s", (_what, text) => {
    expect(upstreamSha256(text, ARCHIVE)).toBe(SUM);
  });

  test.each([
    ["a checksums file without the archive", `${SUM}  another.tar.gz\n`],
    ["an HTML page", "<!DOCTYPE html><html><body>Sign in</body></html>"],
    ["nothing", ""],
    ["a sha256 a digit short", SUM.slice(1)],
  ])("finds none in %s", (_what, text) => {
    expect(upstreamSha256(text, ARCHIVE)).toBeNull();
  });
});

describe("download: a checksum file, tried again when it fails", () => {
  const URL = COLLECTOR_SUMS("0.166.0", "amd64");

  test("reads it once, saying who asks, and giving up on a try that hangs", async () => {
    const upstream = stubUpstream({ [URL]: "the text" });
    const { wait, waited } = noWaiting();

    expect(await download(URL, { fetchImpl: upstream.fetchImpl, wait })).toBe(
      "the text",
    );
    expect(upstream.asked).toHaveLength(1);
    const { options } = upstream.asked[0];
    expect(options.headers["User-Agent"]).toBe(
      "oneuptime-openstack-agent-checksums",
    );
    expect(options.signal).toBeInstanceOf(AbortSignal);
    expect(waited).toEqual([]);
  });

  test("tries again after no answer, a server error or a rate limit, waiting longer each time", async () => {
    const upstream = stubUpstream({
      [URL]: [
        new TypeError("fetch failed"),
        { status: 503 },
        { status: 429 },
        "the text",
      ],
    });
    const { wait, waited } = noWaiting();
    const logged = [];

    expect(
      await download(URL, {
        fetchImpl: upstream.fetchImpl,
        wait,
        log: (line) => {
          logged.push(line);
        },
      }),
    ).toBe("the text");
    expect(upstream.asked).toHaveLength(4);
    expect(waited).toEqual(DEFAULT_DELAYS);
    expect(logged).toEqual([
      `Reading ${URL} failed (no answer: fetch failed); trying again in ${DEFAULT_DELAYS[0]}s.`,
      `Reading ${URL} failed (HTTP 503); trying again in ${DEFAULT_DELAYS[1]}s.`,
      `Reading ${URL} failed (HTTP 429); trying again in ${DEFAULT_DELAYS[2]}s.`,
    ]);
  });

  test("a few times, for a minute or so, before it fails", () => {
    expect(DEFAULT_DELAYS.length).toBeGreaterThanOrEqual(2);
    expect(DEFAULT_DELAYS.length).toBeLessThanOrEqual(5);
    const total = DEFAULT_DELAYS.reduce((sum, seconds) => {
      return sum + seconds;
    }, 0);
    expect(total).toBeGreaterThanOrEqual(30);
    expect(total).toBeLessThanOrEqual(120);
  });

  test("fails, naming the URL and why, once every try failed", async () => {
    const error = new TypeError("fetch failed");
    error.cause = { code: "ENOTFOUND" };
    const upstream = stubUpstream({ [URL]: error });
    const { wait } = noWaiting();

    await expect(
      download(URL, { fetchImpl: upstream.fetchImpl, wait }),
    ).rejects.toThrow(
      `could not read ${URL} (no answer: fetch failed (ENOTFOUND)), in ${DEFAULT_DELAYS.length + 1} tries`,
    );
    expect(upstream.asked).toHaveLength(DEFAULT_DELAYS.length + 1);
  });

  test("fails at once on a 404, which asking again would not change", async () => {
    const upstream = stubUpstream({});
    const { wait, waited } = noWaiting();

    await expect(
      download(URL, { fetchImpl: upstream.fetchImpl, wait }),
    ).rejects.toThrow(`upstream publishes no ${URL} (HTTP 404)`);
    expect(upstream.asked).toHaveLength(1);
    expect(waited).toEqual([]);
  });
});

describe("comparePins", () => {
  const pin = {
    file: `${AGENT_DIR}/install.sh`,
    line: 721,
    variable: "COLLECTOR_SHA256_AMD64",
    sha256: UPSTREAM.collector["0.166.0"].amd64,
    release: "collector",
    version: "0.166.0",
    arch: "amd64",
    archive: "otelcol-contrib_0.166.0_linux_amd64.tar.gz",
    checksums: COLLECTOR_SUMS("0.166.0", "amd64"),
  };

  test("a pin that is upstream's sha256 matches", () => {
    const [result] = comparePins(
      [pin],
      new Map([[pin.checksums, { text: pin.sha256 }]]),
    );
    expect(result).toMatchObject({ matches: true, upstream: pin.sha256 });
  });

  test("one that is not, does not, with upstream's beside it", () => {
    const [result] = comparePins(
      [{ ...pin, sha256: UPSTREAM.collector["0.165.0"].amd64 }],
      new Map([[pin.checksums, { text: pin.sha256 }]]),
    );
    expect(result).toMatchObject({
      matches: false,
      sha256: UPSTREAM.collector["0.165.0"].amd64,
      upstream: UPSTREAM.collector["0.166.0"].amd64,
    });
    expect(result.problem).toBeUndefined();
  });

  test("one whose checksums could not be read, or hold none for it, is not compared, and does not match", () => {
    const [unread, unlisted] = comparePins(
      [pin, { ...pin, checksums: EXPORTER_SUMS("2.0.0-alpha") }],
      new Map([
        [pin.checksums, { problem: "could not read it" }],
        [EXPORTER_SUMS("2.0.0-alpha"), { text: `${pin.sha256}  other.tgz` }],
      ]),
    );
    expect(unread).toMatchObject({
      matches: false,
      problem: "could not read it",
    });
    expect(unlisted).toMatchObject({
      matches: false,
      problem: `${EXPORTER_SUMS("2.0.0-alpha")} holds no sha256 of ${pin.archive}`,
    });
  });
});

/* ---------------------------------------------------------- the command line */

describe("the command line", () => {
  test("passes when every pin of the installers is upstream's sha256, reading each checksum file once", async () => {
    const pins = readPins();
    const result = await run(["check"], {
      answers: filesAgreeingWith(pins),
    });

    expect(result.err).toBe("");
    expect(result.code).toBe(0);
    for (const pin of pins) {
      expect(result.out).toContain(
        `${pin.file}: ${pin.variable} is upstream's sha256 of ${pin.archive}\n`,
      );
    }
    expect(result.out).toContain(
      "Every sha256 the OpenStack agent's installers pin is the one upstream publishes: 8 pins, in 3 installers.",
    );
    // The collector's two .sha256 files and the exporter's checksums file.
    expect(result.asked).toHaveLength(3);
    expect(new Set(result.asked).size).toBe(3);
  });

  /*
   * #13457, as it was: COLLECTOR_VERSION moved to 0.166.0 in all three
   * installers, and each kept 0.165.0's sums.
   */
  test("fails on the installers #13273 left, naming each file and line, and both sha256s", async () => {
    const root = installersAt(as13273LeftThem);
    const result = await run(["check"], {
      root,
      answers: upstreamFiles({
        collector: { "0.166.0": UPSTREAM.collector["0.166.0"] },
        exporter: { "2.0.0-alpha": UPSTREAM.exporter["2.0.0-alpha"] },
      }),
    });

    expect(result.code).toBe(1);
    for (const { file } of INSTALLERS) {
      const lines = fs.readFileSync(path.join(root, file), "utf8").split("\n");
      for (const arch of ARCHITECTURES) {
        const variable = `COLLECTOR_SHA256_${arch.toUpperCase()}`;
        const line = lines.indexOf(
          `${variable}="${UPSTREAM.collector["0.165.0"][arch]}"`,
        );
        expect(line).toBeGreaterThan(0);
        expect(result.err).toContain(
          [
            `${file} line ${line + 1}: ${variable} is not upstream's sha256 of otelcol-contrib_0.166.0_linux_${arch}.tar.gz, so the installer refuses that archive.`,
            `  pinned:   ${UPSTREAM.collector["0.165.0"][arch]}`,
            `  upstream: ${UPSTREAM.collector["0.166.0"][arch]} (${COLLECTOR_SUMS("0.166.0", arch)})`,
          ].join("\n"),
        );
      }
    }
    // The exporter's pins were right.
    expect(result.out).toContain(
      `${AGENT_DIR}/install.sh: EXPORTER_SHA256_AMD64 is upstream's sha256 of openstack-exporter_2.0.0-alpha_linux_amd64.tar.gz`,
    );
    expect(result.err).toContain(
      "6 of 8 pins differ from upstream's sha256. Set each to the upstream value above",
    );
    expect(result.out).not.toContain("Every sha256");
  });

  test("passes once those pins are 0.166.0's", async () => {
    const root = installersAt((text) => {
      let fixed = as13273LeftThem(text);
      for (const arch of ARCHITECTURES) {
        fixed = withValue(
          fixed,
          `COLLECTOR_SHA256_${arch.toUpperCase()}`,
          UPSTREAM.collector["0.166.0"][arch],
        );
      }
      return fixed;
    });
    const result = await run(["check"], {
      root,
      answers: upstreamFiles({
        collector: { "0.166.0": UPSTREAM.collector["0.166.0"] },
        exporter: { "2.0.0-alpha": UPSTREAM.exporter["2.0.0-alpha"] },
      }),
    });

    expect(result.err).toBe("");
    expect(result.code).toBe(0);
  });

  test("fails on an exporter pin that is not upstream's, as on a collector one", async () => {
    const pins = readPins();
    const exporterPin = pins.find((pin) => {
      return pin.variable === "EXPORTER_SHA256_ARM64";
    });
    const answers = filesAgreeingWith(
      pins.map((pin) => {
        return pin === exporterPin ? { ...pin, sha256: "f".repeat(64) } : pin;
      }),
    );
    const result = await run(["check"], { answers });

    expect(result.code).toBe(1);
    expect(result.err).toContain(
      `${AGENT_DIR}/install.sh line ${exporterPin.line}: EXPORTER_SHA256_ARM64 is not upstream's sha256 of ${exporterPin.archive}`,
    );
    expect(result.err).toContain(`  pinned:   ${exporterPin.sha256}\n`);
    expect(result.err).toContain(
      `  upstream: ${"f".repeat(64)} (${exporterPin.checksums})`,
    );
    expect(result.err).toContain("1 of 8 pins differ");
  });

  test("annotates each pin that differs on its line, in GitHub Actions only", async () => {
    const root = installersAt(as13273LeftThem);
    const answers = upstreamFiles({
      collector: { "0.166.0": UPSTREAM.collector["0.166.0"] },
      exporter: { "2.0.0-alpha": UPSTREAM.exporter["2.0.0-alpha"] },
    });
    const line =
      fs
        .readFileSync(path.join(root, `${AGENT_DIR}/install.sh`), "utf8")
        .split("\n")
        .indexOf(
          `COLLECTOR_SHA256_AMD64="${UPSTREAM.collector["0.165.0"].amd64}"`,
        ) + 1;

    const inActions = await run(["check"], {
      root,
      answers,
      env: { GITHUB_ACTIONS: "true" },
    });
    expect(inActions.err).toContain(
      `::error file=${AGENT_DIR}/install.sh,line=${line}::COLLECTOR_SHA256_AMD64 is not upstream's sha256 of otelcol-contrib_0.166.0_linux_amd64.tar.gz, so the installer refuses that archive.%0Apinned:   ${UPSTREAM.collector["0.165.0"].amd64}%0Aupstream: ${UPSTREAM.collector["0.166.0"].amd64} (`,
    );
    expect(inActions.err.match(/^::error /gm)).toHaveLength(6);

    const elsewhere = await run(["check"], { root, answers });
    expect(elsewhere.err).not.toContain("::error");
  });

  test("fails, and does not pass, when upstream cannot be reached", async () => {
    const pins = readPins();
    const answers = {};
    for (const pin of pins) {
      answers[pin.checksums] = new TypeError("fetch failed");
    }
    const result = await run(["check"], { answers });

    expect(result.code).toBe(1);
    expect(result.out).not.toContain("Every sha256");
    // Each checksum file tried DEFAULT_DELAYS.length + 1 times, then given up.
    expect(result.asked).toHaveLength(3 * (DEFAULT_DELAYS.length + 1));
    expect(result.waited).toEqual([
      ...DEFAULT_DELAYS,
      ...DEFAULT_DELAYS,
      ...DEFAULT_DELAYS,
    ]);
    for (const pin of pins) {
      expect(result.err).toContain(
        `${pin.file} line ${pin.line}: ${pin.variable} could not be compared with upstream's sha256 of ${pin.archive}: could not read ${pin.checksums} (no answer: fetch failed), in ${DEFAULT_DELAYS.length + 1} tries.`,
      );
    }
    expect(result.err).toContain(
      "8 of 8 pins could not be compared with upstream's sha256, as each line above says. The check fails rather than pass a pin it did not compare.",
    );
  });

  test("passes once upstream answers on a later try", async () => {
    const pins = readPins();
    const answers = filesAgreeingWith(pins);
    const flaky = pins[0].checksums;
    answers[flaky] = [{ status: 502 }, answers[flaky]];
    const result = await run(["check"], { answers });

    expect(result.code).toBe(0);
    expect(result.out).toContain(
      `Reading ${flaky} failed (HTTP 502); trying again in ${DEFAULT_DELAYS[0]}s.`,
    );
    expect(result.waited).toEqual([DEFAULT_DELAYS[0]]);
  });

  test("fails when upstream publishes no checksums for the version, as for one not released", async () => {
    const root = installersAt((text) => {
      return withValue(text, "COLLECTOR_VERSION", "0.999.0");
    });
    const result = await run(["check"], {
      root,
      // The exporter's pins are upstream's.
      answers: filesAgreeingWith(
        readPins().filter((pin) => {
          return pin.release === "exporter";
        }),
      ),
    });

    expect(result.code).toBe(1);
    expect(result.err).toContain(
      `upstream publishes no ${COLLECTOR_SUMS("0.999.0", "amd64")} (HTTP 404).`,
    );
    expect(result.waited).toEqual([]);
    expect(result.err).toContain("6 of 8 pins could not be compared");
  });

  test("fails, saying why, on an installer it cannot read a pin of", async () => {
    const root = installersAt((text, file) => {
      return file.endsWith("install-logs.sh")
        ? text.replace(/^COLLECTOR_SHA256_ARM64=.*$/m, "")
        : text;
    });
    const result = await run(["check"], { root });

    expect(result.code).toBe(1);
    expect(result.err).toBe(
      `OpenStackAgentChecksums: ${AGENT_DIR}/install-logs.sh does not set COLLECTOR_SHA256_ARM64\n`,
    );
    expect(result.asked).toEqual([]);
  });

  test("anything else is a usage error", async () => {
    for (const argv of [[], ["bump"], ["check", "--fix"]]) {
      const result = await run(argv);
      expect(result.code).toBe(2);
      expect(result.err).toContain("Usage:");
      expect(result.asked).toEqual([]);
    }

    // As a command, too: what the workflow runs.
    const command = spawnSync(process.execPath, [SCRIPT, "bump"], {
      cwd: REPO_ROOT,
      encoding: "utf8",
    });
    expect(command.status).toBe(2);
    expect(command.stderr).toContain("OpenStackAgentChecksums.js check");
  });
});

describe("annotation: a GitHub Actions error on a file's line", () => {
  test("escapes what workflow commands read as syntax", () => {
    expect(annotation("a,b:c.sh", 7, "50% off\r\nnext")).toBe(
      "::error file=a%2Cb%3Ac.sh,line=7::50%25 off%0D%0Anext",
    );
  });
});

/* ---------------------------------------------------------- the workflow */

describe("the OpenStack Agent Checksums workflow", () => {
  const workflow = yaml.load(read(WORKFLOW));
  const on = workflow.on || workflow[true];
  const job = workflow.jobs.check;

  // The modules of this folder the script requires.
  const requires = [
    ...read(SCRIPT).matchAll(/require\("(\.{1,2}\/[^"]+)"\)/g),
  ].map((match) => {
    return path.posix.join(path.posix.dirname(SCRIPT), `${match[1]}.js`);
  });

  test("runs on every pull request that changes the installers, the check or what it requires", () => {
    expect(on.pull_request.paths.sort()).toEqual(
      [WORKFLOW, SCRIPT, ...requires, `${AGENT_DIR}/**`].sort(),
    );
    for (const { file } of INSTALLERS) {
      expect(file.startsWith(`${AGENT_DIR}/`)).toBe(true);
    }
    // A release's pull request too: 18.5.0's is where the E2E found #13457.
    expect(on.pull_request.branches).toBeUndefined();
  });

  test("and every week, and by hand, never on a push", () => {
    expect(on.schedule).toHaveLength(1);
    expect(on.schedule[0].cron).toMatch(/^\d+ \d+ \* \* \d$/);
    expect(on).toHaveProperty("workflow_dispatch");
    expect(on).not.toHaveProperty("push");
  });

  test("reads the repository and nothing more, with no token or secret", () => {
    expect(workflow.permissions).toEqual({ contents: "read" });
    expect(job.permissions).toBeUndefined();
    const steps = JSON.stringify(job.steps);
    expect(steps).not.toContain("secrets.");
    expect(steps).not.toContain("github.token");
  });

  test("runs the check with plain Node.js, from a checkout of what it reads", () => {
    expect(
      job.steps
        .map((step) => {
          return step.run;
        })
        .filter(Boolean),
    ).toEqual([`node ${SCRIPT} check`]);
    expect(typeof job["timeout-minutes"]).toBe("number");

    const checkout = job.steps.find((step) => {
      return String(step.uses || "").startsWith("actions/checkout@");
    });
    const folders = checkout.with["sparse-checkout"].trim().split("\n");
    for (const file of [
      SCRIPT,
      ...requires,
      ...INSTALLERS.map(({ file: installer }) => {
        return installer;
      }),
    ]) {
      expect(
        folders.some((folder) => {
          return file.startsWith(`${folder}/`);
        }),
      ).toBe(true);
    }
    // What it requires besides is Node's own.
    for (const required of requires) {
      expect(read(required)).not.toMatch(/require\("\.{1,2}\//);
    }
  });
});
