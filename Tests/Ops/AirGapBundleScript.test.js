"use strict";

/**
 * HelmChart/AirGap/install.sh, the script every OneUptime serves at
 * /install/air-gapped: it carries a release into a network with no route to
 * the internet.
 *
 *   save   on a connected machine: every image the release's chart runs, the
 *          signed chart and diagnose.sh, into one folder with SHA256SUMS;
 *   push   inside the gap: checks those checksums, then loads every image
 *          into the reader's registry under the same name and tag, and
 *          prints the values that point the chart at it.
 *
 * The docs (installation/air-gapped) and oneuptime.com/enterprise/air-gapped
 * tell people to run it, so these run it end to end, with stand-ins for
 * helm, crane, skopeo, docker and curl on PATH that log what they were asked and
 * write what the real ones would. Nothing here reaches a registry. The
 * names it pushes are the names global.imageRegistry builds (the chart's
 * global-image-registry_test.yaml), so a mirror this script fills is one the
 * chart reads.
 *
 * With --compose (#12978), save writes what a Docker Compose install runs:
 * the images its compose files name and the release's files, as a git
 * repository; load puts them into the server's Docker and, with --install,
 * checks the files out into a new folder. git is the system's own: each
 * test makes a repository with a release's tag to save from (--source).
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const yaml = require("js-yaml");
const {
  withoutRegistryPrefix,
} = require("../../Scripts/Install/ImageRegistry");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const SCRIPT = path.join(REPO_ROOT, "HelmChart", "AirGap", "install.sh");

// What the stand-in `helm template` renders: every form the chart writes an image in.
const RENDERED = [
  "---",
  "# Source: oneuptime/templates/app.yaml",
  "        - image: docker.io/oneuptime/app:TAG",
  "---",
  "# Source: oneuptime/templates/postgresql-statefulset.yaml",
  '        image: "postgres:15"',
  "---",
  "# Source: oneuptime/templates/valkey-statefulset.yaml",
  "        image: 'valkey/valkey:9.1-alpine'",
  "---",
  "# Source: oneuptime/templates/probe.yaml",
  "        - image: docker.io/oneuptime/probe:TAG",
  "---",
  "# Source: oneuptime/templates/worker.yaml",
  "        - image: docker.io/oneuptime/app:TAG",
  "---",
  "# Source: oneuptime/templates/postgresql-cnpg-cluster.yaml",
  '  imageName: "ghcr.io/cloudnative-pg/postgresql:17"',
].join("\n");

/*
 * What it renders for `--show-only templates/cleanup-cron-job.yaml`: the
 * cleanup CronJobs, which run the image of every kubectl Job the chart has.
 * The others (the hook that grows a data volume, the KEDA and CloudNativePG
 * one-pass Job, the database moves) render only against a cluster, so the
 * render above never shows it.
 */
const RENDERED_KUBECTL_JOBS = [
  "---",
  "# Source: oneuptime/templates/cleanup-cron-job.yaml",
  "kind: CronJob",
  '            image: "docker.io/oneuptime/runner:TAG"',
  "---",
  "# Source: oneuptime/templates/cleanup-cron-job.yaml",
  "kind: CronJob",
  '            image: "docker.io/oneuptime/runner:TAG"',
].join("\n");

const scratchDirs = [];

afterAll(() => {
  for (const dir of scratchDirs) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

function scratch() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "air-gap-"));
  scratchDirs.push(dir);
  return dir;
}

/*
 * The system's own tools, less every one that copies images. A GitHub runner,
 * like most machines, has a real docker in /usr/bin, and a PATH that ends in
 * /usr/bin:/bin handed it to the script: "no tool can copy images" found one.
 * Every other tool there is linked in, so the script runs as it would.
 */
const IMAGE_TOOLS = ["crane", "skopeo", "docker", "podman", "nerdctl"];
let systemTools;

function systemToolsWithoutImageTools() {
  if (systemTools) {
    return systemTools;
  }

  systemTools = path.join(scratch(), "system-bin");
  fs.mkdirSync(systemTools);

  /*
   * Kept by name, not by asking the folder: on a merged /usr, /bin and /usr/bin hold the same
   * entries, and fs.existsSync says no for a link whose target is gone (Ubuntu 26.04 ships
   * /usr/bin/grub-ntldr-img that way), so a second look would try to make it again.
   */
  const linked = new Set(IMAGE_TOOLS);

  for (const directory of ["/usr/bin", "/bin"]) {
    for (const name of fs.readdirSync(directory)) {
      if (linked.has(name)) {
        continue;
      }

      linked.add(name);
      fs.symlinkSync(path.join(directory, name), path.join(systemTools, name));
    }
  }

  return systemTools;
}

function writeExecutable(file, body) {
  fs.writeFileSync(file, `#!/usr/bin/env bash\n${body}\n`);
  fs.chmodSync(file, 0o755);
}

/*
 * A folder with stand-ins for the tools asked for, each appending one line
 * per call to calls.log: its name and its arguments. curl is always one, as
 * save downloads diagnose.sh from OneUptime Cloud (#12817): it writes a
 * script, or with options.diagnose "fail" cannot reach the address, or with
 * "page" answers a proxy's sign-in page. No test reaches the internet.
 */
function setUp(tools, options = {}) {
  const dir = scratch();
  const bin = path.join(dir, "bin");
  const log = path.join(dir, "calls.log");
  fs.mkdirSync(bin);
  fs.writeFileSync(log, "");

  const record = `printf '%s' "$(basename "$0")" >> "${log}"; for arg in "$@"; do printf ' %s' "$arg" >> "${log}"; done; printf '\\n' >> "${log}"`;

  writeExecutable(
    path.join(bin, "helm"),
    `${record}
case "$1" in
  pull)
    destination=""; version=""; prov=""
    while [ "$#" -gt 0 ]; do
      case "$1" in
        --destination) destination="$2"; shift 2 ;;
        --version) version="$2"; shift 2 ;;
        --prov) prov=1; shift ;;
        *) shift ;;
      esac
    done
    printf 'chart' > "$destination/oneuptime-$version.tgz"
    if [ -n "$prov" ]; then printf 'signature' > "$destination/oneuptime-$version.tgz.prov"; fi
    ;;
  template)
    tag=""; only=""
    while [ "$#" -gt 0 ]; do
      case "$1" in
        --set) case "$2" in image.tag=*) tag="\${2#image.tag=}" ;; esac; shift 2 ;;
        --show-only) only="$2"; shift 2 ;;
        *) shift ;;
      esac
    done
    if [ "$only" = "templates/cleanup-cron-job.yaml" ]; then
      cat <<'RENDER' | sed "s/TAG/$tag/g"
${RENDERED_KUBECTL_JOBS}
RENDER
    else
      cat <<'RENDER' | sed "s/TAG/$tag/g"
${RENDERED}
RENDER
    fi
    ;;
esac`,
  );

  const diagnoseAnswer =
    {
      fail: 'echo "curl: (6) Could not resolve host: oneuptime.com" >&2; exit 6',
      page: `printf '<html>Sign in to continue</html>' > "$output"`,
    }[options.diagnose] ||
    `printf '#!/usr/bin/env bash\\necho diagnose\\n' > "$output"`;
  writeExecutable(
    path.join(bin, "curl"),
    `${record}
output=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -o) output="$2"; shift 2 ;;
    *) shift ;;
  esac
done
${diagnoseAnswer}`,
  );

  if (tools.includes("crane")) {
    writeExecutable(
      path.join(bin, "crane"),
      `${record}
if [ "$1" = "pull" ]; then for last; do :; done; printf 'image %s' "$4" > "$last"; fi`,
    );
  }

  if (tools.includes("skopeo")) {
    writeExecutable(
      path.join(bin, "skopeo"),
      `${record}
for last; do :; done
case "$last" in
  docker-archive:*) file="\${last#docker-archive:}"; printf 'image' > "\${file%%:*}" ;;
esac`,
    );
  }

  /*
   * docker load answers with the name the archive gives the image: a name
   * with no account under docker.io/library/, as crane can write it.
   */
  if (tools.includes("docker")) {
    writeExecutable(
      path.join(bin, "docker"),
      `${record}
if [ "$1" = "save" ]; then printf 'image %s' "$4" > "$3"; fi
if [ "$1" = "load" ]; then
  reference="$(sed 's/^image //' "$3")"
  case "$reference" in
    */*) echo "Loaded image: $reference" ;;
    *) echo "Loaded image: docker.io/library/$reference" ;;
  esac
fi`,
    );
  }

  return { dir, log };
}

function run(env, args) {
  const result = spawnSync("bash", [SCRIPT, ...args], {
    cwd: env.dir,
    encoding: "utf8",
    env: {
      // Only the stand-ins and the system's own tools: never a real crane or docker.
      PATH: `${path.join(env.dir, "bin")}:${systemToolsWithoutImageTools()}`,
      HOME: env.dir,
    },
  });

  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
    calls: fs
      .readFileSync(env.log, "utf8")
      .split("\n")
      .filter((line) => {
        return line !== "";
      }),
  };
}

function callsOf(result, tool) {
  return result.calls.filter((line) => {
    return line.split(" ")[0] === tool;
  });
}

// git, run by the test itself: never with the repository jest runs in.
function git(cwd, args) {
  const result = spawnSync("git", args, {
    cwd,
    encoding: "utf8",
    env: {
      PATH: process.env.PATH,
      HOME: cwd,
      GIT_AUTHOR_NAME: "OneUptime",
      GIT_AUTHOR_EMAIL: "release@oneuptime.invalid",
      GIT_COMMITTER_NAME: "OneUptime",
      GIT_COMMITTER_EMAIL: "release@oneuptime.invalid",
    },
  });

  if (result.status !== 0) {
    throw new Error(`git ${args.join(" ")} failed: ${result.stderr}`);
  }

  return result.stdout.trim();
}

// What a Docker Compose install's files name its images from (#12978).
const COMPOSE_FILES = [
  "docker-compose.base.yml",
  "docker-compose.yml",
  "docker-compose.scale.yml",
  "docker-compose.low-ram.yml",
];
const RELEASE_FILES = COMPOSE_FILES.concat([
  ".gitignore",
  "config.example.env",
  "Scripts/Install/BackupOffsite.sh",
]);

/*
 * A repository with today's compose files, .gitignore, config.example.env
 * and the off-site backup script, tagged as release <version>: what --source
 * reads in place of GitHub.
 */
function releaseRepository(env, version) {
  const source = path.join(env.dir, "source");

  for (const file of RELEASE_FILES) {
    fs.mkdirSync(path.dirname(path.join(source, file)), { recursive: true });
    fs.copyFileSync(path.join(REPO_ROOT, file), path.join(source, file));
  }
  fs.writeFileSync(
    path.join(source, "package.json"),
    JSON.stringify({ version }),
  );
  git(source, ["-c", "init.defaultBranch=release", "init", "--quiet"]);
  git(source, ["add", "--all"]);
  git(source, ["commit", "--quiet", "--message", `Release ${version}`]);
  git(source, ["tag", version]);

  return source;
}

/*
 * <image> with each ${NAME:-default} in it as installs run it: the default,
 * and each value config.example.env gives NAME, set or in a comment -
 * postgres:15 and postgres:17 for postgres:${POSTGRES_VERSION:-15} (#12893).
 */
function withDefaults(image) {
  const found = /\$\{([A-Za-z_][A-Za-z0-9_]*):-([^}]*)\}/.exec(image);

  if (!found) {
    return [image];
  }

  const template = fs.readFileSync(
    path.join(REPO_ROOT, "config.example.env"),
    "utf8",
  );
  const given = Array.from(
    template.matchAll(
      new RegExp(`^#?[ \\t]*${found[1]}=([A-Za-z0-9._-]+)[ \\t]*$`, "gm"),
    ),
  ).map((match) => {
    return match[1];
  });

  return [found[2]].concat(given).flatMap((value) => {
    return withDefaults(image.replace(found[0], value));
  });
}

/*
 * Every image today's compose files name, as js-yaml reads them, without
 * the ${IMAGE_REGISTRY:+...} in front, with APP_TAG at <tag> and each other
 * ${NAME:-default} as installs run it, and the off-site backup copy's: what
 * save --compose saves, sorted, once each.
 */
function composeImages(tag) {
  const named = COMPOSE_FILES.flatMap((file) => {
    const services =
      yaml.load(fs.readFileSync(path.join(REPO_ROOT, file), "utf8")).services ||
      {};

    return Object.values(services)
      .map((service) => {
        return service && service.image;
      })
      .filter(Boolean);
  }).map((image) => {
    return withoutRegistryPrefix(image).replace("${APP_TAG}", tag);
  });
  const offsite = fs
    .readFileSync(
      path.join(REPO_ROOT, "Scripts", "Install", "BackupOffsite.sh"),
      "utf8",
    )
    .match(/^BACKUP_OFFSITE(?:_OPENSSL)?_IMAGE="([^"]+)"$/gm)
    .map((line) => {
      return line.split('"')[1];
    });

  return [...new Set(named.concat(offsite).flatMap(withDefaults))].sort();
}

// The bundle's files, as SHA256SUMS lists them.
function checksummed(bundle) {
  return fs
    .readFileSync(path.join(bundle, "SHA256SUMS"), "utf8")
    .trim()
    .split("\n")
    .map((line) => {
      return line.split(/\s+/).pop();
    });
}

describe("images", () => {
  test("lists every image the release's chart renders, once each, quotes and all", () => {
    const env = setUp([]);
    const result = run(env, ["images", "--version", "14.0.102"]);

    expect(result.status).toBe(0);
    expect(result.stdout.trim().split("\n")).toEqual([
      "docker.io/oneuptime/app:14.0.102",
      "docker.io/oneuptime/probe:14.0.102",
      "docker.io/oneuptime/runner:14.0.102",
      "ghcr.io/cloudnative-pg/postgresql:17",
      "postgres:15",
      "valkey/valkey:9.1-alpine",
    ]);
  });

  test("lists the image of the chart's kubectl Jobs, which a render of the chart never shows, with the reader's values", () => {
    const env = setUp([]);
    const values = path.join(env.dir, "values.yaml");
    fs.writeFileSync(values, "cronJobs:\n  cleanup:\n    enabled: false\n");

    const result = run(env, [
      "images",
      "--version",
      "14.0.102",
      "--edition",
      "enterprise",
      "--values",
      values,
    ]);
    const templates = callsOf(result, "helm").filter((line) => {
      return line.startsWith("helm template ");
    });
    const kubectlJobs = templates.find((line) => {
      return line.includes("--show-only templates/cleanup-cron-job.yaml");
    });

    expect(result.status).toBe(0);
    expect(templates).toHaveLength(2);
    expect(kubectlJobs).toBeDefined();
    // The release, the edition and the reader's values, as the full render has them.
    expect(kubectlJobs).toContain("--set image.tag=14.0.102");
    expect(kubectlJobs).toContain("--set image.type=enterprise-edition");
    expect(kubectlJobs).toContain(`--values ${values}`);
    // Then the CronJobs on, whatever the values say: after them, so they win.
    expect(
      kubectlJobs.indexOf("--set cronJobs.cleanup.enabled=true"),
    ).toBeGreaterThan(kubectlJobs.indexOf(`--values ${values}`));
    expect(
      kubectlJobs.indexOf("--set deployment.disableDeployments=false"),
    ).toBeGreaterThan(kubectlJobs.indexOf(`--values ${values}`));
    expect(result.stdout.trim().split("\n")).toContain(
      "docker.io/oneuptime/runner:14.0.102",
    );
  });

  test("downloads the release's chart, with its signature, from the Helm repository", () => {
    const env = setUp([]);
    const result = run(env, ["images", "--version", "14.0.102"]);

    expect(callsOf(result, "helm")[0]).toBe(
      "helm pull oneuptime --repo https://helm-chart.oneuptime.com --version 14.0.102 --destination " +
        callsOf(result, "helm")[0].split("--destination ")[1].split(" ")[0] +
        " --prov",
    );
  });

  test("renders the release's tag, the edition and the reader's values", () => {
    const env = setUp([]);
    const values = path.join(env.dir, "values.yaml");
    fs.writeFileSync(values, "pgbouncer:\n  enabled: true\n");

    const result = run(env, [
      "images",
      "--version",
      "14.0.102",
      "--edition",
      "enterprise",
      "--values",
      values,
    ]);
    const template = callsOf(result, "helm").find((line) => {
      return line.startsWith("helm template ");
    });

    expect(result.status).toBe(0);
    expect(template).toContain("--set image.tag=14.0.102");
    expect(template).toContain("--set image.type=enterprise-edition");
    expect(template).toContain(`--values ${values}`);
  });

  test("needs a release: a moving tag is no air-gapped install", () => {
    const env = setUp([]);
    const result = run(env, ["images"]);

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("images needs --version");
    expect(result.calls).toEqual([]);
  });

  test("refuses what is not a release, before anything runs", () => {
    const env = setUp([]);
    const result = run(env, ["images", "--version", "14.0.102;rm -rf /"]);

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("is not a release");
    expect(result.calls).toEqual([]);
  });
});

describe("save", () => {
  test("writes every image, the chart and its signature, and a checksum for each file", () => {
    const env = setUp(["crane"]);
    const result = run(env, ["save", "--version", "14.0.102"]);
    const bundle = path.join(env.dir, "oneuptime-air-gap-14.0.102");

    expect(result.status).toBe(0);
    expect(
      fs
        .readFileSync(path.join(bundle, "images.txt"), "utf8")
        .trim()
        .split("\n"),
    ).toEqual([
      "images/docker.io_oneuptime_app_14.0.102.tar docker.io/oneuptime/app:14.0.102",
      "images/docker.io_oneuptime_probe_14.0.102.tar docker.io/oneuptime/probe:14.0.102",
      "images/docker.io_oneuptime_runner_14.0.102.tar docker.io/oneuptime/runner:14.0.102",
      "images/ghcr.io_cloudnative-pg_postgresql_17.tar ghcr.io/cloudnative-pg/postgresql:17",
      "images/postgres_15.tar postgres:15",
      "images/valkey_valkey_9.1-alpine.tar valkey/valkey:9.1-alpine",
    ]);
    for (const file of fs.readdirSync(path.join(bundle, "images"))) {
      expect(
        fs.statSync(path.join(bundle, "images", file)).size,
      ).toBeGreaterThan(0);
    }
    expect(
      fs.existsSync(path.join(bundle, "chart", "oneuptime-14.0.102.tgz")),
    ).toBe(true);
    expect(
      fs.existsSync(path.join(bundle, "chart", "oneuptime-14.0.102.tgz.prov")),
    ).toBe(true);
    expect(fs.readFileSync(path.join(bundle, "bundle.env"), "utf8")).toBe(
      "VERSION=14.0.102\nEDITION=community\nPLATFORM=linux/amd64\nCHART=chart/oneuptime-14.0.102.tgz\n",
    );

    const sums = fs
      .readFileSync(path.join(bundle, "SHA256SUMS"), "utf8")
      .trim()
      .split("\n")
      .map((line) => {
        return line.split(/\s+/).pop();
      });
    expect(sums).toEqual(
      expect.arrayContaining([
        "bundle.env",
        "images.txt",
        "chart/oneuptime-14.0.102.tgz",
        "chart/oneuptime-14.0.102.tgz.prov",
        "images/postgres_15.tar",
        "diagnose.sh",
      ]),
    );
    // Six images, the chart and its signature, images.txt, bundle.env and diagnose.sh.
    expect(sums).toHaveLength(11);
    expect(sums).not.toContain("SHA256SUMS");
  });

  test("downloads diagnose.sh, which checks the install inside the gap, from OneUptime Cloud", () => {
    const env = setUp(["crane"]);
    const result = run(env, ["save", "--version", "14.0.102"]);
    const diagnose = path.join(
      env.dir,
      "oneuptime-air-gap-14.0.102",
      "diagnose.sh",
    );

    expect(result.status).toBe(0);
    expect(callsOf(result, "curl")).toEqual([
      "curl -fsSL https://oneuptime.com/install/diagnose -o oneuptime-air-gap-14.0.102/diagnose.sh",
    ]);
    expect(fs.readFileSync(diagnose, "utf8")).toBe(
      "#!/usr/bin/env bash\necho diagnose\n",
    );
    // Run as it is, inside the gap.
    expect(fs.statSync(diagnose).mode & 0o111).not.toBe(0);
    expect(result.stderr).toContain(
      "Once the chart runs, check the install with:\n  bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace <namespace>\n",
    );
  });

  test.each([
    ["cannot reach OneUptime Cloud", "fail"],
    ["gets a proxy's page in its place", "page"],
  ])(
    "saves the bundle without diagnose.sh when it %s, and says so",
    (_case, diagnose) => {
      const env = setUp(["crane"], { diagnose });
      const result = run(env, ["save", "--version", "14.0.102"]);
      const bundle = path.join(env.dir, "oneuptime-air-gap-14.0.102");
      const sums = fs.readFileSync(path.join(bundle, "SHA256SUMS"), "utf8");

      expect(result.status).toBe(0);
      expect(fs.existsSync(path.join(bundle, "diagnose.sh"))).toBe(false);
      expect(result.stderr).toContain(
        "Could not download diagnose.sh from https://oneuptime.com/install/diagnose, so the bundle has none.",
      );
      expect(result.stderr).not.toContain("check the install with");
      expect(sums).not.toContain("diagnose.sh");
      // The bundle as it is without it: six images, the chart and its signature, images.txt and bundle.env.
      expect(sums.trim().split("\n")).toHaveLength(10);
    },
  );

  test("pulls each image for the platform asked for (crane)", () => {
    const env = setUp(["crane"]);
    const result = run(env, [
      "save",
      "--version",
      "14.0.102",
      "--platform",
      "linux/arm64",
    ]);

    expect(result.status).toBe(0);
    expect(callsOf(result, "crane")).toContain(
      "crane pull --platform linux/arm64 postgres:15 oneuptime-air-gap-14.0.102/images/postgres_15.tar",
    );
    expect(callsOf(result, "crane")).toHaveLength(6);
  });

  test("pulls and saves each image with docker, for the platform asked for", () => {
    const env = setUp(["docker"]);
    const result = run(env, [
      "save",
      "--version",
      "14.0.102",
      "--output",
      "bundle",
    ]);

    expect(result.status).toBe(0);
    expect(callsOf(result, "docker")).toEqual(
      expect.arrayContaining([
        "docker pull --platform linux/amd64 postgres:15",
        "docker save --output bundle/images/postgres_15.tar postgres:15",
      ]),
    );
  });

  test("copies each image with skopeo, naming the OS, the architecture and a variant", () => {
    const env = setUp(["skopeo"]);
    const result = run(env, [
      "save",
      "--version",
      "14.0.102",
      "--platform",
      "linux/arm/v7",
    ]);

    expect(result.status).toBe(0);
    expect(callsOf(result, "skopeo")).toContain(
      "skopeo copy --override-os linux --override-arch arm --override-variant v7 docker://postgres:15 docker-archive:oneuptime-air-gap-14.0.102/images/postgres_15.tar:postgres:15",
    );
  });

  test("uses crane before skopeo before docker, and says which", () => {
    const env = setUp(["crane", "skopeo", "docker"]);
    const result = run(env, ["save", "--version", "14.0.102"]);

    expect(result.status).toBe(0);
    expect(result.stderr).toContain("Copying images with crane.");
    expect(callsOf(result, "skopeo")).toEqual([]);
    expect(callsOf(result, "docker")).toEqual([]);
  });

  test("stops before writing anything when no tool can copy images", () => {
    const env = setUp([]);
    const result = run(env, ["save", "--version", "14.0.102"]);

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("found none of crane, skopeo or docker");
    expect(
      fs.existsSync(path.join(env.dir, "oneuptime-air-gap-14.0.102")),
    ).toBe(false);
  });

  test("never writes over a bundle that is already there", () => {
    const env = setUp(["crane"]);
    fs.mkdirSync(path.join(env.dir, "bundle"));
    fs.writeFileSync(path.join(env.dir, "bundle", "keep.txt"), "keep");

    const result = run(env, [
      "save",
      "--version",
      "14.0.102",
      "--output",
      "bundle",
    ]);

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("already exists and is not empty");
    expect(callsOf(result, "crane")).toEqual([]);
  });
});

describe("push", () => {
  function saved(tools) {
    const env = setUp(tools);
    const save = run(env, [
      "save",
      "--version",
      "14.0.102",
      "--output",
      "bundle",
    ]);
    expect(save.status).toBe(0);
    fs.writeFileSync(env.log, "");
    return env;
  }

  test("pushes every image under the reader's registry, by the name global.imageRegistry reads", () => {
    const env = saved(["crane"]);
    const result = run(env, [
      "push",
      "--bundle",
      "bundle",
      "--registry",
      "registry.example.com/",
    ]);

    expect(result.status).toBe(0);
    expect(callsOf(result, "crane")).toEqual([
      "crane push bundle/images/docker.io_oneuptime_app_14.0.102.tar registry.example.com/oneuptime/app:14.0.102",
      "crane push bundle/images/docker.io_oneuptime_probe_14.0.102.tar registry.example.com/oneuptime/probe:14.0.102",
      // The chart's kubectl Jobs' image, where global.imageRegistry moves it.
      "crane push bundle/images/docker.io_oneuptime_runner_14.0.102.tar registry.example.com/oneuptime/runner:14.0.102",
      "crane push bundle/images/ghcr.io_cloudnative-pg_postgresql_17.tar registry.example.com/cloudnative-pg/postgresql:17",
      "crane push bundle/images/postgres_15.tar registry.example.com/postgres:15",
      "crane push bundle/images/valkey_valkey_9.1-alpine.tar registry.example.com/valkey/valkey:9.1-alpine",
    ]);
  });

  test("prints the values that point the chart at the registry, and the images those values do not move", () => {
    const env = saved(["crane"]);
    const result = run(env, [
      "push",
      "--bundle",
      "bundle",
      "--registry",
      "registry.example.com",
    ]);

    expect(result.stdout).toBe(
      'global:\n  imageRegistry: registry.example.com\nimage:\n  tag: "14.0.102"\n',
    );
    const moved = result.stderr.split("name a registry of their own")[1];
    expect(moved).toBeDefined();
    expect(moved).toContain(
      "registry.example.com/cloudnative-pg/postgresql:17",
    );
    // Docker Hub's images are what global.imageRegistry moves: none is listed.
    expect(moved).not.toContain("registry.example.com/postgres:15");
    expect(moved).not.toContain("registry.example.com/oneuptime/app:14.0.102");
  });

  test("names the Enterprise Edition in the values for an enterprise bundle", () => {
    const env = setUp(["crane"]);
    expect(
      run(env, [
        "save",
        "--version",
        "14.0.102",
        "--edition",
        "enterprise",
        "--output",
        "bundle",
      ]).status,
    ).toBe(0);

    const result = run(env, [
      "push",
      "--bundle",
      "bundle",
      "--registry",
      "registry.example.com",
    ]);

    expect(result.stdout).toContain("  type: enterprise-edition\n");
  });

  test("loads, tags and pushes each image with docker", () => {
    const env = saved(["docker"]);
    const result = run(env, [
      "push",
      "--bundle",
      "bundle",
      "--registry",
      "registry.example.com",
    ]);

    expect(result.status).toBe(0);
    expect(callsOf(result, "docker")).toEqual(
      expect.arrayContaining([
        "docker load --input bundle/images/postgres_15.tar",
        "docker tag postgres:15 registry.example.com/postgres:15",
        "docker push registry.example.com/postgres:15",
      ]),
    );
  });

  test("lets crane and skopeo reach a registry they do not trust only when asked", () => {
    const crane = saved(["crane"]);
    expect(
      callsOf(
        run(crane, [
          "push",
          "--bundle",
          "bundle",
          "--registry",
          "registry.example.com",
          "--insecure",
        ]),
        "crane",
      )[0],
    ).toMatch(/^crane push --insecure /);

    const skopeo = saved(["skopeo"]);
    const pushed = callsOf(
      run(skopeo, [
        "push",
        "--bundle",
        "bundle",
        "--registry",
        "registry.example.com",
        "--insecure",
      ]),
      "skopeo",
    );
    expect(pushed[0]).toMatch(
      /^skopeo copy --dest-tls-verify=false docker-archive:bundle\/images\//,
    );
  });

  test("pushes nothing when a file no longer matches its checksum", () => {
    const env = saved(["crane"]);
    fs.appendFileSync(
      path.join(env.dir, "bundle", "images", "postgres_15.tar"),
      "changed",
    );

    const result = run(env, [
      "push",
      "--bundle",
      "bundle",
      "--registry",
      "registry.example.com",
    ]);

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("does not match SHA256SUMS");
    expect(callsOf(result, "crane")).toEqual([]);
  });

  test("refuses a folder save did not write", () => {
    const env = setUp(["crane"]);
    fs.mkdirSync(path.join(env.dir, "bundle"));

    const result = run(env, [
      "push",
      "--bundle",
      "bundle",
      "--registry",
      "registry.example.com",
    ]);

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("is not a folder save wrote");
  });

  test("needs the registry to push to", () => {
    const env = saved(["crane"]);
    const result = run(env, ["push", "--bundle", "bundle"]);

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("push needs --registry");
  });
});

describe("--compose: what a Docker Compose install runs (#12978)", () => {
  test("images lists every image the release's compose files name, the datastores' too, once each, without IMAGE_REGISTRY and at the release's tag", () => {
    const env = setUp([]);
    const source = releaseRepository(env, "14.0.102");
    const result = run(env, [
      "images",
      "--compose",
      "--version",
      "14.0.102",
      "--source",
      source,
    ]);

    expect(result.status).toBe(0);
    expect(result.stdout.trim().split("\n")).toEqual(composeImages("14.0.102"));
    expect(result.stdout).toContain("oneuptime/app:14.0.102\n");
    expect(result.stdout).toContain("postgres:15\n");
    /*
     * postgres:${POSTGRES_VERSION:-15}: 15 for an install made before it,
     * and 17, which npm start sets for a new one and npm run
     * upgrade-postgres moves an older one to (#12893).
     */
    expect(result.stdout).toContain("postgres:17\n");
    expect(result.stdout).not.toContain("$");
    expect(result.stdout).not.toContain("IMAGE_REGISTRY");
    // The compose files name every image: no chart is read.
    expect(callsOf(result, "helm")).toEqual([]);
  });

  test("the Enterprise Edition's images are OneUptime's own at enterprise-<version>, as APP_TAG names them; the datastores' stay", () => {
    const env = setUp([]);
    const source = releaseRepository(env, "14.0.102");
    const result = run(env, [
      "images",
      "--compose",
      "--version",
      "14.0.102",
      "--edition",
      "enterprise",
      "--source",
      source,
    ]);

    expect(result.status).toBe(0);
    expect(result.stdout.trim().split("\n")).toEqual(
      composeImages("enterprise-14.0.102"),
    );
    expect(result.stdout).toContain("oneuptime/app:enterprise-14.0.102\n");
    expect(result.stdout).toContain("postgres:15\n");
  });

  test("without --source, the release's files come from its tag on GitHub, where the Docker Compose guide clones them from", () => {
    const script = fs.readFileSync(SCRIPT, "utf8");
    const guide = fs.readFileSync(
      path.join(
        REPO_ROOT,
        "packages/App/FeatureSet/Docs/Content/en/installation/docker-compose.md",
      ),
      "utf8",
    );

    expect(script).toContain(
      'GIT_REPOSITORY="https://github.com/OneUptime/oneuptime.git"',
    );
    expect(guide).toContain("https://github.com/OneUptime/oneuptime.git");
  });

  test("save writes every image, the release's files as a git repository at its tag, and a checksum for each file", () => {
    const env = setUp(["crane"]);
    const source = releaseRepository(env, "14.0.102");
    const result = run(env, [
      "save",
      "--compose",
      "--version",
      "14.0.102",
      "--source",
      source,
    ]);
    const bundle = path.join(env.dir, "oneuptime-air-gap-14.0.102");
    const images = composeImages("14.0.102");

    expect(result.status).toBe(0);
    expect(
      fs
        .readFileSync(path.join(bundle, "images.txt"), "utf8")
        .trim()
        .split("\n"),
    ).toEqual(
      images.map((image) => {
        return `images/${image.replace(/[/:@]/g, "_")}.tar ${image}`;
      }),
    );
    expect(callsOf(result, "crane")).toContain(
      `crane pull --platform linux/amd64 oneuptime/app:14.0.102 oneuptime-air-gap-14.0.102/images/oneuptime_app_14.0.102.tar`,
    );
    expect(fs.readFileSync(path.join(bundle, "bundle.env"), "utf8")).toBe(
      [
        "VERSION=14.0.102",
        "EDITION=community",
        "PLATFORM=linux/amd64",
        "TARGET=compose",
        "APP_TAG=14.0.102",
        "FILES=files/oneuptime.git",
        "",
      ].join("\n"),
    );

    // The release's commit, and nothing of where it was fetched from.
    const repository = path.join(bundle, "files", "oneuptime.git");
    expect(git(repository, ["rev-parse", "refs/tags/14.0.102^{commit}"])).toBe(
      git(source, ["rev-parse", "14.0.102^{commit}"]),
    );
    expect(
      git(repository, ["show", "refs/tags/14.0.102:docker-compose.yml"]),
    ).toBe(
      fs
        .readFileSync(path.join(REPO_ROOT, "docker-compose.yml"), "utf8")
        .trim(),
    );
    expect(fs.existsSync(path.join(repository, "FETCH_HEAD"))).toBe(false);
    expect(fs.existsSync(path.join(repository, "hooks"))).toBe(false);

    const sums = checksummed(bundle);
    expect(sums).toEqual(
      expect.arrayContaining([
        "bundle.env",
        "images.txt",
        "images/postgres_15.tar",
        "images/oneuptime_app_14.0.102.tar",
        "files/oneuptime.git/HEAD",
      ]),
    );
    expect(
      sums.filter((file) => {
        return file.startsWith("images/");
      }),
    ).toHaveLength(images.length);
    expect(sums).not.toContain("SHA256SUMS");
    // Docker Compose needs neither the chart nor diagnose.sh, which checks a Helm install.
    expect(callsOf(result, "helm")).toEqual([]);
    expect(callsOf(result, "curl")).toEqual([]);
    expect(fs.existsSync(path.join(bundle, "chart"))).toBe(false);
    expect(result.stderr).toContain(
      "bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime",
    );
    expect(result.stderr).toContain(
      "ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run update",
    );
  });

  test("save names the Enterprise Edition's tag in bundle.env, as APP_TAG takes it", () => {
    const env = setUp(["crane"]);
    const source = releaseRepository(env, "14.0.102");
    const result = run(env, [
      "save",
      "--compose",
      "--version",
      "14.0.102",
      "--edition",
      "enterprise",
      "--source",
      source,
      "--output",
      "bundle",
    ]);

    expect(result.status).toBe(0);
    expect(
      fs.readFileSync(path.join(env.dir, "bundle", "bundle.env"), "utf8"),
    ).toContain(
      "EDITION=enterprise\nPLATFORM=linux/amd64\nTARGET=compose\nAPP_TAG=enterprise-14.0.102\n",
    );
  });

  test("save stops, writing no image, when the release has no tag where its files come from", () => {
    const env = setUp(["crane"]);
    const source = releaseRepository(env, "14.0.102");
    const result = run(env, [
      "save",
      "--compose",
      "--version",
      "14.0.103",
      "--source",
      source,
    ]);

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain(
      `git could not fetch the tag 14.0.103 from ${source}`,
    );
    expect(callsOf(result, "crane")).toEqual([]);
  });

  test.each([
    [["--chart", "chart.tgz"], "--chart and --values are for the Helm chart"],
    [
      ["--values", "values.yaml"],
      "--chart and --values are for the Helm chart",
    ],
  ])("save refuses %j: the compose files name every image", (extra, said) => {
    const env = setUp(["crane"]);
    fs.writeFileSync(path.join(env.dir, "values.yaml"), "a: 1\n");
    const result = run(
      env,
      ["save", "--compose", "--version", "14.0.102"].concat(extra),
    );

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain(said);
    expect(result.calls).toEqual([]);
  });

  test("--source is for --compose", () => {
    const env = setUp(["crane"]);
    const result = run(env, [
      "save",
      "--version",
      "14.0.102",
      "--source",
      "somewhere",
    ]);

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("--source is for --compose");
    expect(result.calls).toEqual([]);
  });
});

describe("load: a Docker Compose bundle, inside the gap (#12978)", () => {
  function savedCompose(edition) {
    const env = setUp(["crane", "docker"]);
    const source = releaseRepository(env, "14.0.102");
    const save = run(
      env,
      [
        "save",
        "--compose",
        "--version",
        "14.0.102",
        "--source",
        source,
        "--output",
        "bundle",
        "--tool",
        "crane",
      ].concat(edition ? ["--edition", edition] : []),
    );
    expect(save.status).toBe(0);
    fs.writeFileSync(env.log, "");
    return { env, source };
  }

  test("checks the checksums, then loads every image into Docker under the name Docker Compose runs it by", () => {
    const { env } = savedCompose();
    const result = run(env, ["load", "--bundle", "bundle"]);
    const images = composeImages("14.0.102");

    expect(result.status).toBe(0);
    expect(
      callsOf(result, "docker").filter((line) => {
        return line.startsWith("docker load ");
      }),
    ).toEqual(
      images.map((image) => {
        return `docker load --input bundle/images/${image.replace(/[/:@]/g, "_")}.tar`;
      }),
    );
    // docker.io/library/postgres:15, as the archive named it, is postgres:15 too.
    expect(callsOf(result, "docker")).toContain(
      "docker tag docker.io/library/postgres:15 postgres:15",
    );
    expect(callsOf(result, "docker")).not.toContain(
      "docker tag oneuptime/app:14.0.102 oneuptime/app:14.0.102",
    );
    expect(result.stderr).toContain(
      `Loaded ${images.length} images of OneUptime 14.0.102 into Docker.`,
    );
    expect(result.stderr).toContain(
      `ONEUPTIME_UPDATE_BUNDLE=${path.join(env.dir, "bundle")} npm run update`,
    );
    // Nothing reaches a registry.
    expect(
      callsOf(result, "docker").filter((line) => {
        return /^docker (pull|push) /.test(line);
      }),
    ).toEqual([]);
  });

  test("with --install, checks the release's files out into a new folder, with config.env at the release's APP_TAG", () => {
    const { env, source } = savedCompose("enterprise");
    const result = run(env, [
      "load",
      "--bundle",
      "bundle",
      "--install",
      "oneuptime",
    ]);
    const install = path.join(env.dir, "oneuptime");

    expect(result.status).toBe(0);
    expect(git(install, ["rev-parse", "HEAD"])).toBe(
      git(source, ["rev-parse", "14.0.102^{commit}"]),
    );
    expect(git(install, ["status", "--porcelain"])).toBe("");
    // The next release comes from GitHub, or from its own bundle.
    expect(git(install, ["remote", "get-url", "origin"])).toBe(
      "https://github.com/OneUptime/oneuptime.git",
    );

    const config = fs.readFileSync(path.join(install, "config.env"), "utf8");
    expect(config).toContain("\nAPP_TAG=enterprise-14.0.102\n");
    expect(
      config.replace("\nAPP_TAG=enterprise-14.0.102\n", "\nAPP_TAG=release\n"),
    ).toBe(fs.readFileSync(path.join(REPO_ROOT, "config.example.env"), "utf8"));
    // It holds every password and key: private, as npm start makes it.
    expect(fs.statSync(path.join(install, "config.env")).mode & 0o077).toBe(0);
    expect(result.stderr).toContain("cd oneuptime && npm start");
  });

  test("loads nothing when a file no longer matches its checksum", () => {
    const { env } = savedCompose();
    fs.appendFileSync(
      path.join(env.dir, "bundle", "images", "postgres_15.tar"),
      "changed",
    );

    const result = run(env, ["load", "--bundle", "bundle"]);

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain("does not match SHA256SUMS");
    expect(callsOf(result, "docker")).toEqual([]);
  });

  test("checks nothing out over a folder that is not empty, and loads nothing", () => {
    const { env } = savedCompose();
    fs.mkdirSync(path.join(env.dir, "oneuptime"));
    fs.writeFileSync(path.join(env.dir, "oneuptime", "config.env"), "keep");

    const result = run(env, [
      "load",
      "--bundle",
      "bundle",
      "--install",
      "oneuptime",
    ]);

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain(
      "oneuptime already exists and is not empty",
    );
    expect(result.stderr).toContain("ONEUPTIME_UPDATE_BUNDLE=");
    expect(callsOf(result, "docker")).toEqual([]);
    expect(
      fs.readFileSync(path.join(env.dir, "oneuptime", "config.env"), "utf8"),
    ).toBe("keep");
  });

  test("refuses a bundle of the Helm chart's images, saying what to do with it", () => {
    const env = setUp(["crane", "docker"]);
    expect(
      run(env, ["save", "--version", "14.0.102", "--output", "bundle"]).status,
    ).toBe(0);
    fs.writeFileSync(env.log, "");

    const result = run(env, ["load", "--bundle", "bundle"]);

    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain(
      "holds what the Helm chart runs, not Docker Compose",
    );
    expect(callsOf(result, "docker")).toEqual([]);
  });

  test("push puts a Docker Compose bundle's images in a registry, under the names IMAGE_REGISTRY reads, and prints the line for config.env", () => {
    const { env } = savedCompose();
    const result = run(env, [
      "push",
      "--bundle",
      "bundle",
      "--registry",
      "registry.example.com",
      "--tool",
      "crane",
    ]);

    expect(result.status).toBe(0);
    expect(callsOf(result, "crane")).toContain(
      "crane push bundle/images/postgres_15.tar registry.example.com/postgres:15",
    );
    expect(callsOf(result, "crane")).toContain(
      "crane push bundle/images/oneuptime_app_14.0.102.tar registry.example.com/oneuptime/app:14.0.102",
    );
    expect(result.stdout).toBe("IMAGE_REGISTRY=registry.example.com\n");
  });
});
