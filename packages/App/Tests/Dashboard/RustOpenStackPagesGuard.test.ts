import { describe, expect, test } from "@jest/globals";
import OpenStackResource from "Common/Models/DatabaseModels/OpenStackResource";
import { JSONObject } from "Common/Types/JSON";
import { OpenStackBareMetalClass } from "Common/Types/OpenStack/OpenStackBareMetal";
import {
  OpenStackBlastRadius,
  OpenStackBlastRadiusOwner,
  OpenStackBlastRadiusProject,
} from "Common/Types/OpenStack/OpenStackBlastRadius";
import { OpenStackCountRow } from "Common/Types/OpenStack/OpenStackCounts";
import {
  OpenStackContainerClusterLink,
  OpenStackLinkedHost,
  OpenStackLinkedInstance,
  OpenStackLinkedKubernetesNode,
  OpenStackPlacement,
  OpenStackReachAcrossProducts,
  OpenStackServicePlacement,
  OpenStackStoragePoolCephLink,
} from "Common/Types/OpenStack/OpenStackLinks";
import {
  OpenStackRegionSummary,
  OpenStackRowsLeftOut,
  OpenStackTopConsumer,
  OpenStackTopConsumers,
} from "Common/Types/OpenStack/OpenStackOverview";
import { OpenStackResourceKind } from "Common/Types/OpenStack/OpenStackResourceKind";
import fs from "fs";
import path from "path";
import { OpenStackInstancesByHost } from "../../FeatureSet/Dashboard/src/Components/ResourceTopology/Builders/OpenStackTopology";
import { OpenStackTopologyAnswer } from "../../FeatureSet/Dashboard/src/Components/ResourceTopology/Builders/OpenStackTopologyAnswer";
import { getOpenStackAttentionItems } from "../../FeatureSet/Dashboard/src/Pages/OpenStack/Utils/OpenStackHealth";
import { OpenStackStoragePoolCephRead } from "../../FeatureSet/Dashboard/src/Pages/OpenStack/Utils/OpenStackLinkReads";
import {
  OpenStackAttentionAnswer,
  toOpenStackAttentionRow,
} from "../../FeatureSet/Dashboard/src/Pages/OpenStack/Utils/OpenStackOverviewReads";
import { OPENSTACK_ROW_SELECT } from "../../FeatureSet/Dashboard/src/Pages/OpenStack/Utils/OpenStackPartData";
import {
  OpenStackDomainSummary,
  OpenStackProjectHostDown,
  OpenStackProjectLabel,
  OpenStackProjectSummary,
} from "../../FeatureSet/Dashboard/src/Pages/OpenStack/Utils/OpenStackProjectReads";
import { OpenStackInventorySummary } from "../../FeatureSet/Dashboard/src/Pages/OpenStack/Utils/OpenStackResourceUtils";

/*
 * WHAT THE RUST SERVER ANSWERS THE PAGES OF AN OPENSTACK CLOUD IS WHAT THE
 * DASHBOARD READS (#18330, #18331, #18332, #18333, #18334).
 *
 * The two fixtures of rust/crates/ou-domain-core/tests hold the inventory of a
 * cloud and what its pages are answered, and what the pages of the other
 * products are answered about it. The Rust tests hold the server to them. A page
 * never fails over an answer it cannot read: a number under another name is 0
 * and a map without rows is empty, and no error says so. So this holds the names
 * in the answers to the types, and the parts that the server says may need
 * someone to the rules that the pages judge them by.
 */

const RUST_TESTS: string = path.resolve(
  __dirname,
  "../../../..",
  "rust/crates/ou-domain-core/tests",
);

// When the pages of the fixture were asked.
const NOW: Date = new Date("2026-12-01T12:00:00.000Z");

interface Page {
  route: string;
  body: JSONObject;
  answer: JSONObject;
}

const FIXTURE: { inventory: Array<JSONObject>; pages: Array<Page> } =
  JSON.parse(
    fs.readFileSync(
      path.join(RUST_TESTS, "fixtures/openstack_pages.json"),
      "utf8",
    ),
  );

// What the other products' pages ask: a route, and what it is asked about.
type Link = { path: string; body: JSONObject; answer: JSONObject };
const LINKS: { places: Array<Link>; ceph: Array<Link> } = JSON.parse(
  fs.readFileSync(
    path.join(RUST_TESTS, "fixtures/openstack_links.json"),
    "utf8",
  ),
);
const ANSWERED: Array<Page> = [
  ...FIXTURE.pages,
  ...[...LINKS.places, ...LINKS.ceph].map((link: Link): Page => {
    return { ...link, route: link.path.split("/")[0]! };
  }),
];

// Every name of a type: true for what is always there, false for what can be left out.
type Names<T> = {
  [Name in keyof T]-?: undefined extends T[Name] ? false : true;
};

const INVENTORY_SUMMARY: Names<
  Omit<OpenStackInventorySummary, "optionalServices">
> = {
  regionCount: true,
  availabilityZoneCount: true,
  hypervisorCount: true,
  instanceCount: true,
  activeInstanceCount: true,
  volumeCount: true,
  networkCount: true,
  routerCount: true,
  floatingIpCount: true,
  projectCount: true,
  serviceCount: true,
  downServiceCount: true,
  bareMetalNodeCount: true,
  bareMetalProviderCount: true,
  bareMetalProvidersNotListedCount: true,
  services: true,
  closedServices: true,
  vcpuCapacity: true,
  vcpuAllocated: true,
  memoryCapacityBytes: true,
  memoryAllocatedBytes: true,
  storageCapacityBytes: true,
  storageUsedBytes: true,
  stackCount: true,
  containerClusterCount: true,
  shareCount: true,
  loadBalancerCount: true,
  databaseInstanceCount: true,
  objectContainerCount: true,
  dnsZoneCount: true,
};

const REGION: Names<OpenStackRegionSummary> = {
  regionName: true,
  apiCount: true,
  downApiCount: true,
  serviceCount: true,
  downServiceCount: true,
  hypervisorCount: true,
  instanceCount: true,
  vcpuCapacity: true,
  vcpuAllocated: true,
  memoryCapacityBytes: true,
  memoryAllocatedBytes: true,
  storageCapacityBytes: true,
  storageUsedBytes: true,
};

const TOP_CONSUMERS: Names<OpenStackTopConsumers> = {
  projectsByInstances: true,
  projectsByVolumeBytes: true,
};

const TOP_CONSUMER: Names<OpenStackTopConsumer> = {
  projectId: true,
  name: true,
  value: true,
};

const BARE_METAL_CLASS: Names<OpenStackBareMetalClass> = {
  resourceClass: true,
  nodeCount: true,
  availableCount: true,
  deployedCount: true,
  maintenanceCount: true,
  failedCount: true,
};

const COUNT: Names<OpenStackCountRow> = {
  value: true,
  regionName: true,
  count: true,
  sizeBytes: true,
};

const ATTENTION: Names<OpenStackAttentionAnswer> = {
  rows: true,
  totalsByKind: true,
  leftOut: true,
};

const LEFT_OUT: Names<OpenStackRowsLeftOut> = {
  kind: true,
  regionName: true,
  name: true,
  family: true,
  state: true,
  count: true,
};

const PROJECT: Names<OpenStackProjectSummary> = {
  projectId: true,
  instanceCount: true,
  activeInstanceCount: true,
  volumeCount: true,
  networkCount: true,
  routerCount: true,
  floatingIpCount: true,
  stackCount: true,
  containerClusterCount: true,
  shareCount: true,
  loadBalancerCount: true,
  databaseInstanceCount: true,
  dnsZoneCount: true,
  objectContainerCount: true,
};

const HOST_DOWN: Names<OpenStackProjectHostDown> = {
  hypervisorName: true,
  regionName: true,
  externalId: true,
  instanceCount: true,
};

const LABEL: Names<OpenStackProjectLabel> = {
  key: true,
  value: true,
  instanceCount: true,
};

const DOMAIN: Names<OpenStackDomainSummary> = {
  domainId: true,
  projectCount: true,
  enabledProjectCount: true,
};

const TOPOLOGY: Names<OpenStackTopologyAnswer> = {
  rows: true,
  totalsByKind: true,
  instancesByHost: true,
  isSummarized: true,
  projectNames: true,
};

const INSTANCES_BY_HOST: Names<OpenStackInstancesByHost> = {
  regionName: true,
  hypervisorName: true,
  instanceCount: true,
};

const BLAST_RADIUS: Names<OpenStackBlastRadius> = {
  instanceCount: true,
  volumeCount: true,
  routerCount: true,
  floatingIpCount: true,
  stackCount: true,
  containerClusterCount: true,
  shareCount: true,
  loadBalancerCount: true,
  databaseInstanceCount: true,
  dnsZoneCount: true,
  objectContainerCount: true,
  projectCount: true,
  projects: true,
  isKnown: true,
  everyProject: false,
  acrossProducts: false,
  belongsTo: false,
  magnumClusters: false,
  amphorae: false,
  loadBalancers: false,
};

const BLAST_RADIUS_PROJECT: Names<OpenStackBlastRadiusProject> = {
  projectId: true,
  name: true,
  domainId: false,
  instanceCount: true,
  volumeCount: true,
  routerCount: true,
  floatingIpCount: true,
  stackCount: true,
  containerClusterCount: true,
  shareCount: true,
  loadBalancerCount: true,
  databaseInstanceCount: true,
  dnsZoneCount: true,
  objectContainerCount: true,
};

const OWNER: Names<OpenStackBlastRadiusOwner> = {
  kind: true,
  externalId: true,
  name: true,
  status: true,
};

const ACROSS_PRODUCTS: Names<OpenStackReachAcrossProducts> = {
  instanceCount: false,
  instances: false,
  hostCount: true,
  hosts: true,
  kubernetesNodeCount: true,
  kubernetesNodes: true,
  kubernetesClusters: true,
  serviceCount: true,
  services: true,
};

const LINKED_INSTANCE: Names<OpenStackLinkedInstance> = {
  id: true,
  name: true,
};

const LINKED_HOST: Names<OpenStackLinkedHost> = {
  id: true,
  name: true,
  isHypervisor: true,
};

const LINKED_NODE: Names<OpenStackLinkedKubernetesNode> = {
  clusterId: true,
  clusterName: true,
  nodeName: true,
  instanceId: true,
};

const LINKED_CLUSTER: Names<
  OpenStackReachAcrossProducts["kubernetesClusters"][number]
> = {
  id: true,
  name: true,
  nodeCount: true,
};

const PLACEMENT: Names<OpenStackPlacement> = {
  openStackCloudId: true,
  cloudName: true,
  kind: true,
  externalId: true,
  name: true,
  regionName: true,
  availabilityZone: true,
  hypervisorName: true,
  hypervisorExternalId: true,
  openStackProjectId: true,
  openStackProjectName: true,
  status: true,
};

const SERVICE_PLACEMENT: Names<OpenStackServicePlacement> = {
  hostName: true,
  hostId: true,
  kubernetesClusterId: true,
  placement: true,
};

const CLUSTER_LINK: Names<OpenStackContainerClusterLink> = {
  openStackCloudId: true,
  cloudName: true,
  regionName: true,
  externalId: true,
  name: true,
  status: true,
  kubernetesClusterId: true,
  kubernetesClusterName: true,
  nodeCount: true,
};

const POOL_ON_CEPH: Names<OpenStackStoragePoolCephRead> = {
  link: true,
  clusters: true,
  health: true,
  capacityUsedPercent: true,
};

const CEPH_LINK: Names<OpenStackStoragePoolCephLink> = {
  state: true,
  clusterId: true,
  clusterName: true,
  cephPoolName: true,
};

// A row as the lists read it. When it was last measured is only on a part's own page.
const ROW: Record<string, boolean> = Object.fromEntries(
  Object.keys(OPENSTACK_ROW_SELECT)
    .filter((name: string): boolean => {
      return name !== "metricsUpdatedAt";
    })
    .map((name: string): [string, boolean] => {
      return [name, true];
    }),
);

// What each page reads, by where it is in the answer: "" is all of it, and a list is each of it.
const PAGES: Record<string, Record<string, Record<string, boolean>>> = {
  "inventory-summary": { "": INVENTORY_SUMMARY },
  "region-summaries": { regions: REGION },
  "top-consumers": {
    "": TOP_CONSUMERS,
    projectsByInstances: TOP_CONSUMER,
    projectsByVolumeBytes: TOP_CONSUMER,
  },
  "bare-metal-classes": { classes: BARE_METAL_CLASS },
  "bare-metal-failed-nodes": {
    "": { rows: true, isTruncated: true },
    rows: ROW,
  },
  counts: { rows: COUNT },
  "needs-attention": { "": ATTENTION, rows: ROW },
  services: { "": { workers: true, leftOut: true }, workers: ROW },
  "project-summaries": {
    "": { summaries: true, attention: true },
    summaries: PROJECT,
    attention: ATTENTION,
    "attention.rows": ROW,
  },
  "project-overview": {
    "": { summary: true, attention: true, hostsDown: true, labels: true },
    summary: PROJECT,
    attention: ATTENTION,
    "attention.rows": ROW,
    hostsDown: HOST_DOWN,
    labels: LABEL,
  },
  "domain-summaries": { summaries: DOMAIN },
  "domain-projects": { "": { projectIds: true, isPartial: true } },
  topology: { "": TOPOLOGY, rows: ROW, instancesByHost: INSTANCES_BY_HOST },
  "blast-radius": {
    "": BLAST_RADIUS,
    projects: BLAST_RADIUS_PROJECT,
    magnumClusters: OWNER,
    amphorae: OWNER,
    loadBalancers: OWNER,
    acrossProducts: ACROSS_PRODUCTS,
    "acrossProducts.instances": LINKED_INSTANCE,
    "acrossProducts.hosts": LINKED_HOST,
    "acrossProducts.kubernetesNodes": LINKED_NODE,
    "acrossProducts.kubernetesClusters": LINKED_CLUSTER,
  },
  "host-of-machine": {
    "": { host: true },
    host: { _id: true, name: true, hostIdentifier: true },
  },
  "placement-of-host": { "": { placement: true }, placement: PLACEMENT },
  "placement-of-kubernetes-node": {
    "": { placement: true },
    placement: PLACEMENT,
  },
  "placement-of-service": {
    "": { placements: true },
    placements: SERVICE_PLACEMENT,
    "placements.placement": PLACEMENT,
  },
  "kubernetes-cluster-of-magnum-cluster": {
    "": { link: true },
    link: CLUSTER_LINK,
  },
  "magnum-cluster-of-kubernetes-cluster": {
    "": { link: true },
    link: CLUSTER_LINK,
  },
  "storage-pool-ceph": {
    "": POOL_ON_CEPH,
    link: CEPH_LINK,
    clusters: { id: true, name: true },
  },
};

function at(answer: JSONObject, place: string): Array<JSONObject> {
  let found: Array<JSONObject> = [answer];
  for (const name of place ? place.split(".") : []) {
    found = found.flatMap((one: JSONObject): Array<JSONObject> => {
      const next: unknown = one[name];
      if (Array.isArray(next)) {
        return next as Array<JSONObject>;
      }
      return next ? [next as JSONObject] : [];
    });
  }
  return found;
}

describe("RustOpenStackPagesGuard", () => {
  test.each(Object.keys(PAGES))(
    "%s is answered with the names its page reads",
    (route: string) => {
      const answers: Array<JSONObject> = ANSWERED.filter(
        (page: Page): boolean => {
          return page.route === route;
        },
      ).map((page: Page): JSONObject => {
        return page.answer;
      });

      for (const [place, names] of Object.entries(PAGES[route]!)) {
        const read: Array<JSONObject> = answers.flatMap(
          (answer: JSONObject): Array<JSONObject> => {
            return at(answer, place);
          },
        );

        // One without any would hold nothing to anything.
        expect([place, read.length > 0]).toEqual([place, true]);

        for (const one of read) {
          const answered: Array<string> = Object.keys(one);
          expect(
            answered.filter((name: string): boolean => {
              return names[name] === undefined;
            }),
          ).toEqual([]);
          expect(answered).toEqual(
            expect.arrayContaining(
              Object.keys(names).filter((name: string): boolean => {
                return names[name] === true;
              }),
            ),
          );
        }
      }
    },
  );

  test("the hosts and workers of a very large cloud are counted by names the pages read", () => {
    /*
     * A thousand rows to show it would hide the rest of the fixture: the Rust
     * test makes them and holds the answer to these very names.
     */
    const test: string = fs.readFileSync(
      path.join(RUST_TESTS, "integration/openstack_pages_pg.rs"),
      "utf8",
    );
    const workersLeftOut: RegExp = /json!\(\[(\{ "kind": "Service"[^}]*\})\]\)/;
    const leftOut: string = workersLeftOut.exec(test)![1]!;
    const namedKey: RegExp = /"(\w+)":/g;

    expect(
      Array.from(leftOut.matchAll(namedKey), (name: Array<string>): string => {
        return name[1]!;
      }),
    ).toEqual(Object.keys(LEFT_OUT));
  });

  /*
   * The server's rule for a kind draws a line in the database, and the page's
   * rule has the last word. A line drawn too narrow there would hide a failure.
   */
  describe("the parts that may need someone", () => {
    const keyOf: (part: JSONObject | OpenStackResource) => string = (
      part: JSONObject | OpenStackResource,
    ): string => {
      return `${(part as JSONObject)["kind"]}/${(part as JSONObject)["externalId"]}`;
    };
    const partsWith: (attention: string) => Array<JSONObject> = (
      attention: string,
    ): Array<JSONObject> => {
      return FIXTURE.inventory.filter((part: JSONObject): boolean => {
        return part["attention"] === attention;
      });
    };
    const minutesAgo: (minutes: unknown) => string | null = (
      minutes: unknown,
    ): string | null => {
      return typeof minutes === "number"
        ? new Date(NOW.getTime() - minutes * 60 * 1000).toISOString()
        : null;
    };
    const saidOf: (rows: Array<OpenStackResource>) => Array<string> = (
      rows: Array<OpenStackResource>,
    ): Array<string> => {
      const judged: Set<string> = new Set(
        FIXTURE.inventory
          .filter((part: JSONObject): boolean => {
            return part["attention"] !== undefined;
          })
          .map(keyOf),
      );
      return getOpenStackAttentionItems({
        rows,
        now: NOW,
        // What Nova says of the instance on a node: the server asks it, and the page of a node.
        instanceStatusOnNodeFor: (
          row: OpenStackResource,
        ): string | undefined => {
          const instance: JSONObject | undefined = FIXTURE.inventory.find(
            (part: JSONObject): boolean => {
              return (
                part["kind"] === OpenStackResourceKind.Instance &&
                part["hypervisorName"] === row.externalId
              );
            },
          );
          return instance?.["status"] as string | undefined;
        },
      })
        .map((item: { key: string }): string => {
          return item.key;
        })
        .filter((key: string): boolean => {
          return judged.has(key);
        })
        .sort();
    };

    test("each that the server answers is one the page has something to say of", () => {
      const answer: JSONObject = FIXTURE.pages.find((page: Page): boolean => {
        return page.route === "needs-attention" && !page.body["regionName"];
      })!.answer;

      expect(
        saidOf(
          (answer["rows"] as Array<JSONObject>).map(toOpenStackAttentionRow),
        ),
      ).toEqual(partsWith("yes").map(keyOf).sort());
    });

    test("none that the server leaves out is one the page would have said something of", () => {
      expect(
        saidOf(
          partsWith("no").map((part: JSONObject): OpenStackResource => {
            return toOpenStackAttentionRow({
              ...part,
              stateChangedAt: minutesAgo(part["changed"]),
              lastSeenAt: minutesAgo(part["seen"] ?? 1),
            });
          }),
        ),
      ).toEqual([]);
    });
  });
});
