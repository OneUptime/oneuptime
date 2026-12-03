import AIConversation from "../../../Models/DatabaseModels/AIConversation";
import AIRun from "../../../Models/DatabaseModels/AIRun";
import { AIRunStatusHelper } from "../../../Types/AI/AIRunStatus";
import FixProductionStatus, {
  FixProductionStatusHelper,
} from "../../../Types/AI/FixProductionStatus";
import { FindWhereProperty } from "../../../Types/BaseDatabase/Query";
import PullRequestState from "../../../Types/CodeRepository/PullRequestState";
import Query from "../../Types/Database/Query";
import QueryHelper from "../../Types/Database/QueryHelper";
import nextQueryParameterName from "../../Types/Database/QueryParameterName";
import { Raw } from "typeorm";

/*
 * WHICH OF ONEUPTIME AI'S OLD RUNS AND CHATS THE PURGE MAY TAKE (#12205).
 *
 * Every investigation, Code task and chat turn writes an AIRun, its steps
 * (AIRunEvent, tens a run, with the arguments and results of every tool
 * call) and its recordings, and a chat's messages (AIConversationMessage).
 * Nothing deleted them. The daily purge by age (OlderRowsPurge) now deletes
 * the runs and the chats older than the server keeps them - a self-hosted
 * server's AI history length (Types/Retention/LogRetention), OneUptime
 * Cloud's own window - and the database takes the steps, recordings and
 * messages with them (ON DELETE CASCADE). Some old ones stay:
 *
 *   - A run still going - queued, running, waiting for someone's approval -
 *     however old it is.
 *   - A Code task as a whole: its turns are its first run and every run
 *     whose codeTaskId is its id, and none goes while one of them is not
 *     due - written since the cutoff, still going, or with its pull request
 *     open or its fix still checked in production. A task someone replied
 *     in yesterday keeps its first turn. Written, not created: a run asked
 *     again in its own row - a pull request's production review, reviewed
 *     again at every push (ProductionReviewQueue) - moves its updatedAt
 *     only, and a review the purge took would be started over, with a new
 *     comment on the pull request.
 *   - A run whose pull request is still open (AIAgentTaskPullRequest), or
 *     merged with its fix's check in production not decided yet (awaiting
 *     its deploy, or watching it: FixProductionVerifier): the pull
 *     request's page, its state's sync and that check read the run.
 *   - A chat's runs while someone wrote in the chat since the cutoff (its
 *     updatedAt, which every message moves), and the chat itself until its
 *     last run is gone. So a chat goes after its runs, a batch of runs at a
 *     time, and deleting it takes only its messages: no statement deletes a
 *     chat's runs and every one of their steps at once.
 *
 * Literal SQL with nothing of a caller's in it but the cutoff, a bound
 * parameter. The outer row is named as the statement names its table,
 * whether the purge reads it with a find or deletes it outright.
 */

function sqlList(values: Array<string>): string {
  return values
    .map((value: string): string => {
      return `'${value}'`;
    })
    .join(", ");
}

// The statuses of a run that is over: anything else is still going.
function finishedStatusesSql(): string {
  return sqlList(AIRunStatusHelper.terminalStatuses());
}

/*
 * The production statuses of a merged fix whose check is not decided yet:
 * awaiting its deploy, or watching it.
 */
function productionCheckGoingSql(): string {
  return sqlList(
    Object.values(FixProductionStatus).filter(
      (status: FixProductionStatus): boolean => {
        return !FixProductionStatusHelper.isFinal(status);
      },
    ),
  );
}

/*
 * The table a raw condition's column is of, as the statement names it,
 * quoted: a find hands its alias bare (`AIRun._id`, which TypeORM quotes in
 * its own conditions only), a DELETE of the table a bare column.
 */
function tableOf(column: string, tableName: string): string {
  const dot: number = column.lastIndexOf(".");

  if (dot <= 0) {
    return `"${tableName}"`;
  }

  const alias: string = column.substring(0, dot);

  return alias.startsWith('"') ? alias : `"${alias}"`;
}

/*
 * Whether the run named `run` (its table, as the statement names it) may go
 * once older than :cutoffParameter: see the header.
 */
export function aiRunPurgeableSql(
  run: string,
  cutoffParameter: string,
): string {
  const task: string = `COALESCE(${run}."codeTaskId", ${run}."_id")`;

  return [
    `(${run}."conversationId" IS NULL OR EXISTS (SELECT 1 FROM "AIConversation" "chat" WHERE "chat"."_id" = ${run}."conversationId" AND "chat"."updatedAt" < :${cutoffParameter}))`,
    `NOT EXISTS (SELECT 1 FROM "AIRun" "turn" WHERE ("turn"."_id" = ${task} OR "turn"."codeTaskId" = ${task}) AND ("turn"."updatedAt" >= :${cutoffParameter} OR "turn"."status" NOT IN (${finishedStatusesSql()}) OR EXISTS (SELECT 1 FROM "AIAgentTaskPullRequest" "pullRequest" WHERE "pullRequest"."aiRunId" = "turn"."_id" AND ("pullRequest"."pullRequestState" = '${PullRequestState.Open}' OR "pullRequest"."productionStatus" IN (${productionCheckGoingSql()})) AND "pullRequest"."deletedAt" IS NULL)))`,
  ].join(" AND ");
}

// Whether the chat named `conversation` has no run left: see the header.
export function aiConversationPurgeableSql(conversation: string): string {
  return `NOT EXISTS (SELECT 1 FROM "AIRun" "turn" WHERE "turn"."conversationId" = ${conversation}."_id")`;
}

/*
 * The runs the purge may take of those created before `cutoff`
 * (AIRunService.getRowsPurgedByAge).
 */
export function getAIRunsPurgedByAge(cutoff: Date): Query<AIRun> {
  const cutoffParameter: string = nextQueryParameterName();
  const purgeable: FindWhereProperty<any> = Raw(
    (column: string): string => {
      return `(${aiRunPurgeableSql(tableOf(column, "AIRun"), cutoffParameter)})`;
    },
    { [cutoffParameter]: cutoff },
  ) as FindWhereProperty<any>;

  return {
    status: QueryHelper.any(AIRunStatusHelper.terminalStatuses()),
    _id: purgeable,
  } as Query<AIRun>;
}

/*
 * The chats the purge may take of those created before `cutoff`
 * (AIConversationService.getRowsPurgedByAge): no one wrote in them since,
 * and their runs are gone.
 */
export function getAIConversationsPurgedByAge(
  cutoff: Date,
): Query<AIConversation> {
  const runsGone: FindWhereProperty<any> = Raw((column: string): string => {
    return `(${aiConversationPurgeableSql(tableOf(column, "AIConversation"))})`;
  }) as FindWhereProperty<any>;

  return {
    updatedAt: QueryHelper.lessThan(cutoff),
    _id: runsGone,
  } as Query<AIConversation>;
}
