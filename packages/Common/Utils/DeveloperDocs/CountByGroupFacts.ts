import DatabaseBaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { isCountByGroupColumn } from "../../Types/Database/CountByGroup";
import {
  TableColumnMetadata,
  getTableColumnsReadonly,
} from "../../Types/Database/TableColumn";
import Dictionary from "../../Types/Dictionary";
import { isApiExcludedForPermissions } from "./TerraformSchema";

/*
 * WHICH RESOURCES ANSWER A GROUPED COUNT, AND BY WHICH FIELDS (#12670).
 *
 * BaseAPI registers POST <path>/count-by-group for every resource
 * (Types/Database/CountByGroup, #12436), but a service that reads its
 * records through hooks of its own - an alert's, say - refuses it, as a
 * grouped count runs none of those hooks (DatabaseService.canCountByGroup).
 * A service whose hooks a grouped count's query can be narrowed by, as its
 * count is, answers it (narrowGroupedCountQuery, #12442): incidents, whose
 * private ones are counted only for those who may see them, and exception
 * groups. The OpenAPI spec and the API reference load no service, so the
 * models whose services refuse are named here, by table.
 * Tests/Server/Services/CountByGroupFacts holds this list to the services,
 * both ways: a service given a read hook of its own fails it until its
 * table is added here, or its narrowing written.
 */
export const COUNT_BY_GROUP_REFUSED_TABLES: ReadonlyArray<string> = [
  "AIAgentTaskPullRequest",
  "AIConversation",
  "AIConversationMessage",
  "AIRun",
  "AIRunEvent",
  "Alert",
  "AlertEpisode",
  "AlertEpisodeFeed",
  "AlertEpisodeInternalNote",
  "AlertEpisodeMember",
  "AlertEpisodeOwnerTeam",
  "AlertEpisodeOwnerUser",
  "AlertEpisodeStateTimeline",
  "AlertFeed",
  "AlertInternalNote",
  "AlertMeasurementValue",
  "AlertOwnerTeam",
  "AlertOwnerUser",
  "AlertStateTimeline",
  "AlertVideoCall",
  "ApiKey",
  "AutoRemediationDecision",
  "AutoRemediationSuggestion",
  "BackupSetting",
  "BillingInvoice",
  "BillingPaymentMethod",
  "CallLog",
  "DataAlert",
  "EmailLog",
  "File",
  "GlobalConfig",
  "IncidentAlert",
  "IncidentEpisode",
  "IncidentEpisodeFeed",
  "IncidentEpisodeInternalNote",
  "IncidentEpisodeMember",
  "IncidentEpisodeOwnerTeam",
  "IncidentEpisodeOwnerUser",
  "IncidentEpisodePublicNote",
  "IncidentEpisodeRoleMember",
  "IncidentEpisodeStateTimeline",
  "IncidentFeed",
  "IncidentInternalNote",
  "IncidentMeasurementValue",
  "IncidentMember",
  "IncidentOwnerTeam",
  "IncidentOwnerUser",
  "IncidentPostmortemActionItem",
  "IncidentPostmortemComment",
  "IncidentPostmortemVersion",
  "IncidentPublicNote",
  "IncidentSla",
  "IncidentStateTimeline",
  "IncidentVideoCall",
  "LlmLog",
  "MetricType",
  "OnCallDutyPolicyExecutionLog",
  "OnCallDutyPolicyExecutionLogTimeline",
  "Project",
  "PushNotificationLog",
  "RunbookExecution",
  "RunnerJob",
  "SecurityBlocklistFeed",
  "SmsLog",
  "TableView",
  "TelegramLog",
  "TelemetryExceptionActivity",
  "UserTotpAuth",
  "VercelMarketplaceInstallation",
  "WebhookLog",
  "WhatsAppLog",
  "WorkspaceNotificationLog",
  "WorkspaceUserAuthToken",
];

const REFUSED: ReadonlySet<string> = new Set<string>(
  COUNT_BY_GROUP_REFUSED_TABLES,
);

// Whether a model's service refuses a grouped count (above).
export function isCountByGroupRefused(model: DatabaseBaseModel): boolean {
  return REFUSED.has(model.tableName || "");
}

/*
 * The fields a resource's grouped count may group by, as the spec and the
 * API reference list them, in the model's order: each one somebody may
 * read, that the reference documents, of a kind a grouped count groups on
 * (isCountByGroupColumn). None for a resource that refuses a grouped
 * count, or that no API key may read (a user's own records: the spec
 * documents no read of them). A reader is still refused a field they may
 * not read.
 */
export function getCountByGroupColumns(
  model: DatabaseBaseModel,
): Array<string> {
  return groupableColumnsOf(model, Infinity);
}

/*
 * Whether a resource answers a grouped count by any field: what
 * getCountByGroupColumns says, read only to its first field. Whether a
 * resource has the CLI's count-by-group (CliCommands, #12709), asked of
 * the one a run dispatches to, and of every resource where the docs and
 * the CLI's tests list them all.
 */
export function hasCountByGroupColumns(model: DatabaseBaseModel): boolean {
  return groupableColumnsOf(model, 1).length > 0;
}

// The fields a grouped count groups by, up to `atMost` of them (above).
function groupableColumnsOf(
  model: DatabaseBaseModel,
  atMost: number,
): Array<string> {
  if (
    isCountByGroupRefused(model) ||
    isApiExcludedForPermissions(model.readRecordPermissions)
  ) {
    return [];
  }

  const columns: Readonly<Dictionary<TableColumnMetadata>> =
    getTableColumnsReadonly(model);
  const names: Array<string> = [];

  for (const name of Object.keys(columns)) {
    if (names.length >= atMost) {
      break;
    }

    const column: TableColumnMetadata | undefined = columns[name];

    if (
      column &&
      !column.hideColumnInDocumentation &&
      (model.getColumnAccessControlFor(name)?.read || []).length > 0 &&
      isCountByGroupColumn(name, column)
    ) {
      names.push(name);
    }
  }

  return names;
}
