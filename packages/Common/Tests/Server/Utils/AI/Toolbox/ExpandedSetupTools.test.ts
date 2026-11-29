import { afterEach, describe, expect, jest, test } from "@jest/globals";
import AlertOnCallRule from "../../../../../Models/DatabaseModels/AlertOnCallRule";
import AlertSeverity from "../../../../../Models/DatabaseModels/AlertSeverity";
import IncidentOnCallRule from "../../../../../Models/DatabaseModels/IncidentOnCallRule";
import IncidentSeverity from "../../../../../Models/DatabaseModels/IncidentSeverity";
import Monitor from "../../../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../../../Models/DatabaseModels/MonitorStatus";
import OnCallDutyPolicy from "../../../../../Models/DatabaseModels/OnCallDutyPolicy";
import Project from "../../../../../Models/DatabaseModels/Project";
import Service from "../../../../../Models/DatabaseModels/Service";
import ServiceLevelObjective from "../../../../../Models/DatabaseModels/ServiceLevelObjective";
import AlertOnCallRuleService from "../../../../../Server/Services/AlertOnCallRuleService";
import AlertSeverityService from "../../../../../Server/Services/AlertSeverityService";
import IncidentOnCallRuleService from "../../../../../Server/Services/IncidentOnCallRuleService";
import IncidentSeverityService from "../../../../../Server/Services/IncidentSeverityService";
import MonitorService from "../../../../../Server/Services/MonitorService";
import MonitorStatusService from "../../../../../Server/Services/MonitorStatusService";
import OnCallDutyPolicyService from "../../../../../Server/Services/OnCallDutyPolicyService";
import PayAsYouGoBillingService from "../../../../../Server/Services/PayAsYouGoBillingService";
import ProjectService from "../../../../../Server/Services/ProjectService";
import ServiceLevelObjectiveService from "../../../../../Server/Services/ServiceLevelObjectiveService";
import ServiceService from "../../../../../Server/Services/ServiceService";
import AIToolbox, {
  ToolCallOutcome,
} from "../../../../../Server/Utils/AI/Toolbox/Index";
import { ApplySetupHealthFixTool } from "../../../../../Server/Utils/AI/Toolbox/SetupHealthFixTools";
import { SetUpMonitorTool } from "../../../../../Server/Utils/AI/Toolbox/SetupMonitorTools";
import { SetUpSloTool } from "../../../../../Server/Utils/AI/Toolbox/SetupSloTools";
import {
  PreparedMutation,
  ToolContext,
} from "../../../../../Server/Utils/AI/Toolbox/ToolTypes";
import CreateBy from "../../../../../Server/Types/Database/CreateBy";
import ActiveMonitorLimit from "../../../../../Server/Utils/Billing/ActiveMonitorLimit";
import ServerProducts from "../../../../../Server/Utils/ServerProducts/ServerProducts";
import {
  describeAIActionSentence,
  describeAIActionWords,
} from "../../../../../Types/AI/AIActionWords";
import { AIToolRefusal } from "../../../../../Types/AI/AIChatTypes";
import {
  APPLY_SETUP_HEALTH_FIX_TOOL_NAME,
  SET_UP_MONITOR_TOOL_NAME,
  SET_UP_SLO_TOOL_NAME,
} from "../../../../../Types/AI/AISetupActions";
import { JSONObject } from "../../../../../Types/JSON";
import MonitorType from "../../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../../Types/ObjectID";
import Permission from "../../../../../Types/Permission";
import SliType from "../../../../../Types/ServiceLevelObjective/SliType";
import { customDomainCaller } from "../../../API/CustomDomainCallers";

/*
 * EXPANDED CONVERSATIONAL SETUP TOOLS (#11669):
 *   - set_up_monitor (SSL, Port, Ping, Metric, Log)
 *   - set_up_slo (Monitor Uptime, Request Success, Request Latency)
 *   - apply_setup_health_fix (turn_on_channel, create_on_call_rule)
 *
 * Every tool is approval-gated in every permission mode (asksInEveryMode) and
 * executes all writes strictly with the signed-in person's props.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const USER_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");

function callerCtx(permissions: Array<Permission>): ToolContext {
  return {
    projectId: PROJECT_ID,
    props: {
      ...customDomainCaller({
        permissions,
        projectId: PROJECT_ID,
      }),
      userId: USER_ID,
    },
  };
}

function mockMonitorSeedsAndBilling(): void {
  jest.spyOn(ServerProducts, "getOff").mockResolvedValue({});
  jest
    .spyOn(PayAsYouGoBillingService, "canUsePayAsYouGo")
    .mockResolvedValue(true);
  jest.spyOn(ActiveMonitorLimit, "getRefusal").mockResolvedValue(null);

  const opStatus: MonitorStatus = new MonitorStatus();
  opStatus._id = new ObjectID(
    "33333333-3333-4333-8333-333333333331",
  ).toString();
  opStatus.isOperationalState = true;

  const offStatus: MonitorStatus = new MonitorStatus();
  offStatus._id = new ObjectID(
    "33333333-3333-4333-8333-333333333332",
  ).toString();
  offStatus.isOfflineState = true;

  jest
    .spyOn(MonitorStatusService, "findBy")
    .mockResolvedValue([opStatus, offStatus]);

  const incSev: IncidentSeverity = new IncidentSeverity();
  incSev._id = new ObjectID("33333333-3333-4333-8333-333333333333").toString();
  incSev.name = "Critical";
  incSev.isArchived = false;
  jest.spyOn(IncidentSeverityService, "findBy").mockResolvedValue([incSev]);

  const alertSev: AlertSeverity = new AlertSeverity();
  alertSev._id = new ObjectID(
    "33333333-3333-4333-8333-333333333334",
  ).toString();
  alertSev.isArchived = false;
  jest.spyOn(AlertSeverityService, "findBy").mockResolvedValue([alertSev]);
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("approval gating across all three expanded setup tools", () => {
  test.each([
    SET_UP_MONITOR_TOOL_NAME,
    SET_UP_SLO_TOOL_NAME,
    APPLY_SETUP_HEALTH_FIX_TOOL_NAME,
  ])(
    "%s is registered as a setup action and asks in every mode",
    (name: string) => {
      expect(AIToolbox.isSetupAction(name)).toBe(true);
      expect(AIToolbox.isMutationTool(name)).toBe(true);
      expect(
        AIToolbox.asksInEveryMode({ name, args: {}, prepared: undefined }),
      ).toBe(true);
    },
  );
});

describe("set_up_monitor (SSL, Port, Ping, Metric, Log)", () => {
  test("creates an SSL certificate monitor as the signed-in person with custom warningDays", async () => {
    mockMonitorSeedsAndBilling();
    const createdId: ObjectID = ObjectID.generate();
    const createSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(MonitorService, "create")
      .mockImplementation(async (createBy: CreateBy<Monitor>) => {
        const saved: Monitor = createBy.data as Monitor;
        saved._id = createdId.toString();
        return saved;
      });

    const ctx: ToolContext = callerCtx([Permission.ProjectOwner]);
    const args: JSONObject = {
      kind: "ssl",
      address: "api.example.com",
      warningDays: 21,
    };

    const refusal: ToolCallOutcome | null = await AIToolbox.checkBeforeApproval(
      {
        name: SET_UP_MONITOR_TOOL_NAME,
        args,
        ctx,
      },
    );
    expect(refusal).toBeNull();

    const prepared: PreparedMutation = await SetUpMonitorTool.prepareMutation!(
      args,
      ctx,
    );
    expect(
      describeAIActionWords({
        title: prepared.title!,
        description: prepared.description,
      }).description,
    ).toContain("21 days before expiry");

    const outcome: ToolCallOutcome = await AIToolbox.executeTool({
      name: SET_UP_MONITOR_TOOL_NAME,
      args: prepared.arguments,
      ctx,
    });

    expect(outcome.success).toBe(true);
    expect(createSpy).toHaveBeenCalledTimes(1);
    const call: CreateBy<Monitor> = createSpy.mock
      .calls[0]![0] as CreateBy<Monitor>;
    expect(call.props).toBe(ctx.props);
    expect((call.data as Monitor).monitorType).toBe(MonitorType.SSLCertificate);
    expect((call.data as Monitor).monitoringInterval).toBe("0 * * * *");
    expect(outcome.result?.citationTarget?.params?.["monitorId"]).toBe(
      createdId.toString(),
    );
  });

  test("refuses a Port monitor without a valid TCP port and creates a valid Port monitor when supplied", async () => {
    mockMonitorSeedsAndBilling();
    const ctx: ToolContext = callerCtx([Permission.ProjectOwner]);

    const badPort: ToolCallOutcome | null = await AIToolbox.checkBeforeApproval(
      {
        name: SET_UP_MONITOR_TOOL_NAME,
        args: { kind: "port", address: "db.internal", port: 99999 },
        ctx,
      },
    );
    expect(badPort?.success).toBe(false);
    expect(badPort?.textForLlm).toContain("1 and 65535");

    const createSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(MonitorService, "create")
      .mockImplementation(async (createBy: CreateBy<Monitor>) => {
        const saved: Monitor = createBy.data as Monitor;
        saved._id = ObjectID.generate().toString();
        return saved;
      });

    const outcome: ToolCallOutcome = await AIToolbox.executeTool({
      name: SET_UP_MONITOR_TOOL_NAME,
      args: { kind: "port", address: "db.internal", port: 5432 },
      ctx,
    });

    expect(outcome.success).toBe(true);
    expect(createSpy).toHaveBeenCalledTimes(1);
    const saved: Monitor = (createSpy.mock.calls[0]![0] as CreateBy<Monitor>)
      .data as Monitor;
    expect(saved.monitorType).toBe(MonitorType.Port);
    expect(
      saved.monitorSteps?.data?.monitorStepsInstanceArray[0]?.data?.monitorDestinationPort?.toNumber(),
    ).toBe(5432);
  });

  test("creates Ping, Metric (with threshold), and Log monitors cleanly", async () => {
    mockMonitorSeedsAndBilling();
    const ctx: ToolContext = callerCtx([Permission.ProjectOwner]);
    const createdMonitors: Array<Monitor> = [];

    jest
      .spyOn(MonitorService, "create")
      .mockImplementation(async (createBy: CreateBy<Monitor>) => {
        const saved: Monitor = createBy.data as Monitor;
        saved._id = ObjectID.generate().toString();
        createdMonitors.push(saved);
        return saved;
      });

    const pingOutcome: ToolCallOutcome = await AIToolbox.executeTool({
      name: SET_UP_MONITOR_TOOL_NAME,
      args: { kind: "ping", address: "1.1.1.1" },
      ctx,
    });
    expect(pingOutcome.success).toBe(true);

    const metricOutcome: ToolCallOutcome = await AIToolbox.executeTool({
      name: SET_UP_MONITOR_TOOL_NAME,
      args: {
        kind: "metric",
        metricName: "system.cpu.utilization",
        threshold: 0.85,
        operator: "greater_than",
      },
      ctx,
    });
    expect(metricOutcome.success).toBe(true);

    const logOutcome: ToolCallOutcome = await AIToolbox.executeTool({
      name: SET_UP_MONITOR_TOOL_NAME,
      args: {
        kind: "log",
        logSeverity: "Error",
        logContains: "OOMKilled",
        threshold: 3,
      },
      ctx,
    });
    expect(logOutcome.success).toBe(true);

    expect(
      createdMonitors.map((m: Monitor) => {
        return m.monitorType;
      }),
    ).toEqual([MonitorType.Ping, MonitorType.Metrics, MonitorType.Logs]);
  });
});

describe("set_up_slo", () => {
  test("creates a Monitor Uptime SLO resolving monitor names and writing as the person", async () => {
    jest.spyOn(ServerProducts, "getOff").mockResolvedValue({});
    const monitor: Monitor = new Monitor();
    monitor._id = ObjectID.generate().toString();
    monitor.name = "Checkout API";
    jest.spyOn(MonitorService, "findBy").mockResolvedValue([monitor]);

    const sloId: ObjectID = ObjectID.generate();
    const createSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ServiceLevelObjectiveService, "create")
      .mockImplementation(async (createBy: CreateBy<ServiceLevelObjective>) => {
        const saved: ServiceLevelObjective =
          createBy.data as ServiceLevelObjective;
        saved._id = sloId.toString();
        return saved;
      });

    const ctx: ToolContext = callerCtx([Permission.ProjectOwner]);
    const args: JSONObject = {
      name: "Checkout Uptime SLO",
      sliType: "monitor_uptime",
      targetPercentage: 99.95,
      windowDays: 30,
      monitors: ["Checkout API"],
    };

    expect(
      await AIToolbox.checkBeforeApproval({
        name: SET_UP_SLO_TOOL_NAME,
        args,
        ctx,
      }),
    ).toBeNull();

    const prepared: PreparedMutation = await SetUpSloTool.prepareMutation!(
      args,
      ctx,
    );
    expect(describeAIActionSentence(prepared.title!)).toContain(
      "Checkout Uptime SLO",
    );

    const outcome: ToolCallOutcome = await AIToolbox.executeTool({
      name: SET_UP_SLO_TOOL_NAME,
      args: prepared.arguments,
      ctx,
    });

    expect(outcome.success).toBe(true);
    expect(createSpy).toHaveBeenCalledTimes(1);
    const call: CreateBy<ServiceLevelObjective> = createSpy.mock
      .calls[0]![0] as CreateBy<ServiceLevelObjective>;
    expect(call.props).toBe(ctx.props);
    expect((call.data as ServiceLevelObjective).sliType).toBe(
      SliType.MonitorUptime,
    );
    expect((call.data as ServiceLevelObjective).targetPercentage).toBe(99.95);
    expect((call.data as ServiceLevelObjective).windowDays).toBe(30);
    expect(outcome.result?.citationTarget?.params?.["sloId"]).toBe(
      sloId.toString(),
    );
  });

  test("validates latencyThresholdMs for Request Latency SLOs and creates when valid", async () => {
    jest.spyOn(ServerProducts, "getOff").mockResolvedValue({});
    const service: Service = new Service();
    service._id = ObjectID.generate().toString();
    service.name = "checkout";
    jest.spyOn(ServiceService, "findBy").mockResolvedValue([service]);

    const ctx: ToolContext = callerCtx([Permission.ProjectOwner]);

    const missingLatency: ToolCallOutcome | null =
      await AIToolbox.checkBeforeApproval({
        name: SET_UP_SLO_TOOL_NAME,
        args: { sliType: "request_latency", services: ["checkout"] },
        ctx,
      });
    expect(missingLatency?.success).toBe(false);
    expect(missingLatency?.textForLlm).toContain("latencyThresholdMs");

    const createSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ServiceLevelObjectiveService, "create")
      .mockImplementation(async (createBy: CreateBy<ServiceLevelObjective>) => {
        const saved: ServiceLevelObjective =
          createBy.data as ServiceLevelObjective;
        saved._id = ObjectID.generate().toString();
        return saved;
      });

    const outcome: ToolCallOutcome = await AIToolbox.executeTool({
      name: SET_UP_SLO_TOOL_NAME,
      args: {
        sliType: "request_latency",
        services: ["checkout"],
        latencyThresholdMs: 300,
        targetPercentage: 99,
      },
      ctx,
    });

    expect(outcome.success).toBe(true);
    const saved: ServiceLevelObjective = (
      createSpy.mock.calls[0]![0] as CreateBy<ServiceLevelObjective>
    ).data as ServiceLevelObjective;
    expect(saved.sliType).toBe(SliType.RequestLatency);
    expect(saved.latencyThresholdInMilliseconds).toBe(300);
  });
});

describe("apply_setup_health_fix", () => {
  test("turn_on_channel enforces billing/owner permission, refuses when already on, and enables SMS as the person", async () => {
    jest.spyOn(ServerProducts, "getOff").mockResolvedValue({});

    // ProjectAdmin without ManageProjectBilling cannot enable billed channels.
    const denied: ToolCallOutcome | null = await AIToolbox.checkBeforeApproval({
      name: APPLY_SETUP_HEALTH_FIX_TOOL_NAME,
      args: { fix: "turn_on_channel", channel: "sms" },
      ctx: callerCtx([Permission.ProjectAdmin]),
    });
    expect(denied?.refusal).toBe(AIToolRefusal.Permission);

    const ownerCtx: ToolContext = callerCtx([Permission.ProjectOwner]);

    // Refuses when already enabled.
    const alreadyOnProject: Project = new Project();
    alreadyOnProject._id = PROJECT_ID.toString();
    alreadyOnProject.enableSmsNotifications = true;
    const findSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ProjectService, "findOneById")
      .mockResolvedValue(alreadyOnProject);

    const alreadyRefused: ToolCallOutcome | null =
      await AIToolbox.checkBeforeApproval({
        name: APPLY_SETUP_HEALTH_FIX_TOOL_NAME,
        args: { fix: "turn_on_channel", channel: "sms" },
        ctx: ownerCtx,
      });
    expect(alreadyRefused?.success).toBe(false);
    expect(alreadyRefused?.textForLlm).toContain("already turned on");

    // Enables when off.
    const offProject: Project = new Project();
    offProject._id = PROJECT_ID.toString();
    offProject.enableSmsNotifications = false;
    findSpy.mockResolvedValue(offProject);

    const updateSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ProjectService, "updateOneById")
      .mockResolvedValue(undefined as never);

    const prepared: PreparedMutation =
      await ApplySetupHealthFixTool.prepareMutation!(
        { fix: "turn_on_channel", channel: "sms" },
        ownerCtx,
      );
    expect(
      describeAIActionWords({
        title: prepared.title!,
        description: prepared.description,
      }).description,
    ).toContain("notification balance");

    const outcome: ToolCallOutcome = await AIToolbox.executeTool({
      name: APPLY_SETUP_HEALTH_FIX_TOOL_NAME,
      args: prepared.arguments,
      ctx: ownerCtx,
    });

    expect(outcome.success).toBe(true);
    expect(updateSpy).toHaveBeenCalledWith({
      id: PROJECT_ID,
      data: { enableSmsNotifications: true },
      props: ownerCtx.props,
    });
  });

  test("create_on_call_rule creates catch-all Incident and Alert On-Call Rules for an unused policy", async () => {
    jest.spyOn(ServerProducts, "getOff").mockResolvedValue({});
    const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
    policy._id = ObjectID.generate().toString();
    policy.name = "Primary SRE";
    jest.spyOn(OnCallDutyPolicyService, "findBy").mockResolvedValue([policy]);
    jest.spyOn(IncidentOnCallRuleService, "findBy").mockResolvedValue([]);
    jest.spyOn(AlertOnCallRuleService, "findBy").mockResolvedValue([]);

    const incCreateSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(IncidentOnCallRuleService, "create")
      .mockImplementation(async (createBy: CreateBy<IncidentOnCallRule>) => {
        const saved: IncidentOnCallRule = createBy.data as IncidentOnCallRule;
        saved._id = ObjectID.generate().toString();
        return saved;
      });
    const alertCreateSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(AlertOnCallRuleService, "create")
      .mockImplementation(async (createBy: CreateBy<AlertOnCallRule>) => {
        const saved: AlertOnCallRule = createBy.data as AlertOnCallRule;
        saved._id = ObjectID.generate().toString();
        return saved;
      });

    const ctx: ToolContext = callerCtx([Permission.ProjectAdmin]);
    const args: JSONObject = { fix: "create_on_call_rule", target: "both" };

    expect(
      await AIToolbox.checkBeforeApproval({
        name: APPLY_SETUP_HEALTH_FIX_TOOL_NAME,
        args,
        ctx,
      }),
    ).toBeNull();

    const outcome: ToolCallOutcome = await AIToolbox.executeTool({
      name: APPLY_SETUP_HEALTH_FIX_TOOL_NAME,
      args,
      ctx,
    });

    expect(outcome.success).toBe(true);
    expect(incCreateSpy).toHaveBeenCalledTimes(1);
    expect(alertCreateSpy).toHaveBeenCalledTimes(1);
    expect(
      (incCreateSpy.mock.calls[0]![0] as CreateBy<IncidentOnCallRule>).props,
    ).toBe(ctx.props);
    expect(
      (alertCreateSpy.mock.calls[0]![0] as CreateBy<AlertOnCallRule>).props,
    ).toBe(ctx.props);
    expect(outcome.result?.dataForLlm).toContain("Primary SRE");
  });
});
