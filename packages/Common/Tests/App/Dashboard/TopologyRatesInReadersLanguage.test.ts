import { afterEach, describe, expect, test } from "@jest/globals";
import DockerSwarmResource from "../../../Models/DatabaseModels/DockerSwarmResource";
import KubernetesContainer from "../../../Models/DatabaseModels/KubernetesContainer";
import KubernetesResource from "../../../Models/DatabaseModels/KubernetesResource";
import OpenStackResource from "../../../Models/DatabaseModels/OpenStackResource";
import VMwareResource from "../../../Models/DatabaseModels/VMwareResource";
import { setDateDisplayLanguage } from "../../../Types/DateLanguage";
import { HostHealthRow } from "../../../Types/Host/HostHealth";
import { VMwareResourceKind } from "../../../Types/Monitor/MonitorStepVMwareMonitor";
import { OpenStackResourceKind } from "../../../Types/OpenStack/OpenStackResourceKind";
import EntityRelationshipType from "../../../Types/Telemetry/EntityRelationshipType";
import EntityType from "../../../Types/Telemetry/EntityType";
import {
  InfrastructureData,
  ServiceMapData,
  TopologyEntity,
  TopologyRelationship,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Topology/TopologyData";
import {
  ResourceTopologyGraph,
  ResourceTopologyNode,
  ResourceTopologyRelation,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceTopology/ResourceTopologyModel";
import { buildDockerSwarmTopology } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceTopology/Builders/DockerSwarmTopology";
import {
  HOST_ROOT_ID,
  HostTopologyInput,
  buildHostTopology,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceTopology/Builders/HostTopology";
import {
  buildKubernetesTopology,
  kubernetesNodeId,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceTopology/Builders/KubernetesTopology";
import { buildOpenStackTopology } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceTopology/Builders/OpenStackTopology";
import { buildVMwareTopology } from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceTopology/Builders/VMwareTopology";
import {
  MESSAGE_RATE_PER_SECOND,
  formatMessageQueueTopologyErrorRate,
  formatMessageQueueTopologyPercent,
  formatMessageQueueTopologyRate,
} from "../../../../App/FeatureSet/Dashboard/src/Components/MessageQueue/Topology/MessageQueueTopologyModel";
import { formatMessageQueueHeadlineShort } from "../../../../App/FeatureSet/Dashboard/src/Components/MessageQueue/Topology/MessageQueueTopologyPresentation";
import { Translator } from "../../../Types/Translator";
import {
  DASHBOARD_LANGUAGES,
  dashboardTranslator,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";

/*
 * A HOST'S MAP AND THE QUEUE MAP, IN THE READER'S LANGUAGE (#8259).
 *
 * The service map wrote its call rates and error shares in the reader's
 * language (#7725), and two other maps went on writing "600/min", "1.0/s"
 * and "10.0%" in Latin digits with English units beside translated words:
 * a host's topology (its services' Requests and Errors, the reason a
 * service is red, an edge's rate) and the message queue topology (a
 * card's in, out and errors, an edge's label, the drawer's figures). Each
 * is written now in the reader's digits, decimal sign and percent sign,
 * the unit a sentence of the locale ("{{rate}}/min", "{{rate}}/s"); English
 * reads exactly as it always did.
 */

const NOW: Date = new Date("2026-10-21T12:00:00Z");
const RANGE_START: Date = new Date(NOW.getTime() - 24 * 60 * 60 * 1000);
const LATIN_DIGIT: RegExp = /[0-9]/;

function spaced(text: string): string {
  return withoutIsolateMarks(text).replace(/[\u00a0\u202f]/g, " ");
}

function entity(key: string, type: EntityType, name: string): TopologyEntity {
  return {
    entityKey: key,
    entityType: type,
    displayName: name,
    lastSeenAt: NOW,
  };
}

function edge(
  from: string,
  to: string,
  type: EntityRelationshipType,
  callCount?: number,
  errorCount?: number,
): TopologyRelationship {
  return {
    fromEntityKey: from,
    toEntityKey: to,
    relationshipType: type,
    callCount: callCount,
    errorCount: errorCount,
  };
}

const ENTITIES: Array<TopologyEntity> = [
  entity("host", EntityType.Host, "web-01"),
  entity("other-host", EntityType.Host, "web-02"),
  entity("checkout", EntityType.Service, "checkout"),
  entity("storefront", EntityType.Service, "storefront"),
  entity("payments", EntityType.Service, "payments"),
];

function input(translator?: Translator): HostTopologyInput {
  const infrastructure: InfrastructureData = {
    rangeStart: RANGE_START,
    loadedAt: NOW,
    entities: ENTITIES,
    relationships: [
      edge("checkout", "host", EntityRelationshipType.RunsOn),
      edge("storefront", "host", EntityRelationshipType.RunsOn),
      edge("payments", "other-host", EntityRelationshipType.RunsOn),
    ],
    collections: [],
    totals: {} as InfrastructureData["totals"],
    truncation: null,
    dependencyTruncation: null,
  };
  const serviceMap: ServiceMapData = {
    rangeStart: RANGE_START,
    loadedAt: NOW,
    entities: ENTITIES,
    relationships: [
      edge(
        "storefront",
        "checkout",
        EntityRelationshipType.DependsOn,
        9000,
        900,
      ),
      edge("checkout", "payments", EntityRelationshipType.DependsOn, 200, 14),
    ],
    runsOnCounts: {} as ServiceMapData["runsOnCounts"],
    truncations: [],
  };

  return {
    host: { id: "host-row", name: "web-01", lastSeenAt: NOW },
    hostEntityKey: "host",
    infrastructure: infrastructure,
    serviceMap: serviceMap,
    now: NOW,
    ...(translator ? { translator: translator } : {}),
  };
}

function node(graph: ResourceTopologyGraph, id: string): ResourceTopologyNode {
  const found: ResourceTopologyNode | undefined = graph.nodes.get(id);

  if (!found) {
    throw new Error(`no node ${id}`);
  }

  return found;
}

function facts(graph: ResourceTopologyGraph, id: string): Array<string> {
  return (node(graph, id).facts || []).map(
    (fact: { label: string; value: string }): string => {
      return spaced(fact.value);
    },
  );
}

function details(graph: ResourceTopologyGraph): Array<string> {
  return graph.relations
    .map((relation: ResourceTopologyRelation): string => {
      return spaced(relation.detail || "");
    })
    .filter(Boolean)
    .sort();
}

describe("a host's topology", () => {
  test("English reads exactly as it did, with a translator or none", () => {
    for (const graph of [
      buildHostTopology(input()),
      buildHostTopology(input(dashboardTranslator("en"))),
    ]) {
      expect(facts(graph, "service:checkout")).toEqual(["600/min", "10.0%"]);
      expect(details(graph)).toEqual(["13/min", "600/min"]);
      expect(
        node(graph, "service:checkout").reasons?.map(
          (reason: { values?: Record<string, string> | undefined }): string => {
            return reason.values?.["rate"] || "";
          },
        ),
      ).toEqual(["10.0%"]);
    }
  });

  test("German: its own unit and decimal comma", () => {
    const graph: ResourceTopologyGraph = buildHostTopology(
      input(dashboardTranslator("de")),
    );

    expect(facts(graph, "service:checkout")).toEqual(["600/Min.", "10,0 %"]);
    expect(details(graph)).toEqual(["13/Min.", "600/Min."]);
  });

  test("Persian: no Latin digit on a service's facts, its reasons or an edge", () => {
    const graph: ResourceTopologyGraph = buildHostTopology(
      input(dashboardTranslator("fa")),
    );

    for (const text of [
      ...facts(graph, "service:checkout"),
      ...details(graph),
      ...(node(graph, "service:checkout").reasons || []).map(
        (reason: { values?: Record<string, string> | undefined }): string => {
          return reason.values?.["rate"] || "";
        },
      ),
    ]) {
      expect(text).not.toMatch(LATIN_DIGIT);
    }

    expect(facts(graph, "service:checkout")).toEqual(["۶۰۰/دقیقه", "۱۰٫۰٪"]);
  });

  test("Arabic: Latin digits, its own unit", () => {
    const graph: ResourceTopologyGraph = buildHostTopology(
      input(dashboardTranslator("ar")),
    );

    expect(facts(graph, "service:checkout")[0]).toBe("600/دقيقة");
  });
});

/*
 * A FIGURE ON A PART'S CARD, ON EVERY RESOURCE MAP (#21832).
 *
 * An OpenStack host's card read "نمونه‌ها3" on a Persian map: how many
 * instances it holds was put on the card as the number is, under a share of
 * its vCPUs in Persian digits. So were a vSphere cluster's effective hosts, a
 * Swarm service's replicas, a workload's ready replicas and a pod's restarts,
 * and a host's CPU and memory, a percentage put together by hand.
 */
describe("the figures on a resource map's cards", () => {
  const card: (graph: ResourceTopologyGraph, id: string) => Array<string> = (
    graph: ResourceTopologyGraph,
    id: string,
  ): Array<string> => {
    return (node(graph, id).facts || []).map(
      (fact: { label: string; value: string }): string => {
        return `${fact.label}: ${spaced(fact.value)}`;
      },
    );
  };

  const openStackHost: () => Array<string> = (): Array<string> => {
    return card(
      buildOpenStackTopology({
        cloud: { id: "cloud", name: "production", lastSeenAt: NOW },
        rows: [
          Object.assign(new OpenStackResource(), {
            kind: OpenStackResourceKind.Hypervisor,
            externalId: "compute-3",
            name: "compute-3",
            regionName: "RegionOne",
            availabilityZone: "nova",
            lastSeenAt: NOW,
            instanceCount: 3,
          }),
        ],
        now: NOW,
      }),
      "hypervisor:compute-3",
    );
  };

  const vmwareCluster: () => Array<string> = (): Array<string> => {
    return card(
      buildVMwareTopology({
        vcenter: { id: "vcenter", name: "vcsa", lastSeenAt: NOW },
        rows: [
          Object.assign(new VMwareResource(), {
            kind: VMwareResourceKind.Cluster,
            externalId: "cluster/prod",
            name: "prod",
            clusterName: "prod",
            datacenterName: "Amsterdam",
            metricsUpdatedAt: NOW,
            hostCount: 3,
            effectiveHostCount: 2,
          }),
        ],
        now: NOW,
      }),
      "vmware.cluster:cluster/prod",
    );
  };

  // While it updates, its status says so and the card counts its replicas.
  const swarmService: () => Array<string> = (): Array<string> => {
    return card(
      buildDockerSwarmTopology({
        cluster: { id: "swarm", name: "swarm-prod", lastSeenAt: NOW },
        rows: [
          Object.assign(new DockerSwarmResource(), {
            kind: "Service",
            externalId: "api",
            name: "shop_api",
            desiredReplicas: 3,
            runningReplicas: 2,
            attributes: { updateState: "updating" },
            lastSeenAt: NOW,
          }),
        ],
        now: NOW,
      }).services,
      "service:api",
    );
  };

  const kubernetesWorkload: () => Array<string> = (): Array<string> => {
    const workloads: ResourceTopologyGraph = buildKubernetesTopology({
      cluster: { id: "cluster", name: "prod", lastSeenAt: NOW },
      rows: [
        Object.assign(new KubernetesResource(), {
          kind: "Deployment",
          name: "api",
          namespaceKey: "shop",
          spec: { replicas: 3 },
          status: { readyReplicas: 2, availableReplicas: 2 },
          lastSeenAt: NOW,
        }),
        Object.assign(new KubernetesResource(), {
          kind: "Pod",
          name: "api-1",
          namespaceKey: "shop",
          phase: "Running",
          lastSeenAt: NOW,
        }),
      ],
      containers: [
        Object.assign(new KubernetesContainer(), {
          podName: "api-1",
          podNamespaceKey: "shop",
          name: "api",
          state: "running",
          isReady: true,
          restartCount: 14,
          lastSeenAt: NOW,
        }),
      ],
      now: NOW,
    }).workloads;

    return [
      ...card(workloads, kubernetesNodeId("k8s.deployment", "shop", "api")),
      ...card(workloads, kubernetesNodeId("k8s.pod", "shop", "api-1")),
    ];
  };

  const hostReadings: () => Array<string> = (): Array<string> => {
    const health: HostHealthRow = {
      otelCollectorStatus: "connected",
      lastSeenAt: NOW,
      cpuCores: 4,
      latestCpuPercent: 37.6,
      latestMemoryPercent: 61.2,
      readingsUpdatedAt: NOW,
    };

    return card(
      buildHostTopology({
        ...input(),
        host: { id: "host-row", name: "web-01", lastSeenAt: NOW, health },
      }),
      HOST_ROOT_ID,
    );
  };

  afterEach(() => {
    setDateDisplayLanguage(null);
  });

  test.each([
    [
      "an OpenStack host's instances",
      openStackHost,
      ["Instances: 3"],
      ["Instances: 3"],
      ["Instances: ۳"],
    ],
    [
      "a vSphere cluster's effective hosts",
      vmwareCluster,
      ["Effective hosts: 2/3"],
      ["Effective hosts: 2/3"],
      ["Effective hosts: ۲/۳"],
    ],
    [
      "a Swarm service's replicas",
      swarmService,
      ["Replicas: 2/3"],
      ["Replicas: 2/3"],
      ["Replicas: ۲/۳"],
    ],
    [
      "a Kubernetes workload's ready replicas and a pod's restarts",
      kubernetesWorkload,
      ["Ready: 2/3", "Restarts: 14"],
      ["Ready: 2/3", "Restarts: 14"],
      ["Ready: ۲/۳", "Restarts: ۱۴"],
    ],
    [
      "a host's CPU and memory",
      hostReadings,
      ["CPU: 38%", "Memory: 61%"],
      ["CPU: 38 %", "Memory: 61 %"],
      ["CPU: ۳۸٪", "Memory: ۶۱٪"],
    ],
  ] as Array<
    [string, () => Array<string>, Array<string>, Array<string>, Array<string>]
  >)(
    "%s, as English, German and Persian write them",
    (
      _what: string,
      draw: () => Array<string>,
      english: Array<string>,
      german: Array<string>,
      persian: Array<string>,
    ) => {
      expect(draw()).toEqual(english);

      setDateDisplayLanguage("de");
      expect(draw()).toEqual(german);

      setDateDisplayLanguage("fa");
      expect(draw()).toEqual(persian);
    },
  );
});

describe("the message queue topology's rates and shares", () => {
  const en: Translator = dashboardTranslator("en");
  const de: Translator = dashboardTranslator("de");
  const fa: Translator = dashboardTranslator("fa");
  const ar: Translator = dashboardTranslator("ar");

  test("English reads exactly as it did, with a translator or none", () => {
    const cases: Array<[number, number, string]> = [
      [3600, 3600, "1.0/s"],
      [36000, 3600, "10/s"],
      [3_600_000, 3600, "1.0k/s"],
      [3_600_000_000, 3600, "1.0M/s"],
      [600, 3600, "10/min"],
      [6, 3600, "0.1/min"],
      [1, 3600, "<0.1/min"],
      [0, 3600, "—"],
      [10, 0, "—"],
    ];

    for (const [messages, seconds, english] of cases) {
      expect(formatMessageQueueTopologyRate(messages, seconds)).toBe(english);
      expect(
        spaced(formatMessageQueueTopologyRate(messages, seconds, en)),
      ).toBe(english);
    }

    for (const [percent, english] of [
      [0, "0%"],
      [0.04, "<0.1%"],
      [2.5, "2.5%"],
      [140, "100.0%"],
      [null, "—"],
      [-1, "—"],
    ] as Array<[number | null, string]>) {
      expect(formatMessageQueueTopologyPercent(percent)).toBe(english);
      expect(formatMessageQueueTopologyPercent(percent, en)).toBe(english);
    }

    expect(formatMessageQueueTopologyErrorRate(200, 5)).toBe("2.5%");
    expect(formatMessageQueueTopologyErrorRate(0, 5)).toBe("—");
  });

  test("German: a decimal comma and its own units", () => {
    expect(spaced(formatMessageQueueTopologyRate(3600, 3600, de))).toBe(
      "1,0/s",
    );
    expect(spaced(formatMessageQueueTopologyRate(600, 3600, de))).toBe(
      "10/Min.",
    );
    expect(spaced(formatMessageQueueTopologyRate(1, 3600, de))).toBe(
      "<0,1/Min.",
    );
    expect(spaced(formatMessageQueueTopologyRate(3_600_000, 3600, de))).toBe(
      "1,0k/s",
    );
    expect(spaced(formatMessageQueueTopologyPercent(2.5, de))).toBe("2,5 %");
    expect(spaced(formatMessageQueueTopologyErrorRate(200, 5, de))).toBe(
      "2,5 %",
    );
  });

  test("Persian: Persian digits, units and percent sign, no Latin digit", () => {
    for (const text of [
      formatMessageQueueTopologyRate(3600, 3600, fa),
      formatMessageQueueTopologyRate(600, 3600, fa),
      formatMessageQueueTopologyRate(1, 3600, fa),
      formatMessageQueueTopologyRate(3_600_000, 3600, fa),
      formatMessageQueueTopologyPercent(2.5, fa),
      formatMessageQueueTopologyPercent(0.04, fa),
      formatMessageQueueTopologyErrorRate(200, 5, fa),
    ]) {
      expect(text).not.toMatch(LATIN_DIGIT);
    }

    expect(spaced(formatMessageQueueTopologyRate(600, 3600, fa))).toBe(
      "۱۰/دقیقه",
    );
    expect(spaced(formatMessageQueueTopologyRate(3600, 3600, fa))).toBe(
      "۱٫۰/ثانیه",
    );
    expect(formatMessageQueueTopologyPercent(2.5, fa)).toBe("۲٫۵٪");
  });

  test("Arabic: Latin digits, its own units", () => {
    expect(spaced(formatMessageQueueTopologyRate(3600, 3600, ar))).toBe(
      "1.0/ث",
    );
  });

  test("a headline's short figure, in the reader's digits", () => {
    const headline: Parameters<typeof formatMessageQueueHeadlineShort>[0] = {
      value: 2500,
      descriptor: { kind: "counter" },
    } as Parameters<typeof formatMessageQueueHeadlineShort>[0];

    expect(formatMessageQueueHeadlineShort(headline)).toBe("2.5k/s");
    expect(formatMessageQueueHeadlineShort(headline, fa)).toBe("۲٫۵k/s");
  });

  test("the per-second rate is worded in every language the Dashboard ships", () => {
    for (const language of DASHBOARD_LANGUAGES) {
      const locale: Record<string, string> = readDashboardLocale(language);
      const wording: string | undefined = locale[MESSAGE_RATE_PER_SECOND];

      expect({ language, worded: typeof wording === "string" }).toEqual({
        language,
        worded: true,
      });
      expect(wording).toContain("{{rate}}");
    }

    expect(readDashboardLocale("fa")[MESSAGE_RATE_PER_SECOND]).toBe(
      "{{rate}}/ثانیه",
    );
  });
});
