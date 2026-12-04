import fs from "fs";
import path from "path";
import SubscriptionStatusSync, {
  ProjectSubscription,
  ProjectSubscriptionKind,
  ProjectSubscriptionStore,
  ProjectSubscriptionStoreType,
  SUBSCRIPTION_STATUS_STRIPE_WEBHOOK_EVENTS,
  SubscriptionStatusSource,
  SubscriptionStatusSyncResult,
  getStatusToStore,
} from "../../../Server/Billing/SubscriptionStatusSync";
import ProjectService from "Common/Server/Services/ProjectService";
import logger from "Common/Server/Utils/Logger";
import ProjectsServedAgain from "Common/Server/Utils/Probe/ProjectsServedAgain";
import SubscriptionStatus from "Common/Types/Billing/SubscriptionStatus";
import ObjectID from "Common/Types/ObjectID";
import type Stripe from "stripe";
import { beforeEach, describe, expect, it } from "@jest/globals";

/*
 * Stripe's webhook keeps each project's two subscription statuses in step as
 * Stripe changes them (#12352). Pinned here: the one rule a status is stored
 * by; that an event is never trusted for the status it carries - the
 * subscription is read again, so one delivered late writes nothing old -
 * yet costs no Stripe read at all when it changes nothing; that a row is
 * written only when its status changes, and only by a compare-and-set on the
 * subscription it names and the status it holds; and the indexed lookups of
 * the Project rows.
 *
 * ProjectService is replaced, and Stripe is a fake source that counts what
 * it is asked.
 */

jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      compareAndSetColumnsByIdWithoutHooks: jest.fn(),
      forgetCurrentPlan: jest.fn(),
    },
  };
});

/*
 * A project whose subscription is active again after an inactive status may
 * be served again: its probe work is resumed (#12697). What that reads and
 * writes is ProjectsServedAgain's own suite.
 */
jest.mock("Common/Server/Utils/Probe/ProjectsServedAgain", () => {
  return {
    __esModule: true,
    default: {
      resume: jest.fn(),
    },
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

const PROJECT_ID: ObjectID = new ObjectID(
  "12352000-0000-4000-8000-000000000001",
);
const CUSTOMER_ID: string = "cus_12352";
const PLAN_SUBSCRIPTION_ID: string = "sub_plan_12352";
const METERED_SUBSCRIPTION_ID: string = "sub_metered_12352";

const ACTIVE_STATUSES: Array<SubscriptionStatus> = [
  SubscriptionStatus.Active,
  SubscriptionStatus.Trialing,
  SubscriptionStatus.PastDue,
];

const INACTIVE_STATUSES: Array<SubscriptionStatus> = [
  SubscriptionStatus.Incomplete,
  SubscriptionStatus.IncompleteExpired,
  SubscriptionStatus.Canceled,
  SubscriptionStatus.Unpaid,
  SubscriptionStatus.Expired,
  SubscriptionStatus.Paused,
];

// Stripe, as the sync reads it: each subscription's status, each customer's debt.
class FakeStripe implements SubscriptionStatusSource {
  public statuses: Map<string, SubscriptionStatus> = new Map();
  public owing: Set<string> = new Set();
  public statusReads: Array<string> = [];
  public invoiceReads: Array<string> = [];
  public failingSubscriptions: Set<string> = new Set();

  public async getSubscriptionStatus(
    subscriptionId: string,
  ): Promise<SubscriptionStatus> {
    this.statusReads.push(subscriptionId);

    if (this.failingSubscriptions.has(subscriptionId)) {
      throw new Error(`Stripe could not read ${subscriptionId}`);
    }

    const status: SubscriptionStatus | undefined =
      this.statuses.get(subscriptionId);

    if (!status) {
      throw new Error(`No such subscription: ${subscriptionId}`);
    }

    return status;
  }

  public async hasUnpaidInvoices(customerId: string): Promise<boolean> {
    this.invoiceReads.push(customerId);
    return this.owing.has(customerId);
  }

  public get calls(): number {
    return this.statusReads.length + this.invoiceReads.length;
  }
}

// The Project rows, as the sync finds and writes them.
class FakeProjects implements ProjectSubscriptionStoreType {
  public subscriptions: Array<ProjectSubscription> = [];
  public writes: Array<{
    subscription: ProjectSubscription;
    status: SubscriptionStatus;
  }> = [];
  // A row another writer changed first: its compare-and-set is lost.
  public changedByAnotherWriter: Set<string> = new Set();

  public async findBySubscriptionIds(
    subscriptionIds: Array<string>,
  ): Promise<Array<ProjectSubscription>> {
    return this.subscriptions.filter((each: ProjectSubscription) => {
      return subscriptionIds.includes(each.subscriptionId);
    });
  }

  public async findByCustomerId(
    customerId: string,
  ): Promise<Array<ProjectSubscription>> {
    return this.subscriptions.filter((each: ProjectSubscription) => {
      return each.customerId === customerId;
    });
  }

  public async writeStatus(data: {
    subscription: ProjectSubscription;
    status: SubscriptionStatus;
  }): Promise<boolean> {
    if (this.changedByAnotherWriter.has(data.subscription.subscriptionId)) {
      return false;
    }

    this.writes.push(data);
    return true;
  }

  public writtenStatusOf(subscriptionId: string): SubscriptionStatus | null {
    const writes: Array<{
      subscription: ProjectSubscription;
      status: SubscriptionStatus;
    }> = this.writes.filter((each: { subscription: ProjectSubscription }) => {
      return each.subscription.subscriptionId === subscriptionId;
    });

    return writes.length > 0 ? writes[writes.length - 1]!.status : null;
  }
}

const planSubscription: (
  storedStatus: SubscriptionStatus | null,
  customerId?: string | null,
) => ProjectSubscription = (
  storedStatus: SubscriptionStatus | null,
  customerId?: string | null,
): ProjectSubscription => {
  return {
    projectId: PROJECT_ID,
    kind: ProjectSubscriptionKind.Plan,
    subscriptionId: PLAN_SUBSCRIPTION_ID,
    storedStatus: storedStatus,
    customerId: customerId === undefined ? CUSTOMER_ID : customerId,
  };
};

const meteredSubscription: (
  storedStatus: SubscriptionStatus | null,
) => ProjectSubscription = (
  storedStatus: SubscriptionStatus | null,
): ProjectSubscription => {
  return {
    projectId: PROJECT_ID,
    kind: ProjectSubscriptionKind.Metered,
    subscriptionId: METERED_SUBSCRIPTION_ID,
    storedStatus: storedStatus,
    customerId: CUSTOMER_ID,
  };
};

const subscriptionEvent: (data: {
  type: string;
  subscriptionId: string;
  status: string;
  id?: string;
}) => Stripe.Event = (data: {
  type: string;
  subscriptionId: string;
  status: string;
  id?: string;
}): Stripe.Event => {
  return {
    id: data.id || "evt_subscription_12352",
    object: "event",
    type: data.type,
    created: 1796289516,
    data: {
      object: {
        id: data.subscriptionId,
        object: "subscription",
        customer: CUSTOMER_ID,
        status: data.status,
      },
    },
  } as unknown as Stripe.Event;
};

const invoiceEvent: (data: {
  type: string;
  customer?: unknown;
}) => Stripe.Event = (data: {
  type: string;
  customer?: unknown;
}): Stripe.Event => {
  return {
    id: "evt_invoice_12352",
    object: "event",
    type: data.type,
    created: 1796289516,
    data: {
      object: {
        id: "in_12352",
        object: "invoice",
        customer: data.customer === undefined ? CUSTOMER_ID : data.customer,
        subscription: PLAN_SUBSCRIPTION_ID,
      },
    },
  } as unknown as Stripe.Event;
};

describe("the status a subscription is stored with", () => {
  it.each(ACTIVE_STATUSES)(
    "%s is kept as it is, and the customer's invoices are never read",
    async (status: SubscriptionStatus) => {
      const hasUnpaidInvoices: jest.Mock = jest.fn();

      await expect(
        getStatusToStore({
          status: status,
          hasUnpaidInvoices: hasUnpaidInvoices as never,
        }),
      ).resolves.toBe(status);
      expect(hasUnpaidInvoices).not.toHaveBeenCalled();
    },
  );

  it.each(INACTIVE_STATUSES)(
    "%s is kept while the customer has an invoice to pay",
    async (status: SubscriptionStatus) => {
      await expect(
        getStatusToStore({
          status: status,
          hasUnpaidInvoices: async (): Promise<boolean> => {
            return true;
          },
        }),
      ).resolves.toBe(status);
    },
  );

  it.each(INACTIVE_STATUSES)(
    "%s is stored as active when the customer owes nothing - no unpaid banner for a project that owes nothing",
    async (status: SubscriptionStatus) => {
      await expect(
        getStatusToStore({
          status: status,
          hasUnpaidInvoices: async (): Promise<boolean> => {
            return false;
          },
        }),
      ).resolves.toBe(SubscriptionStatus.Active);
    },
  );
});

describe("the Stripe events it reads", () => {
  it("are the subscription's own and the invoice payments", () => {
    expect([...SUBSCRIPTION_STATUS_STRIPE_WEBHOOK_EVENTS]).toEqual([
      "customer.subscription.created",
      "customer.subscription.updated",
      "customer.subscription.deleted",
      "invoice.paid",
      "invoice.payment_failed",
    ]);

    for (const eventType of SUBSCRIPTION_STATUS_STRIPE_WEBHOOK_EVENTS) {
      expect(SubscriptionStatusSync.isStatusEvent(eventType)).toBe(true);
    }

    for (const eventType of [
      "invoice.finalized",
      "checkout.session.completed",
      "customer.updated",
      "",
      undefined,
      null,
    ]) {
      expect(SubscriptionStatusSync.isStatusEvent(eventType)).toBe(false);
    }
  });

  it("are each named in the Stripe dashboard setup the docs ask for", () => {
    /*
     * Stripe sends an endpoint only the event types ticked on it, and only a
     * maintainer can tick them. One read here and missing from the docs is
     * one nobody will enable, and its changes wait for the daily pass.
     */
    const docs: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../Docs/analytics/marketing-event-webhooks.md",
      ),
      "utf8",
    );

    for (const eventType of SUBSCRIPTION_STATUS_STRIPE_WEBHOOK_EVENTS) {
      expect(docs).toContain(`\`${eventType}\``);
    }
  });
});

describe("a subscription event", () => {
  let stripe: FakeStripe;
  let projects: FakeProjects;
  let sync: SubscriptionStatusSync;

  beforeEach(() => {
    stripe = new FakeStripe();
    projects = new FakeProjects();
    sync = new SubscriptionStatusSync(stripe, projects);
  });

  it("to past_due reads the subscription again and writes past_due, with no invoice read", async () => {
    projects.subscriptions = [planSubscription(SubscriptionStatus.Active)];
    stripe.statuses.set(PLAN_SUBSCRIPTION_ID, SubscriptionStatus.PastDue);

    const result: SubscriptionStatusSyncResult =
      await sync.syncFromWebhookEvent(
        subscriptionEvent({
          type: "customer.subscription.updated",
          subscriptionId: PLAN_SUBSCRIPTION_ID,
          status: "past_due",
        }),
      );

    expect(result).toEqual({
      subscriptionsFound: 1,
      statusesWritten: 1,
      failed: 0,
    });
    expect(stripe.statusReads).toEqual([PLAN_SUBSCRIPTION_ID]);
    expect(stripe.invoiceReads).toEqual([]);
    expect(projects.writes).toEqual([
      {
        subscription: planSubscription(SubscriptionStatus.Active),
        status: SubscriptionStatus.PastDue,
      },
    ]);
  });

  it("that leaves the status as stored - a new period, a seat count - reads nothing from Stripe and writes nothing", async () => {
    projects.subscriptions = [planSubscription(SubscriptionStatus.Active)];

    const result: SubscriptionStatusSyncResult =
      await sync.syncFromWebhookEvent(
        subscriptionEvent({
          type: "customer.subscription.updated",
          subscriptionId: PLAN_SUBSCRIPTION_ID,
          status: "active",
        }),
      );

    expect(result).toEqual({
      subscriptionsFound: 1,
      statusesWritten: 0,
      failed: 0,
    });
    expect(stripe.calls).toBe(0);
    expect(projects.writes).toEqual([]);
  });

  it("delivered late writes nothing old: Stripe's status now is the one kept", async () => {
    // The card failed, then was paid: the past_due event arrives last.
    projects.subscriptions = [planSubscription(SubscriptionStatus.Active)];
    stripe.statuses.set(PLAN_SUBSCRIPTION_ID, SubscriptionStatus.Active);

    await sync.syncFromWebhookEvent(
      subscriptionEvent({
        type: "customer.subscription.updated",
        subscriptionId: PLAN_SUBSCRIPTION_ID,
        status: "past_due",
      }),
    );

    expect(stripe.statusReads).toEqual([PLAN_SUBSCRIPTION_ID]);
    expect(projects.writes).toEqual([]);
  });

  it("delivered twice writes once", async () => {
    stripe.statuses.set(PLAN_SUBSCRIPTION_ID, SubscriptionStatus.PastDue);
    projects.subscriptions = [planSubscription(SubscriptionStatus.Active)];

    const event: Stripe.Event = subscriptionEvent({
      type: "customer.subscription.updated",
      subscriptionId: PLAN_SUBSCRIPTION_ID,
      status: "past_due",
    });

    await sync.syncFromWebhookEvent(event);

    // The row now holds what the first delivery wrote.
    projects.subscriptions = [planSubscription(SubscriptionStatus.PastDue)];

    await sync.syncFromWebhookEvent(event);

    expect(projects.writes).toHaveLength(1);
    expect(stripe.statusReads).toEqual([PLAN_SUBSCRIPTION_ID]);
  });

  it("deleted, with an invoice left to pay, stores canceled: the project is no longer served", async () => {
    projects.subscriptions = [planSubscription(SubscriptionStatus.PastDue)];
    stripe.statuses.set(PLAN_SUBSCRIPTION_ID, SubscriptionStatus.Canceled);
    stripe.owing.add(CUSTOMER_ID);

    await sync.syncFromWebhookEvent(
      subscriptionEvent({
        type: "customer.subscription.deleted",
        subscriptionId: PLAN_SUBSCRIPTION_ID,
        status: "canceled",
      }),
    );

    expect(projects.writtenStatusOf(PLAN_SUBSCRIPTION_ID)).toBe(
      SubscriptionStatus.Canceled,
    );
    expect(stripe.invoiceReads).toEqual([CUSTOMER_ID]);
  });

  it("deleted, owing nothing, keeps the project active and writes nothing", async () => {
    projects.subscriptions = [planSubscription(SubscriptionStatus.Active)];
    stripe.statuses.set(PLAN_SUBSCRIPTION_ID, SubscriptionStatus.Canceled);

    const result: SubscriptionStatusSyncResult =
      await sync.syncFromWebhookEvent(
        subscriptionEvent({
          type: "customer.subscription.deleted",
          subscriptionId: PLAN_SUBSCRIPTION_ID,
          status: "canceled",
        }),
      );

    expect(result.statusesWritten).toBe(0);
    expect(stripe.invoiceReads).toEqual([CUSTOMER_ID]);
    expect(projects.writes).toEqual([]);
  });

  it("of a project with no customer stores an inactive status as active, reading no invoices", async () => {
    projects.subscriptions = [
      planSubscription(SubscriptionStatus.PastDue, null),
    ];
    stripe.statuses.set(PLAN_SUBSCRIPTION_ID, SubscriptionStatus.Unpaid);

    await sync.syncFromWebhookEvent(
      subscriptionEvent({
        type: "customer.subscription.updated",
        subscriptionId: PLAN_SUBSCRIPTION_ID,
        status: "unpaid",
      }),
    );

    expect(stripe.invoiceReads).toEqual([]);
    expect(projects.writtenStatusOf(PLAN_SUBSCRIPTION_ID)).toBe(
      SubscriptionStatus.Active,
    );
  });

  it("of the metered subscription writes the metered status", async () => {
    projects.subscriptions = [
      planSubscription(SubscriptionStatus.Active),
      meteredSubscription(SubscriptionStatus.Active),
    ];
    stripe.statuses.set(METERED_SUBSCRIPTION_ID, SubscriptionStatus.PastDue);

    await sync.syncFromWebhookEvent(
      subscriptionEvent({
        type: "customer.subscription.updated",
        subscriptionId: METERED_SUBSCRIPTION_ID,
        status: "past_due",
      }),
    );

    expect(projects.writes).toEqual([
      {
        subscription: meteredSubscription(SubscriptionStatus.Active),
        status: SubscriptionStatus.PastDue,
      },
    ]);
  });

  it("created reads the new subscription when its status is not the one stored", async () => {
    projects.subscriptions = [planSubscription(null)];
    stripe.statuses.set(PLAN_SUBSCRIPTION_ID, SubscriptionStatus.Trialing);

    await sync.syncFromWebhookEvent(
      subscriptionEvent({
        type: "customer.subscription.created",
        subscriptionId: PLAN_SUBSCRIPTION_ID,
        status: "trialing",
      }),
    );

    expect(projects.writtenStatusOf(PLAN_SUBSCRIPTION_ID)).toBe(
      SubscriptionStatus.Trialing,
    );
  });

  it("of a subscription no project holds - replaced by a plan change, or a deleted project's - reads nothing from Stripe", async () => {
    projects.subscriptions = [planSubscription(SubscriptionStatus.Active)];

    const result: SubscriptionStatusSyncResult =
      await sync.syncFromWebhookEvent(
        subscriptionEvent({
          type: "customer.subscription.deleted",
          subscriptionId: "sub_replaced_by_a_plan_change",
          status: "canceled",
        }),
      );

    expect(result).toEqual({
      subscriptionsFound: 0,
      statusesWritten: 0,
      failed: 0,
    });
    expect(stripe.calls).toBe(0);
  });

  it("with no subscription in it does nothing", async () => {
    const result: SubscriptionStatusSyncResult =
      await sync.syncFromWebhookEvent({
        id: "evt_empty",
        type: "customer.subscription.updated",
        data: { object: {} },
      } as unknown as Stripe.Event);

    expect(result.subscriptionsFound).toBe(0);
    expect(stripe.calls).toBe(0);
  });

  it("whose write another writer beat is not counted as written", async () => {
    projects.subscriptions = [planSubscription(SubscriptionStatus.Active)];
    projects.changedByAnotherWriter.add(PLAN_SUBSCRIPTION_ID);
    stripe.statuses.set(PLAN_SUBSCRIPTION_ID, SubscriptionStatus.PastDue);

    const result: SubscriptionStatusSyncResult =
      await sync.syncFromWebhookEvent(
        subscriptionEvent({
          type: "customer.subscription.updated",
          subscriptionId: PLAN_SUBSCRIPTION_ID,
          status: "past_due",
        }),
      );

    expect(result).toEqual({
      subscriptionsFound: 1,
      statusesWritten: 0,
      failed: 0,
    });
  });

  it("whose subscription cannot be read is logged and counted, and nothing is written", async () => {
    projects.subscriptions = [planSubscription(SubscriptionStatus.Active)];
    stripe.failingSubscriptions.add(PLAN_SUBSCRIPTION_ID);

    const result: SubscriptionStatusSyncResult =
      await sync.syncFromWebhookEvent(
        subscriptionEvent({
          type: "customer.subscription.updated",
          subscriptionId: PLAN_SUBSCRIPTION_ID,
          status: "past_due",
        }),
      );

    expect(result).toEqual({
      subscriptionsFound: 1,
      statusesWritten: 0,
      failed: 1,
    });
    expect(projects.writes).toEqual([]);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(PLAN_SUBSCRIPTION_ID),
    );
  });
});

describe("an invoice event", () => {
  let stripe: FakeStripe;
  let projects: FakeProjects;
  let sync: SubscriptionStatusSync;

  beforeEach(() => {
    stripe = new FakeStripe();
    projects = new FakeProjects();
    sync = new SubscriptionStatusSync(stripe, projects);
  });

  it.each([
    [SubscriptionStatus.Active, SubscriptionStatus.Active],
    [SubscriptionStatus.Trialing, SubscriptionStatus.Active],
  ])(
    "invoice.paid of a project stored %s / %s - a monthly invoice, a Free plan's $0 one - reads nothing from Stripe",
    async (plan: SubscriptionStatus, metered: SubscriptionStatus) => {
      projects.subscriptions = [
        planSubscription(plan),
        meteredSubscription(metered),
      ];

      const result: SubscriptionStatusSyncResult =
        await sync.syncFromWebhookEvent(invoiceEvent({ type: "invoice.paid" }));

      expect(result).toEqual({
        subscriptionsFound: 2,
        statusesWritten: 0,
        failed: 0,
      });
      expect(stripe.calls).toBe(0);
    },
  );

  it("invoice.paid of a project stored unpaid reads both subscriptions again, its invoices once, and writes what Stripe says now", async () => {
    projects.subscriptions = [
      planSubscription(SubscriptionStatus.Unpaid),
      meteredSubscription(SubscriptionStatus.Unpaid),
    ];
    stripe.statuses.set(PLAN_SUBSCRIPTION_ID, SubscriptionStatus.Active);
    stripe.statuses.set(METERED_SUBSCRIPTION_ID, SubscriptionStatus.Unpaid);

    const result: SubscriptionStatusSyncResult =
      await sync.syncFromWebhookEvent(invoiceEvent({ type: "invoice.paid" }));

    expect(result).toEqual({
      subscriptionsFound: 2,
      statusesWritten: 2,
      failed: 0,
    });
    expect(stripe.statusReads.sort()).toEqual(
      [METERED_SUBSCRIPTION_ID, PLAN_SUBSCRIPTION_ID].sort(),
    );
    // The metered one is still unpaid at Stripe, but nothing is owed now.
    expect(stripe.invoiceReads).toEqual([CUSTOMER_ID]);
    expect(projects.writtenStatusOf(PLAN_SUBSCRIPTION_ID)).toBe(
      SubscriptionStatus.Active,
    );
    expect(projects.writtenStatusOf(METERED_SUBSCRIPTION_ID)).toBe(
      SubscriptionStatus.Active,
    );
  });

  it("invoice.paid of the last invoice of a cancelled subscription serves the project again", async () => {
    projects.subscriptions = [planSubscription(SubscriptionStatus.Canceled)];
    stripe.statuses.set(PLAN_SUBSCRIPTION_ID, SubscriptionStatus.Canceled);

    await sync.syncFromWebhookEvent(invoiceEvent({ type: "invoice.paid" }));

    expect(projects.writtenStatusOf(PLAN_SUBSCRIPTION_ID)).toBe(
      SubscriptionStatus.Active,
    );
  });

  it("invoice.paid of a project stored past due reads it again", async () => {
    projects.subscriptions = [planSubscription(SubscriptionStatus.PastDue)];
    stripe.statuses.set(PLAN_SUBSCRIPTION_ID, SubscriptionStatus.Active);

    await sync.syncFromWebhookEvent(invoiceEvent({ type: "invoice.paid" }));

    expect(projects.writtenStatusOf(PLAN_SUBSCRIPTION_ID)).toBe(
      SubscriptionStatus.Active,
    );
  });

  it("invoice.paid of a project whose status was never stored reads it", async () => {
    projects.subscriptions = [planSubscription(null)];
    stripe.statuses.set(PLAN_SUBSCRIPTION_ID, SubscriptionStatus.Active);

    await sync.syncFromWebhookEvent(invoiceEvent({ type: "invoice.paid" }));

    expect(projects.writtenStatusOf(PLAN_SUBSCRIPTION_ID)).toBe(
      SubscriptionStatus.Active,
    );
  });

  it("invoice.payment_failed reads the project's subscriptions even when they are stored active: a cancelled one owing money again stops being served", async () => {
    projects.subscriptions = [planSubscription(SubscriptionStatus.Active)];
    stripe.statuses.set(PLAN_SUBSCRIPTION_ID, SubscriptionStatus.Canceled);
    stripe.owing.add(CUSTOMER_ID);

    await sync.syncFromWebhookEvent(
      invoiceEvent({ type: "invoice.payment_failed" }),
    );

    expect(stripe.statusReads).toEqual([PLAN_SUBSCRIPTION_ID]);
    expect(projects.writtenStatusOf(PLAN_SUBSCRIPTION_ID)).toBe(
      SubscriptionStatus.Canceled,
    );
  });

  it("reads the customer of an expanded invoice", async () => {
    projects.subscriptions = [planSubscription(SubscriptionStatus.Unpaid)];
    stripe.statuses.set(PLAN_SUBSCRIPTION_ID, SubscriptionStatus.Active);

    await sync.syncFromWebhookEvent(
      invoiceEvent({
        type: "invoice.paid",
        customer: { id: CUSTOMER_ID, object: "customer" },
      }),
    );

    expect(projects.writtenStatusOf(PLAN_SUBSCRIPTION_ID)).toBe(
      SubscriptionStatus.Active,
    );
  });

  it("with no customer, or of a customer no project holds, does nothing", async () => {
    projects.subscriptions = [planSubscription(SubscriptionStatus.Unpaid)];

    await sync.syncFromWebhookEvent(
      invoiceEvent({ type: "invoice.paid", customer: null }),
    );
    await sync.syncFromWebhookEvent(
      invoiceEvent({ type: "invoice.paid", customer: "cus_someone_else" }),
    );

    expect(stripe.calls).toBe(0);
    expect(projects.writes).toEqual([]);
  });

  it("brings the other subscription up to date when one cannot be read", async () => {
    projects.subscriptions = [
      planSubscription(SubscriptionStatus.Unpaid),
      meteredSubscription(SubscriptionStatus.Unpaid),
    ];
    stripe.failingSubscriptions.add(PLAN_SUBSCRIPTION_ID);
    stripe.statuses.set(METERED_SUBSCRIPTION_ID, SubscriptionStatus.Active);

    const result: SubscriptionStatusSyncResult =
      await sync.syncFromWebhookEvent(invoiceEvent({ type: "invoice.paid" }));

    expect(result).toEqual({
      subscriptionsFound: 2,
      statusesWritten: 1,
      failed: 1,
    });
    expect(projects.writtenStatusOf(METERED_SUBSCRIPTION_ID)).toBe(
      SubscriptionStatus.Active,
    );
  });

  it("of any other type does nothing", async () => {
    projects.subscriptions = [planSubscription(SubscriptionStatus.Unpaid)];

    await expect(
      sync.syncFromWebhookEvent(invoiceEvent({ type: "invoice.finalized" })),
    ).resolves.toEqual({
      subscriptionsFound: 0,
      statusesWritten: 0,
      failed: 0,
    });
    expect(stripe.calls).toBe(0);
  });
});

describe("the Project rows", () => {
  const findBy: jest.Mock = ProjectService.findBy as unknown as jest.Mock;
  const compareAndSet: jest.Mock =
    ProjectService.compareAndSetColumnsByIdWithoutHooks as unknown as jest.Mock;
  const forgetCurrentPlan: jest.Mock =
    ProjectService.forgetCurrentPlan as unknown as jest.Mock;
  const resume: jest.Mock = ProjectsServedAgain.resume as unknown as jest.Mock;

  beforeEach(() => {
    findBy.mockReset();
    compareAndSet.mockReset();
    forgetCurrentPlan.mockReset();
    resume.mockReset();
  });

  // The values an IN (...) of a QueryHelper.any operator binds.
  const inValuesOf: (operator: unknown) => Array<string> = (
    operator: unknown,
  ): Array<string> => {
    const parameters: Record<string, unknown> =
      (operator as { objectLiteralParameters: Record<string, unknown> })
        .objectLiteralParameters || {};
    return Object.values(parameters)[0] as Array<string>;
  };

  it("are found by the subscription ids of a page with one statement a column, each an IN on its own index", async () => {
    findBy
      .mockResolvedValueOnce([
        {
          id: PROJECT_ID,
          paymentProviderCustomerId: CUSTOMER_ID,
          paymentProviderSubscriptionId: PLAN_SUBSCRIPTION_ID,
          paymentProviderSubscriptionStatus: SubscriptionStatus.Active,
          paymentProviderMeteredSubscriptionId: METERED_SUBSCRIPTION_ID,
          paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.PastDue,
        },
      ])
      .mockResolvedValueOnce([
        {
          id: PROJECT_ID,
          paymentProviderCustomerId: CUSTOMER_ID,
          paymentProviderSubscriptionId: PLAN_SUBSCRIPTION_ID,
          paymentProviderSubscriptionStatus: SubscriptionStatus.Active,
          paymentProviderMeteredSubscriptionId: METERED_SUBSCRIPTION_ID,
          paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.PastDue,
        },
      ]);

    const found: Array<ProjectSubscription> =
      await ProjectSubscriptionStore.findBySubscriptionIds([
        PLAN_SUBSCRIPTION_ID,
        METERED_SUBSCRIPTION_ID,
        PLAN_SUBSCRIPTION_ID,
      ]);

    expect(found).toEqual([
      planSubscription(SubscriptionStatus.Active),
      meteredSubscription(SubscriptionStatus.PastDue),
    ]);

    expect(findBy).toHaveBeenCalledTimes(2);

    const [planQuery, meteredQuery] = findBy.mock.calls.map(
      (call: Array<unknown>) => {
        return call[0] as {
          query: Record<string, unknown>;
          select: Record<string, boolean>;
          limit: number;
          props: Record<string, boolean>;
        };
      },
    );

    expect(Object.keys(planQuery!.query)).toEqual([
      "paymentProviderSubscriptionId",
    ]);
    expect(Object.keys(meteredQuery!.query)).toEqual([
      "paymentProviderMeteredSubscriptionId",
    ]);
    expect(
      inValuesOf(planQuery!.query["paymentProviderSubscriptionId"]),
    ).toEqual([PLAN_SUBSCRIPTION_ID, METERED_SUBSCRIPTION_ID]);
    expect(
      inValuesOf(meteredQuery!.query["paymentProviderMeteredSubscriptionId"]),
    ).toEqual([PLAN_SUBSCRIPTION_ID, METERED_SUBSCRIPTION_ID]);

    for (const call of [planQuery!, meteredQuery!]) {
      expect(call.select).toEqual({
        _id: true,
        paymentProviderCustomerId: true,
        paymentProviderSubscriptionId: true,
        paymentProviderSubscriptionStatus: true,
        paymentProviderMeteredSubscriptionId: true,
        paymentProviderMeteredSubscriptionStatus: true,
      });
      expect(call.limit).toBe(4);
      expect(call.props).toEqual({ isRoot: true, ignoreHooks: true });
    }
  });

  it("are not read for an empty page", async () => {
    await expect(
      ProjectSubscriptionStore.findBySubscriptionIds([]),
    ).resolves.toEqual([]);
    expect(findBy).not.toHaveBeenCalled();
  });

  it("are found by customer, both subscriptions of the project, and a marketplace project's none", async () => {
    findBy.mockResolvedValueOnce([
      {
        id: PROJECT_ID,
        paymentProviderCustomerId: CUSTOMER_ID,
        paymentProviderSubscriptionId: PLAN_SUBSCRIPTION_ID,
        paymentProviderSubscriptionStatus: null,
        paymentProviderMeteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.Unpaid,
      },
      {
        // Billed by a cloud marketplace: no Stripe subscription left.
        id: new ObjectID("12352000-0000-4000-8000-000000000002"),
        paymentProviderCustomerId: CUSTOMER_ID,
        paymentProviderSubscriptionId: null,
        paymentProviderSubscriptionStatus: SubscriptionStatus.Active,
        paymentProviderMeteredSubscriptionId: null,
        paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.Active,
      },
    ]);

    await expect(
      ProjectSubscriptionStore.findByCustomerId(CUSTOMER_ID),
    ).resolves.toEqual([
      planSubscription(null),
      meteredSubscription(SubscriptionStatus.Unpaid),
    ]);

    expect(findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: { paymentProviderCustomerId: CUSTOMER_ID },
        props: { isRoot: true, ignoreHooks: true },
      }),
    );
  });

  it("are not read for no customer", async () => {
    await expect(
      ProjectSubscriptionStore.findByCustomerId(""),
    ).resolves.toEqual([]);
    expect(findBy).not.toHaveBeenCalled();
  });

  it("are written in one compare-and-set on the subscription the row names and the status it held, and this server's cached plan is dropped", async () => {
    compareAndSet.mockResolvedValue(true);

    await expect(
      ProjectSubscriptionStore.writeStatus({
        subscription: planSubscription(SubscriptionStatus.Active),
        status: SubscriptionStatus.PastDue,
      }),
    ).resolves.toBe(true);

    expect(compareAndSet).toHaveBeenCalledWith({
      id: PROJECT_ID,
      data: {
        paymentProviderSubscriptionStatus: SubscriptionStatus.PastDue,
      },
      expectedData: {
        paymentProviderSubscriptionId: PLAN_SUBSCRIPTION_ID,
        paymentProviderSubscriptionStatus: SubscriptionStatus.Active,
      },
    });
    expect(forgetCurrentPlan).toHaveBeenCalledWith(PROJECT_ID);
  });

  it("are written on the metered columns for the metered subscription, a status never stored expected as none", async () => {
    compareAndSet.mockResolvedValue(true);

    await ProjectSubscriptionStore.writeStatus({
      subscription: meteredSubscription(null),
      status: SubscriptionStatus.Active,
    });

    expect(compareAndSet).toHaveBeenCalledWith({
      id: PROJECT_ID,
      data: {
        paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.Active,
      },
      expectedData: {
        paymentProviderMeteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        paymentProviderMeteredSubscriptionStatus: null,
      },
    });
  });

  it("are left as another writer left them: a lost compare-and-set writes nothing and keeps the cached plan", async () => {
    compareAndSet.mockResolvedValue(false);

    await expect(
      ProjectSubscriptionStore.writeStatus({
        subscription: planSubscription(SubscriptionStatus.Active),
        status: SubscriptionStatus.PastDue,
      }),
    ).resolves.toBe(false);

    expect(forgetCurrentPlan).not.toHaveBeenCalled();
    expect(resume).not.toHaveBeenCalled();
  });

  /*
   * An inactive status the row held is why the project was not served, so
   * once an active one is written it is resumed if it is served now: unless
   * blocked, or its other subscription still lapsed, which resume reads.
   */
  it.each([
    [SubscriptionStatus.Unpaid, SubscriptionStatus.Active],
    [SubscriptionStatus.Canceled, SubscriptionStatus.Trialing],
    [SubscriptionStatus.Incomplete, SubscriptionStatus.PastDue],
  ])(
    "written active again (%s -> %s), the project is resumed as one not served before",
    async (stored: SubscriptionStatus, status: SubscriptionStatus) => {
      compareAndSet.mockResolvedValue(true);

      await ProjectSubscriptionStore.writeStatus({
        subscription: planSubscription(stored),
        status: status,
      });

      expect(resume).toHaveBeenCalledWith({
        projectIds: [PROJECT_ID],
        servedBefore: new Set(),
      });
    },
  );

  it.each([
    [
      "between two active statuses",
      SubscriptionStatus.Active,
      SubscriptionStatus.PastDue,
    ],
    [
      "to an inactive one",
      SubscriptionStatus.Active,
      SubscriptionStatus.Unpaid,
    ],
    ["from none, which was served", null, SubscriptionStatus.Active],
    [
      "between two inactive ones",
      SubscriptionStatus.Unpaid,
      SubscriptionStatus.Canceled,
    ],
  ])(
    "a move %s resumes nothing",
    async (
      _label: string,
      stored: SubscriptionStatus | null,
      status: SubscriptionStatus,
    ) => {
      compareAndSet.mockResolvedValue(true);

      await ProjectSubscriptionStore.writeStatus({
        subscription: planSubscription(stored),
        status: status,
      });

      expect(resume).not.toHaveBeenCalled();
    },
  );

  it("a lost compare-and-set resumes nothing, even from an inactive status", async () => {
    compareAndSet.mockResolvedValue(false);

    await ProjectSubscriptionStore.writeStatus({
      subscription: planSubscription(SubscriptionStatus.Unpaid),
      status: SubscriptionStatus.Active,
    });

    expect(resume).not.toHaveBeenCalled();
  });
});
