"use strict";

/**
 * A workflow that checks every pull request does not run again on every push
 * to main.
 *
 * A pull request's checks run on its merge with main, so running the same
 * workflows again on the merge commit's push tested what had just been
 * tested. And those runs never finished: main takes a merge every few
 * minutes on a working day, the organization runs at most 20 jobs at once,
 * and a push's run was cancelled by the next merge's (cancel-in-progress) or
 * by Scripts/Release/PrioritizeReleaseRuns.sh while a release was in flight.
 * None of the last 100 push runs of Compile, App Test or Common Test since
 * 2026-11-09 finished, and on 2026-11-16 the cancelled push runs took about a
 * fifth of every runner-minute the organization spent (1,304 of 6,416 between
 * 17:07 and 20:42 UTC), on runners that pull requests and the release's gate
 * were queued for.
 *
 * So a workflow that runs on every pull request (no `paths` or `paths-ignore`
 * on its pull_request trigger) runs on main nightly and when started by hand
 * (`schedule` and `workflow_dispatch`), never on `push`. A workflow that runs
 * only on pull requests touching certain paths may also run on pushes that
 * touch them, filtered the same way: those runs are rare and small.
 * test-release.yaml, which builds and publishes main's test images, does not
 * run on pull requests, so it keeps its push.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const WORKFLOWS = path.resolve(__dirname, "..", "..", ".github", "workflows");

// Every pull request runs it, and main need not: each with the reason.
const NOT_ON_MAIN = {
  // Every push to main builds the same images in test-release.yaml, from
  // the same Dockerfiles (build.yml's header says so).
  "build.yml": "test-release.yaml builds these images on every push to main",
};

const workflows = fs
  .readdirSync(WORKFLOWS)
  .filter((file) => {
    return /\.ya?ml$/.test(file);
  })
  .sort()
  .map((file) => {
    return {
      file,
      workflow:
        yaml.load(fs.readFileSync(path.join(WORKFLOWS, file), "utf8")) || {},
    };
  });

/**
 * A workflow's triggers as a map. `on:` can be an event name, a list of them,
 * or a map of event to its filters.
 * @param {object} workflow - The parsed workflow
 * @returns {object} event name -> filters (null when it has none)
 */
function triggers(workflow) {
  // js-yaml reads `on` as a string; a YAML 1.1 reader would make it `true`.
  const on = workflow.on === undefined ? workflow[true] : workflow.on;
  if (typeof on === "string") {
    return { [on]: null };
  }
  if (Array.isArray(on)) {
    return Object.fromEntries(
      on.map((event) => {
        return [event, null];
      }),
    );
  }
  return on || {};
}

function has(object, key) {
  return Object.prototype.hasOwnProperty.call(object, key);
}

function filtersPaths(filters) {
  return (
    Boolean(filters) && (has(filters, "paths") || has(filters, "paths-ignore"))
  );
}

/*
 * Whether a pull_request trigger runs while the pull request can still change:
 * one limited to `closed` checks nothing of it, as Cancel Closed PR Runs,
 * which only cancels a closed pull request's runs (#15024).
 */
function checksPullRequests(filters) {
  const types = filters && filters.types;

  return !(
    Array.isArray(types) &&
    types.length > 0 &&
    types.every((type) => {
      return type === "closed";
    })
  );
}

// The workflows every pull request runs, by file.
const everyPullRequest = workflows.filter(({ workflow }) => {
  const on = triggers(workflow);
  return (
    has(on, "pull_request") &&
    !filtersPaths(on.pull_request) &&
    checksPullRequests(on.pull_request)
  );
});

describe("workflows that check every pull request", () => {
  test("are read (the checks below are not vacuous)", () => {
    expect(
      everyPullRequest.map(({ file }) => {
        return file;
      }),
    ).toEqual(
      expect.arrayContaining([
        "compile.yml",
        "common-jobs.yaml",
        "test.app.yaml",
        "test.common.yaml",
      ]),
    );
  });

  test("do not run again on a push", () => {
    const onPush = everyPullRequest
      .filter(({ workflow }) => {
        return has(triggers(workflow), "push");
      })
      .map(({ file }) => {
        return `${file}: drop its push trigger; main runs it on its schedule and on workflow_dispatch`;
      });

    expect(onPush).toEqual([]);
  });

  test("run on main nightly and when started by hand", () => {
    const untested = everyPullRequest
      .filter(({ file }) => {
        return !has(NOT_ON_MAIN, file);
      })
      .filter(({ workflow }) => {
        const on = triggers(workflow);
        const schedules = has(on, "schedule") ? on.schedule || [] : [];
        return schedules.length === 0 || !has(on, "workflow_dispatch");
      })
      .map(({ file }) => {
        return `${file}: give it a daily schedule and workflow_dispatch, or a reason in NOT_ON_MAIN`;
      });

    expect(untested).toEqual([]);
  });

  test("leave out of main only what still runs on every pull request", () => {
    for (const file of Object.keys(NOT_ON_MAIN)) {
      expect({
        file,
        everyPullRequest: everyPullRequest.some((entry) => {
          return entry.file === file;
        }),
      }).toEqual({ file, everyPullRequest: true });
    }
  });
});

describe("workflows that check only the pull requests touching certain paths", () => {
  test("filter their pushes by paths as well", () => {
    const unfiltered = workflows
      .filter(({ workflow }) => {
        const on = triggers(workflow);
        return (
          has(on, "pull_request") &&
          filtersPaths(on.pull_request) &&
          has(on, "push")
        );
      })
      .filter(({ workflow }) => {
        return !filtersPaths(triggers(workflow).push);
      })
      .map(({ file }) => {
        return file;
      });

    expect(unfiltered).toEqual([]);
  });
});

/*
 * A run on main that a later push cancels ends with no result. The
 * Infrastructure Agent Service Test runs on every push that changes
 * rust/Cargo.lock: on 2026-12-16 the pushes of 23:42, 23:46, 23:49 and 23:51
 * UTC each cancelled the run of the push before (#14398). So a workflow that
 * runs on a push to main cancels only a pull request's run in flight, as
 * test-release.yaml has done since 2026-10-02: a run on main finishes, and a
 * push that lands meanwhile waits as the one pending run, which a later push
 * replaces.
 */
const PULL_REQUESTS_ONLY = "${{ github.event_name == 'pull_request' }}";

// Workflows whose newer run of main still cancels an older one, each with the
// reason.
const SUPERSEDED_ON_MAIN = {
  "crossplane-provider.yml":
    "the nightly run, which main is judged by, has a group of its own that no push joins",
  "docs-screens.yml":
    "a newer run of main replaces an older one (DocsScreensStaleIssue.test.js): its issue lists what is stale on main's newest commit",
  "dependency-audit.yml":
    "an audit takes two minutes, and the newest main is the one to audit: the weekly run shares main's group with the push runs",
};

function runsOnPushToMain(workflow) {
  const on = triggers(workflow);
  if (!has(on, "push")) {
    return false;
  }
  const branches = on.push && on.push.branches;
  return !branches || branches.includes("main");
}

/**
 * Whether a run on main cancels the run of main in flight. A group given as a
 * bare string never cancels: cancel-in-progress defaults to false.
 * @param {object} workflow - The parsed workflow
 * @returns {boolean} true when a newer run of main cancels an older one
 */
function cancelsRunsOnMain(workflow) {
  const concurrency = workflow.concurrency;
  if (!concurrency || typeof concurrency === "string") {
    return false;
  }
  const cancel = concurrency["cancel-in-progress"];
  return (
    cancel !== undefined && cancel !== false && cancel !== PULL_REQUESTS_ONLY
  );
}

describe("workflows that run on a push to main", () => {
  const onPushToMain = workflows.filter(({ workflow }) => {
    return runsOnPushToMain(workflow);
  });

  test("are read (the checks below are not vacuous)", () => {
    expect(
      onPushToMain.map(({ file }) => {
        return file;
      }),
    ).toEqual(
      expect.arrayContaining([
        "test-release.yaml",
        "test.infrastructure-agent-service.yaml",
        ...Object.keys(SUPERSEDED_ON_MAIN),
      ]),
    );
  });

  test("let a run on main finish: a later push waits for it instead of cancelling it", () => {
    const cancelling = onPushToMain
      .filter(({ file }) => {
        return !has(SUPERSEDED_ON_MAIN, file);
      })
      .filter(({ workflow }) => {
        return cancelsRunsOnMain(workflow);
      })
      .map(({ file }) => {
        return `${file}: set cancel-in-progress to ${PULL_REQUESTS_ONLY}, or give a reason in SUPERSEDED_ON_MAIN`;
      });

    expect(cancelling).toEqual([]);
  });

  test("still cancel a pull request's run in flight", () => {
    const keptOnPullRequests = onPushToMain
      .filter(({ workflow }) => {
        return has(triggers(workflow), "pull_request");
      })
      .filter(({ workflow }) => {
        const cancel = (workflow.concurrency || {})["cancel-in-progress"];
        return cancel !== true && cancel !== PULL_REQUESTS_ONLY;
      })
      .map(({ file }) => {
        return `${file}: a pull request's newer commit should supersede its run (cancel-in-progress: ${PULL_REQUESTS_ONLY})`;
      });

    expect(keptOnPullRequests).toEqual([]);
  });

  test("list in SUPERSEDED_ON_MAIN only workflows that run on a push to main and cancel there", () => {
    for (const file of Object.keys(SUPERSEDED_ON_MAIN)) {
      const entry = onPushToMain.find((candidate) => {
        return candidate.file === file;
      });
      expect({
        file,
        runsOnPushToMain: Boolean(entry),
        cancelsRunsOnMain: Boolean(entry) && cancelsRunsOnMain(entry.workflow),
      }).toEqual({ file, runsOnPushToMain: true, cancelsRunsOnMain: true });
    }
  });
});

describe("whether a run on main cancels the one in flight", () => {
  test("reads cancel-in-progress as written", () => {
    expect(cancelsRunsOnMain({})).toBe(false);
    expect(cancelsRunsOnMain({ concurrency: "a-group" })).toBe(false);
    expect(cancelsRunsOnMain({ concurrency: { group: "g" } })).toBe(false);
    expect(
      cancelsRunsOnMain({
        concurrency: { group: "g", "cancel-in-progress": false },
      }),
    ).toBe(false);
    expect(
      cancelsRunsOnMain({
        concurrency: { group: "g", "cancel-in-progress": PULL_REQUESTS_ONLY },
      }),
    ).toBe(false);
    expect(
      cancelsRunsOnMain({
        concurrency: { group: "g", "cancel-in-progress": true },
      }),
    ).toBe(true);
  });

  test("reads which pushes a workflow runs on", () => {
    expect(runsOnPushToMain({ on: { push: { branches: ["main"] } } })).toBe(
      true,
    );
    expect(runsOnPushToMain({ on: { push: { branches: ["release"] } } })).toBe(
      false,
    );
    expect(runsOnPushToMain({ on: { push: null } })).toBe(true);
    expect(runsOnPushToMain({ on: { pull_request: null } })).toBe(false);
  });
});

describe("the reader of a workflow's triggers", () => {
  test("reads an event name, a list of them, and a map of filters", () => {
    expect(triggers({ on: "push" })).toEqual({ push: null });
    expect(triggers({ on: ["push", "pull_request"] })).toEqual({
      push: null,
      pull_request: null,
    });
    expect(
      triggers({ on: { pull_request: { paths: ["a/**"] }, push: null } }),
    ).toEqual({ pull_request: { paths: ["a/**"] }, push: null });
    expect(filtersPaths({ paths: ["a/**"] })).toBe(true);
    expect(filtersPaths({ "paths-ignore": ["a/**"] })).toBe(true);
    expect(filtersPaths({ branches: ["main"] })).toBe(false);
    expect(filtersPaths(null)).toBe(false);
  });
});
