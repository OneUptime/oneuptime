import { DataCheckRunStatus } from "./DataCheckType";

/*
 * WHAT NEEDS SOMEONE IN DATA OBSERVABILITY, WORST FIRST.
 *
 * The Overview opens on the state of the project's data: what is broken,
 * late or drifting now, whether anyone has been told, and who owns it. Each
 * thing is one item of one of these kinds, told in this order - what leaves
 * the most unknown, and what people were promised, before what is merely
 * late:
 *
 *  1. a database that could not be read: none of its tables is watched
 *     until it is;
 *  2. a pipeline whose last run failed: what it writes is stale, or wrong;
 *  3. a pipeline its circuit breaker stopped (#6548): a table it reads
 *     failed a check or is late, so what it writes waits until that is put
 *     right - told of instead of its failed or late run, which the stop
 *     explains;
 *  4. a check whose alert is open: the data says what it should not;
 *  5. a reconciliation whose two sides differ by more than their tolerance;
 *  6. a data product past what its consumers were promised;
 *  7. a table well past its usual rhythm without a change;
 *  8. a pipeline that has not started when it usually has;
 *  9. a check, or a reconciliation, that could not run: its query failed,
 *     so nothing is known of what it tests.
 *
 * Within a kind, what has been so for longest comes first. Kept free of the
 * server, so the Dashboard and the tests read the same order.
 */

export enum DataAttentionKind {
  CollectionFailed = "Collection Failed",
  PipelineFailed = "Pipeline Failed",
  PipelineStopped = "Pipeline Stopped",
  CheckFailing = "Check Failing",
  ReconciliationDrifted = "Reconciliation Drifted",
  DataProductLate = "Data Product Late",
  TableLate = "Table Late",
  PipelineLate = "Pipeline Late",
  CheckCouldNotRun = "Check Could Not Run",
  ReconciliationCouldNotRun = "Reconciliation Could Not Run",
}

export const DATA_ATTENTION_KIND_ORDER: ReadonlyArray<DataAttentionKind> = [
  DataAttentionKind.CollectionFailed,
  DataAttentionKind.PipelineFailed,
  DataAttentionKind.PipelineStopped,
  DataAttentionKind.CheckFailing,
  DataAttentionKind.ReconciliationDrifted,
  DataAttentionKind.DataProductLate,
  DataAttentionKind.TableLate,
  DataAttentionKind.PipelineLate,
  DataAttentionKind.CheckCouldNotRun,
  DataAttentionKind.ReconciliationCouldNotRun,
];

// The most items the Overview lists; the count says how many there are in all.
export const MAX_DATA_ATTENTION_ITEMS: number = 20;

// An open alert about the item: someone has been told.
export interface DataAttentionAlert {
  alertId: string;
  // As the alert is numbered, such as "ALT-12"; null for an alert without one.
  number: string | null;
  title: string;
}

/*
 * That somebody dismissed the item: it is left out of what needs someone,
 * for everyone in the project, while the same problem goes on. One that is
 * put right and happens again is told of again.
 */
export interface DataAttentionDismissal {
  // When, ISO 8601.
  at: string;
  // Their name; null once their account is gone.
  by: string | null;
}

export interface DataAttentionItem {
  /*
   * What a dismissal names it by; left out by a server from before items
   * could be dismissed.
   */
  id?: string | null | undefined;
  kind: DataAttentionKind;
  // What it is about, by name: a table, a pipeline, a check, a database.
  name: string;
  // Where it lives: the database of a table, the table a check reads.
  where: string | null;
  // The project's own words about it, such as a failed run's error: shown as text.
  message: string | null;
  // How long a late one has been late; 0 for every other.
  overdueBySeconds: number;
  // Since when it has been so, ISO 8601; null when that is not known.
  since: string | null;
  // The record it is about, to open: the ones that apply are set.
  dataStoreId: string | null;
  dataAssetId: string | null;
  dataPipelineId: string | null;
  dataCheckId: string | null;
  dataProductId: string | null;
  dataReconciliationId: string | null;
  // The open alert about it that its reader may see; null when none is open.
  alert: DataAttentionAlert | null;
  // Who dismissed it, and when; null while nobody has.
  dismissal?: DataAttentionDismissal | null | undefined;
}

/*
 * WHAT AN ITEM'S OWNERS OWN: its table - a late table, a check's table - its
 * pipeline (#6551), or its data product, as "asset:<id>", "pipeline:<id>" or
 * "product:<id>". Null for what nothing owns here: a database, a
 * reconciliation. The Overview's rows and the Issues page's owner filter
 * read the same answer.
 */
export function getDataAttentionOwnerKey(
  item: Pick<
    DataAttentionItem,
    "dataProductId" | "dataPipelineId" | "dataAssetId"
  >,
): string | null {
  if (item.dataProductId) {
    return `product:${item.dataProductId}`;
  }

  if (item.dataPipelineId) {
    return `pipeline:${item.dataPipelineId}`;
  }

  return item.dataAssetId ? `asset:${item.dataAssetId}` : null;
}

function rankOf(kind: DataAttentionKind): number {
  const rank: number = DATA_ATTENTION_KIND_ORDER.indexOf(kind);

  return rank === -1 ? DATA_ATTENTION_KIND_ORDER.length : rank;
}

function sinceOf(item: DataAttentionItem): number {
  const time: number = item.since ? new Date(item.since).getTime() : NaN;

  return Number.isFinite(time) ? time : Number.MAX_SAFE_INTEGER;
}

// Worst first: by kind, then the most overdue, then what has been so longest, then by name.
export function sortDataAttentionItems(
  items: Array<DataAttentionItem>,
): Array<DataAttentionItem> {
  return [...items].sort(
    (a: DataAttentionItem, b: DataAttentionItem): number => {
      return (
        rankOf(a.kind) - rankOf(b.kind) ||
        b.overdueBySeconds - a.overdueBySeconds ||
        sinceOf(a) - sinceOf(b) ||
        a.name.localeCompare(b.name)
      );
    },
  );
}

// How a check stands now, in a word.
export enum DataCheckHealth {
  // Its alert is open: the data broke what the check says.
  Failing = "Failing",
  // Its query failed last time, so nothing is known of what it tests.
  CouldNotRun = "Could Not Run",
  // It ran, and its alert is not open.
  Passing = "Passing",
  // It ran, and has no alert to say whether what it found is wrong.
  NoAlert = "No Alert",
  // It has not run yet.
  Waiting = "Waiting",
  // Turned off: it does not run.
  Off = "Off",
}

/*
 * What a dbt test's check holds of its last result (Server's DbtIngest):
 * dbt runs the test and decides, so "Failed" is the data failing it, and
 * "Errored" the test not running - where a check of OneUptime's own says
 * "Failed" when its query could not run.
 */
export const DBT_TEST_FAILED_STATUS: string = "Failed";
export const DBT_TEST_ERRORED_STATUS: string = "Errored";

export function getDataCheckHealth(data: {
  isEnabled: boolean | undefined | null;
  lastRunAt: Date | string | undefined | null;
  lastRunStatus: string | undefined | null;
  // A dbt test's result is dbt's verdict, with or without an alert.
  isDbtTest?: boolean | undefined;
  hasAlert: boolean;
  hasOpenAlert: boolean;
}): DataCheckHealth {
  if (data.isEnabled === false) {
    return DataCheckHealth.Off;
  }

  // An open alert is the check failing, whatever its last run: someone is told.
  if (data.hasOpenAlert) {
    return DataCheckHealth.Failing;
  }

  if (data.isDbtTest) {
    if (data.lastRunStatus === DBT_TEST_FAILED_STATUS) {
      return DataCheckHealth.Failing;
    }

    if (data.lastRunStatus === DBT_TEST_ERRORED_STATUS) {
      return DataCheckHealth.CouldNotRun;
    }

    return data.lastRunAt ? DataCheckHealth.Passing : DataCheckHealth.Waiting;
  }

  if (data.lastRunStatus === DataCheckRunStatus.Failed) {
    return DataCheckHealth.CouldNotRun;
  }

  if (!data.lastRunAt) {
    return DataCheckHealth.Waiting;
  }

  return data.hasAlert ? DataCheckHealth.Passing : DataCheckHealth.NoAlert;
}

// What a check's status answer holds, per check (DataObservabilityApiTypes' checkHealth route).
export interface DataCheckHealthAnswer {
  health: DataCheckHealth;
  alert: DataAttentionAlert | null;
}

/*
 * THE ORDER CHECKS ARE LISTED IN, WORST FIRST: failing, could not run, then
 * passing, then the checks with nothing to say yet - no alert to judge by,
 * not run yet, turned off.
 *
 * Kept on the check with its health (DataCheck.health and healthRank), so
 * Checks sorts and filters on the server: a failing check is on the first
 * page, never on the third.
 */
export const DATA_CHECK_HEALTH_ORDER: ReadonlyArray<DataCheckHealth> = [
  DataCheckHealth.Failing,
  DataCheckHealth.CouldNotRun,
  DataCheckHealth.Passing,
  DataCheckHealth.NoAlert,
  DataCheckHealth.Waiting,
  DataCheckHealth.Off,
];

// A check's place in DATA_CHECK_HEALTH_ORDER: 0 for failing.
export function getDataCheckHealthRank(health: DataCheckHealth): number {
  const rank: number = DATA_CHECK_HEALTH_ORDER.indexOf(health);

  return rank === -1 ? DATA_CHECK_HEALTH_ORDER.length : rank;
}

// The checks the Overview counts as needing someone (CheckFailing, CheckCouldNotRun).
export const DATA_CHECK_HEALTHS_NEEDING_ATTENTION: ReadonlyArray<DataCheckHealth> =
  [DataCheckHealth.Failing, DataCheckHealth.CouldNotRun];

/*
 * The last run statuses that make a check need someone with no alert of
 * its own (getDataCheckHealth): a query of OneUptime's that failed - could
 * not run - and a dbt test that failed or errored.
 */
export const DATA_CHECK_RUN_STATUSES_NEEDING_ATTENTION: ReadonlyArray<string> =
  Array.from(
    new Set<string>([
      DataCheckRunStatus.Failed,
      DBT_TEST_FAILED_STATUS,
      DBT_TEST_ERRORED_STATUS,
    ]),
  );

/*
 * WHETHER A CHECK CAN NEED SOMEONE AT ALL (#12988): it has an alert - its
 * monitor, whose open alert makes it failing - or its last run failed or
 * errored. A check that has neither is passing, waiting or off, whoever
 * reads it, so a read of what needs someone reads the others alone. Every
 * check getDataCheckHealth calls failing or not able to run is one of
 * these (pinned by DataObservabilityAttention.test).
 */
export function canDataCheckNeedAttention(data: {
  hasAlert: boolean;
  lastRunStatus: string | undefined | null;
}): boolean {
  return (
    data.hasAlert ||
    (typeof data.lastRunStatus === "string" &&
      DATA_CHECK_RUN_STATUSES_NEEDING_ATTENTION.includes(data.lastRunStatus))
  );
}

export function isDataCheckHealth(value: unknown): value is DataCheckHealth {
  return (
    typeof value === "string" &&
    (Object.values(DataCheckHealth) as Array<string>).includes(value)
  );
}

/*
 * HOW FAR A PROJECT HAS SET DATA OBSERVABILITY UP.
 *
 * Connecting a database watches its tables, but nothing tells anyone about
 * them until alerts are on - and an alert is a monitor, one a person turns
 * on (it may be billed), so it is never made behind their back. Owners say
 * who hears; checks test what the data says; pipelines show what writes it.
 * The Overview lists these steps, each done or to do, until all are done or
 * someone hides them.
 */
export interface DataObservabilitySetup {
  // Watched databases, and how many have at least one alert on.
  storeCount: number;
  storesWithAlertsCount: number;
  // The first watched database without an alert: where turning them on starts.
  firstStoreWithoutAlertsId: string | null;
  checkCount: number;
  pipelineCount: number;
  // The owners named on tables (people and teams), and owner rules: either names who hears.
  tableOwnerCount: number;
  ownerRuleCount: number;
}

export enum DataObservabilitySetupStep {
  Connect = "connect",
  Alerts = "alerts",
  Owners = "owners",
  Checks = "checks",
  Pipelines = "pipelines",
}

export interface DataObservabilitySetupStepState {
  step: DataObservabilitySetupStep;
  isDone: boolean;
}

export function getDataObservabilitySetupSteps(
  setup: DataObservabilitySetup,
): Array<DataObservabilitySetupStepState> {
  return [
    {
      step: DataObservabilitySetupStep.Connect,
      isDone: setup.storeCount > 0,
    },
    {
      step: DataObservabilitySetupStep.Alerts,
      isDone:
        setup.storeCount > 0 && setup.storesWithAlertsCount >= setup.storeCount,
    },
    {
      step: DataObservabilitySetupStep.Owners,
      isDone: setup.tableOwnerCount > 0 || setup.ownerRuleCount > 0,
    },
    {
      step: DataObservabilitySetupStep.Checks,
      isDone: setup.checkCount > 0,
    },
    {
      step: DataObservabilitySetupStep.Pipelines,
      isDone: setup.pipelineCount > 0,
    },
  ];
}

// A setup the Overview can read even from a server that sends none.
export const EMPTY_DATA_OBSERVABILITY_SETUP: DataObservabilitySetup = {
  storeCount: 0,
  storesWithAlertsCount: 0,
  firstStoreWithoutAlertsId: null,
  checkCount: 0,
  pipelineCount: 0,
  tableOwnerCount: 0,
  ownerRuleCount: 0,
};
