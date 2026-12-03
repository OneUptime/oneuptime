import RunCron from "../../Utils/Cron";
import { EVERY_THIRTY_MINUTES } from "Common/Utils/CronTime";
import PullRequestState from "Common/Types/CodeRepository/PullRequestState";
import AIAgentTaskPullRequest from "Common/Models/DatabaseModels/AIAgentTaskPullRequest";
import AIAgentTaskPullRequestService from "Common/Server/Services/AIAgentTaskPullRequestService";
import AIRun from "Common/Models/DatabaseModels/AIRun";
import AIRunService from "Common/Server/Services/AIRunService";
import AIRunEventService from "Common/Server/Services/AIRunEventService";
import AIRunEventType from "Common/Types/AI/AIRunEventType";
import CodeFixTaskType, {
  CodeFixTaskTypeHelper,
} from "Common/Types/AI/CodeFixTaskType";
import FixProductionCheck from "Common/Types/AI/FixProductionCheck";
import FixProductionCheckPicker from "Common/Server/Utils/AI/CodeFix/FixProductionCheckPicker";
import FixPullRequestCiStatus, {
  FixPullRequestCiStatusHelper,
} from "Common/Types/AI/FixPullRequestCiStatus";
import {
  FixMergedFields,
  fieldsWhenMerged,
} from "Common/Server/Utils/AI/CodeFix/FixProductionVerdict";
import GitHubUtil, {
  GitHubPullRequestMerge,
  GitHubCheckRunsSummary,
  GitHubInstallationNotFoundError,
  GitHubInstallationToken,
} from "Common/Server/Utils/CodeRepository/GitHub/GitHub";
import TelemetryExceptionService from "Common/Server/Services/TelemetryExceptionService";
import LogSeverity from "Common/Types/Log/LogSeverity";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import logger from "Common/Server/Utils/Logger";
import GitHubInstallationBinding from "Common/Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import CodeHostAccess, {
  CodeHostReader,
} from "Common/Server/Utils/CodeRepository/CodeHost/CodeHostAccess";
import {
  CodeHostCiSummary,
  CodeHostPullRequestState,
} from "Common/Server/Utils/CodeRepository/CodeHost/CodeHostTypes";

import CodeRepositoryType from "Common/Types/CodeRepository/CodeRepositoryType";
import { CodeHost } from "Common/Types/CodeRepository/CodeHost";
import PostmortemActionItemCodeTasks from "Common/Server/Utils/Incident/PostmortemActionItemCodeTasks";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import JobRotation, { JobRotationRun } from "Common/Server/Utils/JobRotation";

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
 * The SHOULD-FAIL rule needs the run's recipe: a RED conclusion on a
 * WriteRegressionTest PR is the desired signal (ExpectedFailureObserved).
 * Looked up lazily (only when a conclusion is Red) and cached per run id
 * for the sweep. Null column normalizes to FixException (legacy rows).
 */
/*
 * Close the feedback loop between PR outcomes and the exception lifecycle
 * (FixException recipe only — declining or merging a regression-test PR
 * says nothing about whether the FIX was wanted):
 *
 * - MERGED: the fix landed — auto-resolve the exception group. The ingest
 *   upsert un-resolves on any new occurrence, so a fix that did not
 *   actually work surfaces again by itself (free regression detection).
 * - CLOSED unmerged: the strongest "this AI fix was not wanted" signal a
 *   human can send — stamp aiFixDeclinedAt so the automatic lane stops
 *   re-attempting this group. A user clicking "Fix with AI" clears the
 *   stamp and retries.
 *
 * Best-effort: a failure here must never block the PR-state sweep.
 */
async function applyExceptionFeedbackForStateChange(data: {
  newState: PullRequestState;
  aiRunId: ObjectID;
}): Promise<void> {
  try {
    const run: AIRun | null = await AIRunService.findOneById({
      id: data.aiRunId,
      select: {
        _id: true,
        codeFixTaskType: true,
        triggeredByTelemetryExceptionId: true,
      },
      props: { isRoot: true },
    });

    if (!run || !run.triggeredByTelemetryExceptionId) {
      return;
    }

    const taskType: CodeFixTaskType = CodeFixTaskTypeHelper.fromDatabaseValue(
      run.codeFixTaskType,
    );

    if (taskType !== CodeFixTaskType.FixException) {
      return;
    }

    if (data.newState === PullRequestState.Merged) {
      await TelemetryExceptionService.updateOneById({
        id: run.triggeredByTelemetryExceptionId,
        data: {
          isResolved: true,
          markedAsResolvedAt: OneUptimeDate.getCurrentDate(),
        },
        props: { isRoot: true },
      });

      logger.info(
        `AI fix PR merged — auto-resolved exception ${run.triggeredByTelemetryExceptionId.toString()}`,
        { service: "workers" },
      );
      return;
    }

    if (data.newState === PullRequestState.Closed) {
      await TelemetryExceptionService.updateOneById({
        id: run.triggeredByTelemetryExceptionId,
        data: {
          aiFixDeclinedAt: OneUptimeDate.getCurrentDate(),
        },
        props: { isRoot: true },
      });

      logger.info(
        `AI fix PR closed without merging — paused automatic fix attempts for exception ${run.triggeredByTelemetryExceptionId.toString()}`,
        { service: "workers" },
      );
    }
  } catch (error) {
    logger.error(
      `Failed to apply exception feedback for AI run ${data.aiRunId.toString()}:`,
      { service: "workers" },
    );
    logger.error(error, { service: "workers" });
  }
}

/*
 * The check a merged fix is watched with in production: its recipe's, or a
 * Data Security issue's when its task names one (FixProductionCheckPicker,
 * #10368) - a request in Code asked from an issue is that issue's fix.
 */
async function getProductionCheckForRun(
  aiRunId: ObjectID,
  cache: Map<string, CodeFixTaskType>,
): Promise<FixProductionCheck | null> {
  return await FixProductionCheckPicker.forRun({
    aiRunId,
    taskType: await getTaskTypeForRun(aiRunId, cache),
  });
}

async function getTaskTypeForRun(
  aiRunId: ObjectID,
  cache: Map<string, CodeFixTaskType>,
): Promise<CodeFixTaskType> {
  const cached: CodeFixTaskType | undefined = cache.get(aiRunId.toString());

  if (cached) {
    return cached;
  }

  const run: AIRun | null = await AIRunService.findOneById({
    id: aiRunId,
    select: {
      _id: true,
      codeFixTaskType: true,
    },
    props: {
      isRoot: true,
    },
  });

  const taskType: CodeFixTaskType = CodeFixTaskTypeHelper.fromDatabaseValue(
    run?.codeFixTaskType,
  );

  cache.set(aiRunId.toString(), taskType);
  return taskType;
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

    const updateData: {
      pullRequestState?: PullRequestState;
      ciStatus?: FixPullRequestCiStatus;
      ciStatusAt?: Date;
    } & Partial<FixMergedFields> = {};

    if (read.state !== PullRequestState.Open) {
      updateData.pullRequestState = read.state;
    }

    if (read.state === PullRequestState.Merged) {
      Object.assign(
        updateData,
        fieldsWhenMerged({
          mergeCommitSha: read.mergeCommitSha,
          mergedAt: read.mergedAt,
          productionCheck: pullRequest.aiRunId
            ? await getProductionCheckForRun(
                pullRequest.aiRunId,
                data.taskTypeByRunId,
              )
            : null,
          now: OneUptimeDate.getCurrentDate(),
        }),
      );
    }

    let ciChangeMessage: string | null = null;

    if (read.ci) {
      let ciStatus: FixPullRequestCiStatus = read.ci.conclusion;

      if (ciStatus === FixPullRequestCiStatus.Red && pullRequest.aiRunId) {
        ciStatus = FixPullRequestCiStatusHelper.applyTaskType({
          conclusion: ciStatus,
          taskType: await getTaskTypeForRun(
            pullRequest.aiRunId,
            data.taskTypeByRunId,
          ),
        });
      }

      if (ciStatus !== pullRequest.ciStatus) {
        updateData.ciStatus = ciStatus;
        updateData.ciStatusAt = OneUptimeDate.getCurrentDate();
        ciChangeMessage = FixPullRequestCiStatusHelper.describeForProgressLog({
          ciStatus: ciStatus,
          counts: read.ci,
        });
      }
    }

    if (Object.keys(updateData).length === 0) {
      return;
    }

    await AIAgentTaskPullRequestService.updateOneById({
      id: pullRequest.id!,
      data: updateData,
      props: {
        isRoot: true,
      },
    });

    if (updateData.pullRequestState && pullRequest.aiRunId) {
      logger.info(
        `AI agent pull request ${pullRequest.repoOrganizationName}/${pullRequest.repoName}#${pullRequest.pullRequestNumber} is now ${read.state}`,
        { service: "workers" },
      );

      await applyExceptionFeedbackForStateChange({
        newState: updateData.pullRequestState,
        aiRunId: pullRequest.aiRunId,
      });

      // A postmortem's action item whose pull request merged is done.
      if (updateData.pullRequestState === PullRequestState.Merged) {
        await PostmortemActionItemCodeTasks.onPullRequestMerged({
          aiRunId: pullRequest.aiRunId,
          pullRequestNumber: pullRequest.pullRequestNumber,
        });
      }
    }

    if (ciChangeMessage && pullRequest.aiRunId && pullRequest.projectId) {
      await AIRunEventService.appendEventToRun({
        projectId: pullRequest.projectId,
        aiRunId: pullRequest.aiRunId,
        eventType: AIRunEventType.ProgressLog,
        resultSummary: {
          message: ciChangeMessage,
          severity: LogSeverity.Information,
        },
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
    const openPullRequests: Array<AIAgentTaskPullRequest> =
      await AIAgentTaskPullRequestService.findBy({
        query: {
          pullRequestState: PullRequestState.Open,
        },
        select: {
          _id: true,
          projectId: true,
          aiRunId: true,
          pullRequestNumber: true,
          repoOrganizationName: true,
          repoName: true,
          headRefName: true,
          ciStatus: true,
          codeRepository: {
            _id: true,
            projectId: true,
            organizationName: true,
            repositoryName: true,
            gitHubAppInstallationId: true,
            repositoryHostedAt: true,
          },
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
    // Installations that 404ed (app uninstalled) — skip their PRs this run.
    const deadInstallationIds: Set<string> = new Set();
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
      if (
        !(await GitHubInstallationBinding.isRepositoryInstallationBound({
          projectId: pullRequest.codeRepository?.projectId,
          gitHubAppInstallationId: installationId,
        }))
      ) {
        logger.error(
          `Skipping pull request sync for code repository ${pullRequest.codeRepository?._id?.toString()}: GitHub App installation ${installationId} is not bound to its project.`,
        );
        continue;
      }

      try {
        let tokenBundle: InstallationTokenBundle | undefined =
          tokenByInstallationId.get(installationId);

        if (!tokenBundle) {
          tokenBundle = await mintInstallationTokenBundle(installationId);
          tokenByInstallationId.set(installationId, tokenBundle);
        }

        const merge: GitHubPullRequestMerge =
          await GitHubUtil.getPullRequestMergeWithToken({
            token: tokenBundle.token.token,
            organizationName,
            repositoryName,
            pullRequestNumber: pullRequest.pullRequestNumber,
          });
        const currentState: PullRequestState = merge.state;

        // Everything that changed this sweep lands in one update.
        const updateData: {
          pullRequestState?: PullRequestState;
          ciStatus?: FixPullRequestCiStatus;
          ciStatusAt?: Date;
        } & Partial<FixMergedFields> = {};

        if (currentState !== PullRequestState.Open) {
          updateData.pullRequestState = currentState;
        }

        /*
         * Merged is not fixed: a fix whose effect production shows - an
         * exception's, a slow operation's, an incident's root cause, a
         * telemetry improvement - is watched in production from here on
         * (FixProductionVerifier), with the check its recipe calls for,
         * which needs the commit GitHub merged it as.
         */
        if (currentState === PullRequestState.Merged) {
          Object.assign(
            updateData,
            fieldsWhenMerged({
              mergeCommitSha: merge.mergeCommitSha,
              mergedAt: merge.mergedAt,
              productionCheck: pullRequest.aiRunId
                ? await getProductionCheckForRun(
                    pullRequest.aiRunId,
                    taskTypeByRunId,
                  )
                : null,
              now: OneUptimeDate.getCurrentDate(),
            }),
          );
        }

        /*
         * Tier 1 CI verification: read the check-run conclusion for the
         * PR's head branch. Done even when the PR just left Open — the
         * conclusion recorded on that final sweep is what the
         * verified-green rate counts for merged PRs. CI polling failures
         * must never block the PR-state update, hence the nested try.
         */
        let ciChangeMessage: string | null = null;

        if (tokenBundle.supportsChecks && pullRequest.headRefName) {
          try {
            const summary: GitHubCheckRunsSummary =
              await GitHubUtil.getCheckRunsConclusionWithToken({
                token: tokenBundle.token.token,
                organizationName,
                repositoryName,
                headRefName: pullRequest.headRefName,
              });

            let ciStatus: FixPullRequestCiStatus = summary.conclusion;

            /*
             * SHOULD-FAIL rule: on a WriteRegressionTest run a RED
             * conclusion is the desired signal. Recipe looked up only
             * when it matters (Red) — legacy PRs without a run keep Red.
             */
            if (
              ciStatus === FixPullRequestCiStatus.Red &&
              pullRequest.aiRunId
            ) {
              const taskType: CodeFixTaskType = await getTaskTypeForRun(
                pullRequest.aiRunId,
                taskTypeByRunId,
              );

              ciStatus = FixPullRequestCiStatusHelper.applyTaskType({
                conclusion: ciStatus,
                taskType: taskType,
              });
            }

            if (ciStatus !== pullRequest.ciStatus) {
              updateData.ciStatus = ciStatus;
              updateData.ciStatusAt = OneUptimeDate.getCurrentDate();
              ciChangeMessage =
                FixPullRequestCiStatusHelper.describeForProgressLog({
                  ciStatus: ciStatus,
                  counts: summary,
                });
            }
          } catch (ciError) {
            logger.warn(
              `Failed to read check runs for AI agent PR ${organizationName}/${repositoryName}#${pullRequest.pullRequestNumber} — leaving ciStatus unchanged`,
              { service: "workers" },
            );
            logger.warn(ciError, { service: "workers" });
          }
        }

        if (Object.keys(updateData).length === 0) {
          continue;
        }

        await AIAgentTaskPullRequestService.updateOneById({
          id: pullRequest.id!,
          data: updateData,
          props: {
            isRoot: true,
          },
        });

        if (updateData.pullRequestState) {
          logger.info(
            `AI agent PR ${organizationName}/${repositoryName}#${pullRequest.pullRequestNumber} is now ${currentState}`,
            { service: "workers" },
          );

          if (pullRequest.aiRunId) {
            await applyExceptionFeedbackForStateChange({
              newState: updateData.pullRequestState,
              aiRunId: pullRequest.aiRunId,
            });

            // A postmortem's action item whose pull request merged is done.
            if (updateData.pullRequestState === PullRequestState.Merged) {
              await PostmortemActionItemCodeTasks.onPullRequestMerged({
                aiRunId: pullRequest.aiRunId,
                pullRequestNumber: pullRequest.pullRequestNumber,
              });
            }
          }
        }

        /*
         * Annotate the run's glass-box trail with the CI conclusion —
         * best-effort (appendEventToRun swallows its own failures), and
         * only for AIRun-era PRs that carry a run link.
         */
        if (ciChangeMessage && pullRequest.aiRunId && pullRequest.projectId) {
          await AIRunEventService.appendEventToRun({
            projectId: pullRequest.projectId,
            aiRunId: pullRequest.aiRunId,
            eventType: AIRunEventType.ProgressLog,
            resultSummary: {
              message: ciChangeMessage,
              severity: LogSeverity.Information,
            },
          });

          logger.info(
            `AI agent PR ${organizationName}/${repositoryName}#${pullRequest.pullRequestNumber}: ${ciChangeMessage}`,
            { service: "workers" },
          );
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
