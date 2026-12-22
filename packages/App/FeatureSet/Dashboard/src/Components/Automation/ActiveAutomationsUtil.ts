import { JSONObject } from "Common/Types/JSON";
import RunbookRuleTriggerEntity from "Common/Types/Runbook/RunbookRuleTriggerEntity";
import { ComponentType } from "Common/Types/Workflow/Component";
import NotificationRuleEventType from "Common/Types/Workspace/NotificationRules/EventType";

export enum ActiveAutomationEntityType {
  Incident = "Incident",
  Alert = "Alert",
  Monitor = "Monitor",
  ScheduledMaintenance = "ScheduledMaintenance",
}

const WORKFLOW_TRIGGER_PREFIXES: Record<
  ActiveAutomationEntityType,
  ReadonlyArray<string>
> = {
  [ActiveAutomationEntityType.Incident]: [
    "incident-on-",
    "incident-state-timeline-on-",
  ],
  [ActiveAutomationEntityType.Alert]: ["alert-on-", "alert-state-timeline-on-"],
  [ActiveAutomationEntityType.Monitor]: [
    "monitor-on-",
    "monitor-status-timeline-on-",
  ],
  [ActiveAutomationEntityType.ScheduledMaintenance]: [
    "scheduled-maintenance-on-",
    "scheduled-maintenance-state-timeline-on-",
  ],
};

export const WORKSPACE_EVENT_TYPE_FOR_ENTITY: Record<
  ActiveAutomationEntityType,
  NotificationRuleEventType
> = {
  [ActiveAutomationEntityType.Incident]: NotificationRuleEventType.Incident,
  [ActiveAutomationEntityType.Alert]: NotificationRuleEventType.Alert,
  [ActiveAutomationEntityType.Monitor]: NotificationRuleEventType.Monitor,
  [ActiveAutomationEntityType.ScheduledMaintenance]:
    NotificationRuleEventType.ScheduledMaintenance,
};

export const RUNBOOK_TRIGGER_ENTITY_FOR_ENTITY: Partial<
  Record<ActiveAutomationEntityType, RunbookRuleTriggerEntity>
> = {
  [ActiveAutomationEntityType.Incident]: RunbookRuleTriggerEntity.Incident,
  [ActiveAutomationEntityType.Alert]: RunbookRuleTriggerEntity.Alert,
  [ActiveAutomationEntityType.ScheduledMaintenance]:
    RunbookRuleTriggerEntity.ScheduledMaintenance,
};

export const getWorkflowTriggerMetadataId: (
  graph: JSONObject | null | undefined,
) => string | null = (graph: JSONObject | null | undefined): string | null => {
  if (!graph || typeof graph !== "object") {
    return null;
  }

  const nodes: unknown = graph["nodes"];

  if (!Array.isArray(nodes)) {
    return null;
  }

  for (const node of nodes) {
    if (!node || typeof node !== "object") {
      continue;
    }

    const data: unknown = (node as JSONObject)["data"];

    if (!data || typeof data !== "object") {
      continue;
    }

    const dataObj: JSONObject = data as JSONObject;

    if (
      dataObj["componentType"] === ComponentType.Trigger &&
      typeof dataObj["metadataId"] === "string" &&
      dataObj["metadataId"].trim()
    ) {
      return dataObj["metadataId"].trim();
    }
  }

  return null;
};

export const doesWorkflowTriggerForEntity: (
  graph: JSONObject | null | undefined,
  entityType: ActiveAutomationEntityType,
) => boolean = (
  graph: JSONObject | null | undefined,
  entityType: ActiveAutomationEntityType,
): boolean => {
  const triggerId: string | null = getWorkflowTriggerMetadataId(graph);

  if (!triggerId) {
    return false;
  }

  const lowerTriggerId: string = triggerId.toLowerCase();

  return WORKFLOW_TRIGGER_PREFIXES[entityType].some(
    (prefix: string): boolean => {
      return lowerTriggerId.startsWith(prefix);
    },
  );
};
