import TeamMemberService from "Common/Server/Services/TeamMemberService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import SeatReconciliation, {
  DRIFTED_SEATS_STATEMENT,
  FIRST_PAGE_AFTER,
  SeatReconciliationResult,
} from "../../../Server/Billing/SeatReconciliation";
import { StatementRunner } from "../../../Server/Billing/MeteredReportVisits";

/*
 * THE SEAT RECONCILIATION FINDS THE DRIFTED PROJECTS IN ONE STATEMENT
 * (#12371), and syncs only those. Here the statement's answers are made up;
 * what it finds against Postgres is SeatReconciliationPostgres.test.ts.
 */

const PLAN_ENV: Record<string, string> = {
  SUBSCRIPTION_PLAN_1: "Free,price_free_month,price_free_year,0,0,1,0",
  SUBSCRIPTION_PLAN_2:
    "Growth,price_growth_month,price_growth_year,22,240,2,14",
};

function id(n: number): string {
  return `12371000-0000-4000-8000-${n.toString().padStart(12, "0")}`;
}

// A runner whose pages are given in order; every statement it was handed.
function runnerOf(pages: Array<Array<string>>): {
  runner: StatementRunner;
  calls: Array<{ statement: string; parameters: Array<unknown> }>;
} {
  const calls: Array<{ statement: string; parameters: Array<unknown> }> = [];
  let page: number = 0;

  return {
    calls: calls,
    runner: {
      query: async (
        statement: string,
        parameters: Array<unknown>,
      ): Promise<unknown> => {
        calls.push({ statement, parameters });
        const projectIds: Array<string> = pages[page++] || [];

        return projectIds.map((projectId: string) => {
          return { projectId };
        });
      },
    },
  };
}

let sync: jest.SpyInstance;
let errorSpy: jest.SpyInstance;
const keptEnv: Record<string, string | undefined> = {};
const ORIGINAL_PAGE_SIZE: number = SeatReconciliation.PAGE_SIZE;

beforeEach(() => {
  // Only the plans named here: none the environment (config.env) names.
  for (const key of Object.keys(process.env)) {
    if (key.startsWith("SUBSCRIPTION_PLAN_")) {
      keptEnv[key] = process.env[key];
      delete process.env[key];
    }
  }

  Object.assign(process.env, PLAN_ENV);

  sync = jest
    .spyOn(
      TeamMemberService,
      "updateSubscriptionSeatsByUniqueTeamMembersInProject",
    )
    .mockResolvedValue(undefined);
  errorSpy = jest.spyOn(logger, "error").mockImplementation(() => {});
  jest.spyOn(logger, "info").mockImplementation(() => {});
});

afterEach(() => {
  for (const key of Object.keys(PLAN_ENV)) {
    delete process.env[key];
  }

  for (const [key, value] of Object.entries(keptEnv)) {
    if (value !== undefined) {
      process.env[key] = value;
    }

    delete keptEnv[key];
  }

  SeatReconciliation.PAGE_SIZE = ORIGINAL_PAGE_SIZE;
  jest.restoreAllMocks();
});

describe("a seat reconciliation run", () => {
  test("with nothing drifted is one statement: no sync, so no lock and no payment provider call", async () => {
    const { runner, calls } = runnerOf([[]]);

    const result: SeatReconciliationResult = await SeatReconciliation.reconcile(
      { deadline: JobDeadline.none(), runner },
    );

    expect(calls).toHaveLength(1);
    expect(calls[0]!.statement).toBe(DRIFTED_SEATS_STATEMENT);
    expect(sync).not.toHaveBeenCalled();
    expect(result).toEqual({
      pagesRead: 1,
      drifted: 0,
      synced: 0,
      failed: 0,
      stoppedAtDeadline: false,
    });
  });

  test("asks for the projects on the plans the seat sync knows, from the first id, a page at a time", async () => {
    const { runner, calls } = runnerOf([[]]);

    await SeatReconciliation.reconcile({
      deadline: JobDeadline.none(),
      runner,
    });

    const [planIds, after, limit] = calls[0]!.parameters as [
      Array<string>,
      string,
      number,
    ];

    expect([...planIds].sort()).toEqual(
      [
        "price_free_month",
        "price_free_year",
        "price_growth_month",
        "price_growth_year",
      ].sort(),
    );
    expect(after).toBe(FIRST_PAGE_AFTER);
    expect(limit).toBe(SeatReconciliation.PAGE_SIZE);
  });

  test("syncs each drifted project it finds, one after another", async () => {
    const { runner } = runnerOf([[id(1), id(2), id(3)]]);

    const result: SeatReconciliationResult = await SeatReconciliation.reconcile(
      { deadline: JobDeadline.none(), runner },
    );

    expect(
      sync.mock.calls.map((call: Array<unknown>): string => {
        return (call[0] as ObjectID).toString();
      }),
    ).toEqual([id(1), id(2), id(3)]);
    expect(result).toEqual({
      pagesRead: 1,
      drifted: 3,
      synced: 3,
      failed: 0,
      stoppedAtDeadline: false,
    });
  });

  test("reads the next page after the last project of a full one, and stops at a short one", async () => {
    SeatReconciliation.PAGE_SIZE = 2;
    const { runner, calls } = runnerOf([
      [id(1), id(2)],
      [id(5), id(9)],
      [id(12)],
    ]);

    const result: SeatReconciliationResult = await SeatReconciliation.reconcile(
      { deadline: JobDeadline.none(), runner },
    );

    expect(
      calls.map((call: { parameters: Array<unknown> }): unknown => {
        return call.parameters[1];
      }),
    ).toEqual([FIRST_PAGE_AFTER, id(2), id(9)]);
    expect(sync).toHaveBeenCalledTimes(5);
    expect(result.pagesRead).toBe(3);
  });

  test("a project whose sync fails is logged, and the others are synced; the next run tries it again", async () => {
    const failure: Error = new Error("Payment provider rate limit");
    sync.mockRejectedValueOnce(failure);
    const { runner } = runnerOf([[id(1), id(2)]]);

    const result: SeatReconciliationResult = await SeatReconciliation.reconcile(
      { deadline: JobDeadline.none(), runner },
    );

    expect(sync).toHaveBeenCalledTimes(2);
    expect(result).toMatchObject({ drifted: 2, synced: 1, failed: 1 });
    expect(errorSpy).toHaveBeenCalledWith(failure, { projectId: id(1) });
  });

  test("stops at its deadline between projects, and says so", async () => {
    const deadline: JobDeadline = new JobDeadline();
    sync.mockImplementationOnce(async (): Promise<void> => {
      deadline.end();
    });
    const { runner, calls } = runnerOf([[id(1), id(2), id(3)]]);

    const result: SeatReconciliationResult = await SeatReconciliation.reconcile(
      { deadline, runner },
    );

    expect(sync).toHaveBeenCalledTimes(1);
    expect(calls).toHaveLength(1);
    expect(result).toMatchObject({
      drifted: 1,
      synced: 1,
      stoppedAtDeadline: true,
    });
  });

  test("a run whose deadline has already passed reads nothing", async () => {
    const deadline: JobDeadline = new JobDeadline();
    deadline.end();
    const { runner, calls } = runnerOf([[id(1)]]);

    const result: SeatReconciliationResult = await SeatReconciliation.reconcile(
      { deadline, runner },
    );

    expect(calls).toEqual([]);
    expect(sync).not.toHaveBeenCalled();
    expect(result.stoppedAtDeadline).toBe(true);
  });

  test("with no plan configured there is nothing the seat sync could sync: no statement", async () => {
    for (const key of Object.keys(PLAN_ENV)) {
      delete process.env[key];
    }
    jest.spyOn(SeatReconciliation, "getPlanIds").mockReturnValue([]);
    const { runner, calls } = runnerOf([[id(1)]]);

    await SeatReconciliation.reconcile({
      deadline: JobDeadline.none(),
      runner,
    });

    expect(calls).toEqual([]);
    expect(sync).not.toHaveBeenCalled();
  });
});

describe("the drifted seats statement", () => {
  test("counts people as the seat sync does: distinct users, pending invitations included, deleted memberships not", () => {
    expect(DRIFTED_SEATS_STATEMENT).toContain(
      'COUNT(DISTINCT member."userId")::int',
    );
    expect(DRIFTED_SEATS_STATEMENT).toContain('member."deletedAt" IS NULL');
    expect(DRIFTED_SEATS_STATEMENT).not.toContain("hasAcceptedInvitation");
  });

  test("finds unknown (null) seats too, and only projects not deleted with a subscription", () => {
    expect(DRIFTED_SEATS_STATEMENT).toContain(
      'project."paymentProviderSubscriptionSeats" IS DISTINCT FROM',
    );
    expect(DRIFTED_SEATS_STATEMENT).toContain('project."deletedAt" IS NULL');
    expect(DRIFTED_SEATS_STATEMENT).toContain(
      'project."paymentProviderSubscriptionId" IS NOT NULL',
    );
    expect(DRIFTED_SEATS_STATEMENT).toContain('ORDER BY project."_id"');
  });
});
