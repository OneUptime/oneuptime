import {
  GCP_FORWARDING_RULE_TYPE,
  GCP_REGION_BACKEND_SERVICE_TYPE,
  GCP_SUBNETWORK_TYPE,
  GCP_URL_MAP_TYPE,
  GcpAsset,
  GcpInventoryContext,
  addGcpInventoryEdges,
  buildGcpInventoryContext,
  buildGcpInventoryItem,
} from "../../../../Server/Utils/CloudConnection/Gcp/GcpInventory";
import { CloudInventoryItem } from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import SecurityOwnLoadBalancers, {
  SecurityOwnLoadBalancer,
  SecurityOwnLoadBalancersRead,
} from "../../../../Server/Utils/SecurityEvent/SecurityOwnLoadBalancers";
import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import {
  ClientAddressTrust,
  isTrustedProxy,
  isVouchedProxy,
  readClaimedClientAddress,
  readClientAddressTrust,
  readUnvouchedForwarding,
} from "../../../../Utils/SecurityEvent/ClientAddressTrust";
import { OwnLoadBalancerKind } from "../../../../Utils/SecurityEvent/OwnLoadBalancers";
import {
  PassOnLoadBalancerKind,
  PassOnReason,
} from "../../../../Utils/SecurityEvent/PassOnLoadBalancers";
import {
  CLIENT,
  SCANNED_PROJECT_ID,
  VICTIM,
  scanThroughProxies,
  setUpScan,
  tearDownScan,
  useScannedProject,
  useStoredInventory,
} from "./ScanThroughProxies";
import { storeInventory } from "./StoredCloudInventory";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * #11497: AN IPv6 CONNECTION FROM A DUAL-STACK GOOGLE CLOUD PROXY-ONLY
 * SUBNET.
 *
 * Every Envoy-based load balancer of a region and VPC network reaches its
 * backends from the region's proxy-only subnet. A dual-stack one has an
 * IPv6 range too, from the network's internal (ULA) range, and a load
 * balancer sends to an IPv6 backend from it. The inventory kept only a
 * subnet's ipCidrRange, so an IPv6 connection from it was neither trusted
 * as its Application Load Balancers' nor withheld as a proxy Network Load
 * Balancer's: with Private Addresses off, every attack through one was
 * blamed on the proxy; with it on, its client was trusted for the proxy's
 * scope alone - never acted on automatically - or, behind a proxy Network
 * Load Balancer, a client chose who an attack was blamed on.
 *
 * These read Cloud Asset Inventory's assets as it answers them - the
 * Compute API's resources in `resource.data`, a dual-stack subnet with its
 * internalIpv6Prefix and ipv6CidrRange as Google writes them - through the
 * Google Cloud inventory, store them as the sync does, and read a request
 * from the subnet's IPv6 range through the scans' own trusted proxies and
 * trace scan. The database is stubbed, to answer the reader's queries.
 */

const PROJECT: string = "shop-prod";
const COMPUTE: string = `https://www.googleapis.com/compute/v1/projects/${PROJECT}`;
const FULL: string = `//compute.googleapis.com/projects/${PROJECT}`;
const REGION: string = "us-central1";
const WHERE: string = "Google Cloud shop";

// The subnet's ranges, as Google writes them and as they are kept.
const PROXY_ONLY_IPV4: string = "10.129.0.0/23";
const PROXY_ONLY_IPV6_AS_WRITTEN: string = "fd20:6b5:b5dc:0:0:0:0:0/64";
const PROXY_ONLY_IPV6: string = "fd20:6b5:b5dc::/64";

// An Envoy proxy's addresses in it: what the app sees a connection come from.
const PROXY_V4_PEER: string = "10.129.0.12";
const PROXY_V6_PEER: string = "fd20:6b5:b5dc::1a";

// The internal Application Load Balancer's own address, which it appends after the client's.
const ORDERS_ADDRESS: string = "10.128.0.9";

// A client of the load balancer over IPv6.
const CLIENT_V6: string = "2001:db8:7::7";

function asset(
  assetType: string,
  path: string,
  data: Record<string, unknown>,
): GcpAsset {
  return {
    name: `${FULL}/${path}`,
    assetType,
    location: REGION,
    data: { name: path.split("/").pop(), ...data } as never,
  };
}

/*
 * The region's proxy-only subnet, as `gcloud compute networks subnets
 * create proxy-only --purpose=REGIONAL_MANAGED_PROXY --role=ACTIVE
 * --stack-type=IPV4_IPV6 --ipv6-access-type=INTERNAL` makes it.
 */
const dualStackProxyOnlySubnet: GcpAsset = asset(
  GCP_SUBNETWORK_TYPE,
  `regions/${REGION}/subnetworks/proxy-only`,
  {
    network: `${COMPUTE}/global/networks/default`,
    region: `${COMPUTE}/regions/${REGION}`,
    ipCidrRange: PROXY_ONLY_IPV4,
    gatewayAddress: "10.129.0.1",
    purpose: "REGIONAL_MANAGED_PROXY",
    role: "ACTIVE",
    stackType: "IPV4_IPV6",
    ipv6AccessType: "INTERNAL",
    internalIpv6Prefix: PROXY_ONLY_IPV6_AS_WRITTEN,
    ipv6CidrRange: PROXY_ONLY_IPV6_AS_WRITTEN,
    privateIpGoogleAccess: false,
    fingerprint: "PZg5xI0VZwI=",
  },
);

// A regional internal Application Load Balancer: its backend service, URL map, target HTTPS proxy and forwarding rule.
const APPLICATION_LOAD_BALANCER: Array<GcpAsset> = [
  asset(
    GCP_REGION_BACKEND_SERVICE_TYPE,
    `regions/${REGION}/backendServices/orders`,
    {
      region: `${COMPUTE}/regions/${REGION}`,
      loadBalancingScheme: "INTERNAL_MANAGED",
      protocol: "HTTP",
      network: `${COMPUTE}/global/networks/default`,
      ipAddressSelectionPolicy: "PREFER_IPV6",
      backends: [
        {
          group: `${COMPUTE}/zones/${REGION}-a/networkEndpointGroups/orders-v6-neg`,
        },
      ],
    },
  ),
  asset(GCP_URL_MAP_TYPE, `regions/${REGION}/urlMaps/orders`, {
    region: `${COMPUTE}/regions/${REGION}`,
    defaultService: `${COMPUTE}/regions/${REGION}/backendServices/orders`,
  }),
  asset(
    "compute.googleapis.com/TargetHttpsProxy",
    `regions/${REGION}/targetHttpsProxies/orders-https`,
    {
      region: `${COMPUTE}/regions/${REGION}`,
      urlMap: `${COMPUTE}/regions/${REGION}/urlMaps/orders`,
    },
  ),
  asset(GCP_FORWARDING_RULE_TYPE, `regions/${REGION}/forwardingRules/orders`, {
    region: `${COMPUTE}/regions/${REGION}`,
    IPAddress: ORDERS_ADDRESS,
    IPProtocol: "TCP",
    portRange: "443-443",
    loadBalancingScheme: "INTERNAL_MANAGED",
    target: `${COMPUTE}/regions/${REGION}/targetHttpsProxies/orders-https`,
    network: `${COMPUTE}/global/networks/default`,
    subnetwork: `${COMPUTE}/regions/${REGION}/subnetworks/default`,
    networkTier: "PREMIUM",
  }),
];

// A regional external proxy Network Load Balancer in the same region and network.
const PROXY_NETWORK_LOAD_BALANCER: Array<GcpAsset> = [
  asset(
    GCP_REGION_BACKEND_SERVICE_TYPE,
    `regions/${REGION}/backendServices/db`,
    {
      region: `${COMPUTE}/regions/${REGION}`,
      loadBalancingScheme: "EXTERNAL_MANAGED",
      protocol: "TCP",
      network: `${COMPUTE}/global/networks/default`,
      backends: [
        { group: `${COMPUTE}/zones/${REGION}-b/networkEndpointGroups/db-neg` },
      ],
    },
  ),
  asset(
    "compute.googleapis.com/TargetTcpProxy",
    `regions/${REGION}/targetTcpProxies/db-tcp`,
    {
      region: `${COMPUTE}/regions/${REGION}`,
      service: `${COMPUTE}/regions/${REGION}/backendServices/db`,
      proxyHeader: "NONE",
    },
  ),
  asset(GCP_FORWARDING_RULE_TYPE, `regions/${REGION}/forwardingRules/db-tcp`, {
    region: `${COMPUTE}/regions/${REGION}`,
    IPAddress: "34.41.10.20",
    IPProtocol: "TCP",
    portRange: "5432-5432",
    loadBalancingScheme: "EXTERNAL_MANAGED",
    target: `${COMPUTE}/regions/${REGION}/targetTcpProxies/db-tcp`,
    network: `${COMPUTE}/global/networks/default`,
    networkTier: "STANDARD",
  }),
];

// A project's assets as the connector reads them, edges and all, stored as the sync stores them.
function storedProject(assets: Array<GcpAsset>): Array<CloudResource> {
  const context: GcpInventoryContext = buildGcpInventoryContext({
    projectId: PROJECT,
    assets,
  });
  const items: Array<CloudInventoryItem> = [];
  const byItem: Map<CloudInventoryItem, GcpAsset> = new Map();

  for (const entry of assets) {
    const item: CloudInventoryItem | null = buildGcpInventoryItem(
      entry,
      context,
    );

    if (item) {
      items.push(item);
      byItem.set(item, entry);
    }
  }

  addGcpInventoryEdges({ items, assets: byItem, listed: assets });

  return storeInventory(items, WHERE);
}

async function readAll(): Promise<SecurityOwnLoadBalancersRead> {
  return await SecurityOwnLoadBalancers.read({
    projectId: SCANNED_PROJECT_ID,
    props: { isRoot: true },
  });
}

beforeEach(() => {
  setUpScan();
});

afterEach(() => {
  tearDownScan();
});

describe("the inventory keeps a dual-stack proxy-only subnet's IPv6 range", () => {
  test("as Google writes it, beside its IPv4 range", () => {
    const subnet: CloudResource | undefined = storedProject([
      dualStackProxyOnlySubnet,
    ]).find((row: CloudResource): boolean => {
      return row.cloudResourceType === GCP_SUBNETWORK_TYPE;
    });

    expect(subnet?.cloudProperties).toEqual(
      expect.objectContaining({
        ipCidrRange: PROXY_ONLY_IPV4,
        internalIpv6Prefix: PROXY_ONLY_IPV6_AS_WRITTEN,
        ipv6CidrRange: PROXY_ONLY_IPV6_AS_WRITTEN,
        purpose: "REGIONAL_MANAGED_PROXY",
        stackType: "IPV4_IPV6",
      }),
    );
  });

  test("so the subnet only an Application Load Balancer uses is its own, by both ranges", async () => {
    useStoredInventory(
      storedProject([dualStackProxyOnlySubnet, ...APPLICATION_LOAD_BALANCER]),
    );

    const read: SecurityOwnLoadBalancersRead = await readAll();

    expect(
      read.loadBalancers.filter(
        (loadBalancer: SecurityOwnLoadBalancer): boolean => {
          return (
            loadBalancer.kind === OwnLoadBalancerKind.GoogleCloudProxyOnlySubnet
          );
        },
      ),
    ).toEqual([
      expect.objectContaining({
        name: "proxy-only",
        where: WHERE,
        addresses: [PROXY_ONLY_IPV4, PROXY_ONLY_IPV6],
      }),
    ]);
    expect(read.passOnLoadBalancers).toEqual([]);
  });
});

describe("an IPv6 connection from a proxy-only subnet only Application Load Balancers use", () => {
  beforeEach(() => {
    useStoredInventory(
      storedProject([dualStackProxyOnlySubnet, ...APPLICATION_LOAD_BALANCER]),
    );
  });

  test("names the client it forwarded, with Private Addresses off", async () => {
    const { event, proxies } = await scanThroughProxies(
      PROXY_V6_PEER,
      `${VICTIM}, ${CLIENT_V6}, ${ORDERS_ADDRESS}`,
    );

    expect(isTrustedProxy(PROXY_V6_PEER, proxies)).toBe(true);
    expect(event.principalIp).toBe(CLIENT_V6);
    expect(readClientAddressTrust(event)).toBe(ClientAddressTrust.TrustedProxy);
    // What the client wrote stays a claim.
    expect(readClaimedClientAddress(event)?.address).toBe(VICTIM);
  });

  test("and vouches for it, so an automatic response may act on the client - as it does over IPv4", async () => {
    useScannedProject({ securityTrustPrivateAddresses: true });

    for (const peer of [PROXY_V6_PEER, PROXY_V4_PEER]) {
      const { event, proxies } = await scanThroughProxies(
        peer,
        `${VICTIM}, ${CLIENT}, ${ORDERS_ADDRESS}`,
      );

      expect(isVouchedProxy(peer, proxies)).toBe(true);
      expect(event.principalIp).toBe(CLIENT);
      expect(readUnvouchedForwarding(event, proxies)).toBeNull();
    }
  });

  test("an address outside the subnet's ranges is not the load balancer's", async () => {
    const { event, proxies } = await scanThroughProxies(
      "fd20:6b5:b5dd::1a",
      `${VICTIM}, ${CLIENT_V6}`,
    );

    expect(isTrustedProxy("fd20:6b5:b5dd::1a", proxies)).toBe(false);
    expect(event.principalIp).toBe("fd20:6b5:b5dd::1a");
    expect(readClaimedClientAddress(event)?.address).toBe(VICTIM);
  });
});

describe("an IPv6 connection from a proxy-only subnet a proxy Network Load Balancer uses too", () => {
  beforeEach(() => {
    useStoredInventory(
      storedProject([
        dualStackProxyOnlySubnet,
        ...APPLICATION_LOAD_BALANCER,
        ...PROXY_NETWORK_LOAD_BALANCER,
      ]),
    );
  });

  test("is never trusted, by either range, and says why", async () => {
    const read: SecurityOwnLoadBalancersRead = await readAll();

    expect(read.passOnLoadBalancers).toEqual([
      {
        kind: PassOnLoadBalancerKind.GoogleCloudProxyNetworkLoadBalancer,
        name: "db-tcp",
        where: WHERE,
        reasons: [PassOnReason.ProxyOnlySubnet],
        targetGroups: [],
        ranges: [PROXY_ONLY_IPV4, PROXY_ONLY_IPV6],
        areRangesIncomplete: false,
      },
    ]);
    expect(
      read.loadBalancers.map((loadBalancer: SecurityOwnLoadBalancer) => {
        return loadBalancer.kind;
      }),
    ).not.toContain(OwnLoadBalancerKind.GoogleCloudProxyOnlySubnet);
  });

  test("so the client never chooses who is blamed, private addresses trusted and the range listed alike", async () => {
    useScannedProject({
      securityTrustPrivateAddresses: true,
      securityTrustedProxies: "fd20:6b5:b5dc::/48",
    });

    const { event, proxies } = await scanThroughProxies(PROXY_V6_PEER, VICTIM);

    expect(isTrustedProxy(PROXY_V6_PEER, proxies)).toBe(false);
    expect(event.principalIp).toBe(PROXY_V6_PEER);
    expect(readClientAddressTrust(event)).toBe(ClientAddressTrust.Peer);
    expect(readClaimedClientAddress(event)?.address).toBe(VICTIM);
    expect(event.observables).not.toContain(VICTIM);
    // The rest of the listed range is still the project's proxies.
    expect(isTrustedProxy("fd20:6b5:b5dc:9::1", proxies)).toBe(true);
  });
});
