import AzureCloudConnector from "../../../../Server/Utils/CloudConnection/Azure/AzureCloudConnector";
import { buildAzureInventoryQuery } from "../../../../Server/Utils/CloudConnection/Azure/AzureInventory";
import {
  CloudConnectionSettings,
  CloudInventoryResult,
  CloudReadBudget,
} from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import { DataSourceHttpRequest } from "../../../../Server/Utils/DataSource/HttpFetch";
import SecurityOwnLoadBalancers, {
  SecurityOwnLoadBalancer,
  SecurityOwnLoadBalancersRead,
} from "../../../../Server/Utils/SecurityEvent/SecurityOwnLoadBalancers";
import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import { CloudConnectionAuthMethod } from "../../../../Types/CloudConnection/CloudConnectionCatalog";
import { JSONObject } from "../../../../Types/JSON";
import {
  AZURE_APPLICATION_GATEWAY_TYPE,
  AZURE_GATEWAY_LAYER4_LISTENERS_PROPERTY,
} from "../../../../Utils/SecurityEvent/AzureApplicationGateways";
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
  FakeProviderApi,
  FakeResponse,
  bodyOf,
  createFakeProviderApi,
  json,
} from "../LlmObservability/FakeProviderApi";
import { strictResourceGraph } from "../CloudConnection/StrictResourceGraph";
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
 * #11494: AN AZURE APPLICATION GATEWAY'S OWN SUBNET, AS THE SCANS TRUST IT.
 *
 * An Application Gateway reaches a backend in its virtual network from its
 * instances' private addresses, in its subnet, which Azure lists nowhere
 * one by one; Your Load Balancers trusted a gateway by its public address
 * alone. A project with Private Addresses off blamed every attack through
 * one on the gateway, and one with it on trusted them for being private
 * alone, so an automatic response never acted on the client they named.
 * Nothing but application gateways can be in a gateway's subnet, so the
 * subnet is trusted as theirs while every gateway in it forwards HTTP.
 *
 * A gateway with a TCP or TLS listener is a layer 4 proxy for it, which
 * passes on what a client wrote: its subnet and its public address are
 * never trusted - its public address, trusted before as its own, no
 * longer is.
 *
 * These read a subscription through a Resource Graph that reads each query
 * as Azure would (StrictResourceGraph) and answers with rows as the
 * inventory's queries project them, store what the inventory listed as the
 * sync does, and read a request through the scans' own trusted proxies and
 * trace scan. An Application Gateway appends the client as address:port.
 */

const SUB: string = "aaaaaaaa-0000-4000-8000-000000000001";
const RG: string = `/subscriptions/${SUB}/resourceGroups/rg-prod`;
const VNET: string = `${RG}/providers/Microsoft.Network/virtualNetworks/vnet-prod`;
const TENANT: string = "b3c1b5fc-828c-45fa-a1e1-10d74f6d6e9c";
const WHERE: string = "Production Azure";

// The subnets: each gateway's own, and the apps' behind them.
const WEB_GATEWAY_SUBNET: string = `${VNET}/subnets/agw-web`;
const TCP_GATEWAY_SUBNET: string = `${VNET}/subnets/agw-tcp`;
const APPS_SUBNET: string = `${VNET}/subnets/apps`;

const WEB_GATEWAY: string = `${RG}/providers/Microsoft.Network/applicationGateways/agw-web`;
const TCP_GATEWAY: string = `${RG}/providers/Microsoft.Network/applicationGateways/agw-tcp`;
const WEB_PUBLIC_IP: string = `${RG}/providers/Microsoft.Network/publicIPAddresses/agw-web-pip`;
const TCP_PUBLIC_IP: string = `${RG}/providers/Microsoft.Network/publicIPAddresses/agw-tcp-pip`;

// An instance of each gateway: where a backend sees its connections come from.
const WEB_INSTANCE: string = "10.1.2.5";
const TCP_INSTANCE: string = "10.1.3.4";
// A backend in the apps subnet.
const APP_SERVER: string = "10.1.4.10";

// What an Application Gateway appends to X-Forwarded-For: the client, with the port it connected from.
const FORWARDED_BY_GATEWAY: string = `${VICTIM}, ${CLIENT}:58923`;

function row(fields: JSONObject): JSONObject {
  return {
    subscriptionId: SUB,
    location: "westeurope",
    resourceGroup: "rg-prod",
    tags: {},
    ...fields,
  };
}

function subnetRow(id: string, addressPrefix: string): JSONObject {
  const parts: Array<string> = id.split("/");

  return row({
    id,
    name: `${parts[parts.length - 3]}/${parts[parts.length - 1]}`,
    type: "microsoft.network/virtualnetworks/subnets",
    provisioningState: "Succeeded",
    addressPrefix,
    delegations: [],
    networkSubnetCount: 3,
  });
}

// A gateway as the inventory's query projects it: its subnet, its frontends, its pools and its TCP and TLS listeners.
function gatewayRow(data: {
  id: string;
  subnet: string;
  publicIp?: string | undefined;
  privateFrontendIp?: string | undefined;
  layer4ListenerCount: number;
}): JSONObject {
  const name: string = data.id.split("/").pop()!;

  return row({
    id: data.id,
    name,
    type: "microsoft.network/applicationgateways",
    skuName: "WAF_v2",
    skuTier: "WAF_v2",
    provisioningState: "Succeeded",
    gatewayIPConfigurations: [
      {
        id: `${data.id}/gatewayIPConfigurations/appGatewayIpConfig`,
        name: "appGatewayIpConfig",
        properties: {
          provisioningState: "Succeeded",
          subnet: { id: data.subnet },
        },
      },
    ],
    frontendIPConfigurations: [
      ...(data.publicIp
        ? [
            {
              id: `${data.id}/frontendIPConfigurations/appGwPublicFrontendIpIPv4`,
              name: "appGwPublicFrontendIpIPv4",
              properties: {
                privateIPAllocationMethod: "Dynamic",
                publicIPAddress: { id: data.publicIp },
              },
            },
          ]
        : []),
      ...(data.privateFrontendIp
        ? [
            {
              id: `${data.id}/frontendIPConfigurations/appGwPrivateFrontendIpIPv4`,
              name: "appGwPrivateFrontendIpIPv4",
              properties: {
                privateIPAddress: data.privateFrontendIp,
                privateIPAllocationMethod: "Static",
                subnet: { id: data.subnet },
              },
            },
          ]
        : []),
    ],
    gatewayBackendPools: [
      {
        id: `${data.id}/backendAddressPools/apps`,
        name: "apps",
        properties: { backendAddresses: [{ ipAddress: APP_SERVER }] },
      },
    ],
    layer4ListenerCount: data.layer4ListenerCount,
  });
}

function publicIpRow(id: string, gateway: string, address: string): JSONObject {
  return row({
    id,
    name: id.split("/").pop(),
    type: "microsoft.network/publicipaddresses",
    skuName: "Standard",
    provisioningState: "Succeeded",
    ipAddress: address,
    ipConfigurationId: `${gateway}/frontendIPConfigurations/appGwPublicFrontendIpIPv4`,
  });
}

const connector: AzureCloudConnector = new AzureCloudConnector();

function settings(): CloudConnectionSettings {
  return {
    provider: CloudProvider.Azure,
    projectId: SCANNED_PROJECT_ID.toString(),
    config: {
      authMethod: CloudConnectionAuthMethod.AzureClientSecret,
      tenantId: TENANT,
      clientId: "00001111-aaaa-2222-bbbb-3333cccc4444",
      cloud: "public",
    },
    secrets: { clientSecret: "client-secret~value" },
  };
}

interface FakeGraph extends FakeProviderApi {
  queries: Array<string>;
}

// Resource Graph, reading each query as Azure would: the main query's rows, and the subnet query's.
function createFakeGraph(data: {
  main: Array<JSONObject>;
  subnets: Array<JSONObject>;
}): FakeGraph {
  const queries: Array<string> = [];

  return {
    ...createFakeProviderApi([
      {
        host: "login.microsoftonline.com",
        path: `/${TENANT}/oauth2/v2.0/token`,
        method: "POST",
        respond: (): FakeResponse => {
          return json({ access_token: "azure-access-token", expires_in: 3599 });
        },
      },
      {
        host: "management.azure.com",
        path: "/subscriptions",
        respond: (): FakeResponse => {
          return json({
            value: [
              {
                subscriptionId: SUB,
                displayName: "Production",
                state: "Enabled",
              },
            ],
          });
        },
      },
      {
        host: "management.azure.com",
        path: "/providers/Microsoft.ResourceGraph/resources",
        method: "POST",
        respond: (
          request: DataSourceHttpRequest,
        ): FakeResponse | Promise<FakeResponse> => {
          const query: string = String(bodyOf(request)["query"]);
          queries.push(query);

          return strictResourceGraph((): FakeResponse => {
            return json({
              data: query.includes("mv-expand") ? data.subnets : data.main,
            });
          })(request, new URL(request.url));
        },
      },
    ]),
    queries,
  };
}

// The subscription, read through the fake as the connector reads it, and stored as the sync stores it.
async function storedSubscription(data: {
  main: Array<JSONObject>;
  subnets: Array<JSONObject>;
}): Promise<{ fake: FakeGraph; rows: Array<CloudResource> }> {
  const fake: FakeGraph = createFakeGraph(data);
  const result: CloudInventoryResult = await connector.readInventory(
    settings(),
    {
      transport: fake.transport,
      now: () => {
        return new Date("2026-11-29T09:00:00Z");
      },
      sleep: async () => {},
      state: {},
      connectionId: "33333333-3333-4333-8333-333333333333",
      budget: new CloudReadBudget({ maxRequests: 100, maxDurationMs: 60000 }),
    },
  );

  return { fake, rows: storeInventory(result.items, WHERE) };
}

const SUBNETS: Array<JSONObject> = [
  subnetRow(WEB_GATEWAY_SUBNET, "10.1.2.0/24"),
  subnetRow(TCP_GATEWAY_SUBNET, "10.1.3.0/24"),
  subnetRow(APPS_SUBNET, "10.1.4.0/24"),
];

// A gateway that forwards HTTP alone, with a public and a private frontend.
const WEB: Array<JSONObject> = [
  gatewayRow({
    id: WEB_GATEWAY,
    subnet: WEB_GATEWAY_SUBNET,
    publicIp: WEB_PUBLIC_IP,
    privateFrontendIp: "10.1.2.254",
    layer4ListenerCount: 0,
  }),
  publicIpRow(WEB_PUBLIC_IP, WEB_GATEWAY, "20.50.1.7"),
];

// A gateway with a TCP listener: a layer 4 proxy for it.
const TCP: Array<JSONObject> = [
  gatewayRow({
    id: TCP_GATEWAY,
    subnet: TCP_GATEWAY_SUBNET,
    publicIp: TCP_PUBLIC_IP,
    layer4ListenerCount: 1,
  }),
  publicIpRow(TCP_PUBLIC_IP, TCP_GATEWAY, "20.50.2.9"),
];

async function readAll(): Promise<SecurityOwnLoadBalancersRead> {
  return await SecurityOwnLoadBalancers.read({
    projectId: SCANNED_PROJECT_ID,
    props: { isRoot: true },
  });
}

function kinds(read: SecurityOwnLoadBalancersRead): Array<[string, string]> {
  return read.loadBalancers.map(
    (loadBalancer: SecurityOwnLoadBalancer): [string, string] => {
      return [loadBalancer.kind, loadBalancer.name];
    },
  );
}

beforeEach(() => {
  setUpScan();
});

afterEach(() => {
  tearDownScan();
});

describe("the inventory reads each gateway's TCP and TLS listeners", () => {
  test("by a query Resource Graph takes, counting them on the gateway's record", async () => {
    const { fake, rows } = await storedSubscription({
      main: [...WEB, ...TCP],
      subnets: SUBNETS,
    });

    expect(fake.queries[0]).toBe(buildAzureInventoryQuery().toString());
    expect(fake.queries[0]).toContain("layer4ListenerCount");

    const gateways: Array<[string, unknown]> = rows
      .filter((stored: CloudResource): boolean => {
        return stored.cloudResourceType === AZURE_APPLICATION_GATEWAY_TYPE;
      })
      .map((stored: CloudResource): [string, unknown] => {
        return [
          stored.name || "",
          (stored.cloudProperties || {})[
            AZURE_GATEWAY_LAYER4_LISTENERS_PROPERTY
          ],
        ];
      });

    expect(gateways).toEqual([
      ["agw-web", 0],
      ["agw-tcp", 1],
    ]);
  });
});

describe("behind an Application Gateway that forwards HTTP alone (#11494)", () => {
  beforeEach(async () => {
    useStoredInventory(
      (await storedSubscription({ main: WEB, subnets: SUBNETS })).rows,
    );
  });

  test("its subnet is listed as its own under Your Load Balancers, named by the gateway, beside its public address", async () => {
    const read: SecurityOwnLoadBalancersRead = await readAll();

    expect(read.loadBalancers).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          kind: OwnLoadBalancerKind.AzureApplicationGatewaySubnet,
          name: "agw-web",
          where: WHERE,
          addresses: ["10.1.2.0/24"],
        }),
        expect.objectContaining({
          kind: OwnLoadBalancerKind.AzureApplicationGateway,
          name: "agw-web",
          addresses: ["20.50.1.7"],
        }),
      ]),
    );
    expect(read.passOnLoadBalancers).toEqual([]);
  });

  test("the client it forwarded is named, with Private Addresses off", async () => {
    const { event, proxies } = await scanThroughProxies(
      WEB_INSTANCE,
      FORWARDED_BY_GATEWAY,
    );

    expect(isTrustedProxy(WEB_INSTANCE, proxies)).toBe(true);
    expect(event.principalIp).toBe(CLIENT);
    expect(readClientAddressTrust(event)).toBe(ClientAddressTrust.TrustedProxy);
    expect(readClaimedClientAddress(event)?.address).toBe(VICTIM);
  });

  test("and vouched for: an automatic response may act on it, with Private Addresses on too", async () => {
    useScannedProject({ securityTrustPrivateAddresses: true });

    const { event, proxies } = await scanThroughProxies(
      WEB_INSTANCE,
      FORWARDED_BY_GATEWAY,
    );

    expect(isVouchedProxy(WEB_INSTANCE, proxies)).toBe(true);
    expect(event.principalIp).toBe(CLIENT);
    expect(readUnvouchedForwarding(event, proxies)).toBeNull();
  });

  test("an address of another subnet is no gateway's: a backend's own request is blamed on it", async () => {
    const { event, proxies } = await scanThroughProxies(APP_SERVER, VICTIM);

    expect(isTrustedProxy(APP_SERVER, proxies)).toBe(false);
    expect(event.principalIp).toBe(APP_SERVER);
    expect(readClaimedClientAddress(event)?.address).toBe(VICTIM);
  });
});

describe("an Application Gateway with a TCP or TLS listener", () => {
  beforeEach(async () => {
    useStoredInventory(
      (await storedSubscription({ main: [...WEB, ...TCP], subnets: SUBNETS }))
        .rows,
    );
  });

  test("is never trusted by its subnet or its public address, and says why", async () => {
    const read: SecurityOwnLoadBalancersRead = await readAll();

    expect(read.passOnLoadBalancers).toEqual([
      {
        kind: PassOnLoadBalancerKind.AzureApplicationGateway,
        name: "agw-tcp",
        where: WHERE,
        reasons: [PassOnReason.TcpOrTlsListener],
        targetGroups: [],
        ranges: ["10.1.3.0/24", "20.50.2.9"],
        areRangesIncomplete: false,
      },
    ]);
    // Its public address is not one of the project's load balancers' any more; the other gateway's are.
    expect(kinds(read)).toEqual([
      [OwnLoadBalancerKind.AzureApplicationGateway, "agw-web"],
      [OwnLoadBalancerKind.AzureApplicationGatewaySubnet, "agw-web"],
    ]);
  });

  test("so a client never chooses who is blamed through it, private addresses trusted and both listed alike", async () => {
    useScannedProject({
      securityTrustPrivateAddresses: true,
      securityTrustedProxies: "10.1.0.0/16\n20.50.2.9",
    });

    for (const peer of [TCP_INSTANCE, "20.50.2.9"]) {
      const { event, proxies } = await scanThroughProxies(peer, VICTIM);

      expect(isTrustedProxy(peer, proxies)).toBe(false);
      expect(event.principalIp).toBe(peer);
      expect(readClientAddressTrust(event)).toBe(ClientAddressTrust.Peer);
      expect(readClaimedClientAddress(event)?.address).toBe(VICTIM);
    }

    // The other gateway's subnet is still its own.
    const { event } = await scanThroughProxies(
      WEB_INSTANCE,
      FORWARDED_BY_GATEWAY,
    );

    expect(event.principalIp).toBe(CLIENT);
  });
});

describe("gateways sharing a subnet", () => {
  test("one with a TCP listener in it: the subnet is no gateway's own, and never trusted", async () => {
    useStoredInventory(
      (
        await storedSubscription({
          main: [
            ...WEB,
            gatewayRow({
              id: TCP_GATEWAY,
              subnet: WEB_GATEWAY_SUBNET,
              publicIp: TCP_PUBLIC_IP,
              layer4ListenerCount: 2,
            }),
            publicIpRow(TCP_PUBLIC_IP, TCP_GATEWAY, "20.50.2.9"),
          ],
          subnets: SUBNETS,
        })
      ).rows,
    );
    useScannedProject({ securityTrustPrivateAddresses: true });

    const read: SecurityOwnLoadBalancersRead = await readAll();

    expect(kinds(read)).toEqual([
      [OwnLoadBalancerKind.AzureApplicationGateway, "agw-web"],
    ]);

    const { event, proxies } = await scanThroughProxies(WEB_INSTANCE, VICTIM);

    expect(isTrustedProxy(WEB_INSTANCE, proxies)).toBe(false);
    expect(event.principalIp).toBe(WEB_INSTANCE);
  });

  test("two that forward HTTP alone: the subnet is each one's own", async () => {
    useStoredInventory(
      (
        await storedSubscription({
          main: [
            ...WEB,
            gatewayRow({
              id: TCP_GATEWAY,
              subnet: WEB_GATEWAY_SUBNET,
              layer4ListenerCount: 0,
            }),
          ],
          subnets: SUBNETS,
        })
      ).rows,
    );

    expect(kinds(await readAll())).toEqual([
      [OwnLoadBalancerKind.AzureApplicationGateway, "agw-web"],
      [OwnLoadBalancerKind.AzureApplicationGatewaySubnet, "agw-web"],
      [OwnLoadBalancerKind.AzureApplicationGatewaySubnet, "agw-tcp"],
    ]);
  });
});

describe("a gateway that reaches only private backends, with no public address", () => {
  test("is trusted by its subnet all the same", async () => {
    useStoredInventory(
      (
        await storedSubscription({
          main: [
            gatewayRow({
              id: WEB_GATEWAY,
              subnet: WEB_GATEWAY_SUBNET,
              privateFrontendIp: "10.1.2.254",
              layer4ListenerCount: 0,
            }),
          ],
          subnets: SUBNETS,
        })
      ).rows,
    );

    const { event } = await scanThroughProxies(
      WEB_INSTANCE,
      FORWARDED_BY_GATEWAY,
    );

    expect(kinds(await readAll())).toEqual([
      [OwnLoadBalancerKind.AzureApplicationGatewaySubnet, "agw-web"],
    ]);
    expect(event.principalIp).toBe(CLIENT);
  });
});

describe("what the inventory could not say", () => {
  test("a gateway read before its listeners were counted: its subnet is neither trusted nor withheld, its public address trusted as before", async () => {
    const { rows } = await storedSubscription({
      main: [...WEB, ...TCP],
      subnets: SUBNETS,
    });

    for (const stored of rows) {
      if (stored.cloudResourceType === AZURE_APPLICATION_GATEWAY_TYPE) {
        const properties: JSONObject = { ...(stored.cloudProperties || {}) };
        delete properties[AZURE_GATEWAY_LAYER4_LISTENERS_PROPERTY];
        stored.cloudProperties = properties;
      }
    }

    useStoredInventory(rows);

    const read: SecurityOwnLoadBalancersRead = await readAll();

    expect(kinds(read)).toEqual([
      [OwnLoadBalancerKind.AzureApplicationGateway, "agw-web"],
      [OwnLoadBalancerKind.AzureApplicationGateway, "agw-tcp"],
    ]);
    expect(read.passOnLoadBalancers).toEqual([]);

    const { proxies } = await scanThroughProxies(WEB_INSTANCE, VICTIM);

    expect(isTrustedProxy(WEB_INSTANCE, proxies)).toBe(false);
  });

  test("a gateway whose subnet the inventory did not list: its subnet is not trusted, and one with a TCP listener says where it connects from could not all be read", async () => {
    useStoredInventory(
      (
        await storedSubscription({
          main: [...WEB, ...TCP],
          subnets: [subnetRow(APPS_SUBNET, "10.1.4.0/24")],
        })
      ).rows,
    );

    const read: SecurityOwnLoadBalancersRead = await readAll();

    expect(kinds(read)).toEqual([
      [OwnLoadBalancerKind.AzureApplicationGateway, "agw-web"],
    ]);
    expect(read.passOnLoadBalancers).toEqual([
      expect.objectContaining({
        name: "agw-tcp",
        ranges: ["20.50.2.9"],
        areRangesIncomplete: true,
      }),
    ]);
  });
});
