"use strict";

/**
 * The breaking changes every release ships (#12885):
 * HelmChart/Public/oneuptime/files/breaking-changes.json.
 *
 * Breaking changes ship in minor releases as well as major ones
 * (RELEASING.md), each titled with what anyone who upgrades must do, and
 * nothing collected them: going from 18.0.0 to 18.4.0 meant opening four
 * releases' notes. Each release now ships the breaking changes of every
 * release up to it, as their notes list them. `npm run update` reads the
 * list of the release it updates to from git, before the checkout moves,
 * and prints the ones in between (Scripts/Install/BreakingChanges.js),
 * without needing GitHub.
 *
 * What has to hold, and what each part of this suite pins:
 *
 *  - The list: one the reader takes, kept as the release script writes it,
 *    newest first, and through VERSION - the release this commit is - so a
 *    release never ships without its own (RELEASING.md, "Bump the version").
 *  - The reader: anything that is not the list is no list, and a list
 *    nobody wrote here (a release from before it) says so.
 *  - What npm run update says and asks: each title under its release, and
 *    "n" stops it with nothing changed.
 *  - The release script (Scripts/Release/WriteBreakingChanges.js): the
 *    release's own, as its notes will list them, and every published
 *    release the list lacks, from its notes.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");

const {
  LEDGER_PATH,
  RELEASES_URL,
  between,
  countOf,
  describeBreakingChanges,
  formatLedger,
  parseLedger,
  readLedgerAt,
  reviewBreakingChanges,
} = require("../../Scripts/Install/BreakingChanges");
const {
  breakingChangesOf,
  parseArguments,
  run,
  withRelease,
} = require("../../Scripts/Release/WriteBreakingChanges");
const { compareVersions } = require("../../Scripts/Install/RunningVersion");

const REPO_ROOT = path.join(__dirname, "..", "..");
const REPOSITORY = "OneUptime/oneuptime";
const SHIPPED = fs.readFileSync(path.join(REPO_ROOT, LEDGER_PATH), "utf8");
const VERSION = fs.readFileSync(path.join(REPO_ROOT, "VERSION"), "utf8").trim();

const LEDGER = {
  through: "18.4.0",
  releases: [
    {
      version: "18.4.0",
      breakingChanges: [
        "Retention: Notification logs are deleted after 30 days (48cce9c)",
        "Helm: The small scale profile no longer runs the telemetry writer (#12141)",
      ],
    },
    {
      version: "18.1.0",
      breakingChanges: ["Docker Compose: The ingress listens on 127.0.0.1"],
    },
    {
      version: "17.3.0",
      breakingChanges: ["RUM: A key is needed (#11000)"],
    },
  ],
};

const logger = () => {
  const lines = [];

  return {
    lines: lines,
    log: (line) => {
      lines.push(line);
    },
  };
};

describe("the list every release ships", () => {
  test("is a list the reader takes, kept as the release script writes it", () => {
    const ledger = parseLedger(SHIPPED);

    expect(ledger).not.toBeNull();
    expect(formatLedger(ledger)).toBe(SHIPPED);
  });

  test("runs through VERSION, so a release ships its own breaking changes (RELEASING.md)", () => {
    expect(parseLedger(SHIPPED).through).toBe(VERSION);
  });

  test("lists each release once, newest first, none above VERSION, each with a breaking change", () => {
    const releases = JSON.parse(SHIPPED).releases;
    const versions = releases.map((release) => {
      return release.version;
    });

    expect(new Set(versions).size).toBe(versions.length);
    expect([...versions].sort(compareVersions).reverse()).toEqual(versions);

    for (const release of releases) {
      expect(compareVersions(release.version, VERSION)).toBeLessThanOrEqual(0);
      expect(release.breakingChanges.length).toBeGreaterThan(0);
    }
  });

  test("is left out of the packaged chart, since NOTES.txt does not print breaking changes", () => {
    const ignored = fs
      .readFileSync(
        path.join(REPO_ROOT, "HelmChart/Public/oneuptime/.helmignore"),
        "utf8",
      )
      .split("\n")
      .map((line) => {
        return line.trim();
      })
      .filter((line) => {
        return line && !line.startsWith("#");
      });

    expect(LEDGER_PATH.startsWith("HelmChart/Public/oneuptime/files/")).toBe(
      true,
    );
    expect(ignored).toContain("/files/breaking-changes.json");
  });
});

describe("reading it", () => {
  test("anything that is not the list is no list", () => {
    for (const text of [
      "",
      "not json",
      "[]",
      "null",
      JSON.stringify({ releases: [] }),
      JSON.stringify({ through: "latest", releases: [] }),
      JSON.stringify({ through: "18.4.0" }),
      JSON.stringify({ through: "18.4.0-rc.1", releases: [] }),
    ]) {
      expect(parseLedger(text)).toBeNull();
    }
  });

  test("keeps each release once, newest first, with its titles trimmed, and none that is not one", () => {
    expect(
      parseLedger(
        JSON.stringify({
          through: "v18.4.0",
          releases: [
            { version: "17.3.0", breakingChanges: ["  RUM: One  ", 7, ""] },
            { version: "18.4.0", breakingChanges: ["Helm: Two"] },
            { version: "18.4.0", breakingChanges: ["Helm: Again"] },
            { version: "18.3.0", breakingChanges: [] },
            { version: "next", breakingChanges: ["Not a release"] },
            { version: "18.5.0-rc.1", breakingChanges: ["A pre-release"] },
            "18.2.0",
          ],
        }),
      ),
    ).toEqual({
      through: "18.4.0",
      releases: [
        { version: "18.4.0", breakingChanges: ["Helm: Two"] },
        { version: "17.3.0", breakingChanges: ["RUM: One"] },
      ],
    });
  });

  test("the releases above one version, up to another, newest first", () => {
    expect(
      between(LEDGER, "18.0.0", "18.4.0").map((release) => {
        return release.version;
      }),
    ).toEqual(["18.4.0", "18.1.0"]);
    expect(countOf(between(LEDGER, "18.0.0", "18.3.0"))).toBe(1);
    expect(between(LEDGER, "18.4.0", "18.5.0")).toEqual([]);
  });

  test("from the commit the update moves to, with git, or from the checkout's own files", () => {
    const calls = [];
    const runGit = (args) => {
      calls.push(args.join(" "));
      return { status: 0, stdout: formatLedger(LEDGER) };
    };

    expect(
      readLedgerAt({ runGit: runGit, cwd: "/nowhere", commit: "abc1234" }),
    ).toEqual(LEDGER);
    expect(calls).toEqual([`show abc1234:${LEDGER_PATH}`]);

    // A commit from before the list.
    expect(
      readLedgerAt({
        runGit: () => {
          return { status: 128, stdout: "" };
        },
        cwd: "/nowhere",
        commit: "abc1234",
      }),
    ).toBeNull();

    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "breaking-"));

    try {
      expect(readLedgerAt({ cwd: directory })).toBeNull();

      fs.mkdirSync(path.dirname(path.join(directory, LEDGER_PATH)), {
        recursive: true,
      });
      fs.writeFileSync(path.join(directory, LEDGER_PATH), formatLedger(LEDGER));

      expect(readLedgerAt({ cwd: directory })).toEqual(LEDGER);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});

describe("what npm run update says, and asks", () => {
  test("each title under its release, newest first, with where the notes are", () => {
    expect(describeBreakingChanges(LEDGER, "18.0.0", "18.4.0")).toEqual({
      count: 3,
      lines: [
        "  ! 3 breaking changes between 18.0.0 and 18.4.0. Each title says what to do:",
        "    18.4.0",
        "      - Retention: Notification logs are deleted after 30 days (48cce9c)",
        "      - Helm: The small scale profile no longer runs the telemetry writer (#12141)",
        "    18.1.0",
        "      - Docker Compose: The ingress listens on 127.0.0.1",
        `    Each release's notes say more: ${RELEASES_URL}`,
      ],
    });
    expect(describeBreakingChanges(LEDGER, "18.1.0", "18.3.0")).toEqual({
      count: 0,
      lines: [],
    });
    expect(describeBreakingChanges(LEDGER, "18.0.0", "18.1.0").lines[0]).toBe(
      "  ! 1 breaking change between 18.0.0 and 18.1.0. Its title says what to do:",
    );
  });

  test("a list written before the release it updates to says where it stops", () => {
    expect(describeBreakingChanges(LEDGER, "18.4.0", "18.6.0").lines).toEqual([
      `  ! The list of breaking changes that 18.6.0 ships stops at 18.4.0: read the notes of the releases after it before you go on: ${RELEASES_URL}`,
    ]);
  });

  test("nothing to say when it does not go up", () => {
    for (const [from, to] of [
      ["18.4.0", "18.4.0"],
      ["18.4.0", "18.0.0"],
      [null, "18.4.0"],
      ["18.0.0", "release"],
    ]) {
      const out = logger();

      expect(
        reviewBreakingChanges({
          log: out.log,
          from: from,
          to: to,
          ledger: LEDGER,
        }),
      ).toEqual({ ok: true, action: "no-update" });
      expect(out.lines).toEqual([]);
    }
  });

  test("a release that ships no list: read each release's notes", () => {
    const out = logger();

    expect(
      reviewBreakingChanges({
        log: out.log,
        from: "18.0.0",
        to: "18.4.0",
        ledger: null,
        isInteractive: true,
        prompt: () => {
          throw new Error("Nothing to ask");
        },
      }),
    ).toEqual({ ok: true, action: "unknown" });
    expect(out.lines).toEqual([
      `  ! 18.4.0 ships no list of the breaking changes since 18.0.0, so read each release's notes before you go on: ${RELEASES_URL}`,
    ]);
  });

  test("with nobody at the terminal, prints them and goes on", () => {
    const out = logger();

    expect(
      reviewBreakingChanges({
        log: out.log,
        from: "18.0.0",
        to: "18.4.0",
        ledger: LEDGER,
        isInteractive: false,
      }),
    ).toEqual({ ok: true, action: "listed" });
    expect(out.lines).toHaveLength(7);
  });

  test.each([
    ["", true],
    ["y", true],
    [" YES ", true],
    ["n", false],
    ["no", false],
    ["q", false],
  ])("at a terminal, %j goes on: %s", (reply, goesOn) => {
    const out = logger();
    const asked = [];
    const review = reviewBreakingChanges({
      log: out.log,
      from: "18.0.0",
      to: "18.4.0",
      ledger: LEDGER,
      isInteractive: true,
      prompt: (question) => {
        asked.push(question);
        return reply;
      },
    });

    expect(asked).toEqual(["Go on with the update? [Y/n]: "]);
    expect(review).toEqual(
      goesOn
        ? { ok: true, action: "confirmed" }
        : { ok: false, action: "stopped" },
    );
    expect(out.lines.slice(-1)[0]).toBe(
      goesOn
        ? `    Each release's notes say more: ${RELEASES_URL}`
        : "  ✗ Update stopped before anything was backed up, pulled or restarted, and the checkout is where it was. Once the breaking changes are taken care of, run npm run update again.",
    );
  });

  /*
   * npm run upgrade runs these checks first (Upgrade.js) and passes its
   * command: the question and the stop name it, not npm run update, which
   * would skip the upgrade's own steps (#13098).
   */
  test.each([
    ["", { ok: true, action: "confirmed" }],
    ["n", { ok: false, action: "stopped" }],
  ])(
    "for npm run upgrade, %j: the question and the stop name the upgrade",
    (reply, outcome) => {
      const out = logger();
      const asked = [];
      const review = reviewBreakingChanges({
        log: out.log,
        command: "npm run upgrade",
        from: "18.0.0",
        to: "18.4.0",
        ledger: LEDGER,
        isInteractive: true,
        prompt: (question) => {
          asked.push(question);
          return reply;
        },
      });

      expect(asked).toEqual(["Go on with the upgrade? [Y/n]: "]);
      expect(review).toEqual(outcome);
      expect(out.lines.slice(-1)[0]).toBe(
        outcome.ok
          ? `    Each release's notes say more: ${RELEASES_URL}`
          : "  ✗ Upgrade stopped before anything was backed up, pulled or restarted, and the checkout is where it was. Once the breaking changes are taken care of, run npm run upgrade again.",
      );
      expect(out.lines.join("\n")).not.toContain("npm run update");
    },
  );

  test("none in between: nothing is said, and nothing is asked", () => {
    const out = logger();

    expect(
      reviewBreakingChanges({
        log: out.log,
        from: "18.1.0",
        to: "18.3.0",
        ledger: LEDGER,
        isInteractive: true,
        prompt: () => {
          throw new Error("Nothing to ask");
        },
      }),
    ).toEqual({ ok: true, action: "none" });
    expect(out.lines).toEqual([]);
  });
});

/*
 * GitHub's answers to the release script: the published releases, the
 * commits between two refs and the pull requests that brought them, as
 * Tests/Ops/ReleaseNotes.test.js answers Scripts/Release/GenerateReleaseNotes.js.
 */
function fakeGitHub({ releases, commits, pullRequestsOf }) {
  const requests = [];
  let lastQuery = "";

  const respond = (status, body) => {
    return {
      ok: status >= 200 && status < 300,
      status: status,
      json: async () => {
        return body;
      },
      text: async () => {
        return JSON.stringify(body);
      },
    };
  };

  return {
    requests: requests,
    fetcher: async (url, init) => {
      requests.push(url);

      if (init && init.body) {
        lastQuery = JSON.parse(init.body).query;
      }

      if (url.endsWith("/graphql")) {
        const repository = {};

        (lastQuery.match(/oid: "[0-9a-f]+"/g) || []).forEach((oid, index) => {
          repository[`commit${index}`] = {
            associatedPullRequests: {
              nodes: pullRequestsOf(oid.slice(6, -1)),
            },
          };
        });

        return respond(200, { data: { repository: repository } });
      }

      if (url.includes("/releases?")) {
        return respond(200, releases);
      }

      // No pull request was squashed into `release`: ReleaseHistory.test.js has those.
      if (url.includes("/commits?")) {
        return respond(200, []);
      }

      if (url.includes("/compare/")) {
        const page = Number(new URL(url).searchParams.get("page"));

        return respond(200, {
          total_commits: commits.length,
          commits: commits.slice((page - 1) * 100, page * 100),
        });
      }

      throw new Error(`Nothing answers ${url}`);
    },
  };
}

const shaOf = (number) => {
  return String(number).padStart(40, "0");
};

const commitOf = (number, subject) => {
  return {
    sha: shaOf(number),
    commit: { message: `${subject}\n\nThe rest of the message.` },
    parents: [{ sha: "parent" }],
    author: { login: "simlarsen" },
  };
};

const pullRequestOf = (number, title) => {
  return {
    number: number,
    title: title,
    merged: true,
    baseRefName: "main",
    author: { __typename: "User", login: "simlarsen" },
    labels: { nodes: [] },
  };
};

const published = (tag, body) => {
  return {
    tag_name: tag,
    draft: false,
    prerelease: false,
    published_at: "2026-12-05T00:00:00Z",
    body: body || "## ✨ New and improved\n\n- **Monitors:** Something (#1)\n",
  };
};

describe("the release script", () => {
  test("takes the release, the commit it is built from, the one before it and the repository", () => {
    expect(parseArguments([])).toEqual({
      version: null,
      from: null,
      to: "main",
      repository: REPOSITORY,
    });
    expect(
      parseArguments([
        "--version",
        "18.5.0",
        "--to",
        "release-18.5.0",
        "--from",
        "18.4.0",
        "--repo",
        "someone/fork",
      ]),
    ).toEqual({
      version: "18.5.0",
      from: "18.4.0",
      to: "release-18.5.0",
      repository: "someone/fork",
    });
    expect(() => {
      return parseArguments(["--to"]);
    }).toThrow("Unknown or incomplete option: --to");
    expect(() => {
      return parseArguments(["--repo", "not a repository"]);
    }).toThrow("is not an owner/name repository");
  });

  test("reads a release's own as its notes will list them: each change with a ! in its title", () => {
    // As sortChanges hands them on: pull requests, and commits pushed straight to main.
    expect(
      breakingChangesOf(
        {
          pullRequests: [
            pullRequestOf(
              12133,
              "feat(helm)!: A stock install's pods request CPU and memory",
            ),
            pullRequestOf(12200, "fix(monitors): Not breaking"),
          ],
          directCommits: [
            commitOf(3, "fix(retention)!: Run logs are deleted after 90 days"),
          ],
        },
        REPOSITORY,
      ),
    ).toEqual([
      "Helm: A stock install's pods request CPU and memory (#12133)",
      "Retention: Run logs are deleted after 90 days (0000000)",
    ]);
    expect(
      breakingChangesOf(
        {
          pullRequests: [pullRequestOf(12200, "fix(monitors): Not breaking")],
          directCommits: [],
        },
        REPOSITORY,
      ),
    ).toEqual([]);
  });

  test("adds the release, and every published release the list lacks from its notes", () => {
    const written = withRelease({
      ledger: LEDGER,
      version: "18.6.0",
      breakingChanges: ["API: Something breaks (#12500)"],
      published: [
        published(
          "18.5.0",
          "## ⚠️ Breaking changes\n\n- **SSO:** Sign-in changes (#12400)\n",
        ),
        published("18.4.1"),
        // Not anybody's to upgrade to, or in the list already.
        Object.assign(
          published("18.5.1", "## ⚠️ Breaking changes\n\n- **X:** Y\n"),
          { draft: true },
        ),
        published("18.4.0", "## ⚠️ Breaking changes\n\n- **Z:** Again\n"),
      ],
    });

    expect(written.added).toEqual(["18.5.0", "18.6.0"]);
    expect(written.ledger.through).toBe("18.6.0");
    expect(
      written.ledger.releases.map((release) => {
        return release.version;
      }),
    ).toEqual(["18.6.0", "18.5.0", "18.4.0", "18.1.0", "17.3.0"]);
    expect(written.ledger.releases[1].breakingChanges).toEqual([
      "SSO: Sign-in changes (#12400)",
    ]);
    expect(written.ledger.releases[2]).toEqual(LEDGER.releases[0]);
  });

  test("run again, it writes the release's entry anew: a fix that took a ! away takes it off", () => {
    const again = withRelease({
      ledger: LEDGER,
      version: "18.4.0",
      breakingChanges: [],
      published: [],
    });

    expect(
      again.ledger.releases.map((release) => {
        return release.version;
      }),
    ).toEqual(["18.1.0", "17.3.0"]);
    expect(again.ledger.through).toBe("18.4.0");
  });

  test("writes the list from GitHub's answers, and says what it wrote", async () => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "breaking-"));
    const ledgerFile = path.join(directory, "breaking-changes.json");
    const out = logger();
    const github = fakeGitHub({
      releases: [published("18.4.0"), published("18.3.0")],
      commits: [
        commitOf(1, "feat(api)!: Tokens expire after 90 days (#12600)"),
        commitOf(2, "fix(monitors): Not breaking (#12601)"),
      ],
      pullRequestsOf: (sha) => {
        return sha === shaOf(1)
          ? [pullRequestOf(12600, "feat(api)!: Tokens expire after 90 days")]
          : [pullRequestOf(12601, "fix(monitors): Not breaking")];
      },
    });

    try {
      fs.writeFileSync(ledgerFile, formatLedger(LEDGER));

      const written = await run(
        { version: "18.5.0", from: null, to: "main", repository: REPOSITORY },
        {
          token: "a-token",
          fetcher: github.fetcher,
          sleep: async () => {},
          ledgerFile: ledgerFile,
          log: out.log,
        },
      );
      const read = parseLedger(fs.readFileSync(ledgerFile, "utf8"));

      expect(read).toEqual(written.ledger);
      expect(read.through).toBe("18.5.0");
      expect(read.releases[0]).toEqual({
        version: "18.5.0",
        breakingChanges: ["API: Tokens expire after 90 days (#12600)"],
      });
      expect(out.lines).toEqual([
        "18.5.0: 1 breaking change since 18.4.0.",
        "  - API: Tokens expire after 90 days (#12600)",
        `${LEDGER_PATH} now runs through 18.5.0. Commit it with the version.`,
      ]);
      expect(
        github.requests.some((url) => {
          return url.includes("/compare/18.4.0...main");
        }),
      ).toBe(true);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("refuses a version that is no release, no token, and a list that is not one", async () => {
    await expect(
      run({ version: "next", to: "main", repository: REPOSITORY }, {}),
    ).rejects.toThrow('"next" is not a release version');
    await expect(
      run({ version: "18.5.0", to: "main", repository: REPOSITORY }, {}),
    ).rejects.toThrow("Set GH_TOKEN or GITHUB_TOKEN");

    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "breaking-"));

    try {
      fs.writeFileSync(path.join(directory, "list.json"), "{}");

      await expect(
        run(
          { version: "18.5.0", to: "main", repository: REPOSITORY },
          { token: "t", ledgerFile: path.join(directory, "list.json") },
        ),
      ).rejects.toThrow("is not a list of breaking changes");
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});
