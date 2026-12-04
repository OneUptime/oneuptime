import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import logger from "../Utils/Logger";
import UserMiddleware from "../Middleware/UserAuthorization";
import ReadReplicaRouting from "../Infrastructure/Postgres/ReadReplicaRouting";
import AIInsightService from "../Services/AIInsightService";
import AlertService from "../Services/AlertService";
import AlertStateService from "../Services/AlertStateService";
import DatabaseService from "../Services/DatabaseService";
import DataSecurityIssueService from "../Services/DataSecurityIssueService";
import IncidentService from "../Services/IncidentService";
import IncidentStateService from "../Services/IncidentStateService";
import MonitorService from "../Services/MonitorService";
import ScheduledMaintenanceService from "../Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "../Services/ScheduledMaintenanceStateService";
import SecurityCaseService from "../Services/SecurityCaseService";
import SecurityCaseStatusService from "../Services/SecurityCaseStatusService";
import SecurityPlaybookRunService from "../Services/SecurityPlaybookRunService";
import ServiceLevelObjectiveService from "../Services/ServiceLevelObjectiveService";
import TelemetryExceptionService from "../Services/TelemetryExceptionService";
import QueryPermission from "../Types/Database/Permissions/QueryPermission";
import Query from "../Types/Database/Query";
import Select from "../Types/Database/Select";
import Sort from "../Types/Database/Sort";
import CommonAPI from "./CommonAPI";
import DataObservabilityAPI from "./DataObservabilityAPI";
import { DATA_OBSERVABILITY_READ_PERMISSIONS } from "../Utils/DataObservability/DataObservabilityPermissions";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AIInsight from "../../Models/DatabaseModels/AIInsight";
import Alert from "../../Models/DatabaseModels/Alert";
import DataSecurityIssue from "../../Models/DatabaseModels/DataSecurityIssue";
import Incident from "../../Models/DatabaseModels/Incident";
import Monitor from "../../Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "../../Models/DatabaseModels/ScheduledMaintenance";
import SecurityCase from "../../Models/DatabaseModels/SecurityCase";
import SecurityCaseStatus from "../../Models/DatabaseModels/SecurityCaseStatus";
import SecurityPlaybookRun from "../../Models/DatabaseModels/SecurityPlaybookRun";
import ServiceLevelObjective from "../../Models/DatabaseModels/ServiceLevelObjective";
import TelemetryException from "../../Models/DatabaseModels/TelemetryException";
import AIInsightStatus from "../../Types/AI/AIInsightStatus";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../Types/BaseDatabase/Includes";
import IsNull from "../../Types/BaseDatabase/IsNull";
import OwnedBy, { OWNED_BY_QUERY_KEY } from "../../Types/BaseDatabase/OwnedBy";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../Types/Date";
import { DataAttentionItem } from "../../Types/DataObservability/DataObservabilityAttention";
import {
  DASHBOARD_HOME_OVERVIEW_ROUTE,
  DashboardHomeOverviewPartJSON,
  DashboardHomeOverviewRequest,
  DashboardHomeOverviewRequestRead,
  DashboardHomeOverviewResponse,
  DashboardHomeOverviewSignalJSON,
  HOME_ATTENTION_LIST_LIMIT,
  HOME_OVERVIEW_PARTS,
  HOME_OVERVIEW_SIGNAL_GRACE_IN_MS,
  HOME_OVERVIEW_SIGNALS,
  HOME_OVERVIEW_TOTALS,
  HomeOverviewPart,
  HomeOverviewSignal,
  HomeOverviewTotal,
  readDashboardHomeOverviewRequest,
} from "../../Types/Dashboard/DashboardHomeOverview";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import DataSecurityIssueStatus from "../../Types/DataSecurity/DataSecurityIssueStatus";
import BadDataException from "../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import { JSONArray, JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import SecurityPlaybookRunStatus from "../../Types/SecurityPlaybook/SecurityPlaybookRunStatus";
import { SLO_STATUSES_AT_RISK } from "../../Types/ServiceLevelObjective/SloStatus";
import NotOperationalMonitorQuery from "../../Utils/Monitor/NotOperationalMonitorQuery";
import SecurityCaseStatuses from "../../Utils/SecurityCase/SecurityCaseStatuses";

/*
 * HOME'S OPEN WORK, IN ONE REQUEST (#12710).
 *
 * The Dashboard's Home read its five parts and two totals as 7 to 10
 * requests: a list (with its count) for each part, a count for each total,
 * and the incident, alert and maintenance state lists those three lists are
 * scoped to, whenever ModelListCache had let them go. Every time someone
 * opened Home - the page the Dashboard opens on - pressed Refresh, or looked
 * at a Home tab again after a minute; and a part read after a change also
 * read its state list once a minute.
 *
 * Now one POST names the parts and totals it wants, and gets them all:
 *
 *   - Each part is read here exactly as its list read it: the same query,
 *     columns, order and first HOME_ATTENTION_LIST_LIMIT rows, with the
 *     count of every row that matches - through the model's service, with
 *     the reader's own permissions (never as root), as BaseAPI's get-list
 *     reads it (readPage below): its roles, labels, owners and private
 *     incidents decide what they see and count.
 *   - The states a part is scoped to are resolved here, from what each
 *     process keeps of the project's states (the services'
 *     getUnresolved...StateIds, the rule the Dashboard's own state utils
 *     apply - ResolvedStateUtil, ScheduledMaintenanceStartUtil). They are
 *     used only to scope the read, and never sent back.
 *   - Everything asked for is read in parallel. A part or total the reader
 *     may not read fails the request, as its own request failed the batch
 *     before: Home says so, as it did.
 *   - Filtered by owner (#12701), the request sends the Owner chip's filter
 *     (DashboardHomeOverviewRequest.owners), and each part's query carries
 *     it under "owners", as the list it opens sends it (withOwners below).
 *     So it is answered as that list answers it: inside the same query,
 *     held to the owner tables' read permission (QueryPermission), with Me
 *     and My teams read for the person asking (OwnedByFilter.readForCaller).
 *     It only ever narrows a part. The totals are never filtered: they say
 *     whether the project has monitors and SLOs at all. Nor are the
 *     signals below, which have no owners: a filtered Home asks for none.
 *
 * Only the project the request is for (its tenant) is read, whatever the
 * request says: Home is one project's.
 *
 * AND THE OPEN WORK OF THE PRODUCTS THE PROJECT USES (#12726): its security
 * cases, the playbook runs waiting for approval, its data security issues,
 * its unresolved exceptions and its AI insights - the signals - were up to
 * six more requests on every load (one Security Events read waiting on the
 * status list another read first), read only for the products in use. The
 * Dashboard now names them in the same request, and they are read here
 * beside the parts, each as Home's own read of it was. Data Observability's
 * issues joined them (#12739), read as its Issues page reads them, once
 * their late tables were read by an index rather than from every table:
 *
 *   - Kept apart from the rest: a signal the reader may not read - a
 *     project member without a Security role reads no security case - or
 *     one that fails is answered empty, as the Dashboard's own read of it
 *     answered, and never fails the request.
 *   - Never holding the rest back: once the parts and totals are read, the
 *     answer waits for the signals at most HOME_OVERVIEW_SIGNAL_GRACE_IN_MS.
 *     Each is one indexed page and its count (1 to 16 milliseconds measured,
 *     a hundred thousand exceptions included) - Data Observability's issues
 *     a few indexed reads, some 70 for twenty thousand tables, two thousand
 *     of them late - so one still being read then is stuck behind
 *     something: it is answered late, the Dashboard shows the rest and reads
 *     it again on its own - a request naming signals alone, which waits for
 *     every one.
 */

// A part with nothing to show, without asking the database.
const EMPTY_PART: DashboardHomeOverviewPartJSON = { items: [], count: 0 };

// What a read is told of the read replica (BaseAPI's ReadReplicaOption).
interface ReadReplicaOption {
  useReadReplica?: boolean | undefined;
}

const getTableName: (modelType: { new (): BaseModel }) => string = (modelType: {
  new (): BaseModel;
}): string => {
  return new modelType().tableName || modelType.name;
};

/*
 * `{ useReadReplica: true }` for a read of the table that the read replica
 * may serve (ReadReplicaRouting.mayReadFromReplica, #12186), and nothing
 * else: asked only when there is a replica, as BaseAPI asks it.
 */
const getReadReplicaOption: (data: {
  modelType: { new (): BaseModel };
  props: DatabaseCommonInteractionProps;
}) => Promise<ReadReplicaOption> = async (data: {
  modelType: { new (): BaseModel };
  props: DatabaseCommonInteractionProps;
}): Promise<ReadReplicaOption> => {
  if (!ReadReplicaRouting.hasReadReplica()) {
    return {};
  }

  return (await ReadReplicaRouting.mayReadFromReplica({
    props: data.props,
    tableName: getTableName(data.modelType),
  }))
    ? { useReadReplica: true }
    : {};
};

/*
 * A part's first rows and the count of every row that matches, read as
 * BaseAPI's get-list reads a page and its count: the count from the read
 * replica where that may serve it, and the page too for a table it serves
 * pages of; the two at once only where the service says its list and count
 * apply the same filters (supportsParallelListCount), each with copies of
 * the query and props so neither read's hooks can touch the other's, and
 * the list's failure first when both fail.
 */
export const readPage: <TModel extends BaseModel>(data: {
  service: DatabaseService<TModel>;
  modelType: { new (): TModel };
  query: Query<TModel>;
  select: Select<TModel>;
  sort: Sort<TModel>;
  props: DatabaseCommonInteractionProps;
}) => Promise<DashboardHomeOverviewPartJSON> = async <
  TModel extends BaseModel,
>(data: {
  service: DatabaseService<TModel>;
  modelType: { new (): TModel };
  query: Query<TModel>;
  select: Select<TModel>;
  sort: Sort<TModel>;
  props: DatabaseCommonInteractionProps;
}): Promise<DashboardHomeOverviewPartJSON> => {
  const replicaOption: ReadReplicaOption = await getReadReplicaOption({
    modelType: data.modelType,
    props: data.props,
  });
  const listFromReplica: ReadReplicaOption =
    ReadReplicaRouting.readsListsFromReplica(getTableName(data.modelType))
      ? replicaOption
      : {};

  const readList: () => Promise<Array<TModel>> = (): Promise<Array<TModel>> => {
    return data.service.findBy({
      query: { ...data.query },
      select: data.select,
      sort: data.sort,
      limit: HOME_ATTENTION_LIST_LIMIT,
      skip: 0,
      props: { ...data.props },
      ...listFromReplica,
    });
  };

  const readCount: () => Promise<PositiveNumber> =
    (): Promise<PositiveNumber> => {
      return data.service.countBy({
        query: { ...data.query },
        props: { ...data.props },
        ...replicaOption,
      });
    };

  let list: Array<TModel>;
  let count: PositiveNumber;

  if (data.service.supportsParallelListCount === true) {
    const [listResult, countResult]: [
      PromiseSettledResult<Array<TModel>>,
      PromiseSettledResult<PositiveNumber>,
    ] = await Promise.allSettled([readList(), readCount()]);

    if (listResult.status === "rejected") {
      throw listResult.reason;
    }

    if (countResult.status === "rejected") {
      throw countResult.reason;
    }

    list = listResult.value;
    count = countResult.value;
  } else {
    list = await readList();
    count = await readCount();
  }

  return {
    items: BaseModel.toJSONArray(list, data.modelType),
    count: count.toNumber(),
  };
};

// A total: how many rows match, counted as BaseAPI's count counts.
export const readTotal: <TModel extends BaseModel>(data: {
  service: DatabaseService<TModel>;
  modelType: { new (): TModel };
  query: Query<TModel>;
  props: DatabaseCommonInteractionProps;
}) => Promise<number> = async <TModel extends BaseModel>(data: {
  service: DatabaseService<TModel>;
  modelType: { new (): TModel };
  query: Query<TModel>;
  props: DatabaseCommonInteractionProps;
}): Promise<number> => {
  const count: PositiveNumber = await data.service.countBy({
    query: data.query,
    props: data.props,
    ...(await getReadReplicaOption({
      modelType: data.modelType,
      props: data.props,
    })),
  });

  return count.toNumber();
};

/*
 * A part's query with the Owner chip's filter (#12701) under "owners", as
 * the list the part opens sends it, or the query as it is when Home is not
 * filtered.
 */
export const withOwners: <TModel extends BaseModel>(
  query: Query<TModel>,
  ownedBy: OwnedBy | null,
) => Query<TModel> = <TModel extends BaseModel>(
  query: Query<TModel>,
  ownedBy: OwnedBy | null,
): Query<TModel> => {
  if (!ownedBy) {
    return query;
  }

  return {
    ...query,
    [OWNED_BY_QUERY_KEY]: ownedBy,
  } as unknown as Query<TModel>;
};

type PartRead = (data: {
  projectId: ObjectID;
  props: DatabaseCommonInteractionProps;
  // What the Owner chip matches, or null for the whole project.
  ownedBy: OwnedBy | null;
}) => Promise<DashboardHomeOverviewPartJSON>;

/*
 * Each part, read as Home's list of it was: the open work, most relevant
 * first, and how much of it there is.
 */
export const HOME_OVERVIEW_PART_READS: Record<HomeOverviewPart, PartRead> = {
  /*
   * Open incidents: in a state before the project's resolved state. Newest
   * first, as the Active Incidents list sorts them.
   */
  [HomeOverviewPart.ActiveIncidents]: async (data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    ownedBy: OwnedBy | null;
  }): Promise<DashboardHomeOverviewPartJSON> => {
    const stateIds: Array<ObjectID> =
      await IncidentStateService.getUnresolvedIncidentStateIds(data.projectId);

    // No open state, nothing open: nothing to ask.
    if (stateIds.length === 0) {
      return EMPTY_PART;
    }

    return readPage<Incident>({
      service: IncidentService,
      modelType: Incident,
      query: withOwners<Incident>(
        {
          projectId: data.projectId,
          currentIncidentStateId: new Includes(stateIds),
        },
        data.ownedBy,
      ),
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
      props: data.props,
    });
  },

  // Open alerts, the same way: before the resolved state, newest first.
  [HomeOverviewPart.ActiveAlerts]: async (data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    ownedBy: OwnedBy | null;
  }): Promise<DashboardHomeOverviewPartJSON> => {
    const stateIds: Array<ObjectID> =
      await AlertStateService.getUnresolvedAlertStateIds(data.projectId);

    if (stateIds.length === 0) {
      return EMPTY_PART;
    }

    return readPage<Alert>({
      service: AlertService,
      modelType: Alert,
      query: withOwners<Alert>(
        {
          projectId: data.projectId,
          currentAlertStateId: new Includes(stateIds),
        },
        data.ownedBy,
      ),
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
      props: data.props,
    });
  },

  /*
   * Monitors whose current status is not operational, such as Degraded or
   * Offline. Archived monitors and monitors with monitoring turned off are
   * left out, of the rows and of the count: they are not checked, so a
   * frozen "Offline" is not a problem, and the Not Operational list these
   * numbers open leaves them out too (NotOperationalMonitorQuery).
   */
  [HomeOverviewPart.NotOperationalMonitors]: async (data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    ownedBy: OwnedBy | null;
  }): Promise<DashboardHomeOverviewPartJSON> => {
    return readPage<Monitor>({
      service: MonitorService,
      modelType: Monitor,
      query: withOwners<Monitor>(
        {
          projectId: data.projectId,
          ...(NotOperationalMonitorQuery.getQuery(
            data.projectId,
          ) as Query<Monitor>),
        },
        data.ownedBy,
      ),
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
      props: data.props,
    });
  },

  /*
   * In progress: in the project's ongoing state, or in a state of its own
   * placed between Ongoing and Ended, such as "Verifying"
   * (Common/Utils/ScheduledMaintenanceStart) - the events the Ongoing list
   * shows. Soonest started first.
   */
  [HomeOverviewPart.OngoingMaintenance]: async (data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    ownedBy: OwnedBy | null;
  }): Promise<DashboardHomeOverviewPartJSON> => {
    const stateIds: Array<ObjectID> =
      await ScheduledMaintenanceStateService.getInProgressScheduledMaintenanceStateIds(
        data.projectId,
      );

    if (stateIds.length === 0) {
      return EMPTY_PART;
    }

    return readPage<ScheduledMaintenance>({
      service: ScheduledMaintenanceService,
      modelType: ScheduledMaintenance,
      query: withOwners<ScheduledMaintenance>(
        {
          projectId: data.projectId,
          currentScheduledMaintenanceStateId: new Includes(stateIds),
        },
        data.ownedBy,
      ),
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
      props: data.props,
    });
  },

  /*
   * At Risk and Budget Exhausted are the two statuses that mean a
   * reliability target is in trouble (SLO_STATUSES_AT_RISK). Disabled and
   * archived SLOs are left out: the worker no longer evaluates them, so
   * their status is frozen, and the SLOs list does not show archived ones
   * either. The least budget left comes first.
   */
  [HomeOverviewPart.SlosNeedingAttention]: async (data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    ownedBy: OwnedBy | null;
  }): Promise<DashboardHomeOverviewPartJSON> => {
    return readPage<ServiceLevelObjective>({
      service: ServiceLevelObjectiveService,
      modelType: ServiceLevelObjective,
      query: withOwners<ServiceLevelObjective>(
        {
          projectId: data.projectId,
          isEnabled: true,
          isArchived: false,
          sloStatus: new Includes([...SLO_STATUSES_AT_RISK]),
        },
        data.ownedBy,
      ),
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
      props: data.props,
    });
  },
};

type TotalRead = (data: {
  projectId: ObjectID;
  props: DatabaseCommonInteractionProps;
}) => Promise<number>;

/*
 * The totals are the project's, whoever owns what: they are never read with
 * the owner filter (#12701).
 */
export const HOME_OVERVIEW_TOTAL_READS: Record<HomeOverviewTotal, TotalRead> = {
  // Every monitor that is not archived.
  [HomeOverviewTotal.TotalMonitors]: (data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<number> => {
    return readTotal<Monitor>({
      service: MonitorService,
      modelType: Monitor,
      query: {
        projectId: data.projectId,
        isArchived: false,
      },
      props: data.props,
    });
  },

  /*
   * Disabled SLOs still count as set up (someone paused them); archived
   * ones are gone from the SLOs list, so they do not.
   */
  [HomeOverviewTotal.TotalSlos]: (data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<number> => {
    return readTotal<ServiceLevelObjective>({
      service: ServiceLevelObjectiveService,
      modelType: ServiceLevelObjective,
      query: {
        projectId: data.projectId,
        isArchived: false,
      },
      props: data.props,
    });
  },
};

type SignalRead = (data: {
  projectId: ObjectID;
  props: DatabaseCommonInteractionProps;
}) => Promise<DashboardHomeOverviewPartJSON>;

/*
 * Each signal read as Home read it in the Dashboard (HomeOverviewData, before
 * #12726): the same query, columns, order and first HOME_ATTENTION_LIST_LIMIT
 * rows, with the count of every row that matches.
 */
export const HOME_OVERVIEW_SIGNAL_READS: Record<
  HomeOverviewSignal,
  SignalRead
> = {
  /*
   * Cases in a status the project counts as open, the most recently
   * detected first. The statuses are read as their reader reads them, as
   * the header's count of open cases reads them.
   */
  [HomeOverviewSignal.OpenSecurityCases]: async (data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<DashboardHomeOverviewPartJSON> => {
    const statuses: Array<SecurityCaseStatus> =
      await SecurityCaseStatusService.findBy({
        query: {
          projectId: data.projectId,
        },
        select: {
          _id: true,
          order: true,
          isArchived: true,
          isNewStatus: true,
          isAcknowledgedStatus: true,
          isContainedStatus: true,
          isClosedStatus: true,
        },
        sort: {
          order: SortOrder.Ascending,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: data.props,
      });

    const openStatusIds: Array<ObjectID> =
      SecurityCaseStatuses.getOpenStatusIds(statuses).map(
        (id: string): ObjectID => {
          return new ObjectID(id);
        },
      );

    // No open status, nothing open: nothing to ask.
    if (openStatusIds.length === 0) {
      return EMPTY_PART;
    }

    return await readPage<SecurityCase>({
      service: SecurityCaseService,
      modelType: SecurityCase,
      query: {
        projectId: data.projectId,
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
      props: data.props,
    });
  },

  /*
   * Playbook runs waiting for someone to approve them, newest first. Of
   * the case each is for, what the reader may read through the run
   * (#10281) - as the Dashboard asked for it - so a reader of runs who may
   * not read cases still sees the runs.
   */
  [HomeOverviewSignal.PendingSecurityApprovals]: async (data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<DashboardHomeOverviewPartJSON> => {
    return await readPage<SecurityPlaybookRun>({
      service: SecurityPlaybookRunService,
      modelType: SecurityPlaybookRun,
      query: {
        projectId: data.projectId,
        status: SecurityPlaybookRunStatus.WaitingForApproval,
      },
      select:
        QueryPermission.getSelectReadableThroughRelations<SecurityPlaybookRun>({
          modelType: SecurityPlaybookRun,
          select: {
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
          props: data.props,
        }),
      sort: {
        createdAt: SortOrder.Descending,
      },
      props: data.props,
    });
  },

  // Data security issues still open, the riskiest first.
  [HomeOverviewSignal.OpenDataSecurityIssues]: async (data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<DashboardHomeOverviewPartJSON> => {
    return await readPage<DataSecurityIssue>({
      service: DataSecurityIssueService,
      modelType: DataSecurityIssue,
      query: {
        projectId: data.projectId,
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
      props: data.props,
    });
  },

  /*
   * What needs someone in Data Observability, worst first (#12739): the
   * Issues page's first rows and how many there are, worked out as that
   * page works them out (DataObservabilityAPI.readAttentionState), and only
   * for whom its route answers - a member of the project who may read Data
   * Observability. Its late tables are read by the index on lateAt, so it
   * costs tens of milliseconds for a project of 20,000 tables, where it
   * cost half a second and was read beside this request.
   */
  [HomeOverviewSignal.OpenDataObservabilityIssues]: async (data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<DashboardHomeOverviewPartJSON> => {
    CommonAPI.assertAuthenticatedProjectMember(data.props);
    CommonAPI.assertPermittedInProject({
      databaseProps: data.props,
      allowedPermissions: DATA_OBSERVABILITY_READ_PERMISSIONS,
      errorMessage: "You do not have permission to read Data Observability.",
    });

    const items: Array<DataAttentionItem> = (
      await DataObservabilityAPI.readAttentionState({
        projectId: data.projectId,
        now: OneUptimeDate.getCurrentDate(),
        reader: data.props,
      })
    ).attention.items;

    return {
      items: items.slice(0, HOME_ATTENTION_LIST_LIMIT) as unknown as JSONArray,
      count: items.length,
    };
  },

  /*
   * Exceptions nobody resolved, archived or merged into another, the most
   * recently seen first.
   */
  [HomeOverviewSignal.UnresolvedExceptions]: async (data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<DashboardHomeOverviewPartJSON> => {
    return await readPage<TelemetryException>({
      service: TelemetryExceptionService,
      modelType: TelemetryException,
      query: {
        projectId: data.projectId,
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
      props: data.props,
    });
  },

  // AI insights detected, or that need someone to act, newest first.
  [HomeOverviewSignal.NewAiInsights]: async (data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<DashboardHomeOverviewPartJSON> => {
    return await readPage<AIInsight>({
      service: AIInsightService,
      modelType: AIInsight,
      query: {
        projectId: data.projectId,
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
      props: data.props,
    });
  },
};

// A signal being read: its answer, once it has one.
interface SignalReading {
  signal: HomeOverviewSignal;
  answer: DashboardHomeOverviewSignalJSON | null;
  // Settles as the read does, however it ends: it never fails.
  settled: Promise<void>;
}

/*
 * Starts reading a signal, kept apart from everything else: a signal its
 * reader may not read is none to them, as the Dashboard's own read of it
 * was, and one that fails for any other reason is none too - said in the
 * log, never a failed Home.
 */
const startSignalRead: (data: {
  signal: HomeOverviewSignal;
  projectId: ObjectID;
  props: DatabaseCommonInteractionProps;
}) => SignalReading = (data: {
  signal: HomeOverviewSignal;
  projectId: ObjectID;
  props: DatabaseCommonInteractionProps;
}): SignalReading => {
  const reading: SignalReading = {
    signal: data.signal,
    answer: null,
    settled: Promise.resolve(),
  };

  const read: Promise<DashboardHomeOverviewPartJSON> =
    (async (): Promise<DashboardHomeOverviewPartJSON> => {
      return await HOME_OVERVIEW_SIGNAL_READS[data.signal]({
        projectId: data.projectId,
        props: data.props,
      });
    })();

  reading.settled = read.then(
    (part: DashboardHomeOverviewPartJSON): void => {
      reading.answer = { items: part.items, count: part.count };
    },
    (error: unknown): void => {
      if (!(error instanceof NotAuthorizedException)) {
        logger.error(
          `Home could not read its ${data.signal} for project ${data.projectId.toString()}; it shows none.`,
        );
        logger.error(error);
      }

      reading.answer = { items: [], count: 0 };
    },
  );

  return reading;
};

/*
 * Waits for the signals being read: every one, or - when graceInMs is given
 * - at most that long.
 */
const waitForSignals: (
  readings: Array<SignalReading>,
  graceInMs: number | null,
) => Promise<void> = async (
  readings: Array<SignalReading>,
  graceInMs: number | null,
): Promise<void> => {
  const allSettled: Promise<unknown> = Promise.all(
    readings.map((reading: SignalReading): Promise<void> => {
      return reading.settled;
    }),
  );

  if (graceInMs === null) {
    await allSettled;
    return;
  }

  let timer: ReturnType<typeof setTimeout> | undefined = undefined;

  try {
    await Promise.race([
      allSettled,
      new Promise<void>((resolve: () => void): void => {
        timer = setTimeout(resolve, graceInMs);
      }),
    ]);
  } finally {
    if (timer) {
      clearTimeout(timer);
    }
  }
};

export const readDashboardHomeOverview: (data: {
  props: DatabaseCommonInteractionProps;
  request: DashboardHomeOverviewRequest;
}) => Promise<DashboardHomeOverviewResponse> = async (data: {
  props: DatabaseCommonInteractionProps;
  request: DashboardHomeOverviewRequest;
}): Promise<DashboardHomeOverviewResponse> => {
  const projectId: ObjectID | undefined = data.props.tenantId;

  if (!projectId) {
    throw new BadDataException(
      "Home reads one project: send the project's ID in the tenantid header.",
    );
  }

  /*
   * Read only for someone with access to the project. The user middleware
   * lets a request through with whatever project it names, and a signal's
   * refusal is kept apart as none - so someone with no access is refused
   * here, before anything is read, never answered "nothing open". A server
   * admin reads it as the header's counts let them.
   */
  if (!data.props.isMasterAdmin) {
    CommonAPI.assertAuthenticatedProjectMember({
      ...data.props,
      tenantId: projectId,
    });
  }

  /*
   * The reader's own permissions in the one project the request is for:
   * never as root, never across projects.
   */
  const props: DatabaseCommonInteractionProps = {
    ...data.props,
    tenantId: projectId,
    isRoot: false,
    isMultiTenantRequest: undefined,
  };

  // The parts only: the totals and the signals stay the project's.
  const ownedBy: OwnedBy | null = data.request.owners || null;

  // The signals start first, beside the parts and totals, each kept apart.
  const signals: Array<SignalReading> = (data.request.signals || []).map(
    (signal: HomeOverviewSignal): SignalReading => {
      return startSignalRead({ signal, projectId, props });
    },
  );

  const [parts, totals]: [
    Array<[HomeOverviewPart, DashboardHomeOverviewPartJSON]>,
    Array<[HomeOverviewTotal, number]>,
  ] = await Promise.all([
    Promise.all(
      data.request.parts.map(
        async (
          part: HomeOverviewPart,
        ): Promise<[HomeOverviewPart, DashboardHomeOverviewPartJSON]> => {
          return [
            part,
            await HOME_OVERVIEW_PART_READS[part]({
              projectId,
              props,
              ownedBy,
            }),
          ];
        },
      ),
    ),
    Promise.all(
      data.request.totals.map(
        async (
          total: HomeOverviewTotal,
        ): Promise<[HomeOverviewTotal, number]> => {
          return [
            total,
            await HOME_OVERVIEW_TOTAL_READS[total]({ projectId, props }),
          ];
        },
      ),
    ),
  ]);

  const response: DashboardHomeOverviewResponse = {};

  for (const [part, value] of parts) {
    response[part] = value;
  }

  for (const [total, value] of totals) {
    response[total] = value;
  }

  /*
   * Read, the parts and totals wait no more than the grace for the signals;
   * signals asked for alone are each waited for.
   */
  await waitForSignals(
    signals,
    data.request.parts.length + data.request.totals.length > 0
      ? HOME_OVERVIEW_SIGNAL_GRACE_IN_MS
      : null,
  );

  for (const reading of signals) {
    response[reading.signal] = reading.answer || {
      items: [],
      count: 0,
      isLate: true,
    };
  }

  return response;
};

const router: ExpressRouter = Express.getRouter();

router.post(
  DASHBOARD_HOME_OVERVIEW_ROUTE,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const read: DashboardHomeOverviewRequestRead =
        readDashboardHomeOverviewRequest(req.body);

      if (read.unknownNames.length > 0) {
        throw new BadDataException(
          `Home has no part, total or signal named ${read.unknownNames
            .map((name: string): string => {
              return `"${name}"`;
            })
            .join(", ")}. Ask for parts among ${HOME_OVERVIEW_PARTS.join(
            ", ",
          )}; totals among ${HOME_OVERVIEW_TOTALS.join(
            ", ",
          )}; and signals among ${HOME_OVERVIEW_SIGNALS.join(", ")}.`,
        );
      }

      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);

      const overview: DashboardHomeOverviewResponse =
        await readDashboardHomeOverview({
          props,
          request: read.request,
        });

      Response.sendJsonObjectResponse(
        req,
        res,
        overview as unknown as JSONObject,
      );
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

export default router;
