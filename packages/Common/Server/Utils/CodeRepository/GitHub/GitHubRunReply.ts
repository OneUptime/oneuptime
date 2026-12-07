import logger from "../../Logger";
import ObjectID from "../../../../Types/ObjectID";
import AIRunStatus, {
  AIRunStatusHelper,
} from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import CodeFixTaskType, {
  CodeFixTaskTypeHelper,
} from "../../../../Types/AI/CodeFixTaskType";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { FindWhereProperty } from "../../../../Types/BaseDatabase/Query";
import OneUptimeDate from "../../../../Types/Date";
import QueryHelper from "../../../Types/Database/QueryHelper";
import nextQueryParameterName from "../../../Types/Database/QueryParameterName";
import { Raw } from "typeorm";
import GitHubCommandType, {
  GitHubCommentKind,
} from "../../../../Types/CodeRepository/GitHubCommand";
import CodeFixTaskContext, {
  CiFailureAutoRepairTaskContext,
  getCiFailureAutoRepairTaskContext,
  getGitHubConversationNumber,
  getGitHubTaskContext,
  GitHubTaskContext,
} from "../../../../Types/AI/CodeFixTaskContext";
import { DashboardClientUrl } from "../../../EnvironmentConfig";
import {
  CodeRepositorySetting,
  getCodeRepositorySettingsPath,
} from "../../../../Types/CodeRepository/CodeRepositorySetting";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRunService from "../../../Services/AIRunService";
import AIAgentTaskPullRequestService from "../../../Services/AIAgentTaskPullRequestService";
import GitHubConversation, { GitHubReaction } from "./GitHubConversation";
import GitHubReplyComposer from "./GitHubReplyComposer";
import GitHubWriteFailure, {
  GitHubWriteFailureVerdict,
} from "./GitHubWriteFailure";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import LIMIT_MAX from "../../../../Types/Database/LimitMax";

/*
 * A GitHub run still owed its answer, as SQL (#12369): a GitHub task
 * (CodeFixTaskTypeHelper.getGitHubTaskTypes) whose context has no
 * reportedToGitHubAt, which markReported and markUnreportable both write.
 * Literal SQL with nothing of a caller's in it, and word for word the
 * predicate of the partial index of exactly these runs (AIRun's @Index,
 * built by AddGitHubRunsAwaitingReportIndex): Postgres reads a partial index
 * only for a query whose conditions include the index's own.
 */
export function gitHubTaskTypeSql(codeFixTaskType: string): string {
  return `${codeFixTaskType} IN (${CodeFixTaskTypeHelper.getGitHubTaskTypes()
    .map((taskType: CodeFixTaskType): string => {
      return `'${taskType}'`;
    })
    .join(", ")})`;
}

export function gitHubRunAwaitingReportSql(taskContext: string): string {
  return `(${taskContext} -> 'github') IS NOT NULL AND (${taskContext} #>> '{github,reportedToGitHubAt}') IS NULL`;
}

/*
 * A run whose next try is due (#12613): no nextOutcomeReportAt, or one at or
 * before the bound parameter named `nowParameter`. toISOString's times,
 * compared byte by byte (COLLATE "C"), sort as the times do; a value that is
 * no time still compares, where a cast would fail the whole read.
 */
export function gitHubRunReportDueSql(
  taskContext: string,
  nowParameter: string,
): string {
  return `(${taskContext} #>> '{github,nextOutcomeReportAt}') IS NULL OR (${taskContext} #>> '{github,nextOutcomeReportAt}') COLLATE "C" <= :${nowParameter}`;
}

// One of the SQL conditions above as a column's condition in a find's query.
function sqlCondition(
  sql: (column: string) => string,
  parameters?: { [name: string]: string },
): FindWhereProperty<any> {
  const condition: (column: string) => string = (column: string): string => {
    return `(${sql(column)})`;
  };

  return parameters ? Raw(condition, parameters) : Raw(condition);
}

/*
 * How long the sweep waits to try a run's outcome again, by how many times
 * GitHub could not take it (#12613): 2 minutes after the first failure, 5
 * after the second, then 15 each time. Two and not one, so a tick's failures
 * sit out the next tick and a run that finished after them gets the batch.
 * Fifteen at most, so an answer lands within a quarter of an hour of GitHub
 * being back: about 96 tries in the sweep's day, where every minute was 1,440.
 */
export const OUTCOME_RETRY_DELAYS_IN_MINUTES: ReadonlyArray<number> = [
  2, 5, 15,
];

export enum GitHubOutcomeDeliveryStatus {
  // GitHub took the write: the run is marked reported.
  Delivered = "Delivered",
  // GitHub refuses it every time: the run is marked, and not tried again.
  RefusedForGood = "RefusedForGood",
  // GitHub may take it later: the run is tried again after a while.
  Failed = "Failed",
}

export interface GitHubOutcomeDelivery {
  status: GitHubOutcomeDeliveryStatus;
  // What GitHub answered, for an outcome that did not land.
  reason?: string | undefined;
  // The earliest GitHub asked to be tried again, when it asked.
  retryNotBefore?: Date | undefined;
}

/*
 * When the sweep next tries a run whose outcome GitHub could not take for
 * the `attempts`th time: that attempt's delay after `now`, or the time GitHub
 * asked for, whichever is later.
 */
export function getNextOutcomeReportAt(data: {
  attempts: number;
  now: Date;
  retryNotBefore?: Date | undefined;
}): Date {
  const step: number =
    Math.min(
      Math.max(data.attempts, 1),
      OUTCOME_RETRY_DELAYS_IN_MINUTES.length,
    ) - 1;
  const next: Date = OneUptimeDate.addRemoveMinutes(
    data.now,
    OUTCOME_RETRY_DELAYS_IN_MINUTES[step]!,
  );

  if (data.retryNotBefore && data.retryNotBefore.getTime() > next.getTime()) {
    return data.retryNotBefore;
  }

  return next;
}

/*
 * A pull request on github.com and nothing more: an owner, a repository, a
 * number, and no path, query or fragment after it. Names are held to letters,
 * digits, ".", "_" and "-" — every character GitHub allows in an owner or a
 * repository name, and none that means anything to markdown or to the command
 * parser.
 */
const OPENED_PULL_REQUEST_URL: RegExp =
  /^https:\/\/github\.com\/([A-Za-z0-9._-]{1,100})\/([A-Za-z0-9._-]{1,100})\/pull\/([1-9][0-9]{0,9})$/;

/*
 * A GitHub run opens one pull request. Only this many reported URLs are read,
 * so a worker that sends more cannot grow the run's context, or the time
 * spent checking them, without limit.
 */
const MAX_OPENED_PULL_REQUESTS: number = 10;

// A pull request the worker reported opening, once it has been checked.
export interface OpenedPullRequest {
  pullRequestNumber: number;
  pullRequestUrl: string;
}

/*
 * How a GitHub-triggered run talks back to the thread it came from.
 *
 * One command produces exactly ONE comment from this app, posted when the run
 * is accepted and EDITED as it finishes. That constraint is the whole design:
 * a long-running agent that appends a comment per state change turns a pull
 * request into a status log, and a reviewer stops reading it.
 *
 * The outcome is delivered by a sweeper rather than by whoever happened to
 * finalize the run. There are five places a run can reach a terminal
 * state — the worker reporting in, the stale-heartbeat sweeper, the orphaned-
 * queue sweeper, the claim-time executability guard, and an explicit cancel —
 * and a comment posted from only some of them is worse than none: the user
 * sees "on it" forever precisely in the cases where something went wrong.
 * `reportedToGitHubAt` on the run's own context makes the sweep idempotent,
 * so a GitHub outage costs a minute rather than the reply.
 */
export default class GitHubRunReply {
  // The task's conversation in Code.
  public static buildRunUrl(data: {
    projectId: ObjectID;
    aiRunId: ObjectID;
  }): string {
    return `${DashboardClientUrl.toString()}/${data.projectId.toString()}/code/tasks/${data.aiRunId.toString()}`;
  }

  // Code, the project's repositories and their tasks.
  public static buildProjectRunsUrl(projectId: ObjectID): string {
    return `${DashboardClientUrl.toString()}/${projectId.toString()}/code`;
  }

  /*
   * A repository's Settings page in Code, landing on one of its settings
   * (CodeRepositorySetting): ".../settings#github-commands" opens the page
   * with More settings open at the GitHub Commands switch.
   */
  public static buildRepositorySettingsUrl(data: {
    projectId: ObjectID;
    codeRepositoryId: ObjectID;
    setting?: CodeRepositorySetting | undefined;
  }): string {
    return `${DashboardClientUrl.toString()}${getCodeRepositorySettingsPath({
      projectId: data.projectId.toString(),
      codeRepositoryId: data.codeRepositoryId.toString(),
      setting: data.setting,
    })}`;
  }

  /*
   * Acknowledge a command in the thread: a reaction on the comment that asked
   * (instant, and unmistakably from this app) and one comment carrying the
   * link to the run.
   *
   * Best-effort by design. The run is already queued and will do its work
   * whether or not GitHub accepted the acknowledgement, and failing the
   * command because a comment did not post would be strictly worse for the
   * user than a quiet start.
   */
  @CaptureSpan()
  public static async acknowledge(data: {
    aiRunId: ObjectID;
    projectId: ObjectID;
    projectName: string | undefined;
    github: GitHubTaskContext;
  }): Promise<number | null> {
    const conversationNumber: number = getGitHubConversationNumber(data.github);

    if (data.github.triggerCommentId) {
      await GitHubConversation.addReactionToComment({
        installationId: data.github.installationId,
        organizationName: data.github.organizationName,
        repositoryName: data.github.repositoryName,
        issueNumber: conversationNumber,
        commentId: data.github.triggerCommentId,
        commentKind: GitHubRunReply.getTriggerCommentKind(data.github),
        reaction: GitHubReaction.Eyes,
      });
    } else {
      await GitHubConversation.addReactionToIssue({
        installationId: data.github.installationId,
        organizationName: data.github.organizationName,
        repositoryName: data.github.repositoryName,
        issueNumber: conversationNumber,
        reaction: GitHubReaction.Eyes,
      });
    }

    try {
      const comment: { commentId: number } =
        await GitHubConversation.createIssueComment({
          installationId: data.github.installationId,
          organizationName: data.github.organizationName,
          repositoryName: data.github.repositoryName,
          issueNumber: conversationNumber,
          body: GitHubReplyComposer.acknowledgement({
            commandType: data.github.commandType,
            runUrl: GitHubRunReply.buildRunUrl({
              projectId: data.projectId,
              aiRunId: data.aiRunId,
            }),
            instruction: data.github.instruction,
            projectName: data.projectName,
          }),
        });

      return comment.commentId;
    } catch (error) {
      logger.error(
        `Could not post the GitHub acknowledgement for run ${data.aiRunId.toString()}: ${error}`,
      );
      return null;
    }
  }

  /*
   * Post the run's outcome, editing the acknowledgement when there is one.
   *
   * Returns true when GitHub accepted the write, so the caller can mark the
   * run reported. A false answer leaves the marker unset and the next sweep
   * tries again — which is what makes a GitHub outage recoverable instead of
   * silently losing the reply. deliverOutcome says why a write did not land.
   */
  public static async reportOutcome(data: {
    run: AIRun;
    github: GitHubTaskContext;
  }): Promise<boolean> {
    const delivery: GitHubOutcomeDelivery =
      await GitHubRunReply.deliverOutcome(data);

    return delivery.status === GitHubOutcomeDeliveryStatus.Delivered;
  }

  /*
   * Post the run's outcome, as reportOutcome does, and say how it went
   * (#12613): Delivered when GitHub took it; RefusedForGood when GitHub will
   * refuse the same write every time - the thread deleted, the repository
   * archived, the App without the permission (GitHubWriteFailure) - so the
   * sweep marks the run and stops; Failed when GitHub may take it later - an
   * outage, a rate limit - so the sweep tries again after a while. Marks
   * nothing itself.
   */
  @CaptureSpan()
  public static async deliverOutcome(data: {
    run: AIRun;
    github: GitHubTaskContext;
    now?: Date | undefined;
  }): Promise<GitHubOutcomeDelivery> {
    const aiRunId: ObjectID | null = data.run.id;
    const projectId: ObjectID | undefined = data.run.projectId;

    if (!aiRunId || !projectId) {
      return {
        status: GitHubOutcomeDeliveryStatus.Failed,
        reason: "the run has no id or no project",
      };
    }

    const runUrl: string = GitHubRunReply.buildRunUrl({
      projectId: projectId,
      aiRunId: aiRunId,
    });

    const body: string = await GitHubRunReply.composeOutcomeBody({
      run: data.run,
      github: data.github,
      runUrl: runUrl,
    });

    const postFresh: () => Promise<void> = async (): Promise<void> => {
      await GitHubConversation.createIssueComment({
        installationId: data.github.installationId,
        organizationName: data.github.organizationName,
        repositoryName: data.github.repositoryName,
        issueNumber: getGitHubConversationNumber(data.github),
        body: body,
      });
    };

    try {
      if (data.github.acknowledgementCommentId) {
        try {
          await GitHubConversation.updateIssueComment({
            installationId: data.github.installationId,
            organizationName: data.github.organizationName,
            repositoryName: data.github.repositoryName,
            commentId: data.github.acknowledgementCommentId,
            body: body,
          });
        } catch (updateError) {
          /*
           * The acknowledgement is gone — someone deleted it, which is an
           * ordinary thing to do to a bot comment. Without this fallback the
           * edit 404s forever: the outcome is never delivered, the run is
           * never marked reported, and the sweep retries the same doomed write
           * every minute until it ages out. A second comment is a far better
           * outcome than silence.
           */
          logger.info(
            `Could not edit the acknowledgement comment for run ${aiRunId.toString()} (${updateError}); posting the outcome as a new comment.`,
          );

          await postFresh();
        }
      } else {
        await postFresh();
      }
    } catch (error) {
      const verdict: GitHubWriteFailureVerdict = GitHubWriteFailure.judge(
        error,
        data.now || OneUptimeDate.getCurrentDate(),
      );

      logger.warn(
        `Could not post the GitHub outcome for run ${aiRunId.toString()}: ${verdict.reason}`,
      );

      return verdict.isPermanent
        ? {
            status: GitHubOutcomeDeliveryStatus.RefusedForGood,
            reason: verdict.reason,
          }
        : {
            status: GitHubOutcomeDeliveryStatus.Failed,
            reason: verdict.reason,
            retryNotBefore: verdict.retryNotBefore,
          };
    }

    /*
     * The reaction is a nicety and must never decide whether we reported —
     * the comment has already landed by this point, and re-posting it on the
     * next sweep because a reaction failed would be a duplicate. Wrapped as
     * well as swallowed inside addReactionToComment, so this stays true even
     * if that contract ever changes.
     */
    if (data.github.triggerCommentId) {
      try {
        await GitHubConversation.addReactionToComment({
          installationId: data.github.installationId,
          organizationName: data.github.organizationName,
          repositoryName: data.github.repositoryName,
          issueNumber: getGitHubConversationNumber(data.github),
          commentId: data.github.triggerCommentId,
          commentKind: GitHubRunReply.getTriggerCommentKind(data.github),
          reaction:
            data.run.status === AIRunStatus.Completed
              ? GitHubReaction.Rocket
              : GitHubReaction.Confused,
        });
      } catch (reactionError) {
        logger.debug(`Could not add the outcome reaction: ${reactionError}`);
      }
    }

    return { status: GitHubOutcomeDeliveryStatus.Delivered };
  }

  /*
   * A run queued before the kind was recorded carries none. Those were all
   * reacted on as conversation comments, so that is what they are read as —
   * the same route, and the same result, as before.
   */
  private static getTriggerCommentKind(
    github: GitHubTaskContext,
  ): GitHubCommentKind {
    return github.triggerCommentKind || GitHubCommentKind.IssueComment;
  }

  private static async composeOutcomeBody(data: {
    run: AIRun;
    github: GitHubTaskContext;
    runUrl: string;
  }): Promise<string> {
    if (data.run.status === AIRunStatus.Cancelled) {
      /*
       * Not GitHubReplyComposer.cancelled — that one answers the person who
       * typed "cancel" and counts what it stopped across the thread. THIS
       * comment is one run's own acknowledgement being closed out, and three
       * cancelled runs must not each announce "cancelled 1 run on this
       * thread". It also carries the run link, which is the one outcome where
       * a reader most wants to see how far it got.
       */
      return GitHubReplyComposer.cancelledRun({ runUrl: data.runUrl });
    }

    if (data.run.status === AIRunStatus.NoFixFound) {
      return GitHubReplyComposer.noChangeProposed({
        reason: data.run.errorMessage,
        runUrl: data.runUrl,
      });
    }

    if (data.run.status !== AIRunStatus.Completed) {
      return GitHubReplyComposer.failed({
        reason: data.run.errorMessage,
        runUrl: data.runUrl,
      });
    }

    return GitHubReplyComposer.completed({
      commandType: data.github.commandType,
      runUrl: data.runUrl,
      resultLines: await GitHubRunReply.buildResultLines(data),
    });
  }

  /*
   * What the run actually produced, in the reader's terms.
   *
   * A revision and a review deliberately do NOT list pull request links: the
   * revision pushed to the pull request the comment is already on, and the
   * review is right there in the thread. Linking a reader to the page they
   * are reading is noise.
   */
  private static async buildResultLines(data: {
    run: AIRun;
    github: GitHubTaskContext;
  }): Promise<Array<string>> {
    if (data.github.commandType === GitHubCommandType.Revise) {
      const ciRepair: CiFailureAutoRepairTaskContext | null =
        getCiFailureAutoRepairTaskContext(data.run.taskContext);

      if (ciRepair) {
        return [
          `I pushed an automated CI repair commit (attempt ${ciRepair.attemptNumber} of ${ciRepair.maxAttempts}) to this pull request's branch to fix failing CI checks.`,
        ];
      }

      return [
        "I pushed my changes to this pull request's branch. Please re-review the new commits.",
      ];
    }

    if (data.github.commandType === GitHubCommandType.Review) {
      return ["My review is posted on this pull request."];
    }

    const pullRequests: Array<AIAgentTaskPullRequest> =
      await AIAgentTaskPullRequestService.findBy({
        query: { aiRunId: data.run.id! },
        select: { pullRequestUrl: true, pullRequestNumber: true },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });

    if (pullRequests.length === 0) {
      /*
       * Recording a pull request can fail after GitHub has opened it, and the
       * run still finishes Completed. The worker then reports the pull
       * requests it opened with that status, and they are linked here rather
       * than denied while the thread can already see them.
       */
      const openedPullRequests: Array<OpenedPullRequest> =
        GitHubRunReply.readOpenedPullRequests({
          pullRequestUrls: data.github.openedPullRequestUrls,
          github: data.github,
        });

      if (openedPullRequests.length === 0) {
        return ["The run finished, but it did not record a pull request."];
      }

      return openedPullRequests.map((pullRequest: OpenedPullRequest) => {
        return GitHubRunReply.describeOpenedPullRequest(pullRequest);
      });
    }

    return pullRequests.map((pullRequest: AIAgentTaskPullRequest) => {
      return GitHubRunReply.describeOpenedPullRequest({
        pullRequestNumber: pullRequest.pullRequestNumber,
        pullRequestUrl: pullRequest.pullRequestUrl?.toString() || "",
      });
    });
  }

  private static describeOpenedPullRequest(data: {
    pullRequestNumber: number | undefined;
    pullRequestUrl: string;
  }): string {
    return data.pullRequestNumber
      ? `Opened #${data.pullRequestNumber} — ${data.pullRequestUrl}`
      : `Opened a pull request — ${data.pullRequestUrl}`;
  }

  /*
   * The pull requests a worker reported opening, kept only where each is
   * plainly a pull request of the repository this run was started from.
   *
   * Nothing else checked them: they arrived as strings with the worker's
   * status report, while the result lines they become go into the comment
   * unescaped (see GitHubReplyComposer.completed). So a value that is not
   * exactly https://github.com/{organization}/{repository}/pull/{number}, for
   * this run's repository, is dropped rather than escaped. GitHub compares
   * those names without case, and so does this. Each pull request is kept
   * once, in the order reported.
   */
  public static readOpenedPullRequests(data: {
    pullRequestUrls: unknown;
    github: GitHubTaskContext;
  }): Array<OpenedPullRequest> {
    if (!Array.isArray(data.pullRequestUrls)) {
      return [];
    }

    const reportedUrls: Array<unknown> = data.pullRequestUrls.slice(
      0,
      MAX_OPENED_PULL_REQUESTS,
    );

    const openedPullRequests: Array<OpenedPullRequest> = [];

    for (const pullRequestUrl of reportedUrls) {
      if (typeof pullRequestUrl !== "string") {
        continue;
      }

      const match: RegExpExecArray | null =
        OPENED_PULL_REQUEST_URL.exec(pullRequestUrl);

      if (
        !match ||
        match[1]!.toLowerCase() !==
          data.github.organizationName.toLowerCase() ||
        match[2]!.toLowerCase() !== data.github.repositoryName.toLowerCase()
      ) {
        continue;
      }

      const pullRequestNumber: number = Number(match[3]);

      const isRepeat: boolean = openedPullRequests.some(
        (openedPullRequest: OpenedPullRequest) => {
          return openedPullRequest.pullRequestNumber === pullRequestNumber;
        },
      );

      if (!isRepeat) {
        openedPullRequests.push({
          pullRequestNumber: pullRequestNumber,
          pullRequestUrl: pullRequestUrl,
        });
      }
    }

    return openedPullRequests;
  }

  /*
   * The run's context with the pull requests its worker reported opening, to
   * be written with the Completed status — or null when there is nothing to
   * write: the run did not come from GitHub, or none of what was reported is
   * a pull request of its repository.
   *
   * Only what readOpenedPullRequests keeps is stored, and the whole context
   * is spread back in, because TypeORM replaces a jsonb column (see
   * markReported).
   */
  public static withOpenedPullRequestUrls(data: {
    taskContext: CodeFixTaskContext | undefined;
    pullRequestUrls: unknown;
  }): CodeFixTaskContext | null {
    const github: GitHubTaskContext | null = getGitHubTaskContext(
      data.taskContext,
    );

    if (!github) {
      return null;
    }

    const openedPullRequests: Array<OpenedPullRequest> =
      GitHubRunReply.readOpenedPullRequests({
        pullRequestUrls: data.pullRequestUrls,
        github: github,
      });

    if (openedPullRequests.length === 0) {
      return null;
    }

    return {
      ...data.taskContext,
      github: {
        ...github,
        openedPullRequestUrls: openedPullRequests.map(
          (openedPullRequest: OpenedPullRequest) => {
            return openedPullRequest.pullRequestUrl;
          },
        ),
      },
    };
  }

  /*
   * Mark a run as having reported to GitHub.
   *
   * Written back into the run's own taskContext rather than a new column: the
   * marker is meaningless without the conversation it belongs to, and a column
   * would need a migration to say something the JSON already can.
   *
   * The whole taskContext is spread back in. TypeORM writes a jsonb column by
   * REPLACING it, so writing `{ github: ... }` alone would silently drop every
   * sibling key — traceId, serviceName, telemetryServiceId, the pinned
   * investigation snapshot. A GitHub run happens to carry none of those today,
   * which is exactly why this would go unnoticed until the first recipe that
   * does.
   */
  @CaptureSpan()
  public static async markReported(data: {
    aiRunId: ObjectID;
    taskContext: CodeFixTaskContext | undefined;
    github: GitHubTaskContext;
  }): Promise<void> {
    await AIRunService.updateOneById({
      id: data.aiRunId,
      data: {
        taskContext: {
          ...(data.taskContext || {}),
          github: {
            ...data.github,
            reportedToGitHubAt: new Date().toISOString(),
          },
        },
      } as never,
      props: { isRoot: true },
    });
  }

  /*
   * Mark a run whose GitHub context is unusable, so the sweep stops
   * re-selecting it.
   *
   * These exist: the claim guard fails a run with an incomplete context, which
   * makes it terminal with the same incomplete context still on it. Without a
   * marker, the sweep picks it up, finds nothing it can report, and does that
   * again every minute for twenty-four hours. Nothing reads a malformed
   * context for anything else, so stamping the marker onto whatever is there
   * is safe — and it is the only way to say "considered, cannot be reported".
   *
   * The same marker ends a run whose outcome GitHub refuses for good — its
   * thread deleted, its repository archived, the App without the permission
   * (#12613): trying again every minute for a day would change nothing.
   */
  @CaptureSpan()
  public static async markUnreportable(data: {
    aiRunId: ObjectID;
    taskContext: CodeFixTaskContext | undefined;
  }): Promise<void> {
    await AIRunService.updateOneById({
      id: data.aiRunId,
      data: {
        taskContext: {
          ...(data.taskContext || {}),
          github: {
            ...((data.taskContext?.github || {}) as Partial<GitHubTaskContext>),
            reportedToGitHubAt: new Date().toISOString(),
          },
        },
      } as never,
      props: { isRoot: true },
    });
  }

  /*
   * Hold a run's outcome back after GitHub could not take it, for a while it
   * may get over (#12613): one more attempt counted, and the next try at
   * getNextOutcomeReportAt's time, which the sweep's read waits for. Returns
   * that time.
   */
  @CaptureSpan()
  public static async deferReport(data: {
    aiRunId: ObjectID;
    taskContext: CodeFixTaskContext | undefined;
    github: GitHubTaskContext;
    now: Date;
    retryNotBefore?: Date | undefined;
  }): Promise<Date> {
    const attempts: number = (data.github.outcomeReportAttempts || 0) + 1;
    const nextAt: Date = getNextOutcomeReportAt({
      attempts: attempts,
      now: data.now,
      retryNotBefore: data.retryNotBefore,
    });

    await AIRunService.updateOneById({
      id: data.aiRunId,
      data: {
        taskContext: {
          ...(data.taskContext || {}),
          github: {
            ...data.github,
            outcomeReportAttempts: attempts,
            nextOutcomeReportAt: nextAt.toISOString(),
          },
        },
      } as never,
      props: { isRoot: true },
    });

    return nextAt;
  }

  /*
   * The finished GitHub runs whose thread is still owed its answer, the
   * longest waiting first (#12369): finished since `since`, and marked
   * neither reported nor unreportable. Decided in SQL, so an answered run is
   * not read again, and a busy day's answered runs cannot fill the batch
   * ahead of one still waiting. Before, the sweep read the first `limit` runs
   * that finished in the day, in no order, every minute, and skipped the
   * answered ones in code: past `limit` GitHub runs a day, the batch could
   * hold only answered runs, and a new one was never answered.
   *
   * A run held back after a failure (deferReport) is left out until its next
   * try is due at `now` (#12613), so the runs GitHub keeps failing do not
   * fill the batch ahead of one that just finished.
   */
  @CaptureSpan()
  public static async findRunsAwaitingReport(data: {
    since: Date;
    limit: number;
    now?: Date | undefined;
  }): Promise<Array<AIRun>> {
    const now: Date = data.now || OneUptimeDate.getCurrentDate();
    const nowParameter: string = nextQueryParameterName();

    return await AIRunService.findBy({
      query: {
        runType: AIRunType.CodeFix,
        codeFixTaskType: sqlCondition(gitHubTaskTypeSql),
        status: QueryHelper.any(AIRunStatusHelper.terminalStatuses()),
        completedAt: QueryHelper.greaterThan(data.since),
        taskContext: sqlCondition(
          (column: string): string => {
            return `(${gitHubRunAwaitingReportSql(column)}) AND (${gitHubRunReportDueSql(column, nowParameter)})`;
          },
          { [nowParameter]: now.toISOString() },
        ),
      },
      select: {
        _id: true,
        projectId: true,
        status: true,
        errorMessage: true,
        taskContext: true,
      },
      sort: {
        completedAt: SortOrder.Ascending,
      },
      limit: data.limit,
      skip: 0,
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * Whether a run's GitHub context is present but already reported. Separates
   * "nothing to do" from "cannot be done", which the sweep has to treat
   * differently — see markUnreportable.
   */
  public static hasReportableContext(run: AIRun): boolean {
    return Boolean(getGitHubTaskContext(run.taskContext as CodeFixTaskContext));
  }

  // A run whose conversation is still waiting to hear how it went.
  public static needsOutcomeReport(run: AIRun): GitHubTaskContext | null {
    const github: GitHubTaskContext | null = getGitHubTaskContext(
      run.taskContext as CodeFixTaskContext,
    );

    if (!github || github.reportedToGitHubAt) {
      return null;
    }

    return github;
  }

  /*
   * A one-line description of a live run, for "@mention status".
   *
   * Deliberately terse and free of internal vocabulary: someone reading a pull
   * request wants "revising this pull request (started 4 minutes ago)", not a
   * run id and an enum.
   */
  public static describeLiveRun(run: AIRun): string {
    const github: GitHubTaskContext | null = getGitHubTaskContext(
      run.taskContext as CodeFixTaskContext,
    );

    const what: string = github
      ? GitHubRunReply.describeCommandForStatus(github.commandType)
      : "working";

    return run.status === AIRunStatus.Queued
      ? `${what} — queued, waiting for an agent`
      : `${what} — in progress`;
  }

  private static describeCommandForStatus(
    commandType: GitHubCommandType,
  ): string {
    switch (commandType) {
      case GitHubCommandType.Review:
        return "Reviewing this pull request";
      case GitHubCommandType.Revise:
        return "Revising this pull request";
      case GitHubCommandType.Implement:
        return "Working on this issue";
      default:
        return "Working";
    }
  }
}
