import {
  InvestigationNotStartedCode,
  InvestigationGateDetails,
} from "../../../../Types/AI/InvestigationNotStartedReason";
import InvestigationEligibility from "./InvestigationEligibility";
import ObjectID from "../../../../Types/ObjectID";
import OneUptimeDate from "../../../../Types/Date";
import AIRunType from "../../../../Types/AI/AIRunType";
import AIWorkloadLimits from "../../../../Types/AI/AIWorkloadLimits";
import { Blue500 } from "../../../../Types/BrandColors";
import { LIMIT_PER_PROJECT } from "../../../../Types/Database/LimitMax";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Alert from "../../../../Models/DatabaseModels/Alert";
import AlertSeverity from "../../../../Models/DatabaseModels/AlertSeverity";
import Project from "../../../../Models/DatabaseModels/Project";
import { AlertFeedEventType } from "../../../../Models/DatabaseModels/AlertFeed";
import AlertService from "../../../Services/AlertService";
import AlertSeverityService from "../../../Services/AlertSeverityService";
import ProjectService from "../../../Services/ProjectService";
import AIRunService from "../../../Services/AIRunService";
import AlertFeedService from "../../../Services/AlertFeedService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import AlertAIContextBuilder, {
  AlertContextData,
} from "../AlertAIContextBuilder";
import {
  AI_ALERT_INVESTIGATION_FEATURE,
  AutonomousBudgetStatus,
} from "../../../Services/AIService";
import AIInvestigationEngine from "./AIInvestigationEngine";
import AIMemory from "./AIMemory";
import ReadAudienceReader from "../../ReadAudience/ReadAudienceReader";
import ReadAudience from "../../../../Types/BaseDatabase/ReadAudience";
import InvestigationAccessForAudience from "./InvestigationAccessForAudience";
import AIInvestigationQueue from "./InvestigationQueue";
import AIConfidenceSignal, { ConfidenceSignal } from "./ConfidenceSignal";
import FixFromIncidentTaskTrigger from "./FixFromIncidentTaskTrigger";
import InstrumentationTaskTrigger from "./InstrumentationTaskTrigger";
import RemediationHandoff from "./RemediationHandoff";
import InvestigationCoverage, {
  AlertSignal,
  CoverageOutcome,
} from "./InvestigationCoverage";
import CoveredSeriesBriefing from "./CoveredSeriesBriefing";
import { CoveredSeriesOpening } from "./InvestigationCoveredSeries";
import { MarkdownText } from "../../../../Utils/Markdown/FeedMarkdown";
import {
  ObservabilityAssistantExtraTool,
  ObservabilityAssistantResult,
} from "../Chat/ObservabilityAssistant";
import { KubernetesClusterAiAccessStatus } from "../../../../Types/Kubernetes/KubernetesClusterAiAccess";
import KubernetesClusterAiAccessService from "../../../Services/KubernetesClusterAiAccessService";
import ClusterAccessContext from "../ClusterAccess/ClusterAccessContext";
import KubectlInvestigationToolkit from "../ClusterAccess/KubectlInvestigationToolkit";
import ToolOutputPager from "../Chat/ToolOutputPager";
import AIAgentRunLimitsHelper, {
  AIAgentRunLimits,
} from "../../../../Types/AI/AIAgentRunLimits";
import { ResourceAiAccessStatus } from "../../../../Types/ResourceAiAgent/ResourceAiAccess";
import ResourceAiAccessService from "../../../Services/ResourceAiAccessService";
import ResourceAccessContext from "../ResourceAccess/ResourceAccessContext";
import NetworkTransceiverContext from "./NetworkTransceiverContext";
import DataAlertContext from "../../DataObservability/DataAlertContext";
import LinkedInfrastructureContext, {
  LinkedInfrastructure,
} from "./LinkedInfrastructureContext";
import InvestigationImpactContext from "./InvestigationImpactContext";
import RecentChangesContext, { RecentChanges } from "./RecentChangesContext";
import { extractAttributionTargetsFromStackTrace } from "../../CodeRepository/SuspectCommitAttribution";
import InvestigationRuleWait from "./InvestigationRuleWait";
import { getInvestigationWaitUntil } from "../../../../Types/AI/InvestigationRuleWait";
import InfrastructureInvestigationToolkit from "../ResourceAccess/InfrastructureInvestigationToolkit";
import McpInvestigationTools from "../Mcp/McpInvestigationTools";
import InvestigationCodeRepositories from "./InvestigationCodeRepositories";
import { CodeRepositoryAllowance } from "../../../../Types/CodeRepository/CodeRepositoryAllowance";
import McpRunToolkit from "../Mcp/McpRunToolkit";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import InvestigationRules, {
  InvestigationRuleScope,
} from "./InvestigationRules";
import PromptText from "../../../../Utils/AI/PromptText";
import {
  AIPromptOmissions,
  AIRunEventResultSummary,
} from "../../../../Types/AI/AIChatTypes";
import { AiContextRule } from "../../../../Types/AI/AiContext";
import AiContextReader from "../AiContext/AiContextReader";

/*
 * AI SRE — alert investigation.
 *
 * Alerts are the earlier, "left of boom" signal. When a new alert is declared,
 * AI investigates it (read-only) and posts a cited root-cause analysis to
 * the alert timeline + Slack/Teams. Symmetric to incident investigation and
 * built on the same shared AIInvestigationEngine.
 *
 * Gated by the same per-project opt-in as incidents, PLUS two cost gates a
 * project may set for alerts (alert volume can be far higher than
 * incidents). Both are off until a project sets them, so by default every
 * alert is investigated:
 *   - severity floor: only alerts at or above the project's configured minimum
 *     severity are investigated; unset means every severity.
 *   - per-monitor cooldown: a monitor that already triggered an investigation
 *     within the window is not re-investigated — the first RCA stands; unset
 *     means no cooldown.
 */

export interface AlertGateDecision {
  investigate: boolean;
  notStartedCode?: InvestigationNotStartedCode | undefined;
  notStartedDetails?: InvestigationGateDetails | undefined;
  // Human-readable reason recorded in the debug log when skipping.
  reason: string;
  // Passed through to the AIRun as the dedupe key for future windows.
  monitorId?: ObjectID | undefined;
  /*
   * To investigate, and every investigation rule it matches waits: the
   * shortest wait, in minutes, from when the alert was created.
   */
  waitMinutes?: number | undefined;
  // When the alert was created: a wait counts from it.
  createdAt?: Date | undefined;
  /*
   * To investigate, and an investigation rule it matches picks an LLM
   * provider: the pick the run is recorded with (Types/AI/LlmProviderChoice).
   */
  llmProviderId?: ObjectID | undefined;
  /*
   * To investigate, an alert of a monitor that is not private: its signal,
   * by which it may join an investigation in flight of the same signal
   * (#12350), of another series of its criteria or of its episode (#12573),
   * instead of starting one (InvestigationCoverage).
   */
  signal?: AlertSignal | undefined;
}

export default class AIAlertInvestigationRunner {
  /*
   * Entry point called (fire-and-forget) from AlertService.onCreateSuccess.
   * Cheap: gates + a Queued AIRun row; execution happens via the queue.
   * Never throws — all failures are logged.
   *
   * Returns whether an investigation run was actually enqueued - or the
   * alert joined an investigation of its signal in flight
   * (InvestigationCoverage), which then releases it: the create hook
   * DEFERS auto-remediation when one was (the RCA-first ordering —
   * remediation is released by RemediationHandoff when the run settles) and
   * applies the rules immediately when none was, so remediation never
   * silently depends on the AI lane.
   *
   * Why an investigation does not start is recorded on the alert's AI card
   * in one order: what stops OneUptime AI for the whole project first (AI
   * off, no provider, no credits...), then what is true of this alert -
   * created already resolved, then the cost gates.
   *
   * An alert whose investigation rules all wait is not queued: it waits
   * (InvestigationRuleWait), and this returns false, so auto remediation
   * does not wait for an investigation that may never happen. When the wait
   * ends, the rule-wait job sends a still-open alert down this path again
   * (afterWaitMinutes), and everything is decided as of then.
   */
  @CaptureSpan()
  public static async investigateNewAlert(data: {
    alertId: ObjectID;
    projectId: ObjectID;
    /*
     * Created already resolved (Common/Utils/StartingStage): over before it
     * was recorded, so there is nothing to investigate.
     */
    createdResolved?: boolean | undefined;
    /*
     * Set when an investigation rule's wait ended (InvestigationRuleWait):
     * the wait, in minutes. Whatever stops the investigation now is recorded
     * as decided after the wait, and the run it queues says it waited.
     */
    afterWaitMinutes?: number | undefined;
  }): Promise<boolean> {
    const { alertId, projectId } = data;
    const subject: { alertId: ObjectID; projectId: ObjectID } = {
      alertId,
      projectId,
    };
    const afterWaitMinutes: number | undefined =
      data.afterWaitMinutes && data.afterWaitMinutes > 0
        ? data.afterWaitMinutes
        : undefined;

    // Why not, on the alert's AI card - decided after its wait, if it waited.
    const recordSkipped: (
      code: InvestigationNotStartedCode,
      ...rest: [
        budget?: AutonomousBudgetStatus | undefined,
        details?: InvestigationGateDetails | undefined,
      ]
    ) => Promise<void> = async (
      code: InvestigationNotStartedCode,
      ...rest: [
        budget?: AutonomousBudgetStatus | undefined,
        details?: InvestigationGateDetails | undefined,
      ]
    ): Promise<void> => {
      if (afterWaitMinutes) {
        await InvestigationEligibility.recordSkipped(subject, code, rest[0], {
          ...(rest[1] || {}),
          waitMinutes: afterWaitMinutes,
        });
        return;
      }

      // Recorded exactly as each step always recorded it.
      await InvestigationEligibility.recordSkipped(subject, code, ...rest);
    };

    try {
      /*
       * What stops OneUptime AI for the whole project - but a provider or AI
       * credits it lacks for the project's own provider stop it only when
       * the provider the alert's investigation rules pick cannot run it
       * either.
       */
      const disabled: InvestigationNotStartedCode | null =
        await AIInvestigationEngine.getDisabledReasonForSubject({
          projectId,
          subjectType: "Alert",
          getRuleLlmProviderId: async (): Promise<ObjectID | undefined> => {
            return await InvestigationRules.getSubjectLlmProviderId({
              projectId,
              alertId,
            });
          },
        });
      if (disabled) {
        await recordSkipped(disabled);
        return false;
      }

      if (data.createdResolved) {
        await recordSkipped("created_resolved");
        return false;
      }

      const gate: AlertGateDecision = await this.shouldInvestigateAlert({
        alertId,
        projectId,
      });

      if (!gate.investigate) {
        await recordSkipped(
          gate.notStartedCode || "eligibility_check_failed",
          undefined,
          gate.notStartedDetails,
        );
        logger.debug(
          `AI: skipping investigation for alert ${alertId.toString()} — ${gate.reason}.`,
        );
        return false;
      }

      /*
       * Every investigation rule it matches waits: it waits until the
       * shortest wait has passed since it was created, unless that time has
       * come already (the wait ended, or it was caught up late). When the
       * wait cannot be written, it is investigated right away rather than
       * never - as a run its auto remediation waits for, like any alert
       * that does not wait.
       */
      let isWaitOver: boolean = false;

      if (gate.waitMinutes && gate.waitMinutes > 0) {
        const waitUntil: Date = getInvestigationWaitUntil(
          gate.createdAt || OneUptimeDate.getCurrentDate(),
          gate.waitMinutes,
        );

        if (waitUntil.getTime() <= OneUptimeDate.getCurrentDate().getTime()) {
          isWaitOver = true;
        } else if (
          await InvestigationRuleWait.startWaiting({
            lane: "Alert",
            projectId,
            subjectId: alertId,
            waitUntil,
          })
        ) {
          logger.debug(
            `AI: alert ${alertId.toString()} waits ${gate.waitMinutes} minutes, until ${waitUntil.toISOString()}, before it is investigated.`,
          );
          return false;
        }
      }

      /*
       * A run after a wait (or whose rule's wait had passed already, caught
       * up late): the alert's auto remediation did not wait for it -
       * nothing was queued when the alert was created - so it says so
       * (ruleWaitMinutes), and it is the alert's one investigation: the
       * job, Investigate now and Ask AI may all try to start it at once.
       */
      const ruleWaitMinutes: number | undefined =
        afterWaitMinutes ||
        (isWaitOver && gate.waitMinutes ? gate.waitMinutes : undefined);

      const enqueue: () => Promise<ObjectID | null> =
        async (): Promise<ObjectID | null> => {
          return await AIInvestigationQueue.enqueue({
            projectId,
            subjectAlertId: alertId,
            subjectMonitorId: gate.monitorId,
            // The LLM provider the alert's investigation rules pick.
            ...(gate.llmProviderId
              ? { llmProviderId: gate.llmProviderId }
              : {}),
            onNotEnqueued: async (
              code: InvestigationNotStartedCode,
              budget?: AutonomousBudgetStatus,
            ): Promise<void> => {
              await recordSkipped(code, budget);
            },
            ...(ruleWaitMinutes
              ? {
                  ruleWaitMinutes,
                  admitInsideSubjectLock: async (): Promise<boolean> => {
                    return !(await InvestigationRuleWait.hasInvestigationRun({
                      lane: "Alert",
                      projectId,
                      subjectId: alertId,
                    }));
                  },
                }
              : {}),
          });
        };

      /*
       * An alert of a signal OneUptime AI is already investigating - or of
       * another series of its criteria, or of its episode (#12573) - joins
       * that investigation instead of starting its own (#12350): the
       * report is posted on its timeline too, and its auto remediation
       * waits for that investigation as it would for its own - so it
       * counts as one queued for it. Not after a rule's wait: its
       * remediation did not wait, so it starts its own run, as before.
       */
      if (gate.signal && !ruleWaitMinutes) {
        const outcome: CoverageOutcome =
          await InvestigationCoverage.coverOrEnqueue({
            projectId,
            alertId,
            signal: gate.signal,
            llmProviderId: gate.llmProviderId,
            enqueue,
          });

        if (outcome.covered) {
          await recordSkipped("covered_by_investigation", undefined, {
            ...(outcome.coveringRun.alertNumber
              ? { coveringAlertNumber: outcome.coveringRun.alertNumber }
              : {}),
          });
          return true;
        }

        return outcome.enqueuedRunId !== null;
      }

      return (await enqueue()) !== null;
    } catch (error) {
      await recordSkipped("eligibility_check_failed");
      logger.error(
        `AI: unexpected error enqueueing investigation for alert ${alertId.toString()}: ${error}`,
      );
      return false;
    }
  }

  /*
   * Execute a claimed run: assemble alert context and hand it to the engine.
   * Called by AIInvestigationQueue after a successful claim. Never
   * throws — failures are handed to the queue's retry policy so a claimed
   * run is always finalized or requeued.
   */
  @CaptureSpan()
  public static async executeInvestigation(data: {
    aiRunId: ObjectID;
    projectId: ObjectID;
    alertId: ObjectID;
    attemptCount: number;
    /*
     * Set on an investigation an investigation rule made wait
     * (InvestigationRuleWait): the alert's auto remediation did not wait
     * for it, so it never releases remediation when it settles.
     */
    ruleWaitMinutes?: number | undefined;
  }): Promise<void> {
    const { aiRunId, projectId, alertId, attemptCount } = data;
    // Remediation never waited for a run an investigation rule made wait.
    const isRemediationReleased: boolean = Boolean(
      data.ruleWaitMinutes && data.ruleWaitMinutes > 0,
    );

    let contextSummary: string;
    let clusterStatuses: Array<KubernetesClusterAiAccessStatus> = [];
    let resourceStatuses: Array<ResourceAiAccessStatus> = [];
    // What the summary left out of the alert's text, for the run to say.
    const promptOmissions: AIPromptOmissions = PromptText.noOmissions();
    // What the starting context read, for the run's activity.
    const contextNotes: Array<AIRunEventResultSummary> = [];
    // When the alert started: where a check for its logs begins.
    let subjectStartedAt: Date | undefined = undefined;
    /*
     * What this attempt tells its model about the alerts of other series (or
     * of other monitors of the alert's episode) the run covers (#12573):
     * those it covers as it starts, in its context, and those that join
     * while it works, before its next step.
     */
    const briefing: CoveredSeriesBriefing = new CoveredSeriesBriefing({
      projectId,
      runId: aiRunId,
    });
    let opening: CoveredSeriesOpening | null = null;
    /*
     * Who reads the report: everyone who may see the alert. The starting
     * context and every tool read only what all of them may read (#9576).
     * Worked out first: a run that cannot tell who its readers are does not
     * read for them as OneUptime - it is retried, as a context that cannot
     * be read is.
     */
    let readAudience: ReadAudience;
    try {
      readAudience = await ReadAudienceReader.forSubject({
        projectId,
        alertId,
      });

      const contextData: AlertContextData =
        await AlertAIContextBuilder.buildAlertContext({
          alertId,
        });

      subjectStartedAt = contextData.alert.createdAt;

      // Never throws: null when the run covers no other series.
      opening = await briefing.readOpening();

      /*
       * Recurrence memory, as an incident's investigation has it: the
       * project's resolved alerts of the same monitor (its series first),
       * labels or services, or whose words say the same thing happened, with
       * what caused them and the fix OneUptime AI made when it was verified,
       * so a recurrence names the fix that worked last time - and what it has
       * learned about the alert's services (AIMemory, ServiceKnowledge).
       * Never a private alert. Enrichment only: it answers "" on any error.
       */
      const priorCasesContext: string =
        await AIMemory.getPriorSimilarAlertsContext({
          projectId,
          currentAlertId: alertId,
          readAudience,
        });

      contextSummary =
        this.buildAlertSummary(contextData, promptOmissions) +
        (opening?.contextSection || "") +
        priorCasesContext;

      /*
       * The infrastructure the alert is linked to - hosts, container hosts,
       * clusters, databases, services - and the other alerts on it.
       * Enrichment only: a read that fails leaves the context as it was.
       */
      let linked: LinkedInfrastructure | null = null;

      try {
        linked = await LinkedInfrastructureContext.readForAlert({
          projectId,
          alertId,
          readAudience,
        });
        const linkedNote: AIRunEventResultSummary | null =
          LinkedInfrastructureContext.buildActivityNote(linked);

        contextSummary +=
          LinkedInfrastructureContext.buildContextSection(linked);

        if (linkedNote) {
          contextNotes.push(linkedNote);
        }
      } catch (error) {
        logger.error(
          `AI: could not read the linked infrastructure of alert ${alertId.toString()}; investigating it without it: ${error}`,
        );
      }

      /*
       * What the alert's users rely on, for the report's Impact section:
       * the SLOs linked to it or counting its monitor, as their evaluation
       * last measured them (InvestigationImpactContext). Enrichment only.
       */
      try {
        contextSummary += InvestigationImpactContext.buildContextSection(
          await InvestigationImpactContext.readForAlert({
            projectId,
            alertId,
            readAudience,
          }),
        );
      } catch (error) {
        logger.error(
          `AI: could not read the SLOs that count alert ${alertId.toString()}; investigating it without them: ${error}`,
        );
      }

      /*
       * The changes recorded before the alert - deploys, rollouts, config
       * changes, OneUptime's own fixes - and which of them its services'
       * telemetry makes suspects (RecentChangesContext). Enrichment only: a
       * read that fails leaves the context as it was.
       */
      try {
        const alertDescription: string = contextData.alert.description || "";
        const descriptionStackTraces: Array<string> =
          alertDescription &&
          extractAttributionTargetsFromStackTrace(alertDescription).length > 0
            ? [alertDescription]
            : [];
        const recentChanges: RecentChanges | null =
          await RecentChangesContext.read({
            projectId,
            subjectKind: "alert",
            subjectId: alertId,
            linked,
            readAudience,
            ...(descriptionStackTraces.length > 0
              ? { stackTraces: descriptionStackTraces }
              : {}),
          });
        const changesNote: AIRunEventResultSummary | null =
          RecentChangesContext.buildActivityNote(recentChanges);

        contextSummary +=
          RecentChangesContext.buildContextSection(recentChanges);

        if (changesNote) {
          contextNotes.push(changesNote);
        }
      } catch (error) {
        logger.error(
          `AI: could not read the recent changes of alert ${alertId.toString()}; investigating it without them: ${error}`,
        );
      }

      /*
       * The alerts whose clusters and infrastructure the run's command tools
       * reach: its own, and those of other series it covers as it starts
       * (#12573).
       */
      const scopeAlertIds: Array<ObjectID> = [
        alertId,
        ...(opening?.alertIds || []),
      ];

      /*
       * Direct cluster access. Never a prerequisite: an access lookup that
       * fails leaves the investigation on OneUptime telemetry alone, which
       * is exactly what it did before clusters could be reached at all.
       */
      try {
        clusterStatuses = await InvestigationAccessForAudience.keepClusters({
          statuses: await this.readClusterStatuses({
            projectId,
            alertIds: scopeAlertIds,
          }),
          readAudience,
        });
      } catch (error) {
        logger.error(
          `AI: could not resolve cluster access for alert ${alertId.toString()}; investigating with OneUptime data only: ${error}`,
        );
      }

      contextSummary +=
        ClusterAccessContext.buildContextSection(clusterStatuses);

      /*
       * Direct infrastructure access (Docker, Podman, Swarm, Proxmox,
       * VMware, Ceph, databases, hosts) through their resource AI agents.
       * Enrichment only, like cluster access, and on its own: losing it
       * never fails the investigation nor takes the cluster access away.
       */
      try {
        const statuses: Array<ResourceAiAccessStatus> =
          await InvestigationAccessForAudience.keepResources({
            statuses: await this.readResourceStatuses({
              projectId,
              alertIds: scopeAlertIds,
            }),
            readAudience,
          });
        const section: string =
          ResourceAccessContext.buildContextSection(statuses);

        resourceStatuses = statuses;
        contextSummary += section;
      } catch (error) {
        logger.error(
          `AI: could not resolve infrastructure access for alert ${alertId.toString()}; investigating it with OneUptime data only: ${error}`,
        );
      }

      /*
       * The optics of the network device the alert is about, when it is:
       * still detected or not, readings against the device's thresholds,
       * and received power over the last weeks. Enrichment only.
       */
      try {
        contextSummary += await NetworkTransceiverContext.buildContextSection({
          projectId,
          monitorIds: contextData.alert.monitorId
            ? [contextData.alert.monitorId]
            : [],
          focusText: `${contextData.alert.title || ""}\n${contextData.alert.rootCause || ""}`,
          seriesLabels: contextData.alert.seriesLabels,
          readAudience,
        });
      } catch (error) {
        logger.error(
          `AI: could not read transceivers for alert ${alertId.toString()}; investigating it without them: ${error}`,
        );
      }

      /*
       * A data alert's table, the pipelines and services that write it and
       * what it is built from (DataAlertContext): the failed run, the
       * writer's deploy or the stale upstream table most often behind it.
       * Enrichment only.
       */
      try {
        contextSummary += await DataAlertContext.buildContextSection({
          projectId,
          alertId,
          now: OneUptimeDate.getCurrentDate(),
          readAudience,
        });
      } catch (error) {
        logger.error(
          `AI: could not read the data context of alert ${alertId.toString()}; investigating it without it: ${error}`,
        );
      }
    } catch (error) {
      /*
       * Context assembly failed — the run is claimed, so hand it to the
       * retry policy rather than leaving it Running until the sweeper. When
       * this failure FINALIZED the run (retries exhausted), the alert is
       * terminally settled here and must still be released to
       * auto-remediation (RCA-first ordering).
       */
      const outcome: "requeued" | "finalized" | "noop" =
        await AIInvestigationQueue.failOrRequeue({
          aiRunId,
          projectId,
          attemptCount,
          errorMessage: `Failed to build alert context: ${
            error instanceof Error ? error.message : String(error)
          }`,
          isPermanent: false,
        });

      if (outcome === "finalized") {
        // The alerts it covers waited for it, whatever its own alert did.
        await InvestigationCoverage.handOffCoveredAlerts({
          projectId,
          runId: aiRunId,
        });

        if (!isRemediationReleased) {
          await RemediationHandoff.runForSettledInvestigation({
            projectId,
            alertId,
          });
        }
      }
      return;
    }

    /*
     * How far the run may go, stated once: the project's limits per run,
     * and the lane's time limit (else the project's, else the default). The
     * engine enforces the time limit between tool calls, and the command
     * toolkits plan every command's wait to end before it, so a command
     * issued late in the run cannot outlive it (the loop cannot interrupt a
     * tool once it is running).
     */
    const runLimits: AIAgentRunLimits =
      await AIInvestigationEngine.getRunLimitsForProject(projectId, "Alert");
    const runDeadlineAtMs: number = AIAgentRunLimitsHelper.getDeadlineAtMs(
      runLimits,
      Date.now(),
    );

    // One pager for the run, so read_tool_output reads every toolkit's output.
    const outputPager: ToolOutputPager = new ToolOutputPager();

    const kubectlToolkit: KubectlInvestigationToolkit =
      new KubectlInvestigationToolkit({
        projectId,
        aiRunId,
        clusters: clusterStatuses,
        runDeadlineAtMs,
        outputPager,
      });
    const extraTools: Array<ObservabilityAssistantExtraTool> =
      kubectlToolkit.buildTools();

    /*
     * The infrastructure tools, bound to the same run and deadline. Built
     * on their own so a failure here leaves the kubectl tools (and the
     * run) as they are.
     */
    let resourceAddendum: string = "";

    try {
      const infrastructureToolkit: InfrastructureInvestigationToolkit =
        new InfrastructureInvestigationToolkit({
          projectId,
          aiRunId,
          resources: resourceStatuses,
          runDeadlineAtMs,
          outputPager,
        });
      const infrastructureTools: Array<ObservabilityAssistantExtraTool> =
        infrastructureToolkit.buildTools();

      resourceAddendum =
        resourceStatuses.length > 0
          ? ResourceAccessContext.buildPersonaAddendum(resourceStatuses)
          : "";
      extraTools.push(...infrastructureTools);
    } catch (error) {
      logger.error(
        `AI: could not offer infrastructure access for alert ${alertId.toString()}; investigating it with OneUptime data only: ${error}`,
      );
    }

    /*
     * The project's external MCP servers the investigation rules allow for
     * this alert - their tools that read only. Built on their own: a
     * failure leaves the run with every other tool (null).
     */
    const mcpToolkit: McpRunToolkit | null =
      await McpInvestigationTools.forAlert({
        projectId,
        alertId,
        aiRunId,
        outputPager,
        runDeadlineAtMs,
      });

    if (mcpToolkit) {
      extraTools.push(...mcpToolkit.buildTools());
    }

    /*
     * The code repositories the investigation rules allow for this alert:
     * its code tools read only those (every connected one with no rule, or a
     * matching rule that names none).
     */
    const codeRepositoryAllowance: CodeRepositoryAllowance =
      await InvestigationCodeRepositories.forAlert({
        projectId,
        alertId,
      });

    /*
     * The AI context of the AI rules that investigate this alert and match
     * it: read after the project's own, which the engine reads for every
     * run.
     */
    const aiContextRules: Array<AiContextRule> = await AiContextReader.forAlert(
      { projectId, alertId },
    );

    // Long command output is paged, never cut: offer the reader with the commands.
    if (extraTools.length > 0) {
      extraTools.push(outputPager.buildReadTool());
    }

    // The cluster rules first, exactly as before; the infrastructure rules after.
    const additionalInstructions: Array<string> = [];

    if (clusterStatuses.length > 0) {
      additionalInstructions.push(
        ClusterAccessContext.buildPersonaAddendum(clusterStatuses),
      );
    }

    if (resourceAddendum) {
      additionalInstructions.push(resourceAddendum);
    }

    // The external MCP servers last: what the run may do with them.
    if (mcpToolkit) {
      additionalInstructions.push(mcpToolkit.buildPersonaAddendum());
    }

    // A run that covers other series: what to do with them (#12573).
    if (opening) {
      additionalInstructions.push(opening.instructions);
    }

    try {
      await this.runInvestigationEngine({
        aiRunId,
        projectId,
        alertId,
        attemptCount,
        isRemediationReleased,
        contextSummary,
        promptOmissions,
        contextNotes,
        subjectStartedAt,
        runLimits,
        additionalInstructions,
        extraTools,
        codeRepositoryAllowance,
        aiContextRules,
        readAudience,
        briefing,
      });
    } finally {
      // Every session the run opened ends with it.
      await mcpToolkit?.close();
    }
  }

  /*
   * The clusters of the alerts a run's tools reach - its own first, then
   * those of the other series it covers - each once. A covered alert whose
   * clusters cannot be read adds none; the run's own alert's failure is the
   * caller's, as it always was.
   */
  private static async readClusterStatuses(data: {
    projectId: ObjectID;
    alertIds: Array<ObjectID>;
  }): Promise<Array<KubernetesClusterAiAccessStatus>> {
    const statuses: Array<KubernetesClusterAiAccessStatus> = [];
    const clusterIds: Set<string> = new Set<string>();

    for (const [index, alertId] of data.alertIds.entries()) {
      let alertStatuses: Array<KubernetesClusterAiAccessStatus>;

      try {
        alertStatuses =
          await KubernetesClusterAiAccessService.getStatusesForSubject({
            projectId: data.projectId,
            alertId,
          });
      } catch (error) {
        if (index === 0) {
          throw error;
        }

        logger.error(
          `AI: could not read the clusters of covered alert ${alertId.toString()}; the investigation reaches the others: ${error}`,
        );
        continue;
      }

      for (const status of alertStatuses) {
        if (!clusterIds.has(status.clusterId)) {
          clusterIds.add(status.clusterId);
          statuses.push(status);
        }
      }
    }

    return statuses;
  }

  // The same, for the infrastructure the alerts are linked to.
  private static async readResourceStatuses(data: {
    projectId: ObjectID;
    alertIds: Array<ObjectID>;
  }): Promise<Array<ResourceAiAccessStatus>> {
    const statuses: Array<ResourceAiAccessStatus> = [];
    const resourceKeys: Set<string> = new Set<string>();

    for (const [index, alertId] of data.alertIds.entries()) {
      let alertStatuses: Array<ResourceAiAccessStatus>;

      try {
        alertStatuses = await ResourceAiAccessService.getStatusesForSubject({
          projectId: data.projectId,
          alertId,
        });
      } catch (error) {
        if (index === 0) {
          throw error;
        }

        logger.error(
          `AI: could not read the infrastructure of covered alert ${alertId.toString()}; the investigation reaches the rest: ${error}`,
        );
        continue;
      }

      for (const status of alertStatuses) {
        const key: string = `${status.resourceType}:${status.resourceId}`;

        if (!resourceKeys.has(key)) {
          resourceKeys.add(key);
          statuses.push(status);
        }
      }
    }

    return statuses;
  }

  // The engine run itself, with what executeInvestigation assembled.
  private static async runInvestigationEngine(data: {
    aiRunId: ObjectID;
    projectId: ObjectID;
    alertId: ObjectID;
    attemptCount: number;
    // Nothing to release when it settles: a run a rule made wait.
    isRemediationReleased: boolean;
    contextSummary: string;
    promptOmissions: AIPromptOmissions;
    contextNotes: Array<AIRunEventResultSummary>;
    // When the alert started: where a check for its logs begins.
    subjectStartedAt: Date | undefined;
    runLimits: AIAgentRunLimits;
    additionalInstructions: Array<string>;
    extraTools: Array<ObservabilityAssistantExtraTool>;
    codeRepositoryAllowance: CodeRepositoryAllowance;
    // The matching AI rules' AI context, read after the project's.
    aiContextRules: Array<AiContextRule>;
    // Everyone who may see the alert: the tools read what all of them may.
    readAudience: ReadAudience;
    // What the model is told of the other series the run covers (#12573).
    briefing: CoveredSeriesBriefing;
  }): Promise<void> {
    const {
      aiRunId,
      projectId,
      alertId,
      attemptCount,
      isRemediationReleased,
      contextSummary,
      promptOmissions,
      contextNotes,
      runLimits,
      additionalInstructions,
      extraTools,
      codeRepositoryAllowance,
      aiContextRules,
      readAudience,
      briefing,
    } = data;

    await AIInvestigationEngine.executeRun({
      aiRunId,
      projectId,
      attemptCount,
      request: {
        // Persisted LlmLog label — owned by AIService (G4 budget list).
        feature: AI_ALERT_INVESTIGATION_FEATURE,
        alertId,
        contextSummary,
        promptOmissions,
        ...(contextNotes.length > 0 ? { contextNotes } : {}),
        runLimits,
        ...(additionalInstructions.length > 0
          ? { additionalInstructions: additionalInstructions.join("\n\n") }
          : {}),
        ...(extraTools.length > 0 ? { extraTools } : {}),
        codeRepositoryAllowance,
        ...(aiContextRules.length > 0 ? { aiContextRules } : {}),
        persistCodeFixRecommendation: true,
        persistAnalysisTldr: true,
        // Who and what it hurts, in numbers, for the folded step.
        recordImpactNumbers: true,
        // What it saw, kept for a replay after a prompt or model change.
        recordForReplay: true,
        // Everyone who may see the alert reads the report (#9576).
        readAudience,
        // Says when the logs stood in the way, with a way forward.
        logStallSubject: {
          subjectType: "alert",
          startedAt: data.subjectStartedAt,
        },
        /*
         * The alerts of other series that joined while it worked, named
         * before its next step (#12573).
         */
        getNewContext: (): Promise<string | null> => {
          return briefing.readNote();
        },
        postAnalysis: async (postData: {
          analysisMarkdown: string;
          confidence: ConfidenceSignal;
          result: ObservabilityAssistantResult;
          buildReportWithLead?: ((lead: MarkdownText) => string) | undefined;
        }): Promise<void> => {
          await AlertFeedService.createAlertFeedItem({
            alertId,
            projectId,
            aiRunId,
            alertFeedEventType: AlertFeedEventType.RootCause,
            displayColor: Blue500,
            feedInfoInMarkdown: postData.analysisMarkdown,
            /*
             * Quiet mode: an inconclusive investigation posts to the timeline
             * but does NOT loudly ping the workspace / on-call. Fail
             * direction (G6): when the confidence classification itself
             * failed, the ping SENDS — quiet mode fails louder, not silent.
             */
            workspaceNotification: {
              sendWorkspaceNotification:
                AIConfidenceSignal.shouldSendWorkspaceNotification(
                  postData.confidence,
                ),
            },
          });

          /*
           * The alerts that joined this run while it was in flight (#12350,
           * #12573): the run is Completed, so no alert joins it any more,
           * and each gets the report on its timeline, opened by a line that
           * names its series.
           */
          await InvestigationCoverage.postReportToCoveredAlerts({
            projectId,
            runId: aiRunId,
            analysisMarkdown: postData.analysisMarkdown,
            buildReportWithLead: postData.buildReportWithLead,
            briefedAlertIds: briefing.getBriefedAlertIds(),
          });

          /*
           * Inconclusive means the telemetry was insufficient — while "Fix
           * new alerts automatically" is on and the auto remediation rules
           * have telemetry pull requests on for this alert (on with no
           * rule; Types/AI/AutomaticFixPullRequests), queue an
           * ImproveInstrumentation fix task that opens a PR adding the
           * missing observability. Runs strictly
           * AFTER the analysis is posted, and the trigger never throws, so
           * the investigation can neither be blocked nor failed by it.
           * Fail direction (G6): only a POSITIVE inconclusive verdict
           * (deterministic floor or classification) enqueues — a failed
           * classification does NOT create a PR.
           */
          if (
            AIConfidenceSignal.shouldEnqueueInstrumentationTask(
              postData.confidence,
            )
          ) {
            await InstrumentationTaskTrigger.enqueueForInconclusiveInvestigation(
              {
                projectId,
                alertId,
              },
            );
          }
        },
        /*
         * The engine calls this only after it atomically persists Recommended
         * with the exact posted analysis snapshot. That durable decision is
         * the prerequisite for the optional automatic FixFromIncident task;
         * the trigger then applies the alert lane's fixing switch and its
         * auto remediation rules' fix pull requests, and the remaining
         * repository, budget and dedupe gates.
         */
        onCodeFixRecommended: async (data: {
          analysisMarkdown: string;
        }): Promise<void> => {
          await FixFromIncidentTaskTrigger.autoEnqueueFromRecommendedInvestigation(
            {
              projectId,
              investigationRunId: aiRunId,
              analysisMarkdown: data.analysisMarkdown,
              alertId,
            },
          );
        },
        /*
         * RCA-first ordering: auto-remediation for this alert was deferred
         * at creation because this investigation was enqueued — release it
         * now that the run has settled (any terminal outcome). A run an
         * investigation rule made wait releases nothing: remediation did
         * not wait for it. The alerts the run covers waited for it,
         * whatever its own alert did: they are released either way.
         */
        onSettled: async (): Promise<void> => {
          await InvestigationCoverage.handOffCoveredAlerts({
            projectId,
            runId: aiRunId,
          });

          if (isRemediationReleased) {
            return;
          }

          await RemediationHandoff.runForSettledInvestigation({
            projectId,
            alertId,
          });
        },
      },
    });
  }

  /*
   * The alert-specific cost gates, evaluated BEFORE the expensive context
   * build. Severity first (cheapest to reason about), then the per-monitor
   * dedupe window. The severity gate only filters KNOWN-low-severity noise:
   * an alert whose severity order cannot be determined passes it.
   */
  @CaptureSpan()
  public static async shouldInvestigateAlert(data: {
    alertId: ObjectID;
    projectId: ObjectID;
  }): Promise<AlertGateDecision> {
    const { alertId, projectId } = data;

    const alert: Alert | null = await AlertService.findOneById({
      id: alertId,
      select: {
        // When it was created: a rule's wait counts from it.
        createdAt: true,
        // What an investigation rule matches on, and the severity floor.
        title: true,
        description: true,
        alertSeverityId: true,
        labels: {
          _id: true,
        },
        monitorId: true,
        alertSeverity: {
          order: true,
          name: true,
        },
        // Its signal, by which it may join an investigation in flight.
        createdCriteriaId: true,
        seriesFingerprint: true,
        alertEpisodeId: true,
        isPrivate: true,
      },
      props: { isRoot: true },
    });

    if (!alert) {
      return {
        investigate: false,
        reason: "alert not found",
        notStartedCode: "eligibility_check_failed",
      };
    }

    /*
     * Investigation rules, when the project has any: only the alerts that
     * match one are investigated. Checked first - an alert outside every
     * rule is out whatever its severity.
     */
    const scope: InvestigationRuleScope =
      await InvestigationRules.getAlertScope({ projectId, alert });

    if (!scope.isInScope) {
      return {
        investigate: false,
        notStartedCode: "no_investigation_rule_matched",
        notStartedDetails: { rulesChecked: scope.rulesChecked },
        reason: `none of the ${scope.rulesChecked} AI rules that investigate matched`,
        monitorId: alert.monitorId,
      };
    }

    // One project read serves both the severity floor and the dedupe window.
    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        alertInvestigationMinimumSeverityId: true,
        alertInvestigationDedupeWindowMinutes: true,
      },
      props: { isRoot: true },
    });

    /*
     * Severity floor. Only filters KNOWN-low-severity alerts: an alert whose
     * severity order cannot be determined passes, as does every alert when
     * no floor is configured.
     */
    const floorSeverity: AlertSeverity | null = await this.getSeverityFloor(
      project?.alertInvestigationMinimumSeverityId,
    );
    const floorOrder: number | undefined = floorSeverity?.order;
    const alertOrder: number | undefined = alert.alertSeverity?.order;

    if (
      floorOrder !== undefined &&
      alertOrder !== undefined &&
      alertOrder > floorOrder
    ) {
      return {
        investigate: false,
        notStartedCode: "severity_below_threshold",
        notStartedDetails: {
          severityName: alert.alertSeverity?.name,
          minimumSeverityName: floorSeverity?.name,
        },
        reason: `severity order ${alertOrder} is below the investigation floor (order ${floorOrder})`,
        monitorId: alert.monitorId,
      };
    }

    /*
     * Per-monitor cooldown: off unless the project sets one, clamped to at
     * most a day (see AIWorkloadLimits). Alerts without a monitor have no
     * dedupe key.
     *
     * The key is the monitor and the alert's title: what waits out the
     * cooldown is the same alert again, not every alert the monitor opens.
     * One monitor can open many different alerts - an Incoming Request
     * monitor that another alerting system posts to opens one per host and
     * check - and one investigation must not hold the others back.
     */
    const dedupeWindowMinutes: number = AIWorkloadLimits.getCooldownInMinutes(
      project?.alertInvestigationDedupeWindowMinutes,
    );

    if (alert.monitorId && dedupeWindowMinutes > 0) {
      const windowStart: Date =
        OneUptimeDate.getSomeMinutesAgo(dedupeWindowMinutes);

      // The alerts this monitor's investigations in the window were for.
      const recentRuns: Array<AIRun> = await AIRunService.findBy({
        query: {
          projectId,
          monitorId: alert.monitorId,
          runType: AIRunType.Investigation,
          triggeredByIncidentId: QueryHelper.isNull(),
          triggeredByAlertId: QueryHelper.notNull(),
          createdAt: QueryHelper.greaterThan(windowStart),
        },
        select: { triggeredByAlertId: true },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: { isRoot: true },
      });

      const investigatedAlertIds: Array<ObjectID> = recentRuns
        .map((run: AIRun) => {
          return run.triggeredByAlertId;
        })
        .filter((id: ObjectID | undefined): id is ObjectID => {
          return Boolean(id);
        });

      if (investigatedAlertIds.length > 0) {
        const sameTitleCount: number = (
          await AlertService.countBy({
            query: {
              projectId,
              _id: QueryHelper.any(investigatedAlertIds),
              title: alert.title || "",
            },
            props: { isRoot: true },
          })
        ).toNumber();

        if (sameTitleCount > 0) {
          return {
            investigate: false,
            notStartedCode: "monitor_cooldown",
            notStartedDetails: { cooldownWindowMinutes: dedupeWindowMinutes },
            reason: `an alert with the same title on monitor ${alert.monitorId.toString()} was already investigated within the last ${dedupeWindowMinutes} minutes`,
            monitorId: alert.monitorId,
          };
        }
      }
    }

    return {
      investigate: true,
      reason: "passed severity and dedupe gates",
      monitorId: alert.monitorId,
      ...(scope.waitMinutes && scope.waitMinutes > 0
        ? { waitMinutes: scope.waitMinutes, createdAt: alert.createdAt }
        : {}),
      ...(scope.llmProviderId ? { llmProviderId: scope.llmProviderId } : {}),
      /*
       * A private alert's report is its own: it neither joins another
       * alert's investigation nor is joined (InvestigationCoverage).
       */
      ...(alert.monitorId && alert.isPrivate !== true
        ? {
            signal: {
              monitorId: alert.monitorId,
              criteriaId: alert.createdCriteriaId || undefined,
              seriesFingerprint: alert.seriesFingerprint || undefined,
              // Grouping ran before this: its episode, if it is in one.
              alertEpisodeId: alert.alertEpisodeId || undefined,
            },
          }
        : {}),
    };
  }

  /*
   * The severity `order` value that still qualifies for investigation (lower
   * order = higher severity; an alert qualifies when its order <= floor).
   * Returns null when no floor applies — the default: no configured minimum
   * means every alert is investigated, whatever its severity.
   */
  private static async getSeverityFloor(
    minimumSeverityId: ObjectID | undefined,
  ): Promise<AlertSeverity | null> {
    if (!minimumSeverityId) {
      return null;
    }

    const floorSeverity: AlertSeverity | null =
      await AlertSeverityService.findOneById({
        id: minimumSeverityId,
        select: { order: true, name: true },
        props: { isRoot: true },
      });

    /*
     * A configured severity that has since been deleted must not silently
     * become "investigate nothing" — fall back to no floor.
     */
    if (!floorSeverity || floorSeverity.order === undefined) {
      return null;
    }

    return floorSeverity;
  }

  /*
   * Build a compact alert record to seed the investigation. It is sent with
   * every call to the model, so each free-text field goes in through
   * PromptText.field: embedded images left out, held to a length, and what
   * was left out added to `omissions`.
   */
  public static buildAlertSummary(
    contextData: AlertContextData,
    omissions?: AIPromptOmissions | undefined,
  ): string {
    const { alert, internalNotes } = contextData;

    const lines: Array<string> = [];
    lines.push("# Alert");
    lines.push(`Title: ${alert.title || "N/A"}`);

    if (alert.description) {
      lines.push(
        `Description: ${PromptText.field(alert.description, { omissions })}`,
      );
    }

    lines.push(`Severity: ${alert.alertSeverity?.name || "N/A"}`);
    lines.push(`Current state: ${alert.currentAlertState?.name || "N/A"}`);
    lines.push(
      `Declared at: ${
        alert.createdAt
          ? OneUptimeDate.getDateAsFormattedString(alert.createdAt)
          : "N/A"
      }`,
    );

    if (alert.monitor?.name) {
      lines.push(`Affected monitor: ${alert.monitor.name}`);
    }

    if (alert.labels && alert.labels.length > 0) {
      lines.push(
        `Labels: ${alert.labels
          .map((l: { name?: string }) => {
            return l.name;
          })
          .filter(Boolean)
          .join(", ")}`,
      );
    }

    if (alert.rootCause) {
      lines.push(
        `Root cause (as recorded so far): ${PromptText.field(alert.rootCause, { omissions })}`,
      );
    }

    const recentNotes: Array<string> = (internalNotes || [])
      .slice(-5)
      .map((note: { note?: string }) => {
        return note.note
          ? `- ${PromptText.field(note.note, { omissions })}`
          : "";
      })
      .filter(Boolean);

    if (recentNotes.length > 0) {
      lines.push("");
      lines.push("Recent internal notes:");
      lines.push(...recentNotes);
    }

    return lines.join("\n");
  }
}
