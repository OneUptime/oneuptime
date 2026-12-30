"use strict";

/**
 * The stable channel (#12895): which release stable-channel.yml promotes.
 *
 * Releases ship several times a day, and a minor release may carry breaking
 * changes. An install that wants fewer, proven updates follows stable: the
 * newest release that has been out STABLE_SOAK_DAYS days with no fix release
 * of its own, never one that skips a major version, and never one of the next
 * major without that major's must-do list in its upgrade guide.
 *
 * Its `stable` and `enterprise-stable` image tags must exist for every image
 * an install runs by APP_TAG, or a stable-channel install cannot pull it: the
 * SIP Voice Gateway, which no release before 18.5.0 published, had none
 * (#13488).
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const {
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
} = require("../../Scripts/Release/StableChannel");
const {
  callsFor,
  commandsMentioning,
  mergedTags,
  readBashArray,
} = require("./Utils/ReleaseWorkflow");
const {
  withoutRegistryPrefix,
} = require("../../Scripts/Install/ImageRegistry");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const WORKFLOW = path.join(
  REPO_ROOT,
  ".github",
  "workflows",
  "stable-channel.yml",
);
const RELEASE_WORKFLOW = path.join(
  REPO_ROOT,
  ".github",
  "workflows",
  "release.yml",
);
const MOVE_TAGS_STEP =
  "Move each image's stable and enterprise-stable tags to the release";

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

/*
 * Every OneUptime image the compose files at the repository root run by
 * APP_TAG, by name ("app" for oneuptime/app:${APP_TAG}): docker-compose.yml,
 * its overlays and compose.quickstart.yml, a service behind a profile too.
 */
function imagesRunByAppTag() {
  const names = new Set();

  for (const file of fs.readdirSync(REPO_ROOT)) {
    if (!/^(?:docker-)?compose\b[\w.-]*\.ya?ml$/.test(file)) {
      continue;
    }

    const compose =
      yaml.load(fs.readFileSync(path.join(REPO_ROOT, file), "utf8")) || {};

    for (const service of Object.values(compose.services || {})) {
      const match = /^oneuptime\/([a-z0-9-]+):\$\{APP_TAG(?::?-[^}]*)?\}$/.exec(
        withoutRegistryPrefix((service || {}).image),
      );

      if (match) {
        names.add(match[1]);
      }
    }
  }

  return [...names].sort();
}

// The tag each `docker buildx imagetools create` of a job copies, as written.
function createSources(job) {
  return commandsMentioning(job, "imagetools create").flatMap((line) => {
    return [
      ...line.matchAll(/imagetools create(?: --tag "[^"]+")+ "([^"]+)"/g),
    ].map((match) => {
      return match[1];
    });
  });
}

/*
 * docker buildx imagetools against a stand-in registry: $REGISTRY holds a
 * line "<reference> <image>" a tag. `inspect` answers as buildx does: the
 * image's name, or "ERROR: <reference>: not found". When $LOOKUP_FAILS_WITH
 * is set, the first $LOOKUP_FAILURES lookups (every one, unset) fail with it
 * instead. `create` points each --tag at the image its source tag names, or
 * fails as `inspect` does. Every call goes to $DOCKER_LOG.
 */
const STAND_IN_DOCKER = `#!/usr/bin/env bash
set -uo pipefail
printf '%s\\n' "$*" >>"$DOCKER_LOG"
image_of() {
  awk -v ref="$1" '$1 == ref { print $2; found = 1 } END { exit !found }' "$REGISTRY"
}
[ "\${1:-} \${2:-}" = "buildx imagetools" ] || { echo "the stand-in docker does not do: $*" >&2; exit 64; }
case "\${3:-}" in
  inspect)
    lookups=$(( $(cat "$DOCKER_LOG.lookups" 2>/dev/null || echo 0) + 1 ))
    echo "$lookups" >"$DOCKER_LOG.lookups"
    if [ -n "\${LOOKUP_FAILS_WITH:-}" ] && [ "$lookups" -le "\${LOOKUP_FAILURES:-1000}" ]; then
      echo "$LOOKUP_FAILS_WITH" >&2
      exit 1
    fi
    image_of "$4" >/dev/null || { echo "ERROR: $4: not found" >&2; exit 1; }
    echo "Name: $4"
    ;;
  create)
    shift 3
    tags=()
    while [ "\${1:-}" = --tag ]; do
      tags+=("$2")
      shift 2
    done
    image="$(image_of "\${1:-}")" || { echo "ERROR: \${1:-}: not found" >&2; exit 1; }
    for tag in "\${tags[@]}"; do
      awk -v ref="$tag" '$1 != ref' "$REGISTRY" >"$REGISTRY.next"
      printf '%s %s\\n' "$tag" "$image" >>"$REGISTRY.next"
      mv "$REGISTRY.next" "$REGISTRY"
    done
    ;;
  *)
    exit 64
    ;;
esac
`;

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

    for (const major of [14, 15, 16, 17, 18, 19]) {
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

  test(`tags ${STABLE_IMAGES.join(", ")} ${STABLE_IMAGE_TAG} and enterprise-${STABLE_IMAGE_TAG}, ${STABLE_IMAGES_IF_PUBLISHED.join(", ")} too once the release has published it, and never touches release`, () => {
    expect(promote.env.STABLE_IMAGES.split(/\s+/)).toEqual(STABLE_IMAGES);
    expect(promote.env.STABLE_IMAGES_IF_PUBLISHED.split(/\s+/)).toEqual(
      STABLE_IMAGES_IF_PUBLISHED,
    );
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

/*
 * The push of the stable branch (#13496). GitHub refuses it from the job's
 * own token once a release changed a workflow file, and accepts it from a
 * deploy key. The step runs here for real, with git, against two repositories
 * on disk: `origin`, which the job's token pushes to, and the one the step's
 * SSH address of the same repository leads to.
 */
describe("stable-channel.yml: the push of the stable branch (#13496)", () => {
  const workflow = yaml.load(fs.readFileSync(WORKFLOW, "utf8"));
  const step = workflow.jobs["promote-stable-release"].steps.find((entry) => {
    return entry.name === "Move the stable branch to the release";
  });
  const SECRET = "STABLE_BRANCH_DEPLOY_KEY";
  const REFUSAL =
    "refusing to allow a GitHub App to create or update workflow `.github/workflows/codeql.yml` without `workflows` permission";

  let workDir = "";
  let runs = 0;

  beforeAll(() => {
    workDir = fs.mkdtempSync(path.join(os.tmpdir(), "stable-channel-push-"));
  });

  afterAll(() => {
    if (workDir) {
      fs.rmSync(workDir, { recursive: true, force: true });
    }
  });

  /*
   * Runs the step as Actions does (`bash -e`, the script in a file of its
   * own) in a checkout whose tags are 1.0.0 and, one commit on, 1.1.0.
   * `stableAt` is the tag stable is at on both repositories, `refuses` makes
   * origin refuse every push as GitHub refuses the job's token.
   */
  function runStep({ key, version = "1.1.0", stableAt = "1.0.0", refuses }) {
    runs += 1;
    const dir = path.join(workDir, `run-${runs}`);
    const checkout = path.join(dir, "checkout");
    const temporary = path.join(dir, "tmp");
    const gitConfig = path.join(dir, "gitconfig");
    const script = path.join(dir, "step.sh");
    const overToken = path.join(dir, "token.git");
    const overSsh = path.join(dir, "ssh.git");

    fs.mkdirSync(temporary, { recursive: true });
    fs.writeFileSync(
      gitConfig,
      [
        "[user]",
        "  name = Test",
        "  email = test@example.com",
        "[commit]",
        "  gpgsign = false",
        "[init]",
        "  defaultBranch = main",
        `[url "${overSsh}"]`,
        "  insteadOf = git@github.com:OneUptime/oneuptime.git",
        "",
      ].join("\n"),
    );

    const env = {
      ...process.env,
      GIT_CONFIG_GLOBAL: gitConfig,
      GIT_CONFIG_NOSYSTEM: "1",
    };
    const git = (cwd, ...args) => {
      const result = spawnSync("git", args, { cwd, env, encoding: "utf8" });

      if (result.status !== 0) {
        throw new Error(`git ${args.join(" ")}: ${result.stderr}`);
      }
      return result.stdout.trim();
    };

    git(dir, "init", "--quiet", checkout);
    for (const tag of ["1.0.0", "1.1.0"]) {
      git(checkout, "commit", "--quiet", "--allow-empty", "-m", tag);
      git(checkout, "tag", tag);
    }
    for (const remote of [overToken, overSsh]) {
      git(dir, "init", "--quiet", "--bare", remote);
      git(checkout, "push", "--quiet", remote, `${stableAt}:refs/heads/stable`);
    }
    git(checkout, "remote", "add", "origin", overToken);
    if (refuses) {
      fs.writeFileSync(
        path.join(overToken, "hooks", "pre-receive"),
        `#!/bin/sh\ncat <<'EOT' >&2\n${REFUSAL}\nEOT\nexit 1\n`,
        { mode: 0o755 },
      );
    }

    fs.mkdirSync(path.join(checkout, "Scripts", "PackageManagers"), {
      recursive: true,
    });
    fs.copyFileSync(
      path.join(REPO_ROOT, "Scripts", "PackageManagers", "GitHubDeployKey.sh"),
      path.join(checkout, "Scripts", "PackageManagers", "GitHubDeployKey.sh"),
    );
    fs.writeFileSync(script, step.run);

    const result = spawnSync("bash", ["-e", script], {
      cwd: checkout,
      encoding: "utf8",
      timeout: 60000,
      env: {
        ...env,
        TMPDIR: temporary,
        VERSION: version,
        GITHUB_REPOSITORY: "OneUptime/oneuptime",
        [SECRET]: key || "",
      },
    });
    const tagOfStable = (remote) => {
      return git(
        checkout,
        "tag",
        "--points-at",
        git(remote, "rev-parse", "refs/heads/stable"),
      );
    };

    return {
      status: result.status,
      output: `${result.stdout}${result.stderr}`,
      overToken: tagOfStable(overToken),
      overSsh: tagOfStable(overSsh),
      leftBehind: fs.readdirSync(temporary),
    };
  }

  test("reads the deploy key from the secret RELEASING.md says how to set", () => {
    expect(step.env[SECRET]).toBe(`\${{ secrets.${SECRET} }}`);
    expect(
      fs.readFileSync(path.join(REPO_ROOT, "RELEASING.md"), "utf8"),
    ).toContain(`gh secret set ${SECRET}`);
  });

  test("goes over the deploy key when there is one, so a release that changed a workflow file is promoted too", () => {
    const run = runStep({ key: "a private key", refuses: true });

    expect(run.output).toContain("Moved stable to 1.1.0");
    expect(run.status).toBe(0);
    expect(run.overSsh).toBe("1.1.0");
    expect(run.overToken).toBe("1.0.0");
  });

  test("leaves no copy of the key behind, pushed or refused", () => {
    expect(runStep({ key: "a private key" }).leftBehind).toEqual([]);
    expect(
      runStep({ key: "a private key", version: "1.0.0", stableAt: "1.1.0" })
        .leftBehind,
    ).toEqual([]);
  });

  test("goes with the job's own token when there is no key", () => {
    const run = runStep({});

    expect(run.status).toBe(0);
    expect(run.overToken).toBe("1.1.0");
    expect(run.overSsh).toBe("1.0.0");
  });

  test("refused without a key, fails and names the secret to set", () => {
    const run = runStep({ refuses: true });

    expect(run.status).not.toBe(0);
    expect(run.output).toContain(REFUSAL);
    expect(run.output).toContain(`set the ${SECRET} secret`);
    expect(run.output).not.toContain("Moved stable");
    expect(run.overToken).toBe("1.0.0");
  });

  test("never moves stable back, with the key or without it", () => {
    for (const key of ["a private key", ""]) {
      const run = runStep({ key, version: "1.0.0", stableAt: "1.1.0" });

      expect(run.status).not.toBe(0);
      expect(run.output).toMatch(/rejected|non-fast-forward/);
      expect([run.overToken, run.overSsh]).toEqual(["1.1.0", "1.1.0"]);
    }
  });
});

/*
 * The images whose stable tags move (#13488). STABLE_IMAGES move with every
 * promotion. An image of STABLE_IMAGES_IF_PUBLISHED, one a release older than
 * the image never published, moves by the same two calls once GHCR has the
 * release's tag of it, and is skipped only when GHCR answers that tag is not
 * found: a lookup that fails any other way fails the run, as a failed move
 * does. The step runs here for real, with a stand-in docker over a stand-in
 * GHCR, and retry.sh's waits at zero.
 */
describe("stable-channel.yml: every image an install runs by APP_TAG gets stable tags (#13488)", () => {
  const workflow = yaml.load(fs.readFileSync(WORKFLOW, "utf8"));
  const promote = workflow.jobs["promote-stable-release"];
  const releaseJobs = yaml.load(fs.readFileSync(RELEASE_WORKFLOW, "utf8")).jobs;
  const step = promote.steps.find((candidate) => {
    return candidate.name === MOVE_TAGS_STEP;
  });
  const listed = (name) => {
    return String(promote.env[name] || "")
      .split(/\s+/)
      .filter((image) => {
        return image.length > 0;
      });
  };
  const always = listed("STABLE_IMAGES");
  const ifPublished = listed("STABLE_IMAGES_IF_PUBLISHED");
  const GATEWAY = "sip-voice-gateway";
  const BROWSER_RUNNER = "browser-runner";
  const VERSION = "9.9.9";

  test("STABLE_IMAGES and STABLE_IMAGES_IF_PUBLISHED name every image the compose files run by APP_TAG, each once", () => {
    const run = imagesRunByAppTag();

    expect(run).toEqual(
      expect.arrayContaining(["app", GATEWAY, BROWSER_RUNNER]),
    );
    expect([...always, ...ifPublished].sort()).toEqual(run);
    expect(
      always.filter((image) => {
        return ifPublished.includes(image);
      }),
    ).toEqual([]);
    // The SIP Voice Gateway's first release is 18.5.0 (#13432); browser-runner
    // is the probe's synthetic-monitor sidecar added later.
    expect(ifPublished).toEqual([GATEWAY, BROWSER_RUNNER]);
  });

  test("each moves from the <version> and enterprise-<version> tags its release's merge publishes", () => {
    expect(createSources(promote)).toEqual([
      "ghcr.io/oneuptime/${image}:${VERSION}",
      "ghcr.io/oneuptime/${image}:enterprise-${VERSION}",
    ]);

    for (const image of [...always, ...ifPublished]) {
      const merges = callsFor(
        releaseJobs,
        "merge_docker_manifests.sh",
        image,
      ).map((call) => {
        return mergedTags(call.command);
      });

      expect({ image, merges }).toEqual({
        image,
        merges: [["${SANITIZED_VERSION}", "enterprise-${SANITIZED_VERSION}"]],
      });
    }
  });

  test("RELEASING.md names every image whose stable tags the run moves", () => {
    const releasing = fs.readFileSync(
      path.join(REPO_ROOT, "RELEASING.md"),
      "utf8",
    );
    const start = releasing.indexOf("## The stable channel");
    // Its words, as one line: Markdown wraps them anywhere.
    const section = releasing
      .slice(start, releasing.indexOf("\n## ", start))
      .replace(/\s+/g, " ");

    const ifPublishedWords =
      ifPublished.length === 1
        ? `of the ${ifPublished[0]} image when the release published it`
        : `of the ${ifPublished.slice(0, -1).join(", ")} and ${ifPublished[ifPublished.length - 1]} images when the release published them`;

    expect(start).toBeGreaterThan(-1);
    expect(section).toContain(
      `tags of the ${always.slice(0, -1).join(", ")} and ${always[always.length - 1]} images, and ${ifPublishedWords}`,
    );
    expect(section).toContain("`STABLE_IMAGES_IF_PUBLISHED`");
  });

  test("its step runs in the shell Actions gives a step that names none, as the runs below do", () => {
    expect(step).toBeDefined();
    expect(step.shell).toBeUndefined();
    expect(((promote.defaults || {}).run || {}).shell).toBeUndefined();
    expect(((workflow.defaults || {}).run || {}).shell).toBeUndefined();
  });

  describe("run against a stand-in GHCR", () => {
    let workDir = "";
    let runs = 0;

    beforeAll(() => {
      workDir = fs.mkdtempSync(path.join(os.tmpdir(), "stable-channel-tags-"));
      fs.mkdirSync(path.join(workDir, "bin"));
      fs.writeFileSync(path.join(workDir, "bin", "docker"), STAND_IN_DOCKER, {
        mode: 0o755,
      });
    });

    afterAll(() => {
      if (workDir) {
        fs.rmSync(workDir, { recursive: true, force: true });
      }
    });

    // The tags a release of `images` publishes on GHCR, as its merges push them.
    const releaseOfImages = (images) => {
      return images.flatMap((image) => {
        return [`${image}:${VERSION}`, `${image}:enterprise-${VERSION}`];
      });
    };

    /*
     * Runs the step as Actions does (`bash -e`, the script in a file of its
     * own), with the job's env and VERSION 9.9.9, against a GHCR holding
     * `published`. Returns its exit status and output, the docker calls, the
     * lookups among them, and the tags the registry holds after it.
     */
    function runStep({
      published = releaseOfImages([...always, ...ifPublished]),
      lookupFailsWith = "",
      lookupFailures = "",
    } = {}) {
      runs += 1;
      const log = path.join(workDir, `calls-${runs}`);
      const registry = path.join(workDir, `registry-${runs}`);
      const script = path.join(workDir, `step-${runs}.sh`);

      fs.writeFileSync(log, "");
      fs.writeFileSync(
        registry,
        published
          .map((tag) => {
            return `ghcr.io/oneuptime/${tag} ${tag}\n`;
          })
          .join(""),
      );
      fs.writeFileSync(script, step.run);

      const result = spawnSync("bash", ["-e", script], {
        cwd: REPO_ROOT,
        encoding: "utf8",
        timeout: 60000,
        env: {
          ...process.env,
          ...promote.env,
          PATH: `${path.join(workDir, "bin")}${path.delimiter}${process.env.PATH}`,
          VERSION: VERSION,
          RETRY_WITH_BACKOFF_DELAYS: "0 0 0",
          RETRY_REGISTRY_READ_DELAYS: "0 0 0",
          DOCKER_LOG: log,
          REGISTRY: registry,
          LOOKUP_FAILS_WITH: lookupFailsWith,
          LOOKUP_FAILURES: String(lookupFailures),
        },
      });
      const lines = (file) => {
        return fs
          .readFileSync(file, "utf8")
          .split("\n")
          .filter((line) => {
            return line.length > 0;
          });
      };
      const calls = lines(log);

      return {
        status: result.status,
        output: `${result.stdout}${result.stderr}`,
        calls: calls,
        lookups: calls.filter((call) => {
          return call.startsWith("buildx imagetools inspect ");
        }),
        moves: calls.filter((call) => {
          return call.startsWith("buildx imagetools create ");
        }),
        tags: Object.fromEntries(
          lines(registry).map((line) => {
            return line.split(" ");
          }),
        ),
      };
    }

    // The two calls that move an image's tags.
    const moves = (image) => {
      return [
        `buildx imagetools create --tag oneuptime/${image}:stable --tag ghcr.io/oneuptime/${image}:stable ghcr.io/oneuptime/${image}:${VERSION}`,
        `buildx imagetools create --tag oneuptime/${image}:enterprise-stable --tag ghcr.io/oneuptime/${image}:enterprise-stable ghcr.io/oneuptime/${image}:enterprise-${VERSION}`,
      ];
    };

    // The stable tags the registry holds for an image, and what each names.
    const stableTagsOf = (run, image) => {
      return Object.fromEntries(
        Object.entries(run.tags).filter(([tag]) => {
          return (
            /:(?:enterprise-)?stable$/.test(tag) && tag.includes(`/${image}:`)
          );
        }),
      );
    };

    const lookupOf = (image) => {
      return `buildx imagetools inspect ghcr.io/oneuptime/${image}:${VERSION}`;
    };
    const allLookups = ifPublished.map(lookupOf);
    const notMoved = `::error title=Stable tags not moved::${GATEWAY}`;

    test("moves the optional images' stable and enterprise-stable tags with the other images', by the same calls, once the release has published them", () => {
      const run = runStep();

      expect(run.status).toBe(0);
      expect(run.lookups).toEqual(allLookups);
      expect(run.moves).toEqual([...always, ...ifPublished].flatMap(moves));
      for (const image of ifPublished) {
        expect(stableTagsOf(run, image)).toEqual({
          [`oneuptime/${image}:stable`]: `${image}:${VERSION}`,
          [`ghcr.io/oneuptime/${image}:stable`]: `${image}:${VERSION}`,
          [`oneuptime/${image}:enterprise-stable`]: `${image}:enterprise-${VERSION}`,
          [`ghcr.io/oneuptime/${image}:enterprise-stable`]: `${image}:enterprise-${VERSION}`,
        });
        expect(run.output).toContain(
          `Moved ${image}'s stable and enterprise-stable tags to ${VERSION}`,
        );
      }
      expect(run.output).not.toContain("::notice");
    });

    test("skips optional images, saying so, and moves the others when GHCR has no tag of them at the release: a release older than the images", () => {
      const run = runStep({ published: releaseOfImages(always) });

      expect(run.status).toBe(0);
      expect(run.lookups).toEqual(allLookups);
      expect(run.moves).toEqual(always.flatMap(moves));
      for (const image of ifPublished) {
        expect(stableTagsOf(run, image)).toEqual({});
        expect(run.output).toContain(
          `::notice title=${image} skipped::${VERSION} published no ${image} image (GHCR: ghcr.io/oneuptime/${image}:${VERSION}: not found). The release is older than the image, so ${image}'s stable and enterprise-stable tags did not move.`,
        );
      }
      expect(run.output).not.toContain("::error");
    });

    /*
     * Only GHCR's "not found" of the release's tag skips it. A token that
     * may not read it, a token service's own 404, or a registry that stays
     * down is no answer to whether the release published it.
     */
    test.each([
      [
        "a lookup GHCR refuses",
        `ERROR: unexpected status from HEAD request to https://ghcr.io/v2/oneuptime/${GATEWAY}/manifests/${VERSION}: 403 Forbidden`,
        1,
      ],
      [
        "a 404 that is not the release's tag",
        `ERROR: failed to authorize: failed to fetch oauth token: unexpected status from GET request to https://ghcr.io/token?scope=repository%3Aoneuptime%2F${GATEWAY}%3Apull&service=ghcr.io: 404 Not Found`,
        1,
      ],
      [
        "GHCR still unavailable after every retry",
        `ERROR: unexpected status from HEAD request to https://ghcr.io/v2/oneuptime/${GATEWAY}/manifests/${VERSION}: 503 Service Unavailable`,
        4,
      ],
    ])(
      "fails the run, once every other image has moved, on %s",
      (_name, answer, attempts) => {
        for (const published of [
          releaseOfImages([...always, ...ifPublished]),
          releaseOfImages(always),
        ]) {
          const run = runStep({ published, lookupFailsWith: answer });

          expect(run.status).not.toBe(0);
          expect(run.lookups).toEqual(
            ifPublished.flatMap((image) => {
              return Array(attempts).fill(lookupOf(image));
            }),
          );
          expect(run.moves).toEqual(always.flatMap(moves));
          for (const image of ifPublished) {
            expect(stableTagsOf(run, image)).toEqual({});
            expect(run.output).toContain(
              `::error title=${image} lookup failed::Could not tell whether ${VERSION} published ${image}`,
            );
          }
          expect(run.output).toContain(answer);
          expect(run.output).toContain(
            `::error title=Stable tags not moved::${ifPublished.join(" ")}`,
          );
          expect(run.output).not.toContain("::notice");
        }
      },
    );

    test("asks again after an error a later attempt can clear, then moves or skips the optional images by GHCR's answer", () => {
      const busy = `ERROR: unexpected status from HEAD request to https://ghcr.io/v2/oneuptime/${GATEWAY}/manifests/${VERSION}: 429 Too Many Requests`;
      const published = runStep({ lookupFailsWith: busy, lookupFailures: 1 });
      const older = runStep({
        published: releaseOfImages(always),
        lookupFailsWith: busy,
        lookupFailures: 1,
      });

      expect(published.status).toBe(0);
      expect(published.lookups).toEqual([
        lookupOf(GATEWAY),
        lookupOf(GATEWAY),
        ...ifPublished.slice(1).map(lookupOf),
      ]);
      expect(published.moves).toEqual(
        [...always, ...ifPublished].flatMap(moves),
      );
      expect(older.status).toBe(0);
      expect(older.lookups).toEqual([
        lookupOf(GATEWAY),
        lookupOf(GATEWAY),
        ...ifPublished.slice(1).map(lookupOf),
      ]);
      expect(older.moves).toEqual(always.flatMap(moves));
      for (const image of ifPublished) {
        expect(older.output).toContain(`::notice title=${image} skipped::`);
      }
    });

    test("fails the run when the release published the gateway's <version> tag but not its enterprise-<version> tag, as it does for any image", () => {
      const run = runStep({
        published: [
          ...releaseOfImages([...always, BROWSER_RUNNER]),
          `${GATEWAY}:${VERSION}`,
        ],
      });

      expect(run.status).not.toBe(0);
      expect(run.output).toContain(notMoved);
      expect(run.output).not.toContain("::notice");
      expect(stableTagsOf(run, GATEWAY)).toEqual({
        [`oneuptime/${GATEWAY}:stable`]: `${GATEWAY}:${VERSION}`,
        [`ghcr.io/oneuptime/${GATEWAY}:stable`]: `${GATEWAY}:${VERSION}`,
      });
    });
  });
});
