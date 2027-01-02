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

const SWARM_TASK_LABEL_STATEMENTS = [
  {
    context: "resource",
    statements: [
      'set(resource.attributes["docker.swarm.service.name"], resource.attributes["container.label.com.docker.swarm.service.name"]) where resource.attributes["container.label.com.docker.swarm.service.name"] != nil',
      'delete_key(resource.attributes, "container.label.com.docker.swarm.service.name")',
      'set(resource.attributes["docker.swarm.node.id"], resource.attributes["container.label.com.docker.swarm.node.id"]) where resource.attributes["container.label.com.docker.swarm.node.id"] != nil',
      'delete_key(resource.attributes, "container.label.com.docker.swarm.node.id")',
    ],
  },
];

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

  test("the receiver copies Swarm's service and node labels via container_labels_to_resource_attributes, not the deprecated container_labels_to_metric_labels", () => {
    expect(
      config.receivers.docker_stats.container_labels_to_metric_labels,
    ).toBeUndefined();
    expect(
      config.receivers.docker_stats.container_labels_to_resource_attributes,
    ).toEqual([
      { strict: "com.docker.swarm.service.name" },
      { strict: "com.docker.swarm.node.id" },
    ]);
  });

  test("transform/swarm-task-labels renames container.label.* onto docker.swarm.service.name and docker.swarm.node.id on metrics only", () => {
    expect(config.processors["transform/swarm-task-labels"]).toEqual({
      error_mode: "ignore",
      metric_statements: SWARM_TASK_LABEL_STATEMENTS,
    });

    const pipelines = config.service.pipelines;
    const metricsProcessors = pipelines.metrics.processors;
    expect(metricsProcessors).toContain("transform/swarm-task-labels");
    expect(
      metricsProcessors.indexOf("transform/swarm-task-labels"),
    ).toBeLessThan(metricsProcessors.indexOf("transform/swarm-node-name"));
    expect(
      metricsProcessors.indexOf("transform/swarm-task-labels"),
    ).toBeLessThan(metricsProcessors.indexOf("resource"));

    for (const name of ["logs", "logs/inventory", "metrics/inventory"]) {
      expect(pipelines[name].processors).not.toContain(
        "transform/swarm-task-labels",
      );
    }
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

  test("the keys the monitor metric queries' Service Name and Node Name filters read are the keys the agent sends, resource.-prefixed", () => {
    const queries = readRepoFile(
      "packages/Common/Utils/Monitor/MonitorStepMetricQueries.ts",
    );
    const taskLabelStatements =
      config.processors["transform/swarm-task-labels"].metric_statements[0]
        .statements;
    const serviceTargetMatch = taskLabelStatements
      .map((statement) => {
        return /^set\(resource\.attributes\["([^"]+)"\], resource\.attributes\["container\.label\.com\.docker\.swarm\.service\.name"\]\)/.exec(
          statement,
        );
      })
      .find(Boolean);
    expect(serviceTargetMatch).not.toBeNull();

    const sent = [serviceTargetMatch[1], "docker.swarm.node.name"];

    for (const key of sent) {
      expect(queries).toContain(`attributes["resource.${key}"]`);
      expect(queries).not.toContain(`attributes["${key}"]`);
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

  test("docker_stats uses container_labels_to_resource_attributes, never the deprecated container_labels_to_metric_labels", () => {
    const receiver = config.receivers.docker_stats;
    expect(receiver.container_labels_to_metric_labels).toBeUndefined();
    expect(
      Array.isArray(receiver.container_labels_to_resource_attributes),
    ).toBe(true);
    expect(
      receiver.container_labels_to_resource_attributes.length,
    ).toBeGreaterThan(0);
    for (const entry of receiver.container_labels_to_resource_attributes) {
      expect(Object.keys(entry)).toEqual(["strict"]);
      expect(typeof entry.strict).toBe("string");
      expect(entry.strict.trim().length).toBeGreaterThan(0);
    }
  });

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

  test("bounds memory_limiter, exporter batching, exporter retry, and sending_queue", () => {
    expect(config.processors.memory_limiter.check_interval).toBe("1s");
    expect(config.processors.batch).toBeUndefined();
    expect(config.exporters.otlphttp.compression).toBe("gzip");
    expect(config.exporters.otlphttp.sending_queue).toEqual({
      enabled: true,
      num_consumers: 4,
      sizer: "bytes",
      queue_size: 64 * 1024 * 1024,
      batch: {
        sizer: "bytes",
        flush_timeout: "10s",
        min_size: 512 * 1024,
        max_size: 32 * 1024 * 1024,
      },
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

/*
 * EVERY AGENT'S COLLECTOR, BOUNDED (#12456), as #11752 bounded the Database,
 * Docker, Swarm, Podman, VMware and OpenStack ones. The memory limiter looks
 * once a second: a scrape-sized spike that lands between two looks 5s apart
 * overshoots limit_mib before the limiter reacts. The exporter compresses,
 * gives a request 30s, retries it for 2 minutes at most and queues a bounded
 * number of requests: with its defaults - 1,000 requests and 5 minutes of
 * retries - an XCP-ng or storage array collector, whose every request is a
 * whole 8,192-point scrape, held up to 5 minutes of scrapes while OneUptime
 * could not be reached, the OOM #11752 fixed elsewhere. Every collector
 * config under agents/ is found by what it is, so a new one is held to the
 * same.
 */
function agentCollectorConfigs() {
  const files = [];
  const walk = (directory) => {
    for (const entry of fs.readdirSync(path.join(REPO_ROOT, directory), {
      withFileTypes: true,
    })) {
      const file = path.posix.join(directory, entry.name);

      if (entry.isDirectory()) {
        if (entry.name !== "node_modules") {
          walk(file);
        }
      } else if (
        /\.ya?ml$/.test(entry.name) &&
        !entry.name.startsWith("docker-compose")
      ) {
        const document = yaml.load(readRepoFile(file));

        if (
          document &&
          document.receivers &&
          document.exporters &&
          document.service
        ) {
          files.push(file);
        }
      }
    }
  };

  walk("agents");
  return files.sort();
}

const AGENT_COLLECTOR_CONFIGS = agentCollectorConfigs();

// The exporters that send to OneUptime: OTLP over HTTP, by either name.
function otlpExporters(config) {
  return Object.entries(config.exporters).filter(([name]) => {
    return ["otlphttp", "otlp_http"].includes(name.split("/")[0]);
  });
}

test("every agent's collector config is found, the ones #11752 left out among them", () => {
  expect(AGENT_COLLECTOR_CONFIGS).toEqual(
    expect.arrayContaining([
      "agents/CephAgent/otel-collector-config.yaml",
      "agents/ProxmoxAgent/otel-collector-config.yaml",
      "agents/XcpNgAgent/otel-collector-config.yaml",
      "agents/StorageArrayAgent/otel-collector-config.yaml",
      "agents/StorageArrayAgent/otel-collector-config.flasharray-exporter.yaml",
      "agents/StorageArrayAgent/otel-collector-config.flashblade.yaml",
      "agents/StorageArrayAgent/otel-collector-config.netapp-ontap.yaml",
      "agents/StorageArrayAgent/otel-collector-config.powerscale.yaml",
      "agents/StorageArrayAgent/otel-collector-config.powerstore.yaml",
      "agents/StorageArrayAgent/powerstore-syslog.yaml",
      "agents/DatabaseAgent/configs/postgresql.yaml",
      "agents/DockerAgent/otel-collector-config.yaml",
      "agents/OpenStackAgent/otel-collector-traces.yaml",
      "agents/VMwareAgent/otel-collector-config.yaml",
    ]),
  );
});

describe.each(AGENT_COLLECTOR_CONFIGS)(
  "%s: bounded as #11752 bounded the agents' collectors",
  (file) => {
    const config = yaml.load(readRepoFile(file));

    test("never configures the deprecated docker_stats container_labels_to_metric_labels option", () => {
      for (const [name, receiver] of Object.entries(config.receivers || {})) {
        if (name === "docker_stats" || name.startsWith("docker_stats/")) {
          expect(
            receiver && receiver.container_labels_to_metric_labels,
          ).toBeUndefined();
        }
      }
      expect(readRepoFile(file)).not.toContain(
        "container_labels_to_metric_labels",
      );
    });

    test("the memory limiter looks once a second, first in every pipeline", () => {
      expect(config.processors.memory_limiter.check_interval).toBe("1s");

      for (const [name, pipeline] of Object.entries(config.service.pipelines)) {
        expect({ name, first: pipeline.processors[0] }).toEqual({
          name,
          first: "memory_limiter",
        });
      }
    });

    test("never configures the deprecated batch processor", () => {
      expect(config.processors.batch).toBeUndefined();

      for (const [name, pipeline] of Object.entries(config.service.pipelines)) {
        expect({
          name,
          hasBatch: pipeline.processors.includes("batch"),
        }).toEqual({ name, hasBatch: false });
      }
    });

    test("the exporter compresses, gives a request 30s, retries it for 2 minutes at most, and queues a byte-bounded batch", () => {
      const exporters = otlpExporters(config);
      expect(exporters.length).toBeGreaterThan(0);

      for (const [name, exporter] of exporters) {
        expect({ name, compression: exporter.compression }).toEqual({
          name,
          compression: "gzip",
        });
        expect({ name, timeout: exporter.timeout }).toEqual({
          name,
          timeout: "30s",
        });
        expect({ name, retry: exporter.retry_on_failure }).toEqual({
          name,
          retry: {
            enabled: true,
            initial_interval: "5s",
            max_interval: "30s",
            max_elapsed_time: "120s",
          },
        });
        expect({
          name,
          enabled: exporter.sending_queue.enabled,
          consumers: exporter.sending_queue.num_consumers,
          sizer: exporter.sending_queue.sizer,
        }).toEqual({ name, enabled: true, consumers: 4, sizer: "bytes" });
        expect(exporter.sending_queue.queue_size).toBeGreaterThan(0);
        expect(exporter.sending_queue.queue_size).toBeLessThanOrEqual(
          64 * 1024 * 1024,
        );
        expect(exporter.sending_queue.batch).toBeDefined();
        expect(exporter.sending_queue.batch.flush_timeout).toMatch(/^\d+s$/);
        expect(exporter.sending_queue.batch.min_size).toBeGreaterThan(0);
        expect(exporter.sending_queue.batch.max_size).toBeGreaterThanOrEqual(0);
      }
    });

    /*
     * A batch with max_size: 0 is never split, so each request is a whole
     * scrape (8,192 points and more, on purpose: OneUptime reads an
     * inventory from one whole scrape), and the byte-sized queue bounds how
     * much sits in memory while OneUptime cannot be reached.
     */
    test("a config that sends whole scrapes caps its byte-sized queue to at most 64 MiB", () => {
      for (const [name, exporter] of otlpExporters(config)) {
        if (exporter.sending_queue.batch.max_size !== 0) {
          continue;
        }
        expect({
          name,
          sizer: exporter.sending_queue.sizer,
          queue: exporter.sending_queue.queue_size <= 64 * 1024 * 1024,
        }).toEqual({ name, sizer: "bytes", queue: true });
      }
    });
  },
);

/*
 * Each compose file's collector, given a container memory limit and
 * GOMEMLIMIT (#12456), as the Kubernetes agent's chart gives its collectors
 * (kubernetes-agent.memoryLimiter and kubernetes-agent.gomemlimit): the
 * limiter's limit_mib is 80% of the container's memory, and GOMEMLIMIT is
 * the limiter's, so the Go runtime collects garbage harder as the limiter
 * starts shedding load, and the container's limit is only the backstop
 * that keeps a collector that cannot keep up from taking the host's
 * memory. Without either, nothing bounded the collector on the customer's
 * appliance host if the limiter fell behind.
 */
const COLLECTOR_IMAGE =
  /^(otel\/opentelemetry-collector-contrib:|oneuptime\/(docker|podman)-agent:)/;
const CONFIG_TARGET = "/etc/otelcol-contrib/config.yaml";

function composeFiles() {
  return fs
    .readdirSync(path.join(REPO_ROOT, "agents"))
    .flatMap((agent) => {
      return fs
        .readdirSync(path.join(REPO_ROOT, "agents", agent))
        .filter((name) => {
          return /^docker-compose.*\.yml$/.test(name);
        })
        .map((name) => {
          return `agents/${agent}/${name}`;
        });
    })
    .sort();
}

/*
 * A container's log line is somebody else's text: dropping the lines that
 * have a word in them (`otelcol`, `Error scraping metrics`) let any container
 * keep its own lines out of OneUptime, and lost what a team's own collectors
 * logged. The agent leaves its own container out by its log's path.
 */
describe.each(AGENTS)("%s: which container logs are sent", (agent) => {
  const config = readConfig(agent);

  test("the agent's own container is left out by the path of its log", () => {
    expect(config.receivers.filelog.exclude).toEqual([
      expect.stringMatching(/\/containers\/|\/overlay-containers\//),
    ]);
    expect(config.receivers.filelog.exclude[0]).toContain("${env:HOSTNAME}*");
  });

  test("no line is dropped for what it says", () => {
    const processors = config.service.pipelines.logs.processors;

    expect(processors.length).toBeGreaterThan(0);
    expect(
      processors.filter((name) => {
        return /^(filter|tail_sampling|probabilistic_sampler)(\/|$)/.test(name);
      }),
    ).toEqual([]);
    expect(
      (config.receivers.filelog.operators || []).filter((operator) => {
        return operator.type === "filter";
      }),
    ).toEqual([]);
  });
});

/*
 * Compose merges an override's list into the file's, and before 5.6 refuses
 * the whole configuration when the same item is then in it twice. An override
 * commonly has "no-new-privileges:true", so no agent's file may (#22349).
 * Podman 3 takes the option without a value only, and refuses to start a
 * container with any other spelling.
 */
describe("no-new-privileges in the agents' files", () => {
  test.each(composeFiles())(
    "%s starts beside an override file that sets it too",
    (file) => {
      const spelled = file.startsWith("agents/PodmanAgent/")
        ? "no-new-privileges"
        : "no-new-privileges=true";
      const services = Object.values(yaml.load(readRepoFile(file)).services);
      const options = services
        .flatMap((service) => {
          return service.security_opt || [];
        })
        .filter((option) => {
          return option.includes("no-new-privileges");
        });

      // The host's AI agent runs the host's own commands, and does not set it.
      expect(options.length > 0).toBe(!file.startsWith("agents/HostAIAgent/"));
      expect(
        options.filter((option) => {
          return option !== spelled;
        }),
      ).toEqual([]);
    },
  );

  test("the Podman agent's installer spells it as Podman 3 takes it", () => {
    const script = readRepoFile("agents/PodmanAgent/install.sh");

    expect(script.match(/--security-opt\S*/g)).toEqual([
      "--security-opt=no-new-privileges",
      "--security-opt=no-new-privileges",
    ]);
  });
});

// Every service that runs a collector: not the one-shot `validate` checks.
function collectorServices() {
  return composeFiles().flatMap((file) => {
    const services = yaml.load(readRepoFile(file)).services || {};

    return Object.entries(services)
      .filter(([, service]) => {
        return (
          COLLECTOR_IMAGE.test(service.image || "") &&
          !(service.command || []).includes("validate")
        );
      })
      .map(([name, service]) => {
        return [file, name, service];
      });
  });
}

// The collector configs a service may run: the one mounted, or the image's own.
function configsOf(file, service) {
  const directory = path.posix.dirname(file);
  const mount = (service.volumes || [])
    .map((volume) => {
      return typeof volume === "string"
        ? volume.split(":")
        : [volume.source, volume.target];
    })
    .find(([, target]) => {
      return target === CONFIG_TARGET;
    });

  if (!mount) {
    // The Docker and Podman agents' images copy their config in.
    return [`${directory}/otel-collector-config.yaml`];
  }

  const source = mount[0].replace(/^\.\//, "");
  const chosen = /^\$\{([A-Z_]+):-([^}]+)\}$/.exec(source);

  if (chosen) {
    // Chosen in .env (the Storage Array agent's, by array): any shipped config.
    return fs
      .readdirSync(path.join(REPO_ROOT, directory))
      .filter((name) => {
        return /^otel-collector-config.*\.yaml$/.test(name);
      })
      .map((name) => {
        return `${directory}/${name}`;
      });
  }

  if (!fs.existsSync(path.join(REPO_ROOT, directory, source))) {
    // install.sh downloads it from configs/ (the Database agent's, by receiver).
    return fs
      .readdirSync(path.join(REPO_ROOT, directory, "configs"))
      .map((name) => {
        return `${directory}/configs/${name}`;
      });
  }

  return [`${directory}/${source}`];
}

function environmentOf(service) {
  const environment = service.environment || [];

  return Array.isArray(environment)
    ? environment
    : Object.entries(environment).map(([name, value]) => {
        return `${name}=${value}`;
      });
}

const COLLECTOR_SERVICES = collectorServices();

test("every agent's collector service is found", () => {
  expect(
    COLLECTOR_SERVICES.map(([file, name]) => {
      return `${file} ${name}`;
    }),
  ).toEqual(
    expect.arrayContaining([
      "agents/CephAgent/docker-compose.yml oneuptime-ceph-agent",
      "agents/DatabaseAgent/docker-compose.yml oneuptime-database-agent",
      "agents/DockerAgent/docker-compose.yml oneuptime-docker-agent",
      "agents/DockerSwarmAgent/docker-compose.yml oneuptime-docker-swarm-agent",
      "agents/OpenStackAgent/docker-compose.yml oneuptime-openstack-agent",
      "agents/OpenStackAgent/docker-compose.logs.yml oneuptime-openstack-logs",
      "agents/OpenStackAgent/docker-compose.traces.yml oneuptime-openstack-traces",
      "agents/PodmanAgent/docker-compose.yml oneuptime-podman-agent",
      "agents/ProxmoxAgent/docker-compose.yml oneuptime-proxmox-agent",
      "agents/StorageArrayAgent/docker-compose.yml oneuptime-storage-array-agent",
      "agents/StorageArrayAgent/docker-compose.yml powerstore-syslog",
      "agents/VMwareAgent/docker-compose.yml oneuptime-vmware-agent",
      "agents/XcpNgAgent/docker-compose.yml oneuptime-xcp-ng-agent",
    ]),
  );
});

describe.each(COLLECTOR_SERVICES)("%s %s", (file, name, service) => {
  const limits = [
    ...new Set(
      configsOf(file, service).map((config) => {
        return String(
          yaml.load(readRepoFile(config)).processors.memory_limiter.limit_mib,
        );
      }),
    ),
  ];

  test("every config it may run has the one memory limiter limit", () => {
    expect(limits).toHaveLength(1);
  });

  /*
   * The OpenStack agent's limiter is OPENSTACK_AGENT_MEMORY_LIMIT_MIB, which
   * a very large cloud raises: GOMEMLIMIT follows it, and no fixed container
   * limit is set, as one would stop the collector of a cloud that raised
   * the setting alone. Compose cannot work out a quarter above it. Instead,
   * the collector is the first thing the kernel stops should it ever
   * outgrow the machine (#12617).
   */
  const fromSetting = /^\$\{env:([A-Z_]+)\}$/.exec(limits[0]);

  /*
   * The Docker and Podman agents' images set GOMEMLIMIT themselves, so
   * every way of running them has it, and their compose files and guides
   * list only what the operator sets.
   */
  const ownImage = /^oneuptime\/(docker|podman)-agent:/.test(service.image);

  test("GOMEMLIMIT is the memory limiter's limit", () => {
    if (ownImage) {
      expect(
        readRepoFile(`${path.posix.dirname(file)}/Dockerfile.tpl`).split("\n"),
      ).toContain(`ENV GOMEMLIMIT=${limits[0]}MiB`);
      return;
    }

    if (fromSetting) {
      const setting = environmentOf(service).find((entry) => {
        return entry.startsWith(`${fromSetting[1]}=`);
      });
      const fallback = /:-(\d+)\}$/.exec(setting)[1];

      expect(environmentOf(service)).toContain(
        `GOMEMLIMIT=\${${fromSetting[1]}:-${fallback}}MiB`,
      );
      return;
    }

    expect(environmentOf(service)).toContain(`GOMEMLIMIT=${limits[0]}MiB`);
  });

  test("its container may take a quarter more than the limiter's limit, and no more", () => {
    if (fromSetting) {
      expect(service.mem_limit).toBeUndefined();
      return;
    }

    expect(service.mem_limit).toBe(`${(Number(limits[0]) * 5) / 4}m`);
  });

  test("with no fixed limit, it is the first thing the kernel stops when the machine runs out of memory", () => {
    if (!fromSetting) {
      return;
    }

    expect(service.oom_score_adj).toBe(1000);
  });
});

/*
 * The Docker and Podman agents' installers run the image without Compose:
 * the image sets GOMEMLIMIT, so every way of running it has it, and the
 * installer gives the container its limit.
 */
describe.each(["DockerAgent", "PodmanAgent"])(
  "%s: the image and the installer bound the collector as the compose file does",
  (agent) => {
    const limit = readConfig(agent).processors.memory_limiter.limit_mib;

    test("the image sets GOMEMLIMIT to the memory limiter's limit", () => {
      expect(
        readRepoFile(`agents/${agent}/Dockerfile.tpl`).split("\n"),
      ).toContain(`ENV GOMEMLIMIT=${limit}MiB`);
    });

    test("install.sh starts the collector with the compose file's memory limit", () => {
      const install = readRepoFile(`agents/${agent}/install.sh`);
      const run = install.slice(
        install.indexOf("--name oneuptime-"),
        install.indexOf('"$IMAGE"', install.indexOf("--name oneuptime-")),
      );

      expect(run).toContain(`--memory ${(limit * 5) / 4}m`);
    });
  },
);

/*
 * The collectors an install without Docker runs as systemd services
 * (#12618): the VMware agent's, and the OpenStack agent's and its logs and
 * traces profiles'. Each is bounded as its compose service is: GOMEMLIMIT at
 * the memory limiter's limit_mib, and MemoryMax a quarter above it. The
 * OpenStack agent's own limiter is OPENSTACK_AGENT_MEMORY_LIMIT_MIB, which a
 * very large cloud raises, so, as in its compose service, GOMEMLIMIT follows
 * the setting, there is no fixed MemoryMax, and the kernel stops the
 * collector first should it outgrow the machine (#12617).
 */
function nativeCollectorUnits() {
  return fs
    .readdirSync(path.join(REPO_ROOT, "agents"))
    .flatMap((agent) => {
      const directory = path.join(REPO_ROOT, "agents", agent, "systemd");

      if (!fs.existsSync(directory)) {
        return [];
      }

      return fs
        .readdirSync(directory)
        .map((name) => {
          return `agents/${agent}/systemd/${name}`;
        })
        .filter((file) => {
          // The collector, or env starting it with a setting filled in.
          return /^ExecStart=(?:\/usr\/bin\/env \S+ )?\S*\/otelcol-contrib /m.test(
            readRepoFile(file),
          );
        });
    })
    .sort();
}

function unitValues(unit, key) {
  return unit
    .split("\n")
    .filter((line) => {
      return line.startsWith(`${key}=`);
    })
    .map((line) => {
      return line.slice(key.length + 1);
    });
}

const NATIVE_COLLECTOR_UNITS = nativeCollectorUnits();

test("every collector an install without Docker runs is found", () => {
  expect(NATIVE_COLLECTOR_UNITS).toEqual([
    "agents/OpenStackAgent/systemd/oneuptime-openstack-agent-native.service",
    "agents/OpenStackAgent/systemd/oneuptime-openstack-logs-native.service",
    "agents/OpenStackAgent/systemd/oneuptime-openstack-traces-native.service",
    "agents/VMwareAgent/systemd/oneuptime-vmware-agent-native.service",
  ]);
});

describe.each(NATIVE_COLLECTOR_UNITS)("%s", (file) => {
  const unit = readRepoFile(file);
  // The config it runs, which the install puts beside the collector.
  const config = `${file.split("/systemd/")[0]}/${path.posix.basename(
    /--config=(\S+)/.exec(unitValues(unit, "ExecStart")[0])[1],
  )}`;
  const limit = String(
    yaml.load(readRepoFile(config)).processors.memory_limiter.limit_mib,
  );

  const setting = /^\$\{env:([A-Z_]+)\}$/.exec(limit);

  test("GOMEMLIMIT is the memory limiter's limit", () => {
    if (setting) {
      /*
       * Environment= cannot build GOMEMLIMIT from the setting, so env sets
       * it on the command line, where systemd fills the setting in; the
       * unit gives the setting a default, so it is never empty.
       */
      expect(unitValues(unit, "ExecStart")[0]).toMatch(
        new RegExp(
          `^/usr/bin/env GOMEMLIMIT=\\$\\{${setting[1]}\\}MiB \\S+/otelcol-contrib `,
        ),
      );
      expect(unitValues(unit, "Environment")).toEqual(
        expect.arrayContaining([
          expect.stringMatching(new RegExp(`^${setting[1]}=\\d+$`)),
        ]),
      );
      return;
    }

    expect(unitValues(unit, "Environment")).toContain(`GOMEMLIMIT=${limit}MiB`);
  });

  test("it may take a quarter more than the limiter's limit, and no more", () => {
    if (setting) {
      expect(unitValues(unit, "MemoryMax")).toEqual([]);
      return;
    }

    expect(unitValues(unit, "MemoryMax")).toEqual([
      `${(Number(limit) * 5) / 4}M`,
    ]);
  });

  test("with no fixed limit, it is the first thing the kernel stops when the machine runs out of memory", () => {
    if (!setting) {
      return;
    }

    expect(unitValues(unit, "OOMScoreAdjust")).toEqual(["1000"]);
  });
});
