import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import {
  CloudRelationshipKind,
  CloudResourceRelationship,
  boundCloudRelationships,
  normalizeCloudEndpoints,
  normalizeCloudTags,
  pickCloudProperties,
  readCloudPath,
} from "../../../../Types/Cloud/CloudInventory";
import {
  AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE,
  AWS_CLOUDWATCH_DIMENSION_PREFIX,
  AWS_CLOUDWATCH_METRIC_NAME_PREFIX,
  CLOUD_ACCOUNT_ID_ATTRIBUTE,
  CLOUD_REGION_ATTRIBUTE,
  CloudMonitoredResource,
  CloudMonitoringSource,
  resolveCloudMonitoredResource,
} from "../../../../Types/Cloud/CloudMonitoredResource";
import { getAwsPartitionForRegion } from "../../../../Types/Cloud/CloudResourceCatalog";
import { JSONObject } from "../../../../Types/JSON";
import { withoutTrailingRun } from "../../../../Utils/TrailingRuns";
import { CloudInventoryItem } from "../CloudConnectorTypes";
import {
  AwsCloudControlListing,
  AwsCloudControlOptions,
  AwsListedResource,
} from "./AwsCloudControl";
import { listBeanstalkEnvironments } from "./AwsBeanstalkEnvironments";
import {
  GLOBAL_ACCELERATOR_REGION,
  listAppSyncApis,
  listCognitoUserPools,
  listGlobalAccelerators,
  listNetworkFirewalls,
  listSageMakerEndpoints,
  listWafWebAcls,
} from "./AwsServiceListings";
import { listClassicLoadBalancers } from "./AwsClassicLoadBalancers";
import { listEksClusters } from "./AwsEksClusters";
import {
  AWS_PRESERVE_CLIENT_IP_ATTRIBUTE,
  canTargetGroupDropClientIp,
} from "./AwsTargetGroupAttributes";
import {
  AwsLoadBalancerInterface,
  AwsLoadBalancerInterfaceListing,
  getElbV2InterfaceKey,
} from "./AwsLoadBalancerInterfaces";
import { AWS_LOAD_BALANCER_INTERFACE_PROPERTIES } from "../../../../Utils/SecurityEvent/OwnLoadBalancers";
import {
  AWS_PASS_ON_PROPERTIES,
  AwsClientIpPreservation,
} from "../../../../Utils/SecurityEvent/PassOnLoadBalancers";

/*
 * WHAT AN AWS ACCOUNT'S INVENTORY LISTS, AND HOW EACH RESOURCE BECOMES ONE
 * CLOUD RESOURCE.
 *
 * The inventory lists these CloudFormation types through Cloud Control
 * (AwsCloudControl) in every Region the account uses. Each listed resource
 * is given the identity its CloudWatch metrics give it - the namespace and
 * identity dimensions of CloudResourceCatalog's rule, run through the same
 * resolver ingest uses - so an EC2 instance the inventory lists and the
 * instance whose CPU the metrics read are one row, whichever came first.
 * A type with no CloudWatch metrics (a VPC) gets an identity of the same
 * shape from its id.
 *
 * Each type names the properties it keeps (pickCloudProperties: never a
 * path that can hold a secret - no Lambda environment, no instance user
 * data), its relationships and its endpoints.
 *
 * S3 buckets are not listed here: Cloud Control lists every bucket of the
 * account in every Region without saying where each lives, and a bucket's
 * identity is its Region's. Their daily storage metrics find them.
 */

export interface AwsInventoryContext {
  accountId: string;
  region: string;
}

export interface AwsInventoryType {
  // The CloudFormation type, as Cloud Control and CloudResourceCatalog spell it.
  type: string;
  // Listed once, in us-east-1, rather than in every Region (CloudFront).
  isGlobal?: boolean | undefined;
  /*
   * The Region a global type's resources and their metrics live in, when
   * it is not the Region it is listed from: Global Accelerator answers, and
   * publishes its metrics, in US West (Oregon) alone. A partition without
   * that Region lists none.
   */
  metricsRegion?: string | undefined;
  /*
   * The CloudWatch namespace whose identity rule the type's resources
   * share, and their identity dimensions read from what was listed. Absent
   * for a type with no metrics, which is identified by inventoryId.
   */
  metrics?:
    | {
        namespace: (listed: AwsListedResource) => string;
        dimensions: (
          listed: AwsListedResource,
          context: AwsInventoryContext,
        ) => Record<string, string> | null;
      }
    | undefined;
  /*
   * A type with no metrics: its id, the identity dimension it is named
   * under ("VpcId") and its ARN. The id is what Cloud Control lists it by,
   * unless `id` reads it from what was listed: an Elastic IP is listed by
   * its address and its allocation together.
   */
  inventoryId?:
    | {
        dimension: string;
        id?: ((listed: AwsListedResource) => string) | undefined;
        arn: (id: string, context: AwsInventoryContext) => string;
      }
    | undefined;
  // What it is called, when not its identity: an instance's Name tag is read first.
  name?: ((listed: AwsListedResource) => string) | undefined;
  // The dotted property paths it keeps (pickCloudProperties).
  properties: ReadonlyArray<string>;
  /*
   * Properties worked out from what was listed, kept beside it when
   * `properties` names them: a security group's rules as one line each.
   */
  derivedProperties?: ((listed: AwsListedResource) => JSONObject) | undefined;
  relationships?:
    | ((
        listed: AwsListedResource,
        context: AwsInventoryContext,
      ) => Array<CloudResourceRelationship>)
    | undefined;
  endpoints?:
    | ((
        listed: AwsListedResource,
        context: AwsInventoryContext,
      ) => Array<unknown>)
    | undefined;
  /*
   * Listed inside each resource of another type: an ECS service inside its
   * cluster. The parent's ResourceModel for Cloud Control.
   */
  parent?:
    | {
        type: string;
        model: (parent: AwsListedResource) => JSONObject | null;
      }
    | undefined;
  /*
   * Listed for the relationships it gives other resources, never a row of
   * its own: a target group joins a load balancer to what it sends to.
   */
  isPlumbing?: boolean | undefined;
  /*
   * Listed by the service's own API rather than Cloud Control, for a type
   * Cloud Control lists without what names it (an Elastic Beanstalk
   * environment's ARN).
   */
  lister?:
    | ((options: AwsCloudControlOptions) => Promise<AwsCloudControlListing>)
    | undefined;
  /*
   * A refusal to list it is no warning: a role set up before the type was
   * listed may not read it, and its connection reads everything else as it
   * did. The type is not listed in full then, so nothing of it is archived.
   */
  quietWhenRefused?: boolean | undefined;
}

// An App Runner service's id: the last part of its ARN.
const APP_RUNNER_SERVICE_ID_PATTERN: RegExp = /^[0-9a-f]{32}$/;

// Text at a dotted path, "" when it is not text.
export function textAt(source: JSONObject, path: string): string {
  const value: unknown = readCloudPath(source, path);

  if (typeof value === "string") {
    return value.trim();
  }

  if (typeof value === "number") {
    return String(value);
  }

  return "";
}

// Every text value of a list (or a single value) at a dotted path.
export function textsAt(source: JSONObject, path: string): Array<string> {
  const value: unknown = readCloudPath(source, path);
  const values: Array<unknown> = Array.isArray(value) ? value : [value];

  return values
    .map((item: unknown): string => {
      return typeof item === "string" ? item.trim() : "";
    })
    .filter((item: string): boolean => {
      return item.length > 0;
    });
}

// `arn:aws:ecs:us-east-1:123:cluster/orders` -> `orders`.
export function arnResourceName(arn: string): string {
  const slash: number = arn.lastIndexOf("/");
  const colon: number = arn.lastIndexOf(":");
  const cut: number = Math.max(slash, colon);

  return cut >= 0 && cut < arn.length - 1 ? arn.slice(cut + 1) : arn;
}

function arnOf(
  context: AwsInventoryContext,
  service: string,
  resource: string,
): string {
  return `arn:${getAwsPartitionForRegion(context.region)}:${service}:${context.region}:${context.accountId}:${resource}`;
}

function relations(
  kind: CloudRelationshipKind,
  targets: Array<string>,
  targetType?: string,
): Array<CloudResourceRelationship> {
  return targets.map((target: string): CloudResourceRelationship => {
    return { kind, target, targetType };
  });
}

const SUBNET: string = "AWS::EC2::Subnet";
const VPC: string = "AWS::EC2::VPC";
const SECURITY_GROUP: string = "AWS::EC2::SecurityGroup";
const INSTANCE: string = "AWS::EC2::Instance";
export const EKS_CLUSTER: string = "AWS::EKS::Cluster";
export const ELASTIC_IP: string = "AWS::EC2::EIP";
export const NAT_GATEWAY: string = "AWS::EC2::NatGateway";

// An Elastic IP's allocation id: "eipalloc-" and hexadecimal digits.
const ALLOCATION_ID_PREFIX: string = "eipalloc-";

/*
 * Cloud Control lists an Elastic IP by its address and its allocation
 * together ("203.0.113.25|eipalloc-0abc"): each read from its properties
 * first, else from that identifier.
 */
function elasticIpParts(listed: AwsListedResource): {
  publicIp: string;
  allocationId: string;
} {
  const parts: Array<string> = listed.identifier
    .split("|")
    .map((part: string): string => {
      return part.trim();
    });

  return {
    publicIp:
      textAt(listed.properties, "PublicIp") ||
      parts.find((part: string): boolean => {
        return Boolean(part) && !part.startsWith(ALLOCATION_ID_PREFIX);
      }) ||
      "",
    allocationId:
      textAt(listed.properties, "AllocationId") ||
      parts.find((part: string): boolean => {
        return part.startsWith(ALLOCATION_ID_PREFIX);
      }) ||
      "",
  };
}

export function getElasticIpAddress(listed: AwsListedResource): string {
  return elasticIpParts(listed).publicIp;
}

// An Elastic IP's allocation id, else its address (an EC2-Classic address has no allocation).
export function getElasticIpAllocationId(listed: AwsListedResource): string {
  const parts: { publicIp: string; allocationId: string } =
    elasticIpParts(listed);

  return parts.allocationId || parts.publicIp;
}

/*
 * The Elastic IPs a NAT gateway sends its traffic from, by allocation: its
 * own (AllocationId), its secondary ones, and a regional NAT gateway's in
 * each Availability Zone.
 */
export function getNatGatewayAllocationIds(
  properties: JSONObject,
): Array<string> {
  const zones: unknown = properties["AvailabilityZoneAddresses"];

  return Array.from(
    new Set<string>([
      ...textsAt(properties, "AllocationId"),
      ...textsAt(properties, "SecondaryAllocationIds"),
      ...(Array.isArray(zones) ? zones : []).flatMap(
        (zone: unknown): Array<string> => {
          return zone && typeof zone === "object"
            ? textsAt(zone as JSONObject, "AllocationIds")
            : [];
        },
      ),
    ]),
  );
}

// The tag keys EKS puts on the instances of a cluster's node groups.
const EKS_CLUSTER_NAME_TAGS: ReadonlyArray<string> = [
  "eks:cluster-name",
  "aws:eks:cluster-name",
];
const KUBERNETES_CLUSTER_TAG_PREFIX: string = "kubernetes.io/cluster/";

/*
 * The EKS cluster an instance or an Auto Scaling group is a node of, from
 * the tags EKS gives a node group's instances and groups: eks:cluster-name
 * (aws:eks:cluster-name), or kubernetes.io/cluster/<name> = owned | shared,
 * which a self-managed node group and Karpenter write. One name, or none
 * when the tags name none or disagree. A cluster is named by its ARN,
 * which is the instance's Region's.
 */
export function getEksClusterOfNode(
  tags: Record<string, string>,
  context: AwsInventoryContext,
): string {
  const names: Array<string> = [];

  const add: (name: string) => void = (name: string): void => {
    const trimmed: string = name.trim();

    if (trimmed && !names.includes(trimmed)) {
      names.push(trimmed);
    }
  };

  for (const key of EKS_CLUSTER_NAME_TAGS) {
    if (tags[key]) {
      add(tags[key]!);
    }
  }

  for (const key of Object.keys(tags)) {
    const value: string = (tags[key] || "").trim().toLowerCase();

    if (
      key.startsWith(KUBERNETES_CLUSTER_TAG_PREFIX) &&
      (value === "owned" || value === "shared")
    ) {
      add(key.slice(KUBERNETES_CLUSTER_TAG_PREFIX.length));
    }
  }

  return names.length === 1 ? arnOf(context, "eks", `cluster/${names[0]}`) : "";
}

function partOfEksCluster(
  listed: AwsListedResource,
  context: AwsInventoryContext,
): Array<CloudResourceRelationship> {
  const cluster: string = getEksClusterOfNode(
    normalizeCloudTags(listed.properties["Tags"]),
    context,
  );

  return cluster
    ? [
        {
          kind: CloudRelationshipKind.PartOf,
          target: cluster,
          targetType: EKS_CLUSTER,
        },
      ]
    : [];
}

function inSubnets(
  props: JSONObject,
  path: string,
): Array<CloudResourceRelationship> {
  return relations(CloudRelationshipKind.RunsIn, textsAt(props, path), SUBNET);
}

function guardedBy(
  props: JSONObject,
  path: string,
): Array<CloudResourceRelationship> {
  return relations(
    CloudRelationshipKind.ProtectedBy,
    textsAt(props, path),
    SECURITY_GROUP,
  );
}

// What a subnet or a security group is in: its VPC.
function inVpc(props: JSONObject): Array<CloudResourceRelationship> {
  return relations(CloudRelationshipKind.RunsIn, textsAt(props, "VpcId"), VPC);
}

/*
 * A security group's rules, one line each, as the console reads them:
 * "tcp:443 from 0.0.0.0/0", "all from sg-0abc", "udp:53 to 10.0.0.0/8".
 * Protocol "-1" is every protocol, and a port range is "from-to". `peer`
 * is "from" for the inbound rules and "to" for the outbound ones.
 */
export function securityGroupRules(
  rules: unknown,
  peer: "from" | "to",
): Array<string> {
  const prefix: string = peer === "from" ? "Source" : "Destination";
  const lines: Array<string> = [];

  for (const rule of Array.isArray(rules) ? rules : []) {
    if (!rule || typeof rule !== "object" || Array.isArray(rule)) {
      continue;
    }

    const props: JSONObject = rule as JSONObject;
    const rawProtocol: string = textAt(props, "IpProtocol").toLowerCase();
    const protocol: string =
      rawProtocol === "-1" || rawProtocol === "" ? "all" : rawProtocol;
    const from: string = textAt(props, "FromPort");
    const to: string = textAt(props, "ToPort");
    let ports: string = "";

    if (protocol !== "all" && from && from !== "-1") {
      ports = to && to !== from ? `${from}-${to}` : from;
    }

    const peers: Array<string> = [];

    for (const value of [
      textAt(props, "CidrIp"),
      textAt(props, "CidrIpv6"),
      textAt(props, `${prefix}SecurityGroupId`),
      textAt(props, `${prefix}PrefixListId`),
    ]) {
      if (value && !peers.includes(value)) {
        peers.push(value);
      }
    }

    const what: string = ports ? `${protocol}:${ports}` : protocol;

    lines.push(peers.length > 0 ? `${what} ${peer} ${peers.join(", ")}` : what);
  }

  return lines;
}

/*
 * `subnet-a,subnet-b` (an Auto Scaling group's VPCZoneIdentifier as a
 * string) or a list: the subnets either way.
 */
function splitIds(values: Array<string>): Array<string> {
  return values
    .flatMap((value: string): Array<string> => {
      return value.split(",");
    })
    .map((value: string): string => {
      return value.trim();
    })
    .filter((value: string): boolean => {
      return value.length > 0;
    });
}

const SLASH_CODE: number = "/".charCodeAt(0);

// An SQS queue URL's last segment is its name.
function queueNameOf(listed: AwsListedResource): string {
  return (
    textAt(listed.properties, "QueueName") ||
    arnResourceName(
      withoutTrailingRun(listed.identifier, (code: number): boolean => {
        return code === SLASH_CODE;
      }),
    )
  );
}

/*
 * A redrive policy as CloudFormation describes it: an object, or a JSON
 * document in a string.
 */
function deadLetterTargetOf(props: JSONObject): string {
  const raw: unknown = props["RedrivePolicy"];

  if (raw && typeof raw === "object" && !Array.isArray(raw)) {
    return textAt(raw as JSONObject, "deadLetterTargetArn");
  }

  if (typeof raw === "string" && raw.trim().startsWith("{")) {
    try {
      const parsed: unknown = JSON.parse(raw);

      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        return textAt(parsed as JSONObject, "deadLetterTargetArn");
      }
    } catch {
      return "";
    }
  }

  return "";
}

// The namespace of a load balancer's metrics, by its type.
function elbV2Namespace(listed: AwsListedResource): string {
  const type: string = textAt(listed.properties, "Type").toLowerCase();

  if (type === "network") {
    return "AWS/NetworkELB";
  }

  if (type === "gateway") {
    return "AWS/GatewayELB";
  }

  return "AWS/ApplicationELB";
}

// `arn:...:loadbalancer/app/checkout/50dc...` -> `app/checkout/50dc...`.
export function elbV2Dimension(arn: string): string {
  const marker: string = ":loadbalancer/";
  const index: number = arn.indexOf(marker);

  return index >= 0 ? arn.slice(index + marker.length) : "";
}

export const AWS_INVENTORY_TYPES: ReadonlyArray<AwsInventoryType> = [
  {
    type: "AWS::EC2::Instance",
    metrics: {
      namespace: () => {
        return "AWS/EC2";
      },
      dimensions: (listed: AwsListedResource) => {
        return { InstanceId: listed.identifier };
      },
    },
    properties: [
      "InstanceType",
      "State.Name",
      "AvailabilityZone",
      "ImageId",
      "Platform",
      "VpcId",
      "SubnetId",
      "PrivateIpAddress",
      "PublicIp",
      "PrivateDnsName",
      "PublicDnsName",
      "Monitoring",
      "SecurityGroupIds",
    ],
    relationships: (
      listed: AwsListedResource,
      context: AwsInventoryContext,
    ) => {
      return [
        ...inSubnets(listed.properties, "SubnetId"),
        ...relations(
          CloudRelationshipKind.RunsIn,
          textsAt(listed.properties, "VpcId"),
          VPC,
        ),
        ...guardedBy(listed.properties, "SecurityGroupIds"),
        // A node of an EKS cluster's node group (#9375).
        ...partOfEksCluster(listed, context),
      ];
    },
    endpoints: (listed: AwsListedResource) => {
      return [
        listed.properties["PublicDnsName"],
        listed.properties["PublicIp"],
        listed.properties["PrivateDnsName"],
        listed.properties["PrivateIpAddress"],
      ];
    },
  },
  {
    type: "AWS::EC2::Volume",
    metrics: {
      namespace: () => {
        return "AWS/EBS";
      },
      dimensions: (listed: AwsListedResource) => {
        return { VolumeId: listed.identifier };
      },
    },
    properties: [
      "Size",
      "VolumeType",
      "Iops",
      "Throughput",
      "AvailabilityZone",
      "Encrypted",
    ],
  },
  {
    type: "AWS::EC2::VPC",
    inventoryId: {
      dimension: "VpcId",
      arn: (id: string, context: AwsInventoryContext) => {
        return arnOf(context, "ec2", `vpc/${id}`);
      },
    },
    properties: ["CidrBlock", "InstanceTenancy", "EnableDnsSupport"],
  },
  /*
   * A subnet and a security group publish no metrics: each is identified
   * by its id, the way an instance, a load balancer, a function or a
   * database names it, so what they name resolves to them (#9375). A role
   * set up before they were listed may not read them (ec2:DescribeSubnets,
   * ec2:DescribeSecurityGroups): it reads everything else as it did.
   */
  {
    type: SUBNET,
    inventoryId: {
      dimension: "SubnetId",
      arn: (id: string, context: AwsInventoryContext) => {
        return arnOf(context, "ec2", `subnet/${id}`);
      },
    },
    properties: [
      "CidrBlock",
      "Ipv6CidrBlocks",
      "AvailabilityZone",
      "AvailabilityZoneId",
      "MapPublicIpOnLaunch",
      "VpcId",
    ],
    relationships: (listed: AwsListedResource) => {
      return inVpc(listed.properties);
    },
    quietWhenRefused: true,
  },
  {
    type: SECURITY_GROUP,
    inventoryId: {
      dimension: "GroupId",
      arn: (id: string, context: AwsInventoryContext) => {
        return arnOf(context, "ec2", `security-group/${id}`);
      },
    },
    name: (listed: AwsListedResource) => {
      return textAt(listed.properties, "GroupName");
    },
    properties: [
      "GroupName",
      "GroupDescription",
      "VpcId",
      "inbound",
      "outbound",
    ],
    derivedProperties: (listed: AwsListedResource): JSONObject => {
      return {
        inbound: securityGroupRules(
          listed.properties["SecurityGroupIngress"],
          "from",
        ),
        outbound: securityGroupRules(
          listed.properties["SecurityGroupEgress"],
          "to",
        ),
      };
    },
    relationships: (listed: AwsListedResource) => {
      return inVpc(listed.properties);
    },
    quietWhenRefused: true,
  },
  /*
   * An Elastic IP (#10504): a static public address of the account's - an
   * instance's, a NAT gateway's, a load balancer's own. The project's own
   * traffic comes from it, so the blocklist never blocks it: its address is
   * an endpoint, which the protected addresses read. Listed before NAT
   * gateways, whose public addresses are their Elastic IPs
   * (addAwsNatGatewayAddresses). A role set up before may not list it
   * (ec2:DescribeAddresses): it lists everything else as it did.
   */
  {
    type: ELASTIC_IP,
    inventoryId: {
      dimension: "AllocationId",
      id: getElasticIpAllocationId,
      arn: (id: string, context: AwsInventoryContext) => {
        return arnOf(context, "ec2", `elastic-ip/${id}`);
      },
    },
    name: getElasticIpAddress,
    properties: [
      "PublicIp",
      "AllocationId",
      "Domain",
      "InstanceId",
      "NetworkBorderGroup",
      "PublicIpv4Pool",
    ],
    endpoints: (listed: AwsListedResource) => {
      return [getElasticIpAddress(listed)];
    },
    quietWhenRefused: true,
  },
  {
    type: NAT_GATEWAY,
    metrics: {
      namespace: () => {
        return "AWS/NATGateway";
      },
      dimensions: (listed: AwsListedResource) => {
        return { NatGatewayId: listed.identifier };
      },
    },
    properties: [
      "ConnectivityType",
      "SubnetId",
      "VpcId",
      "AllocationId",
      "SecondaryAllocationIds",
      "PublicIps",
    ],
    relationships: (listed: AwsListedResource) => {
      return inSubnets(listed.properties, "SubnetId");
    },
  },
  {
    type: "AWS::AutoScaling::AutoScalingGroup",
    metrics: {
      namespace: () => {
        return "AWS/AutoScaling";
      },
      dimensions: (listed: AwsListedResource) => {
        return { AutoScalingGroupName: listed.identifier };
      },
    },
    properties: [
      "MinSize",
      "MaxSize",
      "DesiredCapacity",
      "HealthCheckType",
      "HealthCheckGracePeriod",
      "AvailabilityZones",
      "LaunchTemplate.LaunchTemplateName",
      "LaunchTemplate.Version",
      "TargetGroupARNs",
    ],
    relationships: (
      listed: AwsListedResource,
      context: AwsInventoryContext,
    ) => {
      return [
        ...relations(
          CloudRelationshipKind.RunsIn,
          splitIds(textsAt(listed.properties, "VPCZoneIdentifier")),
          SUBNET,
        ),
        // An EKS node group's Auto Scaling group (#9375).
        ...partOfEksCluster(listed, context),
      ];
    },
  },
  {
    type: "AWS::ElasticLoadBalancingV2::LoadBalancer",
    metrics: {
      namespace: elbV2Namespace,
      dimensions: (listed: AwsListedResource) => {
        const dimension: string = elbV2Dimension(listed.identifier);
        return dimension ? { LoadBalancer: dimension } : null;
      },
    },
    name: (listed: AwsListedResource) => {
      return textAt(listed.properties, "LoadBalancerName");
    },
    properties: [
      "Type",
      "Scheme",
      "DNSName",
      "IpAddressType",
      "LoadBalancerName",
      "SecurityGroups",
      "Subnets",
    ],
    relationships: (listed: AwsListedResource) => {
      return [
        ...inSubnets(listed.properties, "Subnets"),
        ...guardedBy(listed.properties, "SecurityGroups"),
      ];
    },
    endpoints: (listed: AwsListedResource) => {
      return [listed.properties["DNSName"]];
    },
  },
  {
    type: "AWS::ElasticLoadBalancingV2::TargetGroup",
    isPlumbing: true,
    properties: [],
  },
  /*
   * A classic load balancer (#9375): listed by Elastic Load Balancing's own
   * API, as Cloud Control lists none, under the LoadBalancerName its AWS/ELB
   * metrics name it by. It sends traffic to the instances registered with
   * it, runs in its subnets and VPC, and is guarded by its security groups.
   */
  {
    type: "AWS::ElasticLoadBalancing::LoadBalancer",
    lister: listClassicLoadBalancers,
    metrics: {
      namespace: () => {
        return "AWS/ELB";
      },
      dimensions: (listed: AwsListedResource) => {
        return listed.identifier
          ? { LoadBalancerName: listed.identifier }
          : null;
      },
    },
    name: (listed: AwsListedResource) => {
      return textAt(listed.properties, "LoadBalancerName");
    },
    properties: [
      "Scheme",
      "DNSName",
      "VpcId",
      "AvailabilityZones",
      "Subnets",
      "SecurityGroups",
      "Listeners",
      "HealthCheck.Target",
    ],
    relationships: (
      listed: AwsListedResource,
      context: AwsInventoryContext,
    ) => {
      return [
        ...inSubnets(listed.properties, "Subnets"),
        ...relations(
          CloudRelationshipKind.RunsIn,
          textsAt(listed.properties, "VpcId"),
          VPC,
        ),
        ...guardedBy(listed.properties, "SecurityGroups"),
        ...relations(
          CloudRelationshipKind.RoutesTo,
          textsAt(listed.properties, "Instances").map((id: string): string => {
            return arnOf(context, "ec2", `instance/${id}`);
          }),
          INSTANCE,
        ),
      ];
    },
    endpoints: (listed: AwsListedResource) => {
      return [listed.properties["DNSName"]];
    },
    quietWhenRefused: true,
  },
  {
    type: "AWS::ECS::Cluster",
    metrics: {
      namespace: () => {
        return "AWS/ECS";
      },
      dimensions: (listed: AwsListedResource) => {
        const name: string =
          textAt(listed.properties, "ClusterName") ||
          arnResourceName(listed.identifier);
        return name ? { ClusterName: name } : null;
      },
    },
    properties: ["ClusterName", "Arn", "CapacityProviders"],
  },
  {
    type: "AWS::ECS::Service",
    parent: {
      type: "AWS::ECS::Cluster",
      model: (parent: AwsListedResource) => {
        const arn: string = textAt(parent.properties, "Arn");
        return arn ? { Cluster: arn } : null;
      },
    },
    metrics: {
      namespace: () => {
        return "AWS/ECS";
      },
      dimensions: (listed: AwsListedResource) => {
        const cluster: string = arnResourceName(
          textAt(listed.properties, "Cluster"),
        );
        const service: string =
          textAt(listed.properties, "ServiceName") ||
          arnResourceName(textAt(listed.properties, "ServiceArn"));
        return cluster && service
          ? { ClusterName: cluster, ServiceName: service }
          : null;
      },
    },
    name: (listed: AwsListedResource) => {
      return textAt(listed.properties, "ServiceName");
    },
    properties: [
      "ServiceName",
      "ServiceArn",
      "Cluster",
      "DesiredCount",
      "LaunchType",
      "SchedulingStrategy",
      "TaskDefinition",
      "PlatformVersion",
      "DeploymentConfiguration.MinimumHealthyPercent",
      "DeploymentConfiguration.MaximumPercent",
    ],
    relationships: (listed: AwsListedResource) => {
      return [
        ...relations(
          CloudRelationshipKind.PartOf,
          textsAt(listed.properties, "Cluster"),
          "AWS::ECS::Cluster",
        ),
        ...inSubnets(
          listed.properties,
          "NetworkConfiguration.AwsvpcConfiguration.Subnets",
        ),
        ...guardedBy(
          listed.properties,
          "NetworkConfiguration.AwsvpcConfiguration.SecurityGroups",
        ),
      ];
    },
  },
  /*
   * An EKS cluster (#9375): listed by EKS's own API, which says what it
   * runs in. Its Kubernetes metrics are the Kubernetes product's, so it is
   * listed only, as a GKE cluster is. The instances and Auto Scaling groups
   * of its node groups are part of it (getEksClusterOfNode).
   */
  {
    type: EKS_CLUSTER,
    lister: listEksClusters,
    inventoryId: {
      dimension: "ClusterName",
      arn: (id: string, context: AwsInventoryContext) => {
        return arnOf(context, "eks", `cluster/${id}`);
      },
    },
    properties: [
      "Version",
      "Status",
      "PlatformVersion",
      "Endpoint",
      "ResourcesVpcConfig.VpcId",
      "ResourcesVpcConfig.SubnetIds",
      "ResourcesVpcConfig.SecurityGroupIds",
      "ResourcesVpcConfig.ClusterSecurityGroupId",
      "ResourcesVpcConfig.EndpointPublicAccess",
      "ResourcesVpcConfig.EndpointPrivateAccess",
      "KubernetesNetworkConfig.ServiceIpv4Cidr",
      "KubernetesNetworkConfig.IpFamily",
    ],
    relationships: (listed: AwsListedResource) => {
      return [
        ...inSubnets(listed.properties, "ResourcesVpcConfig.SubnetIds"),
        ...relations(
          CloudRelationshipKind.RunsIn,
          textsAt(listed.properties, "ResourcesVpcConfig.VpcId"),
          VPC,
        ),
        ...guardedBy(listed.properties, "ResourcesVpcConfig.SecurityGroupIds"),
        ...guardedBy(
          listed.properties,
          "ResourcesVpcConfig.ClusterSecurityGroupId",
        ),
      ];
    },
    endpoints: (listed: AwsListedResource) => {
      return [listed.properties["Endpoint"]];
    },
    quietWhenRefused: true,
  },
  {
    type: "AWS::Lambda::Function",
    metrics: {
      namespace: () => {
        return "AWS/Lambda";
      },
      dimensions: (listed: AwsListedResource) => {
        return { FunctionName: listed.identifier };
      },
    },
    // Never Environment or Code: either can hold a secret.
    properties: [
      "Arn",
      "Runtime",
      "MemorySize",
      "Timeout",
      "Handler",
      "Architectures",
      "PackageType",
      "EphemeralStorage.Size",
      "VpcConfig.SubnetIds",
      "VpcConfig.SecurityGroupIds",
    ],
    relationships: (listed: AwsListedResource) => {
      return [
        ...inSubnets(listed.properties, "VpcConfig.SubnetIds"),
        ...guardedBy(listed.properties, "VpcConfig.SecurityGroupIds"),
      ];
    },
  },
  {
    type: "AWS::RDS::DBInstance",
    metrics: {
      namespace: () => {
        return "AWS/RDS";
      },
      dimensions: (listed: AwsListedResource) => {
        return { DBInstanceIdentifier: listed.identifier };
      },
    },
    /*
     * Never MasterUserPassword or a connection string. Its class, engine
     * and parameter group's name say its connection limit
     * (RdsConnectionLimits): the group's name only, never its values.
     */
    properties: [
      "DBInstanceClass",
      "Engine",
      "EngineVersion",
      "DBParameterGroupName",
      "MultiAZ",
      "AllocatedStorage",
      "StorageType",
      "Iops",
      "StorageEncrypted",
      "Endpoint.Address",
      "Endpoint.Port",
      "DBClusterIdentifier",
      "DBSubnetGroupName",
      "AvailabilityZone",
      "PubliclyAccessible",
      "DeletionProtection",
      "BackupRetentionPeriod",
      "DBInstanceArn",
    ],
    relationships: (
      listed: AwsListedResource,
      context: AwsInventoryContext,
    ) => {
      const cluster: string = textAt(listed.properties, "DBClusterIdentifier");

      return [
        ...(cluster
          ? relations(
              CloudRelationshipKind.PartOf,
              [arnOf(context, "rds", `cluster:${cluster}`)],
              "AWS::RDS::DBCluster",
            )
          : []),
        ...relations(
          CloudRelationshipKind.ProtectedBy,
          textsAt(listed.properties, "VPCSecurityGroups"),
          SECURITY_GROUP,
        ),
      ];
    },
    endpoints: (listed: AwsListedResource) => {
      return [readCloudPath(listed.properties, "Endpoint.Address")];
    },
  },
  {
    type: "AWS::RDS::DBCluster",
    metrics: {
      namespace: () => {
        return "AWS/RDS";
      },
      dimensions: (listed: AwsListedResource) => {
        return { DBClusterIdentifier: listed.identifier };
      },
    },
    properties: [
      "Engine",
      "EngineVersion",
      "EngineMode",
      "Endpoint.Address",
      "Endpoint.Port",
      "ReadEndpoint.Address",
      "DBSubnetGroupName",
      "StorageEncrypted",
      "DeletionProtection",
      "ServerlessV2ScalingConfiguration.MinCapacity",
      "ServerlessV2ScalingConfiguration.MaxCapacity",
      "DBClusterArn",
    ],
    relationships: (listed: AwsListedResource) => {
      return guardedBy(listed.properties, "VpcSecurityGroupIds");
    },
    endpoints: (listed: AwsListedResource) => {
      return [
        readCloudPath(listed.properties, "Endpoint.Address"),
        readCloudPath(listed.properties, "ReadEndpoint.Address"),
      ];
    },
  },
  {
    type: "AWS::ElastiCache::ReplicationGroup",
    metrics: {
      namespace: () => {
        return "AWS/ElastiCache";
      },
      dimensions: (listed: AwsListedResource) => {
        return { ReplicationGroupId: listed.identifier };
      },
    },
    // Never AuthToken.
    properties: [
      "CacheNodeType",
      "Engine",
      "EngineVersion",
      "NumCacheClusters",
      "NumNodeGroups",
      "AutomaticFailoverEnabled",
      "MultiAZEnabled",
      "TransitEncryptionEnabled",
      "AtRestEncryptionEnabled",
      "PrimaryEndPoint.Address",
      "ConfigurationEndPoint.Address",
      "ReaderEndPoint.Address",
    ],
    relationships: (listed: AwsListedResource) => {
      return guardedBy(listed.properties, "SecurityGroupIds");
    },
    endpoints: (listed: AwsListedResource) => {
      return [
        readCloudPath(listed.properties, "PrimaryEndPoint.Address"),
        readCloudPath(listed.properties, "ConfigurationEndPoint.Address"),
        readCloudPath(listed.properties, "ReaderEndPoint.Address"),
      ];
    },
  },
  {
    type: "AWS::SQS::Queue",
    metrics: {
      namespace: () => {
        return "AWS/SQS";
      },
      dimensions: (listed: AwsListedResource) => {
        const name: string = queueNameOf(listed);
        return name ? { QueueName: name } : null;
      },
    },
    name: queueNameOf,
    properties: [
      "Arn",
      "FifoQueue",
      "VisibilityTimeout",
      "MessageRetentionPeriod",
      "DelaySeconds",
      "MaximumMessageSize",
      "SqsManagedSseEnabled",
    ],
    relationships: (listed: AwsListedResource) => {
      const target: string = deadLetterTargetOf(listed.properties);

      return target
        ? relations(
            CloudRelationshipKind.DeadLettersTo,
            [target],
            "AWS::SQS::Queue",
          )
        : [];
    },
  },
  {
    type: "AWS::SNS::Topic",
    metrics: {
      namespace: () => {
        return "AWS/SNS";
      },
      dimensions: (listed: AwsListedResource) => {
        const name: string =
          textAt(listed.properties, "TopicName") ||
          arnResourceName(listed.identifier);
        return name ? { TopicName: name } : null;
      },
    },
    properties: ["TopicName", "TopicArn", "FifoTopic"],
    relationships: (listed: AwsListedResource) => {
      const subscriptions: unknown = listed.properties["Subscription"];

      if (!Array.isArray(subscriptions)) {
        return [];
      }

      // Only subscribers that are AWS resources: a queue, a function.
      return relations(
        CloudRelationshipKind.RoutesTo,
        subscriptions
          .map((subscription: unknown): string => {
            return subscription &&
              typeof subscription === "object" &&
              !Array.isArray(subscription)
              ? textAt(subscription as JSONObject, "Endpoint")
              : "";
          })
          .filter((endpoint: string): boolean => {
            return endpoint.startsWith("arn:");
          }),
      );
    },
  },
  {
    type: "AWS::DynamoDB::Table",
    metrics: {
      namespace: () => {
        return "AWS/DynamoDB";
      },
      dimensions: (listed: AwsListedResource) => {
        return { TableName: listed.identifier };
      },
    },
    properties: [
      "Arn",
      "BillingMode",
      "TableClass",
      "ProvisionedThroughput.ReadCapacityUnits",
      "ProvisionedThroughput.WriteCapacityUnits",
      "StreamSpecification.StreamViewType",
      "PointInTimeRecoverySpecification.PointInTimeRecoveryEnabled",
      "DeletionProtectionEnabled",
    ],
  },
  {
    type: "AWS::Kinesis::Stream",
    metrics: {
      namespace: () => {
        return "AWS/Kinesis";
      },
      dimensions: (listed: AwsListedResource) => {
        return { StreamName: listed.identifier };
      },
    },
    properties: [
      "Arn",
      "ShardCount",
      "RetentionPeriodHours",
      "StreamModeDetails.StreamMode",
    ],
  },
  {
    type: "AWS::StepFunctions::StateMachine",
    metrics: {
      namespace: () => {
        return "AWS/States";
      },
      dimensions: (listed: AwsListedResource) => {
        return { StateMachineArn: listed.identifier };
      },
    },
    name: (listed: AwsListedResource) => {
      return (
        textAt(listed.properties, "StateMachineName") ||
        arnResourceName(listed.identifier)
      );
    },
    properties: ["StateMachineName", "StateMachineType"],
  },
  {
    type: "AWS::ApiGateway::RestApi",
    metrics: {
      namespace: () => {
        return "AWS/ApiGateway";
      },
      // REST APIs report their metrics under their name, not their id.
      dimensions: (listed: AwsListedResource) => {
        const name: string = textAt(listed.properties, "Name");
        return name ? { ApiName: name } : null;
      },
    },
    properties: ["Name", "RestApiId", "EndpointConfiguration.Types"],
    endpoints: (listed: AwsListedResource, context: AwsInventoryContext) => {
      return [
        `${listed.identifier}.execute-api.${context.region}.amazonaws.com`,
      ];
    },
  },
  {
    type: "AWS::ApiGatewayV2::Api",
    metrics: {
      namespace: () => {
        return "AWS/ApiGateway";
      },
      dimensions: (listed: AwsListedResource) => {
        return { ApiId: listed.identifier };
      },
    },
    name: (listed: AwsListedResource) => {
      return textAt(listed.properties, "Name");
    },
    properties: ["Name", "ProtocolType", "ApiEndpoint"],
    endpoints: (listed: AwsListedResource) => {
      return [listed.properties["ApiEndpoint"]];
    },
  },
  {
    type: "AWS::CloudFront::Distribution",
    isGlobal: true,
    metrics: {
      namespace: () => {
        return "AWS/CloudFront";
      },
      dimensions: (listed: AwsListedResource) => {
        return { DistributionId: listed.identifier };
      },
    },
    properties: [
      "DomainName",
      "DistributionConfig.Aliases",
      "DistributionConfig.Enabled",
      "DistributionConfig.PriceClass",
      "DistributionConfig.HttpVersion",
    ],
    relationships: (listed: AwsListedResource) => {
      const origins: unknown = readCloudPath(
        listed.properties,
        "DistributionConfig.Origins",
      );
      const originHosts: Array<string> = Array.isArray(origins)
        ? origins
            .map((origin: unknown): string => {
              return origin && typeof origin === "object"
                ? textAt(origin as JSONObject, "DomainName")
                : "";
            })
            .filter((host: string): boolean => {
              return host.length > 0;
            })
        : [];

      return [
        ...relations(CloudRelationshipKind.RoutesTo, originHosts),
        ...relations(
          CloudRelationshipKind.ProtectedBy,
          textsAt(listed.properties, "DistributionConfig.WebACLId"),
          "AWS::WAFv2::WebACL",
        ),
      ];
    },
    endpoints: (listed: AwsListedResource) => {
      return [
        listed.properties["DomainName"],
        ...textsAt(listed.properties, "DistributionConfig.Aliases"),
      ];
    },
  },
  {
    type: "AWS::EFS::FileSystem",
    metrics: {
      namespace: () => {
        return "AWS/EFS";
      },
      dimensions: (listed: AwsListedResource) => {
        return { FileSystemId: listed.identifier };
      },
    },
    properties: ["PerformanceMode", "ThroughputMode", "Encrypted", "Arn"],
  },
  {
    type: "AWS::OpenSearchService::Domain",
    metrics: {
      namespace: () => {
        return "AWS/ES";
      },
      dimensions: (listed: AwsListedResource) => {
        return { DomainName: listed.identifier };
      },
    },
    properties: [
      "EngineVersion",
      "ClusterConfig.InstanceType",
      "ClusterConfig.InstanceCount",
      "DomainEndpoint",
      "Arn",
    ],
    endpoints: (listed: AwsListedResource) => {
      return [listed.properties["DomainEndpoint"]];
    },
  },
  {
    type: "AWS::AppRunner::Service",
    metrics: {
      namespace: () => {
        return "AWS/AppRunner";
      },
      /*
       * Its name, and the id its ARN carries (ServiceID, as its metrics
       * call it): with both, the resource is named by its ARN, as a change
       * of the cloud catalog names it.
       */
      dimensions: (listed: AwsListedResource) => {
        const name: string = textAt(listed.properties, "ServiceName");
        const serviceId: string =
          getAppRunnerServiceId(
            textAt(listed.properties, "ServiceArn") || listed.identifier,
          ) || getAppRunnerServiceId(textAt(listed.properties, "ServiceId"));

        if (!name) {
          return null;
        }

        return serviceId
          ? { ServiceName: name, ServiceID: serviceId }
          : { ServiceName: name };
      },
    },
    name: (listed: AwsListedResource) => {
      return textAt(listed.properties, "ServiceName");
    },
    properties: ["ServiceName", "ServiceUrl", "Status"],
    endpoints: (listed: AwsListedResource) => {
      return [listed.properties["ServiceUrl"]];
    },
  },
  /*
   * Listed by each service's own API (AwsServiceListings), so they are on
   * the account's page before they report a metric (#9692): an ACL that
   * allowed and blocked nothing for three hours, a pool nobody signed in
   * to, an endpoint nobody invoked. A connection whose role may not list
   * them yet - one set up before - lists everything else as before, and
   * finds them by their metrics (quietWhenRefused).
   */
  {
    type: "AWS::WAFv2::WebACL",
    lister: listWafWebAcls,
    quietWhenRefused: true,
    metrics: {
      namespace: () => {
        return "AWS/WAFV2";
      },
      /*
       * Its metrics name it by its metric name, which need not be its name,
       * and its own total is its series whose Rule is ALL.
       */
      dimensions: (listed: AwsListedResource) => {
        const metricName: string =
          textAt(listed.properties, "MetricName") ||
          textAt(listed.properties, "Name");

        return metricName ? { WebACL: metricName, Rule: "ALL" } : null;
      },
    },
    name: (listed: AwsListedResource) => {
      return textAt(listed.properties, "Name");
    },
    properties: [
      "Name",
      "Id",
      "Scope",
      "MetricName",
      "Description",
      "Capacity",
      "ManagedByFirewallManager",
    ],
  },
  {
    type: "AWS::NetworkFirewall::Firewall",
    lister: listNetworkFirewalls,
    quietWhenRefused: true,
    metrics: {
      namespace: () => {
        return "AWS/NetworkFirewall";
      },
      dimensions: (listed: AwsListedResource) => {
        const name: string = textAt(listed.properties, "FirewallName");

        return name ? { FirewallName: name } : null;
      },
    },
    name: (listed: AwsListedResource) => {
      return textAt(listed.properties, "FirewallName");
    },
    properties: ["FirewallName", "TransitGatewayAttachmentId"],
  },
  {
    type: "AWS::GlobalAccelerator::Accelerator",
    isGlobal: true,
    metricsRegion: GLOBAL_ACCELERATOR_REGION,
    lister: listGlobalAccelerators,
    quietWhenRefused: true,
    metrics: {
      namespace: () => {
        return "AWS/GlobalAccelerator";
      },
      // Its metrics name it by its id, the end of its ARN.
      dimensions: (listed: AwsListedResource) => {
        const id: string = getGlobalAcceleratorId(listed.identifier);

        return id ? { Accelerator: id } : null;
      },
    },
    name: (listed: AwsListedResource) => {
      return textAt(listed.properties, "Name");
    },
    properties: [
      "Name",
      "Status",
      "Enabled",
      "IpAddressType",
      "DnsName",
      "DualStackDnsName",
    ],
    endpoints: (listed: AwsListedResource) => {
      return [
        listed.properties["DnsName"],
        listed.properties["DualStackDnsName"],
      ];
    },
  },
  {
    type: "AWS::Cognito::UserPool",
    lister: listCognitoUserPools,
    quietWhenRefused: true,
    metrics: {
      namespace: () => {
        return "AWS/Cognito";
      },
      dimensions: (listed: AwsListedResource) => {
        return { UserPool: listed.identifier };
      },
    },
    name: (listed: AwsListedResource) => {
      return textAt(listed.properties, "Name");
    },
    properties: ["Name", "Status"],
  },
  {
    type: "AWS::AppSync::GraphQLApi",
    lister: listAppSyncApis,
    quietWhenRefused: true,
    metrics: {
      namespace: () => {
        return "AWS/AppSync";
      },
      dimensions: (listed: AwsListedResource) => {
        const id: string = textAt(listed.properties, "apiId");

        return id ? { GraphQLAPIId: id } : null;
      },
    },
    name: (listed: AwsListedResource) => {
      return textAt(listed.properties, "name");
    },
    properties: ["name", "apiType", "visibility", "GraphQLUrl"],
    endpoints: (listed: AwsListedResource) => {
      return [listed.properties["GraphQLUrl"]];
    },
  },
  {
    type: "AWS::SageMaker::Endpoint",
    lister: listSageMakerEndpoints,
    quietWhenRefused: true,
    metrics: {
      namespace: () => {
        return "AWS/SageMaker";
      },
      // Its name as it was made: its ARN spells it in lower case.
      dimensions: (listed: AwsListedResource) => {
        const name: string = textAt(listed.properties, "EndpointName");

        return name ? { EndpointName: name } : null;
      },
    },
    name: (listed: AwsListedResource) => {
      return textAt(listed.properties, "EndpointName");
    },
    properties: ["EndpointName", "EndpointStatus"],
  },
  /*
   * Listed by Elastic Beanstalk itself (AwsBeanstalkEnvironments): Cloud
   * Control knows an environment by its name alone, and its ARN holds its
   * application's. A connection whose role may not read them yet lists
   * everything else as before (quietWhenRefused).
   */
  {
    type: "AWS::ElasticBeanstalk::Environment",
    lister: listBeanstalkEnvironments,
    quietWhenRefused: true,
    metrics: {
      namespace: () => {
        return "AWS/ElasticBeanstalk";
      },
      dimensions: (listed: AwsListedResource) => {
        const name: string = textAt(listed.properties, "EnvironmentName");
        const application: string = textAt(
          listed.properties,
          "ApplicationName",
        );

        if (!name) {
          return null;
        }

        return application
          ? { EnvironmentName: name, ApplicationName: application }
          : { EnvironmentName: name };
      },
    },
    name: (listed: AwsListedResource) => {
      return textAt(listed.properties, "EnvironmentName");
    },
    properties: [
      "ApplicationName",
      "EnvironmentId",
      "VersionLabel",
      "Status",
      "Health",
      "HealthStatus",
      "Tier.Name",
      "SolutionStackName",
      "PlatformArn",
    ],
    endpoints: (listed: AwsListedResource) => {
      return [listed.properties["CNAME"], listed.properties["EndpointURL"]];
    },
  },
];

// The 32 hex digits an App Runner service's ARN ends in, or "".
export function getAppRunnerServiceId(value: string): string {
  const id: string = value.slice(value.lastIndexOf("/") + 1).trim();

  return APP_RUNNER_SERVICE_ID_PATTERN.test(id) ? id : "";
}

export function getAwsInventoryType(type: string): AwsInventoryType | null {
  return (
    AWS_INVENTORY_TYPES.find((candidate: AwsInventoryType): boolean => {
      return candidate.type === type;
    }) || null
  );
}

// The types an inventory makes rows of: every listed type but plumbing.
export function getAwsInventoryRowTypes(): Array<string> {
  return AWS_INVENTORY_TYPES.filter((candidate: AwsInventoryType): boolean => {
    return !candidate.isPlumbing;
  }).map((candidate: AwsInventoryType): string => {
    return candidate.type;
  });
}

/*
 * The identity of a listed resource: the one its metrics would give it, by
 * running the stored attributes a CloudWatch datapoint about it would carry
 * through ingest's resolver; or, for a type with no metrics, one of the same
 * shape from its id. Null when what was listed names no resource.
 */
export function getAwsInventoryIdentity(
  inventoryType: AwsInventoryType,
  listed: AwsListedResource,
  context: AwsInventoryContext,
): CloudMonitoredResource | null {
  if (inventoryType.metrics) {
    const dimensions: Record<string, string> | null =
      inventoryType.metrics.dimensions(listed, context);

    if (!dimensions) {
      return null;
    }

    const namespace: string = inventoryType.metrics.namespace(listed);
    const attributes: Record<string, string> = {
      [AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE]: namespace,
      [CLOUD_ACCOUNT_ID_ATTRIBUTE]: context.accountId,
      [CLOUD_REGION_ATTRIBUTE]: context.region,
    };

    for (const name of Object.keys(dimensions)) {
      attributes[`${AWS_CLOUDWATCH_DIMENSION_PREFIX}${name}`] =
        dimensions[name]!;
    }

    const resolved: CloudMonitoredResource | null =
      resolveCloudMonitoredResource({
        metricName: `${AWS_CLOUDWATCH_METRIC_NAME_PREFIX}${namespace}/Inventory`,
        attributes,
      });

    // A rule of another type answering (EC2's group aggregate) is not this resource.
    return resolved && resolved.resourceType === inventoryType.type
      ? resolved
      : null;
  }

  if (inventoryType.inventoryId) {
    const id: string = (
      inventoryType.inventoryId.id
        ? inventoryType.inventoryId.id(listed)
        : listed.identifier
    ).trim();

    if (!id) {
      return null;
    }

    const pair: string = `${inventoryType.inventoryId.dimension}=${id}`;

    return {
      provider: CloudProvider.AWS,
      source: CloudMonitoringSource.AwsCloudWatch,
      resourceType: inventoryType.type,
      name: id,
      providerResourceId: inventoryType.inventoryId.arn(id, context),
      accountId: context.accountId,
      region: context.region,
      resourceGroup: "",
      identityKey: [
        CloudProvider.AWS,
        context.accountId,
        context.region,
        inventoryType.type,
        pair,
      ]
        .join("|")
        .toLowerCase(),
      telemetryAttributes: {},
    };
  }

  return null;
}

/*
 * One listed resource as an inventory item, or null when it names no
 * resource. Its name is its Name tag, else its type's own name for it,
 * else what its identity calls it.
 */
/*
 * An accelerator's id, the end of its ARN
 * ("arn:aws:globalaccelerator::123456789012:accelerator/<id>"): what its
 * metrics name it by (Accelerator). "" for anything else.
 */
export function getGlobalAcceleratorId(arn: string): string {
  const marker: string = ":accelerator/";
  const index: number = arn.indexOf(marker);

  if (index < 0) {
    return "";
  }

  const id: string = arn.slice(index + marker.length).trim();

  return id && !id.includes("/") ? id : "";
}

export function buildAwsInventoryItem(
  inventoryType: AwsInventoryType,
  listed: AwsListedResource,
  context: AwsInventoryContext,
): CloudInventoryItem | null {
  if (inventoryType.isPlumbing) {
    return null;
  }

  const resource: CloudMonitoredResource | null = getAwsInventoryIdentity(
    inventoryType,
    listed,
    context,
  );

  if (!resource) {
    return null;
  }

  const tags: Record<string, string> = normalizeCloudTags(
    listed.properties["Tags"],
  );
  const displayName: string =
    tags["Name"] ||
    (inventoryType.name ? inventoryType.name(listed).trim() : "") ||
    "";

  return {
    resource,
    displayName: displayName || undefined,
    tags,
    properties: pickCloudProperties(
      inventoryType.derivedProperties
        ? {
            ...listed.properties,
            ...inventoryType.derivedProperties(listed),
          }
        : listed.properties,
      inventoryType.properties,
    ),
    relationships: boundCloudRelationships(
      inventoryType.relationships
        ? inventoryType.relationships(listed, context)
        : [],
    ),
    endpoints: normalizeCloudEndpoints(
      inventoryType.endpoints ? inventoryType.endpoints(listed, context) : [],
    ),
  };
}

/*
 * A NAT gateway's public addresses (#10504, #10627): the Elastic IPs its
 * allocations name, from the Region's Elastic IPs, or - when Elastic IPs
 * could not be listed (a role set up before #10504 that cannot call
 * ec2:DescribeAddresses yet) - from ec2:DescribeNatGateways
 * (publicIpsByNatGatewayId). Kept as its endpoints and its PublicIps so the
 * blocklist refuses to block one, naming the NAT gateway.
 */
export function addAwsNatGatewayAddresses(data: {
  items: Array<CloudInventoryItem>;
  elasticIps: Array<AwsListedResource>;
  listedByItem: Map<CloudInventoryItem, AwsListedResource>;
  publicIpsByNatGatewayId?: Map<string, Array<string>> | undefined;
}): void {
  const addressByAllocation: Map<string, string> = new Map();

  for (const elasticIp of data.elasticIps) {
    const allocationId: string = getElasticIpAllocationId(elasticIp);
    const address: string = getElasticIpAddress(elasticIp);

    if (allocationId && address) {
      addressByAllocation.set(allocationId, address);
    }
  }

  const hasFallback: boolean = Boolean(
    data.publicIpsByNatGatewayId && data.publicIpsByNatGatewayId.size > 0,
  );

  if (addressByAllocation.size === 0 && !hasFallback) {
    return;
  }

  for (const item of data.items) {
    const listed: AwsListedResource | undefined = data.listedByItem.get(item);

    if (item.resource.resourceType !== NAT_GATEWAY || !listed) {
      continue;
    }

    const fromElasticIps: Array<string> = getNatGatewayAllocationIds(
      listed.properties,
    )
      .map((allocationId: string): string => {
        return addressByAllocation.get(allocationId) || "";
      })
      .filter((address: string): boolean => {
        return address.length > 0;
      });
    const natGatewayId: string =
      textAt(listed.properties, "NatGatewayId") || listed.identifier;
    const fromDescribe: Array<string> =
      data.publicIpsByNatGatewayId?.get(natGatewayId) || [];
    const addresses: Array<string> = Array.from(
      new Set<string>([...fromElasticIps, ...fromDescribe]),
    );

    if (addresses.length === 0) {
      continue;
    }

    item.endpoints = normalizeCloudEndpoints([...item.endpoints, ...addresses]);
    item.properties = { ...item.properties, PublicIps: addresses };
  }
}

/*
 * What a load balancer sends to, from its target groups: a target group
 * names its load balancers and, for instance and Lambda targets, the
 * targets themselves; an ECS service and an Auto Scaling group name the
 * target groups they are registered in. The edges are written on the load
 * balancer: traffic goes from it to them.
 */
export function addAwsLoadBalancerEdges(data: {
  items: Array<CloudInventoryItem>;
  targetGroups: Array<AwsListedResource>;
  // Every listed resource by item, to read the target groups each names.
  listedByItem: Map<CloudInventoryItem, AwsListedResource>;
  context: AwsInventoryContext;
}): void {
  const loadBalancersByTargetGroup: Map<string, Array<string>> = new Map();
  const targetsByTargetGroup: Map<string, Array<string>> = new Map();

  for (const group of data.targetGroups) {
    const arn: string = (
      textAt(group.properties, "TargetGroupArn") || group.identifier
    ).toLowerCase();

    loadBalancersByTargetGroup.set(
      arn,
      textsAt(group.properties, "LoadBalancerArns"),
    );

    const targets: unknown = group.properties["Targets"];
    const type: string = textAt(group.properties, "TargetType").toLowerCase();

    if (Array.isArray(targets) && (type === "instance" || type === "lambda")) {
      targetsByTargetGroup.set(
        arn,
        targets
          .map((target: unknown): string => {
            const id: string =
              target && typeof target === "object"
                ? textAt(target as JSONObject, "Id")
                : "";

            if (!id) {
              return "";
            }

            return id.startsWith("arn:")
              ? id
              : arnOf(data.context, "ec2", `instance/${id}`);
          })
          .filter((id: string): boolean => {
            return id.length > 0;
          }),
      );
    }
  }

  const loadBalancerItems: Map<string, CloudInventoryItem> = new Map();

  for (const item of data.items) {
    if (
      item.resource.resourceType === "AWS::ElasticLoadBalancingV2::LoadBalancer"
    ) {
      loadBalancerItems.set(
        item.resource.providerResourceId.toLowerCase(),
        item,
      );
    }
  }

  const addEdge: (loadBalancerArn: string, target: string) => void = (
    loadBalancerArn: string,
    target: string,
  ): void => {
    const loadBalancer: CloudInventoryItem | undefined = loadBalancerItems.get(
      loadBalancerArn.toLowerCase(),
    );

    if (loadBalancer && target) {
      loadBalancer.relationships = boundCloudRelationships([
        ...loadBalancer.relationships,
        { kind: CloudRelationshipKind.RoutesTo, target },
      ]);
    }
  };

  // Instance and Lambda targets.
  for (const [group, targets] of targetsByTargetGroup) {
    for (const loadBalancerArn of loadBalancersByTargetGroup.get(group) || []) {
      for (const target of targets) {
        addEdge(loadBalancerArn, target);
      }
    }
  }

  // ECS services and Auto Scaling groups registered in a target group.
  for (const item of data.items) {
    const listed: AwsListedResource | undefined = data.listedByItem.get(item);

    if (!listed) {
      continue;
    }

    const groups: Array<string> =
      item.resource.resourceType === "AWS::ECS::Service"
        ? (Array.isArray(listed.properties["LoadBalancers"])
            ? (listed.properties["LoadBalancers"] as Array<unknown>)
            : []
          ).map((entry: unknown): string => {
            return entry && typeof entry === "object"
              ? textAt(entry as JSONObject, "TargetGroupArn")
              : "";
          })
        : item.resource.resourceType === "AWS::AutoScaling::AutoScalingGroup"
          ? textsAt(listed.properties, "TargetGroupARNs")
          : [];

    for (const group of groups) {
      for (const loadBalancerArn of loadBalancersByTargetGroup.get(
        group.toLowerCase(),
      ) || []) {
        addEdge(loadBalancerArn, item.resource.providerResourceId);
      }
    }
  }
}

/*
 * Whether a listed target group keeps the client's own address on the
 * connection (#11389): true for one that always does - UDP, TCP_UDP, QUIC,
 * TCP_QUIC, an Application Load Balancer as its target, an Application Load
 * Balancer's own (HTTP, HTTPS) - and for a TCP or TLS one whose
 * preserve_client_ip.enabled says so, or that leaves it at its default
 * (instances keep it, IP addresses do not); null for a TCP or TLS one whose
 * attributes were not read (AwsTargetGroupAttributes).
 */
export function doesAwsTargetGroupKeepClientIp(
  group: AwsListedResource,
): boolean | null {
  if (!canTargetGroupDropClientIp(group)) {
    return true;
  }

  const attributes: unknown = group.properties["TargetGroupAttributes"];

  if (!Array.isArray(attributes)) {
    return null;
  }

  for (const attribute of attributes) {
    if (
      attribute &&
      typeof attribute === "object" &&
      textAt(attribute as JSONObject, "Key") ===
        AWS_PRESERVE_CLIENT_IP_ATTRIBUTE
    ) {
      return textAt(attribute as JSONObject, "Value").toLowerCase() === "true";
    }
  }

  return (
    (textAt(group.properties, "TargetType").toLowerCase() || "instance") ===
    "instance"
  );
}

// A target group's name: its own, else what its ARN names ("targetgroup/<name>/<id>").
function targetGroupName(group: AwsListedResource): string {
  const name: string =
    textAt(group.properties, "TargetGroupName") ||
    textAt(group.properties, "Name");

  if (name) {
    return name;
  }

  const arn: string =
    textAt(group.properties, "TargetGroupArn") || group.identifier;
  const parts: Array<string> = arn.split("/");

  return parts.length >= 3 ? parts[parts.length - 2]! : arn;
}

// The key a load balancer's network interfaces are read by: an ELBv2 one's ARN after ":loadbalancer/", a Classic one's name.
function getLoadBalancerInterfaceKey(
  item: CloudInventoryItem,
  listed: AwsListedResource,
): string {
  if (
    item.resource.resourceType === "AWS::ElasticLoadBalancingV2::LoadBalancer"
  ) {
    return getElbV2InterfaceKey(item.resource.providerResourceId);
  }

  if (
    item.resource.resourceType === "AWS::ElasticLoadBalancing::LoadBalancer"
  ) {
    return (textAt(listed.properties, "LoadBalancerName") || listed.identifier)
      .trim()
      .toLowerCase();
  }

  return "";
}

/*
 * THE NETWORK INTERFACES A LOAD BALANCER REACHES ITS TARGETS FROM (#11492,
 * #11495), kept on its record for Security Events (Utils/SecurityEvent/
 * OwnLoadBalancers, PassOnLoadBalancers), from the Region's listing
 * (AwsLoadBalancerInterfaces): an Application, Network or Classic Load
 * Balancer's InterfaceAddresses - its interfaces' private IPv4 and IPv6
 * addresses - and InterfaceSubnets, the subnets they are in; and
 * InterfacesRead, whether the listing was whole. A listing cut short
 * still gives what it read: an address it named is the load balancer's.
 */
export function addAwsLoadBalancerInterfaceFacts(data: {
  items: Array<CloudInventoryItem>;
  listedByItem: Map<CloudInventoryItem, AwsListedResource>;
  listing: AwsLoadBalancerInterfaceListing;
}): void {
  const byLoadBalancer: Map<
    string,
    Array<AwsLoadBalancerInterface>
  > = new Map();

  for (const networkInterface of data.listing.interfaces) {
    byLoadBalancer.set(networkInterface.loadBalancer, [
      ...(byLoadBalancer.get(networkInterface.loadBalancer) || []),
      networkInterface,
    ]);
  }

  for (const item of data.items) {
    const listed: AwsListedResource | undefined = data.listedByItem.get(item);
    const key: string = listed ? getLoadBalancerInterfaceKey(item, listed) : "";

    if (!key) {
      continue;
    }

    const found: Array<AwsLoadBalancerInterface> =
      byLoadBalancer.get(key) || [];

    item.properties = {
      ...item.properties,
      [AWS_LOAD_BALANCER_INTERFACE_PROPERTIES.addresses]: Array.from(
        new Set(
          found.flatMap(
            (networkInterface: AwsLoadBalancerInterface): Array<string> => {
              return networkInterface.addresses;
            },
          ),
        ),
      ),
      [AWS_LOAD_BALANCER_INTERFACE_PROPERTIES.subnets]: Array.from(
        new Set(
          found
            .map((networkInterface: AwsLoadBalancerInterface): string => {
              return networkInterface.subnetId;
            })
            .filter((subnet: string): boolean => {
              return subnet.length > 0;
            }),
        ),
      ),
      [AWS_LOAD_BALANCER_INTERFACE_PROPERTIES.isRead]: data.listing.isRead,
    };
  }
}

/*
 * WHETHER A LOAD BALANCER PASSES ON WHAT A CLIENT WROTE, FROM ITS OWN
 * ADDRESSES (#11389), kept on its record for Security Events, which never
 * trusts an X-Forwarded-For it hands on (Utils/SecurityEvent/
 * PassOnLoadBalancers):
 *
 *   - a Network Load Balancer's ClientIpPreservation: On while every target
 *     group of it keeps the client's address, Off while one does not
 *     (TargetGroupsWithoutClientIp names them), Unknown when its target
 *     groups, or the attributes of one, could not be read;
 *   - a Network or Classic Load Balancer's SubnetCidrBlocks: the IPv4 and
 *     IPv6 ranges of the subnets it is in, from the Region's subnets - it
 *     connects to its targets from its addresses in them - and
 *     UnreadSubnets, those of its subnets the listing did not hold.
 */
export function addAwsPassOnLoadBalancerFacts(data: {
  items: Array<CloudInventoryItem>;
  listedByItem: Map<CloudInventoryItem, AwsListedResource>;
  targetGroups: ReadonlyArray<AwsListedResource>;
  // Whether the Region's target groups were listed to their last page.
  areTargetGroupsListed: boolean;
  subnets: ReadonlyArray<AwsListedResource>;
}): void {
  const subnetRanges: Map<string, Array<string>> = new Map();

  for (const subnet of data.subnets) {
    const id: string = (
      textAt(subnet.properties, "SubnetId") || subnet.identifier
    ).toLowerCase();

    if (id) {
      subnetRanges.set(id, [
        ...textsAt(subnet.properties, "CidrBlock"),
        ...textsAt(subnet.properties, "Ipv6CidrBlocks"),
      ]);
    }
  }

  for (const item of data.items) {
    const type: string = item.resource.resourceType;
    const listed: AwsListedResource | undefined = data.listedByItem.get(item);

    if (
      !listed ||
      (type !== "AWS::ElasticLoadBalancingV2::LoadBalancer" &&
        type !== "AWS::ElasticLoadBalancing::LoadBalancer")
    ) {
      continue;
    }

    const declaredType: string = textAt(
      listed.properties,
      "Type",
    ).toLowerCase();
    const isNetwork: boolean =
      type === "AWS::ElasticLoadBalancingV2::LoadBalancer" &&
      (declaredType === "network" ||
        (!declaredType &&
          item.resource.providerResourceId
            .toLowerCase()
            .includes(":loadbalancer/net/")));

    if (type === "AWS::ElasticLoadBalancingV2::LoadBalancer" && !isNetwork) {
      continue;
    }

    const ranges: Array<string> = [];
    const unread: Array<string> = [];

    for (const subnet of textsAt(listed.properties, "Subnets")) {
      const found: Array<string> | undefined = subnetRanges.get(
        subnet.toLowerCase(),
      );

      if (found && found.length > 0) {
        ranges.push(...found);
      } else {
        unread.push(subnet);
      }
    }

    const facts: JSONObject = {
      [AWS_PASS_ON_PROPERTIES.subnetCidrBlocks]: Array.from(new Set(ranges)),
    };

    if (unread.length > 0) {
      facts[AWS_PASS_ON_PROPERTIES.unreadSubnets] = unread;
    }

    if (isNetwork) {
      const arn: string = item.resource.providerResourceId.toLowerCase();
      const groups: Array<AwsListedResource> = data.targetGroups.filter(
        (group: AwsListedResource): boolean => {
          return textsAt(group.properties, "LoadBalancerArns").some(
            (loadBalancerArn: string): boolean => {
              return loadBalancerArn.toLowerCase() === arn;
            },
          );
        },
      );
      const withoutClientIp: Array<string> = [];
      let isUnknown: boolean = !data.areTargetGroupsListed;

      for (const group of groups) {
        const keeps: boolean | null = doesAwsTargetGroupKeepClientIp(group);

        if (keeps === null) {
          isUnknown = true;
        } else if (!keeps) {
          withoutClientIp.push(targetGroupName(group));
        }
      }

      facts[AWS_PASS_ON_PROPERTIES.clientIpPreservation] =
        withoutClientIp.length > 0
          ? AwsClientIpPreservation.Off
          : isUnknown
            ? AwsClientIpPreservation.Unknown
            : AwsClientIpPreservation.On;

      if (withoutClientIp.length > 0) {
        facts[AWS_PASS_ON_PROPERTIES.targetGroupsWithoutClientIp] =
          withoutClientIp;
      }
    }

    item.properties = { ...item.properties, ...facts };
  }
}
