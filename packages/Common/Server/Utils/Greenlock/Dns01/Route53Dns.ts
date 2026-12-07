import BadDataException from "../../../../Types/Exception/BadDataException";
import ServerException from "../../../../Types/Exception/ServerException";
import AwsDefaultCredentialChain, {
  AwsChainCredentials,
} from "../../Aws/AwsDefaultCredentialChain";
import {
  awsErrorCodeOf,
  awsErrorMessageOf,
  readXmlTag,
  readXmlTags,
} from "../../CloudConnection/Aws/AwsApi";
import AwsSecurityHubClient, {
  AwsSigV4SignResult,
} from "../../SecurityEvent/Connectors/AwsSecurityHub/AwsSecurityHubClient";
import {
  AcmeDnsProvider,
  AcmeDnsRecord,
  DnsProviderHttpClient,
  DnsProviderResponse,
  reasonOfFailedRequest,
  sendDnsProviderRequest,
  zoneCandidatesOf,
} from "./AcmeDnsProvider";

/*
 * HOST'S DNS-01 CHALLENGE THROUGH AMAZON ROUTE 53 (#12984).
 *
 * Signed with ACME_DNS_ROUTE53_ACCESS_KEY_ID and
 * ACME_DNS_ROUTE53_SECRET_ACCESS_KEY, or, without them, with the server's
 * own AWS credentials, found where every AWS SDK finds them: an IAM role of
 * the instance, the task or the pod (AwsDefaultCredentialChain). They may
 * list hosted zones by name (route53:ListHostedZonesByName, unless
 * ACME_DNS_ROUTE53_HOSTED_ZONE_ID names HOST's), change their record sets
 * (route53:ChangeResourceRecordSets) and read a change
 * (route53:GetChange). The record is served once Route 53 says the change
 * is INSYNC: on all of its name servers.
 */

export const ROUTE53_HOST: string = "route53.amazonaws.com";
// Route 53 has one endpoint, signed for us-east-1.
const ROUTE53_SIGNING_REGION: string = "us-east-1";
const ROUTE53_API_PATH: string = "/2013-04-01";
const ROUTE53_XML_NAMESPACE: string =
  "https://route53.amazonaws.com/doc/2013-04-01/";

export const ROUTE53_RECORD_TTL_SECONDS: number = 60;

// How often a change is asked about, and for how long, until it is INSYNC.
export const ROUTE53_CHANGE_POLL_MS: number = 5 * 1000;
export const ROUTE53_CHANGE_WAIT_MS: number = 3 * 60 * 1000;

// A hosted zone's or a change's ID: letters and digits.
const ROUTE53_ID: RegExp = /^[A-Za-z0-9]+$/;

// How Route 53 says a record to delete is gone already.
const NOT_FOUND_MESSAGE: RegExp = /not found/i;

const CREDENTIALS_HINT: string =
  "Check ACME_DNS_ROUTE53_ACCESS_KEY_ID and ACME_DNS_ROUTE53_SECRET_ACCESS_KEY, or the IAM role of the server when they are empty.";

const PERMISSIONS_HINT: string =
  "The IAM user or role needs route53:ListHostedZonesByName, route53:ChangeResourceRecordSets and route53:GetChange, on HOST's hosted zone.";

export interface Route53Credentials {
  accessKeyId: string;
  secretAccessKey: string;
  sessionToken?: string | null | undefined;
}

// The ID without the "/hostedzone/" or "/change/" Route 53 writes before it.
const bareId: (id: string) => string = (id: string): string => {
  return id.trim().split("/").pop() || "";
};

const xmlText: (text: string) => string = (text: string): string => {
  return text
    .split("&")
    .join("&amp;")
    .split("<")
    .join("&lt;")
    .split(">")
    .join("&gt;");
};

export default class Route53Dns implements AcmeDnsProvider {
  public readonly title: string = "Amazon Route 53";

  private readonly credentials: Route53Credentials | null;
  private readonly hostedZoneId: string | null;
  private readonly send: DnsProviderHttpClient;
  private readonly readServerCredentials: () => Promise<Route53Credentials>;
  private readonly now: () => Date;
  private readonly sleep: (milliseconds: number) => Promise<void>;

  public constructor(options: {
    // Null: the server's own AWS credentials.
    credentials: Route53Credentials | null;
    // Null: the public hosted zone whose name HOST ends with.
    hostedZoneId: string | null;
    httpClient?: DnsProviderHttpClient | undefined;
    serverCredentials?: (() => Promise<Route53Credentials>) | undefined;
    now?: (() => Date) | undefined;
    sleep?: ((milliseconds: number) => Promise<void>) | undefined;
  }) {
    this.credentials = options.credentials;
    this.hostedZoneId = options.hostedZoneId
      ? bareId(options.hostedZoneId)
      : null;
    this.send = options.httpClient || sendDnsProviderRequest;
    this.readServerCredentials =
      options.serverCredentials ||
      (async (): Promise<Route53Credentials> => {
        const found: AwsChainCredentials =
          await AwsDefaultCredentialChain.getShared().getCredentials({
            regionHint: ROUTE53_SIGNING_REGION,
          });

        return found;
      });
    this.now =
      options.now ||
      ((): Date => {
        return new Date();
      });
    this.sleep =
      options.sleep ||
      ((milliseconds: number): Promise<void> => {
        return new Promise((resolve: () => void) => {
          setTimeout(resolve, milliseconds);
        });
      });

    if (this.hostedZoneId !== null && !ROUTE53_ID.test(this.hostedZoneId)) {
      throw new BadDataException(
        `ACME_DNS_ROUTE53_HOSTED_ZONE_ID is "${options.hostedZoneId}", which is not a hosted zone's ID: set it to one such as Z0123456789ABCDEFGHIJ, or leave it empty to find HOST's zone by its name.`,
      );
    }
  }

  public async addTxtRecord(record: AcmeDnsRecord): Promise<void> {
    const zoneId: string = await this.findHostedZoneId(record.name);
    const changeId: string = await this.change(zoneId, "UPSERT", record);

    await this.waitUntilInSync(changeId, record);
  }

  public async removeTxtRecord(record: AcmeDnsRecord): Promise<void> {
    const zoneId: string = await this.findHostedZoneId(record.name);

    await this.change(zoneId, "DELETE", record);
  }

  // The public hosted zone whose name the record's name ends with, nearest first.
  private async findHostedZoneId(recordName: string): Promise<string> {
    if (this.hostedZoneId) {
      return this.hostedZoneId;
    }

    for (const candidate of zoneCandidatesOf(recordName)) {
      const xml: string = await this.call({
        method: "GET",
        path: `${ROUTE53_API_PATH}/hostedzonesbyname`,
        query: { dnsname: candidate, maxitems: "10" },
        step: `find the hosted zone of ${recordName}`,
      });

      for (const zone of readXmlTags(xml, "HostedZone")) {
        const name: string = readXmlTag(zone, "Name")
          .toLowerCase()
          .replace(/\.$/, "");
        const isPrivate: boolean = readXmlTag(zone, "PrivateZone") === "true";
        const id: string = bareId(readXmlTag(zone, "Id"));

        if (name === candidate && !isPrivate && ROUTE53_ID.test(id)) {
          return id;
        }
      }
    }

    throw new BadDataException(
      `Amazon Route 53 has no public hosted zone that holds ${recordName}, as far as these AWS credentials may see. Set ACME_DNS_ROUTE53_HOSTED_ZONE_ID to the ID of HOST's public hosted zone, or use the credentials of the account that has it. ${PERMISSIONS_HINT}`,
    );
  }

  // Sends the change, and returns its ID.
  private async change(
    zoneId: string,
    action: "UPSERT" | "DELETE",
    record: AcmeDnsRecord,
  ): Promise<string> {
    const body: string = [
      '<?xml version="1.0" encoding="UTF-8"?>',
      `<ChangeResourceRecordSetsRequest xmlns="${ROUTE53_XML_NAMESPACE}">`,
      "<ChangeBatch>",
      "<Comment>OneUptime: the ACME DNS-01 challenge of a certificate</Comment>",
      "<Changes><Change>",
      `<Action>${action}</Action>`,
      "<ResourceRecordSet>",
      `<Name>${xmlText(record.name)}</Name>`,
      "<Type>TXT</Type>",
      `<TTL>${ROUTE53_RECORD_TTL_SECONDS}</TTL>`,
      `<ResourceRecords><ResourceRecord><Value>"${xmlText(record.value)}"</Value></ResourceRecord></ResourceRecords>`,
      "</ResourceRecordSet>",
      "</Change></Changes>",
      "</ChangeBatch>",
      "</ChangeResourceRecordSetsRequest>",
    ].join("");

    const xml: string = await this.call({
      method: "POST",
      path: `${ROUTE53_API_PATH}/hostedzone/${zoneId}/rrset`,
      body: body,
      step:
        action === "UPSERT"
          ? `add the TXT record ${record.name}`
          : `remove the TXT record ${record.name}`,
      // A record that is not there any more is removed already.
      isGoneFine: action === "DELETE",
    });

    return bareId(readXmlTag(xml, "Id"));
  }

  // Waits until every name server of Route 53 serves the change.
  private async waitUntilInSync(
    changeId: string,
    record: AcmeDnsRecord,
  ): Promise<void> {
    if (!ROUTE53_ID.test(changeId)) {
      return;
    }

    const deadline: number = this.now().getTime() + ROUTE53_CHANGE_WAIT_MS;

    for (;;) {
      const xml: string = await this.call({
        method: "GET",
        path: `${ROUTE53_API_PATH}/change/${changeId}`,
        step: `see whether the TXT record ${record.name} is served`,
      });

      if (readXmlTag(xml, "Status") === "INSYNC") {
        return;
      }

      if (this.now().getTime() + ROUTE53_CHANGE_POLL_MS > deadline) {
        throw new ServerException(
          `Amazon Route 53 did not serve the TXT record ${record.name} within ${ROUTE53_CHANGE_WAIT_MS / 60000} minutes of adding it (change ${changeId} is still PENDING). OneUptime orders again by itself.`,
        );
      }

      await this.sleep(ROUTE53_CHANGE_POLL_MS);
    }
  }

  private async signingCredentials(): Promise<Route53Credentials> {
    if (this.credentials) {
      return this.credentials;
    }

    try {
      return await this.readServerCredentials();
    } catch (error) {
      throw new BadDataException(
        `OneUptime found no AWS credentials to change HOST's DNS records in Amazon Route 53 with: ${reasonOfFailedRequest(error)}. Set ACME_DNS_ROUTE53_ACCESS_KEY_ID and ACME_DNS_ROUTE53_SECRET_ACCESS_KEY, or give the server an IAM role that may.`,
      );
    }
  }

  private async call(data: {
    method: "GET" | "POST";
    path: string;
    query?: Record<string, string> | undefined;
    body?: string | undefined;
    // What the request is for, as the error says it: "add the TXT record ...".
    step: string;
    isGoneFine?: boolean | undefined;
  }): Promise<string> {
    const credentials: Route53Credentials = await this.signingCredentials();
    const body: string = data.body || "";
    const headers: Record<string, string> = data.body
      ? { "Content-Type": "application/xml" }
      : {};
    const signed: AwsSigV4SignResult = AwsSecurityHubClient.signRequest({
      method: data.method,
      host: ROUTE53_HOST,
      path: data.path,
      query: data.query,
      headers: headers,
      body: body,
      accessKeyId: credentials.accessKeyId.trim(),
      secretAccessKey: credentials.secretAccessKey,
      sessionToken: credentials.sessionToken || undefined,
      region: ROUTE53_SIGNING_REGION,
      service: "route53",
      date: this.now(),
    });
    // Encoded as the signature encodes it.
    const query: string = Object.keys(data.query || {})
      .map((name: string): string => {
        return `${AwsSecurityHubClient.uriEncode(name)}=${AwsSecurityHubClient.uriEncode((data.query || {})[name] || "")}`;
      })
      .join("&");

    let response: DnsProviderResponse;

    try {
      response = await this.send({
        method: data.method,
        url: `https://${ROUTE53_HOST}${data.path}${query ? `?${query}` : ""}`,
        headers: signed.headers as Record<string, string>,
        ...(data.body ? { body: body } : {}),
      });
    } catch (error) {
      throw new ServerException(
        `OneUptime could not reach Amazon Route 53 (${ROUTE53_HOST}) to ${data.step}: ${reasonOfFailedRequest(error)}. Let this server make HTTPS requests to ${ROUTE53_HOST}, or set HTTPS_PROXY to the proxy it must go through.`,
      );
    }

    if (response.status >= 200 && response.status < 300) {
      return response.bodyText;
    }

    const code: string = awsErrorCodeOf(response.bodyText);
    // Without its full stop: the code follows it.
    const message: string = awsErrorMessageOf(response.bodyText).replace(
      /\.$/,
      "",
    );

    if (data.isGoneFine && NOT_FOUND_MESSAGE.test(message)) {
      return "";
    }

    // AWS answers 403 to keys it does not know, too: their codes come first.
    const hint: string =
      code === "InvalidClientTokenId" ||
      code === "SignatureDoesNotMatch" ||
      code === "UnrecognizedClientException" ||
      code === "ExpiredToken"
        ? ` ${CREDENTIALS_HINT}`
        : code === "AccessDenied" || response.status === 403
          ? ` ${PERMISSIONS_HINT}`
          : "";

    // What happened, then what to change.
    throw new BadDataException(
      `Amazon Route 53 refused to ${data.step}: ${message || `it answered ${response.status}`}${code ? ` (${code})` : ""}.` +
        hint,
    );
  }
}
