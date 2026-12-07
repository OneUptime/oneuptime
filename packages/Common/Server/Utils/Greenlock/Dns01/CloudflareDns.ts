import BadDataException from "../../../../Types/Exception/BadDataException";
import ServerException from "../../../../Types/Exception/ServerException";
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
 * HOST'S DNS-01 CHALLENGE THROUGH CLOUDFLARE'S API (#12984).
 *
 * ACME_DNS_CLOUDFLARE_API_TOKEN is an API token with Zone > Zone > Read, to
 * find HOST's zone by its name, and Zone > DNS > Edit, to add the
 * challenge's TXT record and remove it again. Cloudflare serves a record
 * from its name servers within seconds of the answer that adds it.
 */

export const CLOUDFLARE_API_URL: string =
  "https://api.cloudflare.com/client/v4";

// The shortest TTL Cloudflare takes on every plan.
export const CLOUDFLARE_RECORD_TTL_SECONDS: number = 120;

const TOKEN_HINT: string =
  "Check ACME_DNS_CLOUDFLARE_API_TOKEN: an API token of the Cloudflare account whose zone holds HOST, with Zone > Zone > Read and Zone > DNS > Edit for that zone.";

interface CloudflareAnswer {
  success?: unknown;
  errors?: unknown;
  result?: unknown;
}

type CloudflareObject = Record<string, unknown>;

const asObjects: (value: unknown) => Array<CloudflareObject> = (
  value: unknown,
): Array<CloudflareObject> => {
  return Array.isArray(value)
    ? value.filter((item: unknown): item is CloudflareObject => {
        return Boolean(item) && typeof item === "object";
      })
    : [];
};

// A TXT record's content, as Cloudflare may give it back in quotes.
const unquoted: (content: unknown) => string = (content: unknown): string => {
  const text: string = typeof content === "string" ? content.trim() : "";

  return text.length >= 2 && text.startsWith('"') && text.endsWith('"')
    ? text.slice(1, -1)
    : text;
};

export default class CloudflareDns implements AcmeDnsProvider {
  public readonly title: string = "Cloudflare";

  private readonly apiToken: string;
  private readonly send: DnsProviderHttpClient;
  // The records this process added, to remove each by its ID.
  private readonly added: Map<string, { zoneId: string; recordId: string }> =
    new Map();

  public constructor(options: {
    apiToken: string;
    httpClient?: DnsProviderHttpClient | undefined;
  }) {
    this.apiToken = options.apiToken;
    this.send = options.httpClient || sendDnsProviderRequest;
  }

  public async addTxtRecord(record: AcmeDnsRecord): Promise<void> {
    const zoneId: string = await this.findZoneId(record.name);
    const answer: CloudflareAnswer = await this.call({
      method: "POST",
      path: `/zones/${encodeURIComponent(zoneId)}/dns_records`,
      body: {
        type: "TXT",
        name: record.name,
        content: record.value,
        ttl: CLOUDFLARE_RECORD_TTL_SECONDS,
      },
      step: `add the TXT record ${record.name}`,
    });
    const created: unknown =
      answer.result && typeof answer.result === "object"
        ? (answer.result as CloudflareObject)["id"]
        : undefined;

    if (typeof created === "string" && created) {
      this.added.set(CloudflareDns.keyOf(record), {
        zoneId: zoneId,
        recordId: created,
      });
    }
  }

  public async removeTxtRecord(record: AcmeDnsRecord): Promise<void> {
    const key: string = CloudflareDns.keyOf(record);
    const known: { zoneId: string; recordId: string } | undefined =
      this.added.get(key);
    const zoneId: string = known
      ? known.zoneId
      : await this.findZoneId(record.name);
    const recordIds: Array<string> = known
      ? [known.recordId]
      : await this.findRecordIds(zoneId, record);

    for (const recordId of recordIds) {
      await this.call({
        method: "DELETE",
        path: `/zones/${encodeURIComponent(zoneId)}/dns_records/${encodeURIComponent(recordId)}`,
        step: `remove the TXT record ${record.name}`,
        // Removed meanwhile: nothing left to do.
        isGoneFine: true,
      });
    }

    this.added.delete(key);
  }

  private static keyOf(record: AcmeDnsRecord): string {
    return `${record.name.toLowerCase()} ${record.value}`;
  }

  // The zone whose name the record's name ends with, nearest first.
  private async findZoneId(recordName: string): Promise<string> {
    for (const candidate of zoneCandidatesOf(recordName)) {
      const answer: CloudflareAnswer = await this.call({
        method: "GET",
        path: `/zones?name=${encodeURIComponent(candidate)}`,
        step: `find the zone of ${recordName}`,
      });
      const zone: CloudflareObject | undefined = asObjects(answer.result).find(
        (item: CloudflareObject): boolean => {
          return (
            typeof item["name"] === "string" &&
            item["name"].toLowerCase() === candidate &&
            typeof item["id"] === "string"
          );
        },
      );

      if (zone) {
        return zone["id"] as string;
      }
    }

    throw new BadDataException(
      `Cloudflare has no zone that holds ${recordName}, as far as ACME_DNS_CLOUDFLARE_API_TOKEN may see. ${TOKEN_HINT}`,
    );
  }

  // The IDs of the zone's TXT records of that name and value.
  private async findRecordIds(
    zoneId: string,
    record: AcmeDnsRecord,
  ): Promise<Array<string>> {
    const answer: CloudflareAnswer = await this.call({
      method: "GET",
      path: `/zones/${encodeURIComponent(zoneId)}/dns_records?type=TXT&name=${encodeURIComponent(record.name)}`,
      step: `find the TXT record ${record.name}`,
    });

    return asObjects(answer.result)
      .filter((item: CloudflareObject): boolean => {
        return (
          unquoted(item["content"]) === record.value &&
          typeof item["id"] === "string"
        );
      })
      .map((item: CloudflareObject): string => {
        return item["id"] as string;
      });
  }

  private async call(data: {
    method: "GET" | "POST" | "DELETE";
    path: string;
    body?: CloudflareObject | undefined;
    // What the request is for, as the error says it: "add the TXT record ...".
    step: string;
    isGoneFine?: boolean | undefined;
  }): Promise<CloudflareAnswer> {
    let response: DnsProviderResponse;

    try {
      response = await this.send({
        method: data.method,
        url: `${CLOUDFLARE_API_URL}${data.path}`,
        headers: {
          Authorization: `Bearer ${this.apiToken}`,
          Accept: "application/json",
          ...(data.body ? { "Content-Type": "application/json" } : {}),
        },
        ...(data.body ? { body: JSON.stringify(data.body) } : {}),
      });
    } catch (error) {
      throw new ServerException(
        `OneUptime could not reach Cloudflare's API (api.cloudflare.com) to ${data.step}: ${reasonOfFailedRequest(error)}. Let this server make HTTPS requests to api.cloudflare.com, or set HTTPS_PROXY to the proxy it must go through.`,
      );
    }

    let answer: CloudflareAnswer = {};

    try {
      const parsed: unknown = JSON.parse(response.bodyText || "{}");

      if (parsed && typeof parsed === "object") {
        answer = parsed as CloudflareAnswer;
      }
    } catch {
      // Not JSON: its status says what happened.
    }

    if (
      response.status >= 200 &&
      response.status < 300 &&
      answer.success !== false
    ) {
      return answer;
    }

    if (data.isGoneFine && response.status === 404) {
      return answer;
    }

    const errors: string = asObjects(answer.errors)
      .map((error: CloudflareObject): string => {
        const message: string =
          typeof error["message"] === "string"
            ? error["message"].trim().replace(/\.$/, "")
            : "";

        return error["code"] !== undefined
          ? `${message} (${String(error["code"])})`
          : message;
      })
      .filter((text: string): boolean => {
        return text.length > 0;
      })
      .join("; ");

    // What to change, after what happened, when Cloudflare refuses the token.
    const hint: string =
      response.status === 401 || response.status === 403
        ? ` ${TOKEN_HINT}`
        : "";

    throw new BadDataException(
      `Cloudflare refused to ${data.step}: ${errors || `it answered ${response.status}`}.` +
        hint,
    );
  }
}
