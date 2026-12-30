"use strict";

/**
 * The agent's image, run as the Kubernetes agent's chart runs it.
 *
 * The image (rust/Dockerfile.oneuptime-agent) is one static program, and the
 * kubectl it starts, on a base with no C library, OpenSSL or shell, so a
 * scanner finds nothing of a distribution in it (#22069). What the C library
 * did for the agent the program does itself, and it does some of it in another
 * way: musl's name lookup gives up at a search domain whose name server fails,
 * where glibc's goes on. So this starts the built image in a pod's world
 * (Utils/AgentPodWorld.js: the cluster's name server and API, and OneUptime
 * with a certificate of a company's own authority) and checks:
 *
 *   - the log tailer sends a pod's log to OneUptime's public name, though one
 *     of the pod's search domains fails, and the answer comes over TCP;
 *   - the AI agent finds OneUptime by its short name in the cluster, and runs
 *     the kubectl command it is given against the cluster's API;
 *   - both as a user that is not root, with a read-only root file system and no
 *     capability, and their health checks answer;
 *   - and the image has no shell and no C library.
 *
 * Needs Docker and the image. The Build workflow builds the image on every
 * pull request and runs this suite against it with
 * RUN_AGENT_IMAGE_RUNTIME_TESTS=1 and AGENT_IMAGE set to the tag it built;
 * without them the suite is skipped. Locally:
 *
 *   RUN_AGENT_IMAGE_RUNTIME_TESTS=1 AGENT_IMAGE=<tag> npx jest AgentImageRuntime
 *
 * Its containers have names of their own (OPS_RUNTIME_NAME_PREFIX, default
 * oneuptime, starts them), no network but each other's, and are removed
 * afterwards.
 */

const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const yaml = require("js-yaml");
const { spawnSync } = require("child_process");
const World = require("./Utils/AgentPodWorld");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const RUN = process.env.RUN_AGENT_IMAGE_RUNTIME_TESTS === "1";
const NAME_PREFIX = process.env.OPS_RUNTIME_NAME_PREFIX || "oneuptime";
// The tag the Build workflow builds the image under, and runs this suite with.
const CI_IMAGE = "oneuptime-agent:ci";
const IMAGE = process.env.AGENT_IMAGE || CI_IMAGE;
// The world's Node.js: the image the frontends are built in.
const NODE_IMAGE = "public.ecr.aws/docker/library/node:26-alpine3.24";
const PROGRAM = "/usr/local/bin/oneuptime-agent";
const describeRuntime = RUN ? describe : describe.skip;

const WAIT_MS = 60 * 1000;
jest.setTimeout(3 * WAIT_MS);

describe("the Build workflow runs these checks on the agent's image", () => {
  test("its job builds the image under the tag this suite reads, then runs the suite with RUN_AGENT_IMAGE_RUNTIME_TESTS=1", () => {
    const job = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, ".github", "workflows", "build.yml"),
        "utf8",
      ),
    ).jobs["docker-build-agent"];
    const commands = job.steps.map((step) => {
      return [step.run, step.with && step.with.command]
        .filter(Boolean)
        .join("\n");
    });
    const warm = commands.findIndex((command) => {
      return (
        command.includes("warm_base_images.sh") &&
        command.includes(`--image ${NODE_IMAGE}`)
      );
    });
    const build = commands.findIndex((command) => {
      return (
        command.includes("docker build") &&
        command.includes(`-t ${CI_IMAGE} `) &&
        command.includes("./rust/Dockerfile.oneuptime-agent")
      );
    });
    const runtime = commands.findIndex((command) => {
      return (
        command.includes("RUN_AGENT_IMAGE_RUNTIME_TESTS=1") &&
        command.includes(`AGENT_IMAGE=${CI_IMAGE} `) &&
        command.includes("AgentImageRuntime")
      );
    });

    expect(warm).toBeGreaterThanOrEqual(0);
    expect(build).toBeGreaterThanOrEqual(0);
    expect(runtime).toBeGreaterThan(Math.max(warm, build));
  });
});

function run(command, args, options = {}) {
  const done = spawnSync(command, args, {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    ...options,
  });
  if (done.status !== 0) {
    throw new Error(
      `${command} ${args.join(" ")} exited ${done.status}: ${done.stderr}`,
    );
  }
  return done.stdout;
}

/** A certificate authority of a company's own, and a certificate of it for the world's servers. */
function makeCertificates(directory) {
  const openssl = (...args) => {
    return run("openssl", args, { cwd: directory });
  };
  const newKey = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256"];
  fs.writeFileSync(
    path.join(directory, "names"),
    `subjectAltName=DNS:oneuptime.default,DNS:${World.PUBLIC},IP:127.0.0.1\n`,
  );
  openssl(
    ...["req", "-x509", "-nodes", "-days", "2", ...newKey],
    ...["-subj", "/CN=A company's own authority"],
    ...["-keyout", "ca.key", "-out", "ca.crt"],
  );
  openssl(
    ...["req", "-nodes", ...newKey, "-subj", "/CN=oneuptime"],
    ...["-keyout", "server.key", "-out", "server.csr"],
  );
  openssl(
    ...["x509", "-req", "-days", "2", "-in", "server.csr"],
    ...["-CA", "ca.crt", "-CAkey", "ca.key", "-CAcreateserial"],
    ...["-extfile", "names", "-out", "server.crt"],
  );
}

describeRuntime("the agent's image, started as the chart starts it", () => {
  const id = crypto.randomBytes(4).toString("hex");
  const world = `${NAME_PREFIX}-agent-runtime-world-${id}`;
  const containers = [world];
  let directory;

  /** What OneUptime was sent so far. */
  function received() {
    return run("docker", ["logs", world])
      .split("\n")
      .filter(Boolean)
      .map((line) => {
        return JSON.parse(line);
      });
  }

  async function until(what, read, agent) {
    const deadline = Date.now() + WAIT_MS;
    for (;;) {
      const found = await read();
      if (found) {
        return found;
      }
      if (Date.now() > deadline) {
        const log = agent
          ? spawnSync("docker", ["logs", agent], { encoding: "utf8" })
          : { stdout: "" };
        throw new Error(`${what}: not within ${WAIT_MS} ms. ${log.stdout}`);
      }
      await new Promise((resolve) => {
        setTimeout(resolve, 250);
      });
    }
  }

  /** Whether the health check at this path answers 200, asked in the pod's network. */
  function isHealthy(port, checkPath) {
    const asked = `fetch("http://127.0.0.1:${port}${checkPath}").then((r) => process.exit(r.ok ? 0 : 1), () => process.exit(1))`;
    return (
      spawnSync("docker", ["exec", world, "node", "-e", asked]).status === 0
    );
  }

  function startAgent(collector, url, environment = {}) {
    const name = `${NAME_PREFIX}-agent-runtime-${collector}-${id}`;
    containers.unshift(name);
    const settings = {
      ONEUPTIME_URL: url,
      ONEUPTIME_API_KEY: "the-projects-key",
      CLUSTER_NAME: "shop-cluster",
      KUBERNETES_SERVICE_HOST: "127.0.0.1",
      KUBERNETES_SERVICE_PORT: "6443",
      NODE_EXTRA_CA_CERTS: "/own-authority/ca.crt",
      ...environment,
    };
    run("docker", [
      ...["run", "-d", "--name", name, "--network", `container:${world}`],
      ...["--read-only", "--tmpfs", "/tmp", "--cap-drop", "ALL"],
      ...["--security-opt", "no-new-privileges:true"],
      ...["-v", `${directory}/resolv.conf:/etc/resolv.conf:ro`],
      ...["-v", `${directory}/authority:/own-authority:ro`],
      "-v",
      `${directory}/account:/var/run/secrets/kubernetes.io/serviceaccount:ro`,
      ...Object.entries(settings).flatMap(([key, value]) => {
        return ["-e", `${key}=${value}`];
      }),
      ...[IMAGE, `--collector=${collector}`],
    ]);
    return name;
  }

  beforeAll(async () => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "agent-image-"));
    const at = (...parts) => {
      return path.join(directory, ...parts);
    };
    for (const folder of ["tls", "authority", "account"]) {
      fs.mkdirSync(at(folder));
    }
    makeCertificates(at("tls"));
    fs.copyFileSync(at("tls", "ca.crt"), at("authority", "ca.crt"));
    fs.copyFileSync(at("tls", "ca.crt"), at("account", "ca.crt"));
    fs.writeFileSync(at("account", "token"), "the-pods-token");
    fs.writeFileSync(at("account", "namespace"), "agents");
    // A pod's, with one more search domain, of the node's network.
    fs.writeFileSync(
      at("resolv.conf"),
      [
        "nameserver 127.0.0.1",
        `search agents.svc.cluster.local svc.cluster.local cluster.local ${World.BROKEN_DOMAIN}`,
        "options ndots:5",
        "",
      ].join("\n"),
    );

    run("docker", [
      ...["run", "-d", "--name", world, "--network", "none"],
      ...["-v", `${__dirname}/Utils/AgentPodWorld.js:/AgentPodWorld.js:ro`],
      ...["-v", `${at("tls")}:/tls:ro`, NODE_IMAGE],
      ...["node", "/AgentPodWorld.js", "/tls"],
    ]);
    await until("the pod's world is ready", () => {
      return received().find(({ what }) => {
        return what === "ready";
      });
    });
  });

  afterAll(() => {
    spawnSync("docker", ["rm", "-f", ...containers]);
    fs.rmSync(directory, { recursive: true, force: true });
  });

  test("the log tailer sends a pod's log to OneUptime's public name", async () => {
    const agent = startAgent("k8s-logs", `https://${World.PUBLIC}`, {
      BATCH_MAX_MS: "500",
    });

    const logs = await until(
      "a batch of logs",
      () => {
        return received().find(({ what, body }) => {
          return what === "logs" && body.includes(World.LOG_LINE);
        });
      },
      agent,
    );
    expect(logs.host).toBe(World.PUBLIC);
    expect(isHealthy(13133, "/healthz")).toBe(true);
  });

  test("the AI agent finds OneUptime in the cluster, and runs kubectl against it", async () => {
    const agent = startAgent("k8s-ai", "https://oneuptime.default", {
      HOME: "/tmp",
      HEALTH_PORT: "3876",
    });

    const result = await until(
      "the job's result",
      () => {
        return received().find(({ what }) => {
          return what === "result";
        });
      },
      agent,
    );
    const { success, output } = JSON.parse(result.body);
    expect(output).toMatch(/Client Version: v\d+\.\d+\.\d+/);
    expect(output).toContain(`Server Version: ${World.SERVER_VERSION}`);
    expect(success).toBe(true);
    expect(isHealthy(3876, "/status/ready")).toBe(true);
  });

  test("its program allocates with jemalloc, with the settings of .cargo/config.toml built in", () => {
    // Taken out of a container, as the image has nothing to read it with.
    run("docker", ["cp", `${containers[0]}:${PROGRAM}`, `${directory}/agent`]);
    const [, settings] = /^JEMALLOC_SYS_WITH_MALLOC_CONF = "([^"]+)"$/m.exec(
      fs.readFileSync(path.join(REPO_ROOT, ".cargo", "config.toml"), "utf8"),
    );

    const program = fs.readFileSync(`${directory}/agent`);
    expect(program.includes("<jemalloc>")).toBe(true);
    expect(program.includes(`${settings}\0`)).toBe(true);
  });

  test("runs as a user that is not root, and has no shell and no C library", () => {
    expect(
      run("docker", ["inspect", "-f", "{{.Config.User}}", IMAGE]).trim(),
    ).toBe("65532:65532");

    const files = run("sh", [
      "-c",
      'docker export "$1" | tar -t',
      "sh",
      containers[0],
    ]).split("\n");
    expect(files).toContain(PROGRAM.slice(1));
    expect(
      files.filter((file) => {
        return /(^|\/)((ba|da|a)?sh|busybox|ld-[^/]*\.so[^/]*|libc[.-][^/]*|libssl[^/]*)$/.test(
          file,
        );
      }),
    ).toEqual([]);
  });
});
