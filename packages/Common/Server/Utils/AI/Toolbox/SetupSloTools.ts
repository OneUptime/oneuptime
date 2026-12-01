import { getNumbersTakenNameData } from "../../../../Types/Database/RequiredUniqueNames";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import Service from "../../../../Models/DatabaseModels/Service";
import ServiceLevelObjective from "../../../../Models/DatabaseModels/ServiceLevelObjective";
import {
  AI_ACTION_CARD_KINDS,
  AI_ACTION_CARD_LINES,
  AI_ACTION_LINES,
  AI_ACTION_TITLES,
  AIActionSentence,
  aiActionFigure,
  aiActionList,
  aiActionSentence,
  aiActionTerm,
} from "../../../../Types/AI/AIActionWords";
import { AIChatCitationTargetType } from "../../../../Types/AI/AIChatTypes";
import { AI_TOOL_CITATIONS } from "../../../../Types/AI/AIReadTableWords";
import {
  SET_UP_MONITOR_TOOL_NAME,
  SET_UP_WEBSITE_MONITORING_TOOL_NAME,
} from "../../../../Types/AI/AISetupActions";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import SliType from "../../../../Types/ServiceLevelObjective/SliType";
import SloMultiMonitorMode from "../../../../Types/ServiceLevelObjective/SloMultiMonitorMode";
import SloWindowType from "../../../../Types/ServiceLevelObjective/SloWindowType";
import {
  WebsiteAddress,
  parseWebsiteAddress,
} from "../../../../Utils/GuidedSetup/WebsiteMonitorRecords";
import MonitorService from "../../../Services/MonitorService";
import ServiceLevelObjectiveService, {
  SLO_MAX_LATENCY_THRESHOLD_IN_MILLISECONDS,
} from "../../../Services/ServiceLevelObjectiveService";
import ServiceService from "../../../Services/ServiceService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import { citationSentence } from "./ReadTableWords";
import { quotedName, readNames } from "./SetupPlan";
import { SETUP_PLAN_ORDER } from "./SetupPlanOrder";
import {
  ObservabilityTool,
  PlannedToolCall,
  PreparedMutation,
  SetupActionRefusal,
  ToolArgs,
  ToolContext,
  ToolExecutionResult,
} from "./ToolTypes";
import WidgetBuilder from "./WidgetBuilder";

/*
 * CONVERSATIONAL SLO SETUP (#11669): creates a basic Service Level Objective
 * (Monitor Uptime, Request Success, or Request Latency) with a target % and
 * rolling compliance window, always gated by an approval card and written as
 * the signed-in person.
 */

export const SETUP_SLO_SLI_TYPES: ReadonlyArray<string> = [
  "monitor_uptime",
  "request_success",
  "request_latency",
];

const DEFAULT_SLO_TARGET_PERCENTAGE: number = 99.9;
const DEFAULT_SLO_WINDOW_DAYS: number = 30;
const MIN_SLO_WINDOW_DAYS: number = 1;
const MAX_SLO_WINDOW_DAYS: number = 365;

interface ResolvedRecordRef {
  id: ObjectID;
  name: string;
}

interface ParsedSloPlan {
  name: string;
  description?: string | undefined;
  sliType: SliType;
  targetPercentage: number;
  windowDays: number;
  monitors: Array<ResolvedRecordRef>;
  plannedMonitorNames: Array<string>;
  services: Array<ResolvedRecordRef>;
  latencyThresholdMs?: number | undefined;
}

type SloPlanReading = { refused: SetupActionRefusal } | { plan: ParsedSloPlan };

function resolveSliType(args: JSONObject): SliType | null {
  const raw: string = (ToolArgs.getString(args, "sliType") || "")
    .trim()
    .toLowerCase();

  if (raw === "monitor_uptime" || raw === "monitor uptime") {
    return SliType.MonitorUptime;
  }

  if (raw === "request_success" || raw === "request success") {
    return SliType.RequestSuccess;
  }

  if (raw === "request_latency" || raw === "request latency") {
    return SliType.RequestLatency;
  }

  if (raw) {
    return null;
  }

  // Infer sensibly when omitted.
  if (ToolArgs.getOptionalNumber(args, "latencyThresholdMs") !== undefined) {
    return SliType.RequestLatency;
  }

  if (readNames(args, "services").length > 0) {
    return SliType.RequestSuccess;
  }

  return SliType.MonitorUptime;
}

function getPlannedMonitorNamesInSamePlan(
  plannedCalls: ReadonlyArray<PlannedToolCall> | undefined,
): Array<string> {
  const names: Array<string> = [];

  for (const call of plannedCalls || []) {
    const callArgs: JSONObject = call.arguments || {};

    if (call.name === SET_UP_WEBSITE_MONITORING_TOOL_NAME) {
      const address: WebsiteAddress | null = parseWebsiteAddress(
        ToolArgs.getString(callArgs, "address") || "",
      );

      if (address && !names.includes(address.monitorName)) {
        names.push(address.monitorName);
      }
    }

    if (call.name === SET_UP_MONITOR_TOOL_NAME) {
      const name: string =
        ToolArgs.getString(callArgs, "name") ||
        ToolArgs.getString(callArgs, "address") ||
        "";

      if (name && !names.includes(name)) {
        names.push(name);
      }
    }
  }

  return names;
}

async function resolveMonitorsByNameOrId(
  ctx: ToolContext,
  requested: ReadonlyArray<string>,
): Promise<{ found: Array<ResolvedRecordRef>; notFound: Array<string> }> {
  if (requested.length === 0) {
    return { found: [], notFound: [] };
  }

  const candidates: Array<string> = [];

  for (const item of requested) {
    candidates.push(item);

    const parsed: WebsiteAddress | null = parseWebsiteAddress(item);

    if (parsed) {
      candidates.push(parsed.monitorName);
    }
  }

  const monitors: Array<Monitor> = await MonitorService.findBy({
    query: {
      projectId: ctx.projectId,
      name: QueryHelper.findWithSameTextAnyOf(candidates),
    },
    select: { _id: true, name: true },
    sort: { name: SortOrder.Ascending },
    limit: LIMIT_PER_PROJECT,
    skip: 0,
    props: ctx.props,
  });

  const byName: Map<string, Monitor> = new Map();

  for (const monitor of monitors) {
    const key: string = (monitor.name || "").trim().toLowerCase();

    if (key && monitor.id && !byName.has(key)) {
      byName.set(key, monitor);
    }
  }

  const found: Array<ResolvedRecordRef> = [];
  const notFound: Array<string> = [];
  const seenIds: Set<string> = new Set();

  for (const item of requested) {
    const parsed: WebsiteAddress | null = parseWebsiteAddress(item);
    const match: Monitor | undefined =
      byName.get(item.trim().toLowerCase()) ||
      (parsed ? byName.get(parsed.monitorName.toLowerCase()) : undefined);

    if (match?.id) {
      const idStr: string = match.id.toString();

      if (!seenIds.has(idStr)) {
        seenIds.add(idStr);
        found.push({ id: match.id, name: match.name || item });
      }
    } else {
      notFound.push(item);
    }
  }

  return { found, notFound };
}

async function resolveServicesByName(
  ctx: ToolContext,
  requested: ReadonlyArray<string>,
): Promise<{ found: Array<ResolvedRecordRef>; notFound: Array<string> }> {
  if (requested.length === 0) {
    return { found: [], notFound: [] };
  }

  const services: Array<Service> = await ServiceService.findBy({
    query: {
      projectId: ctx.projectId,
      name: QueryHelper.findWithSameTextAnyOf([...requested]),
    },
    select: { _id: true, name: true },
    sort: { name: SortOrder.Ascending },
    limit: LIMIT_PER_PROJECT,
    skip: 0,
    props: ctx.props,
  });

  const byName: Map<string, Service> = new Map();

  for (const service of services) {
    const key: string = (service.name || "").trim().toLowerCase();

    if (key && service.id && !byName.has(key)) {
      byName.set(key, service);
    }
  }

  const found: Array<ResolvedRecordRef> = [];
  const notFound: Array<string> = [];
  const seenIds: Set<string> = new Set();

  for (const item of requested) {
    const match: Service | undefined = byName.get(item.trim().toLowerCase());

    if (match?.id) {
      const idStr: string = match.id.toString();

      if (!seenIds.has(idStr)) {
        seenIds.add(idStr);
        found.push({ id: match.id, name: match.name || item });
      }
    } else {
      notFound.push(item);
    }
  }

  return { found, notFound };
}

async function readSloPlan(
  args: JSONObject,
  ctx: ToolContext,
  options: { allowPlannedMonitors: boolean },
): Promise<SloPlanReading> {
  const sliType: SliType | null = resolveSliType(args);

  if (!sliType) {
    return {
      refused: {
        toldModel: `Nothing proposed: sliType must be one of ${SETUP_SLO_SLI_TYPES.join(", ")}.`,
      },
    };
  }

  const rawTarget: number | undefined = ToolArgs.getOptionalNumber(
    args,
    "targetPercentage",
  );
  const targetPercentage: number =
    rawTarget === undefined ? DEFAULT_SLO_TARGET_PERCENTAGE : rawTarget;

  if (
    !Number.isFinite(targetPercentage) ||
    targetPercentage <= 0 ||
    targetPercentage > 100
  ) {
    return {
      refused: {
        toldModel:
          "Nothing proposed: targetPercentage must be a number greater than 0 and at most 100 (for example 99.9).",
      },
    };
  }

  const rawWindow: number | undefined = ToolArgs.getOptionalNumber(
    args,
    "windowDays",
  );
  const windowDays: number =
    rawWindow === undefined ? DEFAULT_SLO_WINDOW_DAYS : rawWindow;

  if (
    !Number.isInteger(windowDays) ||
    windowDays < MIN_SLO_WINDOW_DAYS ||
    windowDays > MAX_SLO_WINDOW_DAYS
  ) {
    return {
      refused: {
        toldModel: `Nothing proposed: windowDays must be a whole number of days from ${MIN_SLO_WINDOW_DAYS} to ${MAX_SLO_WINDOW_DAYS} (for example 30).`,
      },
    };
  }

  let latencyThresholdMs: number | undefined = undefined;

  if (sliType === SliType.RequestLatency) {
    const rawLatency: number | undefined = ToolArgs.getOptionalNumber(
      args,
      "latencyThresholdMs",
    );

    if (
      rawLatency === undefined ||
      !Number.isInteger(rawLatency) ||
      rawLatency < 1 ||
      rawLatency > SLO_MAX_LATENCY_THRESHOLD_IN_MILLISECONDS
    ) {
      return {
        refused: {
          toldModel: `Nothing proposed: a Request Latency SLO needs latencyThresholdMs as a whole number of milliseconds from 1 to ${SLO_MAX_LATENCY_THRESHOLD_IN_MILLISECONDS} (for example 300).`,
        },
      };
    }

    latencyThresholdMs = rawLatency;
  }

  let monitors: Array<ResolvedRecordRef> = [];
  const plannedMonitorNames: Array<string> = [];
  let services: Array<ResolvedRecordRef> = [];

  if (sliType === SliType.MonitorUptime) {
    const requestedMonitors: Array<string> = readNames(args, "monitors");

    if (requestedMonitors.length === 0) {
      return {
        refused: {
          toldModel:
            "Nothing proposed: name at least one monitor for a Monitor Uptime SLO (call query_monitors to list existing monitors).",
        },
      };
    }

    const resolved: {
      found: Array<ResolvedRecordRef>;
      notFound: Array<string>;
    } = await resolveMonitorsByNameOrId(ctx, requestedMonitors);

    monitors = resolved.found;

    const plannedInSameTurn: Array<string> = options.allowPlannedMonitors
      ? getPlannedMonitorNamesInSamePlan(ctx.plannedCalls)
      : [];
    const stillMissing: Array<string> = [];

    for (const missing of resolved.notFound) {
      const parsed: WebsiteAddress | null = parseWebsiteAddress(missing);
      const matchedPlanned: string | undefined = plannedInSameTurn.find(
        (plannedName: string): boolean => {
          return (
            plannedName.toLowerCase() === missing.toLowerCase() ||
            (parsed !== null &&
              plannedName.toLowerCase() === parsed.monitorName.toLowerCase())
          );
        },
      );

      if (matchedPlanned) {
        plannedMonitorNames.push(matchedPlanned);
      } else {
        stillMissing.push(missing);
      }
    }

    if (monitors.length === 0 && plannedMonitorNames.length === 0) {
      return {
        refused: {
          toldModel: `Nothing proposed: none of the named monitors were found in this project (${stillMissing.join(", ")}). Call query_monitors to find existing monitor names.`,
        },
      };
    }
  } else {
    const requestedServices: Array<string> = readNames(args, "services");

    if (requestedServices.length === 0) {
      return {
        refused: {
          toldModel:
            "Nothing proposed: name at least one telemetry service for a Request Success or Request Latency SLO (call query_telemetry_resources to list existing services).",
        },
      };
    }

    const resolved: {
      found: Array<ResolvedRecordRef>;
      notFound: Array<string>;
    } = await resolveServicesByName(ctx, requestedServices);
    services = resolved.found;

    if (services.length === 0) {
      return {
        refused: {
          toldModel: `Nothing proposed: none of the named telemetry services were found in this project (${resolved.notFound.join(", ")}). Call query_telemetry_resources to list existing services.`,
        },
      };
    }
  }

  const explicitName: string = (ToolArgs.getString(args, "name") || "").trim();
  const firstSubject: string =
    monitors[0]?.name || plannedMonitorNames[0] || services[0]?.name || "";
  const defaultSuffix: string =
    sliType === SliType.MonitorUptime
      ? "Availability SLO"
      : sliType === SliType.RequestLatency
        ? "Latency SLO"
        : "Success Rate SLO";
  const name: string =
    explicitName ||
    (firstSubject ? `${firstSubject} ${defaultSuffix}` : defaultSuffix);

  const description: string | undefined =
    (ToolArgs.getString(args, "description") || "").trim() || undefined;

  return {
    plan: {
      name,
      description,
      sliType,
      targetPercentage,
      windowDays,
      monitors,
      plannedMonitorNames,
      services,
      latencyThresholdMs,
    },
  };
}

export const SetUpSloTool: ObservabilityTool = {
  name: "set_up_slo",
  description:
    "Create a Service Level Objective (SLO) with a target percentage and rolling compliance window, measuring either Monitor Uptime (monitors), Request Success (services), or Request Latency (services + latencyThresholdMs). Always shows an approval card in every permission mode.",
  inputSchema: {
    type: "object",
    properties: {
      name: {
        type: "string",
        description:
          "Optional SLO name. Defaults to a clear name based on the monitor or service.",
      },
      sliType: {
        type: "string",
        enum: [...SETUP_SLO_SLI_TYPES],
        description:
          "What the SLO measures: monitor_uptime, request_success, or request_latency.",
      },
      targetPercentage: {
        type: "number",
        description:
          "Target compliance percentage (> 0 and <= 100), e.g. 99.9. Defaults to 99.9.",
      },
      windowDays: {
        type: "number",
        description:
          "Rolling compliance window length in days (1–365). Defaults to 30.",
      },
      monitors: {
        type: "array",
        items: { type: "string" },
        description:
          "For monitor_uptime SLOs: monitor names or addresses to measure.",
      },
      services: {
        type: "array",
        items: { type: "string" },
        description:
          "For request_success and request_latency SLOs: telemetry service names to measure.",
      },
      latencyThresholdMs: {
        type: "number",
        description:
          "For request_latency SLOs: threshold in milliseconds (1–3600000) within which a request counts as good.",
      },
      description: {
        type: "string",
        description: "Optional short description for the SLO.",
      },
    },
  },
  get requiredPermissions(): Array<Permission> {
    return new ServiceLevelObjective().getCreatePermissions();
  },
  isMutation: true,
  setupAction: { planOrder: SETUP_PLAN_ORDER.slo },
  buildActionTitle: (args: JSONObject): AIActionSentence => {
    const name: string = (ToolArgs.getString(args, "name") || "").trim();

    return name
      ? aiActionSentence(AI_ACTION_TITLES.setUpSlo, {
          name: JSON.stringify(name),
        })
      : aiActionSentence(AI_ACTION_TITLES.setUpSloUnnamed);
  },
  prepareMutation: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<PreparedMutation> => {
    try {
      const reading: SloPlanReading = await readSloPlan(args, ctx, {
        allowPlannedMonitors: true,
      });

      if ("refused" in reading) {
        return { arguments: args };
      }

      const { plan } = reading;
      const lines: Array<AIActionSentence> = [
        aiActionSentence(AI_ACTION_LINES.sloTargetAndWindow, {
          target: aiActionFigure(plan.targetPercentage, { isPercent: true }),
          days: plan.windowDays,
        }),
      ];

      if (plan.sliType === SliType.MonitorUptime) {
        const monitorItems: Array<AIActionSentence> = [
          ...plan.monitors.map((m: ResolvedRecordRef): AIActionSentence => {
            return quotedName(m.name);
          }),
          ...plan.plannedMonitorNames.map((n: string): AIActionSentence => {
            return quotedName(n);
          }),
        ];

        if (monitorItems.length > 0) {
          lines.push(
            aiActionSentence(AI_ACTION_LINES.sloMeasuresMonitors, {
              monitors: aiActionList(monitorItems),
            }),
          );
        }
      } else if (plan.services.length > 0) {
        lines.push(
          aiActionSentence(AI_ACTION_LINES.sloMeasuresServices, {
            services: aiActionList(
              plan.services.map((s: ResolvedRecordRef): AIActionSentence => {
                return quotedName(s.name);
              }),
            ),
          }),
        );
      }

      if (
        plan.sliType === SliType.RequestLatency &&
        plan.latencyThresholdMs !== undefined
      ) {
        lines.push(
          aiActionSentence(AI_ACTION_LINES.sloLatencyThreshold, {
            ms: plan.latencyThresholdMs,
          }),
        );
      }

      return {
        arguments: {
          ...args,
          name: plan.name,
          targetPercentage: plan.targetPercentage,
          windowDays: plan.windowDays,
        },
        title: aiActionSentence(AI_ACTION_TITLES.setUpSlo, {
          name: JSON.stringify(plan.name),
        }),
        namedArguments: ["name"],
        description: lines,
        describedArguments: [
          "targetPercentage",
          "windowDays",
          "monitors",
          "services",
          "latencyThresholdMs",
        ],
      };
    } catch {
      return { arguments: args };
    }
  },
  checkBeforeApproval: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<SetupActionRefusal | null> => {
    try {
      const reading: SloPlanReading = await readSloPlan(args, ctx, {
        allowPlannedMonitors: true,
      });

      if ("refused" in reading) {
        return reading.refused;
      }
    } catch {
      // Unreadable now: execute reports the exact error.
    }

    return null;
  },
  execute: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<ToolExecutionResult> => {
    const reading: SloPlanReading = await readSloPlan(args, ctx, {
      allowPlannedMonitors: false,
    });

    if ("refused" in reading) {
      throw new BadDataException(reading.refused.toldModel);
    }

    const { plan } = reading;
    const slo: ServiceLevelObjective = new ServiceLevelObjective();
    slo.projectId = ctx.projectId;
    slo.name = plan.name;
    if (plan.description) {
      slo.description = plan.description;
    }
    slo.isEnabled = true;
    slo.sliType = plan.sliType;
    slo.targetPercentage = plan.targetPercentage;
    slo.windowType = SloWindowType.Rolling;
    slo.windowDays = plan.windowDays;
    slo.multiMonitorMode = SloMultiMonitorMode.AnyDown;

    if (plan.sliType === SliType.MonitorUptime) {
      slo.monitors = plan.monitors.map((ref: ResolvedRecordRef): Monitor => {
        const m: Monitor = new Monitor();
        m.id = ref.id;
        return m;
      });
    } else {
      slo.services = plan.services.map((ref: ResolvedRecordRef): Service => {
        const s: Service = new Service();
        s.id = ref.id;
        return s;
      });

      if (
        plan.sliType === SliType.RequestLatency &&
        plan.latencyThresholdMs !== undefined
      ) {
        slo.latencyThresholdInMilliseconds = plan.latencyThresholdMs;
      }
    }

    const created: ServiceLevelObjective =
      await ServiceLevelObjectiveService.create({
        data: slo,
        miscDataProps: {
          ...getNumbersTakenNameData(),
        },
        props: ctx.props,
      });

    const sloId: string = created.id!.toString();
    const sloName: string = created.name || plan.name;

    return {
      dataForLlm: `Created SLO "${sloName}" (id: ${sloId}) with target ${plan.targetPercentage}% over a rolling ${plan.windowDays}-day window (${plan.sliType}).`,
      rowCount: 1,
      ...citationSentence(AI_TOOL_CITATIONS.setUpSlo, { name: sloName }),
      citationTarget: {
        type: AIChatCitationTargetType.SloView,
        params: { sloId },
      },
      redactionCount: 0,
      isTruncated: false,
      widget: WidgetBuilder.actionCard({
        title: "SLO created",
        heading: sloName,
        words: {
          kind: aiActionTerm(AI_ACTION_CARD_KINDS.slo),
          line: [
            aiActionSentence(AI_ACTION_CARD_LINES.sloCreated, {
              target: aiActionFigure(plan.targetPercentage, {
                isPercent: true,
              }),
              days: plan.windowDays,
            }),
          ],
        },
        link: {
          type: AIChatCitationTargetType.SloView,
          params: { sloId },
        },
      }),
    };
  },
};
