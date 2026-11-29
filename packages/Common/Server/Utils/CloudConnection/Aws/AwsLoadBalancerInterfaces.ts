import Dictionary from "../../../../Types/Dictionary";
import { CloudConnectionFailureKind } from "../../../../Types/CloudConnection/CloudConnectionTest";
import LlmProviderError from "../../LlmObservability/LlmProviderError";
import { sendAwsRequest } from "./AwsApi";
import { AwsCloudControlOptions } from "./AwsCloudControl";
import {
  AwsXmlElement,
  parseAwsXml,
  xmlFind,
  xmlList,
  xmlText,
} from "../LiveRead/AwsXml";

/*
 * THE NETWORK INTERFACES ELASTIC LOAD BALANCING CONNECTS FROM (#11492,
 * #11495), for the inventory.
 *
 * An Application, Network or Classic Load Balancer reaches its targets from
 * network interfaces of its own, in its subnets, which Elastic Load
 * Balancing makes and manages: requester-managed, described
 * "ELB app/<name>/<id>", "ELB net/<name>/<id>" or "ELB <name>". A target
 * sees a connection come from their private addresses, never from the load
 * balancer's public ones, so Security Events reads them:
 *
 *   - an Application Load Balancer's, and a Classic one's whose every
 *     listener is HTTP, to trust as the load balancer's own: it appends the
 *     client to X-Forwarded-For, and behind an internet-facing one the
 *     app's connection comes from them, which its DNS name never resolves
 *     to. Its subnets cannot be trusted whole: they hold anything else of
 *     the account's;
 *   - a Network Load Balancer's - one in each of its subnets, at an address
 *     that does not change while it exists - to never trust while it passes
 *     on what a client wrote: its own addresses rather than all of its
 *     subnets, so anything else of the project's in them that is a proxy
 *     can still be one.
 *
 * Read with EC2's DescribeNetworkInterfaces (the Query protocol, version
 * 2016-11-15; ec2:DescribeNetworkInterfaces, in the read-only role since
 * this read), filtered by that description and to interfaces an AWS
 * service manages - which nobody can make one of - in pages of 1,000:
 *
 *   Action=DescribeNetworkInterfaces&Filter.1.Name=description
 *     &Filter.1.Value.1=ELB *&Filter.2.Name=requester-managed
 *     &Filter.2.Value.1=true&MaxResults=1000[&NextToken]
 *   -> <networkInterfaceSet><item><description/><subnetId/>
 *        <privateIpAddress/><privateIpAddressesSet><item><privateIpAddress/>
 *        </item></privateIpAddressesSet><ipv6AddressesSet><item>
 *        <ipv6Address/></item></ipv6AddressesSet>...</item>
 *      </networkInterfaceSet><nextToken/>
 *
 * Elastic Load Balancing's interfaces are no "managed resources" an
 * account's visibility setting hides (those are EKS's, ECS's, Lambda's and
 * the like), so the listing needs no IncludeManagedResources.
 *
 * A Region whose interfaces were not all read - a role set up before that
 * may not read them, the read's budget spent, a failure, more pages than
 * one read takes - says so (isRead false), and its load balancers are read
 * as before: an Application Load Balancer's private addresses are not
 * trusted, and a Network Load Balancer's subnets stay untrusted whole.
 */

export const EC2_API_VERSION: string = "2016-11-15";

const SERVICE: string = "ec2";
const PROVIDER_TITLE: string = "AWS EC2";
const PAGE_SIZE: string = "1000";

// Pages of one Region at most: 10,000 interfaces of its load balancers.
export const AWS_LOAD_BALANCER_INTERFACE_MAX_PAGES: number = 10;

// What every Elastic Load Balancing interface's description starts with.
export const ELASTIC_LOAD_BALANCING_INTERFACE_PREFIX: string = "ELB ";

// The descriptions an Application and a Network Load Balancer's interfaces carry.
const ELBV2_KINDS: ReadonlyArray<string> = ["app/", "net/"];

export interface AwsLoadBalancerInterface {
  /*
   * Whose it is, in lower case: an ELBv2 load balancer's ARN after
   * ":loadbalancer/" ("app/web/8c3f2e9a1b4d6e33"), or a Classic Load
   * Balancer's name.
   */
  loadBalancer: string;
  subnetId: string;
  // Its private IPv4 addresses and its IPv6 addresses, each once, as written.
  addresses: Array<string>;
}

export interface AwsLoadBalancerInterfaceListing {
  interfaces: Array<AwsLoadBalancerInterface>;
  // True only when every page was read: an interface not listed may then be taken for none.
  isRead: boolean;
}

export const UNREAD_LOAD_BALANCER_INTERFACES: AwsLoadBalancerInterfaceListing =
  {
    interfaces: [],
    isRead: false,
  };

/*
 * Whose interface a description says it is: "ELB app/web/8c3f2e9a1b4d6e33"
 * is the Application Load Balancer app/web/8c3f2e9a1b4d6e33's, "ELB shop"
 * the Classic Load Balancer shop's; '' for anything else, and for a Gateway
 * Load Balancer's, which forwards nobody.
 */
export function readLoadBalancerOfInterface(description: string): string {
  const text: string = description.trim();

  if (!text.startsWith(ELASTIC_LOAD_BALANCING_INTERFACE_PREFIX)) {
    return "";
  }

  const owner: string = text
    .slice(ELASTIC_LOAD_BALANCING_INTERFACE_PREFIX.length)
    .trim()
    .toLowerCase();

  if (!owner || owner.startsWith("gwy/")) {
    return "";
  }

  if (
    ELBV2_KINDS.some((kind: string): boolean => {
      return owner.startsWith(kind);
    })
  ) {
    // app/<name>/<id>: the load balancer's ARN after ":loadbalancer/".
    return owner.split("/").length === 3 ? owner : "";
  }

  // A Classic Load Balancer's name holds letters, digits and hyphens only.
  return isClassicLoadBalancerName(owner) ? owner : "";
}

// Letters, digits and hyphens, as a Classic Load Balancer's name is written (in lower case here).
function isClassicLoadBalancerName(name: string): boolean {
  return Array.from(name).every((char: string): boolean => {
    return (
      (char >= "a" && char <= "z") ||
      (char >= "0" && char <= "9") ||
      char === "-"
    );
  });
}

/*
 * The key an ELBv2 load balancer's interfaces are read by: its ARN after
 * ":loadbalancer/", in lower case; '' for an ARN that names none.
 */
export function getElbV2InterfaceKey(arn: string): string {
  const marker: string = ":loadbalancer/";
  const index: number = arn.toLowerCase().indexOf(marker);

  return index === -1
    ? ""
    : arn
        .slice(index + marker.length)
        .trim()
        .toLowerCase();
}

function texts(values: Array<string>): Array<string> {
  const kept: Array<string> = [];

  for (const value of values) {
    const text: string = value.trim();

    if (text && !kept.includes(text)) {
      kept.push(text);
    }
  }

  return kept;
}

// One <item> of the answer, or null for one that is no load balancer's.
export function readLoadBalancerInterface(
  item: AwsXmlElement,
): AwsLoadBalancerInterface | null {
  const loadBalancer: string = readLoadBalancerOfInterface(
    xmlText(item, "description"),
  );

  // Never one an AWS service does not manage: anyone can describe their own "ELB app/...".
  if (
    !loadBalancer ||
    xmlText(item, "requesterManaged").trim().toLowerCase() !== "true"
  ) {
    return null;
  }

  return {
    loadBalancer,
    subnetId: xmlText(item, "subnetId").trim(),
    addresses: texts([
      xmlText(item, "privateIpAddress"),
      ...xmlList(item, "privateIpAddressesSet").map(
        (address: AwsXmlElement): string => {
          return xmlText(address, "privateIpAddress");
        },
      ),
      ...xmlList(item, "ipv6AddressesSet").map(
        (address: AwsXmlElement): string => {
          return xmlText(address, "ipv6Address");
        },
      ),
    ]),
  };
}

// One page of the answer: its load balancers' interfaces, and the token of the next.
export function readLoadBalancerInterfacesAnswer(text: string): {
  interfaces: Array<AwsLoadBalancerInterface>;
  nextToken: string;
} {
  const root: AwsXmlElement = parseAwsXml(text);
  const interfaces: Array<AwsLoadBalancerInterface> = [];

  for (const item of xmlList(xmlFind(root, "networkInterfaceSet"), "")) {
    const read: AwsLoadBalancerInterface | null =
      readLoadBalancerInterface(item);

    if (read) {
      interfaces.push(read);
    }
  }

  // The answer's own token, never an item's.
  const nextToken: string =
    root.children
      .find((child: AwsXmlElement): boolean => {
        return child.name === "nextToken";
      })
      ?.text.trim() || "";

  return { interfaces, nextToken };
}

/*
 * The Region's load balancers' interfaces. Throws only what stops the whole
 * listing: a credential AWS no longer takes. Anything else - a refusal, the
 * budget spent, a failure, an answer it cannot read - leaves them unread.
 */
export async function listLoadBalancerInterfaces(
  options: AwsCloudControlOptions,
): Promise<AwsLoadBalancerInterfaceListing> {
  const interfaces: Array<AwsLoadBalancerInterface> = [];
  let nextToken: string = "";

  try {
    for (
      let page: number = 0;
      page < AWS_LOAD_BALANCER_INTERFACE_MAX_PAGES;
      page++
    ) {
      const body: Dictionary<string> = {
        Action: "DescribeNetworkInterfaces",
        Version: EC2_API_VERSION,
        "Filter.1.Name": "description",
        "Filter.1.Value.1": `${ELASTIC_LOAD_BALANCING_INTERFACE_PREFIX}*`,
        "Filter.2.Name": "requester-managed",
        "Filter.2.Value.1": "true",
        MaxResults: PAGE_SIZE,
      };

      if (nextToken) {
        body["NextToken"] = nextToken;
      }

      const answer: { text: string } = await sendAwsRequest({
        transport: options.transport,
        credentials: options.credentials,
        service: SERVICE,
        region: options.region,
        body,
        step: `load balancer network interfaces request in ${options.region}`,
        providerTitle: PROVIDER_TITLE,
        now: options.now,
        timeoutInMs: options.timeoutInMs,
        sleep: options.sleep,
        budget: options.budget,
      });
      const read: {
        interfaces: Array<AwsLoadBalancerInterface>;
        nextToken: string;
      } = readLoadBalancerInterfacesAnswer(answer.text);

      interfaces.push(...read.interfaces);

      if (!read.nextToken || read.nextToken === nextToken) {
        return { interfaces, isRead: true };
      }

      nextToken = read.nextToken;
    }
  } catch (error) {
    if (
      error instanceof LlmProviderError &&
      error.kind === CloudConnectionFailureKind.Authentication
    ) {
      throw error;
    }

    /*
     * A role set up before that may not read them, the read's budget spent
     * (CloudReadBudgetSpent), a failure: unread, whatever came before it.
     */
    return { interfaces, isRead: false };
  }

  // More pages than one read takes: some may be left out.
  return { interfaces, isRead: false };
}
