import OutboundFetch from "../../OutboundFetch";

/*
 * WHAT A DNS PROVIDER DOES FOR HOST'S DNS-01 CHALLENGE (#12984), and how its
 * API is asked: through the outbound proxy, as every other request of the
 * server is (OutboundFetch).
 */

// A TXT record of the challenge: _acme-challenge.<HOST>, and its value.
export interface AcmeDnsRecord {
  name: string;
  value: string;
}

export interface AcmeDnsProvider {
  // Its name, as the order's errors say it: "Cloudflare".
  readonly title: string;

  /*
   * Adds the TXT record to the zone that holds it, and resolves once the
   * provider serves it. Throws, saying what to change, when the provider
   * refuses it.
   */
  addTxtRecord(record: AcmeDnsRecord): Promise<void>;

  // Removes it again; one that is not there any more is nothing to do.
  removeTxtRecord(record: AcmeDnsRecord): Promise<void>;
}

export interface DnsProviderRequest {
  method: "GET" | "POST" | "DELETE";
  url: string;
  headers: Record<string, string>;
  body?: string | undefined;
}

export interface DnsProviderResponse {
  status: number;
  bodyText: string;
}

/*
 * Sends one request to a provider's API: any answer, whatever its status,
 * is returned, and a request that got none throws.
 */
export type DnsProviderHttpClient = (
  request: DnsProviderRequest,
) => Promise<DnsProviderResponse>;

// How long one request to a provider's API may take.
export const DNS_PROVIDER_REQUEST_TIMEOUT_MS: number = 30 * 1000;

export const sendDnsProviderRequest: DnsProviderHttpClient = async (
  request: DnsProviderRequest,
): Promise<DnsProviderResponse> => {
  const response: Response = await OutboundFetch.fetch(request.url, {
    method: request.method,
    headers: request.headers,
    ...(request.body !== undefined ? { body: request.body } : {}),
    signal: AbortSignal.timeout(DNS_PROVIDER_REQUEST_TIMEOUT_MS),
  });

  return { status: response.status, bodyText: await response.text() };
};

/*
 * The zones that could hold a challenge's record, nearest first: for
 * _acme-challenge.oneuptime.example.com, oneuptime.example.com and then
 * example.com. Never a top-level domain alone.
 */
export const zoneCandidatesOf: (recordName: string) => Array<string> = (
  recordName: string,
): Array<string> => {
  const labels: Array<string> = recordName
    .toLowerCase()
    .replace(/\.$/, "")
    .split(".")
    .filter((label: string): boolean => {
      return label.length > 0;
    });

  if (labels[0] === "_acme-challenge") {
    labels.shift();
  }

  const candidates: Array<string> = [];

  for (let start: number = 0; start <= labels.length - 2; start++) {
    candidates.push(labels.slice(start).join("."));
  }

  return candidates;
};

// The words of a request that got no answer, without what it sent.
export const reasonOfFailedRequest: (error: unknown) => string = (
  error: unknown,
): string => {
  if (error && typeof error === "object") {
    const named: { name?: unknown; message?: unknown; cause?: unknown } =
      error as { name?: unknown; message?: unknown; cause?: unknown };

    if (named.name === "TimeoutError") {
      return `no answer within ${DNS_PROVIDER_REQUEST_TIMEOUT_MS / 1000} seconds`;
    }

    const cause: unknown = named.cause;

    if (cause && typeof cause === "object") {
      const code: unknown = (cause as { code?: unknown }).code;

      if (typeof code === "string" && code) {
        return code;
      }
    }

    if (typeof named.message === "string" && named.message) {
      return named.message;
    }
  }

  return String(error);
};
