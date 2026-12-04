import Entities from "../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import AuditLogService from "../../../Server/Services/AuditLogService";
import StatusPageDomainService from "../../../Server/Services/StatusPageDomainService";
import Domain from "../../../Server/Types/Domain";
import CustomDomainDnsCheck, {
  CnameCheckRequest,
} from "../../../Server/Utils/CustomDomain/CustomDomainDnsCheck";
import CustomDomainResolutionCache from "../../../Server/Utils/CustomDomain/CustomDomainResolutionCache";
import logger from "../../../Server/Utils/Logger";
import {
  DnsRecordCheck,
  DnsRecordCheckOutcome,
} from "../../../Types/CustomDomain/DnsRecordCheck";
import ObjectID from "../../../Types/ObjectID";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { DataSource } from "typeorm";

/*
 * THE SSL PROVISIONING SWEEP, ON POSTGRES (#12688).
 *
 * Every 15 minutes the status page, dashboard and form domain sweeps check
 * whether each domain with a Let's Encrypt certificate ordered is served
 * on it yet. Each read the ordered domains in one query of at most 10,000
 * and each one's row again; now each reads them a page at a time by _id,
 * with the token and isSslProvisioned. Only a database answers whether the
 * pages reach every ordered domain while the sweep itself takes some out
 * of the set (a domain whose record is gone is unrecorded as ordered), so
 * this runs the status page sweep over 10,050 ordered domains, beside
 * domains it must leave alone, and reads back what it wrote.
 *
 * Opt in with RUN_POSTGRES_SSL_PROVISIONING_SWEEP_TESTS=true against a
 * Postgres migrated to the current head - the Postgres Schema Drift
 * workflow's database right after its drift check. The StatusPageDomain
 * table's structure is cloned into a unique schema that is dropped
 * afterwards. Credentials from DATABASE_USERNAME / DATABASE_PASSWORD,
 * database from SSL_PROVISIONING_SWEEP_TEST_DATABASE_NAME or DATABASE_NAME,
 * endpoint from SSL_PROVISIONING_SWEEP_TEST_DATABASE_HOST / _PORT (default
 * localhost:5400).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_SSL_PROVISIONING_SWEEP_TESTS"] === "true"
    ? describe
    : describe.skip;

describePostgres("the SSL provisioning sweep, on Postgres", () => {
  jest.setTimeout(300000);

  const schema: string = `ssl_sweep_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;
  let database: DataSource;

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host:
        process.env["SSL_PROVISIONING_SWEEP_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["SSL_PROVISIONING_SWEEP_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["SSL_PROVISIONING_SWEEP_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      extra: {
        options: `-c search_path=${schema}`,
        max: 2,
      },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);
    await database.query(
      `CREATE TABLE "${schema}"."StatusPageDomain" (LIKE public."StatusPageDomain" INCLUDING ALL)`,
    );

    expect(
      (await database.query("SELECT current_schema()"))[0].current_schema,
    ).toBe(schema);
  });

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    for (const level of ["debug", "info", "warn"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

    await database.query(`TRUNCATE "${schema}"."StatusPageDomain"`);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the sweep checks every ordered domain, past the first 10,000, and no other, with the token it read, and writes only the domains whose state changed", async () => {
    const project: string = ObjectID.generate().toString();
    const statusPage: string = ObjectID.generate().toString();
    const domain: string = ObjectID.generate().toString();

    const insert: (data: {
      count: number;
      prefix: string;
      isSslOrdered: boolean;
      isSslProvisioned: boolean;
      isCustomCertificate: boolean;
    }) => Promise<void> = async (data: {
      count: number;
      prefix: string;
      isSslOrdered: boolean;
      isSslProvisioned: boolean;
      isCustomCertificate: boolean;
    }): Promise<void> => {
      await database.query(
        `INSERT INTO "${schema}"."StatusPageDomain"
           ("version", "projectId", "statusPageId", "domainId", "subdomain",
            "fullDomain", "cnameVerificationToken", "isCnameVerified",
            "isSslOrdered", "isSslProvisioned", "isCustomCertificate")
         SELECT 1, $1, $2, $3, $4 || n, $4 || n || '.example.com',
                'token-' || $4 || n, true, $5, $6, $7
           FROM generate_series(0, $8 - 1) AS n`,
        [
          project,
          statusPage,
          domain,
          data.prefix,
          data.isSslOrdered,
          data.isSslProvisioned,
          data.isCustomCertificate,
          data.count,
        ],
      );
    };

    // Ordered and served on their certificate, as recorded.
    await insert({
      count: 10_050,
      prefix: "ordered",
      isSslOrdered: true,
      isSslProvisioned: true,
      isCustomCertificate: false,
    });
    // Not the sweep's: serving an uploaded certificate, or none ordered.
    await insert({
      count: 200,
      prefix: "uploaded",
      isSslOrdered: true,
      isSslProvisioned: true,
      isCustomCertificate: true,
    });
    await insert({
      count: 200,
      prefix: "unordered",
      isSslOrdered: false,
      isSslProvisioned: false,
      isCustomCertificate: false,
    });

    // Not yet recorded as served: the sweep records them.
    await database.query(
      `UPDATE "${schema}"."StatusPageDomain" SET "isSslProvisioned" = false
        WHERE "fullDomain" IN ('ordered3.example.com', 'ordered10049.example.com')`,
    );

    /*
     * Not served: one whose record is still found, and two whose record is
     * gone, one on the first page and one on the last, which the sweep
     * takes out of the set it pages through.
     */
    const notServed: Set<string> = new Set<string>([
      "ordered7.example.com",
      "ordered12.example.com",
      "ordered10040.example.com",
    ]);
    const live: Set<string> = new Set<string>(["ordered7.example.com"]);

    const probed: Map<string, string> = new Map<string, string>();
    let probes: number = 0;
    const cnameUrls: Map<string, string> = new Map<string, string>();

    jest
      .spyOn(Domain, "getForDomainVerification")
      .mockImplementation((async (request: { url: string }) => {
        const fullDomain: string = request.url.split("/")[2]!;
        probes++;
        probed.set(fullDomain, request.url);

        return {
          isFailure: (): boolean => {
            return notServed.has(fullDomain);
          },
          isSuccess: (): boolean => {
            return !notServed.has(fullDomain);
          },
        };
      }) as never);
    jest
      .spyOn(CustomDomainDnsCheck, "checkCname")
      .mockImplementation(
        async (request: CnameCheckRequest): Promise<DnsRecordCheck> => {
          cnameUrls.set(
            request.fullDomain,
            request.getVerificationUrl("https"),
          );

          return CustomDomainDnsCheck.unchecked({
            fullDomain: request.fullDomain,
            expectedTarget: request.expectedTarget,
            outcome: live.has(request.fullDomain)
              ? DnsRecordCheckOutcome.Found
              : DnsRecordCheckOutcome.NotFound,
          });
        },
      );
    const findOneBy: SpyInstance<typeof StatusPageDomainService.findOneBy> =
      jest.spyOn(StatusPageDomainService, "findOneBy");
    const findBy: SpyInstance<typeof StatusPageDomainService.findBy> =
      jest.spyOn(StatusPageDomainService, "findBy");
    // What a write sets off besides the row: not what this is about.
    jest
      .spyOn(StatusPageDomainService, "onTriggerWorkflow")
      .mockResolvedValue();
    jest
      .spyOn(StatusPageDomainService, "onTriggerRealtime")
      .mockResolvedValue();
    jest.spyOn(AuditLogService, "recordUpdate").mockResolvedValue();
    jest
      .spyOn(CustomDomainResolutionCache, "invalidate")
      .mockResolvedValue(undefined as never);

    await StatusPageDomainService.updateSslProvisioningStatusForAllDomains();

    // Every ordered domain, once; none of the others.
    expect(probes).toBe(10_050);
    expect(probed.size).toBe(10_050);
    expect(
      Array.from(probed.keys()).every((name: string) => {
        return name.startsWith("ordered");
      }),
    ).toBe(true);

    // With the token read with it: no read of the row per domain.
    expect(probed.get("ordered10049.example.com")).toBe(
      "https://ordered10049.example.com/status-page-api/cname-verification/token-ordered10049",
    );
    expect(cnameUrls.get("ordered12.example.com")).toBe(
      "https://ordered12.example.com/status-page-api/cname-verification/token-ordered12",
    );
    expect(Array.from(cnameUrls.keys()).sort()).toEqual([...notServed].sort());
    expect(findOneBy).not.toHaveBeenCalled();

    // Eleven pages: ten of 1,000 and the last.
    expect(findBy).toHaveBeenCalledTimes(11);

    /*
     * Written: the two now served, the one not served whose record is
     * still there, and the two whose record is gone, which lose their
     * certificate's state as a domain that loses its record does.
     */
    const written: Array<Record<string, unknown>> = await database.query(
      `SELECT "fullDomain", "isCnameVerified", "isSslOrdered", "isSslProvisioned"
         FROM "${schema}"."StatusPageDomain"
        WHERE "version" <> 1
        ORDER BY "fullDomain"`,
    );

    expect(written).toEqual([
      {
        fullDomain: "ordered10040.example.com",
        isCnameVerified: false,
        isSslOrdered: false,
        isSslProvisioned: false,
      },
      {
        fullDomain: "ordered10049.example.com",
        isCnameVerified: true,
        isSslOrdered: true,
        isSslProvisioned: true,
      },
      {
        fullDomain: "ordered12.example.com",
        isCnameVerified: false,
        isSslOrdered: false,
        isSslProvisioned: false,
      },
      {
        fullDomain: "ordered3.example.com",
        isCnameVerified: true,
        isSslOrdered: true,
        isSslProvisioned: true,
      },
      {
        fullDomain: "ordered7.example.com",
        isCnameVerified: true,
        isSslOrdered: true,
        isSslProvisioned: false,
      },
    ]);

    // The rest keep what they had.
    const kept: Array<Record<string, unknown>> = await database.query(
      `SELECT "isSslOrdered", "isSslProvisioned", "isCustomCertificate",
              count(*)::integer AS "rows"
         FROM "${schema}"."StatusPageDomain"
        WHERE "version" = 1
        GROUP BY 1, 2, 3
        ORDER BY 1, 2, 3`,
    );

    expect(kept).toEqual([
      {
        isSslOrdered: false,
        isSslProvisioned: false,
        isCustomCertificate: false,
        rows: 200,
      },
      {
        isSslOrdered: true,
        isSslProvisioned: true,
        isCustomCertificate: false,
        rows: 10_045,
      },
      {
        isSslOrdered: true,
        isSslProvisioned: true,
        isCustomCertificate: true,
        rows: 200,
      },
    ]);
  });
});
