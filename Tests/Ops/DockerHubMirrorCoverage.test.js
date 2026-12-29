"use strict";

/**
 * The test jobs pull Docker Hub images through mirror.gcr.io.
 *
 * Common Test, App Test, the Enterprise Edition and Ops Config tests, Postgres
 * Schema Drift and Terraform Provider E2E pull postgres, valkey and clickhouse
 * from Docker Hub, without an account. On 2026-10-09 (~21:26 UTC, fb78dc289a)
 * Docker Hub's token service timed out and answered "unauthenticated pull rate
 * limit" to every one of those pulls, and all of those jobs failed before
 * running a test.
 *
 * .github/actions/docker-hub-mirror adds mirror.gcr.io to the runner's Docker
 * daemon (Scripts/GHA/use_docker_hub_mirror.sh), with Docker Hub still behind
 * it. It only helps a job that runs it before its first pull, and nothing at
 * runtime notices a job that does not: the pull just goes back to Docker Hub.
 *
 * It is also only for jobs that pull other people's images. A registry mirror
 * answers for a tag with whatever image it holds under that tag, and the
 * daemon takes that answer without asking Docker Hub. The e2e jobs of
 * test-release.yaml and release.yml pull OneUptime's own images from Docker
 * Hub under tags every main push or release pushes again
 * (oneuptime/app:enterprise-<version>-test, ...): through a mirror holding an
 * older image under the same tag, they would test that older image and pass.
 *
 * So this suite holds
 *
 *   - every job that sets up the test services (packages/Common/test-setup.sh,
 *     which pulls postgres and valkey) to running the action after its
 *     checkout and before that step;
 *   - each job of MIRRORED_JOBS to running it before the first step that can
 *     pull from Docker Hub, and no other job to running it at all;
 *   - every service container in every workflow to naming its registry: the
 *     runner pulls those before the first step, so the daemon's mirror never
 *     applies to them, and a bare "postgres:15" is an anonymous Docker Hub pull;
 *   - every job container (a job that runs in an image, as the browser jobs
 *     run in Playwright's) to naming its registry too, for the same reason;
 *   - the Helm chart's KinD install (test-release.yaml's test-helm-chart) to
 *     pulling its datastores from mirror.gcr.io: the cluster's containerd
 *     pulls them, past the daemon's mirror;
 *   - the action to running the script, so the two cannot drift apart.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const { stepCommand } = require("./Utils/WorkflowStep");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const WORKFLOWS_DIR = ".github/workflows";
const MIRROR_ACTION = "./.github/actions/docker-hub-mirror";
const MIRROR_ACTION_FILE = ".github/actions/docker-hub-mirror/action.yml";
const MIRROR_SCRIPT = "Scripts/GHA/use_docker_hub_mirror.sh";

/*
 * The jobs that run the mirror action, "<workflow file>: <job id>", and what
 * their first step that can pull from Docker Hub runs. Every image these jobs
 * pull from Docker Hub by tag is a third party's (postgres, valkey,
 * clickhouse, the OpenTelemetry collector, OBI); add a job here only if that
 * holds for it too. One of OneUptime's images pulled by its digest is fine: a
 * mirror cannot answer a digest with any other image.
 */
const MIRRORED_JOBS = {
  // test-setup.sh starts postgres and valkey.
  "test.common.yaml: test": "test-setup.sh",
  "test.ee.yaml: test": "test-setup.sh",
  "test.app.yaml: test": "test-setup.sh",
  // Seeds public.ecr.aws's node image, from Docker Hub when ECR will not
  // serve it; the collector, OBI and VMware install tests pull after it.
  "test.ops.yaml: test": "warm_base_images.sh",
  // The same warm-up, then the ingress's nginx, the official images of the
  // proxies, and the distributions whose packages it installs them from
  // (ProxyRecipes.test.js).
  "test.proxy-recipes.yaml: test": "warm_base_images.sh",
  // The same warm-up, then `npm run dev` brings up postgres, valkey and
  // clickhouse (app and ingress are built from source).
  "terraform-provider-e2e.yml: terraform-e2e-tests": "warm_base_images.sh",
  // The same warm-up and stack, then kind's node image and the registry the
  // Crossplane provider's package is installed from (packages/E2E/Crossplane).
  "crossplane-provider.yml: crossplane-e2e": "warm_base_images.sh",
  // The same warm-up, then the ingress image's base stage is built FROM
  // nginx (NginxImageTestsInCi.test.js).
  "test.nginx.yaml: image": "warm_base_images.sh",
  // The same warm-up, then the App image it builds is started with the
  // postgres, valkey and clickhouse docker-compose.yml runs
  // (AppImageRuntime.test.js).
  "build.yml: docker-build-app": "warm_base_images.sh",
  // Built for the Vulnerability gate: the ingress image FROM nginx, and the
  // Docker and Podman agents FROM the OpenTelemetry collector, all on Docker
  // Hub. The warm-up is the first step that can pull.
  "build.yml: docker-build-nginx": "warm_base_images.sh",
  "build.yml: docker-build-docker-agent": "warm_base_images.sh",
  "build.yml: docker-build-podman-agent": "warm_base_images.sh",
  // Pulls the release the Iron Bank project pins, by digest, then Grype,
  // Trivy, ClamAV and the datastores AppImageRuntime.test.js starts.
  "iron-bank.yml: preflight": "fetch_resources.sh",
  // Pulls the releases all four projects pin, by digest, then the cluster's
  // node image (iron-bank-install.sh).
  "iron-bank.yml: install": "fetch_resources.sh",
  // Builds the ingress image, FROM nginx, and runs its certificate sidecar
  // against a stand-in for the app (check_image_ingress_certificates.py).
  "rust.yml: image-ingress-certificates":
    "docker build -f packages/Nginx/Dockerfile.tpl",
  // kind's node image, by its digest, is all its daemon pulls: the KinD
  // cluster pulls OneUptime's images from ghcr.io, and the datastores'
  // (HelmChart/Tests/ci-values.yaml, held below) and Envoy Gateway's from
  // mirror.gcr.io itself.
  "test-release.yaml: test-helm-chart": "index.sh",
  // kind's node image, by its digest, and the OpenTelemetry collector the
  // Kubernetes agent's image is built FROM (suites/cost-engine-metrics.sh).
  // The cluster pulls the datastores of suites/container-hardening.sh from
  // mirror.gcr.io itself (ci-values.yaml).
  "common-jobs.yaml: helm-test": "HelmChart/Tests/run.sh",
  // Pulls kind's node image, by its digest, and every image of the agent
  // chart's render (the OpenTelemetry collector, OBI and the profiler) and of
  // the test's apps, all third parties', then loads them into the cluster.
  "test.kubernetes-agent-ebpf-e2e.yaml: e2e": "agent-ebpf-e2e/run.sh",
  // OpenStack E2E's rigs (#14576). Every image they run from Docker Hub is a
  // third party's: RabbitMQ, MariaDB, Memcached, HAProxy, Ubuntu, curl and
  // the OpenTelemetry collector. OneUptime itself is fake-oneuptime.py, and
  // the jobs that start a real one (live-oneuptime, whole-path,
  // status-pages-live) pull through pull_compose_images.sh instead, below.
  // The jobs on DevStack run the action once DevStack, which can stop or
  // remove Docker, is done.
  "test.openstack-e2e.yaml: record-control-plane": "control-plane-clusters.sh",
  "test.openstack-e2e.yaml: record": "quota-record.sh",
  "test.openstack-e2e.yaml: record-usage": "start-agent.sh",
  "test.openstack-e2e.yaml: record-capacity": "start-agent.sh",
  "test.openstack-e2e.yaml: record-services": "start-agent.sh",
  "test.openstack-e2e.yaml: agent-install": "agent-install.sh",
  // Kolla's own images come from quay.io, and OpenStack-Ansible runs none.
  "test.openstack-e2e.yaml: follow-kolla-guide": "kolla-guide.sh prepare",
  "test.openstack-e2e.yaml: follow-osa-guide": "osa-guide.sh prepare",
  // Runs every collector config in OpenTelemetry's collector image.
  "test.openstack-e2e.yaml: validate-collector-configs":
    "validate-collector-configs.sh",
};

/*
 * The values the Helm chart's KinD install (HelmChart/Tests/index.sh) runs
 * with, and the datastore images in them: the cluster's own containerd pulls
 * these, which the daemon's mirror does not reach, so they name mirror.gcr.io.
 */
const KIND_INSTALL_VALUES = "HelmChart/Tests/ci-values.yaml";
const KIND_INSTALL_DATASTORES = ["postgresql", "clickhouse", "valkey"];

/*
 * Registries a service container may name. A bare name or a docker.io one is
 * an anonymous Docker Hub pull before any step runs.
 */
const SERVICE_REGISTRIES = ["mirror.gcr.io/", "ghcr.io/", "public.ecr.aws/"];

/*
 * Registries a job container may name: those, and Microsoft's, where
 * Playwright publishes the image the browser jobs run in.
 */
const JOB_CONTAINER_REGISTRIES = [...SERVICE_REGISTRIES, "mcr.microsoft.com/"];

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

function workflowFiles() {
  return fs
    .readdirSync(path.join(REPO_ROOT, WORKFLOWS_DIR))
    .filter((name) => {
      return name.endsWith(".yml") || name.endsWith(".yaml");
    })
    .sort();
}

function jobsOf(file) {
  const workflow = yaml.load(read(path.join(WORKFLOWS_DIR, file))) || {};
  return Object.entries(workflow.jobs || {});
}

function allJobs() {
  const jobs = [];
  for (const file of workflowFiles()) {
    for (const [jobId, job] of jobsOf(file)) {
      jobs.push({ key: `${file}: ${jobId}`, steps: job.steps || [], job });
    }
  }
  return jobs;
}

function stepLabel(step) {
  return step.name || step.uses || stepCommand(step).split("\n")[0];
}

function isCheckout(step) {
  return (
    typeof step.uses === "string" && step.uses.startsWith("actions/checkout@")
  );
}

function isMirror(step) {
  return step.uses === MIRROR_ACTION;
}

/*
 * Index of the first step of the job matching `matches`, or -1.
 */
function firstStep(steps, matches) {
  return steps.findIndex((step) => {
    return matches(step);
  });
}

function expectMirrorBefore(key, steps, pullIndex) {
  const checkout = firstStep(steps, isCheckout);
  const mirror = firstStep(steps, isMirror);

  expect({
    job: key,
    mirrorStep: mirror >= 0,
  }).toEqual({ job: key, mirrorStep: true });
  // The action runs a script from the repository, so the checkout comes
  // first; and it only helps pulls that come after it.
  expect({ job: key, afterCheckout: mirror > checkout }).toEqual({
    job: key,
    afterCheckout: true,
  });
  expect({
    job: key,
    beforeFirstPull: mirror < pullIndex,
    firstPull: stepLabel(steps[pullIndex]),
  }).toEqual({
    job: key,
    beforeFirstPull: true,
    firstPull: stepLabel(steps[pullIndex]),
  });
}

describe("test jobs pull Docker Hub images through mirror.gcr.io", () => {
  test("every job that sets up the test services runs the mirror action first", () => {
    const covered = [];

    for (const { key, steps } of allJobs()) {
      const setup = firstStep(steps, (step) => {
        return stepCommand(step).includes("test-setup.sh");
      });
      if (setup < 0) {
        continue;
      }
      covered.push(key);
      expectMirrorBefore(key, steps, setup);
    }

    // The suite finds the jobs it is about (test-setup.sh is Common's).
    expect(covered).toEqual(
      expect.arrayContaining([
        "test.app.yaml: test",
        "test.common.yaml: test",
        "test.ee.yaml: test",
      ]),
    );
  });

  test.each(Object.entries(MIRRORED_JOBS))(
    "%s runs the mirror action before it can first pull from Docker Hub",
    (key, firstPull) => {
      const entry = allJobs().find((job) => {
        return job.key === key;
      });
      expect(entry).toBeDefined();

      const pull = firstStep(entry.steps, (step) => {
        return stepCommand(step).includes(firstPull);
      });
      expect({ job: key, pullStepFound: pull >= 0 }).toEqual({
        job: key,
        pullStepFound: true,
      });
      expectMirrorBefore(key, entry.steps, pull);
    },
  );

  test("the Helm chart's KinD install pulls its datastores from mirror.gcr.io and OneUptime's images from ghcr.io", () => {
    const values = yaml.load(read(KIND_INSTALL_VALUES));

    expect(values.image.registry).toBe("ghcr.io");
    for (const datastore of KIND_INSTALL_DATASTORES) {
      expect({
        datastore,
        repository: values[datastore].image.repository,
      }).toEqual({
        datastore,
        repository: expect.stringMatching(/^mirror\.gcr\.io\//),
      });
    }
  });

  test("no other job runs the mirror action", () => {
    const mirrored = allJobs()
      .filter(({ steps }) => {
        return steps.some(isMirror);
      })
      .map(({ key }) => {
        return key;
      });

    expect(mirrored.sort()).toEqual(Object.keys(MIRRORED_JOBS).sort());
  });

  test("every service container names a registry, never Docker Hub", () => {
    const services = [];

    for (const { key, job } of allJobs()) {
      for (const [name, service] of Object.entries(job.services || {})) {
        const image = typeof service === "string" ? service : service.image;
        services.push({
          service: `${key}: ${name}`,
          image,
          fromARegistry: SERVICE_REGISTRIES.some((registry) => {
            return String(image).startsWith(registry);
          }),
          // Never one of OneUptime's own images through the mirror, for the
          // reason the e2e jobs do not use it.
          oneUptimeThroughMirror: String(image).startsWith(
            "mirror.gcr.io/oneuptime/",
          ),
        });
      }
    }

    expect(services.length).toBeGreaterThanOrEqual(0);
    for (const entry of services) {
      expect(entry).toEqual({
        ...entry,
        fromARegistry: true,
        oneUptimeThroughMirror: false,
      });
    }
  });

  test("every job container names a registry, never Docker Hub", () => {
    const containers = [];

    for (const { key, job } of allJobs()) {
      if (!job.container) {
        continue;
      }
      const image =
        typeof job.container === "string" ? job.container : job.container.image;
      containers.push({
        job: key,
        image,
        fromARegistry: JOB_CONTAINER_REGISTRIES.some((registry) => {
          return String(image).startsWith(registry);
        }),
      });
    }

    // The browser jobs run in Playwright's image (Tests/Ops/PlaywrightImage).
    expect(containers.length).toBeGreaterThan(0);
    for (const entry of containers) {
      expect(entry).toEqual({ ...entry, fromARegistry: true });
    }
  });

  /*
   * Rust Test's off-site check (rust.yml, check-and-test) runs backup.sh,
   * restore.sh and `oneuptime backup` with IMAGE_REGISTRY empty, so they run
   * rclone by its Docker Hub name. The job pulls that tag from mirror.gcr.io
   * and tags it under that name before anything runs it, so nothing pulls it
   * from Docker Hub, whose anonymous pulls are capped per runner IP (#14398).
   * The tag must be the one the scripts and ou-ops pin: any other and they
   * pull theirs from Docker Hub after all.
   */
  test("Rust Test's off-site check runs rclone as mirror.gcr.io serves it", () => {
    const pinned = /^BACKUP_OFFSITE_IMAGE="(rclone\/rclone:[^"]+)"$/m.exec(
      read("Scripts/Install/BackupOffsite.sh"),
    );
    const pinnedInRust = /pub const RCLONE_IMAGE: &str = "([^"]+)";/.exec(
      read("rust/crates/ou-ops/src/offsite/mod.rs"),
    );
    expect(pinned).not.toBeNull();
    expect(pinnedInRust).not.toBeNull();
    const image = pinned[1];
    expect(pinnedInRust[1]).toBe(image);

    const [, job] = jobsOf("rust.yml").find(([jobId]) => {
      return jobId === "check-and-test";
    });
    // A step's shell, without comments or blank lines.
    const linesOf = (step) => {
      return stepCommand(step)
        .split("\n")
        .map((line) => {
          return line.trim();
        })
        .filter((line) => {
          return line && !line.startsWith("#");
        });
    };
    // The steps that copy backups off the server: only they run rclone.
    const offsite = job.steps.filter((step) => {
      return stepCommand(step).includes("BACKUP_OFFSITE_DESTINATION=");
    });
    expect(offsite.length).toBeGreaterThan(0);
    for (const step of offsite) {
      const lines = linesOf(step);
      const pull = lines.indexOf(`docker pull --quiet mirror.gcr.io/${image}`);
      const tag = lines.indexOf(`docker tag mirror.gcr.io/${image} ${image}`);
      const firstRun = lines.findIndex((line, index) => {
        return (
          index !== pull &&
          index !== tag &&
          /rclone\/rclone|backup\.sh|restore\.sh|\$oneuptime"? (backup|restore)/.test(
            line,
          )
        );
      });
      expect({ step: step.name, pull: pull >= 0, tag: tag > pull }).toEqual({
        step: step.name,
        pull: true,
        tag: true,
      });
      expect({
        step: step.name,
        firstRun: lines[firstRun],
        afterTheTag: firstRun > tag,
      }).toEqual({
        step: step.name,
        firstRun: lines[firstRun],
        afterTheTag: true,
      });
    }
    const lines = job.steps.flatMap(linesOf);
    // Every rclone the job names is that tag, from the mirror or as tagged.
    for (const line of lines) {
      for (const named of line.match(/[\w./-]*rclone\/rclone:[\w.-]+/g) || []) {
        expect([image, `mirror.gcr.io/${image}`]).toContain(named);
      }
    }
  });

  /*
   * The e2e jobs of test-release.yaml and release.yml, and OpenStack E2E's
   * that start OneUptime, cannot run the mirror action: they pull OneUptime's
   * images under tags every main push or release writes again. They pull their
   * stack with Scripts/GHA/pull_compose_images.sh instead, which asks
   * mirror.gcr.io by name for the third parties' images only (postgres,
   * clickhouse) and pulls OneUptime's from where they are published (#14398).
   * A plain `docker compose ... pull` there would pull the third parties'
   * images from Docker Hub, on its anonymous quota, again.
   */
  test("the e2e jobs pull their stack's third-party images through mirror.gcr.io", () => {
    const pulls = [];
    for (const file of [
      "test-release.yaml",
      "release.yml",
      "test.openstack-e2e.yaml",
    ]) {
      for (const [jobId, job] of jobsOf(file)) {
        for (const step of job.steps || []) {
          const command = stepCommand(step).replace(/\\\n\s*/g, "");
          for (const line of command.split("\n")) {
            if (line.trim().startsWith("#")) {
              continue;
            }
            if (/pull_compose_images\.sh/.test(line)) {
              pulls.push(`${file}: ${jobId}: script`);
            } else if (/docker compose\b.*\bpull\b/.test(line)) {
              pulls.push(`${file}: ${jobId}: ${line.trim()}`);
            }
          }
        }
      }
    }

    expect(pulls).toEqual([
      "test-release.yaml: test-e2e-test-saas: script",
      "test-release.yaml: test-e2e-test-self-hosted: script",
      "test-release.yaml: test-e2e-test-enterprise: script",
      "release.yml: test-e2e-release-saas: script",
      "release.yml: test-e2e-release-self-hosted: script",
      "release.yml: test-previous-release-on-new-schema: script",
      "release.yml: test-previous-release-on-new-schema: script",
      "release.yml: test-e2e-release-enterprise: script",
      "test.openstack-e2e.yaml: live-oneuptime: script",
      "test.openstack-e2e.yaml: whole-path: script",
      "test.openstack-e2e.yaml: status-pages-live: script",
    ]);
    expect(
      fs.existsSync(path.join(REPO_ROOT, "Scripts/GHA/pull_compose_images.sh")),
    ).toBe(true);
    expect(
      fs.existsSync(
        path.join(REPO_ROOT, "Scripts/GHA/Tests/pull_compose_images_test.sh"),
      ),
    ).toBe(true);
  });

  test("the action runs the mirror script", () => {
    const action = yaml.load(read(MIRROR_ACTION_FILE));
    expect(action.runs.using).toBe("composite");
    expect(
      action.runs.steps.map((step) => {
        return step.run;
      }),
    ).toEqual([`bash ${MIRROR_SCRIPT}`]);
    expect(fs.existsSync(path.join(REPO_ROOT, MIRROR_SCRIPT))).toBe(true);
  });
});
