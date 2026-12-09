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
import GitHubCheckSuiteDeliveries from "./GitHubCheckSuiteDeliveries";
import GitHubInstallationBinding from "./GitHubInstallationBinding";
import GitHubPullRequestDeliveries, {
  GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES,
} from "./GitHubPullRequestDeliveries";
import GitHubWebhookEvents, {
  GitHubWebhookRepository,
} from "./GitHubWebhookEvents";

// More connections of one repository than any account has; a bound, not a target.
const MAX_CONNECTIONS_OF_A_REPOSITORY: number = 10;

// A commit, as GitHub names it in a pull request's head.
const COMMIT_SHA: RegExp = /^[0-9a-f]{40}$/;

// More pull requests at one commit than any repository has; a bound, not a target.
const MAX_PULL_REQUESTS_AT_A_COMMIT: number = 10;

export enum GitHubFixPullRequestOutcome {
  // Not a closed or pushed-to pull request: nothing was looked up.
  NotTracked = "not-tracked",
  // No pull request of OneUptime's AI agent is open with that number there.
  NoFixPullRequest = "no-fix-pull-request",
  // Merged or closed: the rows say so, with the CI read once.
  Closed = "fix-pull-request-closed",
  /*
   * New commits, or CI that finished and could not be read: the next sweep
   * reads its CI.
   */
  DueForRead = "fix-pull-request-due-for-read",
  // A check suite on its head completed: its CI is read and recorded.
  CiRead = "fix-pull-request-ci-read",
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
 * GitHub's check suite webhook says when CI finishes (#12612): when a check
 * suite completes on the head of an open one, its CI is read once, by the
 * commit, and recorded, and the sweep reads it a day later. It read one
 * whose CI was running on every run, for up to six hours - as it still does
 * for an installation whose check suite deliveries do not reach this
 * server (GitHubCheckSuiteDeliveries).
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
        label: `${label} as it closed`,
        otherwise: "its CI stays as last read",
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
   * A check suite completed on a commit (#12612). An open pull request of
   * the AI agent's whose head is that commit has its CI read once, by the
   * commit, and recorded - and is read again a day later, as one whose CI
   * settled is. A commit's CI may be several check suites, one for each app
   * that runs checks on it: each that completes reads it again, and the
   * last finds it settled. Where pull request deliveries do not arrive, the
   * sweep goes on reading it on every run, for its state.
   */
  @CaptureSpan()
  public static async onCheckSuiteEvent(
    payload: JSONObject,
  ): Promise<GitHubFixPullRequestOutcome> {
    if (GitHubWebhookEvents.getAction(payload) !== "completed") {
      return GitHubFixPullRequestOutcome.NotTracked;
    }

    const installationId: string | null =
      GitHubWebhookEvents.getInstallationId(payload);

    // Its completed check suites reach this server.
    if (installationId) {
      await GitHubCheckSuiteDeliveries.markReceived(installationId);
    }

    const repository: GitHubWebhookRepository | null =
      GitHubWebhookEvents.getRepository(payload);
    const checkSuite: JSONObject | undefined = payload[
      "check_suite"
    ] as JSONObject;
    const headSha: unknown = checkSuite?.["head_sha"];

    if (
      !repository ||
      !installationId ||
      !checkSuite ||
      typeof headSha !== "string" ||
      !COMMIT_SHA.test(headSha)
    ) {
      return GitHubFixPullRequestOutcome.NotTracked;
    }

    const pullRequestNumbers: Array<number> =
      GitHubFixPullRequestEvents.getPullRequestNumbersAt({
        checkSuite,
        headSha,
      });

    if (pullRequestNumbers.length === 0) {
      return GitHubFixPullRequestOutcome.NotTracked;
    }

    const now: Date = OneUptimeDate.getCurrentDate();
    const taskTypeByRunId: Map<string, CodeFixTaskType> = new Map();
    // The commit's CI, read once for all its pull requests.
    let ci: FixPullRequestCiRead | null | undefined = undefined;
    let nextReadAt: Date | undefined = undefined;
    let outcome: GitHubFixPullRequestOutcome =
      GitHubFixPullRequestOutcome.NoFixPullRequest;

    for (const pullRequestNumber of pullRequestNumbers) {
      const rows: Array<AIAgentTaskPullRequest> =
        await GitHubFixPullRequestEvents.findOpenFixPullRequests({
          repository,
          installationId,
          pullRequestNumber,
        });

      if (rows.length === 0) {
        continue;
      }

      const label: string = `${repository.organizationName}/${repository.repositoryName}#${pullRequestNumber}`;

      if (ci === undefined) {
        ci = await GitHubFixPullRequestEvents.readCiOnce({
          installationId,
          repository,
          headSha,
          label: `${label} as its check suite completed`,
          otherwise: "the next sweep reads it",
        });

        // A day later, where the sweep is not reading it every run for its state.
        nextReadAt = (await GitHubPullRequestDeliveries.hasReceived(
          installationId,
        ))
          ? OneUptimeDate.addRemoveMinutes(
              now,
              GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES,
            )
          : undefined;
      }

      for (const row of rows) {
        if (!ci) {
          await AIAgentTaskPullRequestService.updateOneById({
            id: row.id!,
            data: { nextSyncAt: now },
            props: { isRoot: true },
          });
          continue;
        }

        await FixPullRequestRead.record({
          pullRequest: row,
          state: PullRequestState.Open,
          ci,
          nextReadAt,
          label,
          taskTypeByRunId,
        });
      }

      outcome = ci
        ? GitHubFixPullRequestOutcome.CiRead
        : GitHubFixPullRequestOutcome.DueForRead;
    }

    return outcome;
  }

  /*
   * The pull requests GitHub lists on a check suite whose head is its
   * commit. It lists those whose branch is in the repository itself, where
   * OneUptime's AI agent pushes; a fork's are not listed.
   */
  private static getPullRequestNumbersAt(data: {
    checkSuite: JSONObject;
    headSha: string;
  }): Array<number> {
    const listed: unknown = data.checkSuite["pull_requests"];

    if (!Array.isArray(listed)) {
      return [];
    }

    const numbers: Set<number> = new Set();

    for (const pullRequest of listed as Array<JSONObject | null>) {
      const pullRequestNumber: number | null = GitHubWebhookEvents.getNumber(
        pullRequest || undefined,
      );

      if (
        pullRequestNumber !== null &&
        (pullRequest?.["head"] as JSONObject | undefined)?.["sha"] ===
          data.headSha
      ) {
        numbers.add(pullRequestNumber);
      }
    }

    return Array.from(numbers).slice(0, MAX_PULL_REQUESTS_AT_A_COMMIT);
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
            productionCheck: true,
            productionBaseline: true,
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
   * The CI on the pull request's last commit, read once when it closes - the
   * conclusion a merged fix is counted verified-green by - or when a check
   * suite on it completes. By the commit, not the branch, which may be
   * deleted with the merge. Null when it cannot be read (no Checks
   * permission, GitHub down).
   */
  private static async readCiOnce(data: {
    installationId: string;
    repository: GitHubWebhookRepository;
    headSha: unknown;
    // "acme/api#7 as it closed", for the log.
    label: string;
    // What becomes of its CI when it cannot be read, for the log.
    otherwise: string;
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
        `Could not read the CI of AI agent pull request ${data.label}; ${data.otherwise}: ${error}`,
      );
      return null;
    }
  }
}
