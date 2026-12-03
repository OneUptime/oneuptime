import FilterCondition from "../../../Types/Filter/FilterCondition";
import ObjectID from "../../../Types/ObjectID";
import WorkspaceNotificationSummaryItem from "../../../Types/Workspace/NotificationSummary/WorkspaceNotificationSummaryItem";
import WorkspaceNotificationSummaryType from "../../../Types/Workspace/NotificationSummary/WorkspaceNotificationSummaryType";
import NotificationRuleCondition, {
  ConditionType,
  NotificationRuleConditionCheckOn,
} from "../../../Types/Workspace/NotificationRules/NotificationRuleCondition";
import {
  ADA,
  BO,
  CRITICAL,
  LABEL_ONE,
  LABEL_TWO,
  MONITOR_LABEL_TWO,
  PAYMENTS,
} from "./WorkspaceSummaryWindowFixture";
import { FROM_DATE, PROJECT_ID } from "./WorkspaceSummaryWindowWorld";

/*
 * The summaries of WorkspaceSummaryWindowFixture's month that
 * WorkspaceSummaryWindowReads checks, line for line (#12328): every kind of
 * record, everything or a few items, with and without conditions - on what
 * a record has, on the labels of its monitors and on who owns it.
 */

export interface SummaryScenario {
  name: string;
  type: WorkspaceNotificationSummaryType;
  items?: Array<WorkspaceNotificationSummaryItem> | undefined;
  filters?: Array<NotificationRuleCondition> | undefined;
  filterCondition?: FilterCondition | undefined;
}

function condition(
  checkOn: NotificationRuleConditionCheckOn,
  value: string | Array<string>,
  conditionType: ConditionType = ConditionType.ContainsAny,
): NotificationRuleCondition {
  return { checkOn, conditionType, value };
}

const Item: typeof WorkspaceNotificationSummaryItem =
  WorkspaceNotificationSummaryItem;
const CheckOn: typeof NotificationRuleConditionCheckOn =
  NotificationRuleConditionCheckOn;

export const SUMMARY_SCENARIOS: Array<SummaryScenario> = [
  {
    name: "incidents, everything",
    type: WorkspaceNotificationSummaryType.Incident,
  },
  {
    name: "incidents with a label, or on a monitor with a label",
    type: WorkspaceNotificationSummaryType.Incident,
    filterCondition: FilterCondition.Any,
    filters: [
      condition(CheckOn.IncidentLabels, [LABEL_ONE]),
      condition(CheckOn.MonitorLabels, [MONITOR_LABEL_TWO]),
    ],
  },
  {
    name: "incidents Ada owns",
    type: WorkspaceNotificationSummaryType.Incident,
    filters: [condition(CheckOn.IncidentOwners, [ADA])],
  },
  {
    name: "incidents with a label that Ada owns",
    type: WorkspaceNotificationSummaryType.Incident,
    filterCondition: FilterCondition.All,
    filters: [
      condition(CheckOn.IncidentLabels, [LABEL_ONE]),
      condition(CheckOn.IncidentOwners, [ADA]),
    ],
  },
  {
    name: "incidents on the Payments monitor",
    type: WorkspaceNotificationSummaryType.Incident,
    filters: [condition(CheckOn.Monitors, [PAYMENTS.id])],
  },
  {
    name: "incidents whose description mentions payments",
    type: WorkspaceNotificationSummaryType.Incident,
    filters: [
      condition(
        CheckOn.IncidentDescription,
        "payments",
        ConditionType.Contains,
      ),
    ],
  },
  {
    name: "incidents: the count and the list",
    type: WorkspaceNotificationSummaryType.Incident,
    items: [Item.TotalCount, Item.ListWithLinks],
  },
  {
    name: "incidents: the list and who resolved them",
    type: WorkspaceNotificationSummaryType.Incident,
    items: [Item.ListWithLinks, Item.WhoResolved],
  },
  {
    name: "alerts, everything",
    type: WorkspaceNotificationSummaryType.Alert,
  },
  {
    name: "critical alerts, or alerts on a monitor with a label",
    type: WorkspaceNotificationSummaryType.Alert,
    filterCondition: FilterCondition.Any,
    filters: [
      condition(CheckOn.AlertSeverity, [CRITICAL.id]),
      condition(CheckOn.MonitorLabels, [MONITOR_LABEL_TWO]),
    ],
  },
  {
    name: "alerts Bo owns",
    type: WorkspaceNotificationSummaryType.Alert,
    filters: [condition(CheckOn.AlertOwners, [BO])],
  },
  {
    name: "alerts: the resources they affect",
    type: WorkspaceNotificationSummaryType.Alert,
    items: [Item.ResourcesAffected],
  },
  {
    name: "alerts: the times to acknowledge and resolve",
    type: WorkspaceNotificationSummaryType.Alert,
    items: [Item.TimeToAcknowledge, Item.TimeToResolve],
  },
  {
    name: "incident episodes, everything",
    type: WorkspaceNotificationSummaryType.IncidentEpisode,
  },
  {
    name: "incident episodes with a label",
    type: WorkspaceNotificationSummaryType.IncidentEpisode,
    filters: [condition(CheckOn.IncidentEpisodeLabels, [LABEL_ONE])],
  },
  {
    name: "incident episodes: the list, states and time to resolve",
    type: WorkspaceNotificationSummaryType.IncidentEpisode,
    items: [Item.ListWithLinks, Item.StateBreakdown, Item.TimeToResolve],
  },
  {
    name: "alert episodes, everything",
    type: WorkspaceNotificationSummaryType.AlertEpisode,
  },
  {
    name: "alert episodes Ada owns: none",
    type: WorkspaceNotificationSummaryType.AlertEpisode,
    filters: [condition(CheckOn.AlertEpisodeOwners, [ADA])],
  },
  {
    name: "alert episodes Bo owns",
    type: WorkspaceNotificationSummaryType.AlertEpisode,
    filters: [condition(CheckOn.AlertEpisodeOwners, [BO])],
  },
  {
    name: "alert episodes with a label",
    type: WorkspaceNotificationSummaryType.AlertEpisode,
    filters: [condition(CheckOn.AlertEpisodeLabels, [LABEL_TWO])],
  },
];

type Block = { _type: string; text?: string };

interface BuildBlocksData {
  blocks: Array<Block>;
  items: Array<WorkspaceNotificationSummaryItem>;
  type: WorkspaceNotificationSummaryType;
  fromDate: Date;
  projectId: ObjectID;
  filters?: Array<NotificationRuleCondition> | undefined;
  filterCondition?: FilterCondition | undefined;
}

type Builder = {
  buildIncidentBlocks: (data: BuildBlocksData) => Promise<void>;
  buildAlertBlocks: (data: BuildBlocksData) => Promise<void>;
};

// A summary's lines, as WorkspaceNotificationSummaryService builds them: a divider as "---".
export async function summaryLinesOf(
  service: unknown,
  scenario: SummaryScenario,
): Promise<Array<string>> {
  const blocks: Array<Block> = [];
  const builder: Builder = service as Builder;
  const build: BuildBlocksData = {
    blocks: blocks,
    items: scenario.items || [WorkspaceNotificationSummaryItem.All],
    type: scenario.type,
    fromDate: FROM_DATE,
    projectId: PROJECT_ID,
    filters: scenario.filters,
    filterCondition: scenario.filterCondition,
  };

  if (
    scenario.type === WorkspaceNotificationSummaryType.Incident ||
    scenario.type === WorkspaceNotificationSummaryType.IncidentEpisode
  ) {
    await builder.buildIncidentBlocks(build);
  } else {
    await builder.buildAlertBlocks(build);
  }

  return blocks.map((block: Block): string => {
    if (block._type === "WorkspacePayloadDivider") {
      return "---";
    }

    if (block._type === "WorkspacePayloadHeader") {
      return `# ${block.text || ""}`;
    }

    return block.text || "";
  });
}
