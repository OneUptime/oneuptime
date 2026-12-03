import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import AIAgentTaskPullRequestService from "../../../Services/AIAgentTaskPullRequestService";
import CodeRepositoryService from "../../../Services/CodeRepositoryService";
import CodeFixTaskType from "../../../../Types/AI/CodeFixTaskType";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import FixPullRequestRead, {
  FixPullRequestCiRead,
} from "../../AI/CodeFix/FixPullRequestRead";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import GitHubUtil, {
  GitHubCheckRunsSummary,
  GitHubInstallationToken,
  GitHubPullRequestMerge,
} from "./GitHub";
import GitHubInstallationBinding from "./GitHubInstallationBinding";
import GitHubPullRequestDeliveries from "./GitHubPullRequestDeliveries";
import GitHubWebhookEvents, {
  GitHubWebhookRepository,
} from "./GitHubWebhookEvents";

// More connections of one repository than any account has; a bound, not a target.
const MAX_CONNECTIONS_OF_A_REPOSITORY: number = 10;

// A commit, as GitHub names it in a pull request's head.
const COMMIT_SHA: RegExp = /^[0-9a-f]{40}$/;

export enum GitHubFixPullRequestOutcome {
  // Not a closed or pushed-to pull request: nothing was looked up.
  NotTracked = "not-tracked",
  // No pull request of OneUptime's AI agent is open with that number there.
  NoFixPullRequest = "no-fix-pull-request",
  // Merged or closed: the rows say so, with the CI read once.
  Closed = "fix-pull-request-closed",
  // New commits: the next sweep reads its CI.
  DueForRead = "fix-pull-request-due-for-read",
}

/*
 * GitHub's pull request webhook, for the pull requests OneUptime's AI agent
 * opened (#12368).
 *
 * AIAgent:SyncPullRequestStates used to ask GitHub about every open one
 * every half hour - its state, and its CI - two calls each, for as long as
 * it stayed open, from the installation's own rate limit. GitHub already
 * says when a pull request is merged or closed: on `closed`, the rows say
 * so now, with the merge commit and time from the payload, and its CI read
 * once, by the head commit, which outlives a deleted branch. On
 * `synchronize` (new commits pushed), the CI that runs for them is the next
 * sweep's to read. The sweep reads each open one on GitHub once a day
 * besides, for the deliveries that never arrive - and on every run, as
 * before, for an installation whose pull request deliveries do not reach
 * this server at all (GitHubPullRequestDeliveries, which every delivery
 * here updates).
 *
 * A delivery is verified (X-Hub-Signature-256, the route) and read once
 * (GitHubWebhookHandler's delivery fence) before it gets here. The rows are
 * matched as the sweep finds them: the repository connected through the
 * delivery's installation, which its project must own
 * (GitHubInstallationBinding, GHSA-xx95-gmcf-7q86), and the pull request's
 * number in it.
 */
export default class GitHubFixPullRequestEvents {
  @CaptureSpan()
  public static async onPullRequestEvent(
    payload: JSONObject,
  ): Promise<GitHubFixPullRequestOutcome> {
    const installationId: string | null =
      GitHubWebhookEvents.getInstallationId(payload);

    // Its pull request webhook reaches this server, whatever the action.
    if (installationId) {
      await GitHubPullRequestDeliveries.markReceived(installationId);
    }

    const action: string | null = GitHubWebhookEvents.getAction(payload);

    if (action !== "closed" && action !== "synchronize") {
      return GitHubFixPullRequestOutcome.NotTracked;
    }

    const repository: GitHubWebhookRepository | null =
      GitHubWebhookEvents.getRepository(payload);
    const pullRequest: JSONObject | undefined = payload[
      "pull_request"
    ] as JSONObject;
    const pullRequestNumber: number | null =
      GitHubWebhookEvents.getNumber(pullRequest);

    if (!repository || !installationId || !pullRequest || !pullRequestNumber) {
      return GitHubFixPullRequestOutcome.NotTracked;
    }

    const rows: Array<AIAgentTaskPullRequest> =
      await GitHubFixPullRequestEvents.findOpenFixPullRequests({
        repository,
        installationId,
        pullRequestNumber,
      });

    if (rows.length === 0) {
      return GitHubFixPullRequestOutcome.NoFixPullRequest;
    }

    const label: string = `${repository.organizationName}/${repository.repositoryName}#${pullRequestNumber}`;

    if (action === "synchronize") {
      for (const row of rows) {
        await AIAgentTaskPullRequestService.updateOneById({
          id: row.id!,
          data: { nextSyncAt: OneUptimeDate.getCurrentDate() },
          props: { isRoot: true },
        });
      }

      logger.debug(
        `AI agent pull request ${label} has new commits; the next sweep reads its CI.`,
      );

      return GitHubFixPullRequestOutcome.DueForRead;
    }

    const merge: GitHubPullRequestMerge =
      GitHubUtil.readPullRequestMerge(pullRequest);

    if (merge.state === PullRequestState.Open) {
      return GitHubFixPullRequestOutcome.NoFixPullRequest;
    }

    const ci: FixPullRequestCiRead | null =
      await GitHubFixPullRequestEvents.readCiOnce({
        installationId,
        repository,
        headSha: (pullRequest["head"] as JSONObject)?.["sha"],
        label,
      });

    const taskTypeByRunId: Map<string, CodeFixTaskType> = new Map();

    for (const row of rows) {
      await FixPullRequestRead.record({
        pullRequest: row,
        state: merge.state,
        mergeCommitSha: merge.mergeCommitSha,
        mergedAt: merge.mergedAt,
        ci,
        label,
        taskTypeByRunId,
      });
    }

    return GitHubFixPullRequestOutcome.Closed;
  }

  /*
   * The open rows of this pull request: in each repository row connected
   * through this installation whose project owns it. More than one project
   * may have connected the same repository; the pull request is one
   * project's, and only its row has the number.
   */
  private static async findOpenFixPullRequests(data: {
    repository: GitHubWebhookRepository;
    installationId: string;
    pullRequestNumber: number;
  }): Promise<Array<AIAgentTaskPullRequest>> {
    const repositories: Array<CodeRepository> =
      await CodeRepositoryService.findBy({
        query: {
          organizationName: data.repository.organizationName,
          repositoryName: data.repository.repositoryName,
          repositoryHostedAt: CodeRepositoryType.GitHub,
          gitHubAppInstallationId: data.installationId,
        },
        select: {
          _id: true,
          projectId: true,
          gitHubAppInstallationId: true,
        },
        limit: MAX_CONNECTIONS_OF_A_REPOSITORY,
        skip: 0,
        props: { isRoot: true },
      });

    const rows: Array<AIAgentTaskPullRequest> = [];

    for (const repository of repositories) {
      if (
        !repository.id ||
        !(await GitHubInstallationBinding.isRepositoryInstallationBound({
          projectId: repository.projectId,
          gitHubAppInstallationId: repository.gitHubAppInstallationId,
        }))
      ) {
        continue;
      }

      rows.push(
        ...(await AIAgentTaskPullRequestService.findBy({
          query: {
            codeRepositoryId: repository.id,
            pullRequestNumber: data.pullRequestNumber,
            pullRequestState: PullRequestState.Open,
          },
          select: {
            _id: true,
            projectId: true,
            aiRunId: true,
            pullRequestNumber: true,
            ciStatus: true,
          },
          limit: MAX_CONNECTIONS_OF_A_REPOSITORY,
          skip: 0,
          props: { isRoot: true },
        })),
      );
    }

    return rows;
  }

  /*
   * The CI on the pull request's last commit, read once when it closes: the
   * conclusion a merged fix is counted verified-green by. By the commit, not
   * the branch, which may be deleted with the merge. Null when it cannot be
   * read (no Checks permission, GitHub down): the CI stays as last read.
   */
  private static async readCiOnce(data: {
    installationId: string;
    repository: GitHubWebhookRepository;
    headSha: unknown;
    label: string;
  }): Promise<FixPullRequestCiRead | null> {
    if (typeof data.headSha !== "string" || !COMMIT_SHA.test(data.headSha)) {
      return null;
    }

    try {
      const token: GitHubInstallationToken =
        await GitHubUtil.getInstallationAccessToken(data.installationId, {
          permissions: {
            checks: "read",
            metadata: "read",
          },
          repositories: [data.repository.repositoryName],
        });

      const summary: GitHubCheckRunsSummary =
        await GitHubUtil.getCheckRunsConclusionWithToken({
          token: token.token,
          organizationName: data.repository.organizationName,
          repositoryName: data.repository.repositoryName,
          headRefName: data.headSha,
        });

      return summary;
    } catch (error) {
      logger.warn(
        `Could not read the CI of AI agent pull request ${data.label} as it closed; its CI stays as last read: ${error}`,
      );
      return null;
    }
  }
}
