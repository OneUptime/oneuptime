import AIInsightService from "../../../Services/AIInsightService";
import AlertService from "../../../Services/AlertService";
import IncidentService from "../../../Services/IncidentService";
import SecurityCaseService from "../../../Services/SecurityCaseService";
import TelemetryExceptionService from "../../../Services/TelemetryExceptionService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import { sanitizeExceptionMessage } from "../../Telemetry/ExceptionSanitizer";
import AIInsight from "../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Alert from "../../../../Models/DatabaseModels/Alert";
import Incident from "../../../../Models/DatabaseModels/Incident";
import SecurityCase from "../../../../Models/DatabaseModels/SecurityCase";
import TelemetryException from "../../../../Models/DatabaseModels/TelemetryException";
import CodeFixTaskContext, {
  CostOptimizationFixTaskContext,
  getCostOptimizationFixTaskContext,
  getInfrastructureFixTaskContext,
  getLlmQualityFixTaskContext,
  getTelemetryLeakFixTaskContext,
  InfrastructureFixTaskContext,
  LlmQualityFixTaskContext,
  TelemetryLeakFixTaskContext,
  CodeHostPullRequestTaskContext,
  getCodeHostPullRequestTaskContext,
  getGitHubTaskContext,
  GitHubTaskContext,
} from "../../../../Types/AI/CodeFixTaskContext";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import CodeFixTaskType, {
  CodeFixTaskTypeHelper,
} from "../../../../Types/AI/CodeFixTaskType";
import {
  CodeTaskOriginJSON,
  CodeTaskOriginType,
} from "../../../../Types/AI/CodeTask";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../../Types/ObjectID";

/*
 * WHAT STARTED A TASK NOBODY ASKED FOR IN CODE.
 *
 * Code fixes start from an exception, an incident or alert investigation, a
 * slow trace, a service's logs or traces, or a GitHub comment. Their task's
 * first turn shows that origin instead of a request, by the name a person
 * knows it by: the exception's message, the incident's number and title,
 * the GitHub issue's number. The names are read for a whole page of tasks
 * at once (loadSubjects), under the reader's own permissions: a person who
 * may read a repository's tasks but not the incident one was started from
 * reads "started from an incident", not its title.
 *
 * A request OneUptime wrote itself - from slow code it found in a service's
 * profiles (Types/AI/TelemetryAi) - is a Code request nobody asked for: its
 * origin is the insight that holds the problem, named by the insight's
 * title, and its first turn shows both that origin and the request.
 */

const LABEL_LENGTH: number = 120;

export interface CodeTaskOriginSubjects {
  exceptions: Map<string, TelemetryException>;
  incidents: Map<string, Incident>;
  alerts: Map<string, Alert>;
  // Read only for the requests about an insight (isAboutInsight).
  insights?: Map<string, AIInsight> | undefined;
  // The security cases a fix was asked from (isFixOfSecurityCase).
  securityCases?: Map<string, SecurityCase> | undefined;
}

export default class CodeTaskOrigin {
  // The names of every subject the runs name, in three reads.
  public static async loadSubjects(data: {
    projectId: ObjectID;
    runs: Array<AIRun>;
    // The reader's: a name they may not read is left out.
    props: DatabaseCommonInteractionProps;
  }): Promise<CodeTaskOriginSubjects> {
    const exceptionIds: Set<string> = new Set<string>();
    const incidentIds: Set<string> = new Set<string>();
    const alertIds: Set<string> = new Set<string>();
    const insightIds: Set<string> = new Set<string>();
    const securityCaseIds: Set<string> = new Set<string>();

    for (const run of data.runs) {
      if (CodeTaskOrigin.isAboutInsight(run)) {
        insightIds.add(run.triggeredByAiInsightId!.toString());
      }

      if (CodeTaskOrigin.isFixOfSecurityCase(run)) {
        securityCaseIds.add(run.triggeredBySecurityCaseId!.toString());
      }

      if (run.triggeredByTelemetryExceptionId) {
        exceptionIds.add(run.triggeredByTelemetryExceptionId.toString());
      }

      if (run.triggeredByIncidentId) {
        incidentIds.add(run.triggeredByIncidentId.toString());
      }

      if (run.triggeredByAlertId) {
        alertIds.add(run.triggeredByAlertId.toString());
      }
    }

    const [exceptions, incidents, alerts, insights, securityCases]: [
      Array<TelemetryException>,
      Array<Incident>,
      Array<Alert>,
      Array<AIInsight>,
      Array<SecurityCase>,
    ] = await Promise.all([
      exceptionIds.size > 0
        ? CodeTaskOrigin.readable(
            TelemetryExceptionService.findBy({
              query: {
                _id: QueryHelper.any(Array.from(exceptionIds)),
                projectId: data.projectId,
              },
              select: { _id: true, message: true, exceptionType: true },
              limit: exceptionIds.size,
              skip: 0,
              props: data.props,
            }),
          )
        : Promise.resolve([]),
      incidentIds.size > 0
        ? CodeTaskOrigin.readable(
            IncidentService.findBy({
              query: {
                _id: QueryHelper.any(Array.from(incidentIds)),
                projectId: data.projectId,
              },
              select: {
                _id: true,
                title: true,
                incidentNumber: true,
                incidentNumberWithPrefix: true,
              },
              limit: incidentIds.size,
              skip: 0,
              props: data.props,
            }),
          )
        : Promise.resolve([]),
      alertIds.size > 0
        ? CodeTaskOrigin.readable(
            AlertService.findBy({
              query: {
                _id: QueryHelper.any(Array.from(alertIds)),
                projectId: data.projectId,
              },
              select: {
                _id: true,
                title: true,
                alertNumber: true,
                alertNumberWithPrefix: true,
              },
              limit: alertIds.size,
              skip: 0,
              props: data.props,
            }),
          )
        : Promise.resolve([]),
      insightIds.size > 0
        ? CodeTaskOrigin.readable(
            AIInsightService.findBy({
              query: {
                _id: QueryHelper.any(Array.from(insightIds)),
                projectId: data.projectId,
              },
              select: { _id: true, title: true, insightType: true },
              limit: insightIds.size,
              skip: 0,
              props: data.props,
            }),
          )
        : Promise.resolve([]),
      /*
       * A case is read only by the Security tiers: a reader who may not
       * read it reads "started from a security case", never its title.
       */
      securityCaseIds.size > 0
        ? CodeTaskOrigin.readable(
            SecurityCaseService.findBy({
              query: {
                _id: QueryHelper.any(Array.from(securityCaseIds)),
                projectId: data.projectId,
              },
              select: {
                _id: true,
                title: true,
                caseNumber: true,
                caseNumberWithPrefix: true,
              },
              limit: securityCaseIds.size,
              skip: 0,
              props: data.props,
            }),
          )
        : Promise.resolve([]),
    ]);

    return {
      exceptions: CodeTaskOrigin.byId(exceptions),
      incidents: CodeTaskOrigin.byId(incidents),
      alerts: CodeTaskOrigin.byId(alerts),
      insights: CodeTaskOrigin.byId(insights),
      securityCases: CodeTaskOrigin.byId(securityCases),
    };
  }

  /*
   * A code fix asked for from a security case (#10347): Fix With AI, from
   * the case's playbook. Its run names the exception it fixes and the case
   * it was asked from; the case is why it was asked. So is a Code request
   * OneUptime started for a case's Data Security issue in no group (#10740,
   * CodeTaskRuns.startForDataSecurityIssue): no person asked it, and it
   * names the case. A request a person typed is theirs, whatever it names.
   */
  public static isFixOfSecurityCase(run: {
    codeFixTaskType?: CodeFixTaskType | string | null | undefined;
    triggeredBySecurityCaseId?: ObjectID | null | undefined;
    userId?: ObjectID | null | undefined;
  }): boolean {
    return (
      Boolean(run.triggeredBySecurityCaseId) &&
      (!CodeFixTaskTypeHelper.isCodeRequest(run.codeFixTaskType) || !run.userId)
    );
  }

  /*
   * A Code request about a problem OneUptime found: one OneUptime started
   * itself, or one a person started from the problem's insight (a rule that
   * asks before fixing offers the pull request there). Either names the
   * insight, and its pull request says why it was opened.
   */
  public static isAboutInsight(run: {
    codeFixTaskType?: CodeFixTaskType | string | null | undefined;
    triggeredByAiInsightId?: ObjectID | null | undefined;
  }): boolean {
    return (
      CodeFixTaskTypeHelper.isCodeRequest(run.codeFixTaskType) &&
      Boolean(run.triggeredByAiInsightId)
    );
  }

  /*
   * A Code request OneUptime wrote itself, from a problem it found: no
   * person asked it, and it names the insight it came from.
   */
  public static isStartedByOneUptime(run: {
    codeFixTaskType?: CodeFixTaskType | string | null | undefined;
    userId?: ObjectID | null | undefined;
    triggeredByAiInsightId?: ObjectID | null | undefined;
  }): boolean {
    return (
      CodeFixTaskTypeHelper.isCodeRequest(run.codeFixTaskType) &&
      !run.userId &&
      Boolean(run.triggeredByAiInsightId)
    );
  }

  /*
   * What started the run. `taskContext` is the run's own, when it was read:
   * GitHub, trace and service recipes name their subject there.
   */
  public static describe(data: {
    run: AIRun;
    subjects: CodeTaskOriginSubjects;
    taskContext?: CodeFixTaskContext | null | undefined;
    requesterName?: string | undefined;
  }): CodeTaskOriginJSON {
    const run: AIRun = data.run;
    const taskType: CodeFixTaskType = CodeFixTaskTypeHelper.fromDatabaseValue(
      run.codeFixTaskType,
    );

    if (CodeTaskOrigin.isStartedByOneUptime(run)) {
      const insight: AIInsight | undefined = data.subjects.insights?.get(
        run.triggeredByAiInsightId!.toString(),
      );

      return {
        type: CodeTaskOriginType.Insight,
        label: insight ? CodeTaskOrigin.shorten(insight.title || "") : "",
        recordId: run.triggeredByAiInsightId!.toString(),
        // Where it opens: a lane's finding, in its lane's own AI section.
        ...(insight?.insightType
          ? { insightType: insight.insightType.toString() }
          : {}),
      };
    }

    if (CodeFixTaskTypeHelper.isCodeRequest(taskType)) {
      // A request OneUptime started for a case's Data Security issue (#10740): the case is why.
      if (CodeTaskOrigin.isFixOfSecurityCase(run)) {
        return CodeTaskOrigin.describeSecurityCase(run, data.subjects);
      }

      return {
        type: CodeTaskOriginType.Request,
        label: data.requesterName || "",
      };
    }

    const github: GitHubTaskContext | null = getGitHubTaskContext(
      data.taskContext,
    );

    if (github) {
      const isPullRequest: boolean = github.pullRequestNumber !== undefined;
      const number: number = (github.pullRequestNumber ??
        github.issueNumber) as number;

      return {
        type: isPullRequest
          ? CodeTaskOriginType.GitHubPullRequest
          : CodeTaskOriginType.GitHubIssue,
        label: `#${number}`,
        url: `https://github.com/${encodeURIComponent(github.organizationName)}/${encodeURIComponent(github.repositoryName)}/${isPullRequest ? "pull" : "issues"}/${number}`,
      };
    }

    /*
     * A pull request on GitLab ("!12", a merge request) or on Forgejo or
     * Gitea ("#12"): what its production review is of, linked to its page
     * when the task knows it.
     */
    const onOtherHost: CodeHostPullRequestTaskContext | null =
      getCodeHostPullRequestTaskContext(data.taskContext);

    if (onOtherHost) {
      const isGitLab: boolean =
        onOtherHost.provider === CodeRepositoryType.GitLab;

      return {
        type: isGitLab
          ? CodeTaskOriginType.GitLabMergeRequest
          : CodeTaskOriginType.CodeHostPullRequest,
        label: `${isGitLab ? "!" : "#"}${onOtherHost.pullRequestNumber}`,
        ...(onOtherHost.pullRequestUrl
          ? { url: onOtherHost.pullRequestUrl }
          : {}),
      };
    }

    /*
     * A fix asked for from a security case names the case, the reason it
     * was asked, over the exception it fixes: the case links its fix, and
     * its Fix step's check reads whether it shipped (#10347).
     */
    if (CodeTaskOrigin.isFixOfSecurityCase(run)) {
      return CodeTaskOrigin.describeSecurityCase(run, data.subjects);
    }

    if (run.triggeredByTelemetryExceptionId) {
      const exception: TelemetryException | undefined =
        data.subjects.exceptions.get(
          run.triggeredByTelemetryExceptionId.toString(),
        );

      return {
        type: CodeTaskOriginType.Exception,
        label: exception
          ? CodeTaskOrigin.shorten(CodeTaskOrigin.describeException(exception))
          : "",
        recordId: run.triggeredByTelemetryExceptionId.toString(),
      };
    }

    if (run.triggeredByIncidentId) {
      const incident: Incident | undefined = data.subjects.incidents.get(
        run.triggeredByIncidentId.toString(),
      );

      return {
        type: CodeTaskOriginType.Incident,
        label: incident
          ? CodeTaskOrigin.shorten(
              CodeTaskOrigin.numbered(
                incident.incidentNumberWithPrefix,
                incident.incidentNumber,
                incident.title,
              ),
            )
          : "",
        recordId: run.triggeredByIncidentId.toString(),
      };
    }

    if (run.triggeredByAlertId) {
      const alert: Alert | undefined = data.subjects.alerts.get(
        run.triggeredByAlertId.toString(),
      );

      return {
        type: CodeTaskOriginType.Alert,
        label: alert
          ? CodeTaskOrigin.shorten(
              CodeTaskOrigin.numbered(
                alert.alertNumberWithPrefix,
                alert.alertNumber,
                alert.title,
              ),
            )
          : "",
        recordId: run.triggeredByAlertId.toString(),
      };
    }

    /*
     * The fix of a group of Data Security issues' cause (#10370): the
     * cause names it, and the group is where its issues are.
     */
    const infrastructureFix: InfrastructureFixTaskContext | null =
      getInfrastructureFixTaskContext(data.taskContext?.infrastructureFix);

    if (infrastructureFix) {
      return {
        type: CodeTaskOriginType.DataSecurityIssueGroup,
        label: CodeTaskOrigin.shorten(
          infrastructureFix.cause || infrastructureFix.title,
        ),
        recordId: infrastructureFix.groupId,
      };
    }

    /*
     * A service's telemetry leaks, fixed in its code (#10367): the service
     * names it, and it opens the riskiest of the issues it fixes - the
     * first it lists.
     */
    const telemetryLeakFix: TelemetryLeakFixTaskContext | null =
      getTelemetryLeakFixTaskContext(data.taskContext?.telemetryLeakFix);

    if (telemetryLeakFix) {
      const firstIssueId: string =
        telemetryLeakFix.issues[0]?.issueId ||
        telemetryLeakFix.leaks[0]?.issueId ||
        "";

      return {
        type: CodeTaskOriginType.DataSecurityTelemetryLeaks,
        label: CodeTaskOrigin.shorten(
          telemetryLeakFix.serviceName || telemetryLeakFix.title,
        ),
        ...(ObjectID.isValidUUID(firstIssueId)
          ? { recordId: firstIssueId }
          : {}),
      };
    }

    const costOptimizationFix: CostOptimizationFixTaskContext | null =
      getCostOptimizationFixTaskContext(data.taskContext?.costOptimizationFix);

    if (costOptimizationFix) {
      if (
        costOptimizationFix.serviceId &&
        ObjectID.isValidUUID(costOptimizationFix.serviceId)
      ) {
        return {
          type: CodeTaskOriginType.Service,
          label: CodeTaskOrigin.shorten(
            costOptimizationFix.serviceName ||
              costOptimizationFix.resourceName ||
              costOptimizationFix.title,
          ),
          recordId: costOptimizationFix.serviceId,
        };
      }

      return {
        type: CodeTaskOriginType.Unknown,
        label: CodeTaskOrigin.shorten(
          costOptimizationFix.title || costOptimizationFix.resourceName,
        ),
      };
    }

    const llmQualityFix: LlmQualityFixTaskContext | null =
      getLlmQualityFixTaskContext(data.taskContext?.llmQualityFix);

    if (llmQualityFix) {
      if (
        llmQualityFix.serviceId &&
        ObjectID.isValidUUID(llmQualityFix.serviceId)
      ) {
        return {
          type: CodeTaskOriginType.Service,
          label: CodeTaskOrigin.shorten(
            llmQualityFix.serviceName ||
              llmQualityFix.model ||
              llmQualityFix.title,
          ),
          recordId: llmQualityFix.serviceId,
        };
      }

      return {
        type: CodeTaskOriginType.Unknown,
        label: CodeTaskOrigin.shorten(
          llmQualityFix.title ||
            llmQualityFix.serviceName ||
            llmQualityFix.model ||
            "AI quality fix",
        ),
      };
    }

    if (data.taskContext?.traceId) {
      return {
        type: CodeTaskOriginType.Trace,
        label: CodeTaskOrigin.shorten(
          data.taskContext.serviceName || data.taskContext.traceId,
        ),
        recordId: data.taskContext.traceId,
      };
    }

    if (data.taskContext?.telemetryServiceId) {
      return {
        type: CodeTaskOriginType.Service,
        label: CodeTaskOrigin.shorten(data.taskContext.serviceName || ""),
        recordId: data.taskContext.telemetryServiceId,
      };
    }

    if (run.triggeredByAiInsightId) {
      const insight: AIInsight | undefined = data.subjects.insights?.get(
        run.triggeredByAiInsightId.toString(),
      );

      return {
        type: CodeTaskOriginType.Insight,
        label: "",
        recordId: run.triggeredByAiInsightId.toString(),
        ...(insight?.insightType
          ? { insightType: insight.insightType.toString() }
          : {}),
      };
    }

    return { type: CodeTaskOriginType.Unknown, label: "" };
  }

  /*
   * Whether the run's origin is named in its task context, so a list must
   * read that context to describe it.
   */
  // The security case a fix was asked from, as its origin names it.
  private static describeSecurityCase(
    run: AIRun,
    subjects: CodeTaskOriginSubjects,
  ): CodeTaskOriginJSON {
    const securityCase: SecurityCase | undefined = subjects.securityCases?.get(
      run.triggeredBySecurityCaseId!.toString(),
    );

    return {
      type: CodeTaskOriginType.SecurityCase,
      label: securityCase
        ? CodeTaskOrigin.shorten(
            CodeTaskOrigin.numbered(
              securityCase.caseNumberWithPrefix,
              securityCase.caseNumber,
              securityCase.title,
            ),
          )
        : "",
      recordId: run.triggeredBySecurityCaseId!.toString(),
    };
  }

  public static needsTaskContext(run: AIRun): boolean {
    if (
      run.triggeredByTelemetryExceptionId ||
      run.triggeredByIncidentId ||
      run.triggeredByAlertId ||
      CodeTaskOrigin.isFixOfSecurityCase(run)
    ) {
      return false;
    }

    return !CodeFixTaskTypeHelper.isCodeRequest(run.codeFixTaskType);
  }

  public static describeException(exception: TelemetryException): string {
    const message: string = sanitizeExceptionMessage(exception.message || "");
    const exceptionType: string = exception.exceptionType || "";

    if (exceptionType && message) {
      return `${exceptionType}: ${message}`;
    }

    return exceptionType || message;
  }

  private static numbered(
    withPrefix: string | undefined,
    plain: number | undefined,
    title: string | undefined,
  ): string {
    const handle: string =
      withPrefix || (plain !== undefined && plain !== null ? `#${plain}` : "");

    if (!handle) {
      return title || "";
    }

    return title ? `${handle}: ${title}` : handle;
  }

  private static shorten(text: string): string {
    const oneLine: string = text.split(/\s+/).join(" ").trim();

    return oneLine.length > LABEL_LENGTH
      ? `${oneLine.substring(0, LABEL_LENGTH - 1).trimEnd()}…`
      : oneLine;
  }

  /*
   * What the reader may read of a list: a table they may not read at all
   * (no read permission, a plan below it) names nothing, rather than
   * failing the page.
   */
  private static async readable<T>(read: Promise<Array<T>>): Promise<Array<T>> {
    try {
      return await read;
    } catch {
      return [];
    }
  }

  private static byId<T extends { id?: ObjectID | null }>(
    items: Array<T>,
  ): Map<string, T> {
    const map: Map<string, T> = new Map<string, T>();

    for (const item of items) {
      if (item.id) {
        map.set(item.id.toString(), item);
      }
    }

    return map;
  }
}
