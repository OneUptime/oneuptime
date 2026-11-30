import Dictionary from "../../../../Types/Dictionary";
import { CloudConnectionFailureKind } from "../../../../Types/CloudConnection/CloudConnectionTest";
import LlmProviderError from "../../LlmObservability/LlmProviderError";
import { sendAwsRequest } from "./AwsApi";
import { AwsCloudControlOptions } from "./AwsCloudControl";
import { EC2_API_VERSION } from "./AwsLoadBalancerInterfaces";
import {
  AwsXmlElement,
  parseAwsXml,
  xmlFind,
  xmlList,
  xmlText,
} from "../LiveRead/AwsXml";

/*
 * A NAT GATEWAY'S PUBLIC ADDRESSES FROM EC2'S DescribeNatGateways (#10627).
 *
 * Normally a NAT gateway gets its public addresses from the Region's
 * AWS::EC2::EIP listing (addAwsNatGatewayAddresses, #10504). A connection
 * whose role was set up before #10504 does not grant ec2:DescribeAddresses
 * yet, so its Elastic IPs are refused quietly. That role already grants
 * ec2:DescribeNatGateways, whose answer carries each gateway's addresses
 * (natGatewayAddressSet/item/publicIp). Reading them from there whenever
 * Elastic IPs could not be listed protects every NAT gateway's public
 * addresses on older roles too.
 *
 *   Action=DescribeNatGateways&Version=2016-11-15&MaxResults=1000[&NextToken]
 *   -> <natGatewaySet><item><natGatewayId/><natGatewayAddressSet><item>
 *        <publicIp/><status/>...</item></natGatewayAddressSet>...</item>
 *      </natGatewaySet><nextToken/>
 */

const SERVICE: string = "ec2";
const PROVIDER_TITLE: string = "AWS EC2";
const PAGE_SIZE: string = "1000";

// Pages of one Region at most: 10,000 NAT gateways.
export const AWS_NAT_GATEWAY_ADDRESSES_MAX_PAGES: number = 10;

// One page of the answer: each gateway's public IPs, and the token of the next.
export function readNatGatewayAddressesAnswer(text: string): {
  publicIpsByNatGatewayId: Map<string, Array<string>>;
  nextToken: string;
} {
  const root: AwsXmlElement = parseAwsXml(text);
  const publicIpsByNatGatewayId: Map<string, Array<string>> = new Map();

  for (const item of xmlList(xmlFind(root, "natGatewaySet"), "")) {
    const natGatewayId: string = xmlText(item, "natGatewayId").trim();

    if (!natGatewayId) {
      continue;
    }

    const addresses: Array<string> =
      publicIpsByNatGatewayId.get(natGatewayId) || [];

    for (const address of xmlList(item, "natGatewayAddressSet")) {
      const status: string = xmlText(address, "status").trim().toLowerCase();

      if (status === "failed") {
        continue;
      }

      const publicIp: string = xmlText(address, "publicIp").trim();

      if (publicIp && !addresses.includes(publicIp)) {
        addresses.push(publicIp);
      }
    }

    if (addresses.length > 0) {
      publicIpsByNatGatewayId.set(natGatewayId, addresses);
    }
  }

  // The answer's own token, never an item's.
  const nextToken: string =
    root.children
      .find((child: AwsXmlElement): boolean => {
        return child.name === "nextToken";
      })
      ?.text.trim() || "";

  return { publicIpsByNatGatewayId, nextToken };
}

/*
 * The public addresses of every NAT gateway in the Region. Throws only what
 * stops the whole listing: a credential AWS no longer takes. Anything else
 * (a refusal, the budget spent, a transient failure, an unreadable answer)
 * returns whatever addresses were read so far.
 */
export async function listNatGatewayPublicIps(
  options: AwsCloudControlOptions,
): Promise<Map<string, Array<string>>> {
  const publicIpsByNatGatewayId: Map<string, Array<string>> = new Map();
  let nextToken: string = "";

  try {
    for (
      let page: number = 0;
      page < AWS_NAT_GATEWAY_ADDRESSES_MAX_PAGES;
      page++
    ) {
      const body: Dictionary<string> = {
        Action: "DescribeNatGateways",
        Version: EC2_API_VERSION,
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
        step: `NAT gateway addresses request in ${options.region}`,
        providerTitle: PROVIDER_TITLE,
        now: options.now,
        timeoutInMs: options.timeoutInMs,
        sleep: options.sleep,
        budget: options.budget,
      });

      const read: {
        publicIpsByNatGatewayId: Map<string, Array<string>>;
        nextToken: string;
      } = readNatGatewayAddressesAnswer(answer.text);

      for (const [natGatewayId, ips] of read.publicIpsByNatGatewayId) {
        const existing: Array<string> =
          publicIpsByNatGatewayId.get(natGatewayId) || [];

        for (const ip of ips) {
          if (!existing.includes(ip)) {
            existing.push(ip);
          }
        }

        publicIpsByNatGatewayId.set(natGatewayId, existing);
      }

      if (!read.nextToken || read.nextToken === nextToken) {
        break;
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
  }

  return publicIpsByNatGatewayId;
}
