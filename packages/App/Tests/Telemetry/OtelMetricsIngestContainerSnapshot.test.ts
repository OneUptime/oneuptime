import fs from "fs";
import path from "path";
import OtelMetricsIngestService from "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService";
import MetricPipelineRuleService from "../../FeatureSet/Telemetry/Services/MetricPipelineRuleService";
import DockerResourceService, {
  ParsedDockerContainer,
} from "Common/Server/Services/DockerResourceService";
import PodmanResourceService, {
  ParsedPodmanContainer,
} from "Common/Server/Services/PodmanResourceService";
import DockerSwarmResourceService from "Common/Server/Services/DockerSwarmResourceService";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import TelemetryUtil from "Common/Server/Utils/Telemetry/Telemetry";
import {
  CONTAINER_CLASSIFIER_LABEL_KEYS,
  CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX,
} from "Common/Types/DatabaseServer/DatabaseContainerClassifier";
import Metric from "Common/Models/AnalyticsModels/Metric";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { afterEach, describe, expect, test } from "@jest/globals";
import {
  CAPTURED_CONTAINERS,
  CAPTURE_OBSERVED_AT,
  CapturedContainer,
  capturedResourceMetrics,
  capturedStartedAt,
} from "../Fixtures/DockerStatsCapture";

/*
 * The Docker / Podman container snapshot the metrics ingest writes — the
 * only path that fills DockerResource / PodmanResource Container rows for
 * every agent — fed the REAL docker_stats capture of the end-to-end run
 * (see Fixtures/DockerStatsCapture). Pins that the Compose / Testcontainers
 * labels the agent copies onto its metrics, and the container's start time
 * (scrape time − container.uptime), reach the rows the database discovery
 * reads; before, every row had labels NULL and resourceCreationTimestamp
 * NULL, so Compose replicas never grouped, Testcontainers and one-off
 * containers became databases, and the lifetime gate timed containers from
 * their first sighting.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const HOST_ID: ObjectID = ObjectID.generate();
const SERVICE_ID: ObjectID = ObjectID.generate();

const OTHER_DISCOVERIES_RETURNING_NULL: Array<string> = [
  "autoDiscoverKubernetesCluster",
  "autoDiscoverProxmoxCluster",
  "autoDiscoverCephCluster",
  "autoDiscoverStorageArray",
  "autoDiscoverDockerSwarmCluster",
  "autoDiscoverIoTFleet",
  "autoDiscoverVMwareVCenter",
  "autoDiscoverHost",
  "autoDiscoverServerless",
  "autoDiscoverCloudResource",
  "autoDiscoverRum",
  "autoDiscoverDatabaseServer",
];

function request(blocks: Array<JSONObject>): TelemetryRequest {
  return {
    projectId: PROJECT_ID,
    body: { resourceMetrics: blocks },
    headers: {},
  } as unknown as TelemetryRequest;
}

function setupIngest(platform: "docker" | "podman"): jest.SpyInstance {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const service: Record<string, any> = OtelMetricsIngestService as unknown as {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    [key: string]: any;
  };

  jest.spyOn(service, "runBatchHostEnrichment").mockResolvedValue(undefined);
  jest.spyOn(service, "submitMetricsBuffer").mockResolvedValue(undefined);
  for (const method of OTHER_DISCOVERIES_RETURNING_NULL) {
    if (typeof service[method] === "function") {
      jest.spyOn(service, method).mockResolvedValue(null);
    }
  }
  jest
    .spyOn(service, "autoDiscoverDockerHost")
    .mockResolvedValue(platform === "docker" ? HOST_ID : null);
  jest
    .spyOn(service, "autoDiscoverPodmanHost")
    .mockResolvedValue(platform === "podman" ? HOST_ID : null);
  jest.spyOn(service, "resolveTelemetryResource").mockResolvedValue({
    serviceName: "probe-host",
    primaryEntityId: SERVICE_ID,
    primaryEntityType:
      platform === "docker" ? ServiceType.DockerHost : ServiceType.PodmanHost,
    dataRententionInDays: 15,
    serviceRetentionConfig: null,
    serviceRetentionInDays: null,
    projectRetentionConfig: null,
    projectRetentionInDays: 15,
  });
  jest
    .spyOn(MetricPipelineRuleService, "loadRules")
    .mockResolvedValue({ projectRules: [], rulesByServiceId: new Map() });
  jest
    .spyOn(TelemetryUtil, "indexMetricNameServiceNameMap")
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    .mockResolvedValue(undefined as any);

  return platform === "docker"
    ? jest
        .spyOn(DockerResourceService, "bulkUpsertContainers")
        .mockResolvedValue(undefined)
    : jest
        .spyOn(PodmanResourceService, "bulkUpsertContainers")
        .mockResolvedValue(undefined);
}

function written(
  spy: jest.SpyInstance,
): Map<string, ParsedDockerContainer | ParsedPodmanContainer> {
  expect(spy).toHaveBeenCalledTimes(1);
  const args: {
    containers: Array<ParsedDockerContainer | ParsedPodmanContainer>;
  } = spy.mock.calls[0]![0];
  const byName: Map<string, ParsedDockerContainer | ParsedPodmanContainer> =
    new Map<string, ParsedDockerContainer | ParsedPodmanContainer>();
  for (const container of args.containers) {
    byName.set(container.containerName, container);
  }
  return byName;
}

function capturedLabels(container: CapturedContainer): JSONObject | null {
  if (container.labels.length === 0) {
    return null;
  }
  const labels: JSONObject = {};
  for (const [key, value] of container.labels) {
    labels[key] = value;
  }
  return labels;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the Docker container snapshot, from the real docker_stats capture", () => {
  test("regression: each container row carries its Compose / Testcontainers labels and its start time", async () => {
    const upsert: jest.SpyInstance = setupIngest("docker");

    await OtelMetricsIngestService.processMetricsFromQueue(
      request(
        CAPTURED_CONTAINERS.map((container: CapturedContainer): JSONObject => {
          return capturedResourceMetrics(container);
        }),
      ),
    );

    const rows: Map<string, ParsedDockerContainer | ParsedPodmanContainer> =
      written(upsert);
    expect(Array.from(rows.keys()).sort()).toEqual(
      CAPTURED_CONTAINERS.map((container: CapturedContainer): string => {
        return container.name;
      }).sort(),
    );

    for (const container of CAPTURED_CONTAINERS) {
      const row: ParsedDockerContainer | ParsedPodmanContainer = rows.get(
        container.name,
      )!;
      expect(row.containerId).toBe(container.id);
      expect(row.imageName).toBe("postgres:16");
      expect(row.state).toBe("running");
      expect(row.observedAt).toEqual(CAPTURE_OBSERVED_AT);
      expect(row.labels ?? null).toEqual(capturedLabels(container));
      expect(row.startedAt).toEqual(capturedStartedAt(container));
      /*
       * docker_stats sends its CPU percent as a percent (declared "1"):
       * mirrored as it is, never times 100 (OtelMetricsIngestContainerPercent).
       */
      expect(row.cpuPercent).toBeCloseTo(container.cpuUtilization, 10);
      expect(row.memoryBytes).toBe(Number(container.memoryUsageTotal));
    }

    // Started 23:26:39 on the 24th: 1 h 43 min before the scrape, not "just now".
    expect(rows.get("e2e-docker-spans-compose-postgres-1")!.startedAt).toEqual(
      new Date("2026-09-24T23:26:39.057Z"),
    );
  });

  test("backward compatibility: older agents sending bare labels via container_labels_to_metric_labels still populate container rows", async () => {
    const upsert: jest.SpyInstance = setupIngest("docker");

    await OtelMetricsIngestService.processMetricsFromQueue(
      request(
        CAPTURED_CONTAINERS.map((container: CapturedContainer): JSONObject => {
          return capturedResourceMetrics(container, "docker", "metric_labels");
        }),
      ),
    );

    const rows: Map<string, ParsedDockerContainer | ParsedPodmanContainer> =
      written(upsert);
    for (const container of CAPTURED_CONTAINERS) {
      const row: ParsedDockerContainer | ParsedPodmanContainer = rows.get(
        container.name,
      )!;
      expect(row.labels ?? null).toEqual(capturedLabels(container));
    }
  });

  test("when both container.label.<key> and legacy <key> are present, container.label.<key> wins", async () => {
    const upsert: jest.SpyInstance = setupIngest("docker");
    const block: JSONObject = capturedResourceMetrics(
      CAPTURED_CONTAINERS[3]!,
      "docker",
      "resource_attributes",
    );
    const resource: JSONObject = block["resource"] as JSONObject;
    (resource["attributes"] as Array<JSONObject>).push({
      key: "com.docker.compose.project",
      value: { stringValue: "legacy-project" },
    });

    await OtelMetricsIngestService.processMetricsFromQueue(request([block]));

    const row: ParsedDockerContainer | ParsedPodmanContainer = written(
      upsert,
    ).get("e2e-docker-spans-compose-postgres-1")!;
    expect(row.labels?.["com.docker.compose.project"]).toBe(
      "e2e-docker-spans-compose",
    );
  });

  test("only the classifier's label keys become labels — never another resource attribute", async () => {
    const upsert: jest.SpyInstance = setupIngest("docker");
    const block: JSONObject = capturedResourceMetrics(CAPTURED_CONTAINERS[3]!);
    const resource: JSONObject = block["resource"] as JSONObject;
    (resource["attributes"] as Array<JSONObject>).push(
      { key: "com.example.secret", value: { stringValue: "hunter2" } },
      {
        key: `${CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX}com.example.secret`,
        value: { stringValue: "hunter2" },
      },
      { key: "container.command_line", value: { stringValue: "postgres" } },
    );

    await OtelMetricsIngestService.processMetricsFromQueue(request([block]));

    const row: ParsedDockerContainer | ParsedPodmanContainer = written(
      upsert,
    ).get("e2e-docker-spans-compose-postgres-1")!;
    expect(row.labels).toEqual({
      "com.docker.compose.service": "postgres",
      "com.docker.compose.oneoff": "False",
      "com.docker.compose.project": "e2e-docker-spans-compose",
    });
  });

  test("an agent without the label mapping or container.uptime leaves labels and start time alone", async () => {
    const upsert: jest.SpyInstance = setupIngest("docker");
    const block: JSONObject = capturedResourceMetrics({
      ...CAPTURED_CONTAINERS[3]!,
      labels: [],
    });
    const scope: JSONObject = (block["scopeMetrics"] as Array<JSONObject>)[0]!;
    scope["metrics"] = (scope["metrics"] as Array<JSONObject>).filter(
      (metric: JSONObject): boolean => {
        return metric["name"] !== "container.uptime";
      },
    );

    await OtelMetricsIngestService.processMetricsFromQueue(request([block]));

    const row: ParsedDockerContainer | ParsedPodmanContainer = written(
      upsert,
    ).get("e2e-docker-spans-compose-postgres-1")!;
    expect(row.labels).toBeNull();
    expect(row.startedAt).toBeNull();
    expect(row.cpuPercent).not.toBeNull();
  });
});

describe("the Podman container snapshot", () => {
  test.each(["resource_attributes", "metric_labels"] as const)(
    "carries the same labels and start time (%s, Podman's Docker-compatible API)",
    async (labelStyle: "resource_attributes" | "metric_labels") => {
      const upsert: jest.SpyInstance = setupIngest("podman");

      await OtelMetricsIngestService.processMetricsFromQueue(
        request(
          CAPTURED_CONTAINERS.map(
            (container: CapturedContainer): JSONObject => {
              return capturedResourceMetrics(container, "podman", labelStyle);
            },
          ),
        ),
      );

      const rows: Map<string, ParsedDockerContainer | ParsedPodmanContainer> =
        written(upsert);
      for (const container of CAPTURED_CONTAINERS) {
        const row: ParsedDockerContainer | ParsedPodmanContainer = rows.get(
          container.name,
        )!;
        expect(row.labels ?? null).toEqual(capturedLabels(container));
        expect(row.startedAt).toEqual(capturedStartedAt(container));
      }
    },
  );
});

describe("Docker Swarm metrics with container.label.<key> resource attributes", () => {
  test("files container.label.com.docker.swarm.* under resource.docker.swarm.service.name and resource.docker.swarm.node.id", async () => {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const service: Record<string, any> =
      OtelMetricsIngestService as unknown as {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        [key: string]: any;
      };
    const submitted: Array<Metric> = [];
    jest.spyOn(service, "runBatchHostEnrichment").mockResolvedValue(undefined);
    jest
      .spyOn(service, "submitMetricsBuffer")
      .mockImplementation(async (buffer: unknown) => {
        if (Array.isArray(buffer)) {
          submitted.push(...(buffer as Array<Metric>));
        }
      });
    for (const method of [
      ...OTHER_DISCOVERIES_RETURNING_NULL,
      "autoDiscoverDockerHost",
      "autoDiscoverPodmanHost",
    ]) {
      if (
        method !== "autoDiscoverDockerSwarmCluster" &&
        typeof service[method] === "function"
      ) {
        jest.spyOn(service, method).mockResolvedValue(null);
      }
    }
    jest
      .spyOn(DockerSwarmResourceService, "bulkUpdateLatestMetrics")
      .mockResolvedValue(undefined);
    jest
      .spyOn(service, "autoDiscoverDockerSwarmCluster")
      .mockResolvedValue(HOST_ID);
    jest.spyOn(service, "resolveTelemetryResource").mockResolvedValue({
      serviceName: "docker-swarm/prod-swarm",
      primaryEntityId: SERVICE_ID,
      primaryEntityType: ServiceType.DockerSwarmCluster,
      dataRententionInDays: 15,
      serviceRetentionConfig: null,
      serviceRetentionInDays: null,
      projectRetentionConfig: null,
      projectRetentionInDays: 15,
    });
    jest
      .spyOn(MetricPipelineRuleService, "loadRules")
      .mockResolvedValue({ projectRules: [], rulesByServiceId: new Map() });
    jest
      .spyOn(TelemetryUtil, "indexMetricNameServiceNameMap")
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      .mockResolvedValue(undefined as any);

    const swarmBlock: JSONObject = {
      resource: {
        attributes: [
          {
            key: "docker.swarm.cluster.name",
            value: { stringValue: "prod-swarm" },
          },
          { key: "container.runtime", value: { stringValue: "docker" } },
          {
            key: "container.name",
            value: { stringValue: "shop_api.1.x7y8z9abcdefghijklmnopqrs" },
          },
          {
            key: "container.label.com.docker.swarm.service.name",
            value: { stringValue: "shop_api" },
          },
          {
            key: "container.label.com.docker.swarm.node.id",
            value: { stringValue: "6b9e8xyl1u9e3jg1dyvq6ocb8" },
          },
        ],
      },
      scopeMetrics: [
        {
          scope: {
            name: "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/dockerstatsreceiver",
            version: "0.166.0",
          },
          metrics: [
            {
              name: "container.memory.percent",
              unit: "%",
              gauge: {
                dataPoints: [
                  {
                    timeUnixNano: "1790298620523629320",
                    asDouble: 42.5,
                  },
                ],
              },
            },
          ],
        },
      ],
    };

    await OtelMetricsIngestService.processMetricsFromQueue(
      request([swarmBlock]),
    );

    expect(submitted.length).toBeGreaterThan(0);
    const attrs: JSONObject = submitted[0]!.attributes as JSONObject;
    expect(attrs["resource.docker.swarm.service.name"]).toBe("shop_api");
    expect(attrs["resource.docker.swarm.node.id"]).toBe(
      "6b9e8xyl1u9e3jg1dyvq6ocb8",
    );
  });
});

/*
 * The docker_stats receiver block of an agent config, as indented
 * `key: value` lines under `receivers: docker_stats:` — enough to read
 * the maps these tests check without a YAML dependency.
 */
function dockerStatsSection(config: string): Array<string> {
  const lines: Array<string> = config.split("\n");
  const start: number = lines.findIndex((line: string): boolean => {
    return line.trimEnd() === "  docker_stats:";
  });
  expect(start).toBeGreaterThanOrEqual(0);
  const section: Array<string> = [];
  for (const line of lines.slice(start + 1)) {
    if (line.trim() && !line.startsWith("    ")) {
      break;
    }
    section.push(line);
  }
  return section;
}

// The `key: value` pairs one indentation level under `name:` in a section.
function mapUnder(
  section: Array<string>,
  name: string,
): Record<string, string> {
  const start: number = section.findIndex((line: string): boolean => {
    return line.trim() === `${name}:`;
  });
  if (start < 0) {
    return {};
  }
  const indent: number = section[start]!.search(/\S/);
  const map: Record<string, string> = {};
  for (const line of section.slice(start + 1)) {
    if (!line.trim() || line.trim().startsWith("#")) {
      continue;
    }
    const lineIndent: number = line.search(/\S/);
    if (lineIndent <= indent) {
      break;
    }
    const match: RegExpMatchArray | null = line
      .trim()
      .match(/^([^:\s]+):\s*(.*)$/);
    if (match && lineIndent === indent + 2) {
      map[match[1]!] = match[2]!.trim();
    }
  }
  return map;
}

// The `- strict: <value>` entries one indentation level under `name:`.
function strictListUnder(section: Array<string>, name: string): Array<string> {
  const start: number = section.findIndex((line: string): boolean => {
    return line.trim() === `${name}:`;
  });
  if (start < 0) {
    return [];
  }
  const indent: number = section[start]!.search(/\S/);
  const list: Array<string> = [];
  const strictEntryPattern: RegExp = /^-\s+strict:\s*(\S+)$/;
  for (const line of section.slice(start + 1)) {
    if (!line.trim() || line.trim().startsWith("#")) {
      continue;
    }
    const lineIndent: number = line.search(/\S/);
    if (lineIndent <= indent) {
      break;
    }
    const match: RegExpMatchArray | null = strictEntryPattern.exec(line.trim());
    if (match && lineIndent === indent + 2) {
      list.push(match[1]!);
    }
  }
  return list;
}

describe("the agents copy exactly the labels the classifier reads", () => {
  test.each(["DockerAgent", "PodmanAgent"])(
    "%s copies CONTAINER_CLASSIFIER_LABEL_KEYS via container_labels_to_resource_attributes, never the deprecated container_labels_to_metric_labels or command line",
    (agent: string) => {
      const config: string = fs.readFileSync(
        path.resolve(
          __dirname,
          "../../../../agents",
          agent,
          "otel-collector-config.yaml",
        ),
        "utf8",
      );
      const section: Array<string> = dockerStatsSection(config);

      expect(mapUnder(section, "container_labels_to_metric_labels")).toEqual(
        {},
      );
      expect(config).not.toContain("container_labels_to_metric_labels");

      const strictLabels: Array<string> = strictListUnder(
        section,
        "container_labels_to_resource_attributes",
      );
      expect([...strictLabels].sort()).toEqual(
        [...CONTAINER_CLASSIFIER_LABEL_KEYS].sort(),
      );

      // The start time comes from container.uptime.
      expect(section.join("\n")).toMatch(
        /\n {6}container\.uptime:\n {8}enabled: true/,
      );
      // A command line can carry secrets: it must never be exported.
      expect(section.join("\n")).not.toMatch(
        /container\.command_line:\s*\n\s*enabled:\s*true/,
      );
      expect(mapUnder(section, "resource_attributes")).toEqual({});
    },
  );
});
