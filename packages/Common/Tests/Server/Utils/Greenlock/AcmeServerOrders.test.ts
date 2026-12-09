/**
 * Orders from your own ACME server, and HOST's name proved over DNS
 * (#12984), through GreenlockUtil.orderCert - the path every order takes.
 *
 *   - ACME_DIRECTORY_URL names the directory orders go to, with
 *     ACME_EAB_KID and ACME_EAB_HMAC_KEY as its external account binding,
 *     and such orders take nothing from Let's Encrypt's order budget;
 *   - ACME_DNS_PROVIDER has HOST's name proved with the TXT record
 *     _acme-challenge.<HOST>, added through the provider before the check
 *     and removed after it; custom domains stay on HTTP-01.
 *
 * The CA is acme-client mocked: its auto() satisfies the challenge it is
 * asked for, as acme-client does. Redis is in memory, the certificate table
 * is spied on.
 */

import GreenlockUtil from "../../../../Server/Utils/Greenlock/Greenlock";
import CertificateOrderBudget, {
  CertificateOrderReason,
} from "../../../../Server/Utils/Greenlock/CertificateOrderBudget";
import { CertificateOrderOutcome } from "../../../../Server/Utils/Greenlock/CertificateOrderOutcome";
import CertificateOrderFailures, {
  CertificateOrderFailure,
} from "../../../../Server/Utils/Greenlock/CertificateOrderFailures";
import { LETS_ENCRYPT_DIRECTORY_URL } from "../../../../Server/Utils/Greenlock/AcmeServer";
import AcmeDnsChallenge from "../../../../Server/Utils/Greenlock/Dns01/AcmeDnsChallenge";
import {
  AcmeDnsProvider,
  AcmeDnsRecord,
} from "../../../../Server/Utils/Greenlock/Dns01/AcmeDnsProvider";
import AcmeCertificateService from "../../../../Server/Services/AcmeCertificateService";
import AcmeChallengeService from "../../../../Server/Services/AcmeChallengeService";
import logger from "../../../../Server/Utils/Logger";
import OneUptimeDate from "../../../../Types/Date";
import { useInMemoryRedis } from "./InMemoryRedis";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

type ChallengeFn = (
  authz: { identifier: { value: string } },
  challenge: { type: string; token: string },
  keyAuthorization: string,
) => Promise<void>;

interface AutoOptions {
  challengePriority: Array<string>;
  challengeCreateFn: ChallengeFn;
  challengeRemoveFn: ChallengeFn;
}

// What each order handed acme-client: the client's options, and auto()'s.
const mockClients: Array<Record<string, unknown>> = [];
const mockAutos: Array<AutoOptions> = [];

// The domain the next order is for, as acme-client reads it from the CSR.
let mockOrderedDomain: string = "";

jest.mock("acme-client", () => {
  return {
    __esModule: true,
    default: {
      Client: class {
        public constructor(options: Record<string, unknown>) {
          mockClients.push(options);
        }

        // As acme-client's auto(): the first challenge it is asked for, satisfied, then cleaned up.
        public async auto(options: AutoOptions): Promise<string> {
          mockAutos.push(options);

          const type: string = options.challengePriority[0]!;
          const authz: { identifier: { value: string } } = {
            identifier: { value: mockOrderedDomain },
          };
          const challenge: { type: string; token: string } = {
            type: type,
            token: "token-1",
          };
          const keyAuthorization: string =
            type === "dns-01" ? "txt-value-digest" : "token-1.thumbprint";

          try {
            await options.challengeCreateFn(authz, challenge, keyAuthorization);
          } finally {
            try {
              await options.challengeRemoveFn(
                authz,
                challenge,
                keyAuthorization,
              );
            } catch {
              // acme-client suppresses what challengeRemoveFn throws.
            }
          }

          return "-----BEGIN CERTIFICATE-----\nissued\n-----END CERTIFICATE-----";
        }
      },
      axios: {
        interceptors: {
          request: {
            use: (): number => {
              return 0;
            },
          },
        },
      },
      directory: {
        letsencrypt: {
          production: "https://acme.example.com/directory",
        },
      },
      crypto: {
        createCsr: async (): Promise<Array<string>> => {
          return ["-----BEGIN PRIVATE KEY-----", "csr"];
        },
        readCertificateInfo: (): { notBefore: Date; notAfter: Date } => {
          return {
            notBefore: new Date("2026-12-04T00:00:00.000Z"),
            notAfter: new Date("2026-12-05T00:00:00.000Z"),
          };
        },
      },
    },
  };
});

jest.mock("../../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    __esModule: true,
    IsBillingEnabled: false,
    Host: "oneuptime.acme.com",
    LetsEncryptAccountKey: Buffer.from("account key").toString("base64"),
    LetsEncryptNotificationEmail: "certificates@example.com",
  };
});

const HOST: string = "oneuptime.acme.com";
const CUSTOM_DOMAIN: string = "status.customer.com";

const ACME_SETTINGS: Array<string> = [
  "ACME_DIRECTORY_URL",
  "ACME_EAB_KID",
  "ACME_EAB_HMAC_KEY",
  "ACME_DNS_PROVIDER",
  "ACME_DNS_CLOUDFLARE_API_TOKEN",
];

// A DNS provider that keeps what it is asked to do.
function fakeProvider(options?: { removeFails?: boolean }): {
  provider: AcmeDnsProvider;
  added: Array<AcmeDnsRecord>;
  removed: Array<AcmeDnsRecord>;
} {
  const added: Array<AcmeDnsRecord> = [];
  const removed: Array<AcmeDnsRecord> = [];

  return {
    added: added,
    removed: removed,
    provider: {
      title: "Cloudflare",
      addTxtRecord: async (record: AcmeDnsRecord): Promise<void> => {
        added.push(record);
      },
      removeTxtRecord: async (record: AcmeDnsRecord): Promise<void> => {
        if (options?.removeFails) {
          throw new Error("Cloudflare is down");
        }

        removed.push(record);
      },
    },
  };
}

async function order(domain: string): Promise<CertificateOrderOutcome> {
  mockOrderedDomain = domain;

  return await GreenlockUtil.orderCert({
    domain: domain,
    reason:
      domain === HOST
        ? CertificateOrderReason.PrimaryHost
        : CertificateOrderReason.FirstCertificate,
    validateCname: null,
  });
}

describe("orders from your own ACME server, and HOST's name proved over DNS", () => {
  const saved: Record<string, string | undefined> = {};

  beforeEach(() => {
    useInMemoryRedis();
    mockClients.length = 0;
    mockAutos.length = 0;

    for (const name of ACME_SETTINGS) {
      saved[name] = process.env[name];
      delete process.env[name];
    }

    jest
      .spyOn(AcmeCertificateService, "findOneBy")
      .mockResolvedValue(null as never);
    jest
      .spyOn(AcmeCertificateService, "create")
      .mockImplementation((async (createBy: {
        data: unknown;
      }): Promise<unknown> => {
        return createBy.data;
      }) as never);
    jest.spyOn(AcmeChallengeService, "create").mockResolvedValue({} as never);
    jest.spyOn(AcmeChallengeService, "deleteBy").mockResolvedValue(1 as never);
    jest
      .spyOn(OneUptimeDate, "getCurrentDate")
      .mockReturnValue(new Date("2026-12-04T12:07:00.000Z"));
  });

  afterEach(() => {
    for (const name of ACME_SETTINGS) {
      if (saved[name] === undefined) {
        delete process.env[name];
      } else {
        process.env[name] = saved[name];
      }
    }

    jest.restoreAllMocks();
  });

  test("with no setting, orders from Let's Encrypt over HTTP-01, from its budget", async () => {
    const takeSlot: SpyInstance<typeof CertificateOrderBudget.takeSlot> =
      jest.spyOn(CertificateOrderBudget, "takeSlot");

    expect(await order(HOST)).toBe(CertificateOrderOutcome.Ordered);

    expect(mockClients[0]!["directoryUrl"]).toBe(LETS_ENCRYPT_DIRECTORY_URL);
    expect(mockClients[0]!["externalAccountBinding"]).toBeUndefined();
    expect(mockAutos[0]!.challengePriority).toEqual(["http-01"]);
    expect(takeSlot).toHaveBeenCalledTimes(1);
    expect(AcmeChallengeService.create).toHaveBeenCalledTimes(1);
  });

  test("orders from ACME_DIRECTORY_URL with its account binding, and takes nothing from Let's Encrypt's budget", async () => {
    process.env["ACME_DIRECTORY_URL"] =
      " https://ca.example.internal/acme/acme/directory ";
    process.env["ACME_EAB_KID"] = "kid-1";
    process.env["ACME_EAB_HMAC_KEY"] = "aG1hYy1rZXk";
    const takeSlot: SpyInstance<typeof CertificateOrderBudget.takeSlot> =
      jest.spyOn(CertificateOrderBudget, "takeSlot");

    expect(await order(CUSTOM_DOMAIN)).toBe(CertificateOrderOutcome.Ordered);

    expect(mockClients[0]!["directoryUrl"]).toBe(
      "https://ca.example.internal/acme/acme/directory",
    );
    expect(mockClients[0]!["externalAccountBinding"]).toEqual({
      kid: "kid-1",
      hmacKey: "aG1hYy1rZXk",
    });
    expect(takeSlot).not.toHaveBeenCalled();
  });

  test("Let's Encrypt's staging directory is Let's Encrypt's: its orders take from the budget", async () => {
    process.env["ACME_DIRECTORY_URL"] =
      "https://acme-staging-v02.api.letsencrypt.org/directory";
    const takeSlot: SpyInstance<typeof CertificateOrderBudget.takeSlot> =
      jest.spyOn(CertificateOrderBudget, "takeSlot");

    await order(CUSTOM_DOMAIN);

    expect(takeSlot).toHaveBeenCalledTimes(1);
  });

  test("proves HOST's name with its TXT record through the DNS provider, and removes the record after the check", async () => {
    process.env["ACME_DNS_PROVIDER"] = "cloudflare";
    const dns: ReturnType<typeof fakeProvider> = fakeProvider();
    jest
      .spyOn(AcmeDnsChallenge, "readProvider")
      .mockResolvedValue(dns.provider);

    expect(await order(HOST)).toBe(CertificateOrderOutcome.Ordered);

    expect(mockAutos[0]!.challengePriority).toEqual(["dns-01"]);
    expect(dns.added).toEqual([
      { name: `_acme-challenge.${HOST}`, value: "txt-value-digest" },
    ]);
    expect(dns.removed).toEqual(dns.added);
    // No HTTP-01 challenge is written for it.
    expect(AcmeChallengeService.create).not.toHaveBeenCalled();
  });

  test("a custom domain stays on HTTP-01 beside a DNS provider: its zone is its owner's", async () => {
    process.env["ACME_DNS_PROVIDER"] = "cloudflare";
    const readProvider: SpyInstance<typeof AcmeDnsChallenge.readProvider> =
      jest.spyOn(AcmeDnsChallenge, "readProvider");

    expect(await order(CUSTOM_DOMAIN)).toBe(CertificateOrderOutcome.Ordered);

    expect(readProvider).not.toHaveBeenCalled();
    expect(mockAutos[0]!.challengePriority).toEqual(["http-01"]);
    expect(AcmeChallengeService.create).toHaveBeenCalledTimes(1);
  });

  test("a record that cannot be removed is said in the log, and the certificate is kept", async () => {
    process.env["ACME_DNS_PROVIDER"] = "cloudflare";
    const dns: ReturnType<typeof fakeProvider> = fakeProvider({
      removeFails: true,
    });
    jest
      .spyOn(AcmeDnsChallenge, "readProvider")
      .mockResolvedValue(dns.provider);
    const warn: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation((): void => {});

    expect(await order(HOST)).toBe(CertificateOrderOutcome.Ordered);

    expect(AcmeCertificateService.create).toHaveBeenCalledTimes(1);
    expect(String(warn.mock.calls[0]![0])).toContain(
      `Could not remove the TXT record _acme-challenge.${HOST} through Cloudflare after the order: Cloudflare is down`,
    );
  });

  test("an ACME_DIRECTORY_URL that is not https fails the order, saying what to change, and records it", async () => {
    process.env["ACME_DIRECTORY_URL"] = "http://ca.example.internal/directory";
    jest.spyOn(logger, "error").mockImplementation((): void => {});

    await expect(order(HOST)).rejects.toThrow(
      "an ACME server is asked over HTTPS alone",
    );

    expect(mockClients).toEqual([]);

    const recorded: CertificateOrderFailure | undefined = (
      await CertificateOrderFailures.get([HOST])
    ).get(HOST);

    expect(recorded?.error).toContain("ACME_DIRECTORY_URL");
  });

  test("an external account binding with one half set fails the order, saying which half", async () => {
    process.env["ACME_EAB_KID"] = "kid-1";
    jest.spyOn(logger, "error").mockImplementation((): void => {});

    await expect(order(CUSTOM_DOMAIN)).rejects.toThrow(
      "ACME_EAB_KID is set, and ACME_EAB_HMAC_KEY is empty",
    );
  });

  test("a DNS provider without its token fails HOST's order, saying which setting", async () => {
    process.env["ACME_DNS_PROVIDER"] = "cloudflare";
    jest.spyOn(logger, "error").mockImplementation((): void => {});

    await expect(order(HOST)).rejects.toThrow(
      "ACME_DNS_PROVIDER is cloudflare, and ACME_DNS_CLOUDFLARE_API_TOKEN is empty",
    );
  });
});
