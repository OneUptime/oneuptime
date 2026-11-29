import { describe, expect, test } from "@jest/globals";
import AwsCloudConnector from "../../../../Server/Utils/CloudConnection/Aws/AwsCloudConnector";
import {
  AwsCloudControlOptions,
  AwsListedResource,
} from "../../../../Server/Utils/CloudConnection/Aws/AwsCloudControl";
import {
  AwsInventoryContext,
  AwsInventoryType,
  addAwsLoadBalancerInterfaceFacts,
  buildAwsInventoryItem,
  getAwsInventoryType,
} from "../../../../Server/Utils/CloudConnection/Aws/AwsInventoryCatalog";
import {
  AWS_LOAD_BALANCER_INTERFACE_MAX_PAGES,
  AwsLoadBalancerInterfaceListing,
  EC2_API_VERSION,
  UNREAD_LOAD_BALANCER_INTERFACES,
  getElbV2InterfaceKey,
  listLoadBalancerInterfaces,
  readLoadBalancerInterfacesAnswer,
  readLoadBalancerOfInterface,
} from "../../../../Server/Utils/CloudConnection/Aws/AwsLoadBalancerInterfaces";
import {
  CloudConnectionSettings,
  CloudInventoryItem,
  CloudInventoryResult,
  CloudReadBudget,
} from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import LlmProviderError from "../../../../Server/Utils/LlmObservability/LlmProviderError";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import { CloudConnectionAuthMethod } from "../../../../Types/CloudConnection/CloudConnectionCatalog";
import { CloudConnectionFailureKind } from "../../../../Types/CloudConnection/CloudConnectionTest";
import { JSONObject } from "../../../../Types/JSON";
import {
  AWS_LOAD_BALANCER_INTERFACE_PROPERTIES,
  OwnLoadBalancerKind,
  OwnLoadBalancerReading,
  OwnLoadBalancerRecord,
  readOwnLoadBalancer,
} from "../../../../Utils/SecurityEvent/OwnLoadBalancers";
import {
  PassOnLoadBalancerKind,
  PassOnLoadBalancerReading,
  PassOnReason,
  readAwsPassOnLoadBalancer,
} from "../../../../Utils/SecurityEvent/PassOnLoadBalancers";
import {
  FAKE_ACCOUNT_ID,
  FakeAws,
  FakeNetworkInterface,
  createFakeAws,
  ec2Error,
} from "./FakeAwsApi";

/*
 * #11492, #11495: THE NETWORK INTERFACES ELASTIC LOAD BALANCING CONNECTS
 * FROM, as the AWS inventory reads them.
 *
 * An Application, Network or Classic Load Balancer reaches its targets
 * from network interfaces of its own, in its subnets, which Elastic Load
 * Balancing makes and manages (requester-managed) and describes
 * "ELB app/<name>/<id>", "ELB net/<name>/<id>" or "ELB <name>". The
 * inventory lists them once a Region with EC2's DescribeNetworkInterfaces,
 * filtered to those, and keeps each load balancer's on its record: an
 * Application Load Balancer's private addresses, which Security Events
 * trusts as its own, and a Network Load Balancer's, which it never trusts
 * while the load balancer passes on what a client wrote - rather than all
 * of its subnets. EC2's answers are as recorded.
 */

const REGION: string = "eu-west-1";

const context: AwsInventoryContext = {
  accountId: FAKE_ACCOUNT_ID,
  region: REGION,
};

const ALB_ARN: string = `arn:aws:elasticloadbalancing:${REGION}:${FAKE_ACCOUNT_ID}:loadbalancer/app/web/8c3f2e9a1b4d6e33`;
const NLB_ARN: string = `arn:aws:elasticloadbalancing:${REGION}:${FAKE_ACCOUNT_ID}:loadbalancer/net/tcp-ingress/50dc6c495c0c9188`;

/*
 * DescribeNetworkInterfaces' answer, as EC2 gives it (2016-11-15): an
 * Application Load Balancer's interface, a dualstack Network Load
 * Balancer's with its IPv6 address, a Classic Load Balancer's, a Gateway
 * Load Balancer's - which forwards nobody - and one somebody made and
 * described as if it were the Application Load Balancer's.
 */
const RECORDED_ANSWER: string = `<?xml version="1.0" encoding="UTF-8"?>
<DescribeNetworkInterfacesResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/">
    <requestId>1a7b9c3e-5f1d-4b2a-9e8c-6d4f2a1b0c9e</requestId>
    <networkInterfaceSet>
        <item>
            <networkInterfaceId>eni-0a1b2c3d4e5f60718</networkInterfaceId>
            <subnetId>subnet-0aaa</subnetId>
            <vpcId>vpc-0abc</vpcId>
            <availabilityZone>eu-west-1a</availabilityZone>
            <description>ELB app/web/8c3f2e9a1b4d6e33</description>
            <ownerId>${FAKE_ACCOUNT_ID}</ownerId>
            <requesterId>amazon-elb</requesterId>
            <requesterManaged>true</requesterManaged>
            <status>in-use</status>
            <macAddress>06:9b:1e:4c:2a:7f</macAddress>
            <privateIpAddress>10.0.1.57</privateIpAddress>
            <privateDnsName>ip-10-0-1-57.eu-west-1.compute.internal</privateDnsName>
            <sourceDestCheck>true</sourceDestCheck>
            <groupSet>
                <item>
                    <groupId>sg-0web</groupId>
                    <groupName>web-alb</groupName>
                </item>
            </groupSet>
            <attachment>
                <attachmentId>ela-attach-0b1c2d3e</attachmentId>
                <instanceOwnerId>amazon-elb</instanceOwnerId>
                <deviceIndex>1</deviceIndex>
                <status>attached</status>
                <attachTime>2026-10-02T09:14:07.000Z</attachTime>
                <deleteOnTermination>false</deleteOnTermination>
            </attachment>
            <association>
                <publicIp>52.16.4.21</publicIp>
                <publicDnsName>ec2-52-16-4-21.eu-west-1.compute.amazonaws.com</publicDnsName>
                <ipOwnerId>amazon-elb</ipOwnerId>
            </association>
            <tagSet/>
            <privateIpAddressesSet>
                <item>
                    <privateIpAddress>10.0.1.57</privateIpAddress>
                    <privateDnsName>ip-10-0-1-57.eu-west-1.compute.internal</privateDnsName>
                    <primary>true</primary>
                    <association>
                        <publicIp>52.16.4.21</publicIp>
                        <ipOwnerId>amazon-elb</ipOwnerId>
                    </association>
                </item>
            </privateIpAddressesSet>
            <ipv6AddressesSet/>
            <interfaceType>interface</interfaceType>
        </item>
        <item>
            <networkInterfaceId>eni-0b2c3d4e5f6071829</networkInterfaceId>
            <subnetId>subnet-0bbb</subnetId>
            <vpcId>vpc-0abc</vpcId>
            <availabilityZone>eu-west-1b</availabilityZone>
            <description>ELB net/tcp-ingress/50dc6c495c0c9188</description>
            <ownerId>${FAKE_ACCOUNT_ID}</ownerId>
            <requesterId>amazon-elb</requesterId>
            <requesterManaged>true</requesterManaged>
            <status>in-use</status>
            <macAddress>0a:5e:7c:3d:9b:11</macAddress>
            <privateIpAddress>10.0.2.37</privateIpAddress>
            <privateDnsName>ip-10-0-2-37.eu-west-1.compute.internal</privateDnsName>
            <sourceDestCheck>false</sourceDestCheck>
            <groupSet/>
            <tagSet/>
            <privateIpAddressesSet>
                <item>
                    <privateIpAddress>10.0.2.37</privateIpAddress>
                    <primary>true</primary>
                </item>
            </privateIpAddressesSet>
            <ipv6AddressesSet>
                <item>
                    <ipv6Address>2a05:d018:1:a01::37</ipv6Address>
                    <isPrimaryIpv6>false</isPrimaryIpv6>
                </item>
            </ipv6AddressesSet>
            <interfaceType>network_load_balancer</interfaceType>
        </item>
        <item>
            <networkInterfaceId>eni-0c3d4e5f607182930</networkInterfaceId>
            <subnetId>subnet-0aaa</subnetId>
            <description>ELB shop</description>
            <requesterId>amazon-elb</requesterId>
            <requesterManaged>true</requesterManaged>
            <privateIpAddress>10.0.1.91</privateIpAddress>
            <privateIpAddressesSet>
                <item>
                    <privateIpAddress>10.0.1.91</privateIpAddress>
                    <primary>true</primary>
                </item>
            </privateIpAddressesSet>
            <interfaceType>interface</interfaceType>
        </item>
        <item>
            <networkInterfaceId>eni-0d4e5f60718293041</networkInterfaceId>
            <subnetId>subnet-0aaa</subnetId>
            <description>ELB gwy/inspection/1d2c3b4a5f6e7d8c</description>
            <requesterId>amazon-elb</requesterId>
            <requesterManaged>true</requesterManaged>
            <privateIpAddress>10.0.1.200</privateIpAddress>
            <interfaceType>gateway_load_balancer</interfaceType>
        </item>
        <item>
            <networkInterfaceId>eni-0e5f6071829304152</networkInterfaceId>
            <subnetId>subnet-0aaa</subnetId>
            <description>ELB app/web/8c3f2e9a1b4d6e33</description>
            <requesterId>${FAKE_ACCOUNT_ID}</requesterId>
            <requesterManaged>false</requesterManaged>
            <privateIpAddress>10.0.1.66</privateIpAddress>
            <interfaceType>interface</interfaceType>
        </item>
    </networkInterfaceSet>
    <nextToken>eyJ2IjoyLCJjIjoiQUxCIn0=</nextToken>
</DescribeNetworkInterfacesResponse>`;

function listed(
  identifier: string,
  properties: Record<string, unknown> = {},
): AwsListedResource {
  return { identifier, properties: properties as JSONObject };
}

function type(name: string): AwsInventoryType {
  const found: AwsInventoryType | null = getAwsInventoryType(name);

  if (!found) {
    throw new Error(`no inventory type ${name}`);
  }

  return found;
}

function options(
  fake: FakeAws,
  budget?: CloudReadBudget,
): AwsCloudControlOptions {
  return {
    transport: fake.transport,
    credentials: {
      accessKeyId: "AKIAIOSFODNN7EXAMPLE",
      secretAccessKey: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
    },
    region: REGION,
    sleep: async () => {},
    budget,
  };
}

function networkInterface(
  data: Partial<FakeNetworkInterface> & {
    description: string;
    privateIpAddress: string;
  },
): FakeNetworkInterface {
  return {
    networkInterfaceId: `eni-${data.privateIpAddress.split(".").join("")}`,
    subnetId: "subnet-0aaa",
    requesterManaged: true,
    ...data,
  };
}

describe("whose interface EC2 says it is", () => {
  test("an Application, a Network or a Classic Load Balancer's, by its description", () => {
    expect(readLoadBalancerOfInterface("ELB app/web/8c3f2e9a1b4d6e33")).toBe(
      "app/web/8c3f2e9a1b4d6e33",
    );
    expect(
      readLoadBalancerOfInterface("ELB net/tcp-ingress/50dc6c495c0c9188"),
    ).toBe("net/tcp-ingress/50dc6c495c0c9188");
    expect(readLoadBalancerOfInterface("ELB shop")).toBe("shop");
    // Its name's case is AWS's; the key is lower case, as the ARN's is read.
    expect(
      readLoadBalancerOfInterface(" ELB app/Web-Prod/8C3F2E9A1B4D6E33 "),
    ).toBe("app/web-prod/8c3f2e9a1b4d6e33");
  });

  test("never a Gateway Load Balancer's, which forwards nobody, nor anything else's", () => {
    for (const description of [
      "ELB gwy/inspection/1d2c3b4a5f6e7d8c",
      "AWS Lambda VPC ENI-orders-5c2a",
      "VPC Endpoint Interface vpce-0f00567fa8477a1e6",
      "Interface for NAT Gateway nat-0a1b2c3d4e5f60718",
      "ELB",
      "ELB ",
      "ELB app/web",
      "ELB app/web/8c3f/extra",
      "ELB my load balancer",
      "",
    ]) {
      expect({
        description,
        owner: readLoadBalancerOfInterface(description),
      }).toEqual({ description, owner: "" });
    }
  });

  test("an ELBv2 load balancer's interfaces are read by its ARN after :loadbalancer/", () => {
    expect(getElbV2InterfaceKey(ALB_ARN)).toBe("app/web/8c3f2e9a1b4d6e33");
    expect(getElbV2InterfaceKey(NLB_ARN)).toBe(
      "net/tcp-ingress/50dc6c495c0c9188",
    );
    expect(getElbV2InterfaceKey("arn:aws:ec2:eu-west-1:1:instance/i-1")).toBe(
      "",
    );
  });
});

describe("EC2's answer", () => {
  test("is read for the load balancers' interfaces alone, with their private and IPv6 addresses", () => {
    expect(readLoadBalancerInterfacesAnswer(RECORDED_ANSWER)).toEqual({
      interfaces: [
        {
          loadBalancer: "app/web/8c3f2e9a1b4d6e33",
          subnetId: "subnet-0aaa",
          // Never its public address: a target sees the connection come from the private one.
          addresses: ["10.0.1.57"],
        },
        {
          loadBalancer: "net/tcp-ingress/50dc6c495c0c9188",
          subnetId: "subnet-0bbb",
          addresses: ["10.0.2.37", "2a05:d018:1:a01::37"],
        },
        {
          loadBalancer: "shop",
          subnetId: "subnet-0aaa",
          addresses: ["10.0.1.91"],
        },
      ],
      nextToken: "eyJ2IjoyLCJjIjoiQUxCIn0=",
    });
  });

  test("one somebody made, described as a load balancer's, is never one: only AWS manages theirs", () => {
    const read: Array<string> = readLoadBalancerInterfacesAnswer(
      RECORDED_ANSWER,
    ).interfaces.flatMap((found: { addresses: Array<string> }) => {
      return found.addresses;
    });

    expect(read).not.toContain("10.0.1.66");
  });

  test("an answer with no interfaces, and no next page, says so", () => {
    expect(
      readLoadBalancerInterfacesAnswer(
        `<DescribeNetworkInterfacesResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>1</requestId><networkInterfaceSet/></DescribeNetworkInterfacesResponse>`,
      ),
    ).toEqual({ interfaces: [], nextToken: "" });
  });
});

describe("asking EC2", () => {
  test("filters to Elastic Load Balancing's own interfaces, in pages of 1,000, by the 2016-11-15 Query API", async () => {
    const fake: FakeAws = createFakeAws({
      regions: {
        [REGION]: {
          metrics: [],
          networkInterfaces: [
            networkInterface({
              description: "ELB app/web/8c3f2e9a1b4d6e33",
              privateIpAddress: "10.0.1.57",
            }),
            // Not a load balancer's: the filter leaves it out.
            networkInterface({
              description: "Primary network interface",
              privateIpAddress: "10.0.1.10",
              requesterManaged: false,
            }),
          ],
        },
      },
    });

    const listing: AwsLoadBalancerInterfaceListing =
      await listLoadBalancerInterfaces(options(fake));

    expect(listing).toEqual({
      interfaces: [
        {
          loadBalancer: "app/web/8c3f2e9a1b4d6e33",
          subnetId: "subnet-0aaa",
          addresses: ["10.0.1.57"],
        },
      ],
      isRead: true,
    });
    expect(fake.networkInterfaceCalls).toEqual([
      {
        region: REGION,
        params: {
          Action: "DescribeNetworkInterfaces",
          Version: EC2_API_VERSION,
          "Filter.1.Name": "description",
          "Filter.1.Value.1": "ELB *",
          "Filter.2.Name": "requester-managed",
          "Filter.2.Value.1": "true",
          MaxResults: "1000",
        },
      },
    ]);
  });

  test("reads every page, and each interface's every address", async () => {
    const interfaces: Array<FakeNetworkInterface> = [];

    for (let index: number = 0; index < 2500; index++) {
      interfaces.push(
        networkInterface({
          networkInterfaceId: `eni-${index}`,
          description: `ELB app/web-${index}/8c3f2e9a1b4d6e33`,
          privateIpAddress: `10.1.${Math.floor(index / 250)}.${index % 250}`,
        }),
      );
    }

    const fake: FakeAws = createFakeAws({
      regions: { [REGION]: { metrics: [], networkInterfaces: interfaces } },
    });

    const listing: AwsLoadBalancerInterfaceListing =
      await listLoadBalancerInterfaces(options(fake));

    expect(listing.isRead).toBe(true);
    expect(listing.interfaces).toHaveLength(2500);
    expect(
      fake.networkInterfaceCalls.map(
        (call: { params: Record<string, string> }) => {
          return call.params["NextToken"] || "";
        },
      ),
    ).toEqual(["", "1000", "2000"]);
  });

  test("more pages than one Region's read takes: what was read is kept, and said not to be all", async () => {
    const interfaces: Array<FakeNetworkInterface> = [];

    for (
      let index: number = 0;
      index < AWS_LOAD_BALANCER_INTERFACE_MAX_PAGES * 1000 + 1;
      index++
    ) {
      interfaces.push(
        networkInterface({
          networkInterfaceId: `eni-${index}`,
          description: "ELB app/web/8c3f2e9a1b4d6e33",
          privateIpAddress: `10.${Math.floor(index / 62500)}.${Math.floor(index / 250) % 250}.${index % 250}`,
        }),
      );
    }

    const fake: FakeAws = createFakeAws({
      regions: { [REGION]: { metrics: [], networkInterfaces: interfaces } },
    });

    const listing: AwsLoadBalancerInterfaceListing =
      await listLoadBalancerInterfaces(options(fake));

    expect(listing.isRead).toBe(false);
    expect(listing.interfaces).toHaveLength(
      AWS_LOAD_BALANCER_INTERFACE_MAX_PAGES * 1000,
    );
    expect(fake.networkInterfaceCalls).toHaveLength(
      AWS_LOAD_BALANCER_INTERFACE_MAX_PAGES,
    );
  });

  test("a role set up before, which may not read them, leaves them unread, and the rest of the listing goes on", async () => {
    const fake: FakeAws = createFakeAws({
      regions: {
        [REGION]: {
          metrics: [],
          networkInterfaceError: ec2Error(403, "UnauthorizedOperation"),
        },
      },
    });

    await expect(listLoadBalancerInterfaces(options(fake))).resolves.toEqual(
      UNREAD_LOAD_BALANCER_INTERFACES,
    );
  });

  test("a credential AWS no longer takes stops the listing, as every other read's does", async () => {
    const fake: FakeAws = createFakeAws({
      regions: {
        [REGION]: {
          metrics: [],
          networkInterfaceError: ec2Error(
            401,
            "AuthFailure",
            "AWS was not able to validate the provided access credentials",
          ),
        },
      },
    });

    let thrown: unknown = undefined;

    try {
      await listLoadBalancerInterfaces(options(fake));
    } catch (error) {
      thrown = error;
    }

    expect(thrown).toBeInstanceOf(LlmProviderError);
    expect((thrown as LlmProviderError).kind).toBe(
      CloudConnectionFailureKind.Authentication,
    );
  });

  test("a read whose budget runs out keeps what it read, and says it is not all", async () => {
    const interfaces: Array<FakeNetworkInterface> = [];

    for (let index: number = 0; index < 1500; index++) {
      interfaces.push(
        networkInterface({
          networkInterfaceId: `eni-${index}`,
          description: "ELB net/tcp-ingress/50dc6c495c0c9188",
          privateIpAddress: `10.2.${Math.floor(index / 250)}.${index % 250}`,
        }),
      );
    }

    const fake: FakeAws = createFakeAws({
      regions: { [REGION]: { metrics: [], networkInterfaces: interfaces } },
    });
    const listing: AwsLoadBalancerInterfaceListing =
      await listLoadBalancerInterfaces(
        options(
          fake,
          new CloudReadBudget({ maxRequests: 1, maxDurationMs: 60000 }),
        ),
      );

    expect(listing.isRead).toBe(false);
    expect(listing.interfaces).toHaveLength(1000);
    expect(fake.networkInterfaceCalls).toHaveLength(1);
  });
});

// The Region's load balancers, built as the inventory builds them.
function loadBalancerItems(): {
  items: Array<CloudInventoryItem>;
  listedByItem: Map<CloudInventoryItem, AwsListedResource>;
} {
  const items: Array<CloudInventoryItem> = [];
  const listedByItem: Map<CloudInventoryItem, AwsListedResource> = new Map();

  for (const entry of [
    {
      type: "AWS::ElasticLoadBalancingV2::LoadBalancer",
      resource: listed(ALB_ARN, {
        LoadBalancerArn: ALB_ARN,
        LoadBalancerName: "web",
        Type: "application",
        Scheme: "internet-facing",
        DNSName: `web-1.${REGION}.elb.amazonaws.com`,
        Subnets: ["subnet-0aaa"],
      }),
    },
    {
      type: "AWS::ElasticLoadBalancingV2::LoadBalancer",
      resource: listed(NLB_ARN, {
        LoadBalancerArn: NLB_ARN,
        LoadBalancerName: "tcp-ingress",
        Type: "network",
        Scheme: "internet-facing",
        IpAddressType: "dualstack",
        DNSName: `tcp-ingress-1.elb.${REGION}.amazonaws.com`,
        Subnets: ["subnet-0bbb"],
      }),
    },
    {
      type: "AWS::ElasticLoadBalancing::LoadBalancer",
      resource: listed("shop", {
        LoadBalancerName: "shop",
        Scheme: "internet-facing",
        DNSName: `shop-1.${REGION}.elb.amazonaws.com`,
        Subnets: ["subnet-0aaa"],
        Listeners: ["HTTP:80 -> HTTP:8080"],
      }),
    },
    {
      type: "AWS::EC2::Instance",
      resource: listed("i-0a1b2c3d4e5f60718", {
        PrivateIpAddress: "10.0.1.80",
        SubnetId: "subnet-0aaa",
      }),
    },
  ]) {
    const item: CloudInventoryItem = buildAwsInventoryItem(
      type(entry.type),
      entry.resource,
      context,
    )!;

    items.push(item);
    listedByItem.set(item, entry.resource);
  }

  return { items, listedByItem };
}

function named(
  items: Array<CloudInventoryItem>,
  name: string,
): CloudInventoryItem {
  return items.find((item: CloudInventoryItem): boolean => {
    return (item.displayName || item.resource.name) === name;
  })!;
}

describe("each load balancer's interfaces, on its record", () => {
  test("an Application, a Network and a Classic Load Balancer each get their own, and nothing else does", () => {
    const { items, listedByItem } = loadBalancerItems();

    addAwsLoadBalancerInterfaceFacts({
      items,
      listedByItem,
      listing: {
        interfaces:
          readLoadBalancerInterfacesAnswer(RECORDED_ANSWER).interfaces,
        isRead: true,
      },
    });

    expect(named(items, "web").properties).toEqual(
      expect.objectContaining({
        [AWS_LOAD_BALANCER_INTERFACE_PROPERTIES.addresses]: ["10.0.1.57"],
        [AWS_LOAD_BALANCER_INTERFACE_PROPERTIES.subnets]: ["subnet-0aaa"],
        [AWS_LOAD_BALANCER_INTERFACE_PROPERTIES.isRead]: true,
      }),
    );
    expect(named(items, "tcp-ingress").properties).toEqual(
      expect.objectContaining({
        [AWS_LOAD_BALANCER_INTERFACE_PROPERTIES.addresses]: [
          "10.0.2.37",
          "2a05:d018:1:a01::37",
        ],
        [AWS_LOAD_BALANCER_INTERFACE_PROPERTIES.subnets]: ["subnet-0bbb"],
        [AWS_LOAD_BALANCER_INTERFACE_PROPERTIES.isRead]: true,
      }),
    );
    expect(named(items, "shop").properties).toEqual(
      expect.objectContaining({
        [AWS_LOAD_BALANCER_INTERFACE_PROPERTIES.addresses]: ["10.0.1.91"],
        [AWS_LOAD_BALANCER_INTERFACE_PROPERTIES.isRead]: true,
      }),
    );
    expect(
      named(items, "i-0a1b2c3d4e5f60718").properties[
        AWS_LOAD_BALANCER_INTERFACE_PROPERTIES.isRead
      ],
    ).toBeUndefined();
  });

  test("a Region whose interfaces were not read says so on each load balancer, with none", () => {
    const { items, listedByItem } = loadBalancerItems();

    addAwsLoadBalancerInterfaceFacts({
      items,
      listedByItem,
      listing: UNREAD_LOAD_BALANCER_INTERFACES,
    });

    expect(named(items, "web").properties).toEqual(
      expect.objectContaining({
        [AWS_LOAD_BALANCER_INTERFACE_PROPERTIES.addresses]: [],
        [AWS_LOAD_BALANCER_INTERFACE_PROPERTIES.isRead]: false,
      }),
    );
  });
});

/*
 * An account's inventory, read through the fake as the connector reads it,
 * and each load balancer's record as Security Events reads it back.
 */
const connector: AwsCloudConnector = new AwsCloudConnector();

function keySettings(): CloudConnectionSettings {
  return {
    provider: CloudProvider.AWS,
    projectId: "11111111-1111-4111-8111-111111111111",
    config: {
      authMethod: CloudConnectionAuthMethod.AwsAccessKey,
      accessKeyId: "AKIAIOSFODNN7EXAMPLE",
    },
    secrets: { secretAccessKey: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY" },
  };
}

function cloudControl(resource: AwsListedResource): {
  Identifier: string;
  Properties: JSONObject;
} {
  return { Identifier: resource.identifier, Properties: resource.properties };
}

function stored(item: CloudInventoryItem): OwnLoadBalancerRecord & {
  where: string;
} {
  return {
    cloudResourceType: item.resource.resourceType,
    providerResourceId: item.resource.providerResourceId,
    name: item.displayName || item.resource.name,
    cloudProperties: item.properties,
    cloudEndpoints: item.endpoints,
    cloudRelationships: item.relationships,
    where: "Production AWS",
  };
}

const TARGET_GROUP_ARN: string = `arn:aws:elasticloadbalancing:${REGION}:${FAKE_ACCOUNT_ID}:targetgroup/ingress-ip/9d4a3f0b2c5e7f44`;

async function readAccount(data: {
  networkInterfaces?: Array<FakeNetworkInterface>;
  networkInterfaceError?: ReturnType<typeof ec2Error>;
}): Promise<{ fake: FakeAws; loadBalancers: Map<string, CloudInventoryItem> }> {
  const fake: FakeAws = createFakeAws({
    regions: {
      [REGION]: {
        metrics: [],
        resources: {
          "AWS::ElasticLoadBalancingV2::LoadBalancer": [
            cloudControl(
              listed(ALB_ARN, {
                LoadBalancerArn: ALB_ARN,
                LoadBalancerName: "web",
                Type: "application",
                Scheme: "internet-facing",
                DNSName: `web-1.${REGION}.elb.amazonaws.com`,
                Subnets: ["subnet-0aaa", "subnet-0bbb"],
              }),
            ),
            cloudControl(
              listed(NLB_ARN, {
                LoadBalancerArn: NLB_ARN,
                LoadBalancerName: "tcp-ingress",
                Type: "network",
                Scheme: "internet-facing",
                IpAddressType: "ipv4",
                DNSName: `tcp-ingress-1.elb.${REGION}.amazonaws.com`,
                Subnets: ["subnet-0aaa", "subnet-0bbb"],
              }),
            ),
          ],
          "AWS::ElasticLoadBalancingV2::TargetGroup": [
            cloudControl(
              listed(TARGET_GROUP_ARN, {
                TargetGroupArn: TARGET_GROUP_ARN,
                TargetGroupName: "ingress-ip",
                Protocol: "TCP",
                TargetType: "ip",
                LoadBalancerArns: [NLB_ARN],
              }),
            ),
          ],
          "AWS::EC2::Subnet": [
            cloudControl(
              listed("subnet-0aaa", {
                SubnetId: "subnet-0aaa",
                CidrBlock: "10.0.1.0/24",
                VpcId: "vpc-0abc",
              }),
            ),
            cloudControl(
              listed("subnet-0bbb", {
                SubnetId: "subnet-0bbb",
                CidrBlock: "10.0.2.0/24",
                VpcId: "vpc-0abc",
              }),
            ),
          ],
        },
        targetGroupAttributes: {
          [TARGET_GROUP_ARN]: [
            { Key: "preserve_client_ip.enabled", Value: "false" },
          ],
        },
        networkInterfaces: data.networkInterfaces,
        networkInterfaceError: data.networkInterfaceError,
      },
      "us-east-1": { metrics: [] },
    },
  });

  const result: CloudInventoryResult = await connector.readInventory(
    keySettings(),
    {
      transport: fake.transport,
      now: () => {
        return new Date("2026-11-29T12:07:00Z");
      },
      sleep: async () => {},
      state: {
        accounts: [FAKE_ACCOUNT_ID],
        activePairs: [`${REGION}|AWS/EC2`],
      },
      connectionId: "33333333-3333-4333-8333-333333333333",
      budget: new CloudReadBudget({ maxRequests: 1500, maxDurationMs: 60000 }),
    },
  );

  const loadBalancers: Map<string, CloudInventoryItem> = new Map();

  for (const item of result.items) {
    if (
      item.resource.resourceType === "AWS::ElasticLoadBalancingV2::LoadBalancer"
    ) {
      loadBalancers.set(item.displayName || item.resource.name, item);
    }
  }

  return { fake, loadBalancers };
}

// Each load balancer's interfaces in both of its subnets, as Elastic Load Balancing makes them.
const INTERFACES: Array<FakeNetworkInterface> = [
  networkInterface({
    description: "ELB app/web/8c3f2e9a1b4d6e33",
    subnetId: "subnet-0aaa",
    privateIpAddress: "10.0.1.57",
  }),
  networkInterface({
    description: "ELB app/web/8c3f2e9a1b4d6e33",
    subnetId: "subnet-0bbb",
    privateIpAddress: "10.0.2.57",
  }),
  networkInterface({
    description: "ELB net/tcp-ingress/50dc6c495c0c9188",
    subnetId: "subnet-0aaa",
    privateIpAddress: "10.0.1.37",
    interfaceType: "network_load_balancer",
  }),
  networkInterface({
    description: "ELB net/tcp-ingress/50dc6c495c0c9188",
    subnetId: "subnet-0bbb",
    privateIpAddress: "10.0.2.37",
    interfaceType: "network_load_balancer",
  }),
];

describe("an account's inventory, against a fake AWS", () => {
  test("lists the Region's load balancers' interfaces once, filtered to Elastic Load Balancing's own", async () => {
    const { fake } = await readAccount({ networkInterfaces: INTERFACES });

    expect(
      fake.networkInterfaceCalls.map(
        (call: { region: string; params: Record<string, string> }) => {
          return [call.region, call.params["Filter.1.Value.1"]];
        },
      ),
    ).toEqual([[REGION, "ELB *"]]);
  });

  test("an Application Load Balancer is its own private addresses' too, and says nothing is unread (#11492)", async () => {
    const { loadBalancers } = await readAccount({
      networkInterfaces: INTERFACES,
    });
    const reading: OwnLoadBalancerReading | null = readOwnLoadBalancer(
      stored(loadBalancers.get("web")!),
    );

    expect(reading).toEqual({
      kind: OwnLoadBalancerKind.AwsApplicationLoadBalancer,
      name: "web",
      addresses: ["10.0.1.57", "10.0.2.57"],
      hostNames: [`web-1.${REGION}.elb.amazonaws.com`],
    });
  });

  test("a Network Load Balancer that drops the client's address is never trusted by its own addresses, not its subnets (#11495)", async () => {
    const { loadBalancers } = await readAccount({
      networkInterfaces: INTERFACES,
    });
    const reading: PassOnLoadBalancerReading | null = readAwsPassOnLoadBalancer(
      stored(loadBalancers.get("tcp-ingress")!),
    );

    expect(reading).toEqual({
      kind: PassOnLoadBalancerKind.AwsNetworkLoadBalancer,
      name: "tcp-ingress",
      where: "Production AWS",
      reasons: [PassOnReason.ClientIpNotPreserved],
      targetGroups: ["ingress-ip"],
      ranges: ["10.0.1.37", "10.0.2.37"],
      areRangesIncomplete: false,
    });
  });

  test("a role that may not read them: the Application Load Balancer says its private addresses are unread, and the Network Load Balancer falls back to its subnets", async () => {
    const { fake, loadBalancers } = await readAccount({
      networkInterfaceError: ec2Error(403, "UnauthorizedOperation"),
    });

    expect(fake.networkInterfaceCalls).toHaveLength(1);
    expect(readOwnLoadBalancer(stored(loadBalancers.get("web")!))).toEqual(
      expect.objectContaining({
        addresses: [],
        arePrivateAddressesUnread: true,
      }),
    );
    expect(
      readAwsPassOnLoadBalancer(stored(loadBalancers.get("tcp-ingress")!)),
    ).toEqual(
      expect.objectContaining({
        ranges: ["10.0.1.0/24", "10.0.2.0/24"],
        areRangesIncomplete: false,
        areOwnAddressesUnread: true,
      }),
    );
  });

  test("a Network Load Balancer with an interface in only some of its subnets falls back to them all", async () => {
    const { loadBalancers } = await readAccount({
      networkInterfaces: INTERFACES.filter(
        (found: FakeNetworkInterface): boolean => {
          return found.privateIpAddress !== "10.0.2.37";
        },
      ),
    });

    expect(
      readAwsPassOnLoadBalancer(stored(loadBalancers.get("tcp-ingress")!)),
    ).toEqual(
      expect.objectContaining({
        ranges: ["10.0.1.0/24", "10.0.2.0/24"],
        areOwnAddressesUnread: true,
      }),
    );
  });

  test("a Region with no load balancer asks EC2 for nothing", async () => {
    const fake: FakeAws = createFakeAws({
      regions: {
        [REGION]: {
          metrics: [],
          resources: {
            "AWS::EC2::Subnet": [
              cloudControl(
                listed("subnet-0aaa", {
                  SubnetId: "subnet-0aaa",
                  CidrBlock: "10.0.1.0/24",
                }),
              ),
            ],
          },
          networkInterfaces: INTERFACES,
        },
        "us-east-1": { metrics: [] },
      },
    });

    await connector.readInventory(keySettings(), {
      transport: fake.transport,
      now: () => {
        return new Date("2026-11-29T12:07:00Z");
      },
      sleep: async () => {},
      state: {
        accounts: [FAKE_ACCOUNT_ID],
        activePairs: [`${REGION}|AWS/EC2`],
      },
      connectionId: "33333333-3333-4333-8333-333333333333",
      budget: new CloudReadBudget({ maxRequests: 1500, maxDurationMs: 60000 }),
    });

    expect(fake.networkInterfaceCalls).toEqual([]);
  });
});
