/**
 * The ACME server certificates are ordered from, and the DNS providers that
 * add HOST's TXT record for DNS-01 (#12984): their settings, read as config.env
 * and the Helm chart set them, and their APIs, asked as they answer.
 *
 * No request leaves the test: each provider is handed an HTTP client that
 * answers as Cloudflare's and Route 53's APIs do.
 */

import AcmeServer, {
  LETS_ENCRYPT_DIRECTORY_URL,
} from "../../../../Server/Utils/Greenlock/AcmeServer";
import AcmeDnsChallenge from "../../../../Server/Utils/Greenlock/Dns01/AcmeDnsChallenge";
import {
  AcmeDnsProvider,
  AcmeDnsRecord,
  DnsProviderRequest,
  DnsProviderResponse,
  zoneCandidatesOf,
} from "../../../../Server/Utils/Greenlock/Dns01/AcmeDnsProvider";
import CloudflareDns from "../../../../Server/Utils/Greenlock/Dns01/CloudflareDns";
import Route53Dns, {
  ROUTE53_CHANGE_POLL_MS,
} from "../../../../Server/Utils/Greenlock/Dns01/Route53Dns";
import { describe, expect, test } from "@jest/globals";

const RECORD: AcmeDnsRecord = {
  name: "_acme-challenge.oneuptime.example.com",
  value: "txt-value-digest",
};

const NOW: Date = new Date("2026-12-04T12:07:00.000Z");

type Answer = DnsProviderResponse | Error;

interface FakeApi {
  requests: Array<DnsProviderRequest>;
  send: (request: DnsProviderRequest) => Promise<DnsProviderResponse>;
}

// An API that answers each request as `answer` says, and keeps them all.
function fakeApi(answer: (request: DnsProviderRequest) => Answer): FakeApi {
  const requests: Array<DnsProviderRequest> = [];

  return {
    requests: requests,
    send: async (request: DnsProviderRequest): Promise<DnsProviderResponse> => {
      requests.push(request);

      const result: Answer = answer(request);

      if (result instanceof Error) {
        throw result;
      }

      return result;
    },
  };
}

function linesOf(api: FakeApi): Array<string> {
  return api.requests.map((request: DnsProviderRequest): string => {
    return `${request.method} ${request.url}`;
  });
}

function json(status: number, body: unknown): DnsProviderResponse {
  return { status: status, bodyText: JSON.stringify(body) };
}

function xml(status: number, body: string): DnsProviderResponse {
  return {
    status: status,
    bodyText: `<?xml version="1.0" encoding="UTF-8"?>\n${body}`,
  };
}

// What fetch throws for a request that got no answer.
function refused(): Error {
  return Object.assign(new TypeError("fetch failed"), {
    cause: { code: "ECONNREFUSED" },
  });
}

describe("AcmeServer: the ACME server orders go to", () => {
  test("Let's Encrypt, with no setting", () => {
    expect(AcmeServer.read({})).toEqual({
      directoryUrl: LETS_ENCRYPT_DIRECTORY_URL,
      host: "acme-v02.api.letsencrypt.org",
      isLetsEncrypt: true,
      externalAccountBinding: null,
    });
  });

  test("the directory ACME_DIRECTORY_URL names, with its external account binding", () => {
    expect(
      AcmeServer.read({
        ACME_DIRECTORY_URL:
          " https://CA.example.internal:9000/acme/acme/directory ",
        ACME_EAB_KID: " kid-1 ",
        ACME_EAB_HMAC_KEY: "aG1hYy1rZXk",
      }),
    ).toEqual({
      directoryUrl: "https://CA.example.internal:9000/acme/acme/directory",
      host: "ca.example.internal",
      isLetsEncrypt: false,
      externalAccountBinding: { kid: "kid-1", hmacKey: "aG1hYy1rZXk" },
    });
  });

  test("Let's Encrypt's staging directory is Let's Encrypt's", () => {
    expect(
      AcmeServer.isLetsEncrypt({
        ACME_DIRECTORY_URL:
          "https://acme-staging-v02.api.letsencrypt.org/directory",
      }),
    ).toBe(true);
  });

  test.each([
    [
      "not a URL",
      { ACME_DIRECTORY_URL: "ca.example.internal/directory" },
      'ACME_DIRECTORY_URL is "ca.example.internal/directory", which is not a URL.',
    ],
    [
      "not https",
      { ACME_DIRECTORY_URL: "http://ca.example.internal/directory" },
      "an ACME server is asked over HTTPS alone",
    ],
    [
      "a key ID without its HMAC key",
      { ACME_EAB_KID: "kid-1" },
      "ACME_EAB_KID is set, and ACME_EAB_HMAC_KEY is empty",
    ],
    [
      "an HMAC key without its key ID",
      { ACME_EAB_HMAC_KEY: "aG1hYy1rZXk" },
      "ACME_EAB_HMAC_KEY is set, and ACME_EAB_KID is empty",
    ],
  ])(
    "%s says what to change, and counts as another server's",
    (_kind: string, env: NodeJS.ProcessEnv, words: string) => {
      expect(() => {
        return AcmeServer.read(env);
      }).toThrow(words);
      expect(AcmeServer.isLetsEncrypt(env)).toBe(false);
    },
  );
});

describe("AcmeDnsChallenge: the DNS provider ACME_DNS_PROVIDER names", () => {
  test("the record a name is proved with", () => {
    expect(AcmeDnsChallenge.recordNameFor("OneUptime.Example.com.")).toBe(
      "_acme-challenge.oneuptime.example.com",
    );
  });

  test("the zones that could hold it, nearest first, never a top-level domain alone", () => {
    expect(zoneCandidatesOf(`${RECORD.name}.`)).toEqual([
      "oneuptime.example.com",
      "example.com",
    ]);
  });

  test("none: HOST's name is proved on port 80", async () => {
    expect(AcmeDnsChallenge.isConfigured({})).toBe(false);
    expect(await AcmeDnsChallenge.readProvider({})).toBeNull();
  });

  test("Cloudflare, with its API token", async () => {
    const provider: AcmeDnsProvider | null =
      await AcmeDnsChallenge.readProvider({
        ACME_DNS_PROVIDER: " Cloudflare ",
        ACME_DNS_CLOUDFLARE_API_TOKEN: "token-1",
      });

    expect(provider).toBeInstanceOf(CloudflareDns);
    expect(
      AcmeDnsChallenge.providerTitle({ ACME_DNS_PROVIDER: "cloudflare" }),
    ).toBe("Cloudflare");
  });

  test("Route 53, with the server's own AWS credentials when no keys are set", async () => {
    const provider: AcmeDnsProvider | null =
      await AcmeDnsChallenge.readProvider({ ACME_DNS_PROVIDER: "route53" });

    expect(provider).toBeInstanceOf(Route53Dns);
    expect(provider?.title).toBe("Amazon Route 53");
  });

  test.each([
    [
      { ACME_DNS_PROVIDER: "cloudflare" },
      "ACME_DNS_PROVIDER is cloudflare, and ACME_DNS_CLOUDFLARE_API_TOKEN is empty",
    ],
    [
      {
        ACME_DNS_PROVIDER: "route53",
        ACME_DNS_ROUTE53_ACCESS_KEY_ID: "AKIDEXAMPLE",
      },
      "ACME_DNS_ROUTE53_ACCESS_KEY_ID is set, and ACME_DNS_ROUTE53_SECRET_ACCESS_KEY is empty",
    ],
    [
      {
        ACME_DNS_PROVIDER: "route53",
        ACME_DNS_ROUTE53_HOSTED_ZONE_ID: "Z01; DROP",
      },
      'ACME_DNS_ROUTE53_HOSTED_ZONE_ID is "Z01; DROP", which is not a hosted zone\'s ID',
    ],
    [
      { ACME_DNS_PROVIDER: "godaddy" },
      'ACME_DNS_PROVIDER is "godaddy", which is not a DNS provider OneUptime can add records with: set cloudflare or route53',
    ],
  ])(
    "%j says what to change",
    async (env: NodeJS.ProcessEnv, words: string) => {
      await expect(AcmeDnsChallenge.readProvider(env)).rejects.toThrow(words);
    },
  );
});

describe("CloudflareDns", () => {
  const API: string = "https://api.cloudflare.com/client/v4";

  test("adds the record in the zone that holds HOST, and removes it by its ID", async () => {
    const api: FakeApi = fakeApi((request: DnsProviderRequest): Answer => {
      if (request.url === `${API}/zones?name=oneuptime.example.com`) {
        return json(200, { success: true, result: [] });
      }

      if (request.url === `${API}/zones?name=example.com`) {
        return json(200, {
          success: true,
          result: [{ id: "zone-1", name: "example.com" }],
        });
      }

      if (request.method === "POST" || request.method === "DELETE") {
        return json(200, { success: true, result: { id: "record-1" } });
      }

      return json(404, { success: false, errors: [] });
    });
    const cloudflare: CloudflareDns = new CloudflareDns({
      apiToken: "token-1",
      httpClient: api.send,
    });

    await cloudflare.addTxtRecord(RECORD);
    await cloudflare.removeTxtRecord(RECORD);

    expect(linesOf(api)).toEqual([
      `GET ${API}/zones?name=oneuptime.example.com`,
      `GET ${API}/zones?name=example.com`,
      `POST ${API}/zones/zone-1/dns_records`,
      `DELETE ${API}/zones/zone-1/dns_records/record-1`,
    ]);
    expect(JSON.parse(api.requests[2]!.body || "")).toEqual({
      type: "TXT",
      name: RECORD.name,
      content: RECORD.value,
      ttl: 120,
    });
    expect(api.requests[0]!.headers["Authorization"]).toBe("Bearer token-1");
  });

  test("removes a record another process added, found by its name and value, and one gone meanwhile is nothing to do", async () => {
    const api: FakeApi = fakeApi((request: DnsProviderRequest): Answer => {
      if (request.url === `${API}/zones?name=oneuptime.example.com`) {
        return json(200, {
          success: true,
          result: [{ id: "zone-1", name: "oneuptime.example.com" }],
        });
      }

      if (request.method === "GET") {
        return json(200, {
          success: true,
          result: [
            { id: "record-1", content: `"${RECORD.value}"` },
            { id: "record-2", content: "another order's value" },
          ],
        });
      }

      return json(404, {
        success: false,
        errors: [{ code: 81044, message: "Record does not exist." }],
      });
    });

    await new CloudflareDns({
      apiToken: "token-1",
      httpClient: api.send,
    }).removeTxtRecord(RECORD);

    expect(linesOf(api)).toEqual([
      `GET ${API}/zones?name=oneuptime.example.com`,
      `GET ${API}/zones/zone-1/dns_records?type=TXT&name=_acme-challenge.oneuptime.example.com`,
      `DELETE ${API}/zones/zone-1/dns_records/record-1`,
    ]);
  });

  test("a token that may not edit the zone: Cloudflare's words, and the permissions it needs", async () => {
    const api: FakeApi = fakeApi((request: DnsProviderRequest): Answer => {
      if (request.method === "GET") {
        return json(200, {
          success: true,
          result: [{ id: "zone-1", name: "oneuptime.example.com" }],
        });
      }

      return json(403, {
        success: false,
        errors: [{ code: 10000, message: "Authentication error" }],
      });
    });

    await expect(
      new CloudflareDns({
        apiToken: "token-1",
        httpClient: api.send,
      }).addTxtRecord(RECORD),
    ).rejects.toThrow(
      "Cloudflare refused to add the TXT record _acme-challenge.oneuptime.example.com: Authentication error (10000). Check ACME_DNS_CLOUDFLARE_API_TOKEN: an API token of the Cloudflare account whose zone holds HOST, with Zone > Zone > Read and Zone > DNS > Edit for that zone.",
    );
  });

  test("no zone the token may see", async () => {
    const api: FakeApi = fakeApi((): Answer => {
      return json(200, { success: true, result: [] });
    });

    await expect(
      new CloudflareDns({
        apiToken: "token-1",
        httpClient: api.send,
      }).addTxtRecord(RECORD),
    ).rejects.toThrow(
      "Cloudflare has no zone that holds _acme-challenge.oneuptime.example.com, as far as ACME_DNS_CLOUDFLARE_API_TOKEN may see.",
    );
  });

  test("its API out of reach", async () => {
    const api: FakeApi = fakeApi((): Answer => {
      return refused();
    });

    await expect(
      new CloudflareDns({
        apiToken: "token-1",
        httpClient: api.send,
      }).addTxtRecord(RECORD),
    ).rejects.toThrow(
      "OneUptime could not reach Cloudflare's API (api.cloudflare.com) to find the zone of _acme-challenge.oneuptime.example.com: ECONNREFUSED. Let this server make HTTPS requests to api.cloudflare.com, or set HTTPS_PROXY to the proxy it must go through.",
    );
  });
});

describe("Route53Dns", () => {
  const API: string = "https://route53.amazonaws.com/2013-04-01";
  const KEYS: { accessKeyId: string; secretAccessKey: string } = {
    accessKeyId: "AKIDEXAMPLE",
    secretAccessKey: "secret-access-key-example",
  };

  const hostedZones: (
    zones: Array<{ id: string; name: string; isPrivate?: boolean }>,
  ) => DnsProviderResponse = (
    zones: Array<{ id: string; name: string; isPrivate?: boolean }>,
  ): DnsProviderResponse => {
    return xml(
      200,
      `<ListHostedZonesByNameResponse xmlns="https://route53.amazonaws.com/doc/2013-04-01/"><HostedZones>${zones
        .map((zone: { id: string; name: string; isPrivate?: boolean }) => {
          return `<HostedZone><Id>/hostedzone/${zone.id}</Id><Name>${zone.name}.</Name><CallerReference>ref</CallerReference><Config><PrivateZone>${zone.isPrivate ? "true" : "false"}</PrivateZone></Config><ResourceRecordSetCount>3</ResourceRecordSetCount></HostedZone>`;
        })
        .join(
          "",
        )}</HostedZones><IsTruncated>false</IsTruncated><MaxItems>10</MaxItems></ListHostedZonesByNameResponse>`,
    );
  };

  const changeInfo: (status: string) => DnsProviderResponse = (
    status: string,
  ): DnsProviderResponse => {
    return xml(
      200,
      `<ChangeResourceRecordSetsResponse xmlns="https://route53.amazonaws.com/doc/2013-04-01/"><ChangeInfo><Id>/change/C0001</Id><Status>${status}</Status><SubmittedAt>2026-12-04T12:07:00.000Z</SubmittedAt></ChangeInfo></ChangeResourceRecordSetsResponse>`,
    );
  };

  const awsError: (
    status: number,
    code: string,
    message: string,
  ) => DnsProviderResponse = (
    status: number,
    code: string,
    message: string,
  ): DnsProviderResponse => {
    return xml(
      status,
      `<ErrorResponse xmlns="https://route53.amazonaws.com/doc/2013-04-01/"><Error><Type>Sender</Type><Code>${code}</Code><Message>${message}</Message></Error><RequestId>request-1</RequestId></ErrorResponse>`,
    );
  };

  test("adds the record in HOST's public hosted zone, signed, and waits until Route 53 serves it", async () => {
    let polls: number = 0;
    const sleeps: Array<number> = [];
    const api: FakeApi = fakeApi((request: DnsProviderRequest): Answer => {
      if (request.url.includes("?dnsname=oneuptime.example.com&")) {
        return hostedZones([
          { id: "ZPRIVATE1", name: "oneuptime.example.com", isPrivate: true },
          { id: "ZOTHER1", name: "oneuptime.example.net" },
        ]);
      }

      if (request.url.includes("?dnsname=example.com&")) {
        return hostedZones([{ id: "Z0123456789ABC", name: "example.com" }]);
      }

      if (request.method === "POST") {
        return changeInfo("PENDING");
      }

      polls++;

      return changeInfo(polls < 3 ? "PENDING" : "INSYNC");
    });

    await new Route53Dns({
      credentials: KEYS,
      hostedZoneId: null,
      httpClient: api.send,
      now: (): Date => {
        return NOW;
      },
      sleep: async (milliseconds: number): Promise<void> => {
        sleeps.push(milliseconds);
      },
    }).addTxtRecord(RECORD);

    expect(linesOf(api)).toEqual([
      `GET ${API}/hostedzonesbyname?dnsname=oneuptime.example.com&maxitems=10`,
      `GET ${API}/hostedzonesbyname?dnsname=example.com&maxitems=10`,
      `POST ${API}/hostedzone/Z0123456789ABC/rrset`,
      `GET ${API}/change/C0001`,
      `GET ${API}/change/C0001`,
      `GET ${API}/change/C0001`,
    ]);
    expect(sleeps).toEqual([ROUTE53_CHANGE_POLL_MS, ROUTE53_CHANGE_POLL_MS]);

    const change: string = api.requests[2]!.body || "";

    expect(change).toContain("<Action>UPSERT</Action>");
    expect(change).toContain(`<Name>${RECORD.name}</Name><Type>TXT</Type>`);
    expect(change).toContain(`<Value>"${RECORD.value}"</Value>`);
    expect(api.requests[0]!.headers["Authorization"]).toContain(
      "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20261204/us-east-1/route53/aws4_request, SignedHeaders=host;x-amz-date, Signature=",
    );
    expect(api.requests[2]!.headers["Authorization"]).toContain(
      "SignedHeaders=content-type;host;x-amz-date, Signature=",
    );
  });

  test("the hosted zone ACME_DNS_ROUTE53_HOSTED_ZONE_ID names, as Route 53 writes it too, with the server's own credentials", async () => {
    const api: FakeApi = fakeApi((request: DnsProviderRequest): Answer => {
      return changeInfo(request.method === "POST" ? "PENDING" : "INSYNC");
    });

    await new Route53Dns({
      credentials: null,
      hostedZoneId: "/hostedzone/Z0123456789ABC",
      httpClient: api.send,
      serverCredentials: async () => {
        return {
          accessKeyId: "ASIAROLEEXAMPLE",
          secretAccessKey: "secret",
          sessionToken: "session-1",
        };
      },
      now: (): Date => {
        return NOW;
      },
    }).addTxtRecord(RECORD);

    expect(linesOf(api)).toEqual([
      `POST ${API}/hostedzone/Z0123456789ABC/rrset`,
      `GET ${API}/change/C0001`,
    ]);
    expect(api.requests[0]!.headers["X-Amz-Security-Token"]).toBe("session-1");
    expect(api.requests[0]!.headers["Authorization"]).toContain(
      "Credential=ASIAROLEEXAMPLE/",
    );
  });

  test("removes the record, and one that is gone is nothing to do", async () => {
    const api: FakeApi = fakeApi((): Answer => {
      return xml(
        400,
        `<InvalidChangeBatch xmlns="https://route53.amazonaws.com/doc/2013-04-01/"><Messages><Message>Tried to delete resource record set [name='_acme-challenge.oneuptime.example.com.', type='TXT'] but it was not found</Message></Messages><RequestId>request-1</RequestId></InvalidChangeBatch>`,
      );
    });

    await new Route53Dns({
      credentials: KEYS,
      hostedZoneId: "Z0123456789ABC",
      httpClient: api.send,
    }).removeTxtRecord(RECORD);

    expect(linesOf(api)).toEqual([
      `POST ${API}/hostedzone/Z0123456789ABC/rrset`,
    ]);
    expect(api.requests[0]!.body).toContain("<Action>DELETE</Action>");
  });

  test.each([
    [
      "credentials that may not change the zone",
      awsError(
        403,
        "AccessDenied",
        "User: arn:aws:iam::123456789012:user/oneuptime is not authorized to perform: route53:ChangeResourceRecordSets",
      ),
      "Amazon Route 53 refused to add the TXT record _acme-challenge.oneuptime.example.com: User: arn:aws:iam::123456789012:user/oneuptime is not authorized to perform: route53:ChangeResourceRecordSets (AccessDenied). The IAM user or role needs route53:ListHostedZonesByName, route53:ChangeResourceRecordSets and route53:GetChange, on HOST's hosted zone.",
    ],
    [
      "keys AWS does not know",
      awsError(
        403,
        "InvalidClientTokenId",
        "The security token included in the request is invalid.",
      ),
      "Amazon Route 53 refused to add the TXT record _acme-challenge.oneuptime.example.com: The security token included in the request is invalid (InvalidClientTokenId). Check ACME_DNS_ROUTE53_ACCESS_KEY_ID and ACME_DNS_ROUTE53_SECRET_ACCESS_KEY, or the IAM role of the server when they are empty.",
    ],
  ])(
    "%s: AWS's words, and what to check",
    async (_kind: string, answer: DnsProviderResponse, words: string) => {
      const api: FakeApi = fakeApi((): Answer => {
        return answer;
      });

      await expect(
        new Route53Dns({
          credentials: KEYS,
          hostedZoneId: "Z0123456789ABC",
          httpClient: api.send,
        }).addTxtRecord(RECORD),
      ).rejects.toThrow(words);
    },
  );

  test("no public hosted zone that holds HOST", async () => {
    const api: FakeApi = fakeApi((): Answer => {
      return hostedZones([
        { id: "ZPRIVATE1", name: "example.com", isPrivate: true },
      ]);
    });

    await expect(
      new Route53Dns({
        credentials: KEYS,
        hostedZoneId: null,
        httpClient: api.send,
      }).addTxtRecord(RECORD),
    ).rejects.toThrow(
      "Amazon Route 53 has no public hosted zone that holds _acme-challenge.oneuptime.example.com, as far as these AWS credentials may see. Set ACME_DNS_ROUTE53_HOSTED_ZONE_ID",
    );
  });

  test("a change Route 53 does not serve within three minutes", async () => {
    let clock: number = NOW.getTime();
    const api: FakeApi = fakeApi((): Answer => {
      return changeInfo("PENDING");
    });

    await expect(
      new Route53Dns({
        credentials: KEYS,
        hostedZoneId: "Z0123456789ABC",
        httpClient: api.send,
        now: (): Date => {
          return new Date(clock);
        },
        sleep: async (milliseconds: number): Promise<void> => {
          clock += milliseconds;
        },
      }).addTxtRecord(RECORD),
    ).rejects.toThrow(
      "Amazon Route 53 did not serve the TXT record _acme-challenge.oneuptime.example.com within 3 minutes of adding it (change C0001 is still PENDING). OneUptime orders again by itself.",
    );
  });

  test("no AWS credentials anywhere", async () => {
    const api: FakeApi = fakeApi((): Answer => {
      return changeInfo("INSYNC");
    });

    await expect(
      new Route53Dns({
        credentials: null,
        hostedZoneId: "Z0123456789ABC",
        httpClient: api.send,
        serverCredentials: async () => {
          throw new Error("no IAM role is attached to this server");
        },
      }).addTxtRecord(RECORD),
    ).rejects.toThrow(
      "OneUptime found no AWS credentials to change HOST's DNS records in Amazon Route 53 with: no IAM role is attached to this server. Set ACME_DNS_ROUTE53_ACCESS_KEY_ID and ACME_DNS_ROUTE53_SECRET_ACCESS_KEY, or give the server an IAM role that may.",
    );
    expect(api.requests).toEqual([]);
  });

  test("its API out of reach", async () => {
    const api: FakeApi = fakeApi((): Answer => {
      return refused();
    });

    await expect(
      new Route53Dns({
        credentials: KEYS,
        hostedZoneId: "Z0123456789ABC",
        httpClient: api.send,
      }).removeTxtRecord(RECORD),
    ).rejects.toThrow(
      "OneUptime could not reach Amazon Route 53 (route53.amazonaws.com) to remove the TXT record _acme-challenge.oneuptime.example.com: ECONNREFUSED.",
    );
  });
});
