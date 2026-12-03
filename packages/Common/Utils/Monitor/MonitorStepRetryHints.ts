import FilterCondition from "../../Types/Filter/FilterCondition";
import {
  CheckOn,
  CriteriaFilter,
  FilterType,
} from "../../Types/Monitor/CriteriaFilter";
import MonitorCriteriaInstance, {
  MonitorCriteriaInstanceType,
} from "../../Types/Monitor/MonitorCriteriaInstance";
import type MonitorStep from "../../Types/Monitor/MonitorStep";
import StatusCodeRanges, {
  StatusCodeRange,
} from "../../Types/Monitor/StatusCodeRanges";
import ObjectID from "../../Types/ObjectID";

/*
 * WHAT A WEBSITE OR API STEP'S CRITERIA SAY ABOUT RETRYING ITS CHECK (#12305).
 *
 * A probe tries an answer with an error status (400-599) again, and one
 * slower than ten seconds, before it reports it: a blip must not open an
 * incident. It never sees the criteria (ClaimedMonitor
 * .stripCriteriaForProbe), so it tried every one again: a monitor whose
 * healthy answer is a 401 (a page behind a login) or a 404 (an address that
 * must stay gone) sent HEAD and GET four times on every check - eight
 * requests and three seconds of pauses - and a slow endpoint was asked four
 * times whether or not anything reads its response time. During an outage
 * that is eight times the load on the struggling service, from every probe.
 *
 * So the server works these out from the criteria before it takes them out,
 * and hands them to the probe with the step:
 *
 *   - the error statuses the criteria take as healthy: an answer with one is
 *     the answer the check is for, and is not tried again;
 *   - whether a criteria reads the response time: when none does, a slow
 *     answer is reported as it came instead of asked for again.
 *
 * A status is healthy when an answer with it can only meet criteria that
 * open no incident or alert and either change no status or put the monitor
 * in its default status - the operational status a monitor starts in, and
 * goes to when no criteria matches. Worked out as MonitorCriteriaEvaluator
 * evaluates them: in their order, the ones switched off left out. Only what
 * the answer's status alone decides is read of a filter - its status
 * compared with a number, whether the check got an answer (Is Online: it
 * did), whether it timed out (it did not); whether any other filter is met
 * (the body, a header, the response time, an expression, a filter judged
 * over a window of checks) is not known. So a status is not healthy when a
 * criteria that may be met by an answer with it would open something or set
 * another status. A criteria judged only at some hours may not be judged at
 * all; one that recovers on a condition of its own (#10355) keeps acting
 * until that is met, whatever the answer - with one of those no status is
 * taken as healthy, and neither is any without a default status.
 */

// A filter's judgement of an answer with a status, as far as the status decides it.
export enum StatusFilterJudgement {
  Met = "met",
  NotMet = "not-met",
  NotKnown = "not-known",
}

// Whether a criteria is met by an answer with a status: never, always, or it depends.
enum CriteriaMatch {
  Never = "never",
  Always = "always",
  Maybe = "maybe",
}

export interface StepRetryHints {
  // The error statuses (400-599) the criteria take as healthy, as ranges.
  healthyErrorStatusCodes: Array<StatusCodeRange>;
  // Whether a success answer (200-399) can be healthy too.
  successCanBeHealthy: boolean;
  // Whether a criteria reads the response time.
  readsResponseTime: boolean;
}

const LOWEST_SUCCESS_STATUS_CODE: number = 200;
const LOWEST_ERROR_STATUS_CODE: number = 400;
const HIGHEST_ERROR_STATUS_CODE: number = 599;

export default class MonitorStepRetryHints {
  public static of(data: {
    monitorStep: MonitorStep;
    // The monitor's default status (MonitorSteps.defaultMonitorStatusId).
    defaultMonitorStatusId: ObjectID | string | null | undefined;
  }): StepRetryHints {
    const criteria: Array<MonitorCriteriaInstanceType> =
      MonitorStepRetryHints.getJudgedCriteria(data.monitorStep);
    const defaultStatusId: string | undefined = MonitorStepRetryHints.idOf(
      data.defaultMonitorStatusId,
    );

    const hints: StepRetryHints = {
      healthyErrorStatusCodes: [],
      successCanBeHealthy: false,
      readsResponseTime: MonitorStepRetryHints.readsResponseTime(
        data.monitorStep,
      ),
    };

    if (
      !defaultStatusId ||
      criteria.some((instance: MonitorCriteriaInstanceType): boolean => {
        return MonitorCriteriaInstance.hasRecoveryCondition(instance);
      })
    ) {
      return hints;
    }

    for (
      let statusCode: number = LOWEST_SUCCESS_STATUS_CODE;
      statusCode < LOWEST_ERROR_STATUS_CODE;
      statusCode++
    ) {
      if (
        MonitorStepRetryHints.isHealthy({
          criteria,
          defaultStatusId,
          statusCode,
        })
      ) {
        hints.successCanBeHealthy = true;
        break;
      }
    }

    const healthyErrorStatusCodes: Array<number> = [];

    for (
      let statusCode: number = LOWEST_ERROR_STATUS_CODE;
      statusCode <= HIGHEST_ERROR_STATUS_CODE;
      statusCode++
    ) {
      if (
        MonitorStepRetryHints.isHealthy({
          criteria,
          defaultStatusId,
          statusCode,
        })
      ) {
        healthyErrorStatusCodes.push(statusCode);
      }
    }

    hints.healthyErrorStatusCodes = StatusCodeRanges.fromCodes(
      healthyErrorStatusCodes,
    );

    return hints;
  }

  /*
   * Whether the criteria take only error answers as healthy: some status
   * from 400 to 599, and none from 200 to 399 - a page behind a login, an
   * address that must stay gone. A Website check of such a step asks with
   * GET, not HEAD (ClaimedMonitor.computeUseHeadRequest): HEAD's error
   * answer would be asked again with GET on every check, and only GET's
   * answer is the one the criteria were written for.
   */
  public static expectsErrorStatus(hints: StepRetryHints): boolean {
    return (
      hints.healthyErrorStatusCodes.length > 0 && !hints.successCanBeHealthy
    );
  }

  /*
   * Whether any criteria that is judged reads the response time: a
   * Response Time filter, or an expression, which can read anything -
   * among its filters or its recovery condition.
   */
  public static readsResponseTime(monitorStep: MonitorStep): boolean {
    return MonitorStepRetryHints.getJudgedCriteria(monitorStep).some(
      (instance: MonitorCriteriaInstanceType): boolean => {
        return [
          ...(instance.filters || []),
          ...(instance.recoveryFilters || []),
        ].some((filter: CriteriaFilter | undefined): boolean => {
          return (
            filter?.checkOn === CheckOn.ResponseTime ||
            filter?.checkOn === CheckOn.JavaScriptExpression
          );
        });
      },
    );
  }

  /*
   * How an answer with this status meets a filter, as far as its status
   * decides it: what the server's own judgement of the filter
   * (APIRequestCriteria) comes to for any such answer, or not known. A
   * probe reports any answer as online and not timed out.
   */
  public static judgeFilter(
    filter: CriteriaFilter | undefined,
    statusCode: number,
  ): StatusFilterJudgement {
    if (!filter || filter.evaluateOverTime) {
      return StatusFilterJudgement.NotKnown;
    }

    if (filter.checkOn === CheckOn.IsOnline) {
      return MonitorStepRetryHints.judgeBoolean(filter, true);
    }

    if (filter.checkOn === CheckOn.IsRequestTimeout) {
      return MonitorStepRetryHints.judgeBoolean(filter, false);
    }

    if (filter.checkOn !== CheckOn.ResponseStatusCode) {
      return StatusFilterJudgement.NotKnown;
    }

    const threshold: number | null = MonitorStepRetryHints.thresholdOf(
      filter.value,
    );

    if (threshold === null) {
      return StatusFilterJudgement.NotKnown;
    }

    let isMet: boolean;

    switch (filter.filterType) {
      case FilterType.EqualTo:
        isMet = statusCode === threshold;
        break;
      case FilterType.NotEqualTo:
        isMet = statusCode !== threshold;
        break;
      case FilterType.GreaterThan:
        isMet = statusCode > threshold;
        break;
      case FilterType.LessThan:
        isMet = statusCode < threshold;
        break;
      case FilterType.GreaterThanOrEqualTo:
        isMet = statusCode >= threshold;
        break;
      case FilterType.LessThanOrEqualTo:
        isMet = statusCode <= threshold;
        break;
      default:
        return StatusFilterJudgement.NotKnown;
    }

    return isMet ? StatusFilterJudgement.Met : StatusFilterJudgement.NotMet;
  }

  /*
   * Whether an answer with this status can only meet criteria that open
   * nothing and leave the monitor in its default status. The first criteria
   * met acts; when it changes no status, the ones after it that do are
   * judged for the status until one is met (#11238); when none is, the
   * monitor goes to its default status.
   */
  private static isHealthy(data: {
    criteria: Array<MonitorCriteriaInstanceType>;
    defaultStatusId: string;
    statusCode: number;
  }): boolean {
    for (const instance of data.criteria) {
      const match: CriteriaMatch = MonitorStepRetryHints.matchOf(
        instance,
        data.statusCode,
      );

      if (match === CriteriaMatch.Never) {
        continue;
      }

      if (MonitorCriteriaInstance.opensRecords(instance)) {
        return false;
      }

      if (MonitorCriteriaInstance.changesMonitorStatus(instance)) {
        if (
          MonitorStepRetryHints.idOf(instance.monitorStatusId) !==
          data.defaultStatusId
        ) {
          return false;
        }

        if (match === CriteriaMatch.Always) {
          return true;
        }
      }
    }

    return true;
  }

  /*
   * Whether a criteria is met by an answer with this status: as
   * MonitorCriteriaEvaluator combines its filters - every one under All
   * (and none is never), one under Any.
   */
  private static matchOf(
    instance: MonitorCriteriaInstanceType,
    statusCode: number,
  ): CriteriaMatch {
    const filters: Array<CriteriaFilter> = instance.filters || [];

    if (filters.length === 0) {
      return CriteriaMatch.Never;
    }

    const judgements: Array<StatusFilterJudgement> = filters.map(
      (filter: CriteriaFilter): StatusFilterJudgement => {
        return MonitorStepRetryHints.judgeFilter(filter, statusCode);
      },
    );
    const someAre: (judgement: StatusFilterJudgement) => boolean = (
      judgement: StatusFilterJudgement,
    ): boolean => {
      return judgements.includes(judgement);
    };

    let match: CriteriaMatch;
    const condition: FilterCondition =
      instance.filterCondition || FilterCondition.All;

    if (condition === FilterCondition.All) {
      match = someAre(StatusFilterJudgement.NotMet)
        ? CriteriaMatch.Never
        : someAre(StatusFilterJudgement.NotKnown)
          ? CriteriaMatch.Maybe
          : CriteriaMatch.Always;
    } else if (condition === FilterCondition.Any) {
      match = someAre(StatusFilterJudgement.Met)
        ? CriteriaMatch.Always
        : someAre(StatusFilterJudgement.NotKnown)
          ? CriteriaMatch.Maybe
          : CriteriaMatch.Never;
    } else {
      match = CriteriaMatch.Maybe;
    }

    // Outside its active hours it is not judged at all.
    if (
      match === CriteriaMatch.Always &&
      MonitorCriteriaInstance.hasActiveHours(instance)
    ) {
      return CriteriaMatch.Maybe;
    }

    return match;
  }

  private static judgeBoolean(
    filter: CriteriaFilter,
    value: boolean,
  ): StatusFilterJudgement {
    if (filter.filterType === FilterType.True) {
      return value ? StatusFilterJudgement.Met : StatusFilterJudgement.NotMet;
    }

    if (filter.filterType === FilterType.False) {
      return value ? StatusFilterJudgement.NotMet : StatusFilterJudgement.Met;
    }

    return StatusFilterJudgement.NotKnown;
  }

  /*
   * A filter's number as the server reads it (CompareCriteria
   * .convertToNumber): a number as it is, text by parseInt, anything else -
   * and text that does not start with a number - none.
   */
  private static thresholdOf(value: unknown): number | null {
    let threshold: unknown = value;

    if (typeof threshold === "string") {
      threshold = parseInt(threshold);
    }

    if (typeof threshold !== "number" || Number.isNaN(threshold)) {
      return null;
    }

    return threshold;
  }

  // The criteria the evaluator judges, in their order: the ones switched on.
  private static getJudgedCriteria(
    monitorStep: MonitorStep,
  ): Array<MonitorCriteriaInstanceType> {
    const criteria: Array<MonitorCriteriaInstanceType> = [];

    for (const instance of monitorStep.data?.monitorCriteria?.data
      ?.monitorCriteriaInstanceArray || []) {
      if (instance?.data && instance.data.isEnabled !== false) {
        criteria.push(instance.data);
      }
    }

    return criteria;
  }

  private static idOf(value: unknown): string | undefined {
    if (value === null || value === undefined) {
      return undefined;
    }

    const id: string = String(value).trim().toLowerCase();

    return id ? id : undefined;
  }
}
