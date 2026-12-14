/**
 * A LET'S ENCRYPT CERTIFICATE'S KEY IS STORED ENCRYPTED.
 *
 * AcmeCertificate.certificateKey is kept encrypted at rest. These hold the
 * way a key takes into the table, through the real services, with only the
 * table, the certificate authority and Redis replaced:
 *
 *   1. ordering a domain's first certificate stores the key its CSR was
 *      made with encrypted, never as it is;
 *   2. renewing it stores the new key encrypted too;
 *   3. no log line on the way carries a key, and neither does the error an
 *      order that failed is refused with.
 *
 * The way out, to the disk nginx serves from, is the ingress's Rust
 * certificate sidecar's: its tests (rust/crates/ou-ingress/tests/ingress/
 * from_database.rs) hold that each stored key is written as the key it is,
 * encrypted or stored before the encryption; that the server's own host key
 * is not rewritten, nor nginx reloaded, while the disk holds it; and that a
 * key that reads back empty, encrypted under another ENCRYPTION_SECRET, is
 * not written over the files that still serve its domain. ou-admin's
 * certificates.rs reads the keys as Node's DatabaseService reads them.
 */

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AcmeCertificate from "../../../../Models/DatabaseModels/AcmeCertificate";
import AcmeCertificateService from "../../../../Server/Services/AcmeCertificateService";
import { CertificateOrderReason } from "../../../../Server/Utils/Greenlock/CertificateOrderBudget";
import { CertificateOrderOutcome } from "../../../../Server/Utils/Greenlock/CertificateOrderOutcome";
import GreenlockUtil from "../../../../Server/Utils/Greenlock/Greenlock";
import Encryption from "../../../../Server/Utils/Encryption";
import logger from "../../../../Server/Utils/Logger";
import { useInMemoryRedis } from "./InMemoryRedis";

// What the certificate authority hands back for the next order.
const mockOrder: {
  key: string;
  certificate: string;
  issuedAt: Date;
  expiresAt: Date;
} = {
  key: "",
  certificate: "",
  issuedAt: new Date("2026-10-01T00:00:00.000Z"),
  expiresAt: new Date("2026-12-30T00:00:00.000Z"),
};

// Hoisted above the imports; nothing here is read until a test runs.
jest.mock("acme-client", () => {
  return {
    __esModule: true,
    default: {
      Client: class {
        public async auto(): Promise<string> {
          return mockOrder.certificate;
        }
      },
      // Its own axios instance, which Greenlock routes (#10442).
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
        // As acme-client hands them: the key and the CSR, as Buffers.
        createCsr: async (): Promise<Array<Buffer>> => {
          return [Buffer.from(mockOrder.key), Buffer.from("csr")];
        },
        readCertificateInfo: (): { notBefore: Date; notAfter: Date } => {
          return {
            notBefore: mockOrder.issuedAt,
            notAfter: mockOrder.expiresAt,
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
    LetsEncryptAccountKey: Buffer.from("account key").toString("base64"),
    LetsEncryptNotificationEmail: "certificates@example.com",
    ProvisionSsl: true,
    Host: "oneuptime.acme.com",
  };
});

function keyFor(name: string): string {
  return `-----BEGIN PRIVATE KEY-----\nMIIEv-${name}-private-key-body\n-----END PRIVATE KEY-----\n`;
}

function certificateFor(name: string): string {
  return `-----BEGIN CERTIFICATE-----\nMIIF-${name}-certificate-body\n-----END CERTIFICATE-----\n`;
}

type StoredRow = Record<string, unknown>;

/*
 * The AcmeCertificate table: what the service stores, as Postgres would
 * hold it. find() answers a query's plain values as WHERE does; save() and
 * update() write what they are handed, encrypted columns as the service
 * encrypted them.
 */
interface Table {
  rows: Array<StoredRow>;
}

function useTable(rows: Array<StoredRow>): Table {
  const table: Table = { rows: rows };
  let nextId: number = 1;

  const matches: (row: StoredRow, where: unknown) => boolean = (
    row: StoredRow,
    where: unknown,
  ): boolean => {
    for (const [column, value] of Object.entries(
      (where as Record<string, unknown>) || {},
    )) {
      if (
        (typeof value === "string" || typeof value === "number") &&
        row[column] !== value
      ) {
        return false;
      }
    }

    return true;
  };

  jest.spyOn(AcmeCertificateService, "getRepository").mockReturnValue({
    metadata: { tableName: "AcmeCertificate" },
    find: async (options: { where?: unknown }): Promise<unknown> => {
      return table.rows
        .filter((row: StoredRow): boolean => {
          return matches(row, options.where);
        })
        .map((row: StoredRow): AcmeCertificate => {
          return Object.assign(new AcmeCertificate(), { ...row });
        });
    },
    save: async (entity: StoredRow): Promise<unknown> => {
      const stored: StoredRow = {};

      for (const [column, value] of Object.entries(entity)) {
        if (value !== undefined && typeof value !== "function") {
          stored[column] = value;
        }
      }

      stored["_id"] =
        stored["_id"] || `00000000-0000-4000-8000-00000000000${nextId++}`;
      table.rows.push(stored);

      return Object.assign(entity, { _id: stored["_id"] });
    },
    update: async (
      criteria: StoredRow,
      values: StoredRow,
    ): Promise<unknown> => {
      const row: StoredRow | undefined = table.rows.find(
        (candidate: StoredRow): boolean => {
          return candidate["_id"] === criteria["_id"];
        },
      );

      for (const [column, value] of Object.entries(values)) {
        if (row && value !== undefined && typeof value !== "function") {
          row[column] = value;
        }
      }

      return { affected: row ? 1 : 0, raw: [], generatedMaps: [] };
    },
  } as never);

  jest
    .spyOn(AcmeCertificateService, "onTriggerWorkflow")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(AcmeCertificateService, "onTriggerRealtime")
    .mockResolvedValue(undefined as never);

  return table;
}

// Every line logged, at any level, as one text.
function useLogs(): () => string {
  const lines: Array<unknown> = [];

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation(((
      ...args: Array<unknown>
    ): void => {
      lines.push(args);
    }) as never);
  }

  return (): string => {
    return JSON.stringify(lines, (_key: string, value: unknown): unknown => {
      return value instanceof Error
        ? { ...value, message: value.message, stack: value.stack }
        : value;
    });
  };
}

async function order(domain: string, key: string): Promise<void> {
  mockOrder.key = key;
  mockOrder.certificate = certificateFor(domain);

  const outcome: CertificateOrderOutcome = await GreenlockUtil.orderCert({
    domain: domain,
    reason: CertificateOrderReason.FirstCertificate,
    validateCname: async (): Promise<boolean> => {
      return true;
    },
  });

  expect(outcome).toBe(CertificateOrderOutcome.Ordered);
}

function storedKeyOf(table: Table, domain: string): string {
  const row: StoredRow | undefined = table.rows.find(
    (candidate: StoredRow): boolean => {
      return candidate["domain"] === domain;
    },
  );

  expect(row).toBeDefined();

  return row!["certificateKey"] as string;
}

describe("a Let's Encrypt certificate's key, at rest", () => {
  beforeEach(() => {
    // The name's order lock and the account's order budget.
    useInMemoryRedis();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("an order stores the key encrypted, never as it is", async () => {
    const logged: () => string = useLogs();
    const table: Table = useTable([]);
    const key: string = keyFor("status.acme.com");

    await order("status.acme.com", key);

    expect(table.rows).toHaveLength(1);

    const stored: string = storedKeyOf(table, "status.acme.com");

    expect(stored).not.toBe(key);
    expect(stored).not.toContain("private-key-body");
    expect(Encryption.looksEncrypted(stored)).toBe(true);
    expect(await Encryption.decrypt(stored)).toBe(key);
    // The certificate itself is public, and stays as it is.
    expect(table.rows[0]!["certificate"]).toBe(
      certificateFor("status.acme.com"),
    );

    expect(logged()).not.toContain("private-key-body");
  });

  test("a renewal stores the new key encrypted too", async () => {
    const logged: () => string = useLogs();
    const table: Table = useTable([]);

    await order("status.acme.com", keyFor("first"));
    await order("status.acme.com", keyFor("renewed"));

    // Renewed in place: one row, holding the new key.
    expect(table.rows).toHaveLength(1);

    const stored: string = storedKeyOf(table, "status.acme.com");

    expect(Encryption.looksEncrypted(stored)).toBe(true);
    expect(await Encryption.decrypt(stored)).toBe(keyFor("renewed"));

    expect(logged()).not.toContain("private-key-body");
  });

  test("an order that fails is refused without the key, and logs none", async () => {
    const logged: () => string = useLogs();
    const table: Table = useTable([]);

    jest
      .spyOn(AcmeCertificateService, "create")
      .mockRejectedValue(new Error("the table is not there") as never);

    mockOrder.key = keyFor("broken.acme.com");
    mockOrder.certificate = certificateFor("broken.acme.com");

    let refusal: Error | null = null;

    try {
      await GreenlockUtil.orderCert({
        domain: "broken.acme.com",
        reason: CertificateOrderReason.FirstCertificate,
        validateCname: async (): Promise<boolean> => {
          return true;
        },
      });
    } catch (err) {
      refusal = err as Error;
    }

    expect(refusal).not.toBeNull();
    expect(refusal!.message).not.toContain("private-key-body");
    expect(JSON.stringify(refusal)).not.toContain("private-key-body");
    expect(table.rows).toHaveLength(0);
    expect(logged()).not.toContain("private-key-body");
  });
});
