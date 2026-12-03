import Probe, {
  ProbeConnectionStatus,
} from "../../../../Models/DatabaseModels/Probe";
import Workflow from "../../../../Models/DatabaseModels/Workflow";
import WorkflowLog from "../../../../Models/DatabaseModels/WorkflowLog";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import PositiveNumber from "../../../../Types/PositiveNumber";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import WorkflowStatus, {
  getWorkflowStatusLabel,
} from "../../../../Types/Workflow/WorkflowStatus";
import { AIChatCitationTargetType } from "../../../../Types/AI/AIChatTypes";
import MonitorProbeService from "../../../Services/MonitorProbeService";
import ProbeService from "../../../Services/ProbeService";
import WorkflowLogService from "../../../Services/WorkflowLogService";
import WorkflowService from "../../../Services/WorkflowService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import Select from "../../../Types/Database/Select";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import DatabaseRequestType from "../../../Types/BaseDatabase/DatabaseRequestType";
import ColumnPermissions from "../../../Types/Database/Permissions/ColumnPermission";
import ModelPermission from "../../../Types/Database/Permissions/Index";
import Query from "../../../Types/Database/Query";
import MonitorProbe from "../../../../Models/DatabaseModels/MonitorProbe";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OneUptimeDate from "../../../../Types/Date";
import ToolResultSerializer, { SerializedResult } from "./Serializer";
import WidgetBuilder from "./WidgetBuilder";
import { getUnrunWorkflowCardWords } from "./ReadCardWords";
import {
  ObservabilityTool,
  ToolArgs,
  ToolContext,
  ToolExecutionResult,
} from "./ToolTypes";
import { translationKey } from "../../../../Types/Translator";
import {
  AIActionTableCell,
  aiActionPluralSentence,
  aiActionSentence,
  aiActionTerm,
} from "../../../../Types/AI/AIActionWords";
import {
  AI_READ_CITATION_PLURALS,
  AI_READ_CITATIONS,
  AI_READ_PROBE_STATUSES,
  AI_READ_RECORD_TABLE_LINES,
  AI_READ_RECORD_TABLE_TITLES,
  AI_TOOL_CITATIONS,
} from "../../../../Types/AI/AIReadTableWords";
import {
  citationOf,
  citationSentence,
  countFigure,
  yesOrNo,
} from "./ReadTableWords";
import { getDraftFromGraph } from "../../../../Types/Workflow/WorkflowDraft";
import { readWorkflowGraphRevision } from "../../../../Types/Workflow/WorkflowGraphRevision";
import { AIChatRecordSeen } from "../../../../Types/AI/AIChatRecordSeen";
import { getWorkflowComponent, getWorkflowSeen } from "./WorkflowBuilderTools";

/*
 * Derived from the model ACLs so the tool gates can never drift from RBAC.
 * Resolved lazily rather than at module load: this module is pulled in through
 * the service import graph before the model classes are fully wired up, so
 * calling a model method at import time throws a circular-dependency
 * TypeError. By the time a tool actually executes, every module is loaded.
 */
let cachedWorkflowReadPermissions: Array<Permission> | null = null;
const resolveWorkflowReadPermissions: () => Array<Permission> =
  (): Array<Permission> => {
    if (!cachedWorkflowReadPermissions) {
      cachedWorkflowReadPermissions = new Workflow().getReadPermissions();
    }
    return cachedWorkflowReadPermissions;
  };

let cachedProbeReadPermissions: Array<Permission> | null = null;
const resolveProbeReadPermissions: () => Array<Permission> =
  (): Array<Permission> => {
    if (!cachedProbeReadPermissions) {
      cachedProbeReadPermissions = new Probe().getReadPermissions();
    }
    return cachedProbeReadPermissions;
  };

/*
 * Of a probe, what a probe picker shows - and what whoever may pick one reads
 * (Probe's picker readers, who may read, create or edit monitors among them).
 * The global probes are read with exactly this, as OneUptime, the way the
 * /probe/global-probes route serves them: never a probe's key or version.
 */
export const PROBE_PICKER_SELECT: Select<Probe> = {
  _id: true,
  name: true,
  description: true,
  lastAlive: true,
  connectionStatus: true,
};

// And with the version, for the probe's own readers.
export const PROBE_READER_SELECT: Select<Probe> = {
  ...PROBE_PICKER_SELECT,
  probeVersion: true,
};

/*
 * Whether `props` may read the `modelType` rows `query` names, by the read
 * rule every query of them runs first (ModelPermission
 * .checkReadQueryPermission): the table's read list and blocks, the columns
 * asked for, the plan, and - for rows read through another record, as a
 * monitor's probes are read through their monitor - the read of that
 * record. Asked once, before the queries it decides, instead of catching a
 * refusal from each of them.
 */
async function mayRead<TBaseModel extends BaseModel>(data: {
  modelType: { new (): TBaseModel };
  query: Query<TBaseModel>;
  select: Select<TBaseModel> | null;
  props: DatabaseCommonInteractionProps;
}): Promise<boolean> {
  if (data.props.isRoot || data.props.isMasterAdmin) {
    return true;
  }

  try {
    await ModelPermission.checkReadQueryPermission(
      data.modelType,
      data.query,
      data.select,
      data.props,
    );

    return true;
  } catch (err) {
    if (err instanceof NotAuthorizedException) {
      return false;
    }

    throw err;
  }
}

/*
 * What `props` may select of a probe: the probe readers' select (with the
 * version) or the picker readers' (without it), by the column read lists
 * every select is held to (ColumnPermissions, as SelectPermission asks them),
 * or null when neither is readable.
 */
function getProbeSelectFor(
  props: DatabaseCommonInteractionProps,
): Select<Probe> | null {
  if (props.isRoot || props.isMasterAdmin) {
    return PROBE_READER_SELECT;
  }

  const readableColumns: Array<string> =
    ColumnPermissions.getModelColumnsByPermissions(
      Probe,
      ColumnPermissions.getColumnCheckRows(props),
      DatabaseRequestType.Read,
    ).columns;

  const alwaysReadable: Array<string> =
    ColumnPermissions.getExcludedColumnNames();

  for (const select of [PROBE_READER_SELECT, PROBE_PICKER_SELECT]) {
    const isReadable: boolean = Object.keys(select).every(
      (column: string): boolean => {
        return (
          alwaysReadable.includes(column) || readableColumns.includes(column)
        );
      },
    );

    if (isReadable) {
      return select;
    }
  }

  return null;
}

/*
 * This project's custom probes, read as the caller: with their version for
 * the probe's readers, without it for whoever may only pick a probe, and none
 * at all - without a query - for a caller who may read neither, who still
 * gets the global probes, which run most monitors.
 */
async function readProjectProbes(data: {
  limit: number;
  props: DatabaseCommonInteractionProps;
}): Promise<Array<Probe>> {
  const select: Select<Probe> | null = getProbeSelectFor(data.props);

  if (
    !select ||
    !(await mayRead({
      modelType: Probe,
      query: {},
      select: select,
      props: data.props,
    }))
  ) {
    return [];
  }

  return await ProbeService.findBy({
    query: {},
    select: select,
    sort: {
      name: SortOrder.Ascending,
    },
    limit: data.limit,
    skip: 0,
    props: data.props,
  });
}

/*
 * How many of this project's monitors a probe serves, counted as the caller.
 * Asked only of a caller who may read a monitor's probes - and the monitors
 * they are read through - (mayRead, once per run); anyone else's answer
 * leaves the counts out rather than failing.
 */
async function countMonitorsServed(data: {
  probeId: ObjectID;
  projectId: ObjectID;
  props: DatabaseCommonInteractionProps;
}): Promise<PositiveNumber> {
  return await MonitorProbeService.countBy({
    query: {
      probeId: data.probeId,
      projectId: data.projectId,
    },
    props: data.props,
  });
}

// Run outcomes that count as a failure when summarizing recent workflow runs.
const RUN_FAILURE_STATUSES: Set<WorkflowStatus> = new Set<WorkflowStatus>([
  WorkflowStatus.Error,
  WorkflowStatus.Timeout,
  WorkflowStatus.WorkflowCountExceeded,
  WorkflowStatus.NotScheduled,
]);

/*
 * How many recent WorkflowLog rows to scan (one query, project-wide across the
 * listed workflows) when computing per-workflow run outcomes in list mode.
 */
const RECENT_RUNS_LOOKBACK: number = 50;

/*
 * The serializer caps every field at 500 chars but keeps the HEAD of an
 * over-long value — while a workflow run's failure prints at the END of its
 * log. Slice the tail ourselves, under the serializer's cap, so the error
 * line survives serialization.
 */
const LOG_TAIL_CHARS: number = 450;

function tailOfLog(logs: string | undefined): string | undefined {
  if (!logs) {
    return undefined;
  }
  if (logs.length <= LOG_TAIL_CHARS) {
    return logs;
  }
  return `… ${logs.slice(-1 * LOG_TAIL_CHARS)}`;
}

/*
 * Probe staleness threshold, in exact parity with the platform's own status
 * judgment: the Probe:UpdateConnectionStatus worker
 * (App/FeatureSet/Workers/Jobs/Probe/UpdateConnectionStatus.ts) marks a probe
 * Disconnected once lastAlive <= now - 3 minutes (or lastAlive was never set),
 * and the dashboard renders that stored status. Computing the same rule live
 * from lastAlive gives the identical verdict without the worker's up-to-a-
 * minute lag.
 */
const PROBE_STALE_CUTOFF_IN_MINUTES: number = 3;

interface WorkflowRunOutcome {
  lastRunStatus: string | undefined;
  lastRunAt: Date | undefined;
  recentRuns: number;
  recentFailures: number;
}

/*
 * An archived workflow never runs, whatever its enabled switch says. The list
 * leaves archived workflows out (as the Workflows page does); read by id, one
 * is still returned, flagged, so "why did this stop running?" has its answer.
 */
export const ARCHIVED_WORKFLOW_NOTE: string =
  AI_READ_RECORD_TABLE_LINES.workflowArchived;

/*
 * A run's status, as the workflow's runs and the Workflows list say it
 * (Types/Workflow/WorkflowStatus): a cell of the chat's tables in the
 * reader's language (issue #7977). A status this version does not know
 * is data, as stored.
 */
function workflowRunStatusCell(
  status: unknown,
): Record<string, AIActionTableCell> {
  return typeof status === "string" &&
    Object.values(WorkflowStatus).includes(status as WorkflowStatus)
    ? { status: aiActionTerm(getWorkflowStatusLabel(status)) }
    : {};
}

// More than this is more than a model can read and write back whole.
const MAX_WORKFLOW_STEPS_TEXT_LENGTH: number = 48 * 1024;

/*
 * A workflow's steps as update_workflow takes them, with its secrets out: a
 * saved password reads [hidden], and what else looks like one is redacted
 * (Serializer), which the draft keeps as saved when it is written back. Whole or
 * not at all: a draft cut short and written back would remove the rest.
 *
 * Shown, they are what a change the model writes from them is checked
 * against before anyone approves it (issue #6291): every step, by a keyed
 * fingerprint of what it is, every connection, and the graph revision
 * they were read at, kept with the result's citation (recordSeen) - by
 * OneUptime, never the model.
 */
function describeWorkflowSteps(workflow: Workflow): {
  text: string;
  redactionCount: number;
  recordSeen?: AIChatRecordSeen | undefined;
} {
  const redacted: { text: string; count: number } = ToolResultSerializer.redact(
    JSON.stringify(
      getDraftFromGraph({
        graph: workflow.graph,
        getComponent: getWorkflowComponent,
      }),
    ),
  );

  if (redacted.text.length > MAX_WORKFLOW_STEPS_TEXT_LENGTH) {
    return {
      text: "\nThis workflow's steps are too long to read here, so they cannot be changed with update_workflow. Tell the user to change them in its Builder.",
      redactionCount: 0,
    };
  }

  return {
    text: `\nIts steps and connections, as update_workflow takes them:\n${redacted.text}`,
    redactionCount: redacted.count,
    ...(workflow.id
      ? {
          recordSeen: getWorkflowSeen({
            workflowId: workflow.id.toString(),
            graph: workflow.graph,
            // 0 for a workflow saved before revisions were counted, as update_workflow reads it.
            revision: readWorkflowGraphRevision(workflow.graphRevision) ?? 0,
          }),
        }
      : {}),
  };
}

export const QueryWorkflowsTool: ObservabilityTool = {
  name: "query_workflows",
  description:
    "Query automation workflows in this project. List mode returns each workflow (name, description, enabled) with its recent run outcomes — last run status/time and how many of the recent runs failed. Archived workflows are left out of the list, as they never run. Pass workflowId (from the list mode `id` field) to get detail mode: the workflow plus its most recent runs (status, startedAt, completedAt, duration) including the tail of the run log for failed runs — use that to answer 'why did this workflow fail?'. A run marked testRun was started by a person from the Builder while the workflow was turned off, not by its trigger. With includeSteps, detail mode also gives the workflow's steps and connections, as update_workflow takes them. A saved secret reads [hidden].",
  inputSchema: {
    type: "object",
    properties: {
      workflowId: {
        type: "string",
        description:
          "Get one workflow by its ID, with its recent runs and failure logs.",
      },
      runsLimit: {
        type: "number",
        description:
          "Detail mode only: maximum recent runs to return (default 10, max 20).",
      },
      includeSteps: {
        type: "boolean",
        description:
          "Detail mode only: also give the workflow's steps and connections, to change them with update_workflow.",
      },
      limit: {
        type: "number",
        description: "Maximum workflows to return (default 10, max 25).",
      },
      skip: {
        type: "number",
        description:
          "List mode pagination: how many workflows to skip (default 0, max 500).",
      },
    },
  },
  get requiredPermissions(): Array<Permission> {
    return resolveWorkflowReadPermissions();
  },
  execute: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<ToolExecutionResult> => {
    const workflowId: ObjectID | undefined = ToolArgs.getObjectID(
      args,
      "workflowId",
    );

    if (workflowId) {
      const workflow: Workflow | null = await WorkflowService.findOneById({
        id: workflowId,
        select: {
          _id: true,
          name: true,
          description: true,
          isEnabled: true,
          isArchived: true,
          createdAt: true,
          ...(ToolArgs.getBoolean(args, "includeSteps")
            ? { graph: true, graphRevision: true }
            : {}),
        },
        props: ctx.props,
      });

      if (!workflow) {
        const serializedEmpty: SerializedResult =
          ToolResultSerializer.serializeRows([]);

        return {
          dataForLlm: serializedEmpty.text,
          rowCount: serializedEmpty.rowCount,
          // In the reader's language (issue #8311).
          ...citationSentence(AI_TOOL_CITATIONS.workflowById, {
            id: workflowId.toString(),
          }),
          citationTarget: {
            type: AIChatCitationTargetType.WorkflowView,
            params: { workflowId: workflowId.toString() },
          },
          redactionCount: serializedEmpty.redactionCount,
          isTruncated: serializedEmpty.isTruncated,
        };
      }

      const runsLimit: number = ToolArgs.getNumber(args, "runsLimit", {
        defaultValue: 10,
        min: 1,
        max: 20,
      });

      /*
       * projectId is pinned to the tenant from ctx because workflowId is an
       * untrusted model argument — same defense-in-depth as the sibling tools.
       */
      const runs: Array<WorkflowLog> = await WorkflowLogService.findBy({
        query: {
          workflowId: workflowId,
          projectId: ctx.projectId,
        },
        select: {
          _id: true,
          workflowStatus: true,
          startedAt: true,
          completedAt: true,
          resumeAt: true,
          createdAt: true,
          logs: true,
          isTestRun: true,
        },
        sort: {
          createdAt: SortOrder.Descending,
        },
        limit: runsLimit,
        skip: 0,
        props: ctx.props,
      });

      const workflowRow: JSONObject = {
        record: "workflow",
        id: workflow.id?.toString(),
        name: workflow.name,
        description: workflow.description,
        enabled: Boolean(workflow.isEnabled),
        archived: workflow.isArchived === true ? true : undefined,
        createdAt: workflow.createdAt,
      };

      const steps: {
        text: string;
        redactionCount: number;
        recordSeen?: AIChatRecordSeen | undefined;
      } = ToolArgs.getBoolean(args, "includeSteps")
        ? describeWorkflowSteps(workflow)
        : { text: "", redactionCount: 0 };

      const runRows: Array<JSONObject> = runs.map((run: WorkflowLog) => {
        const isFailedRun: boolean = run.workflowStatus
          ? RUN_FAILURE_STATUSES.has(run.workflowStatus)
          : false;

        return {
          record: "run",
          runId: run.id?.toString(),
          status: run.workflowStatus,
          startedAt: run.startedAt,
          completedAt: run.completedAt,
          durationSeconds:
            run.startedAt && run.completedAt
              ? OneUptimeDate.getDifferenceInSeconds(
                  run.completedAt,
                  run.startedAt,
                )
              : undefined,
          resumeAt: run.resumeAt,
          /*
           * A person ran it from the Builder while the workflow was off: a
           * test, which its trigger did not start. Said only when true, so
           * a disabled workflow's test runs are not read as it running.
           */
          testRun: run.isTestRun === true ? true : undefined,
          // Only failed runs carry log text: that is where the answer lives.
          logTail: isFailedRun ? tailOfLog(run.logs) : undefined,
        };
      });

      const rows: Array<JSONObject> = [workflowRow, ...runRows];

      const serialized: SerializedResult =
        ToolResultSerializer.serializeRows(rows);

      return {
        dataForLlm: `${
          workflow.isArchived === true
            ? `${ARCHIVED_WORKFLOW_NOTE}\n${serialized.text}`
            : serialized.text
        }${steps.text}`,
        rowCount: serialized.rowCount,
        // In the reader's language (issues #7977, #7980).
        ...citationOf(
          aiActionPluralSentence(
            AI_READ_CITATION_PLURALS.workflow,
            runs.length,
            {
              name: workflow.name || "",
            },
          ),
        ),
        citationTarget: {
          type: AIChatCitationTargetType.WorkflowView,
          params: { workflowId: workflowId.toString() },
        },
        redactionCount: serialized.redactionCount + steps.redactionCount,
        isTruncated: serialized.isTruncated,
        ...(steps.recordSeen ? { recordSeen: steps.recordSeen } : {}),
        widget:
          runRows.length > 0
            ? WidgetBuilder.table({
                words: {
                  title: aiActionSentence(
                    AI_READ_RECORD_TABLE_TITLES.workflowRecentRuns,
                    { name: workflow.name || "" },
                  ),
                  ...(workflow.isArchived === true
                    ? {
                        description: aiActionSentence(
                          AI_READ_RECORD_TABLE_LINES.workflowArchived,
                        ),
                      }
                    : workflow.isEnabled
                      ? {}
                      : {
                          description: aiActionSentence(
                            AI_READ_RECORD_TABLE_LINES.workflowDisabled,
                          ),
                        }),
                  cells: runRows.map((row: JSONObject) => {
                    return workflowRunStatusCell(row["status"]);
                  }),
                },
                columns: [
                  {
                    key: "status",
                    title: translationKey("Status"),
                    type: "text",
                  },
                  {
                    key: "startedAt",
                    title: translationKey("Started"),
                    type: "date",
                  },
                  {
                    key: "completedAt",
                    title: translationKey("Completed"),
                    type: "date",
                  },
                  {
                    key: "durationSeconds",
                    title: translationKey("Duration (s)"),
                    type: "number",
                  },
                ],
                rows: runRows,
                link: {
                  type: AIChatCitationTargetType.WorkflowView,
                  params: { workflowId: workflowId.toString() },
                },
              })
            : WidgetBuilder.resourceCard({
                title: `Workflow "${workflow.name}"`,
                heading: workflow.name || "Workflow",
                // In the reader's language (issue #7175).
                words: getUnrunWorkflowCardWords({
                  description: workflow.description || undefined,
                  isEnabled: Boolean(workflow.isEnabled),
                  isArchived: workflow.isArchived === true,
                }),
                link: {
                  type: AIChatCitationTargetType.WorkflowView,
                  params: { workflowId: workflowId.toString() },
                },
              }),
      };
    }

    const limit: number = ToolArgs.getNumber(args, "limit", {
      defaultValue: 10,
      min: 1,
      max: 25,
    });
    const skip: number = ToolArgs.getNumber(args, "skip", {
      defaultValue: 0,
      min: 0,
      max: 500,
    });

    const workflows: Array<Workflow> = await WorkflowService.findBy({
      query: { isArchived: false },
      select: {
        _id: true,
        name: true,
        description: true,
        isEnabled: true,
        createdAt: true,
      },
      sort: {
        createdAt: SortOrder.Descending,
      },
      limit: limit,
      skip: skip,
      props: ctx.props,
    });

    const totalCount: number = (
      await WorkflowService.countBy({
        query: { isArchived: false },
        props: ctx.props,
      })
    ).toNumber();

    /*
     * One project-wide query over the listed workflows' recent runs, grouped
     * in memory, instead of one WorkflowLog query per workflow.
     */
    const outcomes: Map<string, WorkflowRunOutcome> = new Map<
      string,
      WorkflowRunOutcome
    >();

    if (workflows.length > 0) {
      const workflowIds: Array<ObjectID> = workflows
        .map((workflow: Workflow) => {
          return workflow.id;
        })
        .filter((id: ObjectID | null | undefined): id is ObjectID => {
          return Boolean(id);
        });

      const recentLogs: Array<WorkflowLog> = await WorkflowLogService.findBy({
        query: {
          workflowId: QueryHelper.any(workflowIds),
          projectId: ctx.projectId,
        },
        select: {
          workflowId: true,
          workflowStatus: true,
          createdAt: true,
        },
        sort: {
          createdAt: SortOrder.Descending,
        },
        limit: RECENT_RUNS_LOOKBACK,
        skip: 0,
        props: ctx.props,
      });

      for (const log of recentLogs) {
        const key: string = log.workflowId?.toString() || "";
        if (!key) {
          continue;
        }

        let outcome: WorkflowRunOutcome | undefined = outcomes.get(key);
        if (!outcome) {
          outcome = {
            lastRunStatus: undefined,
            lastRunAt: undefined,
            recentRuns: 0,
            recentFailures: 0,
          };
          outcomes.set(key, outcome);
        }

        outcome.recentRuns += 1;
        if (
          log.workflowStatus &&
          RUN_FAILURE_STATUSES.has(log.workflowStatus)
        ) {
          outcome.recentFailures += 1;
        }
        // Logs are sorted most-recent-first: the first row seen is the last run.
        if (!outcome.lastRunStatus) {
          outcome.lastRunStatus = log.workflowStatus;
          outcome.lastRunAt = log.createdAt;
        }
      }
    }

    const rows: Array<JSONObject> = workflows.map((workflow: Workflow) => {
      const outcome: WorkflowRunOutcome | undefined = outcomes.get(
        workflow.id?.toString() || "",
      );

      return {
        id: workflow.id?.toString(),
        name: workflow.name,
        description: workflow.description,
        enabled: Boolean(workflow.isEnabled),
        lastRunStatus: outcome?.lastRunStatus,
        lastRunAt: outcome?.lastRunAt,
        recentRuns: outcome ? outcome.recentRuns : 0,
        recentFailures: outcome ? outcome.recentFailures : 0,
      };
    });

    const serialized: SerializedResult =
      ToolResultSerializer.serializeRows(rows);

    let dataForLlm: string = serialized.text;
    if (totalCount > rows.length) {
      dataForLlm = `Showing rows ${skip + 1}–${skip + rows.length} of ${totalCount} total. Pass skip to page further.\n${dataForLlm}`;
    }

    return {
      dataForLlm: dataForLlm,
      rowCount: serialized.rowCount,
      // In the reader's language (issues #7977, #7980).
      ...(totalCount > rows.length
        ? citationSentence(AI_READ_CITATIONS.workflowsPaged, {
            count: countFigure(rows.length),
            total: countFigure(totalCount),
          })
        : citationSentence(AI_READ_CITATIONS.workflows, {
            count: countFigure(serialized.rowCount),
          })),
      citationTarget: {
        type: AIChatCitationTargetType.Workflows,
      },
      redactionCount: serialized.redactionCount,
      isTruncated: serialized.isTruncated,
      widget:
        rows.length > 0
          ? WidgetBuilder.table({
              words: {
                title: aiActionSentence(AI_READ_RECORD_TABLE_TITLES.workflows, {
                  count: countFigure(rows.length),
                }),
                description: aiActionSentence(
                  AI_READ_RECORD_TABLE_LINES.workflowRunOutcomes,
                  { count: countFigure(RECENT_RUNS_LOOKBACK) },
                ),
                // Enabled as Yes or No, and the last run's status by its word.
                cells: rows.map(
                  (row: JSONObject): Record<string, AIActionTableCell> => {
                    const lastRun: Record<string, AIActionTableCell> =
                      workflowRunStatusCell(row["lastRunStatus"]);

                    return {
                      enabled: yesOrNo(row["enabled"] === true),
                      ...(lastRun["status"]
                        ? { lastRunStatus: lastRun["status"] }
                        : {}),
                    };
                  },
                ),
              },
              columns: [
                { key: "name", title: translationKey("Name"), type: "text" },
                {
                  key: "enabled",
                  title: translationKey("Enabled"),
                  type: "text",
                },
                {
                  key: "lastRunStatus",
                  title: translationKey("Last run"),
                  type: "text",
                },
                {
                  key: "lastRunAt",
                  title: translationKey("Last run at"),
                  type: "date",
                },
                {
                  key: "recentFailures",
                  title: translationKey("Recent failures"),
                  type: "number",
                },
              ],
              rows: rows,
              link: { type: AIChatCitationTargetType.Workflows },
            })
          : undefined,
    };
  },
};

export const QueryProbesTool: ObservabilityTool = {
  name: "query_probes",
  description:
    "Query monitoring probes and their health: name, description, probe version (this project's custom probes), lastAlive heartbeat, a connected/disconnected judgment (same 3-minute staleness rule the dashboard status uses) and how many of this project's monitors each probe serves. Use this when a monitor is not being checked or checks look stale — a disconnected probe that serves the monitor is the usual cause; then use query_monitors to inspect the monitor itself. Includes the platform's global probes as well as this project's custom probes.",
  inputSchema: {
    type: "object",
    properties: {
      limit: {
        type: "number",
        description:
          "Maximum probes to return per kind — custom and global (default 10, max 25).",
      },
      includeGlobalProbes: {
        type: "boolean",
        description:
          "Include the platform's global probes (default true). Set false to see only this project's custom probes.",
      },
    },
  },
  get requiredPermissions(): Array<Permission> {
    return resolveProbeReadPermissions();
  },
  execute: async (
    args: JSONObject,
    ctx: ToolContext,
  ): Promise<ToolExecutionResult> => {
    const limit: number = ToolArgs.getNumber(args, "limit", {
      defaultValue: 10,
      min: 1,
      max: 25,
    });
    const includeGlobalProbes: boolean =
      ToolArgs.getBoolean(args, "includeGlobalProbes") ?? true;

    // This project's custom probes — tenant-scoped through ctx.props.
    const projectProbes: Array<Probe> = await readProjectProbes({
      limit: limit,
      props: ctx.props,
    });

    /*
     * Global probes have projectId = null, so the tenant-scoped query above
     * can never return them — yet they run most monitors on OneUptime Cloud.
     * Mirror the platform's own user-facing /probe/global-probes endpoint
     * (Common/Server/API/ProbeAPI.ts): root props with the query pinned to
     * isGlobalProbe: true, and a fixed select of columns that endpoint serves
     * to every signed-in user - never a global probe's key or version.
     */
    let globalProbes: Array<Probe> = [];
    if (includeGlobalProbes) {
      globalProbes = await ProbeService.findBy({
        query: {
          isGlobalProbe: true,
        },
        select: PROBE_PICKER_SELECT,
        sort: {
          name: SortOrder.Ascending,
        },
        limit: limit,
        skip: 0,
        props: {
          isRoot: true,
        },
      });
    }

    const seenProbeIds: Set<string> = new Set<string>();
    const probesWithScope: Array<{ probe: Probe; isGlobal: boolean }> = [];

    for (const probe of projectProbes) {
      const id: string = probe.id?.toString() || "";
      if (!id || seenProbeIds.has(id)) {
        continue;
      }
      seenProbeIds.add(id);
      probesWithScope.push({ probe: probe, isGlobal: false });
    }

    for (const probe of globalProbes) {
      const id: string = probe.id?.toString() || "";
      if (!id || seenProbeIds.has(id)) {
        continue;
      }
      seenProbeIds.add(id);
      probesWithScope.push({ probe: probe, isGlobal: true });
    }

    const now: Date = OneUptimeDate.getCurrentDate();
    const staleCutoff: Date = OneUptimeDate.getSomeMinutesAgo(
      PROBE_STALE_CUTOFF_IN_MINUTES,
    );

    /*
     * Whether the counts are asked for at all: once, for every probe, by the
     * rule each count runs - the project's monitor probes, read through
     * their monitors.
     */
    const mayCountMonitors: boolean =
      probesWithScope.length > 0 &&
      (await mayRead({
        modelType: MonitorProbe,
        query: { projectId: ctx.projectId },
        select: null,
        props: ctx.props,
      }));

    const rows: Array<JSONObject> = await Promise.all(
      probesWithScope.map(
        async (entry: { probe: Probe; isGlobal: boolean }) => {
          /*
           * Tenant-scoped: only THIS project's monitor assignments count —
           * projectId is pinned explicitly because global probes serve every
           * project on the platform.
           */
          const monitorCount: PositiveNumber | null = mayCountMonitors
            ? await countMonitorsServed({
                probeId: entry.probe.id!,
                projectId: ctx.projectId,
                props: ctx.props,
              })
            : null;

          const lastAlive: Date | undefined = entry.probe.lastAlive
            ? OneUptimeDate.fromString(entry.probe.lastAlive)
            : undefined;

          /*
           * Same verdict the status worker writes: connected only when the
           * heartbeat is strictly fresher than the 3-minute cutoff. A probe
           * that never reported is disconnected.
           */
          const isConnected: boolean = lastAlive
            ? lastAlive.getTime() > staleCutoff.getTime()
            : false;

          return {
            id: entry.probe.id?.toString(),
            name: entry.probe.name,
            description: entry.probe.description,
            status: isConnected
              ? ProbeConnectionStatus.Connected
              : ProbeConnectionStatus.Disconnected,
            lastAlive: lastAlive,
            minutesSinceLastAlive: lastAlive
              ? OneUptimeDate.getDifferenceInMinutes(now, lastAlive)
              : undefined,
            probeVersion: entry.probe.probeVersion?.toString(),
            monitorsServed: monitorCount?.toNumber(),
            isGlobalProbe: entry.isGlobal,
          };
        },
      ),
    );

    const disconnectedCount: number = rows.filter((row: JSONObject) => {
      return row["status"] === ProbeConnectionStatus.Disconnected;
    }).length;

    const serialized: SerializedResult =
      ToolResultSerializer.serializeRows(rows);

    return {
      dataForLlm: serialized.text,
      rowCount: serialized.rowCount,
      // In the reader's language (issues #7977, #7980).
      ...(rows.length > 0
        ? citationSentence(AI_READ_CITATIONS.probes, {
            count: countFigure(serialized.rowCount),
            disconnected: countFigure(disconnectedCount),
          })
        : citationSentence(AI_READ_CITATIONS.probesNone)),
      citationTarget: {
        type: AIChatCitationTargetType.Probes,
      },
      redactionCount: serialized.redactionCount,
      isTruncated: serialized.isTruncated,
      widget:
        rows.length > 0
          ? WidgetBuilder.table({
              words: {
                title: aiActionSentence(AI_READ_RECORD_TABLE_TITLES.probes, {
                  count: countFigure(rows.length),
                }),
                description: aiActionSentence(
                  AI_READ_RECORD_TABLE_LINES.probesDisconnected,
                  { minutes: countFigure(PROBE_STALE_CUTOFF_IN_MINUTES) },
                ),
                // Connected or Disconnected, as the Probes page says it.
                cells: rows.map(
                  (row: JSONObject): Record<string, AIActionTableCell> => {
                    return {
                      status: aiActionTerm(
                        row["status"] === ProbeConnectionStatus.Connected
                          ? AI_READ_PROBE_STATUSES.connected
                          : AI_READ_PROBE_STATUSES.disconnected,
                      ),
                    };
                  },
                ),
              },
              columns: [
                { key: "name", title: translationKey("Name"), type: "text" },
                {
                  key: "status",
                  title: translationKey("Status"),
                  type: "text",
                },
                {
                  key: "lastAlive",
                  title: translationKey("Last alive"),
                  type: "date",
                },
                {
                  key: "probeVersion",
                  title: translationKey("Version"),
                  type: "text",
                },
                {
                  key: "monitorsServed",
                  title: translationKey("Monitors"),
                  type: "number",
                },
                {
                  key: "isGlobalProbe",
                  title: translationKey("Global"),
                  type: "text",
                },
              ],
              rows: rows,
              link: { type: AIChatCitationTargetType.Probes },
            })
          : undefined,
    };
  },
};
