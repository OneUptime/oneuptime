import Project from "Common/Models/DatabaseModels/Project";
import SubscriptionStatus, {
  SubscriptionStatusUtil,
} from "Common/Types/Billing/SubscriptionStatus";
import ObjectID from "Common/Types/ObjectID";
import ProjectService from "Common/Server/Services/ProjectService";
import Query from "Common/Server/Types/Database/Query";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import Select from "Common/Server/Types/Database/Select";
import logger from "Common/Server/Utils/Logger";
import ProjectsServedAgain from "Common/Server/Utils/Probe/ProjectsServedAgain";
import type Stripe from "stripe";

/*
 * KEEPING EVERY PROJECT'S SUBSCRIPTION STATUSES IN STEP WITH STRIPE (#12352).
 *
 * A project's two subscription statuses (Project
 * .paymentProviderSubscriptionStatus, for the plan's flat fee, and
 * .paymentProviderMeteredSubscriptionStatus, for its usage) decide whether
 * it is served: whether its monitors are probed, its paid features open, its
 * telemetry billed (SubscriptionStatusUtil). Stripe changes them on its own -
 * a card that fails, a trial that ends, an invoice paid from Stripe's own
 * page - and they used to be read back only by a daily job that retrieved
 * each project's two subscriptions one at a time and wrote both whether they
 * had changed or not. Its five-minute limit stopped it after the first few
 * thousand projects, and it started from the same ones every day: the rest
 * kept whatever status they had when someone last opened their invoices or
 * changed plan.
 *
 * Now they are kept in step two ways:
 *
 *   - Stripe's webhook brings each change as it happens
 *     (SUBSCRIPTION_STATUS_STRIPE_WEBHOOK_EVENTS, syncFromWebhookEvent).
 *     The subscription is read from Stripe again before its status is
 *     written, so an event that arrives late, or twice, never writes an
 *     older status over a newer one.
 *   - A daily pass reads every subscription of the account, a hundred to a
 *     page, and writes the projects whose status differs
 *     (SubscriptionStatusReconciliation): whatever a webhook missed.
 *
 * Both store a status by one rule (getStatusToStore): an inactive status is
 * kept only while the customer still has an invoice to pay. Otherwise the
 * project is stored as active, as the daily job always did, so a project
 * that owes nothing never sees an "invoices are unpaid" banner.
 *
 * A row is written only when its status changes, and only while it still
 * names the subscription the status was read for and still holds the status
 * it was read with (one compare-and-set statement): a plan change that has
 * since replaced the subscription, and a newer write from another webhook,
 * are never overwritten by an older read.
 */

/*
 * The Stripe events that change a subscription's status, or whether its
 * customer has an invoice left to pay. Stripe sends an endpoint only the
 * events ticked on it in the Stripe dashboard (Developers > Webhooks), and
 * nothing in this repository can change that: the docs list them
 * (Docs/analytics/marketing-event-webhooks.md, "Stripe webhook events"), and
 * a test fails if one is missing there. An event that is not ticked is left
 * for the daily reconciliation.
 */
export const SUBSCRIPTION_STATUS_STRIPE_WEBHOOK_EVENTS: ReadonlyArray<string> =
  [
    "customer.subscription.created",
    "customer.subscription.updated",
    "customer.subscription.deleted",
    "invoice.paid",
    "invoice.payment_failed",
  ];

// Which of a project's two subscriptions.
export enum ProjectSubscriptionKind {
  // The plan's flat fee: paymentProviderSubscriptionId.
  Plan = "plan",
  // Metered usage: paymentProviderMeteredSubscriptionId.
  Metered = "metered",
}

interface ProjectSubscriptionColumns {
  idColumn:
    | "paymentProviderSubscriptionId"
    | "paymentProviderMeteredSubscriptionId";
  statusColumn:
    | "paymentProviderSubscriptionStatus"
    | "paymentProviderMeteredSubscriptionStatus";
}

export const PROJECT_SUBSCRIPTION_COLUMNS: Readonly<
  Record<ProjectSubscriptionKind, ProjectSubscriptionColumns>
> = {
  [ProjectSubscriptionKind.Plan]: {
    idColumn: "paymentProviderSubscriptionId",
    statusColumn: "paymentProviderSubscriptionStatus",
  },
  [ProjectSubscriptionKind.Metered]: {
    idColumn: "paymentProviderMeteredSubscriptionId",
    statusColumn: "paymentProviderMeteredSubscriptionStatus",
  },
};

// A subscription a project's row names, as the row has it.
export interface ProjectSubscription {
  projectId: ObjectID;
  kind: ProjectSubscriptionKind;
  subscriptionId: string;
  // What the row holds now. Null when it holds none.
  storedStatus: SubscriptionStatus | null;
  customerId: string | null;
}

// What the sync reads from Stripe (StripeBillingProvider).
export interface SubscriptionStatusSource {
  getSubscriptionStatus: (
    subscriptionId: string,
  ) => Promise<SubscriptionStatus>;
  // Whether the customer has an open or uncollectible invoice.
  hasUnpaidInvoices: (customerId: string) => Promise<boolean>;
}

/*
 * Where the statuses are kept: the Project rows. Replaced in tests; the
 * default is ProjectSubscriptionStore below.
 */
export interface ProjectSubscriptionStoreType {
  findBySubscriptionIds: (
    subscriptionIds: Array<string>,
  ) => Promise<Array<ProjectSubscription>>;
  findByCustomerId: (customerId: string) => Promise<Array<ProjectSubscription>>;
  /*
   * Writes `status` only while the row still names the subscription and
   * still holds `subscription.storedStatus`. True when it was written.
   */
  writeStatus: (data: {
    subscription: ProjectSubscription;
    status: SubscriptionStatus;
  }) => Promise<boolean>;
}

/*
 * The status to keep for a subscription Stripe reports `status` for. An
 * inactive one (SubscriptionStatusUtil: unpaid, canceled, incomplete, ...)
 * is kept only while the customer has an invoice to pay; with none, the
 * project owes nothing and is kept active - the rule the daily job and the
 * invoices page have always applied. The invoices are read only for an
 * inactive status.
 */
export const getStatusToStore: (data: {
  status: SubscriptionStatus;
  hasUnpaidInvoices: () => Promise<boolean>;
}) => Promise<SubscriptionStatus> = async (data: {
  status: SubscriptionStatus;
  hasUnpaidInvoices: () => Promise<boolean>;
}): Promise<SubscriptionStatus> => {
  if (
    SubscriptionStatusUtil.isSubscriptionInactive(data.status) &&
    !(await data.hasUnpaidInvoices())
  ) {
    return SubscriptionStatus.Active;
  }

  return data.status;
};

const toStoredStatus: (value: unknown) => SubscriptionStatus | null = (
  value: unknown,
): SubscriptionStatus | null => {
  return typeof value === "string" && value
    ? (value as SubscriptionStatus)
    : null;
};

const PROJECT_SUBSCRIPTION_SELECT: Select<Project> = {
  _id: true,
  paymentProviderCustomerId: true,
  paymentProviderSubscriptionId: true,
  paymentProviderSubscriptionStatus: true,
  paymentProviderMeteredSubscriptionId: true,
  paymentProviderMeteredSubscriptionStatus: true,
};

// The subscriptions a project's row names, of the kinds asked for.
const toProjectSubscriptions: (
  project: Project,
  kinds: ReadonlyArray<ProjectSubscriptionKind>,
) => Array<ProjectSubscription> = (
  project: Project,
  kinds: ReadonlyArray<ProjectSubscriptionKind>,
): Array<ProjectSubscription> => {
  const projectId: ObjectID | null = project.id || null;

  if (!projectId) {
    return [];
  }

  const subscriptions: Array<ProjectSubscription> = [];

  for (const kind of kinds) {
    const columns: ProjectSubscriptionColumns =
      PROJECT_SUBSCRIPTION_COLUMNS[kind];
    const subscriptionId: unknown = project[columns.idColumn];

    if (typeof subscriptionId !== "string" || !subscriptionId) {
      continue;
    }

    subscriptions.push({
      projectId: projectId,
      kind: kind,
      subscriptionId: subscriptionId,
      storedStatus: toStoredStatus(project[columns.statusColumn]),
      customerId: project.paymentProviderCustomerId || null,
    });
  }

  return subscriptions;
};

const ALL_KINDS: ReadonlyArray<ProjectSubscriptionKind> = [
  ProjectSubscriptionKind.Plan,
  ProjectSubscriptionKind.Metered,
];

/*
 * The Project rows. Each lookup is by an indexed column (Project's payment
 * ids, #12352), and a soft-deleted project is never found. A project billed
 * by a cloud marketplace names no Stripe subscription, so it is never found
 * either: its status follows the marketplace.
 */
export const ProjectSubscriptionStore: ProjectSubscriptionStoreType = {
  findBySubscriptionIds: async (
    subscriptionIds: Array<string>,
  ): Promise<Array<ProjectSubscription>> => {
    const ids: Array<string> = Array.from(new Set(subscriptionIds)).filter(
      (id: string): boolean => {
        return Boolean(id);
      },
    );

    if (ids.length === 0) {
      return [];
    }

    const subscriptions: Array<ProjectSubscription> = [];

    // One statement a column, each on its own index.
    for (const kind of ALL_KINDS) {
      const projects: Array<Project> = await ProjectService.findBy({
        query: {
          [PROJECT_SUBSCRIPTION_COLUMNS[kind].idColumn]: QueryHelper.any(ids),
        } as Query<Project>,
        select: PROJECT_SUBSCRIPTION_SELECT,
        // A subscription is one project's; room for a few more, all the same.
        limit: ids.length * 2,
        skip: 0,
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      });

      for (const project of projects) {
        subscriptions.push(...toProjectSubscriptions(project, [kind]));
      }
    }

    return subscriptions;
  },

  findByCustomerId: async (
    customerId: string,
  ): Promise<Array<ProjectSubscription>> => {
    if (!customerId) {
      return [];
    }

    // Every project has a Stripe customer of its own.
    const projects: Array<Project> = await ProjectService.findBy({
      query: {
        paymentProviderCustomerId: customerId,
      },
      select: PROJECT_SUBSCRIPTION_SELECT,
      limit: 10,
      skip: 0,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    return projects.flatMap((project: Project) => {
      return toProjectSubscriptions(project, ALL_KINDS);
    });
  },

  writeStatus: async (data: {
    subscription: ProjectSubscription;
    status: SubscriptionStatus;
  }): Promise<boolean> => {
    const columns: ProjectSubscriptionColumns =
      PROJECT_SUBSCRIPTION_COLUMNS[data.subscription.kind];

    /*
     * One statement, hook-free like the job's write before it: the status
     * is OneUptime's copy of Stripe's, which nobody writes through the API.
     * It also leaves `version` alone, so a row the status did not change is
     * never touched at all.
     */
    const written: boolean =
      await ProjectService.compareAndSetColumnsByIdWithoutHooks({
        id: data.subscription.projectId,
        data: {
          [columns.statusColumn]: data.status,
        } as never,
        expectedData: {
          [columns.idColumn]: data.subscription.subscriptionId,
          [columns.statusColumn]: data.subscription.storedStatus,
        } as never,
      });

    if (written) {
      // The new status applies to this server's next request at once.
      ProjectService.forgetCurrentPlan(data.subscription.projectId);

      /*
       * Active again after an inactive status: the project may be served
       * again, and then the probe work its probes' claims set aside while it
       * was not is made due now (ProjectsServedAgain, #12697). It was not
       * served before this write, so it is resumed if it is served after.
       * A move between two active statuses changes nothing.
       */
      if (
        data.subscription.storedStatus &&
        SubscriptionStatusUtil.isSubscriptionInactive(
          data.subscription.storedStatus,
        ) &&
        SubscriptionStatusUtil.isSubscriptionActive(data.status)
      ) {
        await ProjectsServedAgain.resume({
          projectIds: [data.subscription.projectId],
          servedBefore: new Set(),
        });
      }
    }

    return written;
  },
};

export interface SubscriptionStatusSyncResult {
  // The project subscriptions the sync looked at.
  subscriptionsFound: number;
  // How many of their rows it wrote.
  statusesWritten: number;
  // How many it could not bring up to date (each logged).
  failed: number;
}

const nothingSynced: (
  subscriptionsFound?: number,
) => SubscriptionStatusSyncResult = (
  subscriptionsFound?: number,
): SubscriptionStatusSyncResult => {
  return {
    subscriptionsFound: subscriptionsFound || 0,
    statusesWritten: 0,
    failed: 0,
  };
};

/*
 * Statuses an invoice being paid cannot make wrong: the project is served
 * and owes nothing. A paid invoice re-reads a project's subscriptions only
 * when one of them is stored as anything else - past due, unpaid, cancelled
 * - or as nothing. Most invoice.paid events are a paying project's monthly
 * invoice, or a Free plan's $0 one, and cost no Stripe read at all.
 */
const SETTLED_STATUSES: ReadonlyArray<SubscriptionStatus> = [
  SubscriptionStatus.Active,
  SubscriptionStatus.Trialing,
];

export default class SubscriptionStatusSync {
  private readonly source: SubscriptionStatusSource;
  private readonly store: ProjectSubscriptionStoreType;

  public constructor(
    source: SubscriptionStatusSource,
    store: ProjectSubscriptionStoreType = ProjectSubscriptionStore,
  ) {
    this.source = source;
    this.store = store;
  }

  public static isStatusEvent(eventType: string | undefined | null): boolean {
    return SUBSCRIPTION_STATUS_STRIPE_WEBHOOK_EVENTS.includes(eventType || "");
  }

  /*
   * Brings up to date the statuses a Stripe event may have changed. Throws
   * only when it could not find the projects; a subscription it could not
   * read is logged and counted in `failed`, and the others are still synced.
   */
  public async syncFromWebhookEvent(
    event: Stripe.Event,
  ): Promise<SubscriptionStatusSyncResult> {
    if (!SubscriptionStatusSync.isStatusEvent(event.type)) {
      return nothingSynced();
    }

    if (event.type.startsWith("customer.subscription.")) {
      return await this.syncSubscriptionEvent(
        event.data.object as Stripe.Subscription,
      );
    }

    return await this.syncInvoiceEvent({
      invoice: event.data.object as Stripe.Invoice,
      onlyWhenUnsettled: event.type === "invoice.paid",
    });
  }

  /*
   * A subscription created, updated or deleted. Most updates leave its
   * status as it was - a new period, a seat count, a payment method - and
   * when the event's status is the one stored, nothing is read from Stripe.
   * Otherwise the subscription is read again and that status written: the
   * event's own may already be old.
   */
  private async syncSubscriptionEvent(
    subscription: Stripe.Subscription | undefined,
  ): Promise<SubscriptionStatusSyncResult> {
    const subscriptionId: string | undefined = subscription?.id;

    if (!subscriptionId) {
      return nothingSynced();
    }

    const subscriptions: Array<ProjectSubscription> =
      await this.store.findBySubscriptionIds([subscriptionId]);

    const eventStatus: SubscriptionStatus | null = toStoredStatus(
      subscription?.status,
    );

    const outOfStep: Array<ProjectSubscription> = subscriptions.filter(
      (each: ProjectSubscription): boolean => {
        return !eventStatus || each.storedStatus !== eventStatus;
      },
    );

    const result: SubscriptionStatusSyncResult = await this.syncSubscriptions({
      subscriptions: outOfStep,
      statusOf: this.readStatusOnce(),
    });

    return { ...result, subscriptionsFound: subscriptions.length };
  }

  /*
   * An invoice paid, or a payment that failed: whether the customer has an
   * invoice left to pay decides the status kept for an inactive
   * subscription (getStatusToStore), so each subscription of the customer's
   * project is read again. For a paid invoice, only when one is not stored
   * as settled.
   */
  private async syncInvoiceEvent(data: {
    invoice: Stripe.Invoice | undefined;
    onlyWhenUnsettled: boolean;
  }): Promise<SubscriptionStatusSyncResult> {
    const customer: string | Stripe.Customer | Stripe.DeletedCustomer | null =
      data.invoice?.customer || null;
    const customerId: string | null =
      typeof customer === "string" ? customer : customer?.id || null;

    if (!customerId) {
      return nothingSynced();
    }

    const subscriptions: Array<ProjectSubscription> =
      await this.store.findByCustomerId(customerId);

    if (
      data.onlyWhenUnsettled &&
      subscriptions.every((each: ProjectSubscription): boolean => {
        return (
          each.storedStatus !== null &&
          SETTLED_STATUSES.includes(each.storedStatus)
        );
      })
    ) {
      return nothingSynced(subscriptions.length);
    }

    const result: SubscriptionStatusSyncResult = await this.syncSubscriptions({
      subscriptions: subscriptions,
      statusOf: this.readStatusOnce(),
    });

    return { ...result, subscriptionsFound: subscriptions.length };
  }

  /*
   * Writes each subscription's status to keep, where it differs from the
   * one stored. `statusOf` answers its status at Stripe. The customer's
   * invoices are read at most once (`hasUnpaidInvoices`, which a caller that
   * has read some already hands in), and only for an inactive status.
   */
  public async syncSubscriptions(data: {
    subscriptions: Array<ProjectSubscription>;
    statusOf: (
      subscription: ProjectSubscription,
    ) => Promise<SubscriptionStatus>;
    hasUnpaidInvoices?:
      | ((customerId: string | null) => Promise<boolean>)
      | undefined;
  }): Promise<SubscriptionStatusSyncResult> {
    const hasUnpaidInvoices: (customerId: string | null) => Promise<boolean> =
      data.hasUnpaidInvoices || this.readUnpaidInvoicesOnce();

    let statusesWritten: number = 0;
    let failed: number = 0;

    for (const subscription of data.subscriptions) {
      try {
        const status: SubscriptionStatus = await getStatusToStore({
          status: await data.statusOf(subscription),
          hasUnpaidInvoices: (): Promise<boolean> => {
            return hasUnpaidInvoices(subscription.customerId);
          },
        });

        if (status === subscription.storedStatus) {
          continue;
        }

        if (
          await this.store.writeStatus({
            subscription: subscription,
            status: status,
          })
        ) {
          statusesWritten++;

          logger.debug(
            `Subscription status of project ${subscription.projectId.toString()} (${subscription.kind} subscription ${subscription.subscriptionId}): ${subscription.storedStatus || "none"} -> ${status}.`,
          );
        }
      } catch (err) {
        failed++;
        logger.error(
          `Could not bring the status of project ${subscription.projectId.toString()}'s ${subscription.kind} subscription ${subscription.subscriptionId} up to date: ${err}`,
        );
      }
    }

    return {
      subscriptionsFound: data.subscriptions.length,
      statusesWritten: statusesWritten,
      failed: failed,
    };
  }

  // Each subscription's status read from Stripe once, however often asked.
  private readStatusOnce(): (
    subscription: ProjectSubscription,
  ) => Promise<SubscriptionStatus> {
    const read: Map<string, Promise<SubscriptionStatus>> = new Map();

    return (subscription: ProjectSubscription): Promise<SubscriptionStatus> => {
      let status: Promise<SubscriptionStatus> | undefined = read.get(
        subscription.subscriptionId,
      );

      if (!status) {
        status = this.source.getSubscriptionStatus(subscription.subscriptionId);
        read.set(subscription.subscriptionId, status);
      }

      return status;
    };
  }

  /*
   * Each customer's invoices read once, however many of its subscriptions
   * ask: a project's two share its customer. A project with no customer has
   * no invoice to pay.
   */
  public readUnpaidInvoicesOnce(): (
    customerId: string | null,
  ) => Promise<boolean> {
    const read: Map<string, Promise<boolean>> = new Map();

    return (customerId: string | null): Promise<boolean> => {
      if (!customerId) {
        return Promise.resolve(false);
      }

      let hasUnpaid: Promise<boolean> | undefined = read.get(customerId);

      if (!hasUnpaid) {
        hasUnpaid = this.source.hasUnpaidInvoices(customerId);
        read.set(customerId, hasUnpaid);
      }

      return hasUnpaid;
    };
  }
}
