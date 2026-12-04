import { SLO_STATUSES_AT_RISK } from "../Slo/SloStatusSummaryTiles";
import DataObservabilityApi from "../DataObservability/DataObservabilityApi";
import {
  getSecurityCaseValues,
  SecurityCaseValueLists,
} from "../SecurityCase/SecurityCaseValues";
import AlertStateUtil from "../../Utils/AlertState";
import IncidentStateUtil from "../../Utils/IncidentState";
import ScheduledMaintenanceStateUtil from "../../Utils/ScheduledMaintenanceState";
import Includes from "Common/Types/BaseDatabase/Includes";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import OwnedBy, { OWNED_BY_QUERY_KEY } from "Common/Types/BaseDatabase/OwnedBy";
import Query from "Common/Types/BaseDatabase/Query";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "Common/UI/Utils/PermissionGate";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import DataSecurityIssue from "Common/Models/DatabaseModels/DataSecurityIssue";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import SecurityCase from "Common/Models/DatabaseModels/SecurityCase";
import SecurityPlaybookRun from "Common/Models/DatabaseModels/SecurityPlaybookRun";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import TelemetryException from "Common/Models/DatabaseModels/TelemetryException";
import NotOperationalMonitorQuery from "Common/Utils/Monitor/NotOperationalMonitorQuery";
import SecurityCaseStatuses from "Common/Utils/SecurityCase/SecurityCaseStatuses";
import AIInsightStatus from "Common/Types/AI/AIInsightStatus";
import { DataObservabilityIssuesResponse } from "Common/Types/DataObservability/DataObservabilityApiTypes";
import { DataAttentionItem } from "Common/Types/DataObservability/DataObservabilityAttention";
import DataSecurityIssueStatus from "Common/Types/DataSecurity/DataSecurityIssueStatus";
import ProductKey from "Common/Types/Product/ProductKey";
import SecurityPlaybookRunStatus from "Common/Types/SecurityPlaybook/SecurityPlaybookRunStatus";

/*
 * Everything Home's health card, stat strip and "Needs attention" list show,
 * read in ONE parallel batch.
 *
 * Each open-work list is a getList with a small limit: the API answers a list
 * with the rows AND the total that matches its query, so one request gives
 * the stat strip its number and the attention list its rows. Counting and
 * listing separately would ask the database the same question twice on every
 * Home visit.
 *
 * Only the incident, alert and maintenance lists need a state list before
 * their query can be scoped, so each of those fetches its own states (through
 * the ModelListCache the side menu and header share) and chains its list off
 * them. Nothing in fetchHomeOverview awaits a state list itself: the monitor
 * and SLO reads go out at once, next to those three chains, not behind them.
 *
 * Filtered by owner (#12701), each read of a kind with owners - incidents,
 * alerts, monitors, maintenance and SLOs - carries the Owner chip's filter,
 * and the server answers it inside that same query (OwnedBy): the same
 * requests, each narrowed to what the chip matches, and held to every
 * permission the unfiltered read is held to and to a read of the owner
 * tables. The filter only ever narrows a read; it never shows a record the
 * reader could not see without it.
 */

// How many rows of each kind the attention list shows before "View all".
export const HOME_ATTENTION_LIST_LIMIT: number = 5;

export interface HomeList<TModel> {
  // The first HOME_ATTENTION_LIST_LIMIT rows, most relevant first.
  items: Array<TModel>;
  // Every row that matches, however many were read.
  count: number;
}

export interface HomeProductAttentionSignals {
  openSecurityCases: HomeList<SecurityCase>;
  pendingSecurityApprovals: HomeList<SecurityPlaybookRun>;
  openDataSecurityIssues: HomeList<DataSecurityIssue>;
  openDataObservabilityIssues: HomeList<DataAttentionItem>;
  unresolvedExceptions: HomeList<TelemetryException>;
  newAiInsights: HomeList<AIInsight>;
}

/*
 * Products whose open work Home surfaces alongside incidents, alerts,
 * monitors and SLOs (#11668). Each is queried ONLY when the project uses it
 * and has neither hidden it nor switched it off on the server, so a simple
 * monitoring project pays zero extra queries.
 */
export const HOME_ATTENTION_SIGNAL_PRODUCTS: ReadonlyArray<ProductKey> = [
  ProductKey.SecurityEvents,
  ProductKey.DataSecurity,
  ProductKey.DataObservability,
  ProductKey.Exceptions,
  ProductKey.AIInsights,
];

export interface HomeOverviewData {
  activeIncidents: HomeList<Incident>;
  activeAlerts: HomeList<Alert>;
  notOperationalMonitors: HomeList<Monitor>;
  ongoingMaintenance: HomeList<ScheduledMaintenance>;
  slosNeedingAttention: HomeList<ServiceLevelObjective>;
  // Product-gated attention signals: populated only for active, visible products.
  openSecurityCases?: HomeList<SecurityCase> | undefined;
  pendingSecurityApprovals?: HomeList<SecurityPlaybookRun> | undefined;
  openDataSecurityIssues?: HomeList<DataSecurityIssue> | undefined;
  openDataObservabilityIssues?: HomeList<DataAttentionItem> | undefined;
  unresolvedExceptions?: HomeList<TelemetryException> | undefined;
  newAiInsights?: HomeList<AIInsight> | undefined;
  // Every monitor that is not archived: zero means none was created.
  totalMonitors: number;
  // Every SLO that is not archived: zero means none is set up.
  totalSlos: number;
}

// The numbers alone, which is all the health verdict and the strip read.
export interface HomeCounts {
  activeIncidents: number;
  activeAlerts: number;
  notOperationalMonitors: number;
  ongoingMaintenance: number;
  slosNeedingAttention: number;
  openSecurityCases?: number | undefined;
  pendingSecurityApprovals?: number | undefined;
  openDataSecurityIssues?: number | undefined;
  openDataObservabilityIssues?: number | undefined;
  unresolvedExceptions?: number | undefined;
  newAiInsights?: number | undefined;
  /*
   * Active/in-use products in this project (excluding hidden and server-off
   * products): >0 means the project is actively monitoring or observing
   * systems even when it has zero synthetic monitors (#11668).
   */
  activeProductsCount?: number | undefined;
  totalMonitors: number;
  totalSlos: number;
}

/*
 * The Owner chip's filter as a read's query adds it: under "owners", or
 * nothing when Home is not filtered. The same key every list's chip writes
 * (OwnerFacetQuery), so Home's numbers and the lists they open count one set
 * of records.
 */
export const getOwnedByQuery: <TModel extends BaseModel>(
  ownedBy: OwnedBy | null | undefined,
) => Query<TModel> = <TModel extends BaseModel>(
  ownedBy: OwnedBy | null | undefined,
): Query<TModel> => {
  if (!ownedBy) {
    return {} as Query<TModel>;
  }

  return { [OWNED_BY_QUERY_KEY]: ownedBy } as unknown as Query<TModel>;
};

type EmptyListFunction = <TModel>() => HomeList<TModel>;

const emptyList: EmptyListFunction = <TModel>(): HomeList<TModel> => {
  return { items: [], count: 0 };
};

type ToHomeListFunction = <TModel extends BaseModel>(
  result: ListResult<TModel>,
) => HomeList<TModel>;

const toHomeList: ToHomeListFunction = <TModel extends BaseModel>(
  result: ListResult<TModel>,
): HomeList<TModel> => {
  return {
    items: result.data,
    // A list without its total still says how many rows it holds.
    count: typeof result.count === "number" ? result.count : result.data.length,
  };
};

type IdsOfStatesFunction = (
  states: Array<{ id?: ObjectID | null | undefined }>,
) => Array<ObjectID>;

const idsOfStates: IdsOfStatesFunction = (
  states: Array<{ id?: ObjectID | null | undefined }>,
): Array<ObjectID> => {
  return states
    .map((state: { id?: ObjectID | null | undefined }) => {
      return state.id;
    })
    .filter((id: ObjectID | null | undefined): id is ObjectID => {
      return Boolean(id);
    });
};

/*
 * Open incidents: in a state above the project's resolved state. Newest
 * first, as the Active Incidents list sorts them.
 */
export const fetchActiveIncidents: (
  projectId: ObjectID,
  ownedBy?: OwnedBy | null,
) => Promise<HomeList<Incident>> = async (
  projectId: ObjectID,
  ownedBy: OwnedBy | null = null,
): Promise<HomeList<Incident>> => {
  const unresolvedIncidentStates: Array<IncidentState> =
    await IncidentStateUtil.getUnresolvedIncidentStates(projectId);

  // No open state, nothing open: no request.
  if (unresolvedIncidentStates.length === 0) {
    return emptyList<Incident>();
  }

  return toHomeList<Incident>(
    await ModelAPI.getList<Incident>({
      modelType: Incident,
      query: {
        projectId: projectId,
        currentIncidentStateId: new Includes(
          idsOfStates(unresolvedIncidentStates),
        ),
        ...getOwnedByQuery<Incident>(ownedBy),
      },
      select: {
        _id: true,
        title: true,
        incidentNumber: true,
        incidentNumberWithPrefix: true,
        isPrivate: true,
        declaredAt: true,
        createdAt: true,
        currentIncidentState: {
          _id: true,
          name: true,
          color: true,
        },
        incidentSeverity: {
          _id: true,
          name: true,
          color: true,
        },
      },
      sort: {
        createdAt: SortOrder.Descending,
      },
      limit: HOME_ATTENTION_LIST_LIMIT,
      skip: 0,
    }),
  );
};

// Open alerts, the same way: above the resolved state, newest first.
export const fetchActiveAlerts: (
  projectId: ObjectID,
  ownedBy?: OwnedBy | null,
) => Promise<HomeList<Alert>> = async (
  projectId: ObjectID,
  ownedBy: OwnedBy | null = null,
): Promise<HomeList<Alert>> => {
  const unresolvedAlertStates: Array<AlertState> =
    await AlertStateUtil.getUnresolvedAlertStates(projectId);

  if (unresolvedAlertStates.length === 0) {
    return emptyList<Alert>();
  }

  return toHomeList<Alert>(
    await ModelAPI.getList<Alert>({
      modelType: Alert,
      query: {
        projectId: projectId,
        currentAlertStateId: new Includes(idsOfStates(unresolvedAlertStates)),
        ...getOwnedByQuery<Alert>(ownedBy),
      },
      select: {
        _id: true,
        title: true,
        alertNumber: true,
        alertNumberWithPrefix: true,
        createdAt: true,
        currentAlertState: {
          _id: true,
          name: true,
          color: true,
        },
        alertSeverity: {
          _id: true,
          name: true,
          color: true,
        },
      },
      sort: {
        createdAt: SortOrder.Descending,
      },
      limit: HOME_ATTENTION_LIST_LIMIT,
      skip: 0,
    }),
  );
};

/*
 * Monitors whose current status is not operational, such as Degraded or
 * Offline. Archived monitors and monitors with monitoring turned off are
 * left out of this list and of the total: they are not checked, so a frozen
 * "Offline" is not a problem, and the Not Operational list these numbers
 * open leaves them out too (NotOperationalMonitorQuery).
 */
export const fetchNotOperationalMonitors: (
  projectId: ObjectID,
  ownedBy?: OwnedBy | null,
) => Promise<HomeList<Monitor>> = async (
  projectId: ObjectID,
  ownedBy: OwnedBy | null = null,
): Promise<HomeList<Monitor>> => {
  return toHomeList<Monitor>(
    await ModelAPI.getList<Monitor>({
      modelType: Monitor,
      query: {
        projectId: projectId,
        ...NotOperationalMonitorQuery.getQuery(projectId),
        ...getOwnedByQuery<Monitor>(ownedBy),
      },
      select: {
        _id: true,
        name: true,
        monitorType: true,
        currentMonitorStatus: {
          _id: true,
          name: true,
          color: true,
        },
      },
      sort: {
        name: SortOrder.Ascending,
      },
      limit: HOME_ATTENTION_LIST_LIMIT,
      skip: 0,
    }),
  );
};

/*
 * In progress: in the project's ongoing state, or in a state of its own
 * placed between Ongoing and Ended, such as "Verifying"
 * (Common/Utils/ScheduledMaintenanceStart) - the events the Ongoing list
 * shows. The state list comes through ModelListCache, the same read the
 * Scheduled Maintenance menu's Ongoing Events badge and that list make.
 */
export const fetchOngoingMaintenance: (
  projectId: ObjectID,
  ownedBy?: OwnedBy | null,
) => Promise<HomeList<ScheduledMaintenance>> = async (
  projectId: ObjectID,
  ownedBy: OwnedBy | null = null,
): Promise<HomeList<ScheduledMaintenance>> => {
  const inProgressStates: Array<ScheduledMaintenanceState> =
    await ScheduledMaintenanceStateUtil.getInProgressScheduledMaintenanceStates(
      projectId,
    );

  if (inProgressStates.length === 0) {
    return emptyList<ScheduledMaintenance>();
  }

  return toHomeList<ScheduledMaintenance>(
    await ModelAPI.getList<ScheduledMaintenance>({
      modelType: ScheduledMaintenance,
      query: {
        projectId: projectId,
        currentScheduledMaintenanceStateId: new Includes(
          idsOfStates(inProgressStates),
        ),
        ...getOwnedByQuery<ScheduledMaintenance>(ownedBy),
      },
      select: {
        _id: true,
        title: true,
        startsAt: true,
        endsAt: true,
        currentScheduledMaintenanceState: {
          _id: true,
          name: true,
          color: true,
        },
      },
      sort: {
        startsAt: SortOrder.Ascending,
      },
      limit: HOME_ATTENTION_LIST_LIMIT,
      skip: 0,
    }),
  );
};

/*
 * At Risk and Budget Exhausted are the two statuses that mean a reliability
 * target is in trouble (SLO_STATUSES_AT_RISK). Misconfigured and Paused are
 * deliberately excluded: they are a setup problem, not a burning budget, and
 * mixing them in would make the number impossible to act on.
 *
 * Disabled and archived SLOs are left out: the worker no longer evaluates
 * them, so their status is frozen at the moment they were switched off, and
 * the SLOs list does not show archived ones either. The least budget left
 * comes first. The number opens the SLOs list with the chips that show these
 * same SLOs (SloListFacetRoute), so the two read one set of statuses.
 */
export const fetchSlosNeedingAttention: (
  projectId: ObjectID,
  ownedBy?: OwnedBy | null,
) => Promise<HomeList<ServiceLevelObjective>> = async (
  projectId: ObjectID,
  ownedBy: OwnedBy | null = null,
): Promise<HomeList<ServiceLevelObjective>> => {
  return toHomeList<ServiceLevelObjective>(
    await ModelAPI.getList<ServiceLevelObjective>({
      modelType: ServiceLevelObjective,
      query: {
        projectId: projectId,
        isEnabled: true,
        isArchived: false,
        sloStatus: new Includes([...SLO_STATUSES_AT_RISK]),
        ...getOwnedByQuery<ServiceLevelObjective>(ownedBy),
      },
      select: {
        _id: true,
        name: true,
        sloStatus: true,
        targetPercentage: true,
        currentSliPercentage: true,
        errorBudgetRemainingPercentage: true,
      },
      sort: {
        errorBudgetRemainingPercentage: SortOrder.Ascending,
      },
      limit: HOME_ATTENTION_LIST_LIMIT,
      skip: 0,
    }),
  );
};

export const fetchOpenSecurityCases: (
  projectId: ObjectID,
) => Promise<HomeList<SecurityCase>> = async (
  projectId: ObjectID,
): Promise<HomeList<SecurityCase>> => {
  try {
    const values: SecurityCaseValueLists =
      await getSecurityCaseValues(projectId);
    const openStatusIds: Array<ObjectID> =
      SecurityCaseStatuses.getOpenStatusIds(values.statuses).map(
        (id: string): ObjectID => {
          return new ObjectID(id);
        },
      );

    if (openStatusIds.length === 0) {
      return emptyList<SecurityCase>();
    }

    return toHomeList<SecurityCase>(
      await ModelAPI.getList<SecurityCase>({
        modelType: SecurityCase,
        query: {
          projectId: projectId,
          securityCaseStatusId: new Includes(openStatusIds),
        },
        select: {
          _id: true,
          title: true,
          caseNumber: true,
          caseNumberWithPrefix: true,
          lastDetectedAt: true,
          createdAt: true,
          securityCaseStatus: {
            _id: true,
            name: true,
            color: true,
          },
          securityCasePriority: {
            _id: true,
            name: true,
            color: true,
          },
        },
        sort: {
          lastDetectedAt: SortOrder.Descending,
        },
        limit: HOME_ATTENTION_LIST_LIMIT,
        skip: 0,
      }),
    );
  } catch {
    return emptyList<SecurityCase>();
  }
};

export const fetchPendingSecurityApprovals: (
  projectId: ObjectID,
) => Promise<HomeList<SecurityPlaybookRun>> = async (
  projectId: ObjectID,
): Promise<HomeList<SecurityPlaybookRun>> => {
  try {
    return toHomeList<SecurityPlaybookRun>(
      await ModelAPI.getList<SecurityPlaybookRun>({
        modelType: SecurityPlaybookRun,
        query: {
          projectId: projectId,
          status: SecurityPlaybookRunStatus.WaitingForApproval,
        },
        select: PermissionGate.getSelectReadableThroughRelations(
          SecurityPlaybookRun,
          {
            _id: true,
            playbookName: true,
            securityCaseId: true,
            createdAt: true,
            securityCase: {
              _id: true,
              title: true,
              caseNumber: true,
              caseNumberWithPrefix: true,
            },
          },
        ),
        sort: {
          createdAt: SortOrder.Descending,
        },
        limit: HOME_ATTENTION_LIST_LIMIT,
        skip: 0,
      }),
    );
  } catch {
    return emptyList<SecurityPlaybookRun>();
  }
};

export const fetchOpenDataSecurityIssues: (
  projectId: ObjectID,
) => Promise<HomeList<DataSecurityIssue>> = async (
  projectId: ObjectID,
): Promise<HomeList<DataSecurityIssue>> => {
  try {
    return toHomeList<DataSecurityIssue>(
      await ModelAPI.getList<DataSecurityIssue>({
        modelType: DataSecurityIssue,
        query: {
          projectId: projectId,
          status: DataSecurityIssueStatus.Open,
        },
        select: {
          _id: true,
          title: true,
          severity: true,
          riskScore: true,
          lastDetectedAt: true,
          createdAt: true,
        },
        sort: {
          riskScore: SortOrder.Descending,
        },
        limit: HOME_ATTENTION_LIST_LIMIT,
        skip: 0,
      }),
    );
  } catch {
    return emptyList<DataSecurityIssue>();
  }
};

export const fetchOpenDataObservabilityIssues: () => Promise<
  HomeList<DataAttentionItem>
> = async (): Promise<HomeList<DataAttentionItem>> => {
  try {
    const response: DataObservabilityIssuesResponse =
      await DataObservabilityApi.getIssues({
        skip: 0,
        limit: HOME_ATTENTION_LIST_LIMIT,
      });

    return {
      items: response.items.slice(0, HOME_ATTENTION_LIST_LIMIT),
      count: response.totalCount,
    };
  } catch {
    return emptyList<DataAttentionItem>();
  }
};

export const fetchUnresolvedExceptions: (
  projectId: ObjectID,
) => Promise<HomeList<TelemetryException>> = async (
  projectId: ObjectID,
): Promise<HomeList<TelemetryException>> => {
  try {
    return toHomeList<TelemetryException>(
      await ModelAPI.getList<TelemetryException>({
        modelType: TelemetryException,
        query: {
          projectId: projectId,
          isResolved: false,
          isArchived: false,
          mergedIntoTelemetryExceptionId: new IsNull(),
        },
        select: {
          _id: true,
          exceptionType: true,
          message: true,
          occuranceCount: true,
          lastSeenAt: true,
          unhandled: true,
        },
        sort: {
          lastSeenAt: SortOrder.Descending,
        },
        limit: HOME_ATTENTION_LIST_LIMIT,
        skip: 0,
      }),
    );
  } catch {
    return emptyList<TelemetryException>();
  }
};

export const fetchNewAiInsights: (
  projectId: ObjectID,
) => Promise<HomeList<AIInsight>> = async (
  projectId: ObjectID,
): Promise<HomeList<AIInsight>> => {
  try {
    return toHomeList<AIInsight>(
      await ModelAPI.getList<AIInsight>({
        modelType: AIInsight,
        query: {
          projectId: projectId,
          status: new Includes([
            AIInsightStatus.ActionRequired,
            AIInsightStatus.Detected,
          ]),
        },
        select: {
          _id: true,
          title: true,
          severity: true,
          status: true,
          createdAt: true,
        },
        sort: {
          createdAt: SortOrder.Descending,
        },
        limit: HOME_ATTENTION_LIST_LIMIT,
        skip: 0,
      }),
    );
  } catch {
    return emptyList<AIInsight>();
  }
};

/*
 * Fetches product-gated attention signals in parallel for only the products in
 * `activeProducts`. Returns empty lists with zero network requests when none
 * of the signal products are active.
 */
export const fetchProductAttentionSignals: (
  projectId: ObjectID,
  activeProducts: ReadonlyArray<ProductKey>,
) => Promise<HomeProductAttentionSignals> = async (
  projectId: ObjectID,
  activeProducts: ReadonlyArray<ProductKey>,
): Promise<HomeProductAttentionSignals> => {
  const has: (product: ProductKey) => boolean = (
    product: ProductKey,
  ): boolean => {
    return activeProducts.includes(product);
  };

  const [
    openSecurityCases,
    pendingSecurityApprovals,
    openDataSecurityIssues,
    openDataObservabilityIssues,
    unresolvedExceptions,
    newAiInsights,
  ]: [
    HomeList<SecurityCase>,
    HomeList<SecurityPlaybookRun>,
    HomeList<DataSecurityIssue>,
    HomeList<DataAttentionItem>,
    HomeList<TelemetryException>,
    HomeList<AIInsight>,
  ] = await Promise.all([
    has(ProductKey.SecurityEvents)
      ? fetchOpenSecurityCases(projectId)
      : Promise.resolve(emptyList<SecurityCase>()),
    has(ProductKey.SecurityEvents)
      ? fetchPendingSecurityApprovals(projectId)
      : Promise.resolve(emptyList<SecurityPlaybookRun>()),
    has(ProductKey.DataSecurity)
      ? fetchOpenDataSecurityIssues(projectId)
      : Promise.resolve(emptyList<DataSecurityIssue>()),
    has(ProductKey.DataObservability)
      ? fetchOpenDataObservabilityIssues()
      : Promise.resolve(emptyList<DataAttentionItem>()),
    has(ProductKey.Exceptions)
      ? fetchUnresolvedExceptions(projectId)
      : Promise.resolve(emptyList<TelemetryException>()),
    has(ProductKey.AIInsights)
      ? fetchNewAiInsights(projectId)
      : Promise.resolve(emptyList<AIInsight>()),
  ]);

  return {
    openSecurityCases,
    pendingSecurityApprovals,
    openDataSecurityIssues,
    openDataObservabilityIssues,
    unresolvedExceptions,
    newAiInsights,
  };
};

/*
 * The two totals tell "nothing is wrong" apart from "nothing is set up", and
 * the headline counts the monitors that are operational. Every monitor that
 * is not archived. The project's, whoever owns them: they are never read
 * with the owner filter (#12701).
 */
export const fetchTotalMonitors: (projectId: ObjectID) => Promise<number> = (
  projectId: ObjectID,
): Promise<number> => {
  return ModelAPI.count<Monitor>({
    modelType: Monitor,
    query: {
      projectId: projectId,
      isArchived: false,
    },
  });
};

/*
 * Disabled SLOs still count as set up (they are paused by someone); archived
 * ones are gone from the SLOs list, so they do not.
 */
export const fetchTotalSlos: (projectId: ObjectID) => Promise<number> = (
  projectId: ObjectID,
): Promise<number> => {
  return ModelAPI.count<ServiceLevelObjective>({
    modelType: ServiceLevelObjective,
    query: {
      projectId: projectId,
      isArchived: false,
    },
  });
};

/*
 * The batch, for the whole project or - `ownedBy` - for what the Owner chip
 * matches (#12701). Filtered, the five kinds with owners are read narrowed
 * to it, and the products' own open work is not read at all: a security
 * case, a playbook run, a data issue, an exception and an AI insight have no
 * owners, so none of them is anyone's in particular. The two totals stay the
 * project's: they say whether the project has monitors and SLOs at all.
 */
export const fetchHomeOverview: (
  projectId: ObjectID,
  activeProducts?: ReadonlyArray<ProductKey>,
  ownedBy?: OwnedBy | null,
) => Promise<HomeOverviewData> = async (
  projectId: ObjectID,
  activeProducts: ReadonlyArray<ProductKey> = [],
  ownedBy: OwnedBy | null = null,
): Promise<HomeOverviewData> => {
  const [
    activeIncidents,
    activeAlerts,
    notOperationalMonitors,
    ongoingMaintenance,
    slosNeedingAttention,
    totalMonitors,
    totalSlos,
    productSignals,
  ]: [
    HomeList<Incident>,
    HomeList<Alert>,
    HomeList<Monitor>,
    HomeList<ScheduledMaintenance>,
    HomeList<ServiceLevelObjective>,
    number,
    number,
    HomeProductAttentionSignals,
  ] = await Promise.all([
    fetchActiveIncidents(projectId, ownedBy),
    fetchActiveAlerts(projectId, ownedBy),
    fetchNotOperationalMonitors(projectId, ownedBy),
    fetchOngoingMaintenance(projectId, ownedBy),
    fetchSlosNeedingAttention(projectId, ownedBy),
    /*
     * The two totals ride in the same batch, so a new project pays for them
     * in parallel, not in a second round trip.
     */
    fetchTotalMonitors(projectId),
    fetchTotalSlos(projectId),
    fetchProductAttentionSignals(projectId, ownedBy ? [] : activeProducts),
  ]);

  return {
    activeIncidents,
    activeAlerts,
    notOperationalMonitors,
    ongoingMaintenance,
    slosNeedingAttention,
    ...productSignals,
    totalMonitors,
    totalSlos,
  };
};

/*
 * What Home shows of the batch on this server (#7478): a product switched
 * off on it has no rows in Needs attention and no number in the headline -
 * its open incidents, its alerts, its monitors that are down, its SLOs at
 * risk, its maintenance in progress, and its product-gated signals - as the
 * stat strip leaves its cell out (OverviewStats). Its records are still read
 * and kept: nothing is deleted, and switched on again it shows them as
 * before. What a project has set up (its monitors and SLOs, counted) stays,
 * so Home never tells a project whose monitors still check that nothing is
 * monitored.
 */
export const getHomeOverviewOnServer: (
  data: HomeOverviewData,
  offProducts: ReadonlyArray<ProductKey>,
) => HomeOverviewData = (
  data: HomeOverviewData,
  offProducts: ReadonlyArray<ProductKey>,
): HomeOverviewData => {
  const isOff: (product: ProductKey) => boolean = (
    product: ProductKey,
  ): boolean => {
    return offProducts.includes(product);
  };

  return {
    ...data,
    activeIncidents: isOff(ProductKey.Incidents)
      ? emptyList<Incident>()
      : data.activeIncidents,
    activeAlerts: isOff(ProductKey.Alerts)
      ? emptyList<Alert>()
      : data.activeAlerts,
    notOperationalMonitors: isOff(ProductKey.Monitors)
      ? emptyList<Monitor>()
      : data.notOperationalMonitors,
    ongoingMaintenance: isOff(ProductKey.ScheduledMaintenance)
      ? emptyList<ScheduledMaintenance>()
      : data.ongoingMaintenance,
    slosNeedingAttention: isOff(ProductKey.Slos)
      ? emptyList<ServiceLevelObjective>()
      : data.slosNeedingAttention,
    openSecurityCases: isOff(ProductKey.SecurityEvents)
      ? emptyList<SecurityCase>()
      : data.openSecurityCases,
    pendingSecurityApprovals: isOff(ProductKey.SecurityEvents)
      ? emptyList<SecurityPlaybookRun>()
      : data.pendingSecurityApprovals,
    openDataSecurityIssues: isOff(ProductKey.DataSecurity)
      ? emptyList<DataSecurityIssue>()
      : data.openDataSecurityIssues,
    openDataObservabilityIssues: isOff(ProductKey.DataObservability)
      ? emptyList<DataAttentionItem>()
      : data.openDataObservabilityIssues,
    unresolvedExceptions: isOff(ProductKey.Exceptions)
      ? emptyList<TelemetryException>()
      : data.unresolvedExceptions,
    newAiInsights: isOff(ProductKey.AIInsights)
      ? emptyList<AIInsight>()
      : data.newAiInsights,
  };
};

export const getHomeCounts: (
  data: HomeOverviewData,
  activeProductsCount?: number,
) => HomeCounts = (
  data: HomeOverviewData,
  activeProductsCount?: number,
): HomeCounts => {
  return {
    activeIncidents: data.activeIncidents.count,
    activeAlerts: data.activeAlerts.count,
    notOperationalMonitors: data.notOperationalMonitors.count,
    ongoingMaintenance: data.ongoingMaintenance.count,
    slosNeedingAttention: data.slosNeedingAttention.count,
    openSecurityCases: data.openSecurityCases?.count || 0,
    pendingSecurityApprovals: data.pendingSecurityApprovals?.count || 0,
    openDataSecurityIssues: data.openDataSecurityIssues?.count || 0,
    openDataObservabilityIssues: data.openDataObservabilityIssues?.count || 0,
    unresolvedExceptions: data.unresolvedExceptions?.count || 0,
    newAiInsights: data.newAiInsights?.count || 0,
    ...(activeProductsCount !== undefined ? { activeProductsCount } : {}),
    totalMonitors: data.totalMonitors,
    totalSlos: data.totalSlos,
  };
};
