import AlertOnCallRule from "../../../../Models/DatabaseModels/AlertOnCallRule";
import IncidentOnCallRule from "../../../../Models/DatabaseModels/IncidentOnCallRule";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import OnCallDutyPolicy from "../../../../Models/DatabaseModels/OnCallDutyPolicy";
import Project from "../../../../Models/DatabaseModels/Project";
import {
  AI_ACTION_CARD_KINDS,
  AI_ACTION_CARD_LINES,
  AI_ACTION_CHANNEL_TERMS,
  AI_ACTION_LINES,
  AI_ACTION_TITLES,
  AIActionSentence,
  aiActionList,
  aiActionSentence,
  aiActionTerm,
} from "../../../../Types/AI/AIActionWords";
import { AIChatCitationTargetType } from "../../../../Types/AI/AIChatTypes";
import { AI_TOOL_CITATIONS } from "../../../../Types/AI/AIReadTableWords";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  getEveryNewAlertRuleDescription,
  getEveryNewAlertRuleName,
  getEveryNewIncidentRuleDescription,
  getEveryNewIncidentRuleName,
} from "../../../../Types/OnCallDutyPolicy/EveryNewEventRules";
import { OnCallPageChannel } from "../../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import Permission from "../../../../Types/Permission";
import { Translator } from "../../../../Types/Translator";
import AlertOnCallRuleService from "../../../Services/AlertOnCallRuleService";
import IncidentOnCallRuleService from "../../../Services/IncidentOnCallRuleService";
import MonitorService from "../../../Services/MonitorService";
import OnCallDutyPolicyService from "../../../Services/OnCallDutyPolicyService";
import ProjectService from "../../../Services/ProjectService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import { getRecordWordsTranslator } from "../../ServerTranslation";
import { citationSentence } from "./ReadTableWords";
import { quotedName, readNames } from "./SetupPlan";
import { SETUP_PLAN_ORDER } from "./SetupPlanOrder";
import { readSetupRecordsLanguage } from "./SetupTools";
import {
  ObservabilityTool,
  PreparedMutation,
  SetupActionRefusal,
  ToolArgs,
  ToolContext,
  ToolExecutionResult,
} from "./ToolTypes";
import WidgetBuilder from "./WidgetBuilder";

/*
 * SETUP HEALTH 1-CLICK FIXES (#11669): turns actionable Setup Health findings
 * into explicit approval-gated actions run as the signed-in person:
 *
 *   1. turn_on_channel: enables SMS, Call, WhatsApp, or Telegram notifications
 *      for the project (ProjectService.updateOneById with the caller's props).
 *   2. create_on_call_rule: creates an Incident and/or Alert On-Call Rule so
 *      an existing on-call policy is triggered for every new event (or for
 *      named monitors).
 */

export enum SetupHealthFixKind {
  TurnOnChannel = "turn_on_channel",
  CreateOnCallRule = "create_on_call_rule",
}

export const SETUP_HEALTH_FIX_KINDS: ReadonlyArray<string> = [
  SetupHealthFixKind.TurnOnChannel,
  SetupHealthFixKind.CreateOnCallRule,
];

export type FixableNotificationChannel =
  | "sms"
  | "call"
  | "whatsapp"
  | "telegram";

export const FIXABLE_NOTIFICATION_CHANNELS: ReadonlyArray<string> = [
  "sms",
  "call",
  "whatsapp",
  "telegram",
];

export type OnCallRuleTarget = "incident" | "alert" | "both";

export const ON_CALL_RULE_TARGETS: ReadonlyArray<string> = [
  "incident",
  "alert",
  "both",
];

const CHANNEL_COLUMN: Readonly<
  Record<
    FixableNotificationChannel,
    | "enableSmsNotifications"
    | "enableCallNotifications"
    | "enableWhatsAppNotifications"
    | "enableTelegramNotifications"
  >
> = {
  sms: "enableSmsNotifications",
  call: "enableCallNotifications",
  whatsapp: "enableWhatsAppNotifications",
  telegram: "enableTelegramNotifications",
};

const CHANNEL_ENUM: Readonly<
  Record<FixableNotificationChannel, OnCallPageChannel>
> = {
  sms: OnCallPageChannel.SMS,
  call: OnCallPageChannel.Call,
  whatsapp: OnCallPageChannel.WhatsApp,
  telegram: OnCallPageChannel.Telegram,
};

const CHANNEL_ENGLISH_LABEL: Readonly<
  Record<FixableNotificationChannel, string>
> = {
  sms: "SMS",
  call: "Phone call",
  whatsapp: "WhatsApp",
  telegram: "Telegram",
};

const NOTIFICATION_CHANNELS_DASHBOARD_PATH: string =
  "/dashboard/:projectId/settings/notification-settings";
const INCIDENT_ON_CALL_RULES_PATH: string =
  "/dashboard/:projectId/incidents/settings/on-call-rules";
const ALERT_ON_CALL_RULES_PATH: string =
  "/dashboard/:projectId/alerts/settings/on-call-rules";

/*
 * Column ACL on Project.{enableSmsNotifications,enableCallNotifications,
 * enableWhatsAppNotifications,enableTelegramNotifications}.
 */
const NOTIFICATION_CHANNEL_UPDATE_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.BillingAdmin,
  Permission.ManageProjectBilling,
];

function readFixKind(args: JSONObject): SetupHealthFixKind | null {
  const raw: string = (ToolArgs.getString(args, "fix") || "")
    .trim()
    .toLowerCase();

  if (raw === SetupHealthFixKind.TurnOnChannel) {
    return SetupHealthFixKind.TurnOnChannel;
  }

  if (raw === SetupHealthFixKind.CreateOnCallRule) {
    return SetupHealthFixKind.CreateOnCallRule;
  }

  return null;
}

function readChannel(args: JSONObject): FixableNotificationChannel | null {
  const raw: string = (ToolArgs.getString(args, "channel") || "")
    .trim()
    .toLowerCase();

  if (
    raw === "sms" ||
    raw === "call" ||
    raw === "whatsapp" ||
    raw === "telegram"
  ) {
    return raw;
  }

  return null;
}

function readRuleTarget(args: JSONObject): OnCallRuleTarget {
  const raw: string = (ToolArgs.getString(args, "target") || "")
    .trim()
    .toLowerCase();

  if (raw === "incident" || raw === "alert" || raw === "both") {
    return raw;
  }

  return "both";
}

interface TurnOnChannelPlan {
  fix: SetupHealthFixKind.TurnOnChannel;
  channel: FixableNotificationChannel;
}

interface CreateOnCallRulePlan {
  fix: SetupHealthFixKind.CreateOnCallRule;
  policyId: ObjectID;
  policyName: string;
  createIncidentRule: boolean;
  createAlertRule: boolean;
  monitors: Array<{ id: ObjectID; name: string }>;
}

type SetupHealthFixPlan = TurnOnChannelPlan | CreateOnCallRulePlan;

type SetupHealthFixReading =
  | { refused: SetupActionRefusal }
  | { plan: SetupHealthFixPlan };

function ruleAlreadyCoversPolicy(
  rule: {
    isEnabled?: boolean | undefined;
    monitors?: Array<Monitor> | undefined;
    incidentSeverities?: Array<unknown> | undefined;
    alertSeverities?: Array<unknown> | undefined;
    incidentLabels?: Array<unknown> | undefined;
    alertLabels?: Array<unknown> | undefined;
    monitorLabels?: Array<unknown> | undefined;
    onCallDutyPolicies?: Array<OnCallDutyPolicy> | undefined;
  },
  policyId: string,
  monitorIds: ReadonlyArray<string>,
): boolean {
  if (rule.isEnabled === false) {
    return false;
  }

  const runsPolicy: boolean = (rule.onCallDutyPolicies || []).some(
    (p: OnCallDutyPolicy): boolean => {
      return p.id?.toString() === policyId;
    },
  );

  if (!runsPolicy) {
    return false;
  }

  const hasExtraFilters: boolean =
    (rule.incidentSeverities || []).length > 0 ||
    (rule.alertSeverities || []).length > 0 ||
    (rule.incidentLabels || []).length > 0 ||
    (rule.alertLabels || []).length > 0 ||
    (rule.monitorLabels || []).length > 0;

  if (hasExtraFilters) {
    return false;
  }

  const ruleMonitorIds: Array<string> = (rule.monitors || [])
    .map((m: Monitor): string => {
      return m.id?.toString() || "";
    })
    .filter(Boolean);

  if (monitorIds.length === 0) {
    return ruleMonitorIds.length === 0;
  }

  if (ruleMonitorIds.length === 0) {
    return true;
  }

  return monitorIds.every((id: string): boolean => {
    return ruleMonitorIds.includes(id);
  });
}

async function readSetupHealthFixPlan(
  args: JSONObject,
  ctx: ToolContext,
): Promise<SetupHealthFixReading> {
  const fix: SetupHealthFixKind | null = readFixKind(args);

  if (!fix) {
    return {
      refused: {
        toldModel: `Nothing proposed: set fix to one of ${SETUP_HEALTH_FIX_KINDS.join(", ")}.`,
      },
    };
  }

  if (fix === SetupHealthFixKind.TurnOnChannel) {
    const channel: FixableNotificationChannel | null = readChannel(args);

    if (!channel) {
      return {
        refused: {
          toldModel: `Nothing proposed: set channel to one of ${FIXABLE_NOTIFICATION_CHANNELS.join(", ")}.`,
        },
      };
    }

    const column:
      | "enableSmsNotifications"
      | "enableCallNotifications"
      | "enableWhatsAppNotifications"
      | "enableTelegramNotifications" = CHANNEL_COLUMN[channel];

    const project: Project | null = await ProjectService.findOneById({
      id: ctx.projectId,
      select: {
        _id: true,
        [column]: true,
      },
      props: ctx.props,
    });

    if (project && project[column] === true) {
      return {
        refused: {
          toldModel: `Nothing proposed: ${CHANNEL_ENGLISH_LABEL[channel]} notifications are already turned on for this project.`,
        },
      };
    }

    return {
      plan: {
        fix: SetupHealthFixKind.TurnOnChannel,
        channel,
      },
    };
  }

  // create_on_call_rule
  const target: OnCallRuleTarget = readRuleTarget(args);
  const policyQuery: string = (ToolArgs.getString(args, "policy") || "").trim();

  const policies: Array<OnCallDutyPolicy> =
    await OnCallDutyPolicyService.findBy({
      query: {
        projectId: ctx.projectId,
        isArchived: false,
      },
      select: { _id: true, name: true },
      sort: { name: SortOrder.Ascending },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: ctx.props,
    });

  if (policies.length === 0) {
    return {
      refused: {
        toldModel:
          "Nothing proposed: this project has no active on-call policies yet. Use set_up_paging to create the first on-call policy and catch-all rules together.",
      },
    };
  }

  let policy: OnCallDutyPolicy | undefined = undefined;

  if (policyQuery) {
    policy = policies.find((candidate: OnCallDutyPolicy): boolean => {
      return (
        (candidate.name || "").trim().toLowerCase() ===
        policyQuery.toLowerCase()
      );
    });

    if (!policy) {
      const names: string = policies
        .map((p: OnCallDutyPolicy): string => {
          return `"${p.name || ""}"`;
        })
        .join(", ");

      return {
        refused: {
          toldModel: `Nothing proposed: no active on-call policy named "${policyQuery}" was found. Active policies: ${names}.`,
        },
      };
    }
  } else if (policies.length === 1) {
    policy = policies[0];
  } else {
    const names: string = policies
      .map((p: OnCallDutyPolicy): string => {
        return `"${p.name || ""}"`;
      })
      .join(", ");

    return {
      refused: {
        toldModel: `Nothing proposed: this project has ${policies.length} active on-call policies (${names}). Name which policy the rule should page.`,
      },
    };
  }

  const policyId: ObjectID = policy!.id!;
  const policyName: string = policy!.name || "On-call policy";

  const requestedMonitors: Array<string> = readNames(args, "monitors");
  const resolvedMonitors: Array<{ id: ObjectID; name: string }> = [];

  if (requestedMonitors.length > 0) {
    const monitors: Array<Monitor> = await MonitorService.findBy({
      query: {
        projectId: ctx.projectId,
        name: QueryHelper.findWithSameTextAnyOf(requestedMonitors),
      },
      select: { _id: true, name: true },
      sort: { name: SortOrder.Ascending },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: ctx.props,
    });

    const notFound: Array<string> = [];

    for (const wanted of requestedMonitors) {
      const match: Monitor | undefined = monitors.find(
        (m: Monitor): boolean => {
          return (m.name || "").trim().toLowerCase() === wanted.toLowerCase();
        },
      );

      if (match?.id) {
        resolvedMonitors.push({ id: match.id, name: match.name || wanted });
      } else {
        notFound.push(wanted);
      }
    }

    if (resolvedMonitors.length === 0) {
      return {
        refused: {
          toldModel: `Nothing proposed: none of the named monitors were found in this project (${notFound.join(", ")}). Call query_monitors to list monitor names, or omit monitors to create a catch-all rule.`,
        },
      };
    }
  }

  const wantIncident: boolean = target === "incident" || target === "both";
  const wantAlert: boolean = target === "alert" || target === "both";
  const monitorIds: Array<string> = resolvedMonitors.map(
    (m: { id: ObjectID }): string => {
      return m.id.toString();
    },
  );

  const [existingIncidentRules, existingAlertRules]: [
    Array<IncidentOnCallRule>,
    Array<AlertOnCallRule>,
  ] = await Promise.all([
    wantIncident
      ? IncidentOnCallRuleService.findBy({
          query: { projectId: ctx.projectId },
          select: {
            _id: true,
            isEnabled: true,
            monitors: { _id: true },
            incidentSeverities: { _id: true },
            incidentLabels: { _id: true },
            monitorLabels: { _id: true },
            onCallDutyPolicies: { _id: true },
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          props: ctx.props,
        })
      : Promise.resolve([]),
    wantAlert
      ? AlertOnCallRuleService.findBy({
          query: { projectId: ctx.projectId },
          select: {
            _id: true,
            isEnabled: true,
            monitors: { _id: true },
            alertSeverities: { _id: true },
            alertLabels: { _id: true },
            monitorLabels: { _id: true },
            onCallDutyPolicies: { _id: true },
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          props: ctx.props,
        })
      : Promise.resolve([]),
  ]);

  const incidentCovered: boolean =
    wantIncident &&
    existingIncidentRules.some((r: IncidentOnCallRule): boolean => {
      return ruleAlreadyCoversPolicy(r, policyId.toString(), monitorIds);
    });
  const alertCovered: boolean =
    wantAlert &&
    existingAlertRules.some((r: AlertOnCallRule): boolean => {
      return ruleAlreadyCoversPolicy(r, policyId.toString(), monitorIds);
    });

  const createIncidentRule: boolean = wantIncident && !incidentCovered;
  const createAlertRule: boolean = wantAlert && !alertCovered;

  if (!createIncidentRule && !createAlertRule) {
    return {
      refused: {
        toldModel: `Nothing proposed: an enabled on-call rule already pages "${policyName}" for those events.`,
      },
    };
  }

  return {
    plan: {
      fix: SetupHealthFixKind.CreateOnCallRule,
      policyId,
      policyName,
      createIncidentRule,
      createAlertRule,
      monitors: resolvedMonitors,
    },
  };
}

export const ApplySetupHealthFixTool: ObservabilityTool = {
  name: "apply_setup_health_fix",
  description:
    "Apply a 1-click fix for an actionable Setup Health finding, always gated by an approval card in every permission mode. Supports: (1) fix='turn_on_channel' to enable SMS, Call, WhatsApp, or Telegram notifications for the project; (2) fix='create_on_call_rule' to create an Incident and/or Alert On-Call Rule that pages an existing on-call policy (catch-all or scoped to specific monitors).",
  inputSchema: {
    type: "object",
    properties: {
      fix: {
        type: "string",
        enum: [...SETUP_HEALTH_FIX_KINDS],
        description:
          "Which Setup Health fix to apply: turn_on_channel or create_on_call_rule.",
      },
      channel: {
        type: "string",
        enum: [...FIXABLE_NOTIFICATION_CHANNELS],
        description:
          "For turn_on_channel: notification channel to turn on (sms, call, whatsapp, or telegram).",
      },
      policy: {
        type: "string",
        description:
          "For create_on_call_rule: name of the active on-call policy to page. May be omitted if the project has only one active policy.",
      },
      target: {
        type: "string",
        enum: [...ON_CALL_RULE_TARGETS],
        description:
          "For create_on_call_rule: create an incident rule, an alert rule, or both. Defaults to both.",
      },
      monitors: {
        type: "array",
        items: { type: "string" },
        description:
          "For create_on_call_rule: optional monitor names to scope the rule to. Omit to create a catch-all rule for every new incident/alert.",
      },
    },
    required: ["fix"],
  },
  get requiredPermissions(): Array<Permission> {
    return [
      ...NOTIFICATION_CHANNEL_UPDATE_PERMISSIONS,
      ...new IncidentOnCallRule().getCreatePermissions(),
      ...new AlertOnCallRule().getCreatePermissions(),
    ];
  },
  getRequiredPermissionGroups: (args: JSONObject): Array<Array<Permission>> => {
    const fix: SetupHealthFixKind | null = readFixKind(args);

    if (fix === SetupHealthFixKind.TurnOnChannel) {
      return [NOTIFICATION_CHANNEL_UPDATE_PERMISSIONS];
    }

    if (fix === SetupHealthFixKind.CreateOnCallRule) {
      const target: OnCallRuleTarget = readRuleTarget(args);
      const groups: Array<Array<Permission>> = [];

      if (target === "incident" || target === "both") {
        groups.push(new IncidentOnCallRule().getCreatePermissions());
      }

      if (target === "alert" || target === "both") {
        groups.push(new AlertOnCallRule().getCreatePermissions());
      }

      return groups;
    }

    return [NOTIFICATION_CHANNEL_UPDATE_PERMISSIONS];
  },
  isMutation: true,
  setupAction: { planOrder: SETUP_PLAN_ORDER.setupHealthFix },
  buildActionTitle: (args: JSONObject): AIActionSentence => {
    const fix: SetupHealthFixKind | null = readFixKind(args);

    if (fix === SetupHealthFixKind.TurnOnChannel) {
      const channel: FixableNotificationChannel | null = readChannel(args);

      if (channel) {
        return aiActionSentence(AI_ACTION_TITLES.turnOnNotificationChannel, {
          channel: aiActionTerm(
            AI_ACTION_CHANNEL_TERMS[CHANNEL_ENUM[channel]],
            { inSentence: true },
          ),
        });
      }
    }

    if (fix === SetupHealthFixKind.CreateOnCallRule) {
      const policy: string = (ToolArgs.getString(args, "policy") || "").trim();

      if (policy) {
        return aiActionSentence(AI_ACTION_TITLES.createOnCallRuleForPolicy, {
          policy: JSON.stringify(policy),
        });
      }
    }

    return aiActionSentence(AI_ACTION_TITLES.applySetupHealthFixUnnamed);
  },
  prepareMutation: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<PreparedMutation> => {
    try {
      const reading: SetupHealthFixReading = await readSetupHealthFixPlan(
        args,
        ctx,
      );

      if ("refused" in reading) {
        return { arguments: args };
      }

      const { plan } = reading;

      if (plan.fix === SetupHealthFixKind.TurnOnChannel) {
        const channelTerm: ReturnType<typeof aiActionTerm> = aiActionTerm(
          AI_ACTION_CHANNEL_TERMS[CHANNEL_ENUM[plan.channel]],
          { inSentence: true },
        );

        return {
          arguments: {
            ...args,
            fix: plan.fix,
            channel: plan.channel,
          },
          title: aiActionSentence(AI_ACTION_TITLES.turnOnNotificationChannel, {
            channel: channelTerm,
          }),
          namedArguments: ["fix", "channel"],
          description: [
            aiActionSentence(AI_ACTION_LINES.channelTurnedOnForProject, {
              channel: channelTerm,
            }),
            aiActionSentence(AI_ACTION_LINES.channelMayUseBalance),
          ],
        };
      }

      const lines: Array<AIActionSentence> = [];
      const monitorList: ReturnType<typeof aiActionList> | null =
        plan.monitors.length > 0
          ? aiActionList(
              plan.monitors.map((m: { name: string }): AIActionSentence => {
                return quotedName(m.name);
              }),
            )
          : null;

      if (plan.createIncidentRule) {
        lines.push(
          monitorList
            ? aiActionSentence(AI_ACTION_LINES.createsMonitorIncidentRule, {
                policy: JSON.stringify(plan.policyName),
                monitors: monitorList,
              })
            : aiActionSentence(AI_ACTION_LINES.createsCatchAllIncidentRule, {
                policy: JSON.stringify(plan.policyName),
              }),
        );
      }

      if (plan.createAlertRule) {
        lines.push(
          monitorList
            ? aiActionSentence(AI_ACTION_LINES.createsMonitorAlertRule, {
                policy: JSON.stringify(plan.policyName),
                monitors: monitorList,
              })
            : aiActionSentence(AI_ACTION_LINES.createsCatchAllAlertRule, {
                policy: JSON.stringify(plan.policyName),
              }),
        );
      }

      return {
        arguments: {
          ...args,
          fix: plan.fix,
          policy: plan.policyName,
        },
        title: aiActionSentence(AI_ACTION_TITLES.createOnCallRuleForPolicy, {
          policy: JSON.stringify(plan.policyName),
        }),
        namedArguments: ["fix", "policy"],
        description: lines,
        describedArguments: ["target", "monitors"],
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
      const reading: SetupHealthFixReading = await readSetupHealthFixPlan(
        args,
        ctx,
      );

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
    const reading: SetupHealthFixReading = await readSetupHealthFixPlan(
      args,
      ctx,
    );

    if ("refused" in reading) {
      throw new BadDataException(reading.refused.toldModel);
    }

    const { plan } = reading;

    if (plan.fix === SetupHealthFixKind.TurnOnChannel) {
      const column:
        | "enableSmsNotifications"
        | "enableCallNotifications"
        | "enableWhatsAppNotifications"
        | "enableTelegramNotifications" = CHANNEL_COLUMN[plan.channel];

      await ProjectService.updateOneById({
        id: ctx.projectId,
        data: {
          [column]: true,
        },
        props: ctx.props,
      });

      const channelTerm: ReturnType<typeof aiActionTerm> = aiActionTerm(
        AI_ACTION_CHANNEL_TERMS[CHANNEL_ENUM[plan.channel]],
        { inSentence: true },
      );

      return {
        dataForLlm: `Turned on ${CHANNEL_ENGLISH_LABEL[plan.channel]} notifications for this project.`,
        rowCount: 1,
        ...citationSentence(AI_TOOL_CITATIONS.turnedOnNotificationChannel, {
          channel: channelTerm,
        }),
        citationTarget: {
          type: AIChatCitationTargetType.DashboardPage,
          params: {
            path: NOTIFICATION_CHANNELS_DASHBOARD_PATH,
            title: "Notification Channels",
          },
        },
        redactionCount: 0,
        isTruncated: false,
        widget: WidgetBuilder.actionCard({
          title: "Notification channel enabled",
          heading: CHANNEL_ENGLISH_LABEL[plan.channel],
          words: {
            kind: aiActionTerm(AI_ACTION_CARD_KINDS.setupHealthFix),
            line: [
              aiActionSentence(AI_ACTION_CARD_LINES.channelEnabled, {
                channel: channelTerm,
              }),
            ],
          },
          link: {
            type: AIChatCitationTargetType.DashboardPage,
            params: {
              path: NOTIFICATION_CHANNELS_DASHBOARD_PATH,
              title: "Notification Channels",
            },
          },
        }),
      };
    }

    // create_on_call_rule
    const language: string = await readSetupRecordsLanguage(ctx);
    const translator: Translator | undefined =
      getRecordWordsTranslator(language);
    const policyRef: OnCallDutyPolicy = new OnCallDutyPolicy();
    policyRef.id = plan.policyId;

    const monitorRefs: Array<Monitor> = plan.monitors.map(
      (m: { id: ObjectID }): Monitor => {
        const monitor: Monitor = new Monitor();
        monitor.id = m.id;
        return monitor;
      },
    );

    const monitorSuffix: string =
      plan.monitors.length > 0
        ? plan.monitors
            .map((m: { name: string }): string => {
              return m.name;
            })
            .join(", ")
        : "";

    const createdDescriptions: Array<string> = [];

    if (plan.createIncidentRule) {
      const rule: IncidentOnCallRule = new IncidentOnCallRule();
      rule.projectId = ctx.projectId;
      rule.name = monitorSuffix
        ? `Page ${plan.policyName} for incidents on ${monitorSuffix}`
        : getEveryNewIncidentRuleName(plan.policyName, translator);
      rule.description = monitorSuffix
        ? `Automatically pages ${plan.policyName} for incidents from ${monitorSuffix}.`
        : getEveryNewIncidentRuleDescription(translator);
      rule.isEnabled = true;
      rule.onCallDutyPolicies = [policyRef];

      if (monitorRefs.length > 0) {
        rule.monitors = monitorRefs;
      }

      const created: IncidentOnCallRule =
        await IncidentOnCallRuleService.create({
          data: rule,
          props: ctx.props,
        });
      createdDescriptions.push(
        `Incident On-Call Rule "${created.name || rule.name}"`,
      );
    }

    if (plan.createAlertRule) {
      const rule: AlertOnCallRule = new AlertOnCallRule();
      rule.projectId = ctx.projectId;
      rule.name = monitorSuffix
        ? `Page ${plan.policyName} for alerts on ${monitorSuffix}`
        : getEveryNewAlertRuleName(plan.policyName, translator);
      rule.description = monitorSuffix
        ? `Automatically pages ${plan.policyName} for alerts from ${monitorSuffix}.`
        : getEveryNewAlertRuleDescription(translator);
      rule.isEnabled = true;
      rule.onCallDutyPolicies = [policyRef];

      if (monitorRefs.length > 0) {
        rule.monitors = monitorRefs;
      }

      const created: AlertOnCallRule = await AlertOnCallRuleService.create({
        data: rule,
        props: ctx.props,
      });
      createdDescriptions.push(
        `Alert On-Call Rule "${created.name || rule.name}"`,
      );
    }

    const rulesPath: string = plan.createIncidentRule
      ? INCIDENT_ON_CALL_RULES_PATH
      : ALERT_ON_CALL_RULES_PATH;
    const rulesPageTitle: string = "On-Call Rules";

    return {
      dataForLlm: `Created ${createdDescriptions.join(" and ")} paging "${plan.policyName}".`,
      rowCount: createdDescriptions.length,
      ...citationSentence(AI_TOOL_CITATIONS.createdOnCallRule, {
        policy: plan.policyName,
      }),
      citationTarget: {
        type: AIChatCitationTargetType.DashboardPage,
        params: {
          path: rulesPath,
          title: rulesPageTitle,
        },
      },
      redactionCount: 0,
      isTruncated: false,
      widget: WidgetBuilder.actionCard({
        title: "On-call rule created",
        heading: plan.policyName,
        words: {
          kind: aiActionTerm(AI_ACTION_CARD_KINDS.setupHealthFix),
          line: [
            aiActionSentence(AI_ACTION_CARD_LINES.onCallRuleCreated, {
              policy: JSON.stringify(plan.policyName),
            }),
          ],
        },
        link: {
          type: AIChatCitationTargetType.DashboardPage,
          params: {
            path: rulesPath,
            title: rulesPageTitle,
          },
        },
      }),
    };
  },
};
