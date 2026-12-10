import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import UserMiddleware from "../Middleware/UserAuthorization";
import CommonAPI from "./CommonAPI";
import IncidentService from "../Services/IncidentService";
import IncidentStateService from "../Services/IncidentStateService";
import AlertService from "../Services/AlertService";
import AlertStateService from "../Services/AlertStateService";
import AlertEpisodeService from "../Services/AlertEpisodeService";
import IncidentEpisodeService from "../Services/IncidentEpisodeService";
import QueryHelper from "../Types/Database/QueryHelper";
import TeamMemberService from "../Services/TeamMemberService";
import SecurityCaseStatusService from "../Services/SecurityCaseStatusService";
import SecurityCaseService from "../Services/SecurityCaseService";
import SecurityPlaybookRunService from "../Services/SecurityPlaybookRunService";
import DataSecurityIssueService from "../Services/DataSecurityIssueService";
import TelemetryExceptionService from "../Services/TelemetryExceptionService";
import AIInsightService from "../Services/AIInsightService";
import DataObservabilityAttentionCount from "../Utils/DataObservability/DataObservabilityAttentionCount";
import DataObservabilityReadScope from "../Utils/DataObservability/DataObservabilityReadScope";
import { DATA_OBSERVABILITY_READ_PERMISSIONS } from "../Utils/DataObservability/DataObservabilityPermissions";
import SecurityCaseStatus from "../../Models/DatabaseModels/SecurityCaseStatus";
import AIInsightStatus from "../../Types/AI/AIInsightStatus";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../Types/BaseDatabase/Includes";
import {
  DASHBOARD_HEADER_COUNTS_ROUTE,
  DashboardHeaderCountsRequest,
  DashboardHeaderCountsResponse,
} from "../../Types/Dashboard/DashboardHeaderCounts";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import DataSecurityIssueStatus from "../../Types/DataSecurity/DataSecurityIssueStatus";
import OneUptimeDate from "../../Types/Date";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import { getUnresolvedExceptionsClauses } from "../../Types/Telemetry/UnresolvedExceptions";
import SecurityPlaybookRunStatus from "../../Types/SecurityPlaybook/SecurityPlaybookRunStatus";
import ArrayUtil from "../../Utils/Array";
import SecurityCaseStatuses from "../../Utils/SecurityCase/SecurityCaseStatuses";

/*
 * Batched notification-bell counts for the Dashboard header (#11751).
 *
 * Replaces 5-12 parallel client count HTTP requests on initial header mount
 * and project switch with a single authenticated POST that executes every
 * permitted count in parallel on the server using the caller's real
 * permissions (never `isRoot: true`).
 *
 * Baseline counts (active incidents, alerts, alert episodes, incident
 * episodes, pending invitations) run with `isMultiTenantRequest: true` across
 * all projects the caller belongs to. Product-gated counts run only when a
 * project is selected, the caller has access to it, and the client asks for
 * that active product. Any individual count the caller lacks read permission
 * for degrades cleanly to 0, matching the per-count fallback in Header.tsx.
 */

const CREATED_STATE_LOOKUP_CONCURRENCY: number = 4;

const getUniqueCallerProjectIds: (
  props: DatabaseCommonInteractionProps,
) => Array<ObjectID> = (
  props: DatabaseCommonInteractionProps,
): Array<ObjectID> => {
  const seen: Set<string> = new Set<string>();
  const projectIds: Array<ObjectID> = [];

  for (const projectId of props.userGlobalAccessPermission?.projectIds || []) {
    const key: string = projectId.toString().toLowerCase();

    if (!key || seen.has(key)) {
      continue;
    }

    seen.add(key);
    projectIds.push(new ObjectID(projectId.toString()));
  }

  return projectIds;
};

/*
 * Resolves the caller's projects' created state IDs once from each state
 * service's in-process ProjectStateListCache, so the multi-tenant Alert /
 * Incident / Episode counts filter directly by `current*StateId = ANY($1)`
 * without a cross-tenant `LEFT JOIN *State` or `COUNT(DISTINCT _id)` (#11923).
 * Returns null when the caller carries no project list (so the count falls
 * back to the relation filter as before).
 */
const resolveCreatedStateIds: (data: {
  projectIds: Array<ObjectID>;
  getForProject: (projectId: ObjectID) => Promise<Array<ObjectID>>;
}) => Promise<Array<ObjectID> | null> = async (data: {
  projectIds: Array<ObjectID>;
  getForProject: (projectId: ObjectID) => Promise<Array<ObjectID>>;
}): Promise<Array<ObjectID> | null> => {
  if (data.projectIds.length === 0) {
    return null;
  }

  const stateIdsByProject: Array<Array<ObjectID>> =
    await ArrayUtil.mapWithConcurrency(
      data.projectIds,
      CREATED_STATE_LOOKUP_CONCURRENCY,
      data.getForProject,
    );

  return stateIdsByProject.flat();
};

const safeCount: (loader: () => Promise<number>) => Promise<number> = async (
  loader: () => Promise<number>,
): Promise<number> => {
  try {
    const value: number = await loader();
    return Number.isFinite(value) && value > 0 ? Math.floor(value) : 0;
  } catch {
    return 0;
  }
};

export const computeDashboardHeaderCounts: (data: {
  props: DatabaseCommonInteractionProps;
  request: DashboardHeaderCountsRequest;
}) => Promise<DashboardHeaderCountsResponse> = async (data: {
  props: DatabaseCommonInteractionProps;
  request: DashboardHeaderCountsRequest;
}): Promise<DashboardHeaderCountsResponse> => {
  const userId: ObjectID = CommonAPI.assertAuthenticatedUser(data.props);

  const multiTenantProps: DatabaseCommonInteractionProps = {
    ...data.props,
    tenantId: undefined,
    isMultiTenantRequest: true,
    isRoot: false,
  };

  const projectId: ObjectID | undefined = data.props.tenantId;
  const hasProjectAccess: boolean = Boolean(
    projectId &&
      (data.props.isMasterAdmin ||
        data.props.userTenantAccessPermission?.[projectId.toString()]),
  );

  const projectProps: DatabaseCommonInteractionProps = {
    ...data.props,
    isMultiTenantRequest: undefined,
    isRoot: false,
  };

  const callerProjectIds: Array<ObjectID> =
    getUniqueCallerProjectIds(multiTenantProps);

  const createdIncidentStateIdsPromise: Promise<Array<ObjectID> | null> =
    resolveCreatedStateIds({
      projectIds: callerProjectIds,
      getForProject: (callerProjectId: ObjectID): Promise<Array<ObjectID>> => {
        return IncidentStateService.getCreatedIncidentStateIds(callerProjectId);
      },
    }).catch((): null => {
      // Fall back to the relation filter if state cache lookup fails.
      return null;
    });

  const createdAlertStateIdsPromise: Promise<Array<ObjectID> | null> =
    resolveCreatedStateIds({
      projectIds: callerProjectIds,
      getForProject: (callerProjectId: ObjectID): Promise<Array<ObjectID>> => {
        return AlertStateService.getCreatedAlertStateIds(callerProjectId);
      },
    }).catch((): null => {
      // Fall back to the relation filter if state cache lookup fails.
      return null;
    });

  const [
    incidentsCount,
    alertsCount,
    alertEpisodesCount,
    incidentEpisodesCount,
    invitationsCount,
    securityCasesCount,
    securityApprovalsCount,
    dataSecurityIssuesCount,
    dataObservabilityIssuesCount,
    unresolvedExceptionsCount,
    aiInsightsCount,
  ]: [
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
  ] = await Promise.all([
    safeCount(async (): Promise<number> => {
      const createdStateIds: Array<ObjectID> | null =
        await createdIncidentStateIdsPromise;

      if (createdStateIds && createdStateIds.length === 0) {
        return 0;
      }

      const count: PositiveNumber = await IncidentService.countBy({
        query: createdStateIds
          ? {
              currentIncidentStateId: QueryHelper.anyOfIds(createdStateIds),
            }
          : {
              currentIncidentState: {
                isCreatedState: true,
              },
            },
        props: multiTenantProps,
      });
      return count.toNumber();
    }),
    safeCount(async (): Promise<number> => {
      const createdStateIds: Array<ObjectID> | null =
        await createdAlertStateIdsPromise;

      if (createdStateIds && createdStateIds.length === 0) {
        return 0;
      }

      const count: PositiveNumber = await AlertService.countBy({
        query: createdStateIds
          ? {
              currentAlertStateId: QueryHelper.anyOfIds(createdStateIds),
            }
          : {
              currentAlertState: {
                isCreatedState: true,
              },
            },
        props: multiTenantProps,
      });
      return count.toNumber();
    }),
    safeCount(async (): Promise<number> => {
      const createdStateIds: Array<ObjectID> | null =
        await createdAlertStateIdsPromise;

      if (createdStateIds && createdStateIds.length === 0) {
        return 0;
      }

      const count: PositiveNumber = await AlertEpisodeService.countBy({
        query: createdStateIds
          ? {
              currentAlertStateId: QueryHelper.anyOfIds(createdStateIds),
            }
          : {
              currentAlertState: {
                isCreatedState: true,
              },
            },
        props: multiTenantProps,
      });
      return count.toNumber();
    }),
    safeCount(async (): Promise<number> => {
      const createdStateIds: Array<ObjectID> | null =
        await createdIncidentStateIdsPromise;

      if (createdStateIds && createdStateIds.length === 0) {
        return 0;
      }

      const count: PositiveNumber = await IncidentEpisodeService.countBy({
        query: createdStateIds
          ? {
              currentIncidentStateId: QueryHelper.anyOfIds(createdStateIds),
            }
          : {
              currentIncidentState: {
                isCreatedState: true,
              },
            },
        props: multiTenantProps,
      });
      return count.toNumber();
    }),
    safeCount(async (): Promise<number> => {
      const count: PositiveNumber = await TeamMemberService.countBy({
        query: {
          userId: userId,
          hasAcceptedInvitation: false,
        },
        props: multiTenantProps,
      });
      return count.toNumber();
    }),
    hasProjectAccess && projectId && data.request.includeSecurityEvents
      ? safeCount(async (): Promise<number> => {
          const statuses: Array<SecurityCaseStatus> =
            await SecurityCaseStatusService.findBy({
              query: {
                projectId: projectId,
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
              limit: LIMIT_PER_PROJECT,
              skip: 0,
              props: projectProps,
            });

          const openStatusIds: Array<ObjectID> =
            SecurityCaseStatuses.getOpenStatusIds(statuses).map(
              (id: string): ObjectID => {
                return new ObjectID(id);
              },
            );

          if (openStatusIds.length === 0) {
            return 0;
          }

          const count: PositiveNumber = await SecurityCaseService.countBy({
            query: {
              projectId: projectId,
              securityCaseStatusId: new Includes(openStatusIds),
            },
            props: projectProps,
          });
          return count.toNumber();
        })
      : Promise.resolve(0),
    hasProjectAccess && projectId && data.request.includeSecurityEvents
      ? safeCount(async (): Promise<number> => {
          const count: PositiveNumber =
            await SecurityPlaybookRunService.countBy({
              query: {
                projectId: projectId,
                status: SecurityPlaybookRunStatus.WaitingForApproval,
              },
              props: projectProps,
            });
          return count.toNumber();
        })
      : Promise.resolve(0),
    hasProjectAccess && projectId && data.request.includeDataSecurity
      ? safeCount(async (): Promise<number> => {
          const count: PositiveNumber = await DataSecurityIssueService.countBy({
            query: {
              projectId: projectId,
              status: DataSecurityIssueStatus.Open,
            },
            props: projectProps,
          });
          return count.toNumber();
        })
      : Promise.resolve(0),
    hasProjectAccess && projectId && data.request.includeDataObservability
      ? safeCount(async (): Promise<number> => {
          CommonAPI.assertPermittedInProject({
            databaseProps: projectProps,
            allowedPermissions: DATA_OBSERVABILITY_READ_PERMISSIONS,
          });
          return await DataObservabilityAttentionCount.count({
            projectId: projectId,
            now: OneUptimeDate.getCurrentDate(),
            scope: await DataObservabilityReadScope.get(
              projectId,
              projectProps,
            ),
          });
        })
      : Promise.resolve(0),
    hasProjectAccess && projectId && data.request.includeExceptions
      ? safeCount(async (): Promise<number> => {
          const count: PositiveNumber = await TelemetryExceptionService.countBy(
            {
              query: {
                projectId: projectId,
                ...getUnresolvedExceptionsClauses(),
              },
              props: projectProps,
            },
          );
          return count.toNumber();
        })
      : Promise.resolve(0),
    hasProjectAccess && projectId && data.request.includeAiInsights
      ? safeCount(async (): Promise<number> => {
          const count: PositiveNumber = await AIInsightService.countBy({
            query: {
              projectId: projectId,
              status: new Includes([
                AIInsightStatus.ActionRequired,
                AIInsightStatus.Detected,
              ]),
            },
            props: projectProps,
          });
          return count.toNumber();
        })
      : Promise.resolve(0),
  ]);

  return {
    incidentsCount,
    alertsCount,
    alertEpisodesCount,
    incidentEpisodesCount,
    invitationsCount,
    securityCasesCount,
    securityApprovalsCount,
    dataSecurityIssuesCount,
    dataObservabilityIssuesCount,
    unresolvedExceptionsCount,
    aiInsightsCount,
  };
};

const router: ExpressRouter = Express.getRouter();

router.post(
  DASHBOARD_HEADER_COUNTS_ROUTE,
  UserMiddleware.getUserMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const props: DatabaseCommonInteractionProps =
        await CommonAPI.getDatabaseCommonInteractionProps(req);
      const body: JSONObject = (req.body || {}) as JSONObject;

      const counts: DashboardHeaderCountsResponse =
        await computeDashboardHeaderCounts({
          props,
          request: {
            includeSecurityEvents: body["includeSecurityEvents"] === true,
            includeDataSecurity: body["includeDataSecurity"] === true,
            includeDataObservability: body["includeDataObservability"] === true,
            includeExceptions: body["includeExceptions"] === true,
            includeAiInsights: body["includeAiInsights"] === true,
          },
        });

      Response.sendJsonObjectResponse(
        req,
        res,
        counts as unknown as JSONObject,
      );
      return;
    } catch (err) {
      next(err);
      return;
    }
  },
);

export default router;
