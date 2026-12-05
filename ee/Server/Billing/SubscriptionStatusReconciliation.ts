import SubscriptionStatus from "Common/Types/Billing/SubscriptionStatus";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import logger from "Common/Server/Utils/Logger";
import SubscriptionStatusSync, {
  ProjectSubscription,
  ProjectSubscriptionStore,
  ProjectSubscriptionStoreType,
  SubscriptionStatusSource,
  SubscriptionStatusSyncResult,
  getStatusToStore,
} from "./SubscriptionStatusSync";

/*
 * THE DAILY RECONCILIATION OF PROJECTS' SUBSCRIPTION STATUSES (#12352).
 *
 * Stripe's webhook keeps the statuses in step as they change
 * (SubscriptionStatusSync). This pass catches what it missed: an event not
 * ticked on the endpoint, one that failed here, one Stripe stopped sending.
 * It reads every subscription of the Stripe account, newest first, a
 * hundred to a page, finds the projects that name the page's subscriptions
 * (one indexed statement a column), and writes only those whose status
 * differs. A pass that finds nothing changed writes nothing.
 *
 * The job it replaced read each project's two subscriptions one at a time,
 * wrote both rows whatever they held, slept between them, and stopped at its
 * five-minute limit after the first few thousand projects, starting from the
 * same ones every day.
 *
 * Stripe calls of a pass:
 *   - one a page: ceil(subscriptions / 100);
 *   - one invoice listing per customer of an inactive subscription a project
 *     names (getStatusToStore), and none for any other;
 *   - one read of each subscription whose status is about to be written,
 *     because the page may be seconds old by then and a webhook may have
 *     written a newer status meanwhile. A pass that changes nothing makes
 *     none of these.
 *
 * The pass outlives its runs, as the metered usage report's does
 * (MeteredReportPass): where it is - the last subscription it read - is kept
 * in Valkey, the job runs every hour, and each run carries the pass on until
 * it has read the account's oldest subscription. A new pass starts once the
 * last is done, on a later UTC day. Subscriptions created after a pass
 * started are not in it: whoever created them wrote their status, and the
 * next pass reads them. A pass Valkey lost starts again from the newest
 * subscription, which costs reads and changes nothing, and so does one whose
 * last subscription read Stripe no longer has (a Stripe key changed).
 */

export const SUBSCRIPTION_STATUS_JOB_NAME: string =
  "PaymentProvider:CheckSubscriptionStatus";

// Stripe's largest page.
export const SUBSCRIPTION_STATUS_PAGE_SIZE: number = 100;

/*
 * How long a run starts pages for. Its time limit (the job's timeoutInMS) is
 * five minutes more, for the page in flight to finish.
 */
export const SUBSCRIPTION_STATUS_RUN_BUDGET_MS: number =
  OneUptimeDate.convertMinutesToMilliseconds(25);

export const SUBSCRIPTION_STATUS_JOB_TIMEOUT_MS: number =
  OneUptimeDate.convertMinutesToMilliseconds(30);

const PASS_STORE_NAMESPACE: string = "billing-subscription-status";
const PASS_STORE_KEY: string = "pass-v1";

/*
 * Kept a month: a pass under way is written after every page, and a pass
 * done is only read for when it started.
 */
const PASS_STORE_TTL_IN_SECONDS: number = OneUptimeDate.getSecondsInDays(30);

export interface SubscriptionStatusPassState {
  startedAt: Date;
  /*
   * The last subscription the pass read: the next page starts after it.
   * Null before the first page.
   */
  startingAfter: string | null;
  completedAt: Date | null;
  // Over all of the pass's runs.
  subscriptionsRead: number;
  statusesWritten: number;
}

/*
 * Where the pass is kept between runs. read() throws when the pass could not
 * be read - not the same as there being none - and answers null when there
 * is none.
 */
export interface SubscriptionStatusPassStore {
  read: () => Promise<SubscriptionStatusPassState | null>;
  write: (state: SubscriptionStatusPassState) => Promise<void>;
}

// One page of the account's subscriptions, newest first.
export interface SubscriptionStatusPage {
  subscriptions: Array<{ id: string; status: SubscriptionStatus }>;
  hasMore: boolean;
}

/*
 * Thrown by listSubscriptionStatuses when Stripe has no subscription to
 * start the page after: it is another account's, the Stripe key having been
 * changed, or it is gone. The pass cannot carry on from it.
 */
export class SubscriptionStatusCursorMissingError extends Error {
  public readonly startingAfter: string;

  public constructor(startingAfter: string) {
    super(
      `Stripe has no subscription ${startingAfter} to carry the pass on after.`,
    );
    this.name = "SubscriptionStatusCursorMissingError";
    this.startingAfter = startingAfter;
  }
}

// What the pass reads from Stripe (StripeBillingProvider).
export interface SubscriptionStatusListSource extends SubscriptionStatusSource {
  listSubscriptionStatuses: (data: {
    startingAfter: string | null;
    limit: number;
  }) => Promise<SubscriptionStatusPage>;
}

export type SubscriptionStatusPassOutcome =
  // The last pass is done, and the next is not due yet.
  | "nothing-due"
  // The pass read the account's oldest subscription in this run.
  | "pass-finished"
  // The run's time is up, or it was made to stop: the next run carries on.
  | "stopped"
  // Where the pass is could not be read: nothing was done.
  | "pass-unreadable";

export interface SubscriptionStatusPassRunSummary {
  outcome: SubscriptionStatusPassOutcome;
  passStartedAt: Date | null;
  startedNewPass: boolean;
  // This run's.
  pagesRead: number;
  subscriptionsRead: number;
  statusesWritten: number;
  failed: number;
}

export interface SubscriptionStatusPassRunOptions {
  source: SubscriptionStatusListSource;
  store: SubscriptionStatusPassStore;
  projects?: ProjectSubscriptionStoreType | undefined;
  // True once the run must stop: its deadline passed, or its lock was lost.
  mustStop: () => boolean;
  now?: (() => Date) | undefined;
  pageSize?: number | undefined;
  runBudgetMs?: number | undefined;
  /*
   * Start a new pass as soon as the last one is done, on any day: a
   * development server, whose job runs every five minutes.
   */
  startPassWhenDone?: boolean | undefined;
}

const getPassDay: (at: Date) => string = (at: Date): string => {
  return at.toISOString().slice(0, 10);
};

// Whether a new pass is due after `previous`: once it is done, on a later day.
export const isNewSubscriptionStatusPassDue: (data: {
  previous: SubscriptionStatusPassState;
  now: Date;
  startPassWhenDone?: boolean | undefined;
}) => boolean = (data: {
  previous: SubscriptionStatusPassState;
  now: Date;
  startPassWhenDone?: boolean | undefined;
}): boolean => {
  if (!data.previous.completedAt) {
    return false;
  }

  if (data.startPassWhenDone) {
    return true;
  }

  return getPassDay(data.now) > getPassDay(data.previous.startedAt);
};

const toStoredDate: (value: unknown) => Date | null = (
  value: unknown,
): Date | null => {
  if (typeof value !== "string" || !value) {
    return null;
  }

  const date: Date = new Date(value);

  return Number.isFinite(date.getTime()) ? date : null;
};

const toCount: (value: unknown) => number = (value: unknown): number => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? value
    : 0;
};

// A kept pass, or null when what is kept is not one.
export const parseSubscriptionStatusPassState: (
  value: string | null,
) => SubscriptionStatusPassState | null = (
  value: string | null,
): SubscriptionStatusPassState | null => {
  if (!value) {
    return null;
  }

  let json: JSONObject;

  try {
    json = JSON.parse(value) as JSONObject;
  } catch {
    return null;
  }

  if (!json || typeof json !== "object" || Array.isArray(json)) {
    return null;
  }

  const startedAt: Date | null = toStoredDate(json["startedAt"]);

  if (!startedAt) {
    return null;
  }

  const startingAfter: unknown = json["startingAfter"];

  return {
    startedAt: startedAt,
    startingAfter:
      typeof startingAfter === "string" && startingAfter ? startingAfter : null,
    completedAt: toStoredDate(json["completedAt"]),
    subscriptionsRead: toCount(json["subscriptionsRead"]),
    statusesWritten: toCount(json["statusesWritten"]),
  };
};

export const serializeSubscriptionStatusPassState: (
  state: SubscriptionStatusPassState,
) => string = (state: SubscriptionStatusPassState): string => {
  return JSON.stringify({
    startedAt: state.startedAt.toISOString(),
    startingAfter: state.startingAfter,
    completedAt: state.completedAt ? state.completedAt.toISOString() : null,
    subscriptionsRead: state.subscriptionsRead,
    statusesWritten: state.statusesWritten,
  });
};

// The pass, kept in Valkey.
export const ValkeySubscriptionStatusPassStore: SubscriptionStatusPassStore = {
  read: async (): Promise<SubscriptionStatusPassState | null> => {
    const value: string | null = await GlobalCache.getString(
      PASS_STORE_NAMESPACE,
      PASS_STORE_KEY,
    );

    const state: SubscriptionStatusPassState | null =
      parseSubscriptionStatusPassState(value);

    if (value && !state) {
      logger.warn(
        `${SUBSCRIPTION_STATUS_JOB_NAME}: the kept pass could not be read (${value.slice(0, 200)}); starting a new one.`,
      );
    }

    return state;
  },
  write: async (state: SubscriptionStatusPassState): Promise<void> => {
    await GlobalCache.setString(
      PASS_STORE_NAMESPACE,
      PASS_STORE_KEY,
      serializeSubscriptionStatusPassState(state),
      { expiresInSeconds: PASS_STORE_TTL_IN_SECONDS },
    );
  },
};

/*
 * Brings up to date the projects that name one of a page's subscriptions.
 * The page's own status decides which may have changed, reading the
 * customer's invoices for an inactive one; each of those is read from Stripe
 * again and written, if it still differs, by the sync the webhook uses.
 */
export const reconcileSubscriptionStatusPage: (data: {
  page: SubscriptionStatusPage;
  source: SubscriptionStatusSource;
  projects: ProjectSubscriptionStoreType;
}) => Promise<SubscriptionStatusSyncResult> = async (data: {
  page: SubscriptionStatusPage;
  source: SubscriptionStatusSource;
  projects: ProjectSubscriptionStoreType;
}): Promise<SubscriptionStatusSyncResult> => {
  const listedStatuses: Map<string, SubscriptionStatus> = new Map();

  for (const subscription of data.page.subscriptions) {
    listedStatuses.set(subscription.id, subscription.status);
  }

  const found: Array<ProjectSubscription> =
    await data.projects.findBySubscriptionIds(
      Array.from(listedStatuses.keys()),
    );

  const sync: SubscriptionStatusSync = new SubscriptionStatusSync(
    data.source,
    data.projects,
  );
  const hasUnpaidInvoices: (customerId: string | null) => Promise<boolean> =
    sync.readUnpaidInvoicesOnce();

  const changed: Array<ProjectSubscription> = [];
  let failed: number = 0;

  for (const subscription of found) {
    const listedStatus: SubscriptionStatus | undefined = listedStatuses.get(
      subscription.subscriptionId,
    );

    if (!listedStatus) {
      continue;
    }

    try {
      const status: SubscriptionStatus = await getStatusToStore({
        status: listedStatus,
        hasUnpaidInvoices: (): Promise<boolean> => {
          return hasUnpaidInvoices(subscription.customerId);
        },
      });

      if (status !== subscription.storedStatus) {
        changed.push(subscription);
      }
    } catch (err) {
      failed++;
      logger.error(
        `${SUBSCRIPTION_STATUS_JOB_NAME}: could not read the invoices of project ${subscription.projectId.toString()} (customer ${subscription.customerId}); its ${subscription.kind} subscription ${subscription.subscriptionId} is left for the next pass: ${err}`,
      );
    }
  }

  const result: SubscriptionStatusSyncResult = await sync.syncSubscriptions({
    subscriptions: changed,
    statusOf: (subscription: ProjectSubscription) => {
      return data.source.getSubscriptionStatus(subscription.subscriptionId);
    },
    hasUnpaidInvoices: hasUnpaidInvoices,
  });

  return {
    subscriptionsFound: found.length,
    statusesWritten: result.statusesWritten,
    failed: failed + result.failed,
  };
};

const newPassState: (startedAt: Date) => SubscriptionStatusPassState = (
  startedAt: Date,
): SubscriptionStatusPassState => {
  return {
    startedAt: startedAt,
    startingAfter: null,
    completedAt: null,
    subscriptionsRead: 0,
    statusesWritten: 0,
  };
};

export default class SubscriptionStatusReconciliation {
  /*
   * Carries the pass on from where the last run left it, until it is done
   * or this run's time is up. A page is reconciled whole or not at all: the
   * pass moves past a page only once every project of it is written (or
   * logged as failed), and a run made to stop part way through the list
   * keeps the page it had not started.
   */
  public static async run(
    options: SubscriptionStatusPassRunOptions,
  ): Promise<SubscriptionStatusPassRunSummary> {
    const now: () => Date =
      options.now ||
      ((): Date => {
        return OneUptimeDate.getCurrentDate();
      });
    const pageSize: number = options.pageSize || SUBSCRIPTION_STATUS_PAGE_SIZE;
    const runBudgetMs: number =
      options.runBudgetMs ?? SUBSCRIPTION_STATUS_RUN_BUDGET_MS;
    const projects: ProjectSubscriptionStoreType =
      options.projects || ProjectSubscriptionStore;

    const runStartedAt: number = now().getTime();

    const summary: SubscriptionStatusPassRunSummary = {
      outcome: "stopped",
      passStartedAt: null,
      startedNewPass: false,
      pagesRead: 0,
      subscriptionsRead: 0,
      statusesWritten: 0,
      failed: 0,
    };

    let state: SubscriptionStatusPassState | null;

    try {
      state = await options.store.read();
    } catch (err) {
      logger.error(
        `${SUBSCRIPTION_STATUS_JOB_NAME}: could not read where the pass is; nothing was done.`,
      );
      logger.error(err);
      return { ...summary, outcome: "pass-unreadable" };
    }

    if (
      !state ||
      isNewSubscriptionStatusPassDue({
        previous: state,
        now: now(),
        startPassWhenDone: options.startPassWhenDone,
      })
    ) {
      state = newPassState(now());
      summary.startedNewPass = true;
      await options.store.write(state);
    } else if (state.completedAt) {
      return {
        ...summary,
        outcome: "nothing-due",
        passStartedAt: state.startedAt,
      };
    }

    summary.passStartedAt = state.startedAt;

    let restartedPass: boolean = false;

    for (;;) {
      if (options.mustStop() || now().getTime() - runStartedAt >= runBudgetMs) {
        summary.outcome = "stopped";
        return summary;
      }

      let page: SubscriptionStatusPage;

      try {
        page = await options.source.listSubscriptionStatuses({
          startingAfter: state.startingAfter,
          limit: pageSize,
        });
      } catch (err) {
        if (
          !(err instanceof SubscriptionStatusCursorMissingError) ||
          restartedPass
        ) {
          throw err;
        }

        /*
         * Nothing to carry on from, and every run would fail on it alike: a
         * new pass starts, from the newest subscription. Once a run, so a
         * pass whose every cursor went missing cannot spin.
         */
        logger.warn(
          `${SUBSCRIPTION_STATUS_JOB_NAME}: ${err.message} A new pass starts from the newest subscription.`,
        );

        restartedPass = true;
        state = newPassState(now());
        summary.startedNewPass = true;
        summary.passStartedAt = state.startedAt;
        await options.store.write(state);
        continue;
      }

      const result: SubscriptionStatusSyncResult =
        await reconcileSubscriptionStatusPage({
          page: page,
          source: options.source,
          projects: projects,
        });

      summary.pagesRead++;
      summary.subscriptionsRead += page.subscriptions.length;
      summary.statusesWritten += result.statusesWritten;
      summary.failed += result.failed;

      const lastSubscription: { id: string } | undefined =
        page.subscriptions[page.subscriptions.length - 1];

      state = {
        ...state,
        startingAfter: lastSubscription
          ? lastSubscription.id
          : state.startingAfter,
        subscriptionsRead: state.subscriptionsRead + page.subscriptions.length,
        statusesWritten: state.statusesWritten + result.statusesWritten,
      };

      if (!page.hasMore || !lastSubscription) {
        state = { ...state, completedAt: now() };
        await options.store.write(state);

        logger.info(
          `${SUBSCRIPTION_STATUS_JOB_NAME}: the pass started ${state.startedAt.toISOString()} is done: ${state.subscriptionsRead} subscription(s) read, ${state.statusesWritten} project status(es) brought up to date.`,
        );

        summary.outcome = "pass-finished";
        return summary;
      }

      await options.store.write(state);
    }
  }
}
