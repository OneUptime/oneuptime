"use strict";

/**
 * What the container agents' collector configs send, read from the parsed
 * YAML the collector loads.
 *
 * Docker Swarm. A Swarm monitor's Service Name and Node Name filters could
 * never match: the worker filtered on attributes no agent sent. The agent now
 * copies Swarm's own task labels onto each task's metrics - the receiver puts
 * them on the RESOURCE, beside the container's identity, so ingest stores
 * them `resource.`-prefixed, the keys the worker filters on
 * (MonitorTelemetryMonitorDockerSwarmFilters.test.ts) - and stamps the node's
 * name from DOCKER_SWARM_NODE_NAME, which install.sh writes
 * (ContainerAgentInstallers.test.js). Swarm labels a task with its node's ID
 * only. And still never `host.name`: with the `container.runtime=docker` the
 * receiver stamps on every container, that registers each node as a Docker
 * host of its own.
 *
 * Docker and Podman. Their images copy only the collector config onto the
 * upstream collector image, which has no shell: an entrypoint.sh and an
 * inventory poller sat beside the config and never ran, and the
 * `filelog/inventory` receiver tailed a file nothing wrote, while the docs
 * promised an inventory every 5 minutes. Every receiver now reads something
 * that exists, and every script in the agent's folder is one that runs.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

const AGENTS = ["DockerAgent", "PodmanAgent", "DockerSwarmAgent"];

function readRepoFile(file) {
  return fs.readFileSync(path.join(REPO_ROOT, file), "utf8");
}

function readConfig(agent) {
  return yaml.load(readRepoFile(`agents/${agent}/otel-collector-config.yaml`));
}

const SWARM_NODE_NAME_STATEMENTS = [
  {
    context: "resource",
    statements: [
      'set(attributes["docker.swarm.node.name"], "${env:DOCKER_SWARM_NODE_NAME}")',
      'delete_key(attributes, "docker.swarm.node.name") where attributes["docker.swarm.node.name"] == ""',
    ],
  },
];

describe("DockerSwarmAgent: each task's service and node", () => {
  const config = readConfig("DockerSwarmAgent");

  test("the receiver copies Swarm's service and node labels onto each task's metrics", () => {
    expect(
      config.receivers.docker_stats.container_labels_to_metric_labels,
    ).toEqual({
      "com.docker.swarm.service.name": "docker.swarm.service.name",
      "com.docker.swarm.node.id": "docker.swarm.node.id",
    });
  });

  test("the node's name is stamped from DOCKER_SWARM_NODE_NAME, and left off when that is empty", () => {
    expect(config.processors["transform/swarm-node-name"]).toEqual({
      error_mode: "ignore",
      metric_statements: SWARM_NODE_NAME_STATEMENTS,
      log_statements: SWARM_NODE_NAME_STATEMENTS,
    });
  });

  test("on the node's metrics and container logs, before the resource processor, and not on the cluster's inventory", () => {
    const pipelines = config.service.pipelines;

    for (const name of ["metrics", "logs"]) {
      const processors = pipelines[name].processors;
      expect({ name, processors }).toEqual({
        name,
        processors: expect.arrayContaining(["transform/swarm-node-name"]),
      });
      expect(processors.indexOf("transform/swarm-node-name")).toBeLessThan(
        processors.indexOf("resource"),
      );
    }

    expect(pipelines["logs/inventory"].processors).not.toContain(
      "transform/swarm-node-name",
    );
  });

  test("the keys the worker's Service Name and Node Name filters read are the keys the agent sends, resource.-prefixed", () => {
    const worker = readRepoFile(
      "packages/App/FeatureSet/Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor.ts",
    );
    const sent = [
      config.receivers.docker_stats.container_labels_to_metric_labels[
        "com.docker.swarm.service.name"
      ],
      "docker.swarm.node.name",
    ];

    for (const key of sent) {
      expect(worker).toContain(`attributes["resource.${key}"]`);
      expect(worker).not.toContain(`attributes["${key}"]`);
    }
  });

  test("never host.name, and no resourcedetection: the swarm's nodes are not Docker hosts", () => {
    const resourceKeys = config.processors.resource.attributes.map(
      (attribute) => {
        return attribute.key;
      },
    );

    expect(resourceKeys).toEqual([
      "docker.swarm.cluster.name",
      "oneuptime.agent.version",
    ]);
    expect(
      Object.keys(config.processors).filter((name) => {
        return name.startsWith("resourcedetection");
      }),
    ).toEqual([]);
    expect(JSON.stringify(config.processors)).not.toContain("host.name");
  });
});

describe.each(AGENTS)("%s: every receiver has a source", (agent) => {
  const config = readConfig(agent);
  const pipelines = config.service.pipelines;

  test("every receiver is in a pipeline, and every pipeline's receivers are defined", () => {
    const used = new Set(
      Object.values(pipelines).flatMap((pipeline) => {
        return pipeline.receivers;
      }),
    );

    expect([...used].sort()).toEqual(Object.keys(config.receivers).sort());
  });

  /*
   * A processor defined but in no pipeline is configured and never runs:
   * the collector starts happily, and the metric it was meant to make
   * (container.cpu.utilization, container.restarts.increase) is simply
   * never sent - a template on it never fires.
   */
  test("every processor runs in a pipeline, and every pipeline's processors are defined", () => {
    const used = new Set(
      Object.values(pipelines).flatMap((pipeline) => {
        return pipeline.processors || [];
      }),
    );

    expect([...used].sort()).toEqual(Object.keys(config.processors).sort());
  });

  test("bounds memory_limiter, batch max size, exporter retry, and sending_queue", () => {
    expect(config.processors.memory_limiter.check_interval).toBe("1s");
    expect(config.processors.batch.send_batch_max_size).toBe(4096);
    expect(config.exporters.otlphttp.compression).toBe("gzip");
    expect(config.exporters.otlphttp.sending_queue).toEqual({
      enabled: true,
      num_consumers: 4,
      queue_size: 512,
    });
    expect(config.exporters.otlphttp.retry_on_failure).toEqual({
      enabled: true,
      initial_interval: "5s",
      max_interval: "30s",
      max_elapsed_time: "120s",
    });
  });
});

/*
 * Docker and Podman count a container's restarts; ContainerAgentRestarts
 * holds the processors that send them as container.restarts.increase.
 */
describe.each(["DockerAgent", "PodmanAgent"])(
  "%s: restarts reach OneUptime as the count and as the increase since each sample",
  (agent) => {
    const config = readConfig(agent);

    test("the receiver's count is on, and the metrics pipeline turns a copy of it into increases", () => {
      expect(
        config.receivers.docker_stats.metrics["container.restarts"],
      ).toEqual({ enabled: true });
      expect(config.service.pipelines.metrics.processors).toEqual(
        expect.arrayContaining([
          "transform/restarts-increase-source",
          "cumulative_to_delta/restarts-increase",
        ]),
      );
    });
  },
);

describe.each(["DockerAgent", "PodmanAgent"])(
  "%s: no inventory that never runs",
  (agent) => {
    const config = readConfig(agent);

    test("no receiver tails an inventory snapshot, and no pipeline carries one", () => {
      expect(config.receivers["filelog/inventory"]).toBeUndefined();
      expect(config.service.pipelines["logs/inventory"]).toBeUndefined();
      expect(JSON.stringify(config.receivers)).not.toContain("inventory");
    });

    /*
     * The image is the upstream collector with the config copied in: it has
     * no shell, so a script beside the config runs only if the image is
     * built to run it. install.sh runs on the host.
     */
    test("every script in the agent's folder is install.sh or one the image copies in", () => {
      const dockerfile = readRepoFile(`agents/${agent}/Dockerfile.tpl`);
      const scripts = fs
        .readdirSync(path.join(REPO_ROOT, "agents", agent))
        .filter((name) => {
          return name.endsWith(".sh");
        });

      for (const script of scripts) {
        expect({
          script,
          runs:
            script === "install.sh" ||
            dockerfile.includes(`COPY ./agents/${agent}/${script} `),
        }).toEqual({ script, runs: true });
      }
    });
  },
);

/*
 * How often a file log receiver looks for new lines (#12455). Each look
 * globs the receiver's paths, opens every file they match and reads its
 * fingerprint, idle or not, and the receiver's own default is a look every
 * 200ms: a host running 50 containers opened their 50 log files five times
 * a second, while the batch held what they read for up to 10s anyway. The
 * receivers that tail a container's or a service's logs look once a second;
 * Swarm's inventory receivers, less often still.
 */
const LOG_FILE_CONFIGS = [
  "agents/DockerAgent/otel-collector-config.yaml",
  "agents/PodmanAgent/otel-collector-config.yaml",
  "agents/DockerSwarmAgent/otel-collector-config.yaml",
  "agents/OpenStackAgent/otel-collector-logs-files.yaml",
];

const DURATION_UNITS_IN_MS = {
  ms: 1,
  s: 1000,
  m: 60 * 1000,
  h: 60 * 60 * 1000,
};

// A collector duration ("1s", "500ms") in milliseconds; NaN for anything else.
function durationInMs(duration) {
  const match = /^(\d+(?:\.\d+)?)(ms|s|m|h)$/.exec(String(duration));

  return match ? Number(match[1]) * DURATION_UNITS_IN_MS[match[2]] : NaN;
}

describe.each(LOG_FILE_CONFIGS)(
  "%s: the file log receivers look for new lines once a second",
  (file) => {
    const receivers = yaml.load(readRepoFile(file)).receivers;
    const fileLogs = Object.keys(receivers).filter((name) => {
      return /^(filelog|file_log)(\/|$)/.test(name);
    });

    test("the receiver of the logs looks once a second", () => {
      expect(receivers.filelog.poll_interval).toBe("1s");
    });

    test("no file log receiver looks more often, as the receiver's 200ms default would", () => {
      expect(fileLogs.length).toBeGreaterThan(0);

      for (const name of fileLogs) {
        expect({
          name,
          atLeastASecond: durationInMs(receivers[name].poll_interval) >= 1000,
        }).toEqual({ name, atLeastASecond: true });
      }
    });
  },
);

test("a collector duration reads in milliseconds", () => {
  expect(durationInMs("1s")).toBe(1000);
  expect(durationInMs("200ms")).toBe(200);
  expect(durationInMs("1.5m")).toBe(90 * 1000);
  expect(durationInMs(undefined)).toBeNaN();
  expect(durationInMs("often")).toBeNaN();
});
