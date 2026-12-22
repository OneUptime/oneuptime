import { DURATION_COUNTS } from "../SecurityEvents/Blocklist/BlocklistCopy";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import {
  SecurityBlockAction,
  SecurityBlockDuration,
} from "Common/Types/SecurityBlocklist/SecurityBlock";
import { SecurityPlaybookActionType } from "Common/Types/SecurityPlaybook/SecurityPlaybookAction";
import {
  BlockAddressConfig,
  SecurityPlaybookStep,
  readBlockAddressConfig,
} from "Common/Types/SecurityPlaybook/SecurityPlaybookStep";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * The names a step's ids stand for, as far as the page could read them: a
 * connection, an on-call policy, a severity, a label, a workflow, a
 * runbook, a status page, and the project's case priorities and statuses.
 * An id with no name here reads as "a removed ..." - the record was
 * deleted, or the reader may not see it.
 */
export interface StepNameLookup {
  connections: Map<string, string>;
  onCallPolicies: Map<string, string>;
  incidentSeverities: Map<string, string>;
  labels: Map<string, string>;
  workflows: Map<string, string>;
  runbooks: Map<string, string>;
  statusPages: Map<string, string>;
  casePriorities: Map<string, string>;
  caseStatuses: Map<string, string>;
}

export function emptyStepNameLookup(): StepNameLookup {
  return {
    connections: new Map(),
    onCallPolicies: new Map(),
    incidentSeverities: new Map(),
    labels: new Map(),
    workflows: new Map(),
    runbooks: new Map(),
    statusPages: new Map(),
    casePriorities: new Map(),
    caseStatuses: new Map(),
  };
}

function text(config: JSONObject, key: string): string {
  const value: JSONValue | undefined = config[key];

  return typeof value === "string" ? value.trim() : "";
}

function ids(config: JSONObject, key: string): Array<string> {
  const value: JSONValue | undefined = config[key];

  if (!Array.isArray(value)) {
    return [];
  }

  const list: Array<string> = [];

  for (const item of value as Array<unknown>) {
    if (typeof item === "string" && item.length > 0) {
      list.push(item);
    }
  }

  return list;
}

/*
 * The name an id stands for. A case priority's or status's name is looked
 * up in the reader's language too (`translateName`): a new project's are
 * OneUptime's own words.
 */
function named(
  map: Map<string, string>,
  id: string,
  missing: string,
  translator: Translator,
  translateName: boolean = false,
): string {
  const name: string | undefined = map.get(id);

  if (name) {
    return translateName ? translator.translateText(name) || name : name;
  }

  return translator.translateText(missing) || missing;
}

// One short line under a step's title: what it will do, with the names it uses.
export function summarizeSecurityPlaybookStep(
  step: SecurityPlaybookStep,
  lookup: StepNameLookup,
  translator: Translator,
): string {
  const config: JSONObject = step.config || {};

  switch (step.action) {
    case SecurityPlaybookActionType.AssignCase: {
      const parts: Array<string> = [];

      if (text(config, "userId")) {
        parts.push(translator.translateText("to a person") || "to a person");
      }

      if (text(config, "teamId")) {
        parts.push(translator.translateText("to a team") || "to a team");
      }

      return parts.join(" · ");
    }
    case SecurityPlaybookActionType.SetCasePriority:
      return translator.translateTemplate("Priority becomes {{priority}}", {
        priority: named(
          lookup.casePriorities,
          text(config, "priorityId"),
          translationKey("a removed priority"),
          translator,
          true,
        ),
      });
    case SecurityPlaybookActionType.SetCaseStatus: {
      const status: string = named(
        lookup.caseStatuses,
        text(config, "statusId"),
        translationKey("a removed status"),
        translator,
        true,
      );
      const verdict: string = text(config, "verdict");

      return verdict
        ? translator.translateTemplate(
            "Status becomes {{status}} ({{verdict}})",
            {
              status,
              verdict: translator.translateText(verdict) || verdict,
            },
          )
        : translator.translateTemplate("Status becomes {{status}}", { status });
    }
    case SecurityPlaybookActionType.AddCaseNote: {
      // Only the start is shown, so only the start is read.
      const note: string = text(config, "note")
        .slice(0, 200)
        .replace(/\s+/g, " ")
        .trim();

      return note.length > 80 ? `${note.slice(0, 80)}…` : note;
    }
    case SecurityPlaybookActionType.AddCaseLabels:
      return ids(config, "labelIds")
        .map((id: string): string => {
          return named(
            lookup.labels,
            id,
            translationKey("a removed label"),
            translator,
          );
        })
        .join(", ");
    case SecurityPlaybookActionType.AddCaseTasks: {
      const tasks: number = ids(config, "tasks").length;
      const count: string = translator.translatePlural(
        { one: "{{count}} task", other: "{{count}} tasks" },
        tasks,
      );

      return text(config, "assigneeUserId")
        ? translator.translateTemplate("{{tasks}} for a person", {
            tasks: count,
          })
        : count;
    }
    case SecurityPlaybookActionType.CheckThreatIntel: {
      const raiseId: string = text(config, "raisePriorityToId");

      return raiseId
        ? translator.translateTemplate(
            "On a match, priority rises to {{priority}}",
            {
              priority: named(
                lookup.casePriorities,
                raiseId,
                translationKey("a removed priority"),
                translator,
                true,
              ),
            },
          )
        : translator.translateText(
            "Notes every entity found in threat intel",
          ) || "";
    }
    case SecurityPlaybookActionType.LookUpEntityActivity: {
      const hours: JSONValue | undefined = config["lookbackInHours"];

      return translator.translatePlural(
        {
          one: "The last {{count}} hour of events",
          other: "The last {{count}} hours of events",
        },
        typeof hours === "number" ? hours : 24,
      );
    }
    case SecurityPlaybookActionType.EmailPeople: {
      const people: number = ids(config, "userIds").length;
      const teams: number = ids(config, "teamIds").length;

      return translator.translateTemplate("{{people}} · {{teams}}", {
        people: translator.translatePlural(
          { one: "{{count}} person", other: "{{count}} people" },
          people,
        ),
        teams: translator.translatePlural(
          { one: "{{count}} team", other: "{{count}} teams" },
          teams,
        ),
      });
    }
    case SecurityPlaybookActionType.NotifyDataStoreOwners:
      return text(config, "message")
        ? translator.translateText(
            "The owners of the case's data stores, with your message",
          ) || ""
        : translator.translateText("The owners of the case's data stores") ||
            "";
    case SecurityPlaybookActionType.PostToSlack:
    case SecurityPlaybookActionType.PostToMicrosoftTeams:
      return `#${text(config, "channelName")}`;
    case SecurityPlaybookActionType.PageOnCall:
      return named(
        lookup.onCallPolicies,
        text(config, "onCallPolicyId"),
        translationKey("a removed on-call policy"),
        translator,
      );
    case SecurityPlaybookActionType.DeclareIncident:
      return translator.translateTemplate("Severity: {{severity}}", {
        severity: named(
          lookup.incidentSeverities,
          text(config, "incidentSeverityId"),
          translationKey("a removed severity"),
          translator,
        ),
      });
    case SecurityPlaybookActionType.SuspendOktaUser:
    case SecurityPlaybookActionType.EndOktaSessions:
    case SecurityPlaybookActionType.ContainCrowdStrikeHost:
    case SecurityPlaybookActionType.IsolateDefenderDevice:
    case SecurityPlaybookActionType.QuarantineNeuVectorWorkload:
    case SecurityPlaybookActionType.DisableEntraIdUser:
    case SecurityPlaybookActionType.SignOutEntraIdUser:
    case SecurityPlaybookActionType.SuspendGoogleWorkspaceUser:
    case SecurityPlaybookActionType.SignOutGoogleWorkspaceUser:
    case SecurityPlaybookActionType.UnsuspendOktaUser:
    case SecurityPlaybookActionType.LiftCrowdStrikeContainment:
    case SecurityPlaybookActionType.ReleaseDefenderDevice:
    case SecurityPlaybookActionType.UnquarantineNeuVectorWorkload:
    case SecurityPlaybookActionType.EnableEntraIdUser:
    case SecurityPlaybookActionType.UnsuspendGoogleWorkspaceUser: {
      const connection: string = named(
        lookup.connections,
        text(config, "connectionId"),
        translationKey("a removed connection"),
        translator,
      );
      const isolation: string = text(config, "isolationType");

      return isolation
        ? translator.translateTemplate(
            "Through {{connection}} ({{isolation}})",
            {
              connection,
              isolation: translator.translateText(isolation) || isolation,
            },
          )
        : translator.translateTemplate("Through {{connection}}", {
            connection,
          });
    }
    case SecurityPlaybookActionType.SendWebhook:
      return text(config, "url");
    case SecurityPlaybookActionType.RunWorkflow:
      return named(
        lookup.workflows,
        text(config, "workflowId"),
        translationKey("a removed workflow"),
        translator,
      );
    case SecurityPlaybookActionType.RunRunbook:
      return named(
        lookup.runbooks,
        text(config, "runbookId"),
        translationKey("a removed runbook"),
        translator,
      );
    case SecurityPlaybookActionType.PreserveEvidence:
      return (
        translator.translateText(
          "Keeps events and session replays, notes traces and exceptions",
        ) || ""
      );
    case SecurityPlaybookActionType.PostStatusPageAnnouncement: {
      const pages: string = ids(config, "statusPageIds")
        .map((id: string): string => {
          return named(
            lookup.statusPages,
            id,
            translationKey("a removed status page"),
            translator,
          );
        })
        .join(", ");

      return config["notifySubscribers"] === true
        ? translator.translateTemplate("On {{pages}}, notifying subscribers", {
            pages,
          })
        : translator.translateTemplate("On {{pages}}", { pages });
    }
    case SecurityPlaybookActionType.FixWithAi:
      return (
        translator.translateText(
          "A pull request for each exception the case's requests threw",
        ) || ""
      );
    case SecurityPlaybookActionType.StopRun: {
      // Why it stops, in the playbook's own words - or what stopping does.
      const reason: string = text(config, "reason")
        .slice(0, 200)
        .replace(/\s+/g, " ")
        .trim();

      if (reason) {
        return reason.length > 80 ? `${reason.slice(0, 80)}…` : reason;
      }

      return translator.translateText("The steps after it do not run") || "";
    }
    case SecurityPlaybookActionType.BlockDataStorePublicAccess:
      return (
        translator.translateText(
          "The buckets and storage accounts the case is about",
        ) || ""
      );
    case SecurityPlaybookActionType.RevokeDataStoreSharing:
      return (
        translator.translateText(
          "The snapshots of the databases the case is about",
        ) || ""
      );
    // How a block of the case's addresses goes, and for how long (#10342).
    case SecurityPlaybookActionType.BlockAddress: {
      const block: BlockAddressConfig = readBlockAddressConfig(config);
      const isChallenge: boolean =
        block.blockAction === SecurityBlockAction.Challenge;

      if (block.duration === SecurityBlockDuration.UntilLifted) {
        return (
          translator.translateText(
            isChallenge
              ? "Challenged, until someone lifts it"
              : "Blocked, until someone lifts it",
          ) || ""
        );
      }

      const length: { count: number; plural: { one: string; other: string } } =
        DURATION_COUNTS[block.duration];

      return translator.translateTemplate(
        isChallenge ? "Challenged, for {{length}}" : "Blocked, for {{length}}",
        { length: translator.translatePlural(length.plural, length.count) },
      );
    }
    case SecurityPlaybookActionType.LiftAddressBlock:
      return (
        translator.translateText(
          "The block on each address the case is about",
        ) || ""
      );
    default:
      return "";
  }
}
