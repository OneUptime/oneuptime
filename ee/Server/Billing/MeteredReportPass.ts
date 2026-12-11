import Project from "Common/Models/DatabaseModels/Project";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { SubscriptionStatusUtil } from "Common/Types/Billing/SubscriptionStatus";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import PayAsYouGoBillingService from "Common/Server/Services/PayAsYouGoBillingService";
import ProjectService from "Common/Server/Services/ProjectService";
import TelemetryUsageBillingService from "Common/Server/Services/TelemetryUsageBillingService";
import type { BeforeUsageWrite } from "Common/Server/Types/Billing/BillingProvider";
import type { MeteredReportAuthorization } from "Common/Server/Types/Billing/MeteredReportAuthorization";
import ServerMeteredPlan from "Common/Server/Types/Billing/MeteredPlan/ServerMeteredPlan";
import TelemetryMeteredPlan from "Common/Server/Types/Billing/MeteredPlan/TelemetryMeteredPlan";
import Query from "Common/Server/Types/Database/Query";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import logger from "Common/Server/Utils/Logger";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import TelemetrySpendAlertService from "./TelemetrySpendAlertService";

/*
 * THE DAILY METERED USAGE REPORT, AS A PASS THAT OUTLIVES ITS RUNS.
 *
 * Once a day every project's metered usage - its telemetry, staged first, and
 * its active monitors - is reported to the payment provider
 * (MeteredPlan:ReportTelemetryMeteredPlan). That is a pass over every
 * project, and on OneUptime Cloud it takes hours. It used to be one run of a
 * daily job, stopped by the job's five-minute limit and recorded as a
 * success, and the next day's run started again at the lowest project id: the
 * same slice of the fleet was reported every day, and the rest never was.
 * Their telemetry was never staged, and left the week staging looks back over
 * unbilled (#12340).
 *
 * So the pass now outlives its runs. The job runs every hour, and where the
 * pass is - when it started, the last project it finished, whether it is done
 * - is kept in Valkey (MeteredReportPassStore). A run carries the pass on
 * from the project after the last one finished, starts no project once its
 * own time is up (RUN_BUDGET_MS) or its deadline passed, and the next run
 * carries on from there.
 *
 * A new pass starts only once the last one is done, and only on a later pass
 * day (getPassDay: days begin at 08:00 UTC, the hour the daily jobs run, so a
 * day's telemetry has had the night to arrive before it is staged). Never
 * because a day went by: the end of the fleet is never skipped again, and a
 * pass that takes longer than a day is followed at once by the next.
 *
 * The cursor only moves past projects whose plans were all reported, in id
 * order. A run that is out of time starts no project, and lets the ones it
 * started finish. Only a run made to stop - its deadline passed, its lock was
 * lost - stops a project between two of its plans, and that project is
 * reported again by the next run, from its first plan: what the first time
 * staged is found staged, and what it reported is not reported again.
 *
 * A pass Valkey lost (a restart) starts again from the first project. Nothing
 * is billed twice for it, for the same reasons.
 *
 * Only the projects with something to report are visited (#12340). Most
 * have nothing on a given day: no telemetry in the week staging looks back
 * over, no active monitors they may be billed for (#12607), no usage left
 * to report. Each page is asked
 * first which of its projects have something (selectProjectsToVisit,
 * MeteredReportVisits), and the others are passed over: done, as a project
 * is once reported, without a payment provider or ClickHouse read of their
 * own. A page the question fails for is visited whole, as every page was.
 */

// The job this pass is the work of.
export const METERED_REPORT_JOB_NAME: string =
  "MeteredPlan:ReportTelemetryMeteredPlan";

/*
 * The hour of the day (UTC) a pass day begins: the hour of the daily jobs
 * (EVERY_DAY, 08:00 UTC), when this job used to run, and when
 * TelemetryUsage:MeterTelemetryUsage counts the same usage where billing is
 * off - so a day is counted the same way on every install.
 */
export const METERED_REPORT_PASS_DAY_STARTS_AT_UTC_HOUR: number = 8;

/*
 * How long a run starts projects for. Its time limit (the job's timeoutInMS)
 * is ten minutes more, for the projects in flight to finish all their plans:
 * one stopped half way is reported again by the next run.
 */
export const METERED_REPORT_RUN_BUDGET_MS: number =
  OneUptimeDate.convertMinutesToMilliseconds(45);

export const METERED_REPORT_JOB_TIMEOUT_MS: number =
  OneUptimeDate.convertMinutesToMilliseconds(55);

export const METERED_REPORT_PAGE_SIZE: number = 500;

// How often a run saves how far it got while it works through a page.
export const METERED_REPORT_SAVE_EVERY_MS: number = 15 * 1000;

/*
 * How long the count of projects left stays this server's to report: a little
 * over the hour between runs, so the server that ran the last one reports it.
 */
const PROJECTS_LEFT_REPORTED_FOR_MS: number =
  OneUptimeDate.convertMinutesToMilliseconds(70);

const PASS_STORE_NAMESPACE: string = "billing-metered-report";
const PASS_STORE_KEY: string = "pass-v1";

/*
 * Kept a month: a pass under way is written at least every run, and a pass
 * done is only read for when it started. Lost, the next run starts a pass.
 */
const PASS_STORE_TTL_IN_SECONDS: number = OneUptimeDate.getSecondsInDays(30);

export interface MeteredReportPassState {
  startedAt: Date;
  /*
   * The last project, in id order, the pass reported every plan of: every
   * project up to it is done. Null before the first.
   */
  afterProjectId: string | null;
  completedAt: Date | null;
  // How many projects the pass has reported, over all of its runs.
  projectsReported: number;
}

/*
 * Where the pass is kept between runs. read() throws when the pass could not
 * be read - not the same as there being none - and answers null when there
 * is none.
 */
export interface MeteredReportPassStore {
  read: () => Promise<MeteredReportPassState | null>;
  write: (state: MeteredReportPassState) => Promise<void>;
}

export type MeteredReportPassOutcome =
  // The last pass is done, and the next is not due yet.
  | "nothing-due"
  // The pass reached its last project in this run.
  | "pass-finished"
  // The run's time is up, or it was made to stop: the next run carries on.
  | "stopped"
  // Where the pass is could not be read: nothing was done.
  | "pass-unreadable";

export interface MeteredReportPassRunSummary {
  outcome: MeteredReportPassOutcome;
  passStartedAt: Date | null;
  startedNewPass: boolean;
  // Projects this run reported every plan of.
  projectsReported: number;
  /*
   * Projects this run moved the pass past without visiting them: nothing to
   * report (selectProjectsToVisit).
   */
  projectsPassedOver: number;
}

export interface MeteredReportPassRunOptions {
  store: MeteredReportPassStore;
  // Project ids after `afterProjectId`, ascending, at most `limit` of them.
  readProjectPage: (data: {
    afterProjectId: string | null;
    limit: number;
  }) => Promise<Array<ObjectID>>;
  /*
   * Reports every plan of one project, and answers false only when it was
   * made to stop (shouldStop) before its last plan.
   */
  reportProject: (data: {
    projectId: ObjectID;
    shouldStop: () => boolean;
  }) => Promise<boolean>;
  /*
   * Of a page, the projects with something to report, as their ids in lower
   * case (MeteredReportVisits). Every other project of the page is passed
   * over: done, as a project is once reported, but never visited. Without
   * it, or when it throws, every project of the page is visited.
   */
  selectProjectsToVisit?:
    | ((page: Array<ObjectID>) => Promise<ReadonlySet<string>>)
    | undefined;
  // How many projects are left after `afterProjectId`, for the gauge.
  countProjectsLeft?:
    | ((afterProjectId: string | null) => Promise<number>)
    | undefined;
  /*
   * True once the run must stop: its deadline passed (its time limit, or
   * its lock was lost). A project in flight stops before its next plan.
   */
  mustStop: () => boolean;
  concurrency: number;
  now?: (() => Date) | undefined;
  pageSize?: number | undefined;
  runBudgetMs?: number | undefined;
  saveEveryMs?: number | undefined;
  /*
   * Start a new pass as soon as the last one is done, on any day: a
   * development server, whose job runs every five minutes.
   */
  startPassWhenDone?: boolean | undefined;
}

// The pass day a moment belongs to (YYYY-MM-DD): days begin at 08:00 UTC.
export const getPassDay: (at: Date) => string = (at: Date): string => {
  return new Date(
    at.getTime() -
      OneUptimeDate.convertMinutesToMilliseconds(
        METERED_REPORT_PASS_DAY_STARTS_AT_UTC_HOUR * 60,
      ),
  )
    .toISOString()
    .slice(0, 10);
};

/*
 * Whether a new pass is due after `previous`: only once it is done, and on a
 * later pass day than the one it started on.
 */
export const isNewPassDue: (data: {
  previous: MeteredReportPassState;
  now: Date;
  startPassWhenDone?: boolean | undefined;
}) => boolean = (data: {
  previous: MeteredReportPassState;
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

// A kept pass, or null when what is kept is not one.
export const parsePassState: (
  value: string | null,
) => MeteredReportPassState | null = (
  value: string | null,
): MeteredReportPassState | null => {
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

  const afterProjectId: unknown = json["afterProjectId"];
  const projectsReported: unknown = json["projectsReported"];

  return {
    startedAt: startedAt,
    afterProjectId:
      typeof afterProjectId === "string" && afterProjectId
        ? afterProjectId
        : null,
    completedAt: toStoredDate(json["completedAt"]),
    projectsReported:
      typeof projectsReported === "number" &&
      Number.isFinite(projectsReported) &&
      projectsReported >= 0
        ? projectsReported
        : 0,
  };
};

export const serializePassState: (state: MeteredReportPassState) => string = (
  state: MeteredReportPassState,
): string => {
  return JSON.stringify({
    startedAt: state.startedAt.toISOString(),
    afterProjectId: state.afterProjectId,
    completedAt: state.completedAt ? state.completedAt.toISOString() : null,
    projectsReported: state.projectsReported,
  });
};

// The pass, kept in Valkey.
export const ValkeyMeteredReportPassStore: MeteredReportPassStore = {
  read: async (): Promise<MeteredReportPassState | null> => {
    const value: string | null = await GlobalCache.getString(
      PASS_STORE_NAMESPACE,
      PASS_STORE_KEY,
    );

    const state: MeteredReportPassState | null = parsePassState(value);

    if (value && !state) {
      logger.warn(
        `${METERED_REPORT_JOB_NAME}: the kept pass could not be read (${value.slice(0, 200)}); starting a new one.`,
      );
    }

    return state;
  },
  write: async (state: MeteredReportPassState): Promise<void> => {
    await GlobalCache.setString(
      PASS_STORE_NAMESPACE,
      PASS_STORE_KEY,
      serializePassState(state),
      { expiresInSeconds: PASS_STORE_TTL_IN_SECONDS },
    );
  },
};

/*
 * The projects the report reads: every project with a plan whose
 * subscriptions are both active (SubscriptionStatusUtil: active, trialing,
 * past due, or none at all), after `afterProjectId`. The pass skipped every
 * other project before, one plan read at a time (ProjectService
 * .getCurrentPlan): one with an unpaid subscription is reported once it is
 * active again, and one with no plan yet has nothing to report.
 */
export const getMeteredReportProjectQuery: (
  afterProjectId: string | null,
) => Query<Project> = (afterProjectId: string | null): Query<Project> => {
  const query: Query<Project> = {
    paymentProviderPlanId: QueryHelper.notNull(),
    paymentProviderSubscriptionStatus: QueryHelper.equalToOrNull(
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
    ),
    paymentProviderMeteredSubscriptionStatus: QueryHelper.equalToOrNull(
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
    ),
  };

  if (afterProjectId) {
    query._id = QueryHelper.greaterThan(new ObjectID(afterProjectId));
  }

  return query;
};

export const readMeteredReportProjectPage: (data: {
  afterProjectId: string | null;
  limit: number;
}) => Promise<Array<ObjectID>> = async (data: {
  afterProjectId: string | null;
  limit: number;
}): Promise<Array<ObjectID>> => {
  const projects: Array<Project> = await ProjectService.findBy({
    query: getMeteredReportProjectQuery(data.afterProjectId),
    select: {
      _id: true,
    },
    sort: {
      _id: SortOrder.Ascending,
    },
    limit: data.limit,
    skip: 0,
    props: {
      isRoot: true,
      ignoreHooks: true,
    },
  });

  return projects
    .map((project: Project): ObjectID | null => {
      return project.id || null;
    })
    .filter((projectId: ObjectID | null): projectId is ObjectID => {
      return Boolean(projectId);
    });
};

export const countMeteredReportProjectsLeft: (
  afterProjectId: string | null,
) => Promise<number> = async (
  afterProjectId: string | null,
): Promise<number> => {
  const count: { toNumber: () => number } = await ProjectService.countBy({
    query: getMeteredReportProjectQuery(afterProjectId),
    props: {
      isRoot: true,
      ignoreHooks: true,
    },
  });

  return count.toNumber();
};

const recordPlanReport: (
  productType: string,
  outcome: "success" | "error",
) => void = (productType: string, outcome: "success" | "error"): void => {
  try {
    if (
      typeof Telemetry.isMetricsEnabled === "function" &&
      Telemetry.isMetricsEnabled() &&
      typeof AppMetrics.getBillingMeteredReportCounter === "function"
    ) {
      AppMetrics.getBillingMeteredReportCounter().add(1, {
        "billing.product": productType,
        outcome: outcome,
      });
    }
  } catch {
    // Metrics must never stop a report.
  }
};

/*
 * Reports every plan of one project, in order, each on its own. They used to
 * share one try/catch per project, so the first one to fail - a Stripe
 * error, a usage scan over its time cap - skipped every plan after it, and
 * that day of those products was never billed. A plan that fails is logged
 * and the next one reported. False only when `shouldStop` stopped it before
 * its last plan.
 *
 * The project's payment setup is checked once for all of its plans, with
 * its billing cutoff, and each plan is handed that check
 * (MeteredReportAuthorization). Each plan used to check on its own: 28
 * Stripe reads to learn that a Free project has no card, and six of a
 * paying project's write-once cutoff (#12351). It is checked again only
 * before a plan that starts after the last check has aged out.
 *
 * A project that may not incur usage charges has no telemetry to stage or
 * report: the unreported usage of all its products is waived in one
 * statement, and its telemetry plans are not run. Its other plans are:
 * active monitoring still counts its monitors.
 *
 * A check that fails - Stripe down, past its own retries - ends the
 * project's report for this pass; the next pass reports what it left.
 */
export const reportMeteredPlansOfProject: (data: {
  projectId: ObjectID;
  plans: ReadonlyArray<ServerMeteredPlan>;
  shouldStop: () => boolean;
  beforeUsageWrite?: BeforeUsageWrite | undefined;
}) => Promise<boolean> = async (data: {
  projectId: ObjectID;
  plans: ReadonlyArray<ServerMeteredPlan>;
  shouldStop: () => boolean;
  beforeUsageWrite?: BeforeUsageWrite | undefined;
}): Promise<boolean> => {
  let authorization: MeteredReportAuthorization | undefined = undefined;
  let isUnauthorizedUsageWaived: boolean = false;
  let reportedAnyTelemetryPlan: boolean = false;

  for (const plan of data.plans) {
    if (data.shouldStop()) {
      return false;
    }

    const productType: string = String(plan.getProductType());

    try {
      authorization = await PayAsYouGoBillingService.authorizeMeteredReport(
        data.projectId,
        authorization,
      );
    } catch (error) {
      recordPlanReport(productType, "error");
      logger.error(
        `${METERED_REPORT_JOB_NAME} Could not check the payment setup of project ${data.projectId.toString()}, so none of its usage is reported until the next pass: ${error}`,
      );
      return true;
    }

    try {
      if (
        !authorization.liveAuthorization &&
        plan instanceof TelemetryMeteredPlan
      ) {
        if (!isUnauthorizedUsageWaived) {
          await TelemetryUsageBillingService.waiveUnreportedUsageBilling({
            projectId: data.projectId,
          });
          isUnauthorizedUsageWaived = true;
        }

        recordPlanReport(productType, "success");
        continue;
      }

      await plan.reportQuantityToBillingProvider(data.projectId, {
        authorization: authorization,
        beforeUsageWrite: data.beforeUsageWrite,
      });
      if (plan instanceof TelemetryMeteredPlan) {
        reportedAnyTelemetryPlan = true;
      }
      recordPlanReport(productType, "success");
    } catch (error) {
      recordPlanReport(productType, "error");
      logger.error(
        `${METERED_REPORT_JOB_NAME} Error while reporting ${productType} for project ${data.projectId.toString()}: ${error}`,
      );
    }
  }

  if (authorization?.liveAuthorization && reportedAnyTelemetryPlan) {
    try {
      await TelemetrySpendAlertService.evaluateAndNotify(data.projectId);
    } catch (error) {
      logger.warn(
        `${METERED_REPORT_JOB_NAME} Failed to evaluate telemetry spend alerts for project ${data.projectId.toString()}: ${error}`,
      );
    }
  }

  return true;
};

// The count of projects left, as this server's last run left it.
let lastProjectsLeft: { count: number; measuredAt: number } | null = null;

const readProjectsLeft: () => number | null = (): number | null => {
  if (
    !lastProjectsLeft ||
    Date.now() - lastProjectsLeft.measuredAt > PROJECTS_LEFT_REPORTED_FOR_MS
  ) {
    return null;
  }

  return lastProjectsLeft.count;
};

const recordPassEvent: (
  event: "started" | "finished",
  state: MeteredReportPassState,
) => void = (
  event: "started" | "finished",
  state: MeteredReportPassState,
): void => {
  try {
    if (
      typeof Telemetry.isMetricsEnabled !== "function" ||
      !Telemetry.isMetricsEnabled()
    ) {
      return;
    }

    AppMetrics.getBillingMeteredReportPassCounter().add(1, { event: event });

    if (event === "finished" && state.completedAt) {
      AppMetrics.getBillingMeteredReportPassDuration().record(
        Math.max(
          0,
          (state.completedAt.getTime() - state.startedAt.getTime()) / 1000,
        ),
      );
    }
  } catch {
    // Metrics must never stop a report.
  }
};

/*
 * Saves how far the pass got: in order, never more than one write at a
 * time, and never failing the run - a save that did not land only means the
 * next run reports a few projects again.
 */
class PassProgress {
  private saving: Promise<void> = Promise.resolve();

  private lastSavedAt: number;

  public constructor(
    private readonly state: MeteredReportPassState,
    private readonly store: MeteredReportPassStore,
    private readonly now: () => Date,
    private readonly saveEveryMs: number,
  ) {
    this.lastSavedAt = now().getTime();
  }

  // Every project up to `projectId` is done, `count` of them since the last.
  public reached(projectId: ObjectID, count: number): void {
    this.state.afterProjectId = projectId.toString();
    this.state.projectsReported += count;

    if (this.now().getTime() - this.lastSavedAt >= this.saveEveryMs) {
      void this.save();
    }
  }

  public save(): Promise<void> {
    this.lastSavedAt = this.now().getTime();

    const snapshot: MeteredReportPassState = { ...this.state };

    this.saving = this.saving.then(async (): Promise<void> => {
      try {
        await this.store.write(snapshot);
      } catch (err) {
        logger.warn(
          `${METERED_REPORT_JOB_NAME}: could not save how far the pass got; the next run may report a few projects again.`,
        );
        logger.warn(err);
      }
    });

    return this.saving;
  }
}

// How one page went.
interface PageResult {
  // Projects of the page, from its first, the pass moved past.
  reportedInOrder: number;
  // Projects of the page reported every plan of, in order or not.
  reported: number;
  // Projects of the page the pass moved past without visiting them.
  passedOver: number;
}

export default class MeteredReportPass {
  public static async run(
    options: MeteredReportPassRunOptions,
  ): Promise<MeteredReportPassRunSummary> {
    const now: () => Date =
      options.now ||
      ((): Date => {
        return OneUptimeDate.getCurrentDate();
      });
    const pageSize: number = options.pageSize || METERED_REPORT_PAGE_SIZE;
    const runStartedAt: Date = now();
    const runBudgetEndsAt: number =
      runStartedAt.getTime() +
      (options.runBudgetMs ?? METERED_REPORT_RUN_BUDGET_MS);

    try {
      AppMetrics.registerBillingMeteredReportPassGauge(readProjectsLeft);
    } catch {
      // Metrics must never stop a report.
    }

    let state: MeteredReportPassState | null;

    try {
      state = await options.store.read();
    } catch (err) {
      logger.error(
        `${METERED_REPORT_JOB_NAME}: could not read where the pass is; this run reports nothing, the next one tries again.`,
      );
      logger.error(err);

      return {
        outcome: "pass-unreadable",
        passStartedAt: null,
        startedNewPass: false,
        projectsReported: 0,
        projectsPassedOver: 0,
      };
    }

    let startedNewPass: boolean = false;

    if (!state || state.completedAt) {
      if (
        state &&
        !isNewPassDue({
          previous: state,
          now: runStartedAt,
          startPassWhenDone: options.startPassWhenDone,
        })
      ) {
        lastProjectsLeft = { count: 0, measuredAt: Date.now() };

        return {
          outcome: "nothing-due",
          passStartedAt: state.startedAt,
          startedNewPass: false,
          projectsReported: 0,
          projectsPassedOver: 0,
        };
      }

      state = {
        startedAt: runStartedAt,
        afterProjectId: null,
        completedAt: null,
        projectsReported: 0,
      };
      startedNewPass = true;
      recordPassEvent("started", state);
    }

    const progress: PassProgress = new PassProgress(
      state,
      options.store,
      now,
      options.saveEveryMs ?? METERED_REPORT_SAVE_EVERY_MS,
    );

    if (startedNewPass) {
      await progress.save();
    }

    // Whether the run may start another project.
    const mayStartProject: () => boolean = (): boolean => {
      return !options.mustStop() && now().getTime() < runBudgetEndsAt;
    };

    let projectsReported: number = 0;
    let projectsPassedOver: number = 0;
    let isPassFinished: boolean = false;

    try {
      while (true) {
        /*
         * Read before the run's time is checked: a run whose time ran out
         * just as it reported the last project still finds the pass done.
         */
        const page: Array<ObjectID> = await options.readProjectPage({
          afterProjectId: state.afterProjectId,
          limit: pageSize,
        });

        if (page.length === 0) {
          isPassFinished = true;
          break;
        }

        if (!mayStartProject()) {
          break;
        }

        const pageResult: PageResult = await MeteredReportPass.reportPage({
          page: page,
          options: options,
          mayStartProject: mayStartProject,
          progress: progress,
        });

        projectsReported += pageResult.reported;
        projectsPassedOver += pageResult.passedOver;

        if (pageResult.reportedInOrder < page.length) {
          break;
        }

        if (page.length < pageSize) {
          isPassFinished = true;
          break;
        }
      }

      if (isPassFinished) {
        state.completedAt = now();
        recordPassEvent("finished", state);
      }
    } finally {
      // How far it got, even when a page could not be read.
      await progress.save();
    }

    await MeteredReportPass.measureProjectsLeft({
      options: options,
      state: state,
    });

    logger.debug(
      `${METERED_REPORT_JOB_NAME}: ${projectsReported} project(s) reported this run and ${projectsPassedOver} passed over with nothing to report, ${state.projectsReported} reported in the pass started ${state.startedAt.toISOString()}${
        isPassFinished
          ? ", which is done"
          : `; the next run carries on after project ${state.afterProjectId || "(none yet)"}`
      }.`,
    );

    return {
      outcome: isPassFinished ? "pass-finished" : "stopped",
      passStartedAt: state.startedAt,
      startedNewPass: startedNewPass,
      projectsReported: projectsReported,
      projectsPassedOver: projectsPassedOver,
    };
  }

  /*
   * Reports the projects of one page that have something to report,
   * `options.concurrency` at a time, and moves the pass past each project
   * once it and every project before it in the page are done. A project
   * passed over is done from the start. No project starts once the run may
   * start no more; the ones in flight finish, unless the run is made to
   * stop.
   */
  private static async reportPage(data: {
    page: Array<ObjectID>;
    options: MeteredReportPassRunOptions;
    mayStartProject: () => boolean;
    progress: PassProgress;
  }): Promise<PageResult> {
    const page: Array<ObjectID> = data.page;
    const toVisit: ReadonlySet<string> | null =
      await MeteredReportPass.selectProjectsToVisit({
        page: page,
        options: data.options,
      });
    const isPassedOver: Array<boolean> = page.map(
      (projectId: ObjectID): boolean => {
        return (
          toVisit !== null && !toVisit.has(projectId.toString().toLowerCase())
        );
      },
    );
    const isDone: Array<boolean> = [...isPassedOver];
    const toReport: Array<number> = [];

    for (let index: number = 0; index < page.length; index++) {
      if (!isPassedOver[index]) {
        toReport.push(index);
      }
    }

    let next: number = 0;
    let reportedInOrder: number = 0;
    let reported: number = 0;
    let wasStopped: boolean = false;

    /*
     * Moves the pass past every project done in order, counting the ones it
     * reported: a project passed over was not.
     */
    const moveOn: () => void = (): void => {
      const reportedBefore: number = reportedInOrder;
      let reportedPassed: number = 0;

      while (reportedInOrder < page.length && isDone[reportedInOrder]) {
        if (!isPassedOver[reportedInOrder]) {
          reportedPassed++;
        }

        reportedInOrder++;
      }

      if (reportedInOrder > reportedBefore) {
        data.progress.reached(page[reportedInOrder - 1]!, reportedPassed);
      }
    };

    // The projects passed over at the head of the page.
    moveOn();

    const worker: () => Promise<void> = async (): Promise<void> => {
      while (!wasStopped && next < toReport.length && data.mayStartProject()) {
        const index: number = toReport[next++]!;
        const projectId: ObjectID = page[index]!;

        let isFinished: boolean;

        try {
          isFinished = await data.options.reportProject({
            projectId: projectId,
            shouldStop: data.options.mustStop,
          });
        } catch (err) {
          /*
           * Each plan is reported on its own and its failures logged, so
           * this is not a plan failing. Counted as done all the same: a
           * project that always throws must not hold the pass on it.
           */
          logger.error(
            `${METERED_REPORT_JOB_NAME}: reporting project ${projectId.toString()} failed: ${err}`,
          );
          isFinished = true;
        }

        if (!isFinished) {
          wasStopped = true;
          return;
        }

        isDone[index] = true;
        reported++;
        moveOn();
      }
    };

    const workers: Array<Promise<void>> = [];
    const workerCount: number = Math.min(
      Math.max(1, Math.floor(data.options.concurrency)),
      toReport.length,
    );

    for (let count: number = 0; count < workerCount; count++) {
      workers.push(worker());
    }

    await Promise.all(workers);

    // Only those the pass moved past: the rest are read again next run.
    let passedOver: number = 0;

    for (let index: number = 0; index < reportedInOrder; index++) {
      if (isPassedOver[index]) {
        passedOver++;
      }
    }

    return {
      reportedInOrder: reportedInOrder,
      reported: reported,
      passedOver: passedOver,
    };
  }

  /*
   * Which projects of a page to visit, or null to visit them all: when the
   * run has no selection, or it could not be read.
   */
  private static async selectProjectsToVisit(data: {
    page: Array<ObjectID>;
    options: MeteredReportPassRunOptions;
  }): Promise<ReadonlySet<string> | null> {
    if (!data.options.selectProjectsToVisit) {
      return null;
    }

    try {
      const selected: ReadonlySet<string> =
        await data.options.selectProjectsToVisit(data.page);

      // In lower case, as the page's ids are looked up in it.
      return new Set(
        Array.from(selected, (projectId: string): string => {
          return projectId.toLowerCase();
        }),
      );
    } catch (err) {
      logger.warn(
        `${METERED_REPORT_JOB_NAME}: could not read which projects of the page have something to report, so every one of them is visited.`,
      );
      logger.warn(err);

      return null;
    }
  }

  private static async measureProjectsLeft(data: {
    options: MeteredReportPassRunOptions;
    state: MeteredReportPassState;
  }): Promise<void> {
    if (data.state.completedAt) {
      lastProjectsLeft = { count: 0, measuredAt: Date.now() };
      return;
    }

    if (!data.options.countProjectsLeft) {
      return;
    }

    try {
      lastProjectsLeft = {
        count: await data.options.countProjectsLeft(data.state.afterProjectId),
        measuredAt: Date.now(),
      };
    } catch (err) {
      logger.debug(
        `${METERED_REPORT_JOB_NAME}: could not count the projects left: ${err}`,
      );
    }
  }

  // For tests: what the projects-left gauge would observe now.
  public static readProjectsLeftForTests(): number | null {
    return readProjectsLeft();
  }

  public static resetProjectsLeftForTests(): void {
    lastProjectsLeft = null;
  }
}
