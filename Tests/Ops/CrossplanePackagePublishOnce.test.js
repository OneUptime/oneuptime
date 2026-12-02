/*
 * Scripts/CrossplaneProvider/publish-package.sh never pushes a version of
 * the Crossplane provider's package that a registry has already (#11506).
 *
 * Crossplane resolves a package's tag to a digest when it installs it, so a
 * second push of provider-oneuptime:v<version>, of packages built again,
 * left the tag naming other bytes than the clusters that installed it run.
 * It happened: the first 18.0.0 release run published sha256:35cd1e05...,
 * and the second run, for the same version, pushed sha256:de333107... over
 * it. A job re-run after the publish does the same (GitHub re-runs every job
 * after the one re-run, and read-version, which refuses a published version,
 * is not run again).
 *
 * The Upbound Marketplace lists only packages on Upbound's registry (#6618),
 * so the release copies GHCR's package there too, with --from: by digest,
 * never this run's packages, and only once publish-crossplane-provider has
 * published it. Until a maintainer sets its secrets that job is skipped with
 * a notice, and nothing waits for it, so it never holds a release back.
 *
 * The script runs here against stand-ins: `docker buildx imagetools` reads
 * and copies tags in a registry kept in a directory, `crossplane xpkg push`
 * pushes a package whose digest is that of the files pushed, and `cosign`
 * signs nothing. Each test says what reached the registries.
 */

"use strict";

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const { needsOf } = require("./Utils/ReleaseWorkflow");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT = path.join(
  REPO_ROOT,
  "Scripts",
  "CrossplaneProvider",
  "publish-package.sh",
);
const VERSION = "18.1.0";
const GHCR = "ghcr.io/oneuptime/provider-oneuptime";
const DOCKER_HUB = "docker.io/oneuptime/provider-oneuptime";
const UPBOUND = "xpkg.upbound.io/oneuptime/provider-oneuptime";

const scratchDirs = [];
afterAll(() => {
  for (const dir of scratchDirs) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

/*
 * The registry is a directory: a file per tag, named after the reference,
 * holding the digest it names. REGISTRY_REFUSES makes every read of a
 * reference starting with it fail as a registry that refuses the token does;
 * REGISTRY_BUSY makes the first read of one fail as a rate limit does.
 */
const STAND_INS = {
  docker: `#!/usr/bin/env bash
set -euo pipefail
echo "docker $*" >> "$STAND_IN_LOG"
key() { printf '%s' "$1" | tr '/:@' '___'; }
[ "$1" = buildx ] && [ "$2" = imagetools ] || { echo "the stand-in docker does not do $*" >&2; exit 64; }
case "$3" in
  inspect)
    ref="$4"
    if [ -n "\${REGISTRY_REFUSES:-}" ] && [[ "$ref" == "$REGISTRY_REFUSES"* ]]; then
      echo "ERROR: unexpected status from HEAD request to https://registry/v2/manifests/v\${ref##*:v}: 401 Unauthorized" >&2
      exit 1
    fi
    if [ -n "\${REGISTRY_BUSY:-}" ] && [[ "$ref" == "$REGISTRY_BUSY"* ]] && [ ! -e "$REGISTRY/.busy-once" ]; then
      touch "$REGISTRY/.busy-once"
      echo "ERROR: failed to do request: 429 Too Many Requests" >&2
      exit 1
    fi
    if [ ! -f "$REGISTRY/$(key "$ref")" ]; then
      echo "ERROR: $ref: not found" >&2
      exit 1
    fi
    printf '{"schemaVersion":2,"mediaType":"application/vnd.oci.image.index.v1+json","digest":"%s","size":641}\\n' "$(cat "$REGISTRY/$(key "$ref")")"
    ;;
  create)
    [ "$4" = --tag ] || exit 64
    # A carbon copy of the one index it is given, by digest.
    printf '%s' "\${6##*@}" > "$REGISTRY/$(key "$5")"
    ;;
  *) exit 64 ;;
esac
`,
  crossplane: `#!/usr/bin/env bash
set -euo pipefail
echo "crossplane $*" >> "$STAND_IN_LOG"
[ "$1" = xpkg ] && [ "$2" = push ] || exit 64
files="\${3#--package-files=}"
ref="$4"
IFS=',' read -ra packages <<< "$files"
digest="sha256:$(cat "\${packages[@]}" | sha256sum | cut -d' ' -f1)"
printf '%s' "$digest" > "$REGISTRY/$(printf '%s' "$ref" | tr '/:@' '___')"
`,
  cosign: `#!/usr/bin/env bash
echo "cosign $*" >> "$STAND_IN_LOG"
`,
};

function makeWorld() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "crossplane-publish-"));
  scratchDirs.push(root);
  const bin = path.join(root, "bin");
  const registry = path.join(root, "registry");
  const input = path.join(root, "packages");
  fs.mkdirSync(bin);
  fs.mkdirSync(registry);
  fs.mkdirSync(input);
  for (const [name, text] of Object.entries(STAND_INS)) {
    fs.writeFileSync(path.join(bin, name), text, { mode: 0o755 });
  }
  const log = path.join(root, "stand-ins.log");
  const key = (ref) => {
    return ref.replace(/[/:@]/g, "_");
  };

  return {
    input,

    // This run's packages, as build-package.sh writes them.
    build(text) {
      for (const arch of ["amd64", "arm64"]) {
        fs.writeFileSync(
          path.join(input, `provider-oneuptime-${arch}.xpkg`),
          `${text} for ${arch}\n`,
        );
      }
      return `sha256:${crypto
        .createHash("sha256")
        .update(`${text} for amd64\n${text} for arm64\n`)
        .digest("hex")}`;
    },

    // A version a registry holds already.
    published(repository, digest) {
      fs.writeFileSync(
        path.join(registry, key(`${repository}:v${VERSION}`)),
        digest,
      );
    },

    digest(repository) {
      const file = path.join(registry, key(`${repository}:v${VERSION}`));
      return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : null;
    },

    /*
     * The release's publish, to GHCR and Docker Hub, unless `registries`
     * names others: the Upbound job's is ["--from", GHCR, "--repository",
     * UPBOUND], with no --input, as the job reads none of the run's packages.
     */
    publish({
      sign = true,
      env = {},
      registries = [
        "--repository",
        GHCR,
        "--repository",
        DOCKER_HUB,
        "--input",
        input,
      ],
    } = {}) {
      fs.writeFileSync(log, "");
      const result = spawnSync(
        "bash",
        [
          SCRIPT,
          "--version",
          VERSION,
          ...registries,
          ...(sign ? ["--sign"] : []),
        ],
        {
          encoding: "utf8",
          env: {
            PATH: `${bin}:${process.env.PATH}`,
            REGISTRY: registry,
            STAND_IN_LOG: log,
            // No waiting between tries here: one try for a push, and one more
            // for a read the registry says was too many.
            RETRY_WITH_BACKOFF_DELAYS: "",
            RETRY_REGISTRY_READ_DELAYS: "0",
            ...env,
          },
        },
      );
      const lines = fs.readFileSync(log, "utf8").trim().split("\n");
      return {
        ...result,
        pushes: lines.filter((line) => {
          return line.startsWith("crossplane xpkg push");
        }),
        copies: lines.filter((line) => {
          return line.startsWith("docker buildx imagetools create");
        }),
        signatures: lines.filter((line) => {
          return line.startsWith("cosign sign");
        }),
      };
    },
  };
}

describe("a version no registry has", () => {
  test("is pushed to each registry, and each signed by its digest", () => {
    const world = makeWorld();
    const digest = world.build("this run's package");

    const result = world.publish();

    expect(result.stderr).toBe("");
    expect(result.status).toBe(0);
    const files = `${world.input}/provider-oneuptime-amd64.xpkg,${world.input}/provider-oneuptime-arm64.xpkg`;
    expect(result.pushes).toEqual([
      `crossplane xpkg push --package-files=${files} ${GHCR}:v${VERSION}`,
      `crossplane xpkg push --package-files=${files} ${DOCKER_HUB}:v${VERSION}`,
    ]);
    expect(result.copies).toEqual([]);
    expect(world.digest(GHCR)).toBe(digest);
    expect(world.digest(DOCKER_HUB)).toBe(digest);
    expect(result.signatures).toEqual([
      `cosign sign --yes --recursive ${GHCR}@${digest}`,
      `cosign sign --yes --recursive ${DOCKER_HUB}@${digest}`,
    ]);
    expect(result.stdout).toContain(
      `${GHCR}:v${VERSION} is not published yet.`,
    );
  });
});

describe("a version a registry has", () => {
  test("both have it: nothing is pushed, both keep their package, and each is signed again by that digest", () => {
    const world = makeWorld();
    const first = world.build("the first run's package");
    world.published(GHCR, first);
    world.published(DOCKER_HUB, first);
    // A job re-run, or a new run of the version, builds the package again.
    expect(world.build("this run's package, built again")).not.toBe(first);

    const result = world.publish();

    expect(result.stderr).toBe("");
    expect(result.status).toBe(0);
    expect(result.pushes).toEqual([]);
    expect(result.copies).toEqual([]);
    expect(world.digest(GHCR)).toBe(first);
    expect(world.digest(DOCKER_HUB)).toBe(first);
    expect(result.stdout).toContain(
      `${GHCR}:v${VERSION} is published already (${first}): it is not pushed again.`,
    );
    expect(result.stdout).toContain(
      `${DOCKER_HUB}:v${VERSION} is published already (${first}): it is not pushed again.`,
    );
    expect(result.signatures).toEqual([
      `cosign sign --yes --recursive ${GHCR}@${first}`,
      `cosign sign --yes --recursive ${DOCKER_HUB}@${first}`,
    ]);
  });

  test("one has it: it is copied to the other by its digest, and this run's package goes nowhere", () => {
    const world = makeWorld();
    const first = world.build("the first run's package");
    // The first run pushed to GHCR, then failed before Docker Hub.
    world.published(GHCR, first);
    world.build("this run's package, built again");

    const result = world.publish();

    expect(result.stderr).toBe("");
    expect(result.status).toBe(0);
    expect(result.pushes).toEqual([]);
    expect(result.copies).toEqual([
      `docker buildx imagetools create --tag ${DOCKER_HUB}:v${VERSION} ${GHCR}@${first}`,
    ]);
    expect(result.stdout).toContain(
      `Copying ${GHCR}@${first} to ${DOCKER_HUB}:v${VERSION}, so every registry holds the same package.`,
    );
    expect(world.digest(GHCR)).toBe(first);
    expect(world.digest(DOCKER_HUB)).toBe(first);
    expect(result.signatures).toEqual([
      `cosign sign --yes --recursive ${GHCR}@${first}`,
      `cosign sign --yes --recursive ${DOCKER_HUB}@${first}`,
    ]);
  });

  test("the other one has it: GHCR gets Docker Hub's package", () => {
    const world = makeWorld();
    const first = world.build("the first run's package");
    world.published(DOCKER_HUB, first);
    world.build("this run's package, built again");

    const result = world.publish();

    expect(result.status).toBe(0);
    expect(result.pushes).toEqual([]);
    expect(result.copies).toEqual([
      `docker buildx imagetools create --tag ${GHCR}:v${VERSION} ${DOCKER_HUB}@${first}`,
    ]);
    expect(world.digest(GHCR)).toBe(first);
  });

  test("registries that hold two packages of the version keep both, and it says so", () => {
    const world = makeWorld();
    const one = world.build("one package");
    const other = world.build("another package");
    world.published(GHCR, one);
    world.published(DOCKER_HUB, other);
    world.build("this run's package");

    const result = world.publish();

    expect(result.status).toBe(0);
    expect(result.pushes).toEqual([]);
    expect(result.copies).toEqual([]);
    expect(world.digest(GHCR)).toBe(one);
    expect(world.digest(DOCKER_HUB)).toBe(other);
    expect(result.stdout).toContain(
      `::warning title=Crossplane package::${DOCKER_HUB}:v${VERSION} is ${other}, and ${GHCR}@${one} is another package of the same version. Both stay as they are: a published package is never changed.`,
    );
  });

  test("without --sign, nothing is signed, and nothing is pushed", () => {
    const world = makeWorld();
    const first = world.build("the first run's package");
    world.published(GHCR, first);
    world.published(DOCKER_HUB, first);

    const result = world.publish({ sign: false });

    expect(result.status).toBe(0);
    expect(result.pushes).toEqual([]);
    expect(result.signatures).toEqual([]);
  });
});

describe("a registry it cannot read", () => {
  test("stops it before anything is pushed anywhere", () => {
    const world = makeWorld();
    world.build("this run's package");

    const result = world.publish({ env: { REGISTRY_REFUSES: "docker.io/" } });

    expect(result.status).toBe(1);
    expect(result.stderr).toContain("401 Unauthorized");
    expect(result.stderr).toContain(
      `Could not tell whether ${DOCKER_HUB}:v${VERSION} is published, so nothing was pushed.`,
    );
    // GHCR, asked first, had not the version: it gets nothing either.
    expect(result.pushes).toEqual([]);
    expect(world.digest(GHCR)).toBeNull();
    expect(result.signatures).toEqual([]);
  });

  test("a read refused as too many is tried again, and then counts", () => {
    const world = makeWorld();
    const first = world.build("the first run's package");
    world.published(GHCR, first);
    world.published(DOCKER_HUB, first);
    world.build("this run's package, built again");

    const result = world.publish({ env: { REGISTRY_BUSY: "ghcr.io/" } });

    expect(result.status).toBe(0);
    expect(result.stderr).toContain("429 Too Many Requests");
    expect(result.stdout).toContain(
      `lookup of ${GHCR}:v${VERSION} succeeded on attempt 2/2`,
    );
    expect(result.pushes).toEqual([]);
    expect(world.digest(GHCR)).toBe(first);
  });
});

// A package some earlier run published: its digest, and no files of it here.
function publishedDigest(text) {
  return `sha256:${crypto.createHash("sha256").update(text).digest("hex")}`;
}

describe("--from: a copy of a published package, as the Upbound job makes it", () => {
  // The job's registries: no --input, as it reads none of the run's packages.
  const UPBOUND_JOB_REGISTRIES = ["--from", GHCR, "--repository", UPBOUND];

  test("GHCR's package is copied to Upbound by its digest, and only the copy is signed", () => {
    const world = makeWorld();
    const released = publishedDigest("the release's package");
    world.published(GHCR, released);
    world.published(DOCKER_HUB, released);

    const result = world.publish({ registries: UPBOUND_JOB_REGISTRIES });

    expect(result.stderr).toBe("");
    expect(result.status).toBe(0);
    expect(result.pushes).toEqual([]);
    expect(result.copies).toEqual([
      `docker buildx imagetools create --tag ${UPBOUND}:v${VERSION} ${GHCR}@${released}`,
    ]);
    expect(world.digest(UPBOUND)).toBe(released);
    // GHCR and Docker Hub are only read: nothing is pushed or signed there.
    expect(world.digest(GHCR)).toBe(released);
    expect(world.digest(DOCKER_HUB)).toBe(released);
    expect(result.signatures).toEqual([
      `cosign sign --yes --recursive ${UPBOUND}@${released}`,
    ]);
    expect(result.stdout).toContain(
      `${GHCR}:v${VERSION} is ${released}: that package is copied to each registry that lacks it.`,
    );
    expect(result.stdout).toContain(
      `${UPBOUND}:v${VERSION} is not published yet.`,
    );
  });

  test("this run's packages go nowhere, even when they are there to read", () => {
    const world = makeWorld();
    const released = publishedDigest("the release's package");
    world.published(GHCR, released);
    expect(world.build("this run's package, built again")).not.toBe(released);

    const result = world.publish({
      registries: [...UPBOUND_JOB_REGISTRIES, "--input", world.input],
    });

    expect(result.status).toBe(0);
    expect(result.pushes).toEqual([]);
    expect(world.digest(UPBOUND)).toBe(released);
  });

  test("a version Upbound has already: nothing is copied, and it is signed again by that digest", () => {
    const world = makeWorld();
    const released = publishedDigest("the release's package");
    world.published(GHCR, released);
    world.published(UPBOUND, released);

    const result = world.publish({ registries: UPBOUND_JOB_REGISTRIES });

    expect(result.stderr).toBe("");
    expect(result.status).toBe(0);
    expect(result.pushes).toEqual([]);
    expect(result.copies).toEqual([]);
    expect(result.stdout).toContain(
      `${UPBOUND}:v${VERSION} is published already (${released}): it is not pushed again.`,
    );
    expect(result.signatures).toEqual([
      `cosign sign --yes --recursive ${UPBOUND}@${released}`,
    ]);
  });

  test("Upbound holding another package of the version keeps it, and it says so", () => {
    const world = makeWorld();
    const released = publishedDigest("the release's package");
    const other = publishedDigest("another package of the version");
    world.published(GHCR, released);
    world.published(UPBOUND, other);

    const result = world.publish({ registries: UPBOUND_JOB_REGISTRIES });

    expect(result.status).toBe(0);
    expect(result.copies).toEqual([]);
    expect(world.digest(UPBOUND)).toBe(other);
    expect(world.digest(GHCR)).toBe(released);
    expect(result.stdout).toContain(
      `::warning title=Crossplane package::${UPBOUND}:v${VERSION} is ${other}, and ${GHCR}@${released} is another package of the same version. Both stay as they are: a published package is never changed.`,
    );
  });

  test("the first --from registry that has the version is the one copied", () => {
    const world = makeWorld();
    const released = publishedDigest("the release's package");
    world.published(DOCKER_HUB, released);

    const result = world.publish({
      registries: [
        "--from",
        GHCR,
        "--from",
        DOCKER_HUB,
        "--repository",
        UPBOUND,
      ],
    });

    expect(result.status).toBe(0);
    expect(result.stdout).toContain(`${GHCR}:v${VERSION} is not published.`);
    expect(result.copies).toEqual([
      `docker buildx imagetools create --tag ${UPBOUND}:v${VERSION} ${DOCKER_HUB}@${released}`,
    ]);
    expect(world.digest(GHCR)).toBeNull();
  });

  test("no --from registry has the version: nothing is pushed or copied anywhere, and it fails", () => {
    const world = makeWorld();
    world.build("this run's package");

    const result = world.publish({
      registries: [...UPBOUND_JOB_REGISTRIES, "--input", world.input],
    });

    expect(result.status).toBe(1);
    expect(result.stderr).toContain(
      `No --from registry has v${VERSION}, so nothing was pushed: with --from, only a published package is copied.`,
    );
    expect(result.pushes).toEqual([]);
    expect(result.copies).toEqual([]);
    expect(result.signatures).toEqual([]);
    expect(world.digest(UPBOUND)).toBeNull();
  });

  test("a --from registry it cannot read stops it before anything is copied", () => {
    const world = makeWorld();
    world.published(GHCR, publishedDigest("the release's package"));

    const result = world.publish({
      registries: UPBOUND_JOB_REGISTRIES,
      env: { REGISTRY_REFUSES: "ghcr.io/" },
    });

    expect(result.status).toBe(1);
    expect(result.stderr).toContain(
      `Could not tell whether ${GHCR}:v${VERSION} is published, so nothing was pushed.`,
    );
    expect(result.copies).toEqual([]);
    expect(result.signatures).toEqual([]);
    expect(world.digest(UPBOUND)).toBeNull();
  });

  test("an Upbound registry that refuses the robot stops it, and GHCR keeps its package", () => {
    const world = makeWorld();
    const released = publishedDigest("the release's package");
    world.published(GHCR, released);

    const result = world.publish({
      registries: UPBOUND_JOB_REGISTRIES,
      env: { REGISTRY_REFUSES: "xpkg.upbound.io/" },
    });

    expect(result.status).toBe(1);
    expect(result.stderr).toContain("401 Unauthorized");
    expect(result.stderr).toContain(
      `Could not tell whether ${UPBOUND}:v${VERSION} is published, so nothing was pushed.`,
    );
    expect(result.copies).toEqual([]);
    expect(result.signatures).toEqual([]);
    expect(world.digest(GHCR)).toBe(released);
  });

  test("a registry given with both --from and --repository is refused, before any registry is asked", () => {
    const world = makeWorld();
    world.published(GHCR, publishedDigest("the release's package"));

    const result = world.publish({
      registries: ["--from", GHCR, "--repository", GHCR],
    });

    expect(result.status).toBe(2);
    expect(result.stderr).toContain(
      `${GHCR} is given with both --from and --repository: a --from registry is only read.`,
    );
    expect(result.copies).toEqual([]);
    expect(result.signatures).toEqual([]);
  });
});

describe("the release", () => {
  test("publishes the package with this script, to both registries, signed", () => {
    const release = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, ".github", "workflows", "release.yml"),
        "utf8",
      ),
    );
    const publish = release.jobs["publish-crossplane-provider"].steps.find(
      (step) => {
        return String(step.run || "").includes("publish-package.sh");
      },
    );

    const command = publish.run.replace(/\\\n\s*/g, " ");
    expect(command).toContain(`--repository ${GHCR}`);
    expect(command).toContain(`--repository ${DOCKER_HUB}`);
    expect(command).toContain("--sign");
    expect(command).toContain(
      '--version "${{needs.read-version.outputs.major_minor}}"',
    );
  });
});

/*
 * A release.yml step's script, run the way the step runs it (bash -e), with
 * nothing in its environment but PATH and what the test hands it.
 */
function runStepScript(script, env) {
  const result = spawnSync("bash", ["--norc", "-e", "-c", script], {
    encoding: "utf8",
    timeout: 60000,
    env: { PATH: process.env.PATH, ...env },
  });
  if (result.error) {
    throw result.error;
  }
  return result;
}

describe("the release's copy on the Upbound Marketplace", () => {
  const UPBOUND_JOB = "publish-crossplane-provider-to-upbound";
  const UPBOUND_SECRETS = ["UPBOUND_ROBOT_ACCESS_ID", "UPBOUND_ROBOT_TOKEN"];
  const PUBLISH_GATE = "steps.secrets.outputs.publish == 'true'";
  const GUIDE = "Scripts/CrossplaneProvider/RELEASING.md";
  const jobs = yaml.load(
    fs.readFileSync(
      path.join(REPO_ROOT, ".github", "workflows", "release.yml"),
      "utf8",
    ),
  ).jobs;
  const job = jobs[UPBOUND_JOB];
  const steps = job.steps;
  const check = steps[0];

  function stepNamed(name) {
    return (
      steps.find((step) => {
        return step.name === name;
      }) || {}
    );
  }

  function command(step) {
    return String(step.run || "").replace(/\\\n\s*/g, " ");
  }

  const login = stepNamed("Login to the Upbound registry");
  const copy = stepNamed("Copy GHCR's package to Upbound and sign it");

  test("checks its secrets, checks out, logs in, installs cosign and copies, in that order (the checks below are not vacuous)", () => {
    expect(
      steps.map((step) => {
        return step.name || step.uses;
      }),
    ).toEqual([
      "Check the publishing secrets",
      "Checkout code",
      "Login to the Upbound registry",
      "Install cosign",
      "Copy GHCR's package to Upbound and sign it",
    ]);
  });

  test("runs only for `release`, once publish-crossplane-provider has the package on GHCR and Docker Hub", () => {
    expect(needsOf(job)).toEqual([
      "read-version",
      "publish-crossplane-provider",
    ]);
    expect(job.if).toBe("github.ref == 'refs/heads/release'");
  });

  test("nothing waits for it, so its failure holds no other job back", () => {
    expect(
      Object.keys(jobs).filter((name) => {
        return needsOf(jobs[name]).includes(UPBOUND_JOB);
      }),
    ).toEqual([]);
  });

  test("copies GHCR's package to Upbound, signed, and writes to no other registry", () => {
    const run = command(copy);
    const values = (flag) => {
      return Array.from(run.matchAll(new RegExp(`${flag} (\\S+)`, "g"))).map(
        (match) => {
          return match[1];
        },
      );
    };

    expect(run).toContain(
      "bash ./Scripts/CrossplaneProvider/publish-package.sh",
    );
    expect(values("--from")).toEqual([GHCR]);
    expect(values("--repository")).toEqual([UPBOUND]);
    expect(run).toContain("--sign");
    expect(run).toContain(
      '--version "${{needs.read-version.outputs.major_minor}}"',
    );
    // It reads none of the run's packages, so a re-run needs no artifact.
    expect(run).not.toContain("--input");
    // An OIDC token for cosign, and no write to this repository's packages.
    expect(job.permissions).toEqual({ contents: "read", "id-token": "write" });
  });

  test("checks its secrets first, and every later step runs only when both are set", () => {
    expect(check.id).toBe("secrets");
    expect(Object.keys(check.env).sort()).toEqual([...UPBOUND_SECRETS].sort());
    for (const secret of UPBOUND_SECRETS) {
      expect(check.env[secret]).toBe(`\${{ secrets.${secret} }}`);
    }
    for (const step of steps.slice(1)) {
      expect({ step: step.name || step.uses, if: step.if }).toEqual({
        step: step.name || step.uses,
        if: PUBLISH_GATE,
      });
    }
  });

  test("is skipped with a notice naming what is missing, not failed, while a secret is not set, and publishes once both are", () => {
    const work = fs.mkdtempSync(path.join(os.tmpdir(), "crossplane-upbound-"));
    scratchDirs.push(work);
    let runs = 0;
    const outcome = (values) => {
      runs += 1;
      const output = path.join(work, `output-${runs}`);
      const result = runStepScript(check.run, {
        GITHUB_OUTPUT: output,
        ...values,
      });
      expect(result.status).toBe(0);
      const printed = `${result.stdout}${result.stderr}`;
      // A secret's value is never printed, only the names of those unset.
      for (const value of Object.values(values)) {
        if (value) {
          expect(printed).not.toContain(value);
        }
      }
      return {
        output: fs.readFileSync(output, "utf8").trim(),
        notice: /^::notice title=Upbound Marketplace skipped::/m.test(
          result.stdout,
        ),
        printed,
      };
    };
    const both = {
      UPBOUND_ROBOT_ACCESS_ID: "robot-access-id-value",
      UPBOUND_ROBOT_TOKEN: "robot-token-value",
    };

    expect(outcome(both)).toEqual({
      output: "publish=true",
      notice: false,
      printed: "",
    });
    for (const secret of UPBOUND_SECRETS) {
      // Actions hands an unset secret to the step as an empty value.
      const { printed, ...result } = outcome({ ...both, [secret]: "" });
      expect({ missing: secret, ...result }).toEqual({
        missing: secret,
        output: "publish=false",
        notice: true,
      });
      expect(printed).toContain(secret);
      expect(printed).toContain(GUIDE);
    }
    const none = outcome({});
    expect(none.output).toBe("publish=false");
    for (const secret of UPBOUND_SECRETS) {
      expect(none.printed).toContain(secret);
    }
  });

  test("logs in to Upbound's registry as the robot, its token on stdin, and hands the secrets to commands only through env", () => {
    expect(login.env).toEqual(check.env);
    expect(command(login)).toContain(
      `printf '%s' "$UPBOUND_ROBOT_TOKEN" | bash ./Scripts/GHA/docker_login.sh --registry xpkg.upbound.io --username "$UPBOUND_ROBOT_ACCESS_ID"`,
    );
    expect(UPBOUND.startsWith("xpkg.upbound.io/")).toBe(true);
    for (const step of steps) {
      expect(String(step.run || "")).not.toContain("secrets.");
    }
  });

  test("signs with the cosign installer publish-crossplane-provider pins, so the two move together", () => {
    const installer = (someJob) => {
      return someJob.steps.find((step) => {
        return String(step.uses || "").startsWith("sigstore/cosign-installer@");
      });
    };

    expect(installer(job).uses).toBe(
      installer(jobs["publish-crossplane-provider"]).uses,
    );
  });

  test("checks out the scripts its steps run, and nothing else", () => {
    const checkout = stepNamed("Checkout code");

    expect(checkout.uses).toBe("actions/checkout@v4");
    expect(
      String(checkout.with["sparse-checkout"])
        .trim()
        .split("\n")
        .map((line) => {
          return line.trim();
        }),
    ).toEqual(["Scripts/CrossplaneProvider", "Scripts/GHA"]);
  });

  test("the guide its notice names says how to set both secrets, and where the package goes", () => {
    const guide = fs.readFileSync(path.join(REPO_ROOT, GUIDE), "utf8");

    for (const secret of UPBOUND_SECRETS) {
      expect(guide).toContain(secret);
    }
    expect(guide).toContain(UPBOUND);
    expect(guide).toContain(UPBOUND_JOB);
  });
});
