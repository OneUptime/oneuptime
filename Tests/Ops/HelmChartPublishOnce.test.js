/*
 * release.yml's helm-chart-deploy never packages a chart version that
 * OneUptime/helm-chart has already (#11506).
 *
 * `helm package --sign` stamps every file of a chart's archive with the time
 * it runs and makes a new .prov, so packaging a version again gives other
 * bytes under the same version, and `helm repo index` another digest for it.
 * Flux, Argo CD and every cache that keeps a chart by its version would see
 * the same version as two. A run got there by re-running a job before this
 * one after the publish (GitHub re-runs every job after it, and read-version,
 * which refuses a published version, is not run again), or as a new run of a
 * version whose GitHub release was not out yet.
 *
 * This runs the job's own step, as release.yml has it, against a stand-in
 * OneUptime/helm-chart (a bare repository its `git clone` is pointed at) and
 * stand-ins for helm, gpg and ssh-agent. The stand-in helm writes other bytes
 * on every `package`, as helm does; git is the real one.
 */

"use strict";

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const { evaluateExpressions } = require("./Utils/WorkflowExpression");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const RELEASE = yaml.load(
  fs.readFileSync(
    path.join(REPO_ROOT, ".github", "workflows", "release.yml"),
    "utf8",
  ),
);
const JOB = RELEASE.jobs["helm-chart-deploy"];
const STEP = JOB.steps.find((step) => {
  return String(step.name || "").trim() === "Build and Package Helm chart";
});
const VERSION = "18.1.0";
const CHARTS = ["oneuptime", "kubernetes-agent"];
const HELM_CHART_URL = "git@github.com:OneUptime/helm-chart.git";

const scratchDirs = [];
afterAll(() => {
  for (const dir of scratchDirs) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

function sha256(file) {
  return crypto
    .createHash("sha256")
    .update(fs.readFileSync(file))
    .digest("hex");
}

// The expressions the step and its job read, as a release run of VERSION has them.
const CONTEXT = {
  secrets: {
    GPG_PRIVATE_KEY: "-----BEGIN PGP PRIVATE KEY BLOCK----- stand-in",
    HELM_CHART_GITHUB_REPO_DEPLOY_KEY:
      "-----BEGIN OPENSSH PRIVATE KEY----- stand-in",
  },
  needs: { "read-version": { outputs: { major_minor: VERSION } } },
  env: { CI_COMMIT_AUTHOR: JOB.env.CI_COMMIT_AUTHOR },
};

const EARLIER_CREATED = "2026-11-01T00:00:00Z";

function findRealHelm() {
  const probe = spawnSync("which", ["helm"], { encoding: "utf8" });
  return probe.status === 0 ? probe.stdout.trim() : null;
}

const REAL_HELM = findRealHelm();

/*
 * Stand-ins: helm lints and renders nothing, packages a chart as other bytes
 * every time (with the chart's chartDefaultsVersion in them, so the stamp
 * can be read back), and indexes archives in the target directory by SHA-256
 * and a fresh `created` stamp, modelling Helm's `--merge` semantics: new
 * archives in the directory win (rewriting `created`), while entries from the
 * merged index whose archive is NOT in the directory stay byte for byte as
 * they were (#11714). gpg and ssh-agent take the keys and do nothing.
 */
const STAND_INS = {
  helm: `#!/usr/bin/env bash
set -euo pipefail
echo "helm $*" >> "$STAND_IN_LOG"
case "$1" in
  lint|template) exit 0 ;;
  package)
    shift
    chart="" version=""
    while [ $# -gt 0 ]; do
      case "$1" in
        --sign) shift ;;
        --key|--keyring|--app-version) shift 2 ;;
        --version) version="$2"; shift 2 ;;
        *) chart="$1"; shift ;;
      esac
    done
    stamp="$(date +%s%N)-$$-$RANDOM"
    defaults="$(grep '^chartDefaultsVersion:' "$chart/values.yaml" || true)"
    printf 'the %s chart %s, packaged at %s\\n%s\\n' "$chart" "$version" "$stamp" "$defaults" > "$chart-$version.tgz"
    printf 'the signature of %s-%s.tgz, made at %s\\n' "$chart" "$version" "$stamp" > "$chart-$version.tgz.prov"
    ;;
  repo)
    [ "$2" = index ]
    shift 2
    target="" merge_file=""
    while [ $# -gt 0 ]; do
      case "$1" in
        --merge) merge_file="$2"; shift 2 ;;
        *) target="$1"; shift ;;
      esac
    done
    stamp="created=$(date -u +%Y-%m-%dT%H:%M:%S.%NZ)-$$-$RANDOM"
    tmp_out="$(mktemp)"
    {
      echo "apiVersion: v1"
      declare -A indexed=()
      shopt -s nullglob
      for archive in "$target"/*.tgz; do
        name="$(basename "$archive")"
        indexed["$name"]=1
        echo "$name $(sha256sum "$archive" | cut -d' ' -f1) $stamp"
      done
      if [ -n "$merge_file" ] && [ -f "$merge_file" ]; then
        while IFS= read -r line; do
          if [ "$line" = "apiVersion: v1" ] || [ -z "$line" ]; then
            continue
          fi
          entry_name="\${line%% *}"
          if [ -z "\${indexed[$entry_name]:-}" ]; then
            echo "$line"
          fi
        done < "$merge_file"
      fi
    } > "$tmp_out"
    mv "$tmp_out" "$target/index.yaml"
    ;;
  *) echo "the stand-in helm does not do $1" >&2; exit 64 ;;
esac
`,
  gpg: `#!/usr/bin/env bash
echo "gpg $*" >> "$STAND_IN_LOG"
mkdir -p "$HOME/.gnupg"
if [ "$1" = --export-secret-keys ]; then echo "the secret keys"; fi
`,
  "ssh-agent": `#!/usr/bin/env bash
echo 'SSH_AUTH_SOCK=/nonexistent/agent.sock; export SSH_AUTH_SOCK; SSH_AGENT_PID=1; export SSH_AGENT_PID; echo Agent pid 1;'
`,
  "ssh-add": `#!/usr/bin/env bash
cat > /dev/null
`,
};

function makeWorld(options = {}) {
  const { useRealHelm = false } = options;
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "helm-chart-deploy-"));
  scratchDirs.push(root);
  const home = path.join(root, "home");
  const bin = path.join(root, "bin");
  fs.mkdirSync(home);
  fs.mkdirSync(bin);
  for (const [name, text] of Object.entries(STAND_INS)) {
    fs.writeFileSync(path.join(bin, name), text, { mode: 0o755 });
  }
  if (useRealHelm) {
    // Delegate lint, template, package (unsigned, since there is no GPG key
    // in the test), and repo index to the real helm binary on PATH.
    fs.writeFileSync(
      path.join(bin, "helm"),
      `#!/usr/bin/env bash
set -euo pipefail
echo "helm $*" >> "$STAND_IN_LOG"
if [ "$1" = package ]; then
  shift
  args=()
  chart="" version=""
  while [ $# -gt 0 ]; do
    case "$1" in
      --sign) shift ;;
      --key|--keyring) shift 2 ;;
      --version) version="$2"; args+=("$1" "$2"); shift 2 ;;
      --app-version) args+=("$1" "$2"); shift 2 ;;
      *) chart="$1"; args+=("$1"); shift ;;
    esac
  done
  ${JSON.stringify(REAL_HELM)} package "\${args[@]}"
  printf 'real-helm test prov for %s-%s\\n' "$chart" "$version" > "$chart-$version.tgz.prov"
  exit 0
fi
exec ${JSON.stringify(REAL_HELM)} "$@"
`,
      { mode: 0o755 },
    );
  }
  const log = path.join(root, "stand-ins.log");
  fs.writeFileSync(log, "");

  const published = path.join(root, "helm-chart.git");
  const globalConfig = path.join(root, "gitconfig");
  // The job's `git clone` of OneUptime/helm-chart reaches the stand-in.
  fs.writeFileSync(
    globalConfig,
    `[url "${published}"]\n\tinsteadOf = ${HELM_CHART_URL}\n`,
  );
  const env = {
    PATH: `${bin}:${process.env.PATH}`,
    HOME: home,
    GIT_CONFIG_GLOBAL: globalConfig,
    GIT_CONFIG_NOSYSTEM: "1",
    STAND_IN_LOG: log,
  };
  const identity = {
    GIT_AUTHOR_NAME: "Test",
    GIT_AUTHOR_EMAIL: "test@example.com",
    GIT_COMMITTER_NAME: "Test",
    GIT_COMMITTER_EMAIL: "test@example.com",
  };
  const git = (cwd, ...args) => {
    const result = spawnSync("git", args, {
      cwd,
      encoding: "utf8",
      env: { ...env, ...identity },
    });
    if (result.status !== 0) {
      throw new Error(
        `git ${args.join(" ")}: ${result.stdout}${result.stderr}`,
      );
    }
    return result.stdout.trim();
  };

  // OneUptime/helm-chart as earlier releases left it.
  git(root, "init", "-q", "--bare", "-b", "master", published);
  const seed = path.join(root, "seed");
  git(root, "clone", "-q", published, seed);
  const writeSeed = (file, text) => {
    fs.mkdirSync(path.dirname(path.join(seed, file)), { recursive: true });
    fs.writeFileSync(path.join(seed, file), text);
  };
  const earlierIndexLines = ["apiVersion: v1"];
  for (const chart of CHARTS) {
    const archivePath = `${chart}-18.0.0.tgz`;
    writeSeed(archivePath, `the published ${chart} chart 18.0.0\n`);
    writeSeed(`${chart}-18.0.0.tgz.prov`, `its signature\n`);
    writeSeed(`${chart}/Chart.yaml`, `name: ${chart}\nversion: 0.0.1\n`);
    earlierIndexLines.push(
      `${archivePath} ${sha256(path.join(seed, archivePath))} created=${EARLIER_CREATED}`,
    );
  }
  if (useRealHelm) {
    const entries = {};
    for (const chart of CHARTS) {
      const archivePath = `${chart}-18.0.0.tgz`;
      entries[chart] = [
        {
          apiVersion: "v2",
          created: EARLIER_CREATED,
          digest: sha256(path.join(seed, archivePath)),
          name: chart,
          urls: [archivePath],
          version: "18.0.0",
        },
      ];
    }
    writeSeed(
      "index.yaml",
      yaml.dump({
        apiVersion: "v1",
        entries,
        generated: EARLIER_CREATED,
      }),
    );
  } else {
    writeSeed("index.yaml", `${earlierIndexLines.join("\n")}\n`);
  }
  git(seed, "add", "-A");
  git(seed, "commit", "-q", "-m", "Helm Chart Release 18.0.0");
  git(seed, "push", "-q", "origin", "master");

  // The job's checkout of this repository: HelmChart/Public, committed.
  const runner = path.join(root, "runner");
  const workspace = path.join(runner, "oneuptime");
  fs.mkdirSync(workspace, { recursive: true });
  fs.cpSync(
    path.join(REPO_ROOT, "HelmChart", "Public"),
    path.join(workspace, "HelmChart", "Public"),
    { recursive: true },
  );
  git(workspace, "init", "-q", "-b", "release");
  git(workspace, "add", "-A");
  git(workspace, "commit", "-q", "-m", "the release commit");

  return {
    root,
    published,
    seed,
    git,

    // A version published already, by an earlier run or by hand.
    publishByHand(files) {
      git(seed, "pull", "-q", "origin", "master");
      for (const [file, text] of Object.entries(files)) {
        writeSeed(file, text);
      }
      git(seed, "add", "-A");
      git(seed, "commit", "-q", "-m", "A chart published by hand");
      git(seed, "push", "-q", "origin", "master");
    },

    // The step, as release.yml has it, run as Actions runs a `run` step.
    runStep() {
      fs.writeFileSync(log, "");
      fs.rmSync(path.join(runner, "helm-chart"), {
        recursive: true,
        force: true,
      });
      git(workspace, "checkout", "-q", "--", ".");
      git(workspace, "clean", "-q", "-fdx");
      const script = evaluateExpressions(STEP.run, CONTEXT);
      const jobEnv = Object.fromEntries(
        Object.entries({ ...JOB.env, ...STEP.env }).map(([name, value]) => {
          return [name, evaluateExpressions(String(value), CONTEXT)];
        }),
      );
      const result = spawnSync("bash", ["--norc", "-e", "-c", script], {
        cwd: workspace,
        encoding: "utf8",
        env: { ...env, ...jobEnv },
      });
      return { ...result, log: fs.readFileSync(log, "utf8") };
    },

    master() {
      return git(published, "rev-parse", "master");
    },

    // A file of OneUptime/helm-chart's master, in a fresh clone.
    checkout() {
      const dir = fs.mkdtempSync(path.join(root, "published-"));
      git(root, "clone", "-q", published, dir);
      return dir;
    },

    commits() {
      return git(published, "log", "--format=%s", "master").split("\n");
    },
  };
}

function packaged(log) {
  return log
    .split("\n")
    .filter((line) => {
      return line.startsWith("helm package ");
    })
    .map((line) => {
      return CHARTS.find((chart) => {
        return line.includes(` ${chart} --version ${VERSION} `);
      });
    });
}

describe("the step reads", () => {
  test("only the keys, the version and the committer it is given", () => {
    expect(STEP).toBeDefined();
    const expressions = new Set(
      [
        ...[STEP.run, ...Object.values(STEP.env)]
          .join("\n")
          .matchAll(/\$\{\{(.*?)\}\}/g),
      ].map((match) => {
        return match[1].trim();
      }),
    );
    // The keys come in its environment: in the script, a quote in one would end the text.
    expect(STEP.run).not.toContain("secrets.");
    expect([...expressions].sort()).toEqual([
      "env.CI_COMMIT_AUTHOR",
      "needs.read-version.outputs.major_minor",
      "secrets.GPG_PRIVATE_KEY",
      "secrets.HELM_CHART_GITHUB_REPO_DEPLOY_KEY",
    ]);
    // The version the new lines read, from the job's env.
    expect(JOB.env.VERSION).toBe("${{needs.read-version.outputs.major_minor}}");
  });
});

describe("helm-chart-deploy, for a version OneUptime/helm-chart lacks", () => {
  test("packages both charts, signed, and pushes them in one commit beside the earlier versions", () => {
    const world = makeWorld();

    const result = world.runStep();

    expect(result.stderr).not.toContain("::error");
    expect(result.status).toBe(0);
    expect(packaged(result.log)).toEqual(["oneuptime", "kubernetes-agent"]);
    expect(result.log).toContain(
      "helm package --sign --key key@oneuptime.com --keyring",
    );
    expect(world.commits()).toEqual([
      `Helm Chart Release ${VERSION}`,
      "Helm Chart Release 18.0.0",
    ]);
    const published = world.checkout();
    for (const chart of CHARTS) {
      expect(
        fs.existsSync(path.join(published, `${chart}-${VERSION}.tgz`)),
      ).toBe(true);
      expect(
        fs.existsSync(path.join(published, `${chart}-${VERSION}.tgz.prov`)),
      ).toBe(true);
      // The earlier version, as it was.
      expect(
        fs.readFileSync(path.join(published, `${chart}-18.0.0.tgz`), "utf8"),
      ).toBe(`the published ${chart} chart 18.0.0\n`);
      // The chart's source, this commit's.
      expect(
        fs.readFileSync(path.join(published, chart, "Chart.yaml"), "utf8"),
      ).toBe(
        fs.readFileSync(
          path.join(REPO_ROOT, "HelmChart", "Public", chart, "Chart.yaml"),
          "utf8",
        ),
      );
    }
    // Each package is stamped with its version (the oneuptime chart's too,
    // #12863), and the source beside it keeps the repository's values.yaml.
    for (const chart of CHARTS) {
      expect(
        fs.readFileSync(
          path.join(published, `${chart}-${VERSION}.tgz`),
          "utf8",
        ),
      ).toContain(`chartDefaultsVersion: "${VERSION}"`);
      expect(
        fs.readFileSync(path.join(published, chart, "values.yaml"), "utf8"),
      ).toBe(
        fs.readFileSync(
          path.join(REPO_ROOT, "HelmChart", "Public", chart, "values.yaml"),
          "utf8",
        ),
      );
    }
    const index = fs.readFileSync(path.join(published, "index.yaml"), "utf8");
    for (const chart of CHARTS) {
      // Newly packaged archives are added to index.yaml...
      expect(index).toContain(
        `${chart}-${VERSION}.tgz ${sha256(path.join(published, `${chart}-${VERSION}.tgz`))}`,
      );
      // ...and every earlier release keeps its original digest and created
      // timestamp byte for byte (#11714).
      expect(index).toContain(
        `${chart}-18.0.0.tgz ${sha256(path.join(published, `${chart}-18.0.0.tgz`))} created=${EARLIER_CREATED}`,
      );
    }
  });

  /*
   * cp only adds, so the VM installer an earlier release published would
   * stay served at https://helm-chart.oneuptime.com/install.sh after
   * HelmChart/Public lost it (#12869). The step takes it down by name, and
   * keeps the scripts HelmChart/Public still has.
   */
  test("takes down install.sh, the retired VM installer, and stamps diagnose.sh with the release (#13126)", () => {
    const world = makeWorld();
    world.publishByHand({
      "install.sh": "sudo rm /etc/apt/sources.list\n",
      "diagnose.sh": "an earlier diagnose.sh\n",
    });

    const result = world.runStep();

    expect(result.status).toBe(0);
    const published = world.checkout();
    const publishedDiagnose = fs.readFileSync(
      path.join(published, "diagnose.sh"),
      "utf8",
    );
    const repoDiagnose = fs.readFileSync(
      path.join(REPO_ROOT, "HelmChart", "Public", "diagnose.sh"),
      "utf8",
    );

    expect(fs.existsSync(path.join(published, "install.sh"))).toBe(false);
    expect(publishedDiagnose).toContain(`\nSCRIPT_RELEASE="${VERSION}"\n`);
    expect(publishedDiagnose).toBe(
      repoDiagnose.replace(
        /^SCRIPT_RELEASE=""$/m,
        () => `SCRIPT_RELEASE="${VERSION}"`,
      ),
    );
    const syntax = spawnSync(
      "bash",
      ["-n", path.join(published, "diagnose.sh")],
      { encoding: "utf8" },
    );
    expect({ status: syntax.status, stderr: syntax.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
  });

  const realHelmTest = REAL_HELM ? test : test.skip;
  realHelmTest(
    "with real helm on PATH, merges only the newly packaged charts so earlier entries keep their created time",
    () => {
      const world = makeWorld({ useRealHelm: true });

      const result = world.runStep();

      expect(result.stderr).not.toContain("::error");
      expect(result.status).toBe(0);
      const published = world.checkout();
      const index = yaml.load(
        fs.readFileSync(path.join(published, "index.yaml"), "utf8"),
      );

      // Only the two product charts appear; vendored subcharts under
      // oneuptime/charts/*.tgz must not be indexed.
      expect(Object.keys(index.entries).sort()).toEqual([...CHARTS].sort());

      for (const chart of CHARTS) {
        const byVersion = Object.fromEntries(
          index.entries[chart].map((entry) => {
            return [entry.version, entry];
          }),
        );
        expect(byVersion["18.0.0"]).toBeDefined();
        expect(byVersion["18.0.0"].created).toBe(EARLIER_CREATED);
        expect(byVersion["18.0.0"].digest).toBe(
          sha256(path.join(published, `${chart}-18.0.0.tgz`)),
        );
        expect(byVersion[VERSION]).toBeDefined();
        expect(byVersion[VERSION].urls).toEqual([`${chart}-${VERSION}.tgz`]);
        expect(byVersion[VERSION].digest).toBe(
          sha256(path.join(published, `${chart}-${VERSION}.tgz`)),
        );
        expect(byVersion[VERSION].created).not.toBe(EARLIER_CREATED);
      }
    },
  );
});

describe("helm-chart-deploy, for a version OneUptime/helm-chart has", () => {
  test("run again after it published the version, packages nothing and pushes nothing", () => {
    const world = makeWorld();
    expect(world.runStep().status).toBe(0);
    const master = world.master();
    const first = world.checkout();
    const bytes = Object.fromEntries(
      CHARTS.flatMap((chart) => {
        return [`${chart}-${VERSION}.tgz`, `${chart}-${VERSION}.tgz.prov`];
      }).map((file) => {
        return [file, sha256(path.join(first, file))];
      }),
    );

    const again = world.runStep();

    expect(again.stderr).not.toContain("::error");
    expect(again.status).toBe(0);
    expect(packaged(again.log)).toEqual([]);
    expect(again.stdout).toContain(
      `OneUptime/helm-chart has both charts of ${VERSION} already: nothing to publish.`,
    );
    for (const chart of CHARTS) {
      expect(again.stdout).toContain(
        `::notice title=Helm chart published already::OneUptime/helm-chart has ${chart}-${VERSION}.tgz, and a chart version is never packaged again: keeping it as it is.`,
      );
    }
    // No commit, no push: the archives, their .prov and index.yaml are the
    // first run's, byte for byte.
    expect(world.master()).toBe(master);
    const now = world.checkout();
    for (const [file, digest] of Object.entries(bytes)) {
      expect(sha256(path.join(now, file))).toBe(digest);
    }
    // It still lints and renders both charts, as helm-chart-check does.
    expect(again.log).toContain("helm lint oneuptime");
    expect(again.log).toContain(
      "helm lint kubernetes-agent --set clusterName=ci-render-check",
    );
  });

  test("packaging the version again would have been other bytes, so keeping it is what holds them", () => {
    const one = makeWorld();
    const other = makeWorld();
    expect(one.runStep().status).toBe(0);
    expect(other.runStep().status).toBe(0);

    const a = one.checkout();
    const b = other.checkout();

    for (const chart of CHARTS) {
      expect(sha256(path.join(a, `${chart}-${VERSION}.tgz`))).not.toBe(
        sha256(path.join(b, `${chart}-${VERSION}.tgz`)),
      );
    }
  });

  test("with one chart of the version there, packages and pushes only the other, and leaves the first and its source alone", () => {
    const world = makeWorld();
    const handPublishedArchive = "the oneuptime chart published by hand\n";
    const handPublishedDigest = crypto
      .createHash("sha256")
      .update(handPublishedArchive)
      .digest("hex");
    const handPublishedCreated = "2026-11-29T12:00:00Z";
    const priorIndex = fs.readFileSync(
      path.join(world.seed, "index.yaml"),
      "utf8",
    );
    world.publishByHand({
      [`oneuptime-${VERSION}.tgz`]: handPublishedArchive,
      [`oneuptime-${VERSION}.tgz.prov`]: "its signature\n",
      "oneuptime/Chart.yaml": "name: oneuptime\nversion: the published one\n",
      "index.yaml": `${priorIndex}oneuptime-${VERSION}.tgz ${handPublishedDigest} created=${handPublishedCreated}\n`,
    });

    const result = world.runStep();

    expect(result.status).toBe(0);
    expect(packaged(result.log)).toEqual(["kubernetes-agent"]);
    expect(result.stdout).toContain(
      `OneUptime/helm-chart has oneuptime-${VERSION}.tgz, and a chart version is never packaged again`,
    );
    const published = world.checkout();
    expect(
      fs.readFileSync(path.join(published, `oneuptime-${VERSION}.tgz`), "utf8"),
    ).toBe(handPublishedArchive);
    expect(
      fs.readFileSync(
        path.join(published, `oneuptime-${VERSION}.tgz.prov`),
        "utf8",
      ),
    ).toBe("its signature\n");
    expect(
      fs.readFileSync(path.join(published, "oneuptime", "Chart.yaml"), "utf8"),
    ).toBe("name: oneuptime\nversion: the published one\n");
    expect(
      fs.existsSync(path.join(published, `kubernetes-agent-${VERSION}.tgz`)),
    ).toBe(true);
    // The index keeps the already-published archive's digest and created time
    // untouched, keeps 18.0.0 untouched, and adds the newly packaged chart.
    const index = fs.readFileSync(path.join(published, "index.yaml"), "utf8");
    expect(index).toContain(
      `oneuptime-${VERSION}.tgz ${handPublishedDigest} created=${handPublishedCreated}`,
    );
    expect(index).toContain(
      `kubernetes-agent-${VERSION}.tgz ${sha256(path.join(published, `kubernetes-agent-${VERSION}.tgz`))}`,
    );
    for (const chart of CHARTS) {
      expect(index).toContain(
        `${chart}-18.0.0.tgz ${sha256(path.join(published, `${chart}-18.0.0.tgz`))} created=${EARLIER_CREATED}`,
      );
    }
    expect(world.commits()).toEqual([
      `Helm Chart Release ${VERSION}`,
      "A chart published by hand",
      "Helm Chart Release 18.0.0",
    ]);
  });
});
