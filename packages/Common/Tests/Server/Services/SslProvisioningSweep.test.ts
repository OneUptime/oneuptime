import DashboardDomainService from "../../../Server/Services/DashboardDomainService";
import FormDomainService from "../../../Server/Services/FormDomainService";
import StatusPageDomainService from "../../../Server/Services/StatusPageDomainService";
import Domain from "../../../Server/Types/Domain";
import CustomDomainDnsCheck, {
  CnameCheckRequest,
} from "../../../Server/Utils/CustomDomain/CustomDomainDnsCheck";
import {
  DnsRecordCheck,
  DnsRecordCheckOutcome,
} from "../../../Types/CustomDomain/DnsRecordCheck";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * THE SSL PROVISIONING SWEEPS: WHICH DOMAINS EACH RUN CHECKS, AND WHAT IT
 * READS (#12688).
 *
 * Every 15 minutes the status page, dashboard and form domain sweeps check
 * whether each domain with a Let's Encrypt certificate ordered is served on
 * it yet. Each read the ordered domains in one query of at most 10,000, so
 * a domain past the first 10,000 was never checked and an expired
 * certificate on it never noticed by this sweep. Each read every domain's
 * row again for its token and whether it was recorded as provisioned, and
 * a third time, for the token, when its HTTPS check failed and its CNAME
 * record was checked. Now each reads the ordered domains a page at a time,
 * with the token and isSslProvisioned, and reads no row of a domain it
 * checks.
 *
 * Each service runs here over a table of its own: its reads and writes are
 * spied on, and the HTTPS check and the DNS check answer from lists of
 * served and live names. SslProvisioningSweepPostgres.test.ts runs the
 * status page sweep on a real Postgres.
 */

type Row = {
  _id: string;
  id: ObjectID;
  fullDomain: string;
  cnameVerificationToken: string;
  isCnameVerified: boolean;
  isSslOrdered: boolean;
  isSslProvisioned: boolean;
  isCustomCertificate: boolean;
};

type Write = { fullDomain: string; data: Record<string, unknown> };

type FindByCall = {
  query: Record<string, unknown>;
  select: Record<string, boolean>;
  limit: number;
  skip: number;
};

type Spyable = Record<string, (...args: Array<unknown>) => unknown>;

type Kind = {
  name: string;
  service: {
    updateSslProvisioningStatusForAllDomains: () => Promise<void>;
  };
};

const KINDS: Array<Kind> = [
  { name: "status page", service: StatusPageDomainService },
  { name: "dashboard", service: DashboardDomainService },
  { name: "form", service: FormDomainService },
];

type Table = {
  rows: Array<Row>;
  // The names whose certificate is served over HTTPS.
  served: Set<string>;
  // The names whose CNAME record is found.
  live: Set<string>;
  // The URL of every HTTPS check.
  probed: Array<string>;
  // The name and verification URL of every CNAME check.
  cnameChecks: Map<string, string>;
  findByCalls: Array<FindByCall>;
  // Reads of one domain's row.
  rowReads: number;
  // Writes of a CNAME answer, by name.
  cnameWrites: Array<Write>;
  // Writes of isSslProvisioned, by name.
  provisionedWrites: Map<string, boolean>;
};

function makeRow(
  fullDomain: string,
  state: Partial<Omit<Row, "_id" | "id" | "fullDomain">> = {},
): Row {
  const id: ObjectID = ObjectID.generate();

  return {
    _id: id.toString(),
    id: id,
    fullDomain: fullDomain,
    cnameVerificationToken: `token-${fullDomain}`,
    isCnameVerified: true,
    isSslOrdered: true,
    isSslProvisioned: true,
    isCustomCertificate: false,
    ...state,
  };
}

// What a read selects of a row, as the database answers it.
function selected(row: Row, select: Record<string, boolean>): Partial<Row> {
  const answer: Partial<Row> = {};

  for (const column of Object.keys(select)) {
    (answer as Record<string, unknown>)[column] = (
      row as unknown as Record<string, unknown>
    )[column];
  }

  if (select["_id"]) {
    answer.id = row.id;
  }

  return answer;
}

/*
 * The kind's domain table, and the answers of the HTTPS and DNS checks.
 * The sweep's reads go through forEachBatchByKeyset, which pages by _id.
 */
function setUpTable(kind: Kind, rows: Array<Row>): Table {
  const table: Table = {
    rows: rows,
    served: new Set<string>(),
    live: new Set<string>(),
    probed: [],
    cnameChecks: new Map<string, string>(),
    findByCalls: [],
    rowReads: 0,
    cnameWrites: [],
    provisionedWrites: new Map<string, boolean>(),
  };
  const service: Spyable = kind.service as unknown as Spyable;

  const byName: (fullDomain: string) => Row | undefined = (
    fullDomain: string,
  ): Row | undefined => {
    return table.rows.find((row: Row) => {
      return row.fullDomain === fullDomain;
    });
  };

  jest.spyOn(service, "findBy").mockImplementation((async (
    call: FindByCall,
  ): Promise<Array<Partial<Row>>> => {
    table.findByCalls.push(call);

    // The sweep reads the domains with a Let's Encrypt certificate ordered.
    expect(call.query["isSslOrdered"]).toBe(true);
    expect(call.query["isCustomCertificate"]).toBe(false);

    // The page after the last row of the one before (forEachBatchByKeyset).
    const pastId: string | undefined = call.query["_id"]
      ? String(
          Object.values(
            (call.query["_id"] as FindOperator<unknown>)
              .objectLiteralParameters || {},
          )[0],
        )
      : undefined;

    return table.rows
      .filter((row: Row) => {
        return (
          row.isSslOrdered &&
          !row.isCustomCertificate &&
          (pastId === undefined || row._id > pastId)
        );
      })
      .sort((a: Row, b: Row) => {
        return a._id < b._id ? -1 : 1;
      })
      .slice(call.skip, call.skip + call.limit)
      .map((row: Row) => {
        return selected(row, call.select);
      });
  }) as never);

  // A read of one row, by _id or by name.
  jest.spyOn(service, "findOneBy").mockImplementation((async (call: {
    query: { _id?: string; fullDomain?: string };
    select: Record<string, boolean>;
  }): Promise<Partial<Row> | null> => {
    table.rowReads++;

    const row: Row | undefined = table.rows.find((candidate: Row) => {
      return (
        candidate._id === call.query._id ||
        candidate.fullDomain === call.query.fullDomain
      );
    });

    return row ? selected(row, call.select) : null;
  }) as never);

  // Every write of a CNAME answer is one updateOneBy by name.
  jest.spyOn(service, "updateOneBy").mockImplementation((async (update: {
    query: { fullDomain: string };
    data: Record<string, unknown>;
  }): Promise<number> => {
    table.cnameWrites.push({
      fullDomain: update.query.fullDomain,
      data: update.data,
    });

    const row: Row | undefined = byName(update.query.fullDomain);

    if (!row) {
      return 0;
    }

    Object.assign(row, update.data);
    return 1;
  }) as never);

  // Every write of isSslProvisioned is one updateOneById.
  jest.spyOn(service, "updateOneById").mockImplementation((async (update: {
    id: ObjectID;
    data: { isSslProvisioned: boolean };
  }): Promise<void> => {
    const row: Row | undefined = table.rows.find((candidate: Row) => {
      return candidate._id === update.id.toString();
    });

    table.provisionedWrites.set(
      row?.fullDomain || "unknown",
      update.data.isSslProvisioned,
    );

    if (row) {
      Object.assign(row, update.data);
    }
  }) as never);

  // The HTTPS check: whether the domain serves its certificate.
  jest
    .spyOn(Domain, "getForDomainVerification")
    .mockImplementation((async (request: { url: string }) => {
      table.probed.push(request.url);

      const isServed: boolean = Array.from(table.served).some(
        (fullDomain: string) => {
          return request.url.startsWith(`https://${fullDomain}/`);
        },
      );

      return {
        isFailure: (): boolean => {
          return !isServed;
        },
        isSuccess: (): boolean => {
          return isServed;
        },
      };
    }) as never);

  // The DNS check: whether the domain's CNAME record is found.
  jest
    .spyOn(CustomDomainDnsCheck, "checkCname")
    .mockImplementation(
      async (request: CnameCheckRequest): Promise<DnsRecordCheck> => {
        table.cnameChecks.set(
          request.fullDomain,
          request.getVerificationUrl("https"),
        );

        return CustomDomainDnsCheck.unchecked({
          fullDomain: request.fullDomain,
          expectedTarget: request.expectedTarget,
          outcome: table.live.has(request.fullDomain)
            ? DnsRecordCheckOutcome.Found
            : DnsRecordCheckOutcome.NotFound,
        });
      },
    );

  return table;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe.each(KINDS)(
  "the $name domain SSL provisioning sweep",
  (kind: Kind) => {
    test("reaches every ordered domain past the first 10,000, a page at a time, and no other", async () => {
      const rows: Array<Row> = [];
      for (let index: number = 0; index < 10_050; index++) {
        rows.push(makeRow(`ordered${index}.example.com`));
      }
      // Not the sweep's: serving an uploaded certificate, or none ordered.
      for (let index: number = 0; index < 30; index++) {
        rows.push(
          makeRow(`uploaded${index}.example.com`, {
            isCustomCertificate: true,
          }),
        );
        rows.push(
          makeRow(`unordered${index}.example.com`, {
            isSslOrdered: false,
            isSslProvisioned: false,
          }),
        );
      }
      const table: Table = setUpTable(kind, rows);
      for (let index: number = 0; index < 10_050; index++) {
        table.served.add(`ordered${index}.example.com`);
      }

      await kind.service.updateSslProvisioningStatusForAllDomains();

      const checked: Array<string> = table.probed.map((url: string) => {
        return url.split("/")[2]!;
      });

      expect(checked).toHaveLength(10_050);
      expect(new Set(checked).size).toBe(10_050);
      expect(
        checked.every((name: string) => {
          return name.startsWith("ordered");
        }),
      ).toBe(true);

      // Pages of 1,000 by _id, never an OFFSET.
      expect(table.findByCalls).toHaveLength(11);
      for (const call of table.findByCalls) {
        expect(call.limit).toBe(1_000);
        expect(call.skip).toBe(0);
      }

      // No row read again; each served and recorded so: nothing written.
      expect(table.rowReads).toBe(0);
      expect(table.cnameWrites).toEqual([]);
      expect(table.provisionedWrites.size).toBe(0);
    });

    test("checks each domain with the token read with it, and the CNAME record of one not served too: no read of its row", async () => {
      const table: Table = setUpTable(kind, [
        makeRow("served.example.com"),
        makeRow("waiting.example.com", { isSslProvisioned: false }),
      ]);
      table.served.add("served.example.com");
      table.live.add("waiting.example.com");

      await kind.service.updateSslProvisioningStatusForAllDomains();

      expect(table.rowReads).toBe(0);
      expect(
        table.probed
          .map((url: string) => {
            return url.split("/").pop();
          })
          .sort(),
      ).toEqual(["token-served.example.com", "token-waiting.example.com"]);
      expect(Array.from(table.cnameChecks.keys())).toEqual([
        "waiting.example.com",
      ]);
      expect(
        table.cnameChecks
          .get("waiting.example.com")!
          .endsWith("/token-waiting.example.com"),
      ).toBe(true);
    });

    test("writes isSslProvisioned only when it changes, and a domain whose record is gone loses its certificate's state", async () => {
      const table: Table = setUpTable(kind, [
        makeRow("now-served.example.com", { isSslProvisioned: false }),
        makeRow("still-served.example.com"),
        makeRow("stopped.example.com"),
        makeRow("still-waiting.example.com", { isSslProvisioned: false }),
        makeRow("gone.example.com"),
      ]);
      table.served.add("now-served.example.com");
      table.served.add("still-served.example.com");
      table.live.add("stopped.example.com");
      table.live.add("still-waiting.example.com");

      await kind.service.updateSslProvisioningStatusForAllDomains();

      expect(
        Array.from(table.provisionedWrites.entries()).sort(
          (a: [string, boolean], b: [string, boolean]) => {
            return a[0] < b[0] ? -1 : 1;
          },
        ),
      ).toEqual([
        ["gone.example.com", false],
        ["now-served.example.com", true],
        ["stopped.example.com", false],
      ]);

      // The CNAME record of each one not served is checked; only gone's is missing.
      expect(Array.from(table.cnameChecks.keys()).sort()).toEqual([
        "gone.example.com",
        "still-waiting.example.com",
        "stopped.example.com",
      ]);
      expect(
        table.cnameWrites.filter((write: Write) => {
          return write.fullDomain === "gone.example.com";
        }),
      ).toEqual([
        {
          fullDomain: "gone.example.com",
          data: {
            isCnameVerified: false,
            isSslOrdered: false,
            isSslProvisioned: false,
          },
        },
      ]);
      expect(table.rowReads).toBe(0);
    });
  },
);
