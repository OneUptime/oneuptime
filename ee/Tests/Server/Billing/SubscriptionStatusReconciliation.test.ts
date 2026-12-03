import SubscriptionStatusReconciliation, {
  SubscriptionStatusCursorMissingError,
  SUBSCRIPTION_STATUS_JOB_NAME,
  SUBSCRIPTION_STATUS_JOB_TIMEOUT_MS,
  SUBSCRIPTION_STATUS_PAGE_SIZE,
  SUBSCRIPTION_STATUS_RUN_BUDGET_MS,
  SubscriptionStatusListSource,
  SubscriptionStatusPage,
  SubscriptionStatusPassRunSummary,
  SubscriptionStatusPassState,
  SubscriptionStatusPassStore,
  ValkeySubscriptionStatusPassStore,
  isNewSubscriptionStatusPassDue,
  parseSubscriptionStatusPassState,
  serializeSubscriptionStatusPassState,
} from "../../../Server/Billing/SubscriptionStatusReconciliation";
import {
  ProjectSubscription,
  ProjectSubscriptionKind,
  ProjectSubscriptionStoreType,
} from "../../../Server/Billing/SubscriptionStatusSync";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import logger from "Common/Server/Utils/Logger";
import SubscriptionStatus from "Common/Types/Billing/SubscriptionStatus";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import { beforeEach, describe, expect, it } from "@jest/globals";

/*
 * The daily reconciliation of every project's subscription statuses with
 * Stripe (#12352), against a fake Stripe account and fake Project rows, on a
 * fake clock. What the issue asks of it is pinned with many projects:
 *
 *   - Stripe calls per pass <= ceil(subscriptions / 100) + one invoice
 *     listing per inactive subscription a project holds;
 *   - a pass where no status changed writes no Project row;
 *   - a pass outlives its runs, carried on from the last page read, and no
 *     page is read twice or skipped.
 *
 * And what keeps it correct: only what changed is written, each read from
 * Stripe again first, so a newer status a webhook wrote meanwhile is never
 * overwritten.
 */

jest.mock("Common/Server/Services/ProjectService", () => {
  return { __esModule: true, default: {} };
});

jest.mock("Common/Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: { getString: jest.fn(), setString: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

interface FakeSubscription {
  id: string;
  status: SubscriptionStatus;
  customerId: string;
}

interface FakeProject {
  projectId: ObjectID;
  customerId: string;
  planSubscriptionId: string | null;
  planStatus: SubscriptionStatus | null;
  meteredSubscriptionId: string | null;
  meteredStatus: SubscriptionStatus | null;
}

const START: Date = new Date("2026-12-03T08:00:00.000Z");

beforeEach(() => {
  jest.clearAllMocks();
});

// A clock a test moves on; every Stripe page takes a second of it.
class FakeClock {
  public at: number = START.getTime();

  public now = (): Date => {
    return new Date(this.at);
  };

  public advance(ms: number): void {
    this.at += ms;
  }
}

// Stripe's account: its subscriptions newest first, and its customers' debts.
class FakeStripeAccount implements SubscriptionStatusListSource {
  public subscriptions: Array<FakeSubscription> = [];
  public owing: Set<string> = new Set();
  public listCalls: Array<{ startingAfter: string | null; limit: number }> = [];
  public statusReads: Array<string> = [];
  public invoiceReads: Array<string> = [];
  public failNextList: boolean = false;
  // Has no subscription to start any page after: another Stripe account's.
  public forgetsCursors: boolean = false;
  public failingCustomers: Set<string> = new Set();
  // Runs after a page is read, before it is reconciled: a webhook landing.
  public afterList: ((page: SubscriptionStatusPage) => void) | null = null;

  public constructor(private clock: FakeClock) {}

  public async listSubscriptionStatuses(data: {
    startingAfter: string | null;
    limit: number;
  }): Promise<SubscriptionStatusPage> {
    this.listCalls.push(data);
    this.clock.advance(1000);

    if (this.failNextList) {
      this.failNextList = false;
      throw new Error("Stripe is unreachable");
    }

    let start: number = 0;

    if (data.startingAfter) {
      const cursor: number = this.forgetsCursors
        ? -1
        : this.subscriptions.findIndex((each: FakeSubscription) => {
            return each.id === data.startingAfter;
          });

      // As StripeBillingProvider answers Stripe's resource_missing.
      if (cursor < 0) {
        throw new SubscriptionStatusCursorMissingError(data.startingAfter);
      }

      start = cursor + 1;
    }

    const slice: Array<FakeSubscription> = this.subscriptions.slice(
      start,
      start + data.limit,
    );

    const page: SubscriptionStatusPage = {
      subscriptions: slice.map((each: FakeSubscription) => {
        return { id: each.id, status: each.status };
      }),
      hasMore: start + data.limit < this.subscriptions.length,
    };

    if (this.afterList) {
      this.afterList(page);
    }

    return page;
  }

  public async getSubscriptionStatus(
    subscriptionId: string,
  ): Promise<SubscriptionStatus> {
    this.statusReads.push(subscriptionId);

    const subscription: FakeSubscription | undefined = this.subscriptions.find(
      (each: FakeSubscription) => {
        return each.id === subscriptionId;
      },
    );

    if (!subscription) {
      throw new Error(`No such subscription: ${subscriptionId}`);
    }

    return subscription.status;
  }

  public async hasUnpaidInvoices(customerId: string): Promise<boolean> {
    this.invoiceReads.push(customerId);

    if (this.failingCustomers.has(customerId)) {
      throw new Error(`Could not list the invoices of ${customerId}`);
    }

    return this.owing.has(customerId);
  }

  public statusOf(subscriptionId: string): SubscriptionStatus {
    return this.subscriptions.find((each: FakeSubscription) => {
      return each.id === subscriptionId;
    })!.status;
  }

  public setStatus(subscriptionId: string, status: SubscriptionStatus): void {
    this.subscriptions.find((each: FakeSubscription) => {
      return each.id === subscriptionId;
    })!.status = status;
  }

  public get stripeCalls(): number {
    return (
      this.listCalls.length + this.statusReads.length + this.invoiceReads.length
    );
  }
}

// The Project rows, written by compare-and-set as the real store writes them.
class FakeProjectRows implements ProjectSubscriptionStoreType {
  public projects: Array<FakeProject> = [];
  public lookups: Array<Array<string>> = [];
  public writes: Array<{ subscriptionId: string; status: SubscriptionStatus }> =
    [];

  public async findBySubscriptionIds(
    subscriptionIds: Array<string>,
  ): Promise<Array<ProjectSubscription>> {
    this.lookups.push(subscriptionIds);

    const found: Array<ProjectSubscription> = [];

    for (const project of this.projects) {
      if (
        project.planSubscriptionId &&
        subscriptionIds.includes(project.planSubscriptionId)
      ) {
        found.push({
          projectId: project.projectId,
          kind: ProjectSubscriptionKind.Plan,
          subscriptionId: project.planSubscriptionId,
          storedStatus: project.planStatus,
          customerId: project.customerId,
        });
      }

      if (
        project.meteredSubscriptionId &&
        subscriptionIds.includes(project.meteredSubscriptionId)
      ) {
        found.push({
          projectId: project.projectId,
          kind: ProjectSubscriptionKind.Metered,
          subscriptionId: project.meteredSubscriptionId,
          storedStatus: project.meteredStatus,
          customerId: project.customerId,
        });
      }
    }

    return found;
  }

  public async findByCustomerId(): Promise<Array<ProjectSubscription>> {
    throw new Error("The pass never looks projects up by customer.");
  }

  public async writeStatus(data: {
    subscription: ProjectSubscription;
    status: SubscriptionStatus;
  }): Promise<boolean> {
    const project: FakeProject | undefined = this.projects.find(
      (each: FakeProject) => {
        return (
          each.projectId.toString() === data.subscription.projectId.toString()
        );
      },
    );

    if (!project) {
      return false;
    }

    const isPlan: boolean =
      data.subscription.kind === ProjectSubscriptionKind.Plan;
    const namedId: string | null = isPlan
      ? project.planSubscriptionId
      : project.meteredSubscriptionId;
    const heldStatus: SubscriptionStatus | null = isPlan
      ? project.planStatus
      : project.meteredStatus;

    // The compare-and-set: still this subscription, still that status.
    if (
      namedId !== data.subscription.subscriptionId ||
      heldStatus !== data.subscription.storedStatus
    ) {
      return false;
    }

    if (isPlan) {
      project.planStatus = data.status;
    } else {
      project.meteredStatus = data.status;
    }

    this.writes.push({
      subscriptionId: data.subscription.subscriptionId,
      status: data.status,
    });

    return true;
  }

  public projectHolding(subscriptionId: string): FakeProject {
    return this.projects.find((each: FakeProject) => {
      return (
        each.planSubscriptionId === subscriptionId ||
        each.meteredSubscriptionId === subscriptionId
      );
    })!;
  }
}

// The pass as Valkey keeps it: serialized, as the real store writes it.
class FakePassStore implements SubscriptionStatusPassStore {
  public kept: string | null = null;
  public writes: number = 0;
  public failRead: boolean = false;

  public async read(): Promise<SubscriptionStatusPassState | null> {
    if (this.failRead) {
      throw new Error("Valkey is unreachable");
    }

    return parseSubscriptionStatusPassState(this.kept);
  }

  public async write(state: SubscriptionStatusPassState): Promise<void> {
    this.writes++;
    this.kept = serializeSubscriptionStatusPassState(state);
  }

  public get state(): SubscriptionStatusPassState | null {
    return parseSubscriptionStatusPassState(this.kept);
  }
}

const projectId: (index: number) => ObjectID = (index: number): ObjectID => {
  return new ObjectID(
    `12352000-0000-4000-8000-${index.toString().padStart(12, "0")}`,
  );
};

/*
 * An account of `projectCount` projects, each with its flat-fee and metered
 * subscription, created in order (the newest last, so listed first), and
 * `orphanCount` subscriptions no project holds: replaced by plan changes,
 * or of deleted projects. Every stored status matches Stripe.
 *
 * Every tenth project's subscriptions are inactive at Stripe: of those,
 * every other one owes money (stored as Stripe has it) and the rest owe
 * nothing (stored active).
 */
const buildAccount: (data: {
  clock: FakeClock;
  projectCount: number;
  orphanCount: number;
}) => { stripe: FakeStripeAccount; rows: FakeProjectRows } = (data: {
  clock: FakeClock;
  projectCount: number;
  orphanCount: number;
}): { stripe: FakeStripeAccount; rows: FakeProjectRows } => {
  const stripe: FakeStripeAccount = new FakeStripeAccount(data.clock);
  const rows: FakeProjectRows = new FakeProjectRows();
  const createdOldestFirst: Array<FakeSubscription> = [];

  for (let index: number = 0; index < data.projectCount; index++) {
    const customerId: string = `cus_${index}`;
    const isInactive: boolean = index % 10 === 0;
    const owes: boolean = isInactive && index % 20 === 0;
    const stripeStatus: SubscriptionStatus = isInactive
      ? SubscriptionStatus.Canceled
      : index % 3 === 0
        ? SubscriptionStatus.Trialing
        : SubscriptionStatus.Active;
    const storedStatus: SubscriptionStatus =
      isInactive && !owes ? SubscriptionStatus.Active : stripeStatus;

    if (owes) {
      stripe.owing.add(customerId);
    }

    createdOldestFirst.push(
      { id: `sub_plan_${index}`, status: stripeStatus, customerId },
      { id: `sub_metered_${index}`, status: stripeStatus, customerId },
    );

    rows.projects.push({
      projectId: projectId(index),
      customerId: customerId,
      planSubscriptionId: `sub_plan_${index}`,
      planStatus: storedStatus,
      meteredSubscriptionId: `sub_metered_${index}`,
      meteredStatus: storedStatus,
    });
  }

  for (let index: number = 0; index < data.orphanCount; index++) {
    createdOldestFirst.splice(index * 7, 0, {
      id: `sub_orphan_${index}`,
      status: SubscriptionStatus.Canceled,
      customerId: `cus_orphan_${index}`,
    });
  }

  stripe.subscriptions = createdOldestFirst.reverse();

  return { stripe, rows };
};

// The customers of the projects whose subscriptions are inactive at Stripe.
const inactiveCustomersOf: (
  stripe: FakeStripeAccount,
  rows: FakeProjectRows,
) => Set<string> = (
  stripe: FakeStripeAccount,
  rows: FakeProjectRows,
): Set<string> => {
  return new Set(
    rows.projects
      .filter((project: FakeProject) => {
        return (
          stripe.statusOf(project.planSubscriptionId!) ===
            SubscriptionStatus.Canceled ||
          stripe.statusOf(project.meteredSubscriptionId!) ===
            SubscriptionStatus.Canceled
        );
      })
      .map((project: FakeProject) => {
        return project.customerId;
      }),
  );
};

const runPass: (data: {
  stripe: FakeStripeAccount;
  rows: FakeProjectRows;
  store: FakePassStore;
  clock: FakeClock;
  runBudgetMs?: number;
  mustStop?: () => boolean;
  startPassWhenDone?: boolean;
}) => Promise<SubscriptionStatusPassRunSummary> = (data: {
  stripe: FakeStripeAccount;
  rows: FakeProjectRows;
  store: FakePassStore;
  clock: FakeClock;
  runBudgetMs?: number;
  mustStop?: () => boolean;
  startPassWhenDone?: boolean;
}): Promise<SubscriptionStatusPassRunSummary> => {
  return SubscriptionStatusReconciliation.run({
    source: data.stripe,
    store: data.store,
    projects: data.rows,
    now: data.clock.now,
    runBudgetMs: data.runBudgetMs,
    mustStop:
      data.mustStop ||
      ((): boolean => {
        return false;
      }),
    startPassWhenDone: data.startPassWhenDone,
  });
};

describe("a pass over a thousand projects", () => {
  let clock: FakeClock;
  let stripe: FakeStripeAccount;
  let rows: FakeProjectRows;
  let store: FakePassStore;

  beforeEach(() => {
    clock = new FakeClock();
    ({ stripe, rows } = buildAccount({
      clock,
      projectCount: 1000,
      orphanCount: 150,
    }));
    store = new FakePassStore();
  });

  it("where no status changed reads each page once, the invoices of inactive subscriptions' customers once, and writes no Project row", async () => {
    const summary: SubscriptionStatusPassRunSummary = await runPass({
      stripe,
      rows,
      store,
      clock,
    });

    const subscriptionCount: number = stripe.subscriptions.length;

    expect(subscriptionCount).toBe(2150);
    expect(summary).toEqual({
      outcome: "pass-finished",
      passStartedAt: START,
      startedNewPass: true,
      pagesRead: 22,
      subscriptionsRead: 2150,
      statusesWritten: 0,
      failed: 0,
    });

    // One call a page: ceil(2150 / 100).
    expect(stripe.listCalls).toHaveLength(Math.ceil(subscriptionCount / 100));
    expect(
      stripe.listCalls.every((call: { limit: number }) => {
        return call.limit === SUBSCRIPTION_STATUS_PAGE_SIZE;
      }),
    ).toBe(true);

    /*
     * The invoices of each customer whose subscriptions are inactive, and of
     * no other: at most one listing per inactive subscription, and one per
     * customer when its two subscriptions share a page.
     */
    const inactiveSubscriptions: number = (rows.projects.length / 10) * 2;
    expect(new Set(stripe.invoiceReads)).toEqual(
      inactiveCustomersOf(stripe, rows),
    );
    expect(stripe.invoiceReads.length).toBeLessThanOrEqual(
      inactiveSubscriptions,
    );
    expect(stripe.invoiceReads.length).toBeLessThan(
      inactiveSubscriptions * 0.6,
    );

    // Nothing changed, so nothing is read again, and nothing is written.
    expect(stripe.statusReads).toEqual([]);
    expect(rows.writes).toEqual([]);
    expect(stripe.stripeCalls).toBeLessThanOrEqual(
      Math.ceil(subscriptionCount / 100) + inactiveSubscriptions,
    );

    // One lookup a page, of exactly that page's subscriptions.
    expect(rows.lookups).toHaveLength(22);
    expect(rows.lookups.flat()).toEqual(
      stripe.subscriptions.map((each: FakeSubscription) => {
        return each.id;
      }),
    );

    expect(store.state).toEqual({
      startedAt: START,
      startingAfter: stripe.subscriptions[2149]!.id,
      completedAt: new Date(START.getTime() + 22 * 1000),
      subscriptionsRead: 2150,
      statusesWritten: 0,
    });
    expect(logger.info).toHaveBeenCalledWith(
      expect.stringContaining(
        "2150 subscription(s) read, 0 project status(es)",
      ),
    );
  });

  it("writes the statuses a webhook missed, and only those, each read from Stripe again first", async () => {
    // Changes at Stripe that no webhook brought.
    stripe.setStatus("sub_plan_7", SubscriptionStatus.PastDue);
    stripe.setStatus("sub_metered_501", SubscriptionStatus.Unpaid);
    stripe.owing.add("cus_501");
    stripe.setStatus("sub_plan_40", SubscriptionStatus.Active);
    // Stored canceled and owing - then the invoice was paid, with no event.
    stripe.owing.delete("cus_20");

    const summary: SubscriptionStatusPassRunSummary = await runPass({
      stripe,
      rows,
      store,
      clock,
    });

    expect(summary.statusesWritten).toBe(5);
    expect(
      rows.writes.sort(
        (a: { subscriptionId: string }, b: { subscriptionId: string }) => {
          return a.subscriptionId.localeCompare(b.subscriptionId);
        },
      ),
    ).toEqual([
      { subscriptionId: "sub_metered_20", status: SubscriptionStatus.Active },
      { subscriptionId: "sub_metered_501", status: SubscriptionStatus.Unpaid },
      { subscriptionId: "sub_plan_20", status: SubscriptionStatus.Active },
      { subscriptionId: "sub_plan_40", status: SubscriptionStatus.Active },
      { subscriptionId: "sub_plan_7", status: SubscriptionStatus.PastDue },
    ]);
    expect(stripe.statusReads.sort()).toEqual(
      [
        "sub_metered_20",
        "sub_metered_501",
        "sub_plan_20",
        "sub_plan_40",
        "sub_plan_7",
      ].sort(),
    );

    // A second pass finds nothing left to write.
    clock.advance(OneUptimeDate.convertMinutesToMilliseconds(24 * 60));
    stripe.statusReads = [];
    rows.writes = [];

    await runPass({ stripe, rows, store, clock });

    expect(rows.writes).toEqual([]);
    expect(stripe.statusReads).toEqual([]);
  });

  it("writes nothing old over a newer status a webhook wrote after the page was read", async () => {
    /*
     * The page says past_due; by the time it is reconciled, the card was
     * paid and the webhook stored active.
     */
    stripe.setStatus("sub_plan_1", SubscriptionStatus.PastDue);
    stripe.afterList = (page: SubscriptionStatusPage): void => {
      if (
        page.subscriptions.some((each: { id: string }) => {
          return each.id === "sub_plan_1";
        })
      ) {
        stripe.setStatus("sub_plan_1", SubscriptionStatus.Active);
        rows.projectHolding("sub_plan_1").planStatus =
          SubscriptionStatus.Active;
      }
    };

    await runPass({ stripe, rows, store, clock });

    expect(rows.projectHolding("sub_plan_1").planStatus).toBe(
      SubscriptionStatus.Active,
    );
    expect(rows.writes).toEqual([]);
  });

  it("reads the page's status again before writing, so a status that changed back is not written", async () => {
    stripe.setStatus("sub_plan_1", SubscriptionStatus.PastDue);
    // Paid again between the page and the write; no webhook yet.
    stripe.afterList = (page: SubscriptionStatusPage): void => {
      if (
        page.subscriptions.some((each: { id: string }) => {
          return each.id === "sub_plan_1";
        })
      ) {
        stripe.setStatus("sub_plan_1", SubscriptionStatus.Active);
      }
    };

    await runPass({ stripe, rows, store, clock });

    expect(stripe.statusReads).toEqual(["sub_plan_1"]);
    expect(rows.writes).toEqual([]);
  });

  it("does not write a subscription a plan change replaced between the page and the write", async () => {
    stripe.setStatus("sub_plan_2", SubscriptionStatus.PastDue);

    const project: FakeProject = rows.projectHolding("sub_plan_2");
    const findBySubscriptionIds: FakeProjectRows["findBySubscriptionIds"] =
      rows.findBySubscriptionIds.bind(rows);

    // Found as it was; replaced by a plan change before it is written.
    rows.findBySubscriptionIds = async (
      ids: Array<string>,
    ): Promise<Array<ProjectSubscription>> => {
      const found: Array<ProjectSubscription> =
        await findBySubscriptionIds(ids);

      if (ids.includes("sub_plan_2")) {
        project.planSubscriptionId = "sub_plan_2_replacement";
      }

      return found;
    };

    const summary: SubscriptionStatusPassRunSummary = await runPass({
      stripe,
      rows,
      store,
      clock,
    });

    expect(summary.statusesWritten).toBe(0);
    expect(summary.failed).toBe(0);
    expect(stripe.statusReads).toEqual(["sub_plan_2"]);
    expect(rows.writes).toEqual([]);
    expect(project.planStatus).toBe(SubscriptionStatus.Active);
  });

  it("logs an invoice listing that fails, leaves that customer's subscriptions for the next pass, and carries on", async () => {
    // Project 30 is inactive, so its invoices are read; project 31 changed.
    stripe.failingCustomers.add("cus_30");
    stripe.setStatus("sub_plan_31", SubscriptionStatus.PastDue);

    const summary: SubscriptionStatusPassRunSummary = await runPass({
      stripe,
      rows,
      store,
      clock,
    });

    expect(summary.outcome).toBe("pass-finished");
    // Both subscriptions of project 30 share the failed read.
    expect(summary.failed).toBe(2);
    expect(rows.writes).toEqual([
      { subscriptionId: "sub_plan_31", status: SubscriptionStatus.PastDue },
    ]);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("cus_30"),
    );
  });
});

describe("a pass that outlives its runs", () => {
  let clock: FakeClock;
  let stripe: FakeStripeAccount;
  let rows: FakeProjectRows;
  let store: FakePassStore;

  beforeEach(() => {
    clock = new FakeClock();
    ({ stripe, rows } = buildAccount({
      clock,
      projectCount: 1000,
      orphanCount: 150,
    }));
    store = new FakePassStore();
  });

  it("is carried on by each run from the last page read, reading every page exactly once", async () => {
    stripe.setStatus("sub_plan_3", SubscriptionStatus.PastDue);
    stripe.setStatus("sub_metered_999", SubscriptionStatus.PastDue);

    const summaries: Array<SubscriptionStatusPassRunSummary> = [];

    // Each run may read five pages (five seconds of the fake clock).
    for (let run: number = 0; run < 10; run++) {
      summaries.push(
        await runPass({ stripe, rows, store, clock, runBudgetMs: 5000 }),
      );
      clock.advance(OneUptimeDate.convertMinutesToMilliseconds(60));
    }

    expect(
      summaries.map((summary: SubscriptionStatusPassRunSummary) => {
        return [summary.outcome, summary.pagesRead];
      }),
    ).toEqual([
      ["stopped", 5],
      ["stopped", 5],
      ["stopped", 5],
      ["stopped", 5],
      ["pass-finished", 2],
      ["nothing-due", 0],
      ["nothing-due", 0],
      ["nothing-due", 0],
      ["nothing-due", 0],
      ["nothing-due", 0],
    ]);
    expect(summaries[0]!.startedNewPass).toBe(true);
    expect(
      summaries.slice(1).every((summary: SubscriptionStatusPassRunSummary) => {
        return !summary.startedNewPass;
      }),
    ).toBe(true);

    // Every page once, each starting after the one before it.
    expect(stripe.listCalls).toHaveLength(22);
    expect(stripe.listCalls[0]!.startingAfter).toBeNull();
    for (let page: number = 1; page < 22; page++) {
      expect(stripe.listCalls[page]!.startingAfter).toBe(
        stripe.subscriptions[page * 100 - 1]!.id,
      );
    }
    expect(rows.lookups.flat()).toHaveLength(2150);
    expect(new Set(rows.lookups.flat()).size).toBe(2150);

    expect(
      rows.writes.sort(
        (a: { subscriptionId: string }, b: { subscriptionId: string }) => {
          return a.subscriptionId.localeCompare(b.subscriptionId);
        },
      ),
    ).toEqual([
      { subscriptionId: "sub_metered_999", status: SubscriptionStatus.PastDue },
      { subscriptionId: "sub_plan_3", status: SubscriptionStatus.PastDue },
    ]);
    expect(store.state!.statusesWritten).toBe(2);
    expect(store.state!.subscriptionsRead).toBe(2150);
    expect(store.state!.startedAt).toEqual(START);
  });

  it("starts the next pass on a later day, from the newest subscription, and reads one created since", async () => {
    await runPass({ stripe, rows, store, clock });
    expect(store.state!.completedAt).not.toBeNull();

    // A project created after the pass started; its creator stored its status.
    stripe.subscriptions.unshift({
      id: "sub_plan_new",
      status: SubscriptionStatus.Trialing,
      customerId: "cus_new",
    });
    rows.projects.push({
      projectId: projectId(5000),
      customerId: "cus_new",
      planSubscriptionId: "sub_plan_new",
      planStatus: SubscriptionStatus.Incomplete,
      meteredSubscriptionId: null,
      meteredStatus: null,
    });

    // Later the same day: nothing.
    clock.advance(OneUptimeDate.convertMinutesToMilliseconds(10 * 60));
    const sameDay: SubscriptionStatusPassRunSummary = await runPass({
      stripe,
      rows,
      store,
      clock,
    });
    expect(sameDay.outcome).toBe("nothing-due");
    expect(stripe.listCalls).toHaveLength(22);

    // The next day: a new pass, from the newest.
    clock.advance(OneUptimeDate.convertMinutesToMilliseconds(10 * 60));
    const nextDay: SubscriptionStatusPassRunSummary = await runPass({
      stripe,
      rows,
      store,
      clock,
    });

    expect(nextDay.outcome).toBe("pass-finished");
    expect(nextDay.startedNewPass).toBe(true);
    expect(stripe.listCalls[22]!.startingAfter).toBeNull();
    expect(rows.writes).toEqual([
      { subscriptionId: "sub_plan_new", status: SubscriptionStatus.Trialing },
    ]);
  });

  it("starts a new pass as soon as the last is done on a development server", async () => {
    await runPass({ stripe, rows, store, clock, startPassWhenDone: true });

    const summary: SubscriptionStatusPassRunSummary = await runPass({
      stripe,
      rows,
      store,
      clock,
      startPassWhenDone: true,
    });

    expect(summary.startedNewPass).toBe(true);
    expect(summary.outcome).toBe("pass-finished");
  });

  it("stops before its next page once made to stop, and the next run carries on from it", async () => {
    let pagesAllowed: number = 3;

    const first: SubscriptionStatusPassRunSummary = await runPass({
      stripe,
      rows,
      store,
      clock,
      mustStop: (): boolean => {
        return stripe.listCalls.length >= pagesAllowed;
      },
    });

    expect(first).toEqual(
      expect.objectContaining({ outcome: "stopped", pagesRead: 3 }),
    );
    expect(store.state!.startingAfter).toBe(stripe.subscriptions[299]!.id);

    pagesAllowed = Number.POSITIVE_INFINITY;

    const second: SubscriptionStatusPassRunSummary = await runPass({
      stripe,
      rows,
      store,
      clock,
    });

    expect(second).toEqual(
      expect.objectContaining({ outcome: "pass-finished", pagesRead: 19 }),
    );
    expect(stripe.listCalls[3]!.startingAfter).toBe(
      stripe.subscriptions[299]!.id,
    );
  });

  it("whose run fails part way keeps the pages it finished, and the next run reads only the one that failed again", async () => {
    await runPass({ stripe, rows, store, clock, runBudgetMs: 4000 });
    expect(stripe.listCalls).toHaveLength(4);

    stripe.failNextList = true;

    await expect(runPass({ stripe, rows, store, clock })).rejects.toThrow(
      "Stripe is unreachable",
    );
    expect(store.state!.startingAfter).toBe(stripe.subscriptions[399]!.id);

    const resumed: SubscriptionStatusPassRunSummary = await runPass({
      stripe,
      rows,
      store,
      clock,
    });

    expect(resumed).toEqual(
      expect.objectContaining({ outcome: "pass-finished", pagesRead: 18 }),
    );
    // The failed call and its retry both start after page four.
    expect(stripe.listCalls[4]!.startingAfter).toBe(
      stripe.subscriptions[399]!.id,
    );
    expect(stripe.listCalls[5]!.startingAfter).toBe(
      stripe.subscriptions[399]!.id,
    );
    expect(new Set(rows.lookups.flat()).size).toBe(2150);
    expect(rows.lookups.flat()).toHaveLength(2150);
  });

  it("starts a new pass from the newest subscription when Stripe no longer has the one it was to carry on after", async () => {
    await runPass({ stripe, rows, store, clock, runBudgetMs: 3000 });

    const cursor: string = stripe.subscriptions[299]!.id;
    expect(store.state!.startingAfter).toBe(cursor);

    // Gone from the account - or the Stripe key now names another account.
    stripe.subscriptions.splice(299, 1);
    stripe.setStatus("sub_plan_5", SubscriptionStatus.PastDue);
    clock.advance(OneUptimeDate.convertMinutesToMilliseconds(60));
    const restartedAt: Date = new Date(clock.at + 1000);

    const summary: SubscriptionStatusPassRunSummary = await runPass({
      stripe,
      rows,
      store,
      clock,
    });

    expect(summary).toEqual({
      outcome: "pass-finished",
      passStartedAt: restartedAt,
      startedNewPass: true,
      pagesRead: 22,
      subscriptionsRead: 2149,
      statusesWritten: 1,
      failed: 0,
    });
    expect(
      stripe.listCalls
        .slice(3, 5)
        .map((call: { startingAfter: string | null }) => {
          return call.startingAfter;
        }),
    ).toEqual([cursor, null]);
    expect(store.state).toEqual(
      expect.objectContaining({
        startedAt: restartedAt,
        subscriptionsRead: 2149,
        statusesWritten: 1,
      }),
    );
    expect(store.state!.completedAt).not.toBeNull();
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        `Stripe has no subscription ${cursor} to carry the pass on after. A new pass starts from the newest subscription.`,
      ),
    );
  });

  it("starts over once a run: a run whose new pass's cursor goes missing too fails, keeping the page it read", async () => {
    await runPass({ stripe, rows, store, clock, runBudgetMs: 2000 });

    stripe.forgetsCursors = true;

    await expect(runPass({ stripe, rows, store, clock })).rejects.toThrow(
      SubscriptionStatusCursorMissingError,
    );

    // The old cursor, then the new pass's first page, then its second.
    expect(
      stripe.listCalls
        .slice(2)
        .map((call: { startingAfter: string | null }) => {
          return call.startingAfter;
        }),
    ).toEqual([
      stripe.subscriptions[199]!.id,
      null,
      stripe.subscriptions[99]!.id,
    ]);
    expect(store.state).toEqual(
      expect.objectContaining({
        startingAfter: stripe.subscriptions[99]!.id,
        subscriptionsRead: 100,
        completedAt: null,
      }),
    );
  });

  it("does nothing when where it is cannot be read", async () => {
    store.failRead = true;

    const summary: SubscriptionStatusPassRunSummary = await runPass({
      stripe,
      rows,
      store,
      clock,
    });

    expect(summary.outcome).toBe("pass-unreadable");
    expect(stripe.stripeCalls).toBe(0);
    expect(store.writes).toBe(0);
  });

  it("finishes an account with no subscriptions in one empty page", async () => {
    stripe.subscriptions = [];
    rows.projects = [];

    const summary: SubscriptionStatusPassRunSummary = await runPass({
      stripe,
      rows,
      store,
      clock,
    });

    expect(summary).toEqual(
      expect.objectContaining({
        outcome: "pass-finished",
        pagesRead: 1,
        subscriptionsRead: 0,
      }),
    );
    expect(store.state!.startingAfter).toBeNull();
    expect(store.state!.completedAt).not.toBeNull();
  });
});

describe("its budget and time limit", () => {
  it("starts no page after 25 minutes of a run, within a 30 minute time limit", () => {
    expect(SUBSCRIPTION_STATUS_RUN_BUDGET_MS).toBe(25 * 60 * 1000);
    expect(SUBSCRIPTION_STATUS_JOB_TIMEOUT_MS).toBe(30 * 60 * 1000);
    expect(SUBSCRIPTION_STATUS_PAGE_SIZE).toBe(100);
    expect(SUBSCRIPTION_STATUS_JOB_NAME).toBe(
      "PaymentProvider:CheckSubscriptionStatus",
    );
  });
});

describe("where the pass is kept", () => {
  const getString: jest.Mock = GlobalCache.getString as unknown as jest.Mock;
  const setString: jest.Mock = GlobalCache.setString as unknown as jest.Mock;

  const STATE: SubscriptionStatusPassState = {
    startedAt: START,
    startingAfter: "sub_plan_41",
    completedAt: null,
    subscriptionsRead: 900,
    statusesWritten: 3,
  };

  beforeEach(() => {
    getString.mockReset();
    setString.mockReset();
  });

  it("is written to Valkey for a month, and read back as written", async () => {
    await ValkeySubscriptionStatusPassStore.write(STATE);

    expect(setString).toHaveBeenCalledWith(
      "billing-subscription-status",
      "pass-v1",
      serializeSubscriptionStatusPassState(STATE),
      { expiresInSeconds: 30 * 24 * 60 * 60 },
    );

    getString.mockResolvedValue(setString.mock.calls[0]![2]);

    await expect(ValkeySubscriptionStatusPassStore.read()).resolves.toEqual(
      STATE,
    );
  });

  it("is none when nothing is kept, and a new pass starts when what is kept cannot be read", async () => {
    getString.mockResolvedValue(null);
    await expect(ValkeySubscriptionStatusPassStore.read()).resolves.toBeNull();

    getString.mockResolvedValue("{not json");
    await expect(ValkeySubscriptionStatusPassStore.read()).resolves.toBeNull();
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("could not be read"),
    );
  });

  it("throws when Valkey cannot be read, rather than starting over", async () => {
    getString.mockRejectedValue(new Error("Valkey is unreachable"));

    await expect(ValkeySubscriptionStatusPassStore.read()).rejects.toThrow(
      "Valkey is unreachable",
    );
  });

  it.each([
    ["", null],
    ["[]", null],
    ["null", null],
    [`{"startedAt":"yesterday"}`, null],
    [`{"startingAfter":"sub_1"}`, null],
  ])("reads %s as no pass", (value: string, expected: null) => {
    expect(parseSubscriptionStatusPassState(value)).toBe(expected);
  });

  it("reads counts that are not counts as none, and an empty cursor as the start", () => {
    expect(
      parseSubscriptionStatusPassState(
        JSON.stringify({
          startedAt: START.toISOString(),
          startingAfter: "",
          completedAt: "not a date",
          subscriptionsRead: -4,
          statusesWritten: "7",
        }),
      ),
    ).toEqual({
      startedAt: START,
      startingAfter: null,
      completedAt: null,
      subscriptionsRead: 0,
      statusesWritten: 0,
    });
  });
});

describe("when a new pass is due", () => {
  const done: (startedAt: string) => SubscriptionStatusPassState = (
    startedAt: string,
  ): SubscriptionStatusPassState => {
    return {
      startedAt: new Date(startedAt),
      startingAfter: "sub_1",
      completedAt: new Date(startedAt),
      subscriptionsRead: 10,
      statusesWritten: 0,
    };
  };

  it("never while the last pass is under way", () => {
    expect(
      isNewSubscriptionStatusPassDue({
        previous: { ...done("2026-12-01T08:00:00Z"), completedAt: null },
        now: new Date("2026-12-09T08:00:00Z"),
      }),
    ).toBe(false);
  });

  it("on a later UTC day than the last pass started, once it is done", () => {
    expect(
      isNewSubscriptionStatusPassDue({
        previous: done("2026-12-03T08:00:00Z"),
        now: new Date("2026-12-03T23:59:59Z"),
      }),
    ).toBe(false);
    expect(
      isNewSubscriptionStatusPassDue({
        previous: done("2026-12-03T08:00:00Z"),
        now: new Date("2026-12-04T00:00:00Z"),
      }),
    ).toBe(true);
  });

  it("at once on a development server", () => {
    expect(
      isNewSubscriptionStatusPassDue({
        previous: done("2026-12-03T08:00:00Z"),
        now: new Date("2026-12-03T08:05:00Z"),
        startPassWhenDone: true,
      }),
    ).toBe(true);
  });
});
