import RunCron from "../../Utils/Cron";
import { EVERY_THIRTY_MINUTES } from "Common/Utils/CronTime";
import PullRequestState from "Common/Types/CodeRepository/PullRequestState";
import AIAgentTaskPullRequest from "Common/Models/DatabaseModels/AIAgentTaskPullRequest";
import AIAgentTaskPullRequestService from "Common/Server/Services/AIAgentTaskPullRequestService";
import CodeFixTaskType from "Common/Types/AI/CodeFixTaskType";
import FixPullRequestCiStatus from "Common/Types/AI/FixPullRequestCiStatus";
import FixPullRequestRead, {
  FixPullRequestCiRead,
} from "Common/Server/Utils/AI/CodeFix/FixPullRequestRead";
import GitHubUtil, {
  GitHubPullRequestMerge,
  GitHubCheckRunsSummary,
  GitHubInstallationNotFoundError,
  GitHubInstallationToken,
} from "Common/Server/Utils/CodeRepository/GitHub/GitHub";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import logger from "Common/Server/Utils/Logger";
import GitHubInstallationBinding from "Common/Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import GitHubPullRequestDeliveries, {
  GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES,
} from "Common/Server/Utils/CodeRepository/GitHub/GitHubPullRequestDeliveries";
import GitHubCheckSuiteDeliveries from "Common/Server/Utils/CodeRepository/GitHub/GitHubCheckSuiteDeliveries";
import CodeHostAccess, {
  CodeHostReader,
} from "Common/Server/Utils/CodeRepository/CodeHost/CodeHostAccess";
import {
  CodeHostCiSummary,
  CodeHostPullRequestState,
} from "Common/Server/Utils/CodeRepository/CodeHost/CodeHostTypes";

import CodeRepositoryType from "Common/Types/CodeRepository/CodeRepositoryType";
import { CodeHost } from "Common/Types/CodeRepository/CodeHost";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import JobRotation, { JobRotationRun } from "Common/Server/Utils/JobRotation";
import CiFailureAutoRepair from "Common/Server/Utils/AI/CodeFix/CiFailureAutoRepair";
import CodeRepositoryLessonStore from "Common/Server/Utils/AI/CodeFix/CodeRepositoryLessonStore";

/**
 * Syncs the state of AI-agent-created pull requests from their host - GitHub,
 * GitLab (merge requests), Forgejo or Gitea - (Open -> Merged / Closed), and
 * — B4 Tier 1 — reads each open PR's CI conclusion into ciStatus/ciStatusAt:
 * GitHub's check runs, GitLab's head pipeline, Forgejo's commit statuses. A
 * Git repository has no pull requests of OneUptime's, so none is recorded.
 *
 * This is the outcome instrumentation for the AI fix path: the merged /
 * closed-unmerged ratio of agent PRs is the precision baseline that gates
 * any future fix automation (roadmap gate G11), and the CI conclusion is the
 * verified-green half of it — merged is good, merged-and-CI-green is better.
 * We READ the customer's own CI on the fix PRs; we never re-run or gate it.
 *
 * On GitHub, the pull request webhook says when one merges or closes, and
 * when it gets new commits (GitHubFixPullRequestEvents, #12368): this reads
 * each open one there once a day, for the deliveries that never arrive, and
 * soon after new commits, until their CI settles. It read every one every
 * half hour, two calls each from the installation's own rate limit, for as
 * long as it stayed open. One whose installation's pull request deliveries
 * have not reached this server in 30 days (GitHubPullRequestDeliveries: an
 * App not subscribed to them, a server GitHub cannot reach), or on another
 * host, is read every run, as before. Where GitHub's check suite webhook
 * arrives too (GitHubCheckSuiteDeliveries, #12612), it says when CI
 * finishes, and one whose CI is running is not read on every run either.
 * When each is read next is on its row (nextSyncAt): a run reads the ones
 * due.
 *
 * A pull request at a time, two or three calls to its host each: no pull
 * request is started once the run's time limit has passed, and the next run
 * starts with the ones this one did not reach (JobRotation, #12154).
 */

export const SYNC_PULL_REQUEST_STATES_JOB_NAME: string =
  "AIAgent:SyncPullRequestStates";

/*
 * A third of the half hour between runs. It was the 5-minute default, which
 * only marked a longer run failed while it went on: the next run could start
 * beside it, calling the same hosts for the same pull requests (#12154).
 */
export const SYNC_PULL_REQUEST_STATES_TIME_LIMIT_MS: number = 10 * 60 * 1000;

/*
 * When a pull request read now is read again (#12368). On GitHub, a day
 * later (GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES): its webhook says when
 * it merges, closes or gets new commits. A pull request on another host, or
 * one on GitHub whose CI is still running, on the next run.
 */
export const NEXT_RUN_READ_INTERVAL_MINUTES: number = 25;

/*
 * How long a pull request whose CI is still running is read on every run.
 * CI that has not finished six hours after it was first seen running is
 * read once a day, as a settled one is: a check that never reports (a
 * required check no workflow runs) keeps CI pending for good.
 */
export const PENDING_CI_READ_HOURS: number = 6;

/*
 * When a GitHub pull request read now with this CI is read next: on the
 * next run while its CI is running (for six hours from when it was first
 * seen so), else a day later - or on the next run, whatever its CI, when
 * its installation's pull request deliveries do not reach this server.
 * Where its check suite deliveries do (#12612), running CI is read when a
 * check suite on it completes (GitHubFixPullRequestEvents): a day later.
 */
export function nextGitHubReadAt(data: {
  pullRequest: AIAgentTaskPullRequest;
  ci: FixPullRequestCiRead | null;
  now: Date;
  pullRequestEventsArrive: boolean;
  checkSuiteEventsArrive: boolean;
}): Date {
  if (!data.pullRequestEventsArrive) {
    return OneUptimeDate.addRemoveMinutes(
      data.now,
      NEXT_RUN_READ_INTERVAL_MINUTES,
    );
  }

  // Pending since it was last seen to change: now, when it just did.
  const pendingSince: Date | undefined =
    data.pullRequest.ciStatus === FixPullRequestCiStatus.Pending
      ? data.pullRequest.ciStatusAt
      : data.now;

  const isSettling: boolean =
    !data.checkSuiteEventsArrive &&
    data.ci?.conclusion === FixPullRequestCiStatus.Pending &&
    pendingSince !== undefined &&
    OneUptimeDate.isAfter(
      pendingSince,
      OneUptimeDate.addRemoveHours(data.now, -PENDING_CI_READ_HOURS),
    );

  return OneUptimeDate.addRemoveMinutes(
    data.now,
    isSettling
      ? NEXT_RUN_READ_INTERVAL_MINUTES
      : GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES,
  );
}

/*
 * One installation token per installation id, reused across its PRs.
 * supportsChecks is false when the GitHub App lacks the "Checks: Read-only"
 * permission — the token is then minted WITHOUT checks:read so the PR-state
 * sync never regresses on installations whose App predates Tier 1; their CI
 * status simply stays null (unpolled — which per G9 reads as unverified).
 */
interface InstallationTokenBundle {
  token: GitHubInstallationToken;
  supportsChecks: boolean;
}

async function mintInstallationTokenBundle(
  installationId: string,
): Promise<InstallationTokenBundle> {
  try {
    return {
      token: await GitHubUtil.getInstallationAccessToken(installationId, {
        permissions: {
          pull_requests: "read",
          checks: "read",
          metadata: "read",
        },
      }),
      supportsChecks: true,
    };
  } catch (error) {
    // Uninstalled app — the caller skips all of this installation's PRs.
    if (error instanceof GitHubInstallationNotFoundError) {
      throw error;
    }

    /*
     * Most likely a 422 because the App has no checks permission configured.
     * Fall back to the pre-Tier-1 permission set so PR states keep syncing.
     */
    logger.warn(
      `Could not mint a checks-capable token for GitHub App installation ${installationId} — falling back to PR-state-only sync. Grant the App "Checks: Read-only" to enable CI verification on fix PRs.`,
      { service: "workers" },
    );

    return {
      token: await GitHubUtil.getInstallationAccessToken(installationId, {
        permissions: {
          pull_requests: "read",
          metadata: "read",
        },
      }),
      supportsChecks: false,
    };
  }
}

/*
 * One pull (or merge) request of a repository on GitLab, Forgejo or Gitea:
 * its state, its merge commit once merged, and the CI on its head, read
 * through the repository's connection, written as a GitHub one's is. A
 * repository that is not reachable now (its token refused, its connection
 * gone) is passed by, and tried again on the next sweep.
 */
export async function syncPullRequestOnCodeHost(data: {
  pullRequest: AIAgentTaskPullRequest;
  readerByRepositoryId: Map<string, CodeHostReader | null>;
  taskTypeByRunId: Map<string, CodeFixTaskType>;
}): Promise<void> {
  const pullRequest: AIAgentTaskPullRequest = data.pullRequest;
  const repositoryId: string =
    pullRequest.codeRepository?._id?.toString() ||
    pullRequest.codeRepository?.id?.toString() ||
    "";

  if (!repositoryId || !pullRequest.pullRequestNumber) {
    return;
  }

  try {
    let reader: CodeHostReader | null | undefined =
      data.readerByRepositoryId.get(repositoryId);

    if (reader === undefined) {
      reader = pullRequest.codeRepository?.projectId
        ? await CodeHostAccess.getReader({
            projectId: pullRequest.codeRepository.projectId,
            repositoryId: new ObjectID(repositoryId),
          })
        : null;

      data.readerByRepositoryId.set(repositoryId, reader);
    }

    if (!reader || !reader.canTrackPullRequests) {
      return;
    }

    const read: CodeHostPullRequestState & { ci: CodeHostCiSummary | null } =
      await reader.getPullRequestState({
        number: pullRequest.pullRequestNumber,
        headRefName: pullRequest.headRefName || undefined,
      });

    await FixPullRequestRead.record({
      pullRequest: pullRequest,
      state: read.state,
      mergeCommitSha: read.mergeCommitSha,
      mergedAt: read.mergedAt,
      ci: read.ci,
      nextReadAt: OneUptimeDate.addRemoveMinutes(
        OneUptimeDate.getCurrentDate(),
        NEXT_RUN_READ_INTERVAL_MINUTES,
      ),
      label: `${pullRequest.repoOrganizationName}/${pullRequest.repoName}#${pullRequest.pullRequestNumber}`,
      taskTypeByRunId: data.taskTypeByRunId,
    });

    /*
     * Polling backstop for GitLab/Forgejo CI auto-repair (#13179): when an
     * open OneUptime-authored PR is observed with failing CI, ask
     * CiFailureAutoRepair whether a bounded repair revision should be queued.
     */
    if (
      read.state === PullRequestState.Open &&
      read.ci?.conclusion === FixPullRequestCiStatus.Red
    ) {
      await CiFailureAutoRepair.tryEnqueueFromPolling({
        pullRequest,
        taskTypeByRunId: data.taskTypeByRunId,
      });
    }

    /*
     * Capture repository-level PR learning lessons (#13190) when a tracked AI
     * pull request transitions to Merged or Closed. Best-effort: never throws.
     */
    if (
      read.state === PullRequestState.Merged ||
      read.state === PullRequestState.Closed
    ) {
      await CodeRepositoryLessonStore.captureFromPullRequestTransition({
        pullRequest,
        newState: read.state,
        mergeCommitSha: read.mergeCommitSha,
      });
    }
  } catch (error) {
    // One unreachable pull request must not stop the sweep.
    logger.error(
      `Failed to sync state for AI agent pull request ${pullRequest.id?.toString()}:`,
      { service: "workers" },
    );
    logger.error(error, { service: "workers" });
  }
}

RunCron(
  SYNC_PULL_REQUEST_STATES_JOB_NAME,
  {
    schedule: EVERY_THIRTY_MINUTES,
    runOnStartup: false,
    timeoutInMS: SYNC_PULL_REQUEST_STATES_TIME_LIMIT_MS,
  },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    /*
     * The open pull requests due for a read (#12368): one never read, or
     * with new commits, is due now. Past the limit, the longest overdue
     * come first, and those never read (no nextSyncAt, which Postgres
     * sorts last) after them. It read every open one every run, newest
     * first, so past the limit the oldest were never read.
     */
    const openPullRequests: Array<AIAgentTaskPullRequest> =
      await AIAgentTaskPullRequestService.findBy({
        query: {
          pullRequestState: PullRequestState.Open,
          nextSyncAt: QueryHelper.lessThanEqualToOrNull(
            OneUptimeDate.getCurrentDate(),
          ),
        },
        select: {
          _id: true,
          projectId: true,
          aiRunId: true,
          title: true,
          carriedIncidentIds: true,
          carriedAlertIds: true,
          securityCaseId: true,
          pullRequestNumber: true,
          pullRequestState: true,
          pullRequestUrl: true,
          codeRepositoryId: true,
          repoOrganizationName: true,
          repoName: true,
          headRefName: true,
          baseRefName: true,
          ciStatus: true,
          ciStatusAt: true,
          productionCheck: true,
          productionBaseline: true,
          codeRepository: {
            _id: true,
            projectId: true,
            organizationName: true,
            repositoryName: true,
            gitHubAppInstallationId: true,
            repositoryHostedAt: true,
          },
        },
        sort: {
          nextSyncAt: SortOrder.Ascending,
        },
        skip: 0,
        limit: LIMIT_MAX,
        props: {
          isRoot: true,
        },
      });

    if (openPullRequests.length === 0) {
      return;
    }

    logger.debug(
      `Syncing state for ${openPullRequests.length} open AI agent pull request(s)`,
      { service: "workers" },
    );

    const tokenByInstallationId: Map<string, InstallationTokenBundle> =
      new Map();
    /*
     * Installations whose token could not be had this run - uninstalled
     * (404), suspended (403), or GitHub down: their other pull requests are
     * passed by, so one installation costs one token request a run, not one
     * per pull request. They stay due, and are read on a later run.
     */
    const deadInstallationIds: Set<string> = new Set();
    // Whether a project owns an installation, asked once a run for each pair.
    const isBoundByProjectInstallation: Map<string, boolean> = new Map();
    /*
     * Whether an installation's pull request deliveries reach this server,
     * asked once a run for each.
     */
    const pullRequestEventsArriveByInstallationId: Map<string, boolean> =
      new Map();
    // And its check suite deliveries (#12612), asked once a run for each.
    const checkSuiteEventsArriveByInstallationId: Map<string, boolean> =
      new Map();
    const taskTypeByRunId: Map<string, CodeFixTaskType> = new Map();

    // A reader per repository on another host, for the sweep.
    const readerByRepositoryId: Map<string, CodeHostReader | null> = new Map();

    const rotation: JobRotationRun<AIAgentTaskPullRequest> =
      await JobRotation.start({
        jobName: SYNC_PULL_REQUEST_STATES_JOB_NAME,
        items: openPullRequests,
        getKey: (pullRequest: AIAgentTaskPullRequest): string | undefined => {
          return pullRequest.id?.toString();
        },
        deadline: deadline,
      });

    for (const pullRequest of rotation.items) {
      if (!(await rotation.begin(pullRequest))) {
        break;
      }

      /*
       * A repository on another host (GitLab, Forgejo, Gitea) is read
       * through its connection (CodeHostAccess), with the same updates.
       */
      if (
        pullRequest.codeRepository &&
        CodeHost.readType(pullRequest.codeRepository.repositoryHostedAt) !==
          CodeRepositoryType.GitHub
      ) {
        await syncPullRequestOnCodeHost({
          pullRequest,
          readerByRepositoryId,
          taskTypeByRunId,
        });
        continue;
      }

      const installationId: string | undefined =
        pullRequest.codeRepository?.gitHubAppInstallationId;
      const organizationName: string | undefined =
        pullRequest.repoOrganizationName ||
        pullRequest.codeRepository?.organizationName;
      const repositoryName: string | undefined =
        pullRequest.repoName || pullRequest.codeRepository?.repositoryName;

      if (
        !installationId ||
        !organizationName ||
        !repositoryName ||
        !pullRequest.pullRequestNumber
      ) {
        continue;
      }

      if (deadInstallationIds.has(installationId)) {
        continue;
      }

      /*
       * This sweep runs as root across every tenant on a 30 minute timer, so a
       * repository row carrying an installation its project does not own would
       * keep minting tokens against another tenant's repositories forever —
       * long after the request that planted it (GHSA-xx95-gmcf-7q86). Skip
       * those rows rather than trusting the column.
       */
      const bindingKey: string = `${pullRequest.codeRepository?.projectId?.toString()}:${installationId}`;
      let isBound: boolean | undefined =
        isBoundByProjectInstallation.get(bindingKey);

      if (isBound === undefined) {
        isBound = await GitHubInstallationBinding.isRepositoryInstallationBound(
          {
            projectId: pullRequest.codeRepository?.projectId,
            gitHubAppInstallationId: installationId,
          },
        );
        isBoundByProjectInstallation.set(bindingKey, isBound);
      }

      if (!isBound) {
        logger.error(
          `Skipping pull request sync for code repository ${pullRequest.codeRepository?._id?.toString()}: GitHub App installation ${installationId} is not bound to its project.`,
        );
        continue;
      }

      let tokenBundle: InstallationTokenBundle | undefined =
        tokenByInstallationId.get(installationId);

      if (!tokenBundle) {
        try {
          tokenBundle = await mintInstallationTokenBundle(installationId);
          tokenByInstallationId.set(installationId, tokenBundle);
        } catch (error) {
          deadInstallationIds.add(installationId);

          if (error instanceof GitHubInstallationNotFoundError) {
            logger.warn(
              `GitHub App installation ${installationId} not found while syncing AI agent PRs — skipping its pull requests`,
              { service: "workers" },
            );
          } else {
            logger.warn(
              `Could not get a token for GitHub App installation ${installationId} (suspended, or GitHub is down) — skipping its pull requests this run`,
              { service: "workers" },
            );
            logger.warn(error, { service: "workers" });
          }

          continue;
        }
      }

      try {
        const merge: GitHubPullRequestMerge =
          await GitHubUtil.getPullRequestMergeWithToken({
            token: tokenBundle.token.token,
            organizationName,
            repositoryName,
            pullRequestNumber: pullRequest.pullRequestNumber,
          });

        /*
         * Tier 1 CI verification: read the check-run conclusion for the
         * PR's head branch. Done even when the PR just left Open — the
         * conclusion recorded on that final sweep is what the
         * verified-green rate counts for merged PRs. CI polling failures
         * must never block the PR-state update, hence the nested try.
         */
        let ci: GitHubCheckRunsSummary | null = null;

        if (tokenBundle.supportsChecks && pullRequest.headRefName) {
          try {
            ci = await GitHubUtil.getCheckRunsConclusionWithToken({
              token: tokenBundle.token.token,
              organizationName,
              repositoryName,
              headRefName: pullRequest.headRefName,
            });
          } catch (ciError) {
            logger.warn(
              `Failed to read check runs for AI agent PR ${organizationName}/${repositoryName}#${pullRequest.pullRequestNumber} — leaving ciStatus unchanged`,
              { service: "workers" },
            );
            logger.warn(ciError, { service: "workers" });
          }
        }

        let pullRequestEventsArrive: boolean | undefined =
          pullRequestEventsArriveByInstallationId.get(installationId);

        if (pullRequestEventsArrive === undefined) {
          pullRequestEventsArrive =
            await GitHubPullRequestDeliveries.hasReceived(installationId);
          pullRequestEventsArriveByInstallationId.set(
            installationId,
            pullRequestEventsArrive,
          );
        }

        let checkSuiteEventsArrive: boolean | undefined =
          checkSuiteEventsArriveByInstallationId.get(installationId);

        if (checkSuiteEventsArrive === undefined) {
          checkSuiteEventsArrive =
            await GitHubCheckSuiteDeliveries.hasReceived(installationId);
          checkSuiteEventsArriveByInstallationId.set(
            installationId,
            checkSuiteEventsArrive,
          );
        }

        const now: Date = OneUptimeDate.getCurrentDate();

        await FixPullRequestRead.record({
          pullRequest: pullRequest,
          state: merge.state,
          mergeCommitSha: merge.mergeCommitSha,
          mergedAt: merge.mergedAt,
          ci: ci,
          nextReadAt: nextGitHubReadAt({
            pullRequest,
            ci,
            now,
            pullRequestEventsArrive,
            checkSuiteEventsArrive,
          }),
          label: `${organizationName}/${repositoryName}#${pullRequest.pullRequestNumber}`,
          taskTypeByRunId: taskTypeByRunId,
        });

        /*
         * Polling backstop for missed GitHub check_run / workflow_run webhooks
         * (#13179): when an open OneUptime-authored PR is observed with red CI,
         * ask CiFailureAutoRepair whether a bounded repair revision is due.
         */
        if (
          merge.state === PullRequestState.Open &&
          ci?.conclusion === FixPullRequestCiStatus.Red
        ) {
          await CiFailureAutoRepair.tryEnqueueFromPolling({
            pullRequest,
            installationId,
            organizationName,
            repositoryName,
            taskTypeByRunId,
          });
        }

        /*
         * Capture repository-level PR learning lessons (#13190) when a tracked
         * AI pull request transitions to Merged or Closed. Best-effort: never
         * throws.
         */
        if (
          merge.state === PullRequestState.Merged ||
          merge.state === PullRequestState.Closed
        ) {
          await CodeRepositoryLessonStore.captureFromPullRequestTransition({
            pullRequest,
            newState: merge.state,
            mergeCommitSha: merge.mergeCommitSha,
            gitHub: {
              installationId,
              organizationName,
              repositoryName,
            },
          });
        }
      } catch (error) {
        if (error instanceof GitHubInstallationNotFoundError) {
          deadInstallationIds.add(installationId);
          logger.warn(
            `GitHub App installation ${installationId} not found while syncing AI agent PRs — skipping its pull requests`,
            { service: "workers" },
          );
          continue;
        }

        // One unreachable PR must not stop the sweep.
        logger.error(
          `Failed to sync state for AI agent pull request ${pullRequest.id?.toString()}:`,
          { service: "workers" },
        );
        logger.error(error, { service: "workers" });
      }
    }

    rotation.finish();
  },
);
