import { jest } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { readDashboardHomeOverview } from "../../Server/API/DashboardHomeOverviewAPI";
import DataObservabilityAPI, {
  DataObservabilityAttentionState,
} from "../../Server/API/DataObservabilityAPI";
import DataObservabilityReadScope from "../../Server/Utils/DataObservability/DataObservabilityReadScope";
import { DataAttentionItem } from "../../Types/DataObservability/DataObservabilityAttention";
import AIInsightService from "../../Server/Services/AIInsightService";
import AlertService from "../../Server/Services/AlertService";
import AlertStateService from "../../Server/Services/AlertStateService";
import DatabaseService from "../../Server/Services/DatabaseService";
import DataSecurityIssueService from "../../Server/Services/DataSecurityIssueService";
import IncidentService from "../../Server/Services/IncidentService";
import IncidentStateService from "../../Server/Services/IncidentStateService";
import MonitorService from "../../Server/Services/MonitorService";
import ScheduledMaintenanceService from "../../Server/Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "../../Server/Services/ScheduledMaintenanceStateService";
import SecurityCaseService from "../../Server/Services/SecurityCaseService";
import SecurityCaseStatusService from "../../Server/Services/SecurityCaseStatusService";
import SecurityPlaybookRunService from "../../Server/Services/SecurityPlaybookRunService";
import ServiceLevelObjectiveService from "../../Server/Services/ServiceLevelObjectiveService";
import TelemetryExceptionService from "../../Server/Services/TelemetryExceptionService";
import ReadReplicaRouting from "../../Server/Infrastructure/Postgres/ReadReplicaRouting";
import BaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AIInsight from "../../Models/DatabaseModels/AIInsight";
import Alert from "../../Models/DatabaseModels/Alert";
import DataSecurityIssue from "../../Models/DatabaseModels/DataSecurityIssue";
import Incident from "../../Models/DatabaseModels/Incident";
import Monitor from "../../Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "../../Models/DatabaseModels/ScheduledMaintenance";
import SecurityCase from "../../Models/DatabaseModels/SecurityCase";
import SecurityPlaybookRun from "../../Models/DatabaseModels/SecurityPlaybookRun";
import ServiceLevelObjective from "../../Models/DatabaseModels/ServiceLevelObjective";
import TelemetryException from "../../Models/DatabaseModels/TelemetryException";
import HTTPErrorResponse from "../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../Types/API/HTTPResponse";
import URL from "../../Types/API/URL";
import {
  DASHBOARD_HOME_OVERVIEW_ROUTE,
  DashboardHomeOverviewRequestRead,
  DashboardHomeOverviewResponse,
  readDashboardHomeOverviewRequest,
} from "../../Types/Dashboard/DashboardHomeOverview";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import PositiveNumber from "../../Types/PositiveNumber";
import UserType from "../../Types/UserType";
import API from "../../UI/Utils/API/API";
import ResolvedStateUtil from "../../Utils/ResolvedState";
import ScheduledMaintenanceStartUtil from "../../Utils/ScheduledMaintenanceStart";
import { StateListType } from "../../Utils/StateListType";

/*
 * HOME'S SERVER, STOOD IN FOR IN A DASHBOARD TEST (#12710).
 *
 * Home reads its parts and totals in one POST to
 * /api/dashboard/home-overview. Here that POST is answered by the very code
 * the server answers it with (DashboardHomeOverviewAPI's
 * readDashboardHomeOverview): the queries, columns, order and states it
 * builds are the server's own. Only the database is stood in for - each
 * part's page and count, and each total, read from what the test says the
 * project holds - and the project's states, which the server's state lists
 * turn into the states a part is scoped to with the same rules
 * (ResolvedStateUtil, ScheduledMaintenanceStartUtil).
 *
 * The answer goes through JSON and HTTPResponse as a real one does, so the
 * Dashboard reads it as it reads the server's.
 *
 * The product signals the same request reads (#12726) are read from it too:
 * each signal's page and count, and the project's security case statuses,
 * which the server turns into the open ones the cases are scoped to. The
 * reader is the project's owner, who may read every product. Data
 * Observability's issues (#12739) are what needs someone in it, worked out
 * from many records by its own reader (DataObservabilityAPI
 * .readAttentionState, pinned on Postgres by DataObservabilityIssuesPostgres):
 * here, the items the test says need someone, worst first.
 */

// One read of a table, as the server makes it.
export interface HomeOverviewTableRead {
  modelType: { new (): BaseModel };
  query: Record<string, unknown>;
  select?: Record<string, unknown> | undefined;
  sort?: Record<string, unknown> | undefined;
  limit?: number | undefined;
  skip?: number | undefined;
}

export interface HomeOverviewDatabase {
  // The project's states, as the server reads them: models or their rows.
  incidentStates?: (() => Array<unknown>) | undefined;
  alertStates?: (() => Array<unknown>) | undefined;
  maintenanceStates?: (() => Array<unknown>) | undefined;
  // The project's security case statuses (#12726): none, when not given.
  caseStatuses?: (() => Array<BaseModel>) | undefined;
  // A part's or a signal's first rows.
  findBy: (
    read: HomeOverviewTableRead,
  ) => Promise<Array<BaseModel>> | Array<BaseModel>;
  // A part's or a signal's count, or a total.
  countBy: (read: HomeOverviewTableRead) => Promise<number> | number;
  /*
   * What needs someone in Data Observability, worst first (#12739): every
   * item, of which the server answers the first rows and how many. None,
   * when not given.
   */
  dataObservabilityIssues?:
    | (() => Promise<Array<DataAttentionItem>> | Array<DataAttentionItem>)
    | undefined;
}

// A request the stand-in answered: what it asked for, and for which project.
export interface HomeOverviewRequestSeen {
  parts: Array<string>;
  totals: Array<string>;
  // The signals it named (#12726), when it named any.
  signals?: Array<string> | undefined;
  tenantId: string;
  // When it was sent (Date.now(), fake timers included).
  at: number;
  /*
   * The owner filter it sent (#12701), as the server read it back to JSON;
   * left out when it sent none.
   */
  owners?: JSONObject | undefined;
}

export interface HomeOverviewServerStandIn {
  requests: Array<HomeOverviewRequestSeen>;
  // The spy on API.post; another POST is answered by `otherPost`, if given.
  post: SpyInstance;
}

const READ_TABLES: Array<{
  service: DatabaseService<BaseModel>;
  modelType: { new (): BaseModel };
}> = [
  {
    service: IncidentService as unknown as DatabaseService<BaseModel>,
    modelType: Incident,
  },
  {
    service: AlertService as unknown as DatabaseService<BaseModel>,
    modelType: Alert,
  },
  {
    service: MonitorService as unknown as DatabaseService<BaseModel>,
    modelType: Monitor,
  },
  {
    service:
      ScheduledMaintenanceService as unknown as DatabaseService<BaseModel>,
    modelType: ScheduledMaintenance,
  },
  {
    service:
      ServiceLevelObjectiveService as unknown as DatabaseService<BaseModel>,
    modelType: ServiceLevelObjective,
  },
  // The signals' tables (#12726).
  {
    service: SecurityCaseService as unknown as DatabaseService<BaseModel>,
    modelType: SecurityCase,
  },
  {
    service:
      SecurityPlaybookRunService as unknown as DatabaseService<BaseModel>,
    modelType: SecurityPlaybookRun,
  },
  {
    service: DataSecurityIssueService as unknown as DatabaseService<BaseModel>,
    modelType: DataSecurityIssue,
  },
  {
    service: TelemetryExceptionService as unknown as DatabaseService<BaseModel>,
    modelType: TelemetryException,
  },
  {
    service: AIInsightService as unknown as DatabaseService<BaseModel>,
    modelType: AIInsight,
  },
];

export const isHomeOverviewRequest: (options: {
  url?: unknown;
}) => boolean = (options: { url?: unknown }): boolean => {
  const url: string =
    options.url instanceof URL
      ? options.url.toString()
      : String(options.url || "");

  return url.includes(DASHBOARD_HOME_OVERVIEW_ROUTE);
};

export function standInForHomeOverviewServer(
  database: HomeOverviewDatabase,
  options: {
    otherPost?:
      | ((
          requestOptions: JSONObject,
        ) => Promise<HTTPResponse<JSONObject> | HTTPErrorResponse>)
      | undefined;
  } = {},
): HomeOverviewServerStandIn {
  const requests: Array<HomeOverviewRequestSeen> = [];

  // The database's reads, made by the server's own code.
  for (const table of READ_TABLES) {
    jest.spyOn(table.service, "findBy").mockImplementation((async (read: {
      query: Record<string, unknown>;
      select?: Record<string, unknown>;
      sort?: Record<string, unknown>;
      limit?: number;
      skip?: number;
    }): Promise<Array<BaseModel>> => {
      return await database.findBy({
        modelType: table.modelType,
        query: read.query,
        select: read.select,
        sort: read.sort,
        limit: read.limit,
        skip: read.skip,
      });
    }) as never);

    jest.spyOn(table.service, "countBy").mockImplementation((async (read: {
      query: Record<string, unknown>;
    }): Promise<PositiveNumber> => {
      return new PositiveNumber(
        await database.countBy({
          modelType: table.modelType,
          query: read.query,
        }),
      );
    }) as never);
  }

  // The project's states, by the server's own rules.
  jest
    .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
    .mockImplementation((async (): Promise<Array<ObjectID>> => {
      return ResolvedStateUtil.getUnresolvedStateIds({
        list: StateListType.IncidentState,
        states: database.incidentStates ? database.incidentStates() : [],
      });
    }) as never);
  jest
    .spyOn(AlertStateService, "getUnresolvedAlertStateIds")
    .mockImplementation((async (): Promise<Array<ObjectID>> => {
      return ResolvedStateUtil.getUnresolvedStateIds({
        list: StateListType.AlertState,
        states: database.alertStates ? database.alertStates() : [],
      });
    }) as never);
  jest
    .spyOn(
      ScheduledMaintenanceStateService,
      "getInProgressScheduledMaintenanceStateIds",
    )
    .mockImplementation((async (): Promise<Array<ObjectID>> => {
      return ScheduledMaintenanceStartUtil.getInProgressStateIds({
        states: database.maintenanceStates ? database.maintenanceStates() : [],
      });
    }) as never);

  // The project's security case statuses, as the server reads them.
  jest
    .spyOn(SecurityCaseStatusService, "findBy")
    .mockImplementation((async (): Promise<Array<BaseModel>> => {
      return database.caseStatuses ? database.caseStatuses() : [];
    }) as never);

  // What needs someone in Data Observability, as its reader works it out (#12739).
  jest
    .spyOn(DataObservabilityAPI, "readAttentionState")
    .mockImplementation((async (data: {
      projectId: ObjectID;
    }): Promise<DataObservabilityAttentionState> => {
      return {
        scope: DataObservabilityReadScope.wholeProject(data.projectId),
        stores: [],
        lateAssets: [],
        attention: {
          items: database.dataObservabilityIssues
            ? await database.dataObservabilityIssues()
            : [],
          failingCheckCount: 0,
          checkCount: 0,
          pipelineCount: 0,
          storeIdByCheckId: new Map(),
        },
      };
    }) as never);

  // No read replica here.
  jest.spyOn(ReadReplicaRouting, "hasReadReplica").mockReturnValue(false);

  const post: SpyInstance = jest
    .spyOn(API, "post")
    .mockImplementation((async (requestOptions: {
      url?: unknown;
      data?: unknown;
      headers?: Record<string, string>;
    }): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
      if (!isHomeOverviewRequest(requestOptions)) {
        if (options.otherPost) {
          return await options.otherPost(
            requestOptions as unknown as JSONObject,
          );
        }

        throw new Error(
          `Unexpected POST in a Home test: ${String(requestOptions.url)}`,
        );
      }

      const tenantId: string = requestOptions.headers?.["tenantid"] || "";
      let read: DashboardHomeOverviewRequestRead;

      try {
        read = readDashboardHomeOverviewRequest(requestOptions.data);
      } catch (err) {
        // An owner filter that does not read is refused, as the server does.
        return new HTTPErrorResponse(
          400,
          { message: err instanceof Error ? err.message : String(err) },
          {},
        );
      }

      requests.push({
        parts: [...read.request.parts],
        totals: [...read.request.totals],
        ...(read.request.signals.length > 0
          ? { signals: [...read.request.signals] }
          : {}),
        tenantId: tenantId,
        at: Date.now(),
        ...(read.request.owners
          ? { owners: read.request.owners.toJSON() }
          : {}),
      });

      if (read.unknownNames.length > 0) {
        return new HTTPErrorResponse(
          400,
          { message: `Unknown: ${read.unknownNames.join(", ")}` },
          {},
        );
      }

      try {
        const answer: DashboardHomeOverviewResponse =
          await readDashboardHomeOverview({
            props: {
              userId: new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"),
              userType: UserType.User,
              tenantId: tenantId ? new ObjectID(tenantId) : undefined,
              // The project's owner: a member, who may read every product.
              ...(tenantId
                ? {
                    userTenantAccessPermission: {
                      [tenantId]: {
                        projectId: new ObjectID(tenantId),
                        permissions: [
                          {
                            permission: Permission.ProjectOwner,
                            labelIds: [],
                            _type: "UserPermission" as const,
                          },
                        ],
                        _type: "UserTenantAccessPermission" as const,
                      },
                    },
                  }
                : {}),
            },
            request: read.request,
          });

        // Through JSON, as a real answer comes.
        return new HTTPResponse<JSONObject>(
          200,
          JSON.parse(JSON.stringify(answer)) as JSONObject,
          {},
        );
      } catch (err) {
        return new HTTPErrorResponse(
          500,
          {
            message: err instanceof Error ? err.message : String(err),
          },
          {},
        );
      }
    }) as never) as unknown as SpyInstance;

  return { requests, post };
}
