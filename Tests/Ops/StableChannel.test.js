"use strict";

/**
 * The stable channel (#12895): which release stable-channel.yml promotes.
 *
 * Releases ship several times a day, and a minor release may carry breaking
 * changes. An install that wants fewer, proven updates follows stable: the
 * newest release that has been out STABLE_SOAK_DAYS days with no fix release
 * of its own, never one that skips a major version, and never one of the next
 * major without that major's must-do list in its upgrade guide.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const yaml = require("js-yaml");
const {
  STABLE_BRANCH,
  STABLE_IMAGE_TAG,
  STABLE_SOAK_DAYS,
  STABLE_IMAGES,
  STABLE_LABEL_MARKER,
  GUIDE,
  releaseOf,
  parseReleases,
  hasMustDoList,
  pickStableRelease,
  labelNotes,
  currentStable,
  run,
} = require("../../Scripts/Release/StableChannel");
const { readBashArray } = require("./Utils/ReleaseWorkflow");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const WORKFLOW = path.join(
  REPO_ROOT,
  ".github",
  "workflows",
  "stable-channel.yml",
);

const NOW = new Date("2026-12-20T06:00:00Z");

// A release that came out `days` days before NOW.
const released = (version, days) => {
  return {
    version: version,
    tag: version,
    publishedAt: new Date(NOW.getTime() - days * 24 * 60 * 60 * 1000),
  };
};

// The upgrade guide with the must-do list of `major`, as a release ships it.
const guideWith = (major) => {
  return [
    "# Upgrading",
    "",
    `## Upgrading from OneUptime ${major - 1} → ${major}`,
    "",
    `### What you need to do for ${major}`,
    "",
    "1. Back up.",
  ].join("\n");
};

function scratch(files) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "stable-channel-"));

  for (const [name, text] of Object.entries(files)) {
    fs.writeFileSync(path.join(directory, name), text);
  }

  return directory;
}

function output() {
  let text = "";

  return {
    write: (chunk) => {
      text += chunk;
    },
    text: () => {
      return text;
    },
  };
}

describe("a release is proven", () => {
  test(`once it has been out ${STABLE_SOAK_DAYS} days, and not before`, () => {
    expect(STABLE_SOAK_DAYS).toBe(7);
    expect(
      pickStableRelease({
        releases: [released("18.3.0", 6.9), released("18.2.0", 7)],
        current: null,
        now: NOW,
      }).version,
    ).toBe("18.2.0");
  });

  test("never when a fix release of its major and minor came out: its fix may be, once it has been out as long", () => {
    expect(
      pickStableRelease({
        releases: [
          released("18.2.1", 8),
          released("18.2.0", 9),
          released("18.1.0", 12),
        ],
        current: "18.1.0",
        now: NOW,
      }).version,
    ).toBe("18.2.1");

    const waiting = pickStableRelease({
      releases: [
        released("18.2.1", 3),
        released("18.2.0", 9),
        released("18.1.0", 12),
      ],
      current: "18.1.0",
      now: NOW,
    });

    expect(waiting.version).toBeNull();
    expect(waiting.reason).toContain("Stable stays at 18.1.0");
  });

  test("a newer minor release is no fix release of the one before", () => {
    expect(
      pickStableRelease({
        releases: [released("18.4.0", 1), released("18.3.0", 8)],
        current: "18.2.1",
        now: NOW,
      }).version,
    ).toBe("18.3.0");
  });
});

describe("stable", () => {
  test("only moves forward", () => {
    const picked = pickStableRelease({
      releases: [released("18.2.0", 20), released("18.1.0", 30)],
      current: "18.3.0",
      now: NOW,
    });

    expect(picked.version).toBeNull();
    expect(picked.reason).toContain("Stable stays at 18.3.0");
  });

  test("crosses into the next major only with that major's must-do list, in the release itself", () => {
    const releases = [
      released("19.0.1", 10),
      released("18.4.0", 15),
      released("18.3.0", 20),
    ];
    const asked = [];

    const without = pickStableRelease({
      releases: releases,
      current: "18.3.0",
      now: NOW,
      guideAt: (release) => {
        asked.push(release.tag);
        return guideWith(18);
      },
    });

    // Meanwhile the newest proven release of its own major.
    expect(without.version).toBe("18.4.0");
    expect(without.reason).toContain("19.0.1 waits for 19's must-do list");
    expect(asked).toEqual(["19.0.1"]);

    expect(
      pickStableRelease({
        releases: releases,
        current: "18.3.0",
        now: NOW,
        guideAt: () => {
          return guideWith(19);
        },
      }).version,
    ).toBe("19.0.1");
  });

  test("never skips a major version: one two majors on waits for the one between", () => {
    const picked = pickStableRelease({
      releases: [released("20.0.0", 10), released("19.2.0", 12)],
      current: "18.4.0",
      now: NOW,
      guideAt: (release) => {
        return guideWith(Number(release.version.split(".")[0]));
      },
    });

    expect(picked.version).toBe("19.2.0");
    expect(picked.reason).toContain("20.0.0 waits until stable has crossed 19");
  });

  test("its first release is the newest proven one", () => {
    expect(
      pickStableRelease({
        releases: [released("18.3.0", 2), released("18.2.1", 9)],
        current: null,
        now: NOW,
      }),
    ).toEqual({
      version: "18.2.1",
      reason:
        "18.2.1 has been out 7 days or more with no fix release of 18.2: promoting it to stable.",
    });
  });
});

describe("the must-do list of a major", () => {
  test("is its section of the upgrade guide, with what to do for it", () => {
    expect(hasMustDoList(guideWith(19), 19)).toBe(true);
    expect(hasMustDoList(guideWith(18), 19)).toBe(false);
    expect(
      hasMustDoList(
        "## Upgrading from OneUptime 18 → 19\n\nSoon.\n\n## Upgrading from OneUptime 17 → 18\n\n### What you need to do for 18\n",
        19,
      ),
    ).toBe(false);
    expect(hasMustDoList(null, 19)).toBe(false);
  });

  test("is there for every major the guide has today", () => {
    const guide = fs.readFileSync(path.join(REPO_ROOT, GUIDE), "utf8");

    for (const major of [14, 15, 16, 17, 18]) {
      expect({ major, listed: hasMustDoList(guide, major) }).toEqual({
        major,
        listed: true,
      });
    }
  });
});

describe("the releases GitHub lists", () => {
  test("leave out drafts, pre-releases, tags that are no release and releases with no day", () => {
    expect(
      releaseOf({
        tag_name: "18.2.1",
        published_at: "2026-12-02T10:00:00Z",
      }),
    ).toEqual({
      version: "18.2.1",
      tag: "18.2.1",
      publishedAt: new Date("2026-12-02T10:00:00Z"),
    });

    for (const json of [
      { tag_name: "18.2.1", published_at: "2026-12-02T10:00:00Z", draft: true },
      {
        tag_name: "18.2.1",
        published_at: "2026-12-02T10:00:00Z",
        prerelease: true,
      },
      { tag_name: "build-number-10102", published_at: "2026-12-03T10:00:00Z" },
      { tag_name: "18.3.0-rc.1", published_at: "2026-12-03T10:00:00Z" },
      { tag_name: "18.3.0", published_at: null },
      null,
    ]) {
      expect(releaseOf(json)).toBeNull();
    }
  });

  test("are read as gh api --paginate prints them: pages back to back, or a release a line", () => {
    const pages =
      JSON.stringify([
        { tag_name: "18.3.0", published_at: "2026-12-03T10:00:00Z" },
        { tag_name: "18.2.1", published_at: "2026-12-02T10:00:00Z" },
      ]) +
      JSON.stringify([
        {
          tag_name: "18.2.0",
          published_at: "2026-12-02T09:00:00Z",
          body: 'Notes with "[brackets]" and {braces}',
        },
      ]);
    const lines = [
      '{"tag_name":"18.3.0","draft":false,"prerelease":false,"published_at":"2026-12-03T10:00:00Z"}',
      '{"tag_name":"18.2.1","draft":true,"prerelease":false,"published_at":"2026-12-02T10:00:00Z"}',
    ].join("\n");

    expect(
      parseReleases(pages).map((release) => {
        return release.version;
      }),
    ).toEqual(["18.3.0", "18.2.1", "18.2.0"]);
    expect(
      parseReleases(lines).map((release) => {
        return release.version;
      }),
    ).toEqual(["18.3.0"]);
    expect(parseReleases("")).toEqual([]);
  });
});

describe("the label on its GitHub release", () => {
  test("goes on top, once, and the notes stay as they were under it", () => {
    const notes = "## ⚠️ Breaking changes\n\n- **Helm:** Something (#1)\n";
    const labelled = labelNotes(notes, "2026-12-20");

    expect(labelled.startsWith(`${STABLE_LABEL_MARKER}\n`)).toBe(true);
    expect(labelled).toContain(
      "> **Stable channel** since 2026-12-20: out 7 days with no fix release. Docker Compose installs with `APP_TAG=stable` run it.",
    );
    expect(labelled.endsWith(notes)).toBe(true);
    expect(labelNotes(labelled, "2026-12-21")).toBe(labelled);
  });

  test("is the one the update check looks for", () => {
    const channel = fs.readFileSync(
      path.join(
        REPO_ROOT,
        "packages/Common/Types/UpdateCheck/ReleaseChannel.ts",
      ),
      "utf8",
    );

    expect(channel).toContain(`"${STABLE_LABEL_MARKER}"`);
  });
});

describe("the script", () => {
  test("pick writes the release to promote to the step's output, and says why", () => {
    const directory = scratch({
      "releases.json": JSON.stringify([
        { tag_name: "18.3.0", published_at: "2026-12-18T10:00:00Z" },
        { tag_name: "18.2.1", published_at: "2026-12-10T10:00:00Z" },
        { tag_name: "18.2.0", published_at: "2026-12-09T10:00:00Z" },
      ]),
      output: "",
    });
    const out = output();
    const shown = [];

    try {
      expect(
        run(
          [
            "pick",
            "--releases",
            path.join(directory, "releases.json"),
            "--now",
            NOW.toISOString(),
          ],
          {
            out: out,
            err: output(),
            env: { GITHUB_OUTPUT: path.join(directory, "output") },
            show: (spec) => {
              shown.push(spec);
              return JSON.stringify({ version: "18.1.0" });
            },
          },
        ),
      ).toBe(0);
      expect(fs.readFileSync(path.join(directory, "output"), "utf8")).toBe(
        "version=18.2.1\n",
      );
      expect(out.text()).toContain("promoting it to stable, from 18.1.0");
      expect(shown).toEqual(["refs/remotes/origin/stable:package.json"]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("pick writes an empty version while stable stays where it is", () => {
    const directory = scratch({
      "releases.json": JSON.stringify([
        { tag_name: "18.3.0", published_at: "2026-12-18T10:00:00Z" },
      ]),
      output: "",
    });

    try {
      expect(
        run(
          [
            "pick",
            "--releases",
            path.join(directory, "releases.json"),
            "--current",
            "18.2.1",
            "--now",
            NOW.toISOString(),
          ],
          {
            out: output(),
            err: output(),
            env: { GITHUB_OUTPUT: path.join(directory, "output") },
            show: () => {
              return null;
            },
          },
        ),
      ).toBe(0);
      expect(fs.readFileSync(path.join(directory, "output"), "utf8")).toBe(
        "version=\n",
      );
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("reads no stable branch as no stable release yet", () => {
    expect(
      currentStable(() => {
        return null;
      }),
    ).toBeNull();
    expect(
      currentStable(() => {
        return '{"version":"18.2.1"}';
      }),
    ).toBe("18.2.1");
  });

  test("refuses what it cannot read", () => {
    const err = output();

    expect(run(["pick"], { out: output(), err: err, env: {} })).toBe(64);
    expect(run(["label", "--notes", "x"], { out: output(), err: err })).toBe(
      64,
    );
    expect(run(["promote"], { out: output(), err: err })).toBe(64);
  });
});

describe("stable-channel.yml", () => {
  const workflow = yaml.load(fs.readFileSync(WORKFLOW, "utf8"));
  const text = fs.readFileSync(WORKFLOW, "utf8");
  const promote = workflow.jobs["promote-stable-release"];

  test("runs once a day, and by hand with a dry run", () => {
    expect(workflow.on.schedule).toHaveLength(1);
    expect(workflow.on.workflow_dispatch.inputs.dry_run.type).toBe("boolean");
    expect(promote.if).toContain("inputs.dry_run");
  });

  test("moves the stable branch by a fast-forward only, before any image tag", () => {
    const runs = promote.steps
      .map((step) => {
        return step.run || "";
      })
      .join("\n");

    expect(runs).toContain(
      `git push origin "\${commit}:refs/heads/${STABLE_BRANCH}"`,
    );
    expect(text).not.toMatch(/push[^\n]*(--force|\s-f\s|\+refs)/);
    expect(runs.indexOf("refs/heads/stable")).toBeLessThan(
      runs.indexOf("imagetools create"),
    );
  });

  test(`tags ${STABLE_IMAGES.join(", ")} ${STABLE_IMAGE_TAG} and enterprise-${STABLE_IMAGE_TAG}, and never touches release`, () => {
    expect(promote.env.STABLE_IMAGES.split(/\s+/)).toEqual(STABLE_IMAGES);
    expect(text).toContain('"oneuptime/${image}:stable"');
    expect(text).toContain('"ghcr.io/oneuptime/${image}:enterprise-stable"');
    expect(text).not.toMatch(/:release"|:enterprise-release"/);
  });

  test("labels the GitHub release last, with this script", () => {
    const last = promote.steps[promote.steps.length - 1];

    expect(last.run).toContain("node Scripts/Release/StableChannel.js label");
    expect(last.run).toContain("gh release edit");
  });

  /*
   * A release is in flight most days, and PrioritizeReleaseRuns.sh cancels
   * every other run while one is: cancelled each of those days, the stable
   * channel would stay where it is.
   */
  test("PrioritizeReleaseRuns.sh never cancels its scheduled runs", () => {
    expect(
      readBashArray(
        fs.readFileSync(
          path.join(
            REPO_ROOT,
            "Scripts",
            "Release",
            "PrioritizeReleaseRuns.sh",
          ),
          "utf8",
        ),
        "KEPT_SCHEDULED_SCANS",
      ),
    ).toContain(workflow.name);
  });
});
