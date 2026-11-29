import AwsCloudConnector from "../../../../Server/Utils/CloudConnection/Aws/AwsCloudConnector";
import {
  CloudConnectionSettings,
  CloudInventoryResult,
  CloudReadBudget,
} from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import DnsResolutionCache from "../../../../Server/Utils/Monitor/DnsResolutionCache";
import SecurityOwnLoadBalancers, {
  SecurityOwnLoadBalancer,
  SecurityOwnLoadBalancersRead,
} from "../../../../Server/Utils/SecurityEvent/SecurityOwnLoadBalancers";
import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import { CloudConnectionAuthMethod } from "../../../../Types/CloudConnection/CloudConnectionCatalog";
import { JSONObject } from "../../../../Types/JSON";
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
  FAKE_ACCOUNT_ID,
  FakeAws,
  FakeNetworkInterface,
  createFakeAws,
  ec2Error,
} from "../CloudConnection/FakeAwsApi";
import { FakeResponse } from "../LlmObservability/FakeProviderApi";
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
 * #11492, #11495: WHAT THE SCANS TRUST OF AN AWS ACCOUNT'S LOAD BALANCERS,
 * BY THEIR OWN NETWORK INTERFACES.
 *
 * Behind an internet-facing Application Load Balancer, the app's
 * connection comes from the load balancer's own private addresses - its
 * network interfaces in its subnets - which its DNS name never resolves to.
 * A project with Private Addresses off blamed every attack through it on
 * the load balancer, and one with it on trusted them for being private
 * alone, so an automatic response never acted on the client they named.
 * Now the inventory reads each load balancer's interfaces (EC2's
 * DescribeNetworkInterfaces) and the scans trust an Application Load
 * Balancer's as its own - nothing else of its subnets.
 *
 * A Network Load Balancer that does not keep the client's address passes
 * on what a client wrote: what it connects from is never trusted. That was
 * the whole of its subnets, so anything else of the project's in them that
 * is a proxy - an Application Load Balancer's interfaces, an HTTP proxy
 * listed under Trusted Proxies - was never trusted either. Now it is the
 * Network Load Balancer's own interfaces, and its subnets only while those
 * could not be read.
 *
 * These read the account through a fake AWS that answers as AWS does -
 * Cloud Control's load balancers, target groups and subnets,
 * DescribeTargetGroupAttributes, and DescribeNetworkInterfaces as EC2
 * answers it - store what the inventory listed as the sync does, and read
 * a request through the scans' own trusted proxies and trace scan.
 */

const REGION: string = "eu-west-1";
const WHERE: string = "Production AWS";

const ALB_ARN: string = `arn:aws:elasticloadbalancing:${REGION}:${FAKE_ACCOUNT_ID}:loadbalancer/app/web/8c3f2e9a1b4d6e33`;
const NLB_ARN: string = `arn:aws:elasticloadbalancing:${REGION}:${FAKE_ACCOUNT_ID}:loadbalancer/net/tcp-ingress/50dc6c495c0c9188`;
const TARGET_GROUP_ARN: string = `arn:aws:elasticloadbalancing:${REGION}:${FAKE_ACCOUNT_ID}:targetgroup/ingress-ip/9d4a3f0b2c5e7f44`;

// The Application Load Balancer's interfaces, one in each of its subnets.
const ALB_IN_A: string = "10.0.1.57";
const ALB_IN_B: string = "10.0.2.57";
// The Network Load Balancer's.
const NLB_IN_A: string = "10.0.1.37";
const NLB_IN_B: string = "10.0.2.37";
// Anything else of the account's in those subnets: an app server, and an nginx in front of an app.
const APP_SERVER: string = "10.0.1.80";
const NGINX: string = "10.0.2.80";

function cloudControl(
  identifier: string,
  properties: Record<string, unknown>,
): { Identifier: string; Properties: JSONObject } {
  return { Identifier: identifier, Properties: properties as JSONObject };
}

const ALB: { Identifier: string; Properties: JSONObject } = cloudControl(
  ALB_ARN,
  {
    LoadBalancerArn: ALB_ARN,
    LoadBalancerName: "web",
    Type: "application",
    Scheme: "internet-facing",
    IpAddressType: "ipv4",
    DNSName: `web-1234567890.${REGION}.elb.amazonaws.com`,
    Subnets: ["subnet-0aaa", "subnet-0bbb"],
    SecurityGroups: ["sg-0web"],
  },
);

// A Network Load Balancer to IP targets, which leave client IP preservation off unless turned on.
const NLB: { Identifier: string; Properties: JSONObject } = cloudControl(
  NLB_ARN,
  {
    LoadBalancerArn: NLB_ARN,
    LoadBalancerName: "tcp-ingress",
    Type: "network",
    Scheme: "internet-facing",
    IpAddressType: "ipv4",
    DNSName: `tcp-ingress-50dc6c495c0c9188.elb.${REGION}.amazonaws.com`,
    Subnets: ["subnet-0aaa", "subnet-0bbb"],
  },
);

const NLB_TARGET_GROUP: { Identifier: string; Properties: JSONObject } =
  cloudControl(TARGET_GROUP_ARN, {
    TargetGroupArn: TARGET_GROUP_ARN,
    TargetGroupName: "ingress-ip",
    Protocol: "TCP",
    Port: 443,
    TargetType: "ip",
    VpcId: "vpc-0abc",
    LoadBalancerArns: [NLB_ARN],
  });

const SUBNETS: Array<{ Identifier: string; Properties: JSONObject }> = [
  cloudControl("subnet-0aaa", {
    SubnetId: "subnet-0aaa",
    CidrBlock: "10.0.1.0/24",
    AvailabilityZone: "eu-west-1a",
    VpcId: "vpc-0abc",
  }),
  cloudControl("subnet-0bbb", {
    SubnetId: "subnet-0bbb",
    CidrBlock: "10.0.2.0/24",
    AvailabilityZone: "eu-west-1b",
    VpcId: "vpc-0abc",
  }),
];

function elbInterface(
  description: string,
  subnetId: string,
  privateIpAddress: string,
): FakeNetworkInterface {
  return {
    networkInterfaceId: `eni-${privateIpAddress.split(".").join("")}`,
    subnetId,
    description,
    requesterManaged: true,
    interfaceType: description.startsWith("ELB net/")
      ? "network_load_balancer"
      : "interface",
    privateIpAddress,
  };
}

const ALB_INTERFACES: Array<FakeNetworkInterface> = [
  elbInterface("ELB app/web/8c3f2e9a1b4d6e33", "subnet-0aaa", ALB_IN_A),
  elbInterface("ELB app/web/8c3f2e9a1b4d6e33", "subnet-0bbb", ALB_IN_B),
];

const NLB_INTERFACES: Array<FakeNetworkInterface> = [
  elbInterface("ELB net/tcp-ingress/50dc6c495c0c9188", "subnet-0aaa", NLB_IN_A),
  elbInterface("ELB net/tcp-ingress/50dc6c495c0c9188", "subnet-0bbb", NLB_IN_B),
];

// What the app server's and the nginx's own interfaces are: an instance's, listed beside them.
const INSTANCE_INTERFACES: Array<FakeNetworkInterface> = [
  {
    networkInterfaceId: "eni-0app",
    subnetId: "subnet-0aaa",
    description: "Primary network interface",
    requesterManaged: false,
    privateIpAddress: APP_SERVER,
  },
  {
    networkInterfaceId: "eni-0nginx",
    subnetId: "subnet-0bbb",
    description: "Primary network interface",
    requesterManaged: false,
    privateIpAddress: NGINX,
  },
];

// The account, read through the fake as the connector reads it, and stored as the sync stores it.
async function storedAccount(data: {
  loadBalancers: Array<{ Identifier: string; Properties: JSONObject }>;
  networkInterfaces?: Array<FakeNetworkInterface> | undefined;
  networkInterfaceError?: FakeResponse | undefined;
}): Promise<{ fake: FakeAws; rows: Array<CloudResource> }> {
  const fake: FakeAws = createFakeAws({
    regions: {
      [REGION]: {
        metrics: [],
        resources: {
          "AWS::ElasticLoadBalancingV2::LoadBalancer": data.loadBalancers,
          "AWS::ElasticLoadBalancingV2::TargetGroup": [NLB_TARGET_GROUP],
          "AWS::EC2::Subnet": SUBNETS,
        },
        targetGroupAttributes: {
          [TARGET_GROUP_ARN]: [
            { Key: "deregistration_delay.timeout_seconds", Value: "300" },
            { Key: "preserve_client_ip.enabled", Value: "false" },
          ],
        },
        networkInterfaces: [
          ...(data.networkInterfaces || []),
          ...INSTANCE_INTERFACES,
        ],
        networkInterfaceError: data.networkInterfaceError,
      },
      "us-east-1": { metrics: [] },
    },
  });
  const settings: CloudConnectionSettings = {
    provider: CloudProvider.AWS,
    projectId: SCANNED_PROJECT_ID.toString(),
    config: {
      authMethod: CloudConnectionAuthMethod.AwsAccessKey,
      accessKeyId: "AKIAIOSFODNN7EXAMPLE",
    },
    secrets: { secretAccessKey: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY" },
  };
  const result: CloudInventoryResult =
    await new AwsCloudConnector().readInventory(settings, {
      transport: fake.transport,
      now: () => {
        return new Date("2026-11-29T09:00:00Z");
      },
      sleep: async () => {},
      state: {
        accounts: [FAKE_ACCOUNT_ID],
        activePairs: [`${REGION}|AWS/EC2`],
      },
      connectionId: "33333333-3333-4333-8333-333333333333",
      budget: new CloudReadBudget({ maxRequests: 1500, maxDurationMs: 60000 }),
    });

  return { fake, rows: storeInventory(result.items, WHERE) };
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

describe("behind an internet-facing Application Load Balancer (#11492)", () => {
  beforeEach(async () => {
    useStoredInventory(
      (
        await storedAccount({
          loadBalancers: [ALB],
          networkInterfaces: ALB_INTERFACES,
        })
      ).rows,
    );
  });

  test("its own private addresses are listed as the load balancer's, under Your Load Balancers", async () => {
    const read: SecurityOwnLoadBalancersRead = await readAll();

    expect(read.loadBalancers).toEqual([
      expect.objectContaining({
        kind: OwnLoadBalancerKind.AwsApplicationLoadBalancer,
        name: "web",
        where: WHERE,
        addresses: [ALB_IN_A, ALB_IN_B],
      }),
    ]);
    expect(read.loadBalancers[0]?.arePrivateAddressesUnread).toBeUndefined();
  });

  test("the client it forwarded is named, with Private Addresses off", async () => {
    const { event, proxies } = await scanThroughProxies(
      ALB_IN_A,
      `${VICTIM}, ${CLIENT}`,
    );

    expect(isTrustedProxy(ALB_IN_A, proxies)).toBe(true);
    expect(event.principalIp).toBe(CLIENT);
    expect(readClientAddressTrust(event)).toBe(ClientAddressTrust.TrustedProxy);
    expect(readClaimedClientAddress(event)?.address).toBe(VICTIM);
  });

  test("and vouched for: an automatic response may act on it, with Private Addresses on too", async () => {
    useScannedProject({ securityTrustPrivateAddresses: true });

    const { event, proxies } = await scanThroughProxies(
      ALB_IN_B,
      `${VICTIM}, ${CLIENT}`,
    );

    expect(isVouchedProxy(ALB_IN_B, proxies)).toBe(true);
    expect(event.principalIp).toBe(CLIENT);
    expect(readUnvouchedForwarding(event, proxies)).toBeNull();
  });

  test("nothing else in its subnets is trusted: an app server's request is blamed on it, and what it wrote stays a claim", async () => {
    const { event, proxies } = await scanThroughProxies(APP_SERVER, VICTIM);

    expect(isTrustedProxy(APP_SERVER, proxies)).toBe(false);
    expect(isTrustedProxy("10.0.1.58", proxies)).toBe(false);
    expect(event.principalIp).toBe(APP_SERVER);
    expect(readClaimedClientAddress(event)?.address).toBe(VICTIM);
  });

  test("with Your Load Balancers off, its addresses are not trusted either", async () => {
    useScannedProject({
      securityTrustPrivateAddresses: false,
      securityTrustOwnLoadBalancers: false,
    });

    const { event } = await scanThroughProxies(
      ALB_IN_A,
      `${VICTIM}, ${CLIENT}`,
    );

    expect(event.principalIp).toBe(ALB_IN_A);
    expect(readClaimedClientAddress(event)?.address).toBe(VICTIM);
  });
});

describe("an Application Load Balancer whose interfaces the role may not read", () => {
  test("trusts none of its private addresses, as before the inventory read them", async () => {
    const { fake, rows } = await storedAccount({
      loadBalancers: [ALB],
      networkInterfaces: ALB_INTERFACES,
      networkInterfaceError: ec2Error(403, "UnauthorizedOperation"),
    });

    useStoredInventory(rows);

    expect(fake.networkInterfaceCalls).toHaveLength(1);

    const { event, proxies } = await scanThroughProxies(
      ALB_IN_A,
      `${VICTIM}, ${CLIENT}`,
    );

    expect(isTrustedProxy(ALB_IN_A, proxies)).toBe(false);
    expect(event.principalIp).toBe(ALB_IN_A);
    expect(readClaimedClientAddress(event)?.address).toBe(VICTIM);
  });

  test("is listed by the public addresses its name resolves to, with a line that says its private addresses are unread", async () => {
    const { rows } = await storedAccount({
      loadBalancers: [ALB],
      networkInterfaceError: ec2Error(403, "UnauthorizedOperation"),
    });

    useStoredInventory(rows);
    SecurityOwnLoadBalancers.setDnsCacheForTests(
      new DnsResolutionCache({
        resolver: async (): Promise<Array<string>> => {
          return ["52.16.4.21"];
        },
      }),
    );

    expect((await readAll()).loadBalancers).toEqual([
      expect.objectContaining({
        name: "web",
        addresses: ["52.16.4.21"],
        arePrivateAddressesUnread: true,
      }),
    ]);
  });

  test("once read, the same line says nothing more", async () => {
    useStoredInventory(
      (
        await storedAccount({
          loadBalancers: [ALB],
          networkInterfaces: ALB_INTERFACES,
        })
      ).rows,
    );
    SecurityOwnLoadBalancers.setDnsCacheForTests(
      new DnsResolutionCache({
        resolver: async (): Promise<Array<string>> => {
          return ["52.16.4.21"];
        },
      }),
    );

    const read: Array<SecurityOwnLoadBalancer> = (await readAll())
      .loadBalancers;

    expect(read).toHaveLength(1);
    // Its record's own addresses first, then what its name resolved to.
    expect(read[0]?.addresses).toEqual([ALB_IN_A, ALB_IN_B, "52.16.4.21"]);
    expect(read[0]?.arePrivateAddressesUnread).toBeUndefined();
  });
});

describe("a Network Load Balancer that drops the client's address (#11495)", () => {
  test("is never trusted by its own addresses, listed and private-trusted alike, and says why", async () => {
    useStoredInventory(
      (
        await storedAccount({
          loadBalancers: [NLB],
          networkInterfaces: NLB_INTERFACES,
        })
      ).rows,
    );
    useScannedProject({
      securityTrustPrivateAddresses: true,
      securityTrustedProxies: "10.0.0.0/16",
    });

    const read: SecurityOwnLoadBalancersRead = await readAll();

    expect(read.passOnLoadBalancers).toEqual([
      {
        kind: PassOnLoadBalancerKind.AwsNetworkLoadBalancer,
        name: "tcp-ingress",
        where: WHERE,
        reasons: [PassOnReason.ClientIpNotPreserved],
        targetGroups: ["ingress-ip"],
        ranges: [NLB_IN_A, NLB_IN_B],
        areRangesIncomplete: false,
      },
    ]);

    for (const address of [NLB_IN_A, NLB_IN_B]) {
      const { event, proxies } = await scanThroughProxies(address, VICTIM);

      expect(isTrustedProxy(address, proxies)).toBe(false);
      expect(event.principalIp).toBe(address);
      expect(readClientAddressTrust(event)).toBe(ClientAddressTrust.Peer);
      expect(readClaimedClientAddress(event)?.address).toBe(VICTIM);
      expect(event.observables).not.toContain(VICTIM);
    }
  });

  test("so the HTTP proxy listed in its subnet is a proxy again: the client it forwarded is named", async () => {
    useStoredInventory(
      (
        await storedAccount({
          loadBalancers: [NLB],
          networkInterfaces: NLB_INTERFACES,
        })
      ).rows,
    );
    useScannedProject({
      securityTrustPrivateAddresses: false,
      securityTrustedProxies: NGINX,
    });

    const { event, proxies } = await scanThroughProxies(
      NGINX,
      `${VICTIM}, ${CLIENT}`,
    );

    expect(isTrustedProxy(NGINX, proxies)).toBe(true);
    expect(isVouchedProxy(NGINX, proxies)).toBe(true);
    expect(event.principalIp).toBe(CLIENT);
    expect(readClaimedClientAddress(event)?.address).toBe(VICTIM);
  });

  test("whose own addresses could not be read: its subnets are never trusted, whole, as before, and it says so", async () => {
    useStoredInventory(
      (
        await storedAccount({
          loadBalancers: [NLB],
          networkInterfaces: NLB_INTERFACES,
          networkInterfaceError: ec2Error(403, "UnauthorizedOperation"),
        })
      ).rows,
    );
    useScannedProject({
      securityTrustPrivateAddresses: false,
      securityTrustedProxies: NGINX,
    });

    const read: SecurityOwnLoadBalancersRead = await readAll();

    expect(read.passOnLoadBalancers).toEqual([
      expect.objectContaining({
        name: "tcp-ingress",
        ranges: ["10.0.1.0/24", "10.0.2.0/24"],
        areOwnAddressesUnread: true,
      }),
    ]);

    const { event, proxies } = await scanThroughProxies(
      NGINX,
      `${VICTIM}, ${CLIENT}`,
    );

    expect(isTrustedProxy(NGINX, proxies)).toBe(false);
    expect(event.principalIp).toBe(NGINX);
  });
});

describe("an Application and a Network Load Balancer in the same subnets", () => {
  beforeEach(async () => {
    useStoredInventory(
      (
        await storedAccount({
          loadBalancers: [ALB, NLB],
          networkInterfaces: [...ALB_INTERFACES, ...NLB_INTERFACES],
        })
      ).rows,
    );
  });

  test("the Application Load Balancer's client is named: its interfaces are no longer the Network Load Balancer's subnets", async () => {
    const { event, proxies } = await scanThroughProxies(
      ALB_IN_A,
      `${VICTIM}, ${CLIENT}`,
    );

    expect(isTrustedProxy(ALB_IN_A, proxies)).toBe(true);
    expect(event.principalIp).toBe(CLIENT);
    expect(readUnvouchedForwarding(event, proxies)).toBeNull();
  });

  test("while the Network Load Balancer's own addresses stay never trusted, whatever trusts them", async () => {
    useScannedProject({
      securityTrustPrivateAddresses: true,
      securityTrustedProxies: "10.0.0.0/16",
    });

    const { event, proxies } = await scanThroughProxies(NLB_IN_B, VICTIM);

    expect(isTrustedProxy(NLB_IN_B, proxies)).toBe(false);
    expect(event.principalIp).toBe(NLB_IN_B);
    expect(readClaimedClientAddress(event)?.address).toBe(VICTIM);
  });
});
