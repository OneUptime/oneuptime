import {
  CloudRelationshipKind,
  CloudResourceRelationship,
  readCloudEndpoints,
  readCloudRelationships,
} from "../../Types/Cloud/CloudInventory";
import {
  ParsedAzureResourceId,
  parseAzureResourceId,
} from "../../Types/Cloud/CloudMonitoredResource";
import NetworkAddressBlockUtil, {
  NetworkAddressBlock,
} from "../NetworkTraffic/NetworkAddressBlock";
import {
  AZURE_APPLICATION_GATEWAY_TYPE,
  AZURE_PUBLIC_IP_ADDRESS_TYPE,
} from "./OwnLoadBalancers";
import {
  PassOnLoadBalancerKind,
  PassOnLoadBalancerReading,
  PassOnReason,
  PassOnRecord,
} from "./PassOnLoadBalancers";

/*
 * AN AZURE APPLICATION GATEWAY'S OWN SUBNET (#11494).
 *
 * An Application Gateway reaches a backend in its virtual network from its
 * instances' private addresses, in its subnet. Azure lists those addresses
 * nowhere one by one, but the subnet is the gateway's own: nothing but
 * application gateways can be deployed in an Application Gateway's subnet
 * (Azure's Application Gateway infrastructure configuration). So while
 * every gateway in it forwards HTTP alone - appending the client it took
 * the connection from to X-Forwarded-For - the subnet is trusted as
 * theirs, under Your Load Balancers, as a Google Cloud proxy-only subnet
 * only Application Load Balancers use is (PassOnLoadBalancers).
 *
 * A gateway with a TCP or TLS listener (its TCP/TLS proxy) is a layer 4
 * proxy for that listener: it opens a connection of its own to the backend
 * and passes the bytes on, X-Forwarded-For and all. While one is in a
 * subnet, none of the subnet is trusted, whatever lists it, and nor is that
 * gateway's public address, which it reaches a backend on the internet
 * from: they are among what is never trusted.
 *
 * A gateway's record says how many TCP and TLS listeners it has
 * (layer4ListenerCount, which the Azure inventory reads); one read before
 * the inventory counted them says nothing, and its subnet is neither
 * trusted nor withheld - its public address is trusted as before. Pure, so
 * a test holds each rule to its record.
 */

export { AZURE_APPLICATION_GATEWAY_TYPE };

export const AZURE_SUBNET_TYPE: string =
  "Microsoft.Network/virtualNetworks/subnets";

// What the Azure inventory keeps on a gateway's record: its TCP and TLS listeners, counted.
export const AZURE_GATEWAY_LAYER4_LISTENERS_PROPERTY: string =
  "layer4ListenerCount";

function isType(record: PassOnRecord, type: string): boolean {
  return (
    (record.cloudResourceType || "").trim().toLowerCase() === type.toLowerCase()
  );
}

function readProperties(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

function readText(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

function readTexts(value: unknown): Array<string> {
  if (!Array.isArray(value)) {
    return [];
  }

  return value
    .map((item: unknown): string => {
      return readText(item);
    })
    .filter(Boolean);
}

// Ranges each once, as parsed: what is no address or range is dropped.
function keepRanges(values: ReadonlyArray<string>): Array<string> {
  const kept: Array<string> = [];

  for (const value of values) {
    const block: NetworkAddressBlock | null =
      NetworkAddressBlockUtil.parse(value);

    if (block && !kept.includes(block.text)) {
      kept.push(block.text);
    }
  }

  return kept;
}

// One of the project's application gateways, as its record says.
export interface AzureApplicationGateway {
  name: string;
  // The cloud account it is in, by its connection's name: '' when not known.
  where: string;
  // Its ARM id, in lower case.
  id: string;
  // The subnets it runs in, by their ARM ids in lower case.
  subnetIds: Array<string>;
  // How many TCP and TLS listeners it has; null when its record does not say.
  layer4Listeners: number | null;
}

export function readAzureApplicationGateway(
  record: PassOnRecord,
): AzureApplicationGateway | null {
  if (!isType(record, AZURE_APPLICATION_GATEWAY_TYPE)) {
    return null;
  }

  const count: unknown = readProperties(record.cloudProperties)[
    AZURE_GATEWAY_LAYER4_LISTENERS_PROPERTY
  ];
  const subnetIds: Array<string> = [];

  for (const relationship of readCloudRelationships(
    record.cloudRelationships,
  )) {
    const target: string = relationship.target.trim().toLowerCase();

    if (
      relationship.kind === CloudRelationshipKind.RunsIn &&
      ((relationship.targetType || "").toLowerCase() ===
        AZURE_SUBNET_TYPE.toLowerCase() ||
        target.includes("/subnets/")) &&
      !subnetIds.includes(target)
    ) {
      subnetIds.push(target);
    }
  }

  return {
    name: readText(record.name),
    where: readText(record.where),
    id: (record.providerResourceId || "").trim().toLowerCase(),
    subnetIds,
    layer4Listeners:
      typeof count === "number" && Number.isFinite(count)
        ? Math.max(0, count)
        : null,
  };
}

// A subnet of the project's, as its record says.
export interface AzureSubnet {
  // Its ARM id, in lower case.
  id: string;
  // "<virtual network>/<subnet>", as the inventory names it.
  name: string;
  ranges: Array<string>;
}

export function readAzureSubnet(record: PassOnRecord): AzureSubnet | null {
  if (!isType(record, AZURE_SUBNET_TYPE)) {
    return null;
  }

  const properties: Record<string, unknown> = readProperties(
    record.cloudProperties,
  );

  return {
    id: (record.providerResourceId || "").trim().toLowerCase(),
    name: readText(record.name),
    ranges: keepRanges([
      readText(properties["addressPrefix"]),
      ...readTexts(properties["addressPrefixes"]),
    ]),
  };
}

/*
 * The application gateway an Azure public IP address is attached to, by
 * its ARM id in lower case; '' for one attached to anything else.
 */
export function getAzureApplicationGatewayIdOf(record: PassOnRecord): string {
  if (!isType(record, AZURE_PUBLIC_IP_ADDRESS_TYPE)) {
    return "";
  }

  const relationship: CloudResourceRelationship | undefined =
    readCloudRelationships(record.cloudRelationships).find(
      (candidate: CloudResourceRelationship): boolean => {
        const parsed: ParsedAzureResourceId | null =
          candidate.kind === CloudRelationshipKind.AttachedTo
            ? parseAzureResourceId(candidate.target)
            : null;

        return Boolean(
          parsed &&
            parsed.type.toLowerCase() ===
              AZURE_APPLICATION_GATEWAY_TYPE.toLowerCase(),
        );
      },
    );

  return relationship ? relationship.target.trim().toLowerCase() : "";
}

// One gateway's own subnet: trusted as its own (Your Load Balancers).
export interface AzureGatewayOwnSubnet {
  // The gateway's name: the line says which gateway the subnet is.
  gateway: string;
  where: string;
  subnet: string;
  ranges: Array<string>;
}

export interface AzureApplicationGatewayReading {
  // Each gateway's own subnet, while every gateway in it forwards HTTP alone.
  ownSubnets: Array<AzureGatewayOwnSubnet>;
  /*
   * Each gateway with a TCP or TLS listener, with where it connects from -
   * its subnets and its public addresses: never trusted.
   */
  passOn: Array<PassOnLoadBalancerReading>;
  // Those gateways, by their ARM ids in lower case: their public addresses are not trusted as theirs.
  passingOnGatewayIds: Array<string>;
}

/*
 * Which subnets are the project's application gateways' own, and which
 * of its gateways pass on what a client wrote, from its gateways', subnets'
 * and public IP addresses' records.
 */
export function readAzureApplicationGateways(data: {
  records: ReadonlyArray<PassOnRecord>;
}): AzureApplicationGatewayReading {
  const gateways: Array<AzureApplicationGateway> = [];
  const subnets: Map<string, AzureSubnet> = new Map();
  const publicAddresses: Map<string, Array<string>> = new Map();

  for (const record of data.records) {
    const gateway: AzureApplicationGateway | null =
      readAzureApplicationGateway(record);

    if (gateway) {
      gateways.push(gateway);
      continue;
    }

    const subnet: AzureSubnet | null = readAzureSubnet(record);

    if (subnet) {
      subnets.set(subnet.id, subnet);
      continue;
    }

    const gatewayId: string = getAzureApplicationGatewayIdOf(record);

    if (gatewayId) {
      publicAddresses.set(gatewayId, [
        ...(publicAddresses.get(gatewayId) || []),
        ...readCloudEndpoints(record.cloudEndpoints),
      ]);
    }
  }

  const passesOn: (gateway: AzureApplicationGateway) => boolean = (
    gateway: AzureApplicationGateway,
  ): boolean => {
    return gateway.layer4Listeners !== null && gateway.layer4Listeners > 0;
  };

  const ownSubnets: Array<AzureGatewayOwnSubnet> = [];

  for (const gateway of gateways) {
    for (const subnetId of gateway.subnetIds) {
      const subnet: AzureSubnet | undefined = subnets.get(subnetId);

      if (!subnet || subnet.ranges.length === 0) {
        continue;
      }

      // Every gateway in it forwards HTTP alone, as its record says: nothing else can be there.
      const isTheirs: boolean = gateways
        .filter((other: AzureApplicationGateway): boolean => {
          return other.subnetIds.includes(subnetId);
        })
        .every((other: AzureApplicationGateway): boolean => {
          return other.layer4Listeners === 0;
        });

      if (isTheirs) {
        ownSubnets.push({
          gateway: gateway.name,
          where: gateway.where,
          subnet: subnet.name,
          ranges: [...subnet.ranges],
        });
      }
    }
  }

  const passOn: Array<PassOnLoadBalancerReading> = gateways
    .filter(passesOn)
    .map((gateway: AzureApplicationGateway): PassOnLoadBalancerReading => {
      const read: Array<AzureSubnet> = gateway.subnetIds
        .map((subnetId: string): AzureSubnet | undefined => {
          return subnets.get(subnetId);
        })
        .filter((subnet: AzureSubnet | undefined): subnet is AzureSubnet => {
          return Boolean(subnet && subnet.ranges.length > 0);
        });
      const ranges: Array<string> = keepRanges([
        ...read.flatMap((subnet: AzureSubnet): Array<string> => {
          return subnet.ranges;
        }),
        ...(publicAddresses.get(gateway.id) || []),
      ]);

      return {
        kind: PassOnLoadBalancerKind.AzureApplicationGateway,
        name: gateway.name,
        where: gateway.where,
        reasons: [PassOnReason.TcpOrTlsListener],
        targetGroups: [],
        ranges,
        areRangesIncomplete:
          gateway.subnetIds.length === 0 ||
          read.length < gateway.subnetIds.length,
      };
    });

  return {
    ownSubnets,
    passOn,
    passingOnGatewayIds: gateways
      .filter(passesOn)
      .map((gateway: AzureApplicationGateway): string => {
        return gateway.id;
      }),
  };
}
