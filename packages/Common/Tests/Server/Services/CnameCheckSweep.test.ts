import DashboardDomainService from "../../../Server/Services/DashboardDomainService";
import FormDomainService from "../../../Server/Services/FormDomainService";
import StatusPageDomainService from "../../../Server/Services/StatusPageDomainService";
import CnameCheckSchedule from "../../../Server/Utils/CustomDomain/CnameCheckSchedule";
import CustomDomainDnsCheck, {
  CnameCheckRequest,
} from "../../../Server/Utils/CustomDomain/CustomDomainDnsCheck";
import {
  DnsRecordCheck,
  DnsRecordCheckOutcome,
} from "../../../Types/CustomDomain/DnsRecordCheck";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * THE CNAME SWEEPS: WHICH DOMAINS EACH RUN CHECKS, AND WHAT IT WRITES
 * (#12165).
 *
 * The status page, dashboard and form domain sweeps ran every 15 minutes
 * and checked every unverified domain on every run - read in one query of
 * at most 10,000, each one's token read again, each answer written back,
 * the same "not found" 96 times a day for a domain nobody ever pointed at
 * OneUptime. Now each run checks the domains due by CnameCheckSchedule,
 * read a page at a time, with the token read alongside, and writes a
 * domain only when its answer changed.
 *
 * Each service runs here over a table of its own: the reads and writes are
 * spied on, the DNS check answers from a list of live names, and the clock
 * is a fake one. A read with a condition on updatedAt is held to
 * CnameCheckSchedule.dueOn for the run, and picks the rows by
 * CnameCheckSchedule.isDue: CnameCheckSweepPostgres.test.ts holds dueOn's
 * SQL to isDue on a real Postgres.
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
  updatedAt: Date;
};

type Write = { fullDomain: string; data: Record<string, unknown> };

type FindByCall = {
  query: Record<string, unknown>;
  limit: number;
  skip: number;
};

type Spyable = Record<string, (...args: Array<unknown>) => unknown>;

type Kind = {
  name: string;
  service: {
    verifyCnameWhoseCnameisNotVerified: () => Promise<void>;
    checkCname: (
      fullDomain: string,
      options?: { lookUpDnsEvenWhenReached?: boolean },
    ) => Promise<DnsRecordCheck>;
  };
};

const KINDS: Array<Kind> = [
  { name: "status page", service: StatusPageDomainService },
  { name: "dashboard", service: DashboardDomainService },
  { name: "form", service: FormDomainService },
];

const MINUTE_MS: number = 60 * 1000;
const DAY_MS: number = 24 * 60 * MINUTE_MS;
const RUN_MS: number = 15 * MINUTE_MS;

// A run twenty minutes past the hour: it checks only domains looked for under an hour.
const RUN_AT: Date = new Date("2026-12-01T10:20:04.000Z");

function after(date: Date, ms: number): Date {
  return new Date(date.getTime() + ms);
}

// A condition's SQL with its parameters' names left out, and their values.
function shapeOf(condition: FindOperator<unknown>): {
  sql: string;
  values: Array<unknown>;
} {
  return {
    sql: condition.getSql!('"updatedAt"').replace(/:\w+/g, ":?"),
    values: Object.values(condition.objectLiteralParameters || {}),
  };
}

type Table = {
  rows: Array<Row>;
  live: Set<string>;
  checked: Array<string>;
  verificationUrls: Map<string, string>;
  writes: Array<Write>;
  findByCalls: Array<FindByCall>;
  rowReads: number;
  ordered: Array<string>;
};

let clock: Date = RUN_AT;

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
    isCnameVerified: false,
    isSslOrdered: false,
    isSslProvisioned: false,
    isCustomCertificate: false,
    updatedAt: after(RUN_AT, -10 * MINUTE_MS),
    ...state,
  };
}

/*
 * The kind's domain table, the DNS answers, and the clock. Reads by the
 * sweep go through forEachBatchByKeyset, which pages by _id.
 */
function setUpTable(kind: Kind, rows: Array<Row>): Table {
  const table: Table = {
    rows: rows,
    live: new Set<string>(),
    checked: [],
    verificationUrls: new Map<string, string>(),
    writes: [],
    findByCalls: [],
    rowReads: 0,
    ordered: [],
  };
  const service: Spyable = kind.service as unknown as Spyable;

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return clock;
  });

  jest.spyOn(service, "findBy").mockImplementation((async (
    call: FindByCall,
  ): Promise<Array<Row>> => {
    table.findByCalls.push(call);

    // The sweep reads unverified domains.
    expect(call.query["isCnameVerified"]).toBe(false);

    // Only those due at this run, when the read says so: dueOn's condition.
    const dueOn: FindOperator<unknown> | undefined = call.query["updatedAt"] as
      | FindOperator<unknown>
      | undefined;

    if (dueOn) {
      expect(shapeOf(dueOn)).toEqual(
        shapeOf(
          CnameCheckSchedule.dueOn(clock) as unknown as FindOperator<unknown>,
        ),
      );
    }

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
          !row.isCnameVerified &&
          (!dueOn ||
            CnameCheckSchedule.isDue({
              since: row.updatedAt,
              runAt: clock,
            })) &&
          (pastId === undefined || row._id > pastId)
        );
      })
      .sort((a: Row, b: Row) => {
        return a._id < b._id ? -1 : 1;
      })
      .slice(0, call.limit)
      .map((row: Row) => {
        return { ...row };
      });
  }) as never);

  // A read of one row: what checkCname does without the token.
  jest.spyOn(service, "findOneBy").mockImplementation((async (call: {
    query: { fullDomain: string };
  }): Promise<Row | null> => {
    table.rowReads++;

    const row: Row | undefined = table.rows.find((candidate: Row) => {
      return candidate.fullDomain === call.query.fullDomain;
    });

    return row ? { ...row } : null;
  }) as never);

  // Every write of a CNAME answer is one updateOneBy by name.
  jest.spyOn(service, "updateOneBy").mockImplementation((async (update: {
    query: { fullDomain: string };
    data: Record<string, unknown>;
  }): Promise<number> => {
    table.writes.push({
      fullDomain: update.query.fullDomain,
      data: update.data,
    });

    const row: Row | undefined = table.rows.find((candidate: Row) => {
      return candidate.fullDomain === update.query.fullDomain;
    });

    if (!row) {
      return 0;
    }

    // As the database does: every write moves the row's updatedAt.
    Object.assign(row, update.data, { updatedAt: clock });
    return 1;
  }) as never);

  jest
    .spyOn(service, "orderCertsForVerifiedDomainsWithoutOne")
    .mockImplementation((async (domains: Array<Row>): Promise<void> => {
      for (const domain of domains) {
        table.ordered.push(domain.fullDomain);
      }
    }) as never);

  jest
    .spyOn(CustomDomainDnsCheck, "checkCname")
    .mockImplementation(
      async (request: CnameCheckRequest): Promise<DnsRecordCheck> => {
        table.checked.push(request.fullDomain);
        table.verificationUrls.set(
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
  clock = RUN_AT;
});

describe.each(KINDS)("the $name domain CNAME sweep", (kind: Kind) => {
  test("a check whose answer is the one the row holds writes nothing", async () => {
    const table: Table = setUpTable(kind, [
      makeRow("a.example.com"),
      makeRow("b.example.com"),
      makeRow("c.example.com"),
    ]);

    await kind.service.verifyCnameWhoseCnameisNotVerified();

    expect(table.checked.sort()).toEqual([
      "a.example.com",
      "b.example.com",
      "c.example.com",
    ]);
    expect(table.writes).toEqual([]);
    expect(table.ordered).toEqual([]);
  });

  test("a domain whose record is found is verified, in one write, and its certificate ordered in the same run", async () => {
    const table: Table = setUpTable(kind, [
      makeRow("live.example.com"),
      makeRow("not-yet.example.com"),
    ]);
    table.live.add("live.example.com");

    await kind.service.verifyCnameWhoseCnameisNotVerified();

    expect(table.writes).toEqual([
      { fullDomain: "live.example.com", data: { isCnameVerified: true } },
    ]);
    expect(table.ordered).toEqual(["live.example.com"]);
  });

  test("a domain not found that is still recorded as ordering or serving a certificate is unrecorded, as one that loses its record", async () => {
    const table: Table = setUpTable(kind, [
      makeRow("ordered.example.com", { isSslOrdered: true }),
      makeRow("provisioned.example.com", { isSslProvisioned: true }),
      makeRow("plain.example.com"),
    ]);

    await kind.service.verifyCnameWhoseCnameisNotVerified();

    const unrecorded: Record<string, unknown> = {
      isCnameVerified: false,
      isSslOrdered: false,
      isSslProvisioned: false,
    };

    expect(
      table.writes.sort((a: Write, b: Write) => {
        return a.fullDomain < b.fullDomain ? -1 : 1;
      }),
    ).toEqual([
      { fullDomain: "ordered.example.com", data: unrecorded },
      { fullDomain: "provisioned.example.com", data: unrecorded },
    ]);
  });

  test("checks each domain with the token read with it: no read of the row per domain", async () => {
    const table: Table = setUpTable(kind, [
      makeRow("a.example.com"),
      makeRow("b.example.com"),
    ]);

    await kind.service.verifyCnameWhoseCnameisNotVerified();

    expect(table.rowReads).toBe(0);
    expect(table.verificationUrls.get("a.example.com")).toContain(
      "token-a.example.com",
    );
    expect(table.verificationUrls.get("b.example.com")).toContain(
      "token-b.example.com",
    );
  });

  test("reaches every due domain past the first 10,000, a page at a time, and none that is not due", async () => {
    const rows: Array<Row> = [];
    for (let index: number = 0; index < 10_050; index++) {
      rows.push(makeRow(`due${index}.example.com`));
    }
    // Looked for for three days: checked on the first run of 10:00, not at 10:20.
    for (let index: number = 0; index < 50; index++) {
      rows.push(
        makeRow(`daily${index}.example.com`, {
          updatedAt: after(RUN_AT, -3 * DAY_MS),
        }),
      );
    }
    const table: Table = setUpTable(kind, rows);

    await kind.service.verifyCnameWhoseCnameisNotVerified();

    expect(table.checked).toHaveLength(10_050);
    expect(new Set(table.checked).size).toBe(10_050);
    expect(
      table.checked.some((name: string) => {
        return name.startsWith("daily");
      }),
    ).toBe(false);

    // Pages of 1,000 by _id, never an OFFSET.
    expect(table.findByCalls).toHaveLength(11);
    for (const call of table.findByCalls) {
      expect(call.limit).toBe(1_000);
      expect(call.skip).toBe(0);
    }
    expect(table.writes).toEqual([]);
  });

  test("with a fake clock: unverified for 30 days, a domain is checked at most once a day; a failed Check now has the next run check it, and every run for an hour", async () => {
    const addedAt: Date = new Date("2026-10-31T09:37:12.000Z");
    const table: Table = setUpTable(kind, [
      makeRow("abandoned.example.com", { updatedAt: addedAt }),
    ]);

    // Every run of eight days from its 30th day, on the quarter hour.
    const checksByDay: Map<string, number> = new Map<string, number>();
    let runs: number = 0;
    for (
      clock = new Date("2026-11-30T10:00:03.000Z");
      clock.getTime() < new Date("2026-12-08T10:00:00.000Z").getTime();
      clock = after(clock, RUN_MS)
    ) {
      const before: number = table.checked.length;
      await kind.service.verifyCnameWhoseCnameisNotVerified();
      runs++;

      const day: string = clock.toISOString().slice(0, 10);
      checksByDay.set(
        day,
        (checksByDay.get(day) || 0) + table.checked.length - before,
      );
    }

    expect(runs).toBe(8 * 96);
    for (const checks of checksByDay.values()) {
      expect(checks).toBeLessThanOrEqual(1);
    }
    // Weekly by then: the first run of the hour it was added in, on the weekday, a Saturday.
    expect(table.checked).toEqual(["abandoned.example.com"]);
    expect(checksByDay.get("2026-12-05")).toBe(1);
    expect(table.writes).toEqual([]);

    // Someone clicks Check now at 10:07, before adding the record.
    clock = new Date("2026-12-08T10:07:41.000Z");
    const checksBefore: number = table.checked.length;
    await kind.service.checkCname("abandoned.example.com", {
      lookUpDnsEvenWhenReached: true,
    });

    expect(table.checked.length).toBe(checksBefore + 1);
    expect(table.writes).toEqual([
      {
        fullDomain: "abandoned.example.com",
        data: {
          isCnameVerified: false,
          isSslOrdered: false,
          isSslProvisioned: false,
        },
      },
    ]);
    // The write moved the row's updatedAt: the sweep looks for the record afresh.
    expect(table.rows[0]!.updatedAt).toEqual(clock);

    // The next four runs check it; the record goes live before the fourth.
    const checkedRuns: Array<string> = [];
    for (const runAt of [
      "2026-12-08T10:15:03.000Z",
      "2026-12-08T10:30:03.000Z",
      "2026-12-08T10:45:03.000Z",
      "2026-12-08T11:00:03.000Z",
    ]) {
      clock = new Date(runAt);
      if (runAt.startsWith("2026-12-08T11:00")) {
        table.live.add("abandoned.example.com");
      }

      const before: number = table.checked.length;
      await kind.service.verifyCnameWhoseCnameisNotVerified();

      if (table.checked.length > before) {
        checkedRuns.push(runAt);
      }
    }

    expect(checkedRuns).toHaveLength(4);
    expect(table.rows[0]!.isCnameVerified).toBe(true);
    expect(table.ordered).toEqual(["abandoned.example.com"]);
  });
});
