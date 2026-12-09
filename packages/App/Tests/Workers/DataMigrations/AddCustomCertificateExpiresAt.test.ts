import DashboardDomainService from "Common/Server/Services/DashboardDomainService";
import FormDomainService from "Common/Server/Services/FormDomainService";
import StatusPageDomainService from "Common/Server/Services/StatusPageDomainService";
import logger from "Common/Server/Utils/Logger";
import SelfSignedCertificate from "Common/Server/Utils/SelfSignedCertificate";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ObjectID from "Common/Types/ObjectID";
import AddCustomCertificateExpiresAt, {
  PAGE_SIZE,
} from "../../../FeatureSet/Workers/DataMigrations/AddCustomCertificateExpiresAt";
import fs from "fs";
import path from "path";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * AddCustomCertificateExpiresAt (#12972) keeps when each uploaded
 * certificate expires (customCertificateExpiresAt) for the status page,
 * dashboard and form domains saved before the column was kept, so Setup
 * health, the Custom Domains page and Admin Health say so before it does.
 *
 * Pinned here, with the three tables stubbed:
 *   1. it is registered in DataMigrations/Index.ts once, before the two
 *      slots kept last;
 *   2. it reads only domains with a certificate and no expiry, as
 *      OneUptime, by id, a page at a time, each page after the last domain
 *      of the one before - so a certificate it could not read is never
 *      read again;
 *   3. each expiry is read from the certificate, written with no hooks, its
 *      updatedAt left alone, and only while the domain still has that
 *      certificate;
 *   4. a certificate that cannot be read keeps none, and a row that cannot
 *      be written is logged: neither costs another domain its expiry, nor
 *      fails the run, which would halt every migration after it;
 *   5. a page that cannot be read does fail it, so the runner tries again;
 *   6. a second run writes nothing; rollback changes nothing.
 */

const MIGRATION_NAME: string = "AddCustomCertificateExpiresAt";

const DATA_MIGRATIONS_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Workers/DataMigrations",
);

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

// When the certificates seeded start to be valid, and for how long.
const NOT_BEFORE: Date = new Date("2026-01-01T00:00:00.000Z");
const VALID_FOR_DAYS: number = 90;
const EXPIRES_AT: Date = new Date(
  NOT_BEFORE.getTime() + VALID_FOR_DAYS * DAY_IN_MS,
);

type FindByArgs = {
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  sort: Record<string, unknown>;
  limit: number;
  skip: number;
  props: Record<string, unknown>;
};

type CompareAndSetArgs = {
  id: ObjectID;
  data: Record<string, unknown>;
  expectedData: Record<string, unknown>;
  skipUpdateDateColumn?: boolean;
};

interface StoredDomain {
  id: ObjectID;
  customCertificate: string | null;
  customCertificateExpiresAt: Date | null;
}

interface StubbedTable {
  rows: Array<StoredDomain>;
  reads: Array<FindByArgs>;
  writes: Array<CompareAndSetArgs>;
  // Rows whose write throws.
  failingIds: Set<string>;
  // Rows whose certificate is replaced between the read and the write.
  replacedIds: Set<string>;
  failsToRead: boolean;
}

type DomainKind = "status page" | "dashboard" | "form";

// What the migration calls of each domain service.
interface StubbableService {
  findBy: (input: unknown) => Promise<unknown>;
  compareAndSetColumnsByIdWithoutHooks: (input: unknown) => Promise<boolean>;
}

// The id a cursor query asks for domains after (QueryHelper.greaterThan).
function cursorOf(query: Record<string, unknown>): string | null {
  const operator:
    | { objectLiteralParameters?: Record<string, unknown> }
    | undefined = query["_id"] as
    | { objectLiteralParameters?: Record<string, unknown> }
    | undefined;

  if (!operator) {
    return null;
  }

  const values: Array<unknown> = Object.values(
    operator.objectLiteralParameters || {},
  );

  return values.length > 0 ? String(values[0]) : null;
}

function registeredMigrations(): Array<string> {
  const index: string = fs.readFileSync(
    path.join(DATA_MIGRATIONS_DIR, "Index.ts"),
    "utf8",
  );

  expect(index).toContain(
    `import ${MIGRATION_NAME} from "./${MIGRATION_NAME}";`,
  );

  return Array.from(
    index.replace(/\/\*[\s\S]*?\*\//g, " ").matchAll(/new ([A-Za-z0-9]+)\(\)/g),
  ).map((match: RegExpMatchArray): string => {
    return match[1]!;
  });
}

describe("AddCustomCertificateExpiresAt", () => {
  let certificate: string;
  let tables: Record<DomainKind, StubbedTable>;
  let infoLogs: Array<string>;
  let errorLogs: Array<string>;
  let nextId: number;

  beforeAll(async () => {
    certificate = (
      await SelfSignedCertificate.create({
        commonName: "status.example.com",
        notBefore: NOT_BEFORE,
        validForDays: VALID_FOR_DAYS,
      })
    ).certificate;
  });

  function seed(
    kind: DomainKind,
    certificates: Array<string | null>,
  ): Array<StoredDomain> {
    const rows: Array<StoredDomain> = certificates.map(
      (value: string | null): StoredDomain => {
        nextId++;

        return {
          id: new ObjectID(
            `12972000-0000-4000-8000-${String(nextId).padStart(12, "0")}`,
          ),
          customCertificate: value,
          customCertificateExpiresAt: null,
        };
      },
    );

    tables[kind].rows.push(...rows);

    return rows;
  }

  function stub(service: StubbableService, table: StubbedTable): void {
    jest
      .spyOn(service, "findBy")
      .mockImplementation(async (input: unknown): Promise<unknown> => {
        const args: FindByArgs = input as FindByArgs;
        table.reads.push(args);

        if (table.failsToRead) {
          throw new Error("the table cannot be read");
        }

        const after: string | null = cursorOf(args.query);

        return table.rows
          .filter((row: StoredDomain): boolean => {
            return (
              row.customCertificate !== null &&
              row.customCertificateExpiresAt === null &&
              (after === null || row.id.toString() > after)
            );
          })
          .sort((first: StoredDomain, second: StoredDomain): number => {
            return first.id.toString() < second.id.toString() ? -1 : 1;
          })
          .slice(args.skip, args.skip + args.limit)
          .map((row: StoredDomain): Record<string, unknown> => {
            return { id: row.id, customCertificate: row.customCertificate };
          });
      });

    jest
      .spyOn(service, "compareAndSetColumnsByIdWithoutHooks")
      .mockImplementation(async (input: unknown): Promise<boolean> => {
        const args: CompareAndSetArgs = input as CompareAndSetArgs;
        table.writes.push(args);

        if (table.failingIds.has(args.id.toString())) {
          throw new Error("the row cannot be written");
        }

        const row: StoredDomain | undefined = table.rows.find(
          (candidate: StoredDomain): boolean => {
            return candidate.id.toString() === args.id.toString();
          },
        );

        if (table.replacedIds.has(args.id.toString()) && row) {
          row.customCertificate = "a certificate saved meanwhile";
        }

        if (
          !row ||
          row.customCertificate !== args.expectedData["customCertificate"]
        ) {
          return false;
        }

        row.customCertificateExpiresAt = args.data[
          "customCertificateExpiresAt"
        ] as Date;

        return true;
      });
  }

  function newTable(): StubbedTable {
    return {
      rows: [],
      reads: [],
      writes: [],
      failingIds: new Set<string>(),
      replacedIds: new Set<string>(),
      failsToRead: false,
    };
  }

  beforeEach(() => {
    nextId = 0;
    infoLogs = [];
    errorLogs = [];
    tables = {
      "status page": newTable(),
      dashboard: newTable(),
      form: newTable(),
    };

    stub(
      StatusPageDomainService as unknown as StubbableService,
      tables["status page"],
    );
    stub(
      DashboardDomainService as unknown as StubbableService,
      tables.dashboard,
    );
    stub(FormDomainService as unknown as StubbableService, tables.form);

    jest.spyOn(logger, "info").mockImplementation((message: unknown): void => {
      infoLogs.push(String(message));
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation((message: unknown): void => {
      errorLogs.push(String(message));
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("is registered once, before the two slots kept last", () => {
    const registered: Array<string> = registeredMigrations();

    expect(
      registered.filter((name: string): boolean => {
        return name === MIGRATION_NAME;
      }),
    ).toHaveLength(1);
    expect(registered[registered.length - 1]).toBe(
      "AddAuditLogMcpClientColumns",
    );
    expect(registered[registered.length - 2]).toBe(
      "BackfillIncidentCallTranscriptSignInAccount",
    );
    expect(registered.indexOf(MIGRATION_NAME)).toBeLessThan(
      registered.length - 2,
    );
    expect(new AddCustomCertificateExpiresAt().name).toBe(MIGRATION_NAME);
  });

  test("reads only domains with a certificate and no expiry, as OneUptime, by id, on every kind of domain", async () => {
    seed("status page", [certificate]);
    seed("dashboard", [certificate]);
    seed("form", [certificate]);

    await new AddCustomCertificateExpiresAt().migrate();

    for (const table of Object.values(tables)) {
      expect(table.reads.length).toBeGreaterThanOrEqual(1);

      for (const read of table.reads) {
        expect(Object.keys(read.query)).toEqual(
          expect.arrayContaining([
            "customCertificate",
            "customCertificateExpiresAt",
          ]),
        );
        expect(read.select).toEqual({ _id: true, customCertificate: true });
        expect(read.sort).toEqual({ _id: SortOrder.Ascending });
        expect(read.skip).toBe(0);
        expect(read.limit).toBe(PAGE_SIZE);
        expect(read.props).toEqual({ isRoot: true });
      }

      // The first page from the start, with no cursor.
      expect(cursorOf(table.reads[0]!.query)).toBeNull();
    }
  });

  test("keeps each certificate's expiry, read from it, with no hooks, its updatedAt left alone, while the domain still has it", async () => {
    const rows: Array<StoredDomain> = [
      ...seed("status page", [certificate, certificate]),
      ...seed("dashboard", [certificate]),
      ...seed("form", [certificate]),
    ];

    await new AddCustomCertificateExpiresAt().migrate();

    const writes: Array<CompareAndSetArgs> = Object.values(tables).flatMap(
      (table: StubbedTable): Array<CompareAndSetArgs> => {
        return table.writes;
      },
    );

    expect(writes).toHaveLength(rows.length);

    for (const write of writes) {
      expect(write.data).toEqual({ customCertificateExpiresAt: EXPIRES_AT });
      expect(write.expectedData).toEqual({ customCertificate: certificate });
      expect(write.skipUpdateDateColumn).toBe(true);
    }

    for (const row of rows) {
      expect(row.customCertificateExpiresAt).toEqual(EXPIRES_AT);
    }

    expect(infoLogs.join("\n")).toContain(
      "kept the expiry of 2 status page domain certificate(s); 0 changed meanwhile; 0 could not be read and keep none; 0 could not be written.",
    );
  });

  test("a certificate that cannot be read keeps none, and costs the others nothing", async () => {
    const [unreadable, readable] = seed("status page", [
      "-----BEGIN CERTIFICATE-----\nnot a certificate\n-----END CERTIFICATE-----",
      certificate,
    ]);

    await new AddCustomCertificateExpiresAt().migrate();

    expect(
      tables["status page"].writes.map((write: CompareAndSetArgs): string => {
        return write.id.toString();
      }),
    ).toEqual([readable!.id.toString()]);
    expect(unreadable!.customCertificateExpiresAt).toBeNull();
    expect(readable!.customCertificateExpiresAt).toEqual(EXPIRES_AT);
    expect(infoLogs.join("\n")).toContain(
      "kept the expiry of 1 status page domain certificate(s); 0 changed meanwhile; 1 could not be read and keep none; 0 could not be written.",
    );
  });

  test("a certificate saved meanwhile keeps the expiry its own write kept", async () => {
    const [replaced] = seed("dashboard", [certificate]);
    tables.dashboard.replacedIds.add(replaced!.id.toString());

    await new AddCustomCertificateExpiresAt().migrate();

    expect(replaced!.customCertificateExpiresAt).toBeNull();
    expect(infoLogs.join("\n")).toContain(
      "kept the expiry of 0 dashboard domain certificate(s); 1 changed meanwhile;",
    );
  });

  test("a row that cannot be written is logged, and the others are written", async () => {
    const [failing, written] = seed("form", [certificate, certificate]);
    tables.form.failingIds.add(failing!.id.toString());
    const [statusPage] = seed("status page", [certificate]);

    await new AddCustomCertificateExpiresAt().migrate();

    expect(written!.customCertificateExpiresAt).toEqual(EXPIRES_AT);
    expect(statusPage!.customCertificateExpiresAt).toEqual(EXPIRES_AT);
    expect(failing!.customCertificateExpiresAt).toBeNull();
    expect(errorLogs).toHaveLength(1);
    expect(errorLogs[0]).toContain(
      `could not keep the expiry of form domain ${failing!.id.toString()}: the row cannot be written`,
    );
    // No certificate is logged.
    expect(errorLogs[0]).not.toContain("BEGIN CERTIFICATE");
    expect(infoLogs.join("\n")).toContain("1 could not be written.");
  });

  test("pages through more domains than one read holds, each page after the last domain of the one before", async () => {
    const certificates: Array<string> = [
      "-----BEGIN CERTIFICATE-----\nnot a certificate\n-----END CERTIFICATE-----",
    ];

    for (let index: number = 1; index < PAGE_SIZE + 2; index++) {
      certificates.push(certificate);
    }

    const rows: Array<StoredDomain> = seed("status page", certificates);

    await new AddCustomCertificateExpiresAt().migrate();

    // The unreadable first row still matches; the cursor reads past it.
    expect(tables["status page"].reads).toHaveLength(2);
    expect(cursorOf(tables["status page"].reads[1]!.query)).toBe(
      rows[PAGE_SIZE - 1]!.id.toString(),
    );
    expect(tables["status page"].writes).toHaveLength(PAGE_SIZE + 1);
    expect(
      rows.slice(1).every((row: StoredDomain): boolean => {
        return row.customCertificateExpiresAt !== null;
      }),
    ).toBe(true);
  });

  test("a page that cannot be read fails the run, so the runner tries again", async () => {
    seed("status page", [certificate]);
    tables.dashboard.failsToRead = true;

    await expect(new AddCustomCertificateExpiresAt().migrate()).rejects.toThrow(
      "the table cannot be read",
    );
  });

  test("a second run writes nothing, and rollback changes nothing", async () => {
    seed("status page", [certificate]);
    seed("dashboard", [certificate, null]);
    seed("form", [certificate]);

    await new AddCustomCertificateExpiresAt().migrate();

    const writesOfFirstRun: number = Object.values(tables).reduce(
      (count: number, table: StubbedTable): number => {
        return count + table.writes.length;
      },
      0,
    );

    expect(writesOfFirstRun).toBe(3);

    await new AddCustomCertificateExpiresAt().migrate();
    await new AddCustomCertificateExpiresAt().rollback();

    expect(
      Object.values(tables).reduce(
        (count: number, table: StubbedTable): number => {
          return count + table.writes.length;
        },
        0,
      ),
    ).toBe(writesOfFirstRun);
  });
});
