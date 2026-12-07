/**
 * Built-in HTTPS (PROVISION_SSL=true) works out of the box even when
 * LETS_ENCRYPT_ACCOUNT_KEY and LETS_ENCRYPT_NOTIFICATION_EMAIL are blank:
 *
 *   - When PROVISION_SSL=true and LETS_ENCRYPT_ACCOUNT_KEY is empty,
 *     GreenlockUtil.getOrCreateAcmeAccountKeyInBase64() generates a valid
 *     PEM private key, base64-encodes it, encrypts it, and persists it in
 *     GlobalCache so all replicas share one ACME account instead of failing.
 *   - CUSTOM_DOMAIN_CERTIFICATES=letsencrypt does the same with
 *     PROVISION_SSL=false: free custom-domain certificates behind the
 *     operator's own proxy, without making a key by hand (#12975).
 *   - When PROVISION_SSL=false, CUSTOM_DOMAIN_CERTIFICATES is not letsencrypt
 *     and LETS_ENCRYPT_ACCOUNT_KEY is empty, ordering still throws
 *     ServerException.
 *   - When LETS_ENCRYPT_NOTIFICATION_EMAIL is unset (so EnvironmentConfig
 *     falls back to "notifications@example.com") or ends with "@example.com",
 *     GreenlockUtil omits `email` from client.auto() so Let's Encrypt does
 *     not reject the order with invalidContact.
 */

import GreenlockUtil from "../../../../Server/Utils/Greenlock/Greenlock";
import { CertificateOrderReason } from "../../../../Server/Utils/Greenlock/CertificateOrderBudget";
import { CertificateOrderOutcome } from "../../../../Server/Utils/Greenlock/CertificateOrderOutcome";
import AcmeCertificateService from "../../../../Server/Services/AcmeCertificateService";
import Encryption from "../../../../Server/Utils/Encryption";
import { InMemoryRedis, useInMemoryRedis } from "./InMemoryRedis";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

const SAMPLE_GENERATED_PEM: string =
  "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQCtest\n-----END PRIVATE KEY-----\n";

let mockProvisionSsl: boolean = true;
let mockCustomDomainCertificatesFromLetsEncrypt: boolean = false;
let mockLetsEncryptAccountKey: string = "";
let mockLetsEncryptNotificationEmail: string = "notifications@example.com";

const capturedClientAccountKeys: Array<string> = [];
const capturedAutoOptions: Array<Record<string, unknown>> = [];
let createPrivateKeyCalls: number = 0;

jest.mock("acme-client", () => {
  return {
    __esModule: true,
    default: {
      Client: class {
        public constructor(opts: { accountKey: string }) {
          capturedClientAccountKeys.push(opts.accountKey);
        }

        public async auto(opts: Record<string, unknown>): Promise<string> {
          capturedAutoOptions.push(opts);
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
        createPrivateKey: async (): Promise<Buffer> => {
          createPrivateKeyCalls += 1;
          return Buffer.from(SAMPLE_GENERATED_PEM, "utf8");
        },
        createCsr: async (): Promise<Array<string>> => {
          return ["-----BEGIN PRIVATE KEY-----", "csr"];
        },
        readCertificateInfo: (): { notBefore: Date; notAfter: Date } => {
          return {
            notBefore: new Date("2026-10-01T00:00:00.000Z"),
            notAfter: new Date("2026-12-30T00:00:00.000Z"),
          };
        },
      },
    },
  };
});

jest.mock("../../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  const mocked: Record<string, unknown> = {
    ...actual,
    __esModule: true,
    IsBillingEnabled: false,
  };

  Object.defineProperty(mocked, "ProvisionSsl", {
    get: (): boolean => {
      return mockProvisionSsl;
    },
  });

  Object.defineProperty(mocked, "LetsEncryptAccountKey", {
    get: (): string => {
      return mockLetsEncryptAccountKey;
    },
  });

  Object.defineProperty(mocked, "CustomDomainCertificatesFromLetsEncrypt", {
    get: (): boolean => {
      return mockCustomDomainCertificatesFromLetsEncrypt;
    },
  });

  Object.defineProperty(mocked, "LetsEncryptNotificationEmail", {
    get: (): { toString: () => string } => {
      return {
        toString: (): string => {
          return mockLetsEncryptNotificationEmail;
        },
      };
    },
  });

  return mocked;
});

const savedEnvEmail: string | undefined =
  process.env["LETS_ENCRYPT_NOTIFICATION_EMAIL"];

let redis: InMemoryRedis;

function useEmptyCertificateTable(): void {
  jest
    .spyOn(AcmeCertificateService, "findOneBy")
    .mockResolvedValue(null as never);
  jest.spyOn(AcmeCertificateService, "updateBy").mockResolvedValue(0 as never);
  jest
    .spyOn(AcmeCertificateService, "create")
    .mockImplementation((async (createBy: { data: unknown }) => {
      return createBy.data;
    }) as never);
}

beforeEach(() => {
  redis = useInMemoryRedis();
  useEmptyCertificateTable();
  GreenlockUtil.resetAutoGeneratedAccountKeyCacheForTest();
  mockProvisionSsl = true;
  mockCustomDomainCertificatesFromLetsEncrypt = false;
  mockLetsEncryptAccountKey = "";
  mockLetsEncryptNotificationEmail = "notifications@example.com";
  delete process.env["LETS_ENCRYPT_NOTIFICATION_EMAIL"];
  capturedClientAccountKeys.length = 0;
  capturedAutoOptions.length = 0;
  createPrivateKeyCalls = 0;
});

afterEach(() => {
  if (savedEnvEmail === undefined) {
    delete process.env["LETS_ENCRYPT_NOTIFICATION_EMAIL"];
  } else {
    process.env["LETS_ENCRYPT_NOTIFICATION_EMAIL"] = savedEnvEmail;
  }

  jest.restoreAllMocks();
});

describe("GreenlockUtil built-in HTTPS auto-generated ACME key & contact email", () => {
  test("auto-generates, encrypts, caches, and reuses an ACME account key when PROVISION_SSL=true and LETS_ENCRYPT_ACCOUNT_KEY is empty", async () => {
    const outcome: CertificateOrderOutcome = await GreenlockUtil.orderCert({
      domain: "oneuptime.mycompany.io",
      reason: CertificateOrderReason.PrimaryHost,
      validateCname: null,
    });

    expect(outcome).toBe(CertificateOrderOutcome.Ordered);
    expect(createPrivateKeyCalls).toBe(1);
    expect(capturedClientAccountKeys).toEqual([SAMPLE_GENERATED_PEM]);

    // Stored encrypted in GlobalCache under Greenlock-AutoGeneratedAcmeAccountKey.
    const stored: string | undefined = redis.cache.get(
      "Greenlock-AutoGeneratedAcmeAccountKey",
    );
    expect(stored).toBeDefined();
    expect(Encryption.looksEncrypted(stored || "")).toBe(true);

    // Clearing in-memory cache simulates another replica reading the persisted key.
    GreenlockUtil.resetAutoGeneratedAccountKeyCacheForTest();
    const reusedKeyBase64: string =
      await GreenlockUtil.getOrCreateAcmeAccountKeyInBase64();
    expect(createPrivateKeyCalls).toBe(1);
    expect(Buffer.from(reusedKeyBase64, "base64").toString("utf8")).toBe(
      SAMPLE_GENERATED_PEM,
    );
  });

  test("still throws when LETS_ENCRYPT_ACCOUNT_KEY is empty and PROVISION_SSL=false", async () => {
    mockProvisionSsl = false;

    await expect(
      GreenlockUtil.getOrCreateAcmeAccountKeyInBase64(),
    ).rejects.toThrow(
      "No Let's Encrypt account key found in environment variables. Set CUSTOM_DOMAIN_CERTIFICATES=letsencrypt (letsEncrypt.enabled: true in the Helm chart) to have OneUptime create one, or set LETS_ENCRYPT_ACCOUNT_KEY.",
    );
    expect(createPrivateKeyCalls).toBe(0);
  });

  test("auto-generates and keeps the key with CUSTOM_DOMAIN_CERTIFICATES=letsencrypt and PROVISION_SSL=false", async () => {
    mockProvisionSsl = false;
    mockCustomDomainCertificatesFromLetsEncrypt = true;

    const outcome: CertificateOrderOutcome = await GreenlockUtil.orderCert({
      domain: "status.customer.example",
      reason: CertificateOrderReason.FirstCertificate,
      validateCname: null,
    });

    expect(outcome).toBe(CertificateOrderOutcome.Ordered);
    expect(createPrivateKeyCalls).toBe(1);
    expect(capturedClientAccountKeys).toEqual([SAMPLE_GENERATED_PEM]);
    expect(
      redis.cache.get("Greenlock-AutoGeneratedAcmeAccountKey"),
    ).toBeDefined();

    GreenlockUtil.resetAutoGeneratedAccountKeyCacheForTest();
    await GreenlockUtil.getOrCreateAcmeAccountKeyInBase64();
    expect(createPrivateKeyCalls).toBe(1);
  });

  test("a key that is set is used as it is, whatever the other settings", async () => {
    mockProvisionSsl = false;
    mockLetsEncryptAccountKey = Buffer.from("pinned key").toString("base64");

    await expect(
      GreenlockUtil.getOrCreateAcmeAccountKeyInBase64(),
    ).resolves.toBe(mockLetsEncryptAccountKey);
    expect(createPrivateKeyCalls).toBe(0);
  });

  test("omits email from acme client.auto() when LETS_ENCRYPT_NOTIFICATION_EMAIL is unset or falls back to notifications@example.com", async () => {
    await GreenlockUtil.orderCert({
      domain: "oneuptime.mycompany.io",
      reason: CertificateOrderReason.PrimaryHost,
      validateCname: null,
    });

    expect(capturedAutoOptions).toHaveLength(1);
    expect(capturedAutoOptions[0]).not.toHaveProperty("email");
  });

  test("passes a real configured LETS_ENCRYPT_NOTIFICATION_EMAIL to acme client.auto()", async () => {
    mockLetsEncryptNotificationEmail = "ops@mycompany.io";
    process.env["LETS_ENCRYPT_NOTIFICATION_EMAIL"] = "ops@mycompany.io";

    await GreenlockUtil.orderCert({
      domain: "oneuptime.mycompany.io",
      reason: CertificateOrderReason.PrimaryHost,
      validateCname: null,
    });

    expect(capturedAutoOptions).toHaveLength(1);
    expect(capturedAutoOptions[0]?.["email"]).toBe("ops@mycompany.io");
  });

  test("persists auto-generated ACME account key durably in Postgres and recovers it after Valkey flush without regenerating", async () => {
    type PersistedAccountKeyRow = {
      domain?: string;
      certificate?: string;
      certificateKey?: string;
      expiresAt?: Date;
    };

    const persistedRows: Array<PersistedAccountKeyRow> = [];

    jest
      .spyOn(AcmeCertificateService, "findOneBy")
      .mockImplementation((async (findBy: { query?: { domain?: string } }) => {
        return (
          persistedRows.find((row: PersistedAccountKeyRow) => {
            return row.domain === findBy.query?.domain;
          }) || null
        );
      }) as never);

    jest
      .spyOn(AcmeCertificateService, "create")
      .mockImplementation((async (createBy: {
        data: PersistedAccountKeyRow;
      }) => {
        persistedRows.push(createBy.data);
        return createBy.data;
      }) as never);

    const firstKeyBase64: string =
      await GreenlockUtil.getOrCreateAcmeAccountKeyInBase64();
    expect(createPrivateKeyCalls).toBe(1);
    expect(Buffer.from(firstKeyBase64, "base64").toString("utf8")).toBe(
      SAMPLE_GENERATED_PEM,
    );

    const dbRow: PersistedAccountKeyRow | undefined = persistedRows.find(
      (row: PersistedAccountKeyRow) => {
        return row.domain === GreenlockUtil.ACME_ACCOUNT_KEY_RECORD_DOMAIN;
      },
    );
    expect(dbRow).toBeDefined();
    expect(dbRow?.certificate).toBe("ACME_ACCOUNT_KEY");
    expect(dbRow?.certificateKey).toBe(SAMPLE_GENERATED_PEM);
    expect(dbRow?.expiresAt?.getUTCFullYear()).toBe(9999);

    // Simulate Valkey restart/flush + fresh pod memory.
    redis.cache.clear();
    GreenlockUtil.resetAutoGeneratedAccountKeyCacheForTest();

    const recoveredKeyBase64: string =
      await GreenlockUtil.getOrCreateAcmeAccountKeyInBase64();
    expect(createPrivateKeyCalls).toBe(1);
    expect(recoveredKeyBase64).toBe(firstKeyBase64);

    // Valkey cache should also be re-warmed encrypted after Postgres recovery.
    const rewarmed: string | undefined = redis.cache.get(
      "Greenlock-AutoGeneratedAcmeAccountKey",
    );
    expect(rewarmed).toBeDefined();
    expect(Encryption.looksEncrypted(rewarmed || "")).toBe(true);
  });

  test("backfills Postgres when an existing auto-generated ACME account key is read from Valkey", async () => {
    type BackfillRow = {
      domain?: string;
      certificateKey?: string;
    };

    const persistedRows: Array<BackfillRow> = [];

    jest
      .spyOn(AcmeCertificateService, "findOneBy")
      .mockImplementation((async (findBy: { query?: { domain?: string } }) => {
        return (
          persistedRows.find((row: BackfillRow) => {
            return row.domain === findBy.query?.domain;
          }) || null
        );
      }) as never);

    jest
      .spyOn(AcmeCertificateService, "create")
      .mockImplementation((async (createBy: { data: BackfillRow }) => {
        persistedRows.push(createBy.data);
        return createBy.data;
      }) as never);

    const base64Key: string = Buffer.from(
      SAMPLE_GENERATED_PEM,
      "utf8",
    ).toString("base64");
    redis.cache.set(
      "Greenlock-AutoGeneratedAcmeAccountKey",
      await Encryption.encrypt(base64Key),
    );

    const key: string = await GreenlockUtil.getOrCreateAcmeAccountKeyInBase64();
    expect(key).toBe(base64Key);
    expect(createPrivateKeyCalls).toBe(0);
    expect(persistedRows).toHaveLength(1);
    expect(persistedRows[0]?.domain).toBe(
      GreenlockUtil.ACME_ACCOUNT_KEY_RECORD_DOMAIN,
    );
    expect(persistedRows[0]?.certificateKey).toBe(SAMPLE_GENERATED_PEM);
  });
});
