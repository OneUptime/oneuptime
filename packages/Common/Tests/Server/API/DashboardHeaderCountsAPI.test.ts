import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { computeDashboardHeaderCounts } from "../../../Server/API/DashboardHeaderCountsAPI";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import AlertService from "../../../Server/Services/AlertService";
import AlertStateService from "../../../Server/Services/AlertStateService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import TeamMemberService from "../../../Server/Services/TeamMemberService";
import SecurityCaseStatusService from "../../../Server/Services/SecurityCaseStatusService";
import SecurityCaseService from "../../../Server/Services/SecurityCaseService";
import SecurityPlaybookRunService from "../../../Server/Services/SecurityPlaybookRunService";
import DataSecurityIssueService from "../../../Server/Services/DataSecurityIssueService";
import TelemetryExceptionService from "../../../Server/Services/TelemetryExceptionService";
import AIInsightService from "../../../Server/Services/AIInsightService";
import DataObservabilityAttentionCount from "../../../Server/Utils/DataObservability/DataObservabilityAttentionCount";
import DataObservabilityReadScope from "../../../Server/Utils/DataObservability/DataObservabilityReadScope";
import SecurityCaseStatus from "../../../Models/DatabaseModels/SecurityCaseStatus";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { DashboardHeaderCountsResponse } from "../../../Types/Dashboard/DashboardHeaderCounts";
import NotAuthenticatedException from "../../../Types/Exception/NotAuthenticatedException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import PositiveNumber from "../../../Types/PositiveNumber";
import UserType from "../../../Types/UserType";
import { getUnresolvedExceptionsClauses } from "../../../Types/Telemetry/UnresolvedExceptions";

const USER_ID: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const OPEN_STATUS_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const CLOSED_STATUS_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);

function makeUserProps(options?: {
  tenantId?: ObjectID | undefined;
  permissions?: Array<Permission> | undefined;
}): DatabaseCommonInteractionProps {
  const perms: Array<Permission> = options?.permissions ?? [
    Permission.ProjectOwner,
  ];
  return {
    userId: USER_ID,
    userType: UserType.User,
    tenantId: options?.tenantId,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        projectId: PROJECT_ID,
        permissions: perms.map((permission: Permission) => {
          return {
            permission,
            labelIds: [],
            _type: "UserPermission" as const,
          };
        }),
        _type: "UserTenantAccessPermission" as const,
      },
    },
  };
}

function makeStatus(
  id: ObjectID,
  order: number,
  isClosed: boolean,
): SecurityCaseStatus {
  const status: SecurityCaseStatus = new SecurityCaseStatus();
  status.id = id;
  status.order = order;
  status.isNewStatus = !isClosed;
  status.isClosedStatus = isClosed;
  return status;
}

describe("DashboardHeaderCountsAPI (computeDashboardHeaderCounts)", () => {
  let incidentCountSpy: ReturnType<typeof jest.spyOn>;
  let alertCountSpy: ReturnType<typeof jest.spyOn>;
  let alertEpisodeCountSpy: ReturnType<typeof jest.spyOn>;
  let incidentEpisodeCountSpy: ReturnType<typeof jest.spyOn>;
  let teamMemberCountSpy: ReturnType<typeof jest.spyOn>;
  let securityCaseStatusFindSpy: ReturnType<typeof jest.spyOn>;
  let securityCaseCountSpy: ReturnType<typeof jest.spyOn>;
  let securityPlaybookCountSpy: ReturnType<typeof jest.spyOn>;
  let dataSecurityCountSpy: ReturnType<typeof jest.spyOn>;
  let dataObservabilityScopeSpy: ReturnType<typeof jest.spyOn>;
  let dataObservabilityCountSpy: ReturnType<typeof jest.spyOn>;
  let exceptionCountSpy: ReturnType<typeof jest.spyOn>;
  let aiInsightCountSpy: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    jest.restoreAllMocks();

    incidentCountSpy = jest
      .spyOn(IncidentService, "countBy")
      .mockResolvedValue(new PositiveNumber(3));
    alertCountSpy = jest
      .spyOn(AlertService, "countBy")
      .mockResolvedValue(new PositiveNumber(5));
    alertEpisodeCountSpy = jest
      .spyOn(AlertEpisodeService, "countBy")
      .mockResolvedValue(new PositiveNumber(2));
    incidentEpisodeCountSpy = jest
      .spyOn(IncidentEpisodeService, "countBy")
      .mockResolvedValue(new PositiveNumber(1));
    teamMemberCountSpy = jest
      .spyOn(TeamMemberService, "countBy")
      .mockResolvedValue(new PositiveNumber(4));
    securityCaseStatusFindSpy = jest
      .spyOn(SecurityCaseStatusService, "findBy")
      .mockResolvedValue([
        makeStatus(OPEN_STATUS_ID, 1, false),
        makeStatus(CLOSED_STATUS_ID, 2, true),
      ]);
    securityCaseCountSpy = jest
      .spyOn(SecurityCaseService, "countBy")
      .mockResolvedValue(new PositiveNumber(7));
    securityPlaybookCountSpy = jest
      .spyOn(SecurityPlaybookRunService, "countBy")
      .mockResolvedValue(new PositiveNumber(6));
    dataSecurityCountSpy = jest
      .spyOn(DataSecurityIssueService, "countBy")
      .mockResolvedValue(new PositiveNumber(8));
    dataObservabilityScopeSpy = jest
      .spyOn(DataObservabilityReadScope, "get")
      .mockResolvedValue({} as never);
    dataObservabilityCountSpy = jest
      .spyOn(DataObservabilityAttentionCount, "count")
      .mockResolvedValue(9);
    exceptionCountSpy = jest
      .spyOn(TelemetryExceptionService, "countBy")
      .mockResolvedValue(new PositiveNumber(10));
    aiInsightCountSpy = jest
      .spyOn(AIInsightService, "countBy")
      .mockResolvedValue(new PositiveNumber(11));
  });

  test("rejects anonymous callers with 401 NotAuthenticatedException", async () => {
    await expect(
      computeDashboardHeaderCounts({
        props: { userType: UserType.Public },
        request: {},
      }),
    ).rejects.toThrow(NotAuthenticatedException);
  });

  test("rejects API-key callers without a logged-in user session", async () => {
    await expect(
      computeDashboardHeaderCounts({
        props: {
          userType: UserType.API,
          tenantId: PROJECT_ID,
        },
        request: {},
      }),
    ).rejects.toThrow(NotAuthorizedException);
  });

  test("runs all requested counts in parallel using caller permissions and NEVER isRoot: true", async () => {
    const result: DashboardHeaderCountsResponse =
      await computeDashboardHeaderCounts({
        props: makeUserProps({ tenantId: PROJECT_ID }),
        request: {
          includeSecurityEvents: true,
          includeDataSecurity: true,
          includeDataObservability: true,
          includeExceptions: true,
          includeAiInsights: true,
        },
      });

    expect(result).toEqual({
      incidentsCount: 3,
      alertsCount: 5,
      alertEpisodesCount: 2,
      incidentEpisodesCount: 1,
      invitationsCount: 4,
      securityCasesCount: 7,
      securityApprovalsCount: 6,
      dataSecurityIssuesCount: 8,
      dataObservabilityIssuesCount: 9,
      unresolvedExceptionsCount: 10,
      aiInsightsCount: 11,
    });

    // Multi-tenant calls must carry isMultiTenantRequest: true, tenantId: undefined, and NEVER isRoot: true.
    for (const spy of [
      incidentCountSpy,
      alertCountSpy,
      alertEpisodeCountSpy,
      incidentEpisodeCountSpy,
      teamMemberCountSpy,
    ]) {
      expect(spy).toHaveBeenCalledTimes(1);
      const callArg: { props: DatabaseCommonInteractionProps } = spy.mock
        .calls[0]![0] as { props: DatabaseCommonInteractionProps };
      expect(callArg.props.isRoot).toBe(false);
      expect(callArg.props.isMultiTenantRequest).toBe(true);
      expect(callArg.props.tenantId).toBeUndefined();
      expect(callArg.props.userId?.toString()).toBe(USER_ID.toString());
    }

    // Project-scoped calls must carry tenantId and NEVER isRoot: true.
    for (const spy of [
      securityCaseStatusFindSpy,
      securityCaseCountSpy,
      securityPlaybookCountSpy,
      dataSecurityCountSpy,
      exceptionCountSpy,
      aiInsightCountSpy,
    ]) {
      expect(spy).toHaveBeenCalledTimes(1);
      const callArg: { props: DatabaseCommonInteractionProps } = spy.mock
        .calls[0]![0] as { props: DatabaseCommonInteractionProps };
      expect(callArg.props.isRoot).toBe(false);
      expect(callArg.props.isMultiTenantRequest).toBeUndefined();
      expect(callArg.props.tenantId?.toString()).toBe(PROJECT_ID.toString());
    }

    expect(dataObservabilityScopeSpy).toHaveBeenCalledTimes(1);
    expect(dataObservabilityCountSpy).toHaveBeenCalledTimes(1);
  });

  test("skips inactive product queries completely when flags are false", async () => {
    const result: DashboardHeaderCountsResponse =
      await computeDashboardHeaderCounts({
        props: makeUserProps({ tenantId: PROJECT_ID }),
        request: {
          includeSecurityEvents: false,
          includeDataSecurity: false,
          includeDataObservability: false,
          includeExceptions: false,
          includeAiInsights: false,
        },
      });

    expect(result.incidentsCount).toBe(3);
    expect(result.alertsCount).toBe(5);
    expect(result.securityCasesCount).toBe(0);
    expect(result.securityApprovalsCount).toBe(0);
    expect(result.dataSecurityIssuesCount).toBe(0);
    expect(result.dataObservabilityIssuesCount).toBe(0);
    expect(result.unresolvedExceptionsCount).toBe(0);
    expect(result.aiInsightsCount).toBe(0);

    expect(securityCaseStatusFindSpy).not.toHaveBeenCalled();
    expect(securityCaseCountSpy).not.toHaveBeenCalled();
    expect(securityPlaybookCountSpy).not.toHaveBeenCalled();
    expect(dataSecurityCountSpy).not.toHaveBeenCalled();
    expect(dataObservabilityCountSpy).not.toHaveBeenCalled();
    expect(exceptionCountSpy).not.toHaveBeenCalled();
    expect(aiInsightCountSpy).not.toHaveBeenCalled();
  });

  test("does not query project-scoped models when caller lacks membership in the requested tenantId", async () => {
    const result: DashboardHeaderCountsResponse =
      await computeDashboardHeaderCounts({
        props: makeUserProps({ tenantId: OTHER_PROJECT_ID }),
        request: {
          includeSecurityEvents: true,
          includeDataSecurity: true,
          includeDataObservability: true,
          includeExceptions: true,
          includeAiInsights: true,
        },
      });

    expect(result.incidentsCount).toBe(3);
    expect(result.securityCasesCount).toBe(0);
    expect(result.dataObservabilityIssuesCount).toBe(0);
    expect(result.unresolvedExceptionsCount).toBe(0);

    expect(securityCaseStatusFindSpy).not.toHaveBeenCalled();
    expect(dataObservabilityCountSpy).not.toHaveBeenCalled();
    expect(exceptionCountSpy).not.toHaveBeenCalled();
  });

  test("isolates per-count permission refusals so other counts still succeed", async () => {
    alertCountSpy.mockRejectedValueOnce(
      new NotAuthorizedException("No read permission for alerts"),
    );
    exceptionCountSpy.mockRejectedValueOnce(
      new NotAuthorizedException("No read permission for exceptions"),
    );

    const result: DashboardHeaderCountsResponse =
      await computeDashboardHeaderCounts({
        props: makeUserProps({
          tenantId: PROJECT_ID,
          permissions: [Permission.ReadProjectIncident],
        }),
        request: {
          includeDataObservability: true,
          includeExceptions: true,
        },
      });

    expect(result.incidentsCount).toBe(3);
    expect(result.alertsCount).toBe(0);
    expect(result.unresolvedExceptionsCount).toBe(0);
    // Caller lacks DataObservability read permissions, so attention count degrades cleanly to 0.
    expect(result.dataObservabilityIssuesCount).toBe(0);
    expect(dataObservabilityCountSpy).not.toHaveBeenCalled();
  });

  /*
   * #13131: the bell's link opens the Exceptions list on a window covering
   * every exception this counts. It counts with the clauses the list's link
   * is built for (getUnresolvedExceptionsClauses): no time limit, no class.
   */
  test("counts unresolved exceptions by the shared clauses, with no time limit", async () => {
    await computeDashboardHeaderCounts({
      props: makeUserProps({ tenantId: PROJECT_ID }),
      request: { includeExceptions: true },
    });

    expect(exceptionCountSpy).toHaveBeenCalledTimes(1);
    const callArg: { query: Record<string, unknown> } = exceptionCountSpy.mock
      .calls[0]![0] as { query: Record<string, unknown> };
    expect(callArg.query).toEqual({
      projectId: PROJECT_ID,
      ...getUnresolvedExceptionsClauses(),
    });
    expect(callArg.query["lastSeenAt"]).toBeUndefined();
    expect(callArg.query["errorClass"]).toBeUndefined();
  });

  test("resolves created state IDs from cached state lists across caller projects to avoid cross-tenant state joins (#11923)", async () => {
    const incidentState1: ObjectID = ObjectID.generate();
    const incidentState2: ObjectID = ObjectID.generate();
    const alertState1: ObjectID = ObjectID.generate();
    const alertState2: ObjectID = ObjectID.generate();

    const getCreatedIncidentStatesSpy: SpyInstance<
      typeof IncidentStateService.getCreatedIncidentStateIds
    > = jest
      .spyOn(IncidentStateService, "getCreatedIncidentStateIds")
      .mockImplementation(async (pid: ObjectID) => {
        return pid.toString() === PROJECT_ID.toString()
          ? [incidentState1]
          : [incidentState2];
      });
    const getCreatedAlertStatesSpy: SpyInstance<
      typeof AlertStateService.getCreatedAlertStateIds
    > = jest
      .spyOn(AlertStateService, "getCreatedAlertStateIds")
      .mockImplementation(async (pid: ObjectID) => {
        return pid.toString() === PROJECT_ID.toString()
          ? [alertState1]
          : [alertState2];
      });

    const props: DatabaseCommonInteractionProps = {
      ...makeUserProps({ tenantId: PROJECT_ID }),
      userGlobalAccessPermission: {
        projectIds: [PROJECT_ID, OTHER_PROJECT_ID, PROJECT_ID],
        globalPermissions: [],
        _type: "UserGlobalAccessPermission",
      },
    };

    const result: DashboardHeaderCountsResponse =
      await computeDashboardHeaderCounts({
        props,
        request: {},
      });

    expect(result.incidentsCount).toBe(3);
    expect(result.alertsCount).toBe(5);
    expect(result.alertEpisodesCount).toBe(2);
    expect(result.incidentEpisodesCount).toBe(1);

    // Deduplicated across the two unique projects and shared across records + episodes.
    expect(getCreatedIncidentStatesSpy).toHaveBeenCalledTimes(2);
    expect(getCreatedAlertStatesSpy).toHaveBeenCalledTimes(2);

    for (const spy of [incidentCountSpy, incidentEpisodeCountSpy]) {
      const callArg: { query: Record<string, unknown> } = spy.mock
        .calls[0]![0] as { query: Record<string, unknown> };
      expect(callArg.query["currentIncidentState"]).toBeUndefined();
      expect(callArg.query["currentIncidentStateId"]).toBeDefined();
    }

    for (const spy of [alertCountSpy, alertEpisodeCountSpy]) {
      const callArg: { query: Record<string, unknown> } = spy.mock
        .calls[0]![0] as { query: Record<string, unknown> };
      expect(callArg.query["currentAlertState"]).toBeUndefined();
      expect(callArg.query["currentAlertStateId"]).toBeDefined();
    }
  });

  test("short-circuits to 0 without querying Incident/Alert when caller projects have no created states", async () => {
    jest
      .spyOn(IncidentStateService, "getCreatedIncidentStateIds")
      .mockResolvedValue([]);
    jest
      .spyOn(AlertStateService, "getCreatedAlertStateIds")
      .mockResolvedValue([]);

    const props: DatabaseCommonInteractionProps = {
      ...makeUserProps({ tenantId: PROJECT_ID }),
      userGlobalAccessPermission: {
        projectIds: [PROJECT_ID],
        globalPermissions: [],
        _type: "UserGlobalAccessPermission",
      },
    };

    const result: DashboardHeaderCountsResponse =
      await computeDashboardHeaderCounts({
        props,
        request: {},
      });

    expect(result.incidentsCount).toBe(0);
    expect(result.alertsCount).toBe(0);
    expect(result.alertEpisodesCount).toBe(0);
    expect(result.incidentEpisodesCount).toBe(0);

    expect(incidentCountSpy).not.toHaveBeenCalled();
    expect(alertCountSpy).not.toHaveBeenCalled();
    expect(alertEpisodeCountSpy).not.toHaveBeenCalled();
    expect(incidentEpisodeCountSpy).not.toHaveBeenCalled();
  });

  test("falls back to the relation filter if created state ID resolution fails", async () => {
    jest
      .spyOn(IncidentStateService, "getCreatedIncidentStateIds")
      .mockRejectedValue(new Error("cache unavailable"));
    jest
      .spyOn(AlertStateService, "getCreatedAlertStateIds")
      .mockRejectedValue(new Error("cache unavailable"));

    const props: DatabaseCommonInteractionProps = {
      ...makeUserProps({ tenantId: PROJECT_ID }),
      userGlobalAccessPermission: {
        projectIds: [PROJECT_ID],
        globalPermissions: [],
        _type: "UserGlobalAccessPermission",
      },
    };

    const result: DashboardHeaderCountsResponse =
      await computeDashboardHeaderCounts({
        props,
        request: {},
      });

    expect(result.incidentsCount).toBe(3);
    expect(result.alertsCount).toBe(5);

    const incidentCall: { query: Record<string, unknown> } = incidentCountSpy
      .mock.calls[0]![0] as { query: Record<string, unknown> };
    expect(incidentCall.query).toEqual({
      currentIncidentState: { isCreatedState: true },
    });

    const alertCall: { query: Record<string, unknown> } = alertCountSpy.mock
      .calls[0]![0] as { query: Record<string, unknown> };
    expect(alertCall.query).toEqual({
      currentAlertState: { isCreatedState: true },
    });
  });
});
