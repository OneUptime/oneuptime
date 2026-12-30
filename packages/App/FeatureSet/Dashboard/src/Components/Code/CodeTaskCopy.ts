import PageMap from "../../Utils/PageMap";
import { CodeRepositorySetting } from "Common/Types/CodeRepository/CodeRepositorySetting";
import CodeFixTaskType from "Common/Types/AI/CodeFixTaskType";
import {
  CodeTaskBlockerType,
  CodeTaskContextType,
  CodeTaskFileStatus,
  CodeTaskOriginType,
  CodeTaskState,
  CodeTaskStepKind,
} from "Common/Types/AI/CodeTask";
import IconProp from "Common/Types/Icon/IconProp";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * The words, marks and colours the Code pages use for tasks, in one place:
 * a task's state, its recipe, what started it, a step the AI took, the
 * context a person can add, and what to do about whatever stops AI working.
 * English keys (translationKey), translated where they are drawn. React-
 * free, so App's tests can read it.
 */

export interface CodeTaskStateCopy {
  label: string;
  // The badge: text and background, light and dark (Theme.css remaps them).
  badgeClassName: string;
  // The dot or mark beside a task in a list.
  dotClassName: string;
  icon: IconProp;
  // The colour of the state's mark in a list (CodeTaskStateMark).
  markClassName: string;
  /*
   * Whether a list row says the state in words too: the states that ask
   * something of the reader or are still moving. Done and Stopped are said
   * by their mark alone (and its label, for screen readers).
   */
  isSaidInRow: boolean;
}

/*
 * "Working…", not "Working": the Dashboard's "Working" is a monitor that
 * works (German "Funktioniert"), and the AI at work is something else.
 */
export const CODE_TASK_STATE_COPY: Record<CodeTaskState, CodeTaskStateCopy> = {
  [CodeTaskState.Working]: {
    label: translationKey("Working…"),
    badgeClassName: "bg-indigo-50 text-indigo-700 ring-indigo-600/20",
    dotClassName: "bg-indigo-500",
    icon: IconProp.Spinner,
    markClassName: "text-indigo-500",
    isSaidInRow: true,
  },
  [CodeTaskState.WaitingForYou]: {
    label: translationKey("Waiting for you"),
    badgeClassName: "bg-amber-50 text-amber-800 ring-amber-600/20",
    dotClassName: "bg-amber-500",
    icon: IconProp.ChatBubbleLeft,
    markClassName: "text-amber-500",
    isSaidInRow: true,
  },
  [CodeTaskState.Done]: {
    label: translationKey("Done"),
    badgeClassName: "bg-emerald-50 text-emerald-700 ring-emerald-600/20",
    dotClassName: "bg-emerald-500",
    icon: IconProp.CheckCircle,
    markClassName: "text-emerald-500",
    isSaidInRow: false,
  },
  [CodeTaskState.Failed]: {
    label: translationKey("Failed"),
    badgeClassName: "bg-red-50 text-red-700 ring-red-600/20",
    dotClassName: "bg-red-500",
    icon: IconProp.ExclaimationCircle,
    markClassName: "text-red-500",
    isSaidInRow: true,
  },
  [CodeTaskState.Stopped]: {
    label: translationKey("Stopped"),
    badgeClassName: "bg-gray-100 text-gray-600 ring-gray-500/20",
    dotClassName: "bg-gray-400",
    icon: IconProp.StopCircle,
    markClassName: "text-gray-400",
    isSaidInRow: false,
  },
};

// The colour a row says its state in, when it says it in words.
export const CODE_TASK_STATE_TEXT_CLASS_NAMES: Record<CodeTaskState, string> = {
  [CodeTaskState.Working]: "text-indigo-600",
  [CodeTaskState.WaitingForYou]: "text-amber-600",
  [CodeTaskState.Done]: "text-emerald-600",
  [CodeTaskState.Failed]: "text-red-600",
  [CodeTaskState.Stopped]: "text-gray-500",
};

// What a queued task says, instead of "Working": nobody has picked it up.
export const QUEUED_LABEL: string = translationKey("Queued");

/*
 * What a task's recipe is called, for a task nobody asked for in Code. A
 * request needs no label: its title is what was asked.
 */
export const CODE_TASK_RECIPE_LABELS: Record<string, string> = {
  [CodeFixTaskType.FixException]: translationKey("Fix Exception"),
  [CodeFixTaskType.WriteRegressionTest]: translationKey("Regression Test"),
  [CodeFixTaskType.ImproveExceptionHandling]: translationKey(
    "Improve Error Handling",
  ),
  [CodeFixTaskType.ImproveInstrumentation]: translationKey(
    "Improve Instrumentation",
  ),
  [CodeFixTaskType.ImproveLogging]: translationKey("Improve Logging"),
  [CodeFixTaskType.ImproveTracing]: translationKey("Improve Tracing"),
  [CodeFixTaskType.FixPerformance]: translationKey("Fix Performance"),
  [CodeFixTaskType.FixFromIncident]: translationKey("Fix from Incident"),
  [CodeFixTaskType.GitHubIssueFix]: translationKey("Fix GitHub Issue"),
  [CodeFixTaskType.GitHubPullRequestRevision]: translationKey(
    "Revise GitHub Pull Request",
  ),
  [CodeFixTaskType.GitHubPullRequestReview]: translationKey(
    "Review GitHub Pull Request",
  ),
  [CodeFixTaskType.GitHubPullRequestProductionReview]:
    translationKey("Production Review"),
  [CodeFixTaskType.CodeRequest]: translationKey("Request"),
  [CodeFixTaskType.FixInfrastructureCode]: translationKey(
    "Fix Infrastructure Code",
  ),
  // A service's telemetry leaks, fixed in its code (#10367).
  [CodeFixTaskType.FixSensitiveDataInTelemetry]: translationKey(
    "Fix Sensitive Data in Telemetry",
  ),
  // A frontend RUM UX regression fix (#13208).
  [CodeFixTaskType.FixRumUx]: translationKey("Fix UX Regression"),
  // FinOps-to-Code right-sizing pull request (#13211).
  [CodeFixTaskType.FixCostOptimization]: translationKey(
    "Optimize Infrastructure Cost",
  ),
  // Self-improving AI app golden-eval & prompt/tool/routing fix (#13210).
  [CodeFixTaskType.FixLlmQuality]: translationKey(
    "Fix AI Quality and Eval Regression",
  ),
};

export function getRecipeLabel(recipe: string | undefined): string {
  return (
    CODE_TASK_RECIPE_LABELS[recipe || CodeFixTaskType.FixException] ||
    recipe ||
    ""
  );
}

/*
 * How the conversation says a task OneUptime started began. `{{label}}` is
 * the record's own name (an exception's message, "#42: Checkout is down").
 */
export const CODE_TASK_ORIGIN_SENTENCES: Record<CodeTaskOriginType, string> = {
  [CodeTaskOriginType.Request]: translationKey("{{label}} asked"),
  [CodeTaskOriginType.Exception]: translationKey(
    "OneUptime started this task from an exception: {{label}}",
  ),
  [CodeTaskOriginType.Incident]: translationKey(
    "OneUptime started this task from incident {{label}}",
  ),
  [CodeTaskOriginType.Alert]: translationKey(
    "OneUptime started this task from alert {{label}}",
  ),
  [CodeTaskOriginType.Trace]: translationKey(
    "OneUptime started this task from a slow trace in {{label}}",
  ),
  [CodeTaskOriginType.Service]: translationKey(
    "OneUptime started this task for the service {{label}}",
  ),
  /*
   * A request OneUptime wrote itself from a problem it found - slow code in
   * a service's profiles: the finding's own title, linked to it.
   */
  [CodeTaskOriginType.Insight]: translationKey(
    "OneUptime started this task from an AI insight: {{label}}",
  ),
  [CodeTaskOriginType.GitHubIssue]: translationKey(
    "Started from GitHub issue {{label}}",
  ),
  [CodeTaskOriginType.GitHubPullRequest]: translationKey(
    "Started from GitHub pull request {{label}}",
  ),
  // A production review of a GitLab merge request ("!12").
  [CodeTaskOriginType.GitLabMergeRequest]: translationKey(
    "Started from GitLab merge request {{label}}",
  ),
  // A production review of a Forgejo or Gitea pull request ("#12").
  [CodeTaskOriginType.CodeHostPullRequest]: translationKey(
    "Started from pull request {{label}}",
  ),
  // A fix Fix With AI asked for from a security case's playbook (#10347).
  [CodeTaskOriginType.SecurityCase]: translationKey(
    "OneUptime started this task from security case {{label}}",
  ),
  // The fix of Data Security issues one mistake made (#10370): their cause.
  [CodeTaskOriginType.DataSecurityIssueGroup]: translationKey(
    "Started to fix the cause of Data Security issues: {{label}}",
  ),
  // A service's telemetry leaks, fixed in its code (#10367): the service.
  [CodeTaskOriginType.DataSecurityTelemetryLeaks]: translationKey(
    "Started to stop {{label}} writing sensitive data to its telemetry",
  ),
  [CodeTaskOriginType.Unknown]: translationKey("OneUptime started this task"),
};

/*
 * What kind of thing started a task, over its name in the task's Details
 * ("Exception", then "TypeError: x is undefined"). Empty for a person's
 * request and for an origin OneUptime cannot name: Details then says
 * nothing of where it started.
 */
export const CODE_TASK_ORIGIN_KINDS: Record<CodeTaskOriginType, string> = {
  [CodeTaskOriginType.Request]: "",
  [CodeTaskOriginType.Exception]: translationKey("Exception"),
  [CodeTaskOriginType.Incident]: translationKey("Incident"),
  [CodeTaskOriginType.Alert]: translationKey("Alert"),
  [CodeTaskOriginType.Trace]: translationKey("Slow Trace"),
  [CodeTaskOriginType.Service]: translationKey("Service"),
  [CodeTaskOriginType.Insight]: translationKey("AI Insight"),
  [CodeTaskOriginType.GitHubIssue]: translationKey("GitHub Issue"),
  [CodeTaskOriginType.GitHubPullRequest]: translationKey("GitHub Pull Request"),
  [CodeTaskOriginType.GitLabMergeRequest]: translationKey(
    "GitLab Merge Request",
  ),
  [CodeTaskOriginType.CodeHostPullRequest]: translationKey("Pull Request"),
  [CodeTaskOriginType.SecurityCase]: translationKey("Security Case"),
  [CodeTaskOriginType.DataSecurityIssueGroup]: translationKey(
    "Data Security Issues",
  ),
  [CodeTaskOriginType.DataSecurityTelemetryLeaks]: translationKey(
    "Data Security Issues",
  ),
  [CodeTaskOriginType.Unknown]: "",
};

/*
 * Who asked, in a list row's meta line. A task OneUptime started is named
 * by its kind there ("Fix Exception"); its title already names the record.
 */
export const CODE_TASK_ASKED_BY: string = translationKey("Asked by {{name}}");

// A request OneUptime wrote itself, in a list row's meta line.
export const CODE_TASK_STARTED_BY_ONEUPTIME: string = translationKey(
  "Started by OneUptime",
);

// A step the AI took, as the conversation words it.
export const CODE_TASK_STEP_SENTENCES: Record<CodeTaskStepKind, string> = {
  [CodeTaskStepKind.Read]: translationKey("Read {{subject}}"),
  [CodeTaskStepKind.Edited]: translationKey("Edited {{subject}}"),
  [CodeTaskStepKind.Listed]: translationKey("Looked in {{subject}}"),
  [CodeTaskStepKind.Searched]: translationKey("Searched for {{subject}}"),
  [CodeTaskStepKind.Ran]: translationKey("Ran {{subject}}"),
  [CodeTaskStepKind.PullRequest]: translationKey("{{subject}}"),
  [CodeTaskStepKind.Note]: translationKey("{{subject}}"),
};

export const CODE_TASK_STEP_ICONS: Record<CodeTaskStepKind, IconProp> = {
  [CodeTaskStepKind.Read]: IconProp.DocumentText,
  [CodeTaskStepKind.Edited]: IconProp.PencilSquare,
  [CodeTaskStepKind.Listed]: IconProp.Folder,
  [CodeTaskStepKind.Searched]: IconProp.MagnifyingGlass,
  [CodeTaskStepKind.Ran]: IconProp.CommandLine,
  [CodeTaskStepKind.PullRequest]: IconProp.GitHub,
  [CodeTaskStepKind.Note]: IconProp.Circle,
};

export interface CodeTaskContextKindCopy {
  label: string;
  // The title of the dialog that adds one.
  addTitle: string;
  icon: IconProp;
  // Whether it is read from OneUptime (shown under that heading).
  isRecord: boolean;
}

// What a person can add to a request, in the order the menu lists it.
export const CODE_TASK_CONTEXT_KINDS: Record<
  CodeTaskContextType,
  CodeTaskContextKindCopy
> = {
  [CodeTaskContextType.File]: {
    label: translationKey("File or folder"),
    addTitle: translationKey("Add a file or folder"),
    icon: IconProp.DocumentText,
    isRecord: false,
  },
  [CodeTaskContextType.Note]: {
    label: translationKey("Note"),
    addTitle: translationKey("Add a note"),
    icon: IconProp.ChatBubbleLeft,
    isRecord: false,
  },
  [CodeTaskContextType.Link]: {
    label: translationKey("Link"),
    addTitle: translationKey("Add a link"),
    icon: IconProp.Link,
    isRecord: false,
  },
  [CodeTaskContextType.Incident]: {
    label: translationKey("Incident"),
    addTitle: translationKey("Add an incident"),
    icon: IconProp.Alert,
    isRecord: true,
  },
  [CodeTaskContextType.Alert]: {
    label: translationKey("Alert"),
    addTitle: translationKey("Add an alert"),
    icon: IconProp.BellRinging,
    isRecord: true,
  },
  [CodeTaskContextType.Exception]: {
    label: translationKey("Exception"),
    addTitle: translationKey("Add an exception"),
    icon: IconProp.Bug,
    isRecord: true,
  },
  [CodeTaskContextType.Monitor]: {
    label: translationKey("Monitor"),
    addTitle: translationKey("Add a monitor"),
    icon: IconProp.Heartbeat,
    isRecord: true,
  },
  [CodeTaskContextType.Trace]: {
    label: translationKey("Trace"),
    addTitle: translationKey("Add a trace"),
    icon: IconProp.Waterfall,
    isRecord: true,
  },
  [CodeTaskContextType.Logs]: {
    label: translationKey("Logs"),
    addTitle: translationKey("Add logs"),
    icon: IconProp.Logs,
    isRecord: true,
  },
  /*
   * "Performance profile", not "Profile": the locales word "Profile" as a
   * person's profile (User Settings), which a CPU profile is not.
   */
  [CodeTaskContextType.Profile]: {
    label: translationKey("Performance profile"),
    addTitle: translationKey("Add a performance profile"),
    icon: IconProp.Fire,
    isRecord: true,
  },
};

export const CODE_TASK_CONTEXT_MENU_ORDER: Array<CodeTaskContextType> = [
  CodeTaskContextType.File,
  CodeTaskContextType.Note,
  CodeTaskContextType.Link,
  CodeTaskContextType.Incident,
  CodeTaskContextType.Alert,
  CodeTaskContextType.Exception,
  CodeTaskContextType.Monitor,
  CodeTaskContextType.Trace,
  CodeTaskContextType.Logs,
  CodeTaskContextType.Profile,
];

// A profile's chip, before and after it is sent.
export const CODE_TASK_PROFILE_CHIP_LABEL: string = translationKey(
  "Profile of {{function}}",
);

// The record a context chip opens, by its kind.
export const CODE_TASK_CONTEXT_RECORD_PAGES: Partial<
  Record<CodeTaskContextType, PageMap>
> = {
  [CodeTaskContextType.Incident]: PageMap.INCIDENT_VIEW,
  [CodeTaskContextType.Alert]: PageMap.ALERT_VIEW,
  [CodeTaskContextType.Exception]: PageMap.EXCEPTIONS_VIEW,
  [CodeTaskContextType.Monitor]: PageMap.MONITOR_VIEW,
};

// A file's change, as a letter (the way git and editors mark them).
export const CODE_TASK_FILE_STATUS_MARKS: Record<CodeTaskFileStatus, string> = {
  [CodeTaskFileStatus.Added]: "A",
  [CodeTaskFileStatus.Modified]: "M",
  [CodeTaskFileStatus.Deleted]: "D",
  [CodeTaskFileStatus.Renamed]: "R",
};

export const CODE_TASK_FILE_STATUS_LABELS: Record<CodeTaskFileStatus, string> =
  {
    [CodeTaskFileStatus.Added]: translationKey("Added"),
    [CodeTaskFileStatus.Modified]: translationKey("Modified"),
    [CodeTaskFileStatus.Deleted]: translationKey("Deleted"),
    [CodeTaskFileStatus.Renamed]: translationKey("Renamed"),
  };

/*
 * What stops AI working in a repository, in the reader's language. The
 * server says the same in English when it refuses (CodeTaskGate); a limit
 * that names numbers and a time is said in the server's words, since only
 * it knows them.
 */
export const CODE_TASK_BLOCKER_SENTENCES: Partial<
  Record<CodeTaskBlockerType, string>
> = {
  [CodeTaskBlockerType.NoPermission]: translationKey(
    "You can read this repository's tasks. Asking AI to work in it takes permission to edit the repository - ask a Project Admin for it.",
  ),
  [CodeTaskBlockerType.PlanRequired]: translationKey(
    "AI in Code needs the Growth plan or above.",
  ),
  [CodeTaskBlockerType.SubscriptionUnpaid]: translationKey(
    "This project's subscription is unpaid, so AI cannot run.",
  ),
  [CodeTaskBlockerType.AiDisabled]: translationKey(
    "AI is turned off for this project.",
  ),
  [CodeTaskBlockerType.RepositoryNotConnected]: translationKey(
    "AI can only work in a GitHub repository connected through the GitHub App, and this one is not connected.",
  ),
  [CodeTaskBlockerType.RepositoryTokenRefused]: translationKey(
    "This repository's Git server refused its access token, so AI cannot work in it. It may have expired: replace it in the repository's settings.",
  ),
  [CodeTaskBlockerType.RepositoryNeedsOwnRunner]: translationKey(
    "This repository's Git server is on a network OneUptime does not reach, so a global Runner cannot work in it. Pick one of your own Runners on that network.",
  ),
  [CodeTaskBlockerType.RepositoryTokenNeedsOwnRunner]: translationKey(
    "AI works in a Forgejo, Gitea or Git repository on one of your own Runners: its access token is never handed to a global Runner. Pick one of your Runners.",
  ),
  [CodeTaskBlockerType.NoLlmProvider]: translationKey(
    "AI needs an LLM provider for this project.",
  ),
  [CodeTaskBlockerType.NoAiCredits]: translationKey(
    "This project's AI credits are used up.",
  ),
  [CodeTaskBlockerType.NoAgent]: translationKey(
    "No global Runner is online to work in this repository. Pick one of your Runners for it, or try again once the global Runner is back.",
  ),
  [CodeTaskBlockerType.RunnerNotOnline]: translationKey(
    "The Runner this repository picks is not online. Check that its container is running, or pick another Runner.",
  ),
  [CodeTaskBlockerType.GlobalRunnersOff]: translationKey(
    "This project does not use global Runners, so this repository needs one of your Runners.",
  ),
  [CodeTaskBlockerType.GlobalRunnersTakeNoCodeFixes]: translationKey(
    "No global Runner online takes AI code fixes, so none can work in this repository. Pick one of your Runners for it, or ask your OneUptime administrator to let a global Runner take them.",
  ),
  /*
   * {{setting}} is the setting itself (RUNNER_CODE_FIXES_OFF_SETTING), drawn
   * as code: CodeBlockerNotice fills it in.
   */
  [CodeTaskBlockerType.RunnerTakesNoCodeFixes]: translationKey(
    "The Runner this repository works on does not take AI code fixes: {{setting}} is set on its host. Remove that setting and restart the Runner, or pick another Runner.",
  ),
};

/*
 * RepositoryNotConnected for a repository that is not on GitHub (GitLab,
 * Forgejo, Gitea, a Git server): its connection is gone, and the GitHub
 * App has nothing to do with it.
 */
export const CODE_TASK_REPOSITORY_CONNECTION_GONE: string = translationKey(
  "This repository is no longer connected to its Git server, so AI cannot work in it. Connect it again from Code's Repositories.",
);

/*
 * What a GitLab repository on the Global Runner is told when GitLab did not
 * let OneUptime make the short-lived token a fix pushes with
 * (RepositoryTokenNeedsOwnRunner for GitLab): the same sentence as the one
 * under its Runner picker.
 */
export const CODE_TASK_GITLAB_TOKEN_NOT_MINTED: string = translationKey(
  "GitLab did not let OneUptime make a short-lived token for this repository, so AI works in it on one of your own Runners. Give its connection a Maintainer's token with the api scope, or pick one of your Runners.",
);

// The fix that goes with it: Repositories, where any host connects.
export const CODE_TASK_CONNECT_REPOSITORIES: string = translationKey(
  "Connect repositories",
);

/*
 * RunnerNotOnline when the server names the Runner (CodeTaskBlocker
 * .runnerName): which one to check, said in the sentence above's words.
 * {{runner}} is the Runner's own name, drawn in bold.
 */
export const CODE_TASK_RUNNER_NOT_ONLINE_NAMED: string = translationKey(
  "The Runner this repository picks, {{runner}}, is not online. Check that its container is running, or pick another Runner.",
);

/*
 * RunnerTakesNoCodeFixes when the server names the Runner: which one takes
 * no AI code fixes, in the sentence above's words - {{runner}} its name in
 * bold, {{setting}} the setting as code.
 */
export const CODE_TASK_RUNNER_TAKES_NO_CODE_FIXES_NAMED: string =
  translationKey(
    "The Runner this repository works on, {{runner}}, does not take AI code fixes: {{setting}} is set on its host. Remove that setting and restart the Runner, or pick another Runner.",
  );

/*
 * The blockers whose sentence names the setting that turns a Runner's AI
 * code fixes off, as a {{setting}} drawn as code.
 */
export const CODE_TASK_BLOCKERS_NAMING_THE_SETTING: ReadonlyArray<CodeTaskBlockerType> =
  [CodeTaskBlockerType.RunnerTakesNoCodeFixes];

/*
 * What fixes each thing that stops AI working in a repository: the page and
 * the words on its link. No link where there is nothing the reader can open
 * (a permission they have to ask for, a limit that resets at midnight). AI
 * credits are not here: only a project owner or someone with Manage Billing
 * may add them, so CodeBlockerNotice asks first and links AI Credits only
 * for them (CODE_TASK_ADD_AI_CREDITS), telling everyone else who can. It
 * asks the same before linking the AI switch, LLM providers and the
 * repository's Runner setting (CODE_TASK_BLOCKER_WHO_CAN_FIX).
 *
 * What fixes a missing Runner is the repository's own Runner setting, in its
 * settings in Code: the link opens them at it (CodeBlockerNotice fills in
 * the repository), with More settings, where it is, open.
 */
export interface CodeTaskBlockerFix {
  pageMap: PageMap;
  title: string;
  /*
   * The setting the link lands on, on a repository's settings page
   * (CodeRepositorySetting, the place after the address's "#").
   */
  setting?: CodeRepositorySetting | undefined;
}

// The words on the AI Credits link, for someone who may add AI credits.
export const CODE_TASK_ADD_AI_CREDITS: string =
  translationKey("Add AI credits");

export const CODE_TASK_BLOCKER_FIXES: Partial<
  Record<CodeTaskBlockerType, CodeTaskBlockerFix>
> = {
  [CodeTaskBlockerType.PlanRequired]: {
    pageMap: PageMap.SETTINGS_BILLING,
    title: translationKey("Upgrade the plan"),
  },
  [CodeTaskBlockerType.SubscriptionUnpaid]: {
    pageMap: PageMap.SETTINGS_BILLING,
    title: translationKey("Update billing"),
  },
  [CodeTaskBlockerType.AiDisabled]: {
    pageMap: PageMap.SETTINGS_AI_FEATURES,
    title: translationKey("Turn AI on"),
  },
  // Repositories, where GitHub is connected (Code's first page connects it in place).
  [CodeTaskBlockerType.RepositoryNotConnected]: {
    pageMap: PageMap.CODE_REPOSITORIES,
    title: translationKey("Connect GitHub"),
  },
  /*
   * The repository's settings, whose Repository Details - on top, never
   * folded - say how it connects, with Replace access token.
   */
  [CodeTaskBlockerType.RepositoryTokenRefused]: {
    pageMap: PageMap.CODE_REPOSITORY_VIEW_SETTINGS,
    title: translationKey("Replace access token"),
  },
  [CodeTaskBlockerType.RepositoryNeedsOwnRunner]: {
    pageMap: PageMap.CODE_REPOSITORY_VIEW_SETTINGS,
    title: translationKey("Pick a Runner"),
    setting: CodeRepositorySetting.Runner,
  },
  [CodeTaskBlockerType.RepositoryTokenNeedsOwnRunner]: {
    pageMap: PageMap.CODE_REPOSITORY_VIEW_SETTINGS,
    title: translationKey("Pick a Runner"),
    setting: CodeRepositorySetting.Runner,
  },
  [CodeTaskBlockerType.NoLlmProvider]: {
    pageMap: PageMap.SETTINGS_AI_LLM_PROVIDERS,
    title: translationKey("Add an LLM provider"),
  },
  [CodeTaskBlockerType.NoAgent]: {
    pageMap: PageMap.CODE_REPOSITORY_VIEW_SETTINGS,
    title: translationKey("Pick a Runner"),
    setting: CodeRepositorySetting.Runner,
  },
  [CodeTaskBlockerType.RunnerNotOnline]: {
    pageMap: PageMap.CODE_REPOSITORY_VIEW_SETTINGS,
    title: translationKey("Pick a Runner"),
    setting: CodeRepositorySetting.Runner,
  },
  [CodeTaskBlockerType.GlobalRunnersOff]: {
    pageMap: PageMap.CODE_REPOSITORY_VIEW_SETTINGS,
    title: translationKey("Pick a Runner"),
    setting: CodeRepositorySetting.Runner,
  },
  /*
   * Picking one of the project's own Runners is the fix in the project's
   * hands: the global Runners are their administrator's, and a Runner's
   * host setting is on that host.
   */
  [CodeTaskBlockerType.GlobalRunnersTakeNoCodeFixes]: {
    pageMap: PageMap.CODE_REPOSITORY_VIEW_SETTINGS,
    title: translationKey("Pick a Runner"),
    setting: CodeRepositorySetting.Runner,
  },
  [CodeTaskBlockerType.RunnerTakesNoCodeFixes]: {
    pageMap: PageMap.CODE_REPOSITORY_VIEW_SETTINGS,
    title: translationKey("Pick a Runner"),
    setting: CodeRepositorySetting.Runner,
  },
};

// The fixes that open the repository's own settings, which need its id.
export const CODE_TASK_REPOSITORY_SETTINGS_FIXES: Array<CodeTaskBlockerType> = [
  CodeTaskBlockerType.RepositoryTokenRefused,
  CodeTaskBlockerType.RepositoryNeedsOwnRunner,
  CodeTaskBlockerType.RepositoryTokenNeedsOwnRunner,
  CodeTaskBlockerType.NoAgent,
  CodeTaskBlockerType.RunnerNotOnline,
  CodeTaskBlockerType.GlobalRunnersOff,
  CodeTaskBlockerType.GlobalRunnersTakeNoCodeFixes,
  CodeTaskBlockerType.RunnerTakesNoCodeFixes,
];

/*
 * What someone who may not make a blocker's fix reads instead of its link:
 * who can, and where (CodeBlockerNotice asks who may). AI credits say it
 * with WHO_CAN_ADD_AI_CREDITS, as the AI Credits page does.
 */
export const CODE_TASK_BLOCKER_WHO_CAN_FIX: Partial<
  Record<CodeTaskBlockerType, string>
> = {
  [CodeTaskBlockerType.AiDisabled]: translationKey(
    "A Project Owner or someone with Manage Billing can turn AI on in Project Settings → AI → AI Features.",
  ),
  [CodeTaskBlockerType.NoLlmProvider]: translationKey(
    "A Project Admin can add an LLM provider in Project Settings → AI → LLM Providers.",
  ),
  [CodeTaskBlockerType.RepositoryTokenRefused]: translationKey(
    "A Project Admin can replace the access token in this repository's settings.",
  ),
  [CodeTaskBlockerType.RepositoryNeedsOwnRunner]: translationKey(
    "A Project Admin can pick this repository's Runner in its settings.",
  ),
  [CodeTaskBlockerType.RepositoryTokenNeedsOwnRunner]: translationKey(
    "A Project Admin can pick this repository's Runner in its settings.",
  ),
  [CodeTaskBlockerType.NoAgent]: translationKey(
    "A Project Admin can pick this repository's Runner in its settings.",
  ),
  [CodeTaskBlockerType.RunnerNotOnline]: translationKey(
    "A Project Admin can pick this repository's Runner in its settings.",
  ),
  [CodeTaskBlockerType.GlobalRunnersOff]: translationKey(
    "A Project Admin can pick this repository's Runner in its settings.",
  ),
  [CodeTaskBlockerType.GlobalRunnersTakeNoCodeFixes]: translationKey(
    "A Project Admin can pick this repository's Runner in its settings.",
  ),
  [CodeTaskBlockerType.RunnerTakesNoCodeFixes]: translationKey(
    "A Project Admin can pick this repository's Runner in its settings.",
  ),
};

/*
 * What the Add context dialog says when a piece of context breaks the
 * shared rules (CodeTaskContextInputUtil, which the server reads it with
 * too). The rules write in English; these are the refusals a person can
 * reach from the dialog - an empty field cannot be added and every input is
 * capped at its limit - kept as keys so the dialog's alert draws them in the
 * reader's language. A test holds them to the rules' own words.
 */
export const CODE_CONTEXT_REFUSALS: Array<string> = [
  translationKey("A path must stay inside the repository (no '..')."),
  translationKey("A path cannot hold control characters."),
  translationKey(
    "A link must be a full web address, starting with https:// or http://.",
  ),
  translationKey(
    "A trace ID is 32 (or 16) hexadecimal characters, as it appears on the trace's page.",
  ),
];

// What a failed turn says above its reason: plain words, not "turn".
export const CODE_TURN_FAILED: string = translationKey("AI could not finish.");

/*
 * A fix OneUptime started, asked again (#6509): it has no words of its
 * own, so its turn says who asked for it again.
 */
export const CODE_TASK_ASKED_AGAIN: string = translationKey(
  "{{name}} asked OneUptime AI to try again.",
);

/*
 * Why the server does not ask a task again (Types/AI/CodeTaskTryAgain):
 * drawn under Try again, in a list's Retry selected and on a fix's page,
 * each looked up in the reader's language (ErrorInSentence). Kept here as
 * keys, word for word as the server writes them - a test holds them to it.
 */
export const CODE_TASK_TRY_AGAIN_REFUSAL_KEYS: Array<string> = [
  translationKey("Only a turn that failed or was stopped can be tried again."),
  translationKey(
    "This turn was not asked for in Code, so it cannot be asked again. Reply with what you want AI to do instead.",
  ),
  translationKey(
    "OneUptime AI may already have pushed a branch or opened a pull request for this task, so it does not start it again: that could open a second one. Reply with what you want AI to do instead.",
  ),
  translationKey(
    "OneUptime AI is already working on another fix for the same problem. Wait for it to finish, then try again if you still need to.",
  ),
  translationKey(
    "This exception is resolved, so OneUptime AI does not fix it again. Unresolve it first, then try again.",
  ),
  translationKey(
    "This exception is archived, so OneUptime AI does not fix it again. Unarchive it first, then try again.",
  ),
  translationKey(
    "The exception this fix was for is gone, so OneUptime AI cannot fix it again.",
  ),
  translationKey(
    "This fix came from an investigation that is no longer the latest one. Start a fix from the latest investigation instead.",
  ),
];

/*
 * The request box's pickers (CodeRepositoryPicker, CodeBranchPicker): what
 * they are called, how they search, and what they say when there is
 * nothing to pick or the branches cannot be read.
 */
export const CODE_PICKER_COPY: {
  repositoryLabel: string;
  repositoryNone: string;
  repositorySearch: string;
  repositoryNoMatch: string;
  branchLabel: string;
  branchSearch: string;
  branchNoMatch: string;
  branchLoading: string;
  branchUnknownDefault: string;
  branchDefaultBadge: string;
  branchesUnreadable: string;
  branchesUnreadableAnyHost: string;
  branchesNotRead: string;
  branchesSearchToFindMore: string;
  repositoriesSearchToFindMore: string;
} = {
  repositoryLabel: translationKey("Repository"),
  repositoryNone: translationKey("Pick a repository"),
  repositorySearch: translationKey("Find a repository"),
  repositoryNoMatch: translationKey("No repository matches your search."),
  branchLabel: translationKey("Branch"),
  branchSearch: translationKey("Find a branch"),
  branchNoMatch: translationKey("No branch matches your search."),
  branchLoading: translationKey("Loading branches…"),
  // The repository's main branch, before its name is known.
  branchUnknownDefault: translationKey("Default branch"),
  branchDefaultBadge: translationKey("Default"),
  branchesUnreadable: translationKey(
    "OneUptime could not read this repository's branches from GitHub.",
  ),
  // The same, for a repository on GitLab, Forgejo, Gitea or a Git server.
  branchesUnreadableAnyHost: translationKey(
    "OneUptime could not read this repository's branches from its Git server.",
  ),
  /*
   * A Git server only the project's own Runner reaches: OneUptime never
   * reads its branches, so a task starts from its main branch.
   */
  branchesNotRead: translationKey(
    "OneUptime does not read this repository's branches: only your Runner reaches its Git server. A task starts from its main branch.",
  ),
  branchesSearchToFindMore: translationKey(
    "Type a branch's name to find one that is not listed.",
  ),
  /*
   * Under a picker's first repositories, when the project has more than it
   * lists: the server finds the rest by name (#10764).
   */
  repositoriesSearchToFindMore: translationKey(
    "Type a repository's name to find one that is not listed.",
  ),
};

/*
 * A picker's button, read out with what it holds: "Repository:
 * checkout-api", "Branch: main". Not a key of its own: both halves come
 * translated (the picker's name) or as written (the value), and the
 * extractor keeps no key without a word in it.
 */
export const CODE_PICKER_VALUE_LABEL: string = "{{label}}: {{value}}";

// What a task changed, for a screen reader: the "+23 −1" beside a task.
export const CODE_TASK_DIFF_STAT_LABEL: string = translationKey(
  "Lines added: {{additions}}, lines removed: {{deletions}}",
);

/*
 * What the request box says once it can send, under it: where AI works,
 * from the branch picked (CodeBranchPicker).
 */
export const CODE_TASK_START_FOOTER: string = translationKey(
  "AI works on a new branch and opens a pull request for you to review when it changes code. Nothing is merged on its own.",
);

/*
 * The same, for a Git repository: OneUptime opens no pull request there,
 * so the branch is pushed for the person to open one from.
 */
export const CODE_TASK_START_FOOTER_BRANCH_ONLY: string = translationKey(
  "AI works on a new branch and pushes it when it changes code, for you to open a pull request from. Nothing is merged on its own.",
);

/*
 * A project whose GitHub connection is gone, said once, in the empty list
 * of the repositories AI can work in - its repositories are folded under
 * Not connected, below it, not in sight.
 */
export const CODE_GITHUB_NOT_CONNECTED: string = translationKey(
  "GitHub is not connected to this project, so AI cannot work in its repositories. Connect GitHub again to use them.",
);

/*
 * What a person can ask AI in a repository with no tasks yet. Each fills
 * the request box; none is sent until they send it.
 */
export const CODE_TASK_EXAMPLE_REQUESTS: Array<string> = [
  translationKey("Explain how this repository is organized"),
  translationKey("Find the cause of the most frequent error and fix it"),
  translationKey("Add tests for the code that has none"),
  translationKey("Add structured logging to the request handlers"),
];
