import AIInsightType from "Common/Types/AI/AIInsightType";
import { AiRuleFix } from "Common/Types/AI/AiRule";
import { getInvestigationRuleWaitMinutes } from "Common/Types/AI/InvestigationRuleWait";
import {
  TELEMETRY_AI_LANES,
  TelemetryAiLane,
  TelemetryAiSwitchColumn,
} from "Common/Types/AI/TelemetryAi";
import {
  TelemetryAiLogKind,
  TelemetryAiLogState,
} from "Common/Types/AI/TelemetryAiActivity";
import IconProp from "Common/Types/Icon/IconProp";
import { RuleCriteriaSubject } from "Common/Types/Rules/RuleCriteriaSubject";
import ErrorClass from "Common/Types/Telemetry/ErrorClass";
import type { CardSelectOption } from "Common/UI/Components/CardSelect/CardSelect";
import {
  PluralTemplate,
  translatePlural,
  translateText,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import PageMap from "../../Utils/PageMap";
import {
  InvestigationRuleTiming,
  InvestigationRuleTimingCopy,
} from "../AISettings/InvestigationRuleTiming";
import {
  ProjectAiNoticeContext,
  ProjectAiSwitchDefinition,
} from "../AISettings/ProjectAiSettingsCopy";

/*
 * WHAT THE AI SECTION OF A TELEMETRY PRODUCT SAYS - the Profiler's first
 * (Common/Types/AI/TelemetryAi): its Insights, its Logs and its Settings,
 * each lane's words in one place, React-free so the pages, App's tests and
 * the offline browser suite read these exact strings. Every sentence is
 * wrapped in translationKey() so npm run i18n:extract finds it.
 *
 * "Can we have a section for AI, like insights, logs, and settings in the
 * Profiles product? In settings, we can have a rule that is turned on by
 * default, which says, 'Investigate and remediate performance issues
 * automatically.' (or think of a better term)" - the maintainer. The rule
 * on by default is the lane's switch, named for what it does ("Find and
 * fix slow code"), and AI rules under More settings narrow it, in the
 * shape the incidents' have: Match, Investigate, Fix.
 *
 * Traces is the second lane: an AI tab among its tabs, with the same three
 * pages under a side menu of its own. Exceptions is the third, the same
 * way, Logs the fourth (its logs page named Activity) and Metrics the
 * fifth: an AI tab among each product's tabs, the pages the lane's own.
 */

// The pages of a lane's AI section.
export interface TelemetryAiLanePages {
  insights: PageMap;
  insightView: PageMap;
  logs: PageMap;
  settings: PageMap;
}

export const TELEMETRY_AI_PAGES: Readonly<
  Record<TelemetryAiLane, TelemetryAiLanePages>
> = {
  [TelemetryAiLane.Profile]: {
    insights: PageMap.PROFILES_AI_INSIGHTS,
    insightView: PageMap.PROFILES_AI_INSIGHT_VIEW,
    logs: PageMap.PROFILES_AI_LOGS,
    settings: PageMap.PROFILES_AI_SETTINGS,
  },
  [TelemetryAiLane.Trace]: {
    insights: PageMap.TRACES_AI_INSIGHTS,
    insightView: PageMap.TRACES_AI_INSIGHT_VIEW,
    logs: PageMap.TRACES_AI_LOGS,
    settings: PageMap.TRACES_AI_SETTINGS,
  },
  [TelemetryAiLane.Exception]: {
    insights: PageMap.EXCEPTIONS_AI_INSIGHTS,
    insightView: PageMap.EXCEPTIONS_AI_INSIGHT_VIEW,
    logs: PageMap.EXCEPTIONS_AI_LOGS,
    settings: PageMap.EXCEPTIONS_AI_SETTINGS,
  },
  // Its logs page is Activity: inside Logs, "Logs" would read as log lines.
  [TelemetryAiLane.Log]: {
    insights: PageMap.LOGS_AI_INSIGHTS,
    insightView: PageMap.LOGS_AI_INSIGHT_VIEW,
    logs: PageMap.LOGS_AI_ACTIVITY,
    settings: PageMap.LOGS_AI_SETTINGS,
  },
  [TelemetryAiLane.Metric]: {
    insights: PageMap.METRICS_AI_INSIGHTS,
    insightView: PageMap.METRICS_AI_INSIGHT_VIEW,
    logs: PageMap.METRICS_AI_LOGS,
    settings: PageMap.METRICS_AI_SETTINGS,
  },
};

export interface TelemetryAiLaneCopy {
  // The Enable AI notice's words for the lane's Settings page.
  noticeContext: ProjectAiNoticeContext;
  // What the rules' conditions are about: "All services".
  ruleCriteriaSubject: RuleCriteriaSubject;

  // Insights.
  insightsIntro: string;
  insightsEmptyTitle: string;
  insightsEmptyDescription: string;
  /*
   * With nothing found while the lane's switch is off: nothing is looked
   * for, so "nothing found" would not be true.
   */
  insightsOffEmptyTitle: string;
  insightsOffEmptyDescription: string;
  /*
   * The inbox's opening words while the switch is off, for a lane whose
   * kinds are still found then (Exceptions: new and rising exceptions are
   * AI Insights' while it is off), so its findings show under words that
   * say the section is off. Optional: a lane without them keeps its
   * opening words.
   */
  insightsOffIntro?: string | undefined;

  // Logs.
  logsIntro: string;
  logsEmptyTitle: string;
  logsEmptyDescription: string;
  /*
   * What an investigation found, said under its entry in Logs: its verdict
   * (ErrorClass), in the lane's words - only the verdicts its triage can
   * reach (InsightTriageRunner's framings), so a verdict it has no words
   * for says nothing. Every lane says them.
   */
  investigationVerdicts: Readonly<Partial<Record<ErrorClass, string>>>;
  /*
   * The same for a kind of finding whose verdicts mean something else -
   * found in the code, for slow code, is avoidable work, not a fault; for
   * missing tracing, tracing to add - in place of the lane's words for an
   * investigation of that kind. Optional: a kind without its own words
   * takes the lane's.
   */
  investigationVerdictsByInsightType?:
    | Readonly<
        Partial<
          Record<AIInsightType, Readonly<Partial<Record<ErrorClass, string>>>>
        >
      >
    | undefined;
  /*
   * What the page says when it cannot be read, with {{error}}; absent, the
   * section's "Could not load the AI logs". Logs names the page Activity,
   * so its words do too.
   */
  logsCouldNotLoad?: string | undefined;

  // Settings: the switches card and More settings.
  switchesCardDescription: string;
  advancedDescription: string;
  advancedDefaultsSummary: string;
  rulesCardDescription: string;
  noRulesMessage: string;

  // A rule's form.
  ruleNamePlaceholder: string;
  waitDescription: string;
  timing: Record<InvestigationRuleTiming, InvestigationRuleTimingCopy>;
  fixOptionDescriptions: Record<AiRuleFix, string>;
}

/*
 * The switches card's title: what OneUptime AI does on its own, as on the
 * incidents' and alerts' AI settings.
 */
export const TELEMETRY_AI_SWITCHES_CARD_TITLE: string = translationKey(
  "What OneUptime AI does",
);

// The rules card's title, as on every AI settings page.
export const TELEMETRY_AI_RULES_CARD_TITLE: string = translationKey("AI rules");

/*
 * WHAT AN INVESTIGATION FOUND, in a lane's AI → Logs (Activity in Logs):
 * its verdict, the one line under each finished investigation that says
 * why a pull request followed or did not. One wording for one meaning,
 * whichever lane says it: the cause outside the code, and no cause told,
 * read the same everywhere, and so do a fault and the expected errors -
 * an exception, an error log, a failing operation. What "found in the
 * code" means depends on the kind of finding: for slow code it is
 * avoidable work, for missing tracing the tracing to add, and so on, so
 * those kinds say it their own way (investigationVerdictsByInsightType).
 * Each set holds only the verdicts its kind's triage may reach: the
 * expected errors do not apply to slow code or missing logging.
 */
const VERDICT_CODE_FAULT: string = translationKey("Found a fault in the code");
const VERDICT_USER_ERROR: string = translationKey(
  "Found an expected error: invalid input",
);
const VERDICT_EXPECTED_DENIAL: string = translationKey(
  "Found an expected error: a check doing its job",
);
const VERDICT_OUTSIDE_THE_CODE: string = translationKey(
  "Found a cause outside the code",
);
const VERDICT_UNKNOWN: string = translationKey("Could not tell the cause");

// Found in the code, said for what the kind of finding is.
const VERDICT_AVOIDABLE_WORK: string = translationKey(
  "Found avoidable work in the code",
);
const VERDICT_TRACING_TO_ADD: string = translationKey(
  "Found tracing the code should add",
);
const VERDICT_STACK_TRACE_LOST: string = translationKey(
  "Found where the code loses the stack trace",
);
const VERDICT_LOGGING_TO_ADD: string = translationKey(
  "Found logging the code should add",
);
const VERDICT_LOG_TO_TURN_DOWN: string = translationKey(
  "Found a log line the code can turn down",
);
const VERDICT_TOO_MANY_VALUES: string = translationKey(
  "Found where the code records too many values",
);
const VERDICT_BUCKETS_TO_CHANGE: string = translationKey(
  "Found buckets the code should change",
);
const VERDICT_METRICS_TO_ADD: string = translationKey(
  "Found metrics the code should add",
);
const VERDICT_REQUEST_METRICS_TO_ADD: string = translationKey(
  "Found request metrics the code should add",
);

/*
 * An error's verdicts: a fault of the code, an expected error (invalid
 * input, or a check doing its job), the environment, or no cause told.
 */
const ERROR_VERDICTS: Readonly<Partial<Record<ErrorClass, string>>> = {
  [ErrorClass.CodeFault]: VERDICT_CODE_FAULT,
  [ErrorClass.UserError]: VERDICT_USER_ERROR,
  [ErrorClass.ExpectedDenial]: VERDICT_EXPECTED_DENIAL,
  [ErrorClass.Infrastructure]: VERDICT_OUTSIDE_THE_CODE,
  [ErrorClass.Unknown]: VERDICT_UNKNOWN,
};

/*
 * A finding the code - or something outside it - should change: no
 * expected error applies, only where the change belongs.
 */
const getChangeVerdicts: (
  foundInTheCode: string,
) => Readonly<Partial<Record<ErrorClass, string>>> = (
  foundInTheCode: string,
): Readonly<Partial<Record<ErrorClass, string>>> => {
  return {
    [ErrorClass.CodeFault]: foundInTheCode,
    [ErrorClass.Infrastructure]: VERDICT_OUTSIDE_THE_CODE,
    [ErrorClass.Unknown]: VERDICT_UNKNOWN,
  };
};

export const TELEMETRY_AI_LANE_COPY: Readonly<
  Record<TelemetryAiLane, TelemetryAiLaneCopy>
> = {
  [TelemetryAiLane.Profile]: {
    noticeContext: ProjectAiNoticeContext.Profiles,
    ruleCriteriaSubject: RuleCriteriaSubject.Services,

    insightsIntro: translationKey(
      "Every hour OneUptime looks through your services' profiles for your own code that takes a large or growing share of their time, and files what it finds here with the evidence. OneUptime AI looks into each finding, and opens a pull request when fixing is on.",
    ),
    insightsEmptyTitle: translationKey("No slow code found"),
    insightsEmptyDescription: translationKey(
      "Every hour OneUptime looks through your services' profiles and files a finding when your own code takes a large or growing share of their time.",
    ),
    insightsOffEmptyTitle: translationKey(
      "OneUptime is not looking for slow code",
    ),
    insightsOffEmptyDescription: translationKey(
      "Turn on 'Find slow code' in AI Settings, and OneUptime looks through your services' profiles every hour.",
    ),

    logsIntro: translationKey(
      "Everything OneUptime AI did with the slow code it found, newest first: each investigation, and each pull request it opened or was asked to open.",
    ),
    logsEmptyTitle: translationKey("Nothing yet"),
    logsEmptyDescription: translationKey(
      "When OneUptime AI looks into slow code or opens a pull request for it, it shows up here.",
    ),
    /*
     * Slow code's verdict: work the code could avoid (its pull request
     * follows), a cost from outside it - CPU limits, the runtime, a slow
     * dependency - or no cause told. The triage rules the expected errors
     * out for performance.
     */
    investigationVerdicts: getChangeVerdicts(VERDICT_AVOIDABLE_WORK),

    switchesCardDescription: translationKey(
      "It finds slow code in your profiles on its own, and can open pull requests when you turn fixing on.",
    ),
    advancedDescription: translationKey(
      "Which services' slow code OneUptime AI works on, when, and whether it opens pull requests on its own.",
    ),
    advancedDefaultsSummary: translationKey(
      "OneUptime AI looks into all slow code it finds right away, and opens a pull request for each while fixing is on.",
    ),
    rulesCardDescription: translationKey(
      "With no rule, OneUptime AI looks into all slow code it finds right away, and opens a pull request for each while fixing is on. Add rules to choose which services it works on, when, and how each is fixed.",
    ),
    noRulesMessage: translationKey(
      "No rules. All slow code found is looked into, and a pull request opened for it while fixing is on.",
    ),

    ruleNamePlaceholder: translationKey("Checkout services"),
    waitDescription: translationKey(
      "Counted from when the slow code was first found. When several rules match, the shortest wait decides. At most 1440 (a day).",
    ),
    timing: {
      [InvestigationRuleTiming.RightAway]: {
        title: translationKey("Right away"),
        description: translationKey(
          "OneUptime AI starts as soon as the slow code is found.",
        ),
      },
      [InvestigationRuleTiming.AfterWait]: {
        title: translationKey("Only if still found after a wait"),
        description: translationKey(
          "Slow code that goes away during the wait is not looked into.",
        ),
      },
    },
    fixOptionDescriptions: {
      [AiRuleFix.DoNotFix]: translationKey(
        "OneUptime AI looks into the slow code and writes what it found on the finding. It opens no pull request.",
      ),
      [AiRuleFix.AskFirst]: translationKey(
        "The finding offers the pull request, and someone opens it with one click.",
      ),
      [AiRuleFix.WithoutAsking]: translationKey(
        "OneUptime AI opens the pull request on its own. Nothing is ever merged: your team reviews it.",
      ),
    },
  },
  /*
   * Traces: slow operations, failing operations and missing tracing
   * (Common/Utils/Traces/TraceInsight) - "problems in your traces" where
   * all three are meant, and each by its name where one is. A failing
   * operation's pull request opens on its own only once the investigation
   * finds the code at fault: the Fix step's answer says so.
   */
  [TelemetryAiLane.Trace]: {
    noticeContext: ProjectAiNoticeContext.Traces,
    ruleCriteriaSubject: RuleCriteriaSubject.Services,

    insightsIntro: translationKey(
      "Every hour OneUptime looks through your services' traces for operations that are slow, that fail, or whose traces cannot say why, and files what it finds here with the evidence. OneUptime AI looks into each finding, and opens a pull request when fixing is on.",
    ),
    insightsEmptyTitle: translationKey("No slow or failing operations found"),
    insightsEmptyDescription: translationKey(
      "Every hour OneUptime looks through your services' traces and files a finding when an operation is slow, fails, or lacks the tracing to say why.",
    ),
    insightsOffEmptyTitle: translationKey(
      "OneUptime is not looking for slow and failing operations",
    ),
    insightsOffEmptyDescription: translationKey(
      "Turn on 'Find slow and failing operations' in AI Settings, and OneUptime looks through your services' traces every hour.",
    ),

    logsIntro: translationKey(
      "Everything OneUptime AI did with the problems it found in your traces, newest first: each investigation, and each pull request it opened or was asked to open.",
    ),
    logsEmptyTitle: translationKey("Nothing yet"),
    logsEmptyDescription: translationKey(
      "When OneUptime AI looks into a problem in your traces or opens a pull request for it, it shows up here.",
    ),
    /*
     * A failing operation's verdict decides its pull request, as an
     * exception's does: a fault, an expected error, the environment. A
     * slow operation's is avoidable work, and missing tracing's the
     * tracing to add - the expected errors do not apply to either.
     */
    investigationVerdicts: ERROR_VERDICTS,
    investigationVerdictsByInsightType: {
      [AIInsightType.TraceSlowOperation]: getChangeVerdicts(
        VERDICT_AVOIDABLE_WORK,
      ),
      [AIInsightType.TraceMissingTracing]: getChangeVerdicts(
        VERDICT_TRACING_TO_ADD,
      ),
    },

    switchesCardDescription: translationKey(
      "It finds slow and failing operations in your traces on its own, and can open pull requests when you turn fixing on.",
    ),
    advancedDescription: translationKey(
      "Which services' operations OneUptime AI works on, when, and whether it opens pull requests on its own.",
    ),
    /*
     * "For each one it can fix": a failing operation's pull request waits
     * for the code to be found at fault, and a fix may find nothing to
     * change - a pull request for each problem would not be true.
     */
    advancedDefaultsSummary: translationKey(
      "OneUptime AI looks into every problem it finds in your traces right away, and opens a pull request for each one it can fix while fixing is on.",
    ),
    rulesCardDescription: translationKey(
      "With no rule, OneUptime AI looks into every problem in your traces right away, and opens a pull request for each one it can fix while fixing is on. Add rules to choose which services it works on and how.",
    ),
    noRulesMessage: translationKey(
      "No rules. Every problem found in your traces is looked into, and a pull request opened for each one OneUptime AI can fix while fixing is on.",
    ),

    ruleNamePlaceholder: translationKey("Checkout services"),
    waitDescription: translationKey(
      "Counted from when the problem was first found. When several rules match, the shortest wait decides. At most 1440 (a day).",
    ),
    timing: {
      [InvestigationRuleTiming.RightAway]: {
        title: translationKey("Right away"),
        description: translationKey(
          "OneUptime AI starts as soon as the problem is found.",
        ),
      },
      [InvestigationRuleTiming.AfterWait]: {
        title: translationKey("Only if still found after a wait"),
        description: translationKey(
          "A problem that goes away during the wait is not looked into.",
        ),
      },
    },
    fixOptionDescriptions: {
      [AiRuleFix.DoNotFix]: translationKey(
        "OneUptime AI looks into the problem and writes what it found on the finding. It opens no pull request.",
      ),
      [AiRuleFix.AskFirst]: translationKey(
        "The finding offers the pull request, and someone opens it with one click.",
      ),
      [AiRuleFix.WithoutAsking]: translationKey(
        "OneUptime AI opens the pull request on its own, for a failing operation once it finds the code at fault. Nothing is ever merged.",
      ),
    },
  },
  /*
   * Exceptions: new and rising exceptions, and the ones with no stack trace
   * (Common/Utils/Exceptions/ExceptionInsight). An exception's pull request
   * opens on its own once the investigation finds the code at fault - or an
   * expected error the code should handle better: the Fix step's answer
   * says so. "The exceptions it finds" where all three kinds are meant.
   */
  [TelemetryAiLane.Exception]: {
    noticeContext: ProjectAiNoticeContext.Exceptions,
    ruleCriteriaSubject: RuleCriteriaSubject.Services,

    insightsIntro: translationKey(
      "Every 15 minutes OneUptime looks for new exceptions, exceptions that suddenly happen far more often, and exceptions with no stack trace, and files what it finds here with the evidence. OneUptime AI looks into each finding, and opens a pull request when fixing is on.",
    ),
    insightsEmptyTitle: translationKey("No new or rising exceptions found"),
    insightsEmptyDescription: translationKey(
      "Every 15 minutes OneUptime looks through your exceptions and files a finding when one is new, rises sharply, or has no stack trace.",
    ),
    insightsOffEmptyTitle: translationKey(
      "OneUptime is not looking for new and rising exceptions",
    ),
    insightsOffEmptyDescription: translationKey(
      "Turn on 'Find new and rising exceptions' in AI Settings, and OneUptime looks through your exceptions every 15 minutes.",
    ),
    /*
     * When someone turns off 'Find new and rising exceptions', AI Insights
     * still files its new and rising exceptions here: the inbox says why
     * they are there, and that nothing looks for missing stack traces.
     */
    insightsOffIntro: translationKey(
      "'Find new and rising exceptions' is off: new and rising exceptions are left to AI Insights and its settings, and OneUptime does not look for missing stack traces. Turn it on in AI Settings.",
    ),

    logsIntro: translationKey(
      "Everything OneUptime AI did with the exceptions it found, newest first: each investigation, and each pull request it opened or was asked to open.",
    ),
    logsEmptyTitle: translationKey("Nothing yet"),
    logsEmptyDescription: translationKey(
      "When OneUptime AI looks into an exception or opens a pull request for it, it shows up here.",
    ),
    /*
     * What the investigation found decides a new or rising exception's pull
     * request - a fix for a fault of the code, better handling for an
     * expected error, none on its own for the rest - so each investigation
     * in Logs says it. A service's missing stack traces are lost in the
     * code or outside it: no expected error applies.
     */
    investigationVerdicts: ERROR_VERDICTS,
    investigationVerdictsByInsightType: {
      [AIInsightType.ExceptionMissingStackTrace]: getChangeVerdicts(
        VERDICT_STACK_TRACE_LOST,
      ),
    },

    switchesCardDescription: translationKey(
      "It finds new and rising exceptions on its own, and can open pull requests when you turn fixing on.",
    ),
    advancedDescription: translationKey(
      "Which services' exceptions OneUptime AI works on, when, and whether it opens pull requests on its own.",
    ),
    /*
     * "For each one it can fix": an exception's pull request waits for the
     * investigation's verdict and opens only for one raised in your own
     * code - a pull request for each exception would not be true.
     */
    advancedDefaultsSummary: translationKey(
      "OneUptime AI looks into every exception it finds right away, and opens a pull request for each one it can fix while fixing is on.",
    ),
    rulesCardDescription: translationKey(
      "With no rule, OneUptime AI looks into every exception it finds right away, and opens a pull request for each one it can fix while fixing is on. Add rules to choose which services it works on and how.",
    ),
    noRulesMessage: translationKey(
      "No rules. Every exception found is looked into, and a pull request opened for each one OneUptime AI can fix while fixing is on.",
    ),

    ruleNamePlaceholder: translationKey("Checkout services"),
    waitDescription: translationKey(
      "Counted from when the exception was first found. When several rules match, the shortest wait decides. At most 1440 (a day).",
    ),
    timing: {
      [InvestigationRuleTiming.RightAway]: {
        title: translationKey("Right away"),
        description: translationKey(
          "OneUptime AI starts as soon as the exception is found.",
        ),
      },
      [InvestigationRuleTiming.AfterWait]: {
        title: translationKey("Only if still found after a wait"),
        description: translationKey(
          "An exception that goes away during the wait is not looked into.",
        ),
      },
    },
    fixOptionDescriptions: {
      [AiRuleFix.DoNotFix]: translationKey(
        "OneUptime AI looks into the exception and writes what it found on the finding. It opens no pull request.",
      ),
      [AiRuleFix.AskFirst]: translationKey(
        "The finding offers the pull request, and someone opens it with one click.",
      ),
      [AiRuleFix.WithoutAsking]: translationKey(
        "OneUptime AI opens the pull request on its own once it finds the code at fault, or an expected error to handle better. Nothing is ever merged.",
      ),
    },
  },
  /*
   * Logs: error logs, missing logging and noisy logs (Common/Utils/Logs/
   * LogInsight) - "problems in your logs" where all three are meant, and
   * each by its name where one is. An error log's pull request opens on its
   * own only once the investigation finds the code at fault: the Fix step's
   * answer says so.
   */
  [TelemetryAiLane.Log]: {
    noticeContext: ProjectAiNoticeContext.Logs,
    ruleCriteriaSubject: RuleCriteriaSubject.Services,

    // In the switch's own words: repeated errors, unlogged failures, noisy lines.
    insightsIntro: translationKey(
      "Every hour OneUptime checks your services' logs for repeated errors, unlogged failures and noisy lines, and files what it finds here with the evidence. OneUptime AI looks into each finding, and opens a pull request when fixing is on.",
    ),
    insightsEmptyTitle: translationKey("No error, missing or noisy logs found"),
    insightsEmptyDescription: translationKey(
      "Every hour OneUptime looks through your services' logs and files a finding when an error repeats, a failure goes unlogged, or one line floods them.",
    ),
    insightsOffEmptyTitle: translationKey(
      "OneUptime is not looking for error, missing or noisy logs",
    ),
    insightsOffEmptyDescription: translationKey(
      "Turn on 'Find error, missing and noisy logs' in AI Settings, and OneUptime looks through your services' logs every hour.",
    ),

    logsIntro: translationKey(
      "Everything OneUptime AI did with the problems it found in your logs, newest first: each investigation, and each pull request it opened or was asked to open.",
    ),
    logsEmptyTitle: translationKey("Nothing yet"),
    logsEmptyDescription: translationKey(
      "When OneUptime AI looks into a problem in your logs or opens a pull request for it, it shows up here.",
    ),
    logsCouldNotLoad: translationKey(
      "Could not load the AI activity: {{error}}",
    ),
    /*
     * What the investigation found decides an error log's pull request - it
     * opens on its own only for a fault of the code - so each investigation
     * in Activity says it, in the words Exceptions' Logs say it: a refused
     * sign-in logged at Error is a check doing its job, a dependency that is
     * down a cause outside the code. Missing logging is logging to add, and
     * a noisy line one the code can turn down: "a fault in the code" read
     * oddly under "POST /charge fails without logging".
     */
    investigationVerdicts: ERROR_VERDICTS,
    investigationVerdictsByInsightType: {
      [AIInsightType.LogMissingLogging]: getChangeVerdicts(
        VERDICT_LOGGING_TO_ADD,
      ),
      [AIInsightType.LogNoisyPattern]: getChangeVerdicts(
        VERDICT_LOG_TO_TURN_DOWN,
      ),
    },

    switchesCardDescription: translationKey(
      "It finds error, missing and noisy logs on its own, and can open pull requests when you turn fixing on.",
    ),
    advancedDescription: translationKey(
      "Which services' logs OneUptime AI works on, when, and whether it opens pull requests on its own.",
    ),
    advancedDefaultsSummary: translationKey(
      "OneUptime AI looks into every problem it finds in your logs right away, and opens a pull request for each one it can fix while fixing is on.",
    ),
    rulesCardDescription: translationKey(
      "With no rule, OneUptime AI looks into every problem in your logs right away, and opens a pull request for each one it can fix while fixing is on. Add rules to choose which services it works on and how.",
    ),
    noRulesMessage: translationKey(
      "No rules. Every problem found in your logs is looked into, and a pull request opened for each one OneUptime AI can fix while fixing is on.",
    ),

    ruleNamePlaceholder: translationKey("Checkout services"),
    waitDescription: translationKey(
      "Counted from when the problem was first found. When several rules match, the shortest wait decides. At most 1440 (a day).",
    ),
    timing: {
      [InvestigationRuleTiming.RightAway]: {
        title: translationKey("Right away"),
        description: translationKey(
          "OneUptime AI starts as soon as the problem is found.",
        ),
      },
      [InvestigationRuleTiming.AfterWait]: {
        title: translationKey("Only if still found after a wait"),
        description: translationKey(
          "A problem that goes away during the wait is not looked into.",
        ),
      },
    },
    fixOptionDescriptions: {
      [AiRuleFix.DoNotFix]: translationKey(
        "OneUptime AI looks into the problem and writes what it found on the finding. It opens no pull request.",
      ),
      [AiRuleFix.AskFirst]: translationKey(
        "The finding offers the pull request, and someone opens it with one click.",
      ),
      [AiRuleFix.WithoutAsking]: translationKey(
        "OneUptime AI opens the pull request on its own, for an error log once it finds the code at fault. Nothing is ever merged.",
      ),
    },
  },
  /*
   * Metrics: metrics that record too many values, histograms whose buckets
   * do not fit, and busy services that send no metrics for their requests -
   * none at all, or only other metrics (Common/Utils/Metrics/MetricInsight)
   * - "problems in your metrics" where all four are meant. The intro and
   * the empty state say the last two as one: a service with no metrics at
   * all sends none for its requests either. The switch is named for what
   * the maintainer asked for: improve metrics, and add the ones that do not
   * exist yet. No fix waits for a verdict, but a fix may find nothing to
   * change, so no line promises a pull request for every problem.
   */
  [TelemetryAiLane.Metric]: {
    noticeContext: ProjectAiNoticeContext.Metrics,
    ruleCriteriaSubject: RuleCriteriaSubject.Services,

    /*
     * The kinds side by side, one sentence each part: "for ones that record
     * too many values ..., and for busy services that send none, and files
     * ..." read as one run-on list of and-clauses.
     */
    insightsIntro: translationKey(
      "Every hour OneUptime looks for metrics that record too many values, histograms whose buckets do not fit, and busy services that send no metrics for their requests. It files what it finds here with the evidence. OneUptime AI looks into each finding, and opens a pull request when fixing is on.",
    ),
    insightsEmptyTitle: translationKey("No metric problems found"),
    insightsEmptyDescription: translationKey(
      "Every hour OneUptime files a finding when a metric records too many values, a histogram's buckets do not fit, or a service's requests have no metrics.",
    ),
    insightsOffEmptyTitle: translationKey(
      "OneUptime is not looking for metric problems",
    ),
    insightsOffEmptyDescription: translationKey(
      "Turn on 'Find metric problems and missing metrics' in AI Settings, and OneUptime looks through your metrics every hour.",
    ),

    logsIntro: translationKey(
      "Everything OneUptime AI did with the problems it found in your metrics, newest first: each investigation, and each pull request it opened or was asked to open.",
    ),
    logsEmptyTitle: translationKey("Nothing yet"),
    logsEmptyDescription: translationKey(
      "When OneUptime AI looks into a problem in your metrics or opens a pull request for it, it shows up here.",
    ),
    /*
     * What each investigation found, under it in Logs. No metric problem's
     * pull request waits for the verdict, but it still says where the
     * change belongs: the code, or a library, an agent or a collector
     * outside it. A metric problem is never an expected error (the triage
     * framings rule those verdicts out), so only these three are worded -
     * and found in the code, each kind its own way.
     */
    investigationVerdicts: getChangeVerdicts(VERDICT_CODE_FAULT),
    investigationVerdictsByInsightType: {
      [AIInsightType.MetricHighCardinality]: getChangeVerdicts(
        VERDICT_TOO_MANY_VALUES,
      ),
      [AIInsightType.MetricHistogramBuckets]: getChangeVerdicts(
        VERDICT_BUCKETS_TO_CHANGE,
      ),
      [AIInsightType.MetricMissingMetrics]: getChangeVerdicts(
        VERDICT_METRICS_TO_ADD,
      ),
      [AIInsightType.MetricMissingRequestMetrics]: getChangeVerdicts(
        VERDICT_REQUEST_METRICS_TO_ADD,
      ),
    },

    switchesCardDescription: translationKey(
      "It finds problems in your metrics on its own, and can open pull requests when you turn fixing on.",
    ),
    advancedDescription: translationKey(
      "Which services' metrics OneUptime AI works on, when, and whether it opens pull requests on its own.",
    ),
    advancedDefaultsSummary: translationKey(
      "OneUptime AI looks into every problem it finds in your metrics right away, and opens a pull request for each one it can fix while fixing is on.",
    ),
    rulesCardDescription: translationKey(
      "With no rule, OneUptime AI looks into every problem in your metrics right away, and opens a pull request for each one it can fix while fixing is on. Add rules to choose which services it works on and how.",
    ),
    noRulesMessage: translationKey(
      "No rules. Every problem found in your metrics is looked into, and a pull request opened for each one OneUptime AI can fix while fixing is on.",
    ),

    ruleNamePlaceholder: translationKey("Checkout services"),
    waitDescription: translationKey(
      "Counted from when the problem was first found. When several rules match, the shortest wait decides. At most 1440 (a day).",
    ),
    timing: {
      [InvestigationRuleTiming.RightAway]: {
        title: translationKey("Right away"),
        description: translationKey(
          "OneUptime AI starts as soon as the problem is found.",
        ),
      },
      [InvestigationRuleTiming.AfterWait]: {
        title: translationKey("Only if still found after a wait"),
        description: translationKey(
          "A problem that goes away during the wait is not looked into.",
        ),
      },
    },
    fixOptionDescriptions: {
      [AiRuleFix.DoNotFix]: translationKey(
        "OneUptime AI looks into the problem and writes what it found on the finding. It opens no pull request.",
      ),
      [AiRuleFix.AskFirst]: translationKey(
        "The finding offers the pull request, and someone opens it with one click.",
      ),
      [AiRuleFix.WithoutAsking]: translationKey(
        "OneUptime AI opens the pull request on its own. Nothing is ever merged: your team reviews it.",
      ),
    },
  },
};

/*
 * A lane's AI → Insights: AI Insights' inbox (Pages/AIInsights/Insights),
 * scoped to the lane's own kinds of finding, opened in the lane's own view,
 * in its words, with its own Settings as the way on.
 */
export interface TelemetryAiInsightsScope {
  insightTypes: ReadonlyArray<AIInsightType>;
  viewPage: PageMap;
  settingsPage: PageMap;
  intro: string;
  emptyTitle: string;
  emptyDescription: string;
}

// One object per lane, so the inbox's reads keep their identity.
export const TELEMETRY_AI_INSIGHTS_SCOPES: Readonly<
  Record<TelemetryAiLane, TelemetryAiInsightsScope>
> = {
  [TelemetryAiLane.Profile]: {
    insightTypes: TELEMETRY_AI_LANES[TelemetryAiLane.Profile].insightTypes,
    viewPage: TELEMETRY_AI_PAGES[TelemetryAiLane.Profile].insightView,
    settingsPage: TELEMETRY_AI_PAGES[TelemetryAiLane.Profile].settings,
    intro: TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Profile].insightsIntro,
    emptyTitle:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Profile].insightsEmptyTitle,
    emptyDescription:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Profile].insightsEmptyDescription,
  },
  [TelemetryAiLane.Trace]: {
    insightTypes: TELEMETRY_AI_LANES[TelemetryAiLane.Trace].insightTypes,
    viewPage: TELEMETRY_AI_PAGES[TelemetryAiLane.Trace].insightView,
    settingsPage: TELEMETRY_AI_PAGES[TelemetryAiLane.Trace].settings,
    intro: TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Trace].insightsIntro,
    emptyTitle:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Trace].insightsEmptyTitle,
    emptyDescription:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Trace].insightsEmptyDescription,
  },
  [TelemetryAiLane.Exception]: {
    insightTypes: TELEMETRY_AI_LANES[TelemetryAiLane.Exception].insightTypes,
    viewPage: TELEMETRY_AI_PAGES[TelemetryAiLane.Exception].insightView,
    settingsPage: TELEMETRY_AI_PAGES[TelemetryAiLane.Exception].settings,
    intro: TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Exception].insightsIntro,
    emptyTitle:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Exception].insightsEmptyTitle,
    emptyDescription:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Exception]
        .insightsEmptyDescription,
  },
  [TelemetryAiLane.Log]: {
    insightTypes: TELEMETRY_AI_LANES[TelemetryAiLane.Log].insightTypes,
    viewPage: TELEMETRY_AI_PAGES[TelemetryAiLane.Log].insightView,
    settingsPage: TELEMETRY_AI_PAGES[TelemetryAiLane.Log].settings,
    intro: TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Log].insightsIntro,
    emptyTitle: TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Log].insightsEmptyTitle,
    emptyDescription:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Log].insightsEmptyDescription,
  },
  [TelemetryAiLane.Metric]: {
    insightTypes: TELEMETRY_AI_LANES[TelemetryAiLane.Metric].insightTypes,
    viewPage: TELEMETRY_AI_PAGES[TelemetryAiLane.Metric].insightView,
    settingsPage: TELEMETRY_AI_PAGES[TelemetryAiLane.Metric].settings,
    intro: TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Metric].insightsIntro,
    emptyTitle:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Metric].insightsEmptyTitle,
    emptyDescription:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Metric].insightsEmptyDescription,
  },
};

/*
 * The same, while the lane's switch is off: its empty state says that
 * nothing is looked for, and the way to turn it on (its AI Settings) - and
 * a lane whose kinds are still found while it is off says so above them
 * (insightsOffIntro).
 */
export const TELEMETRY_AI_INSIGHTS_SCOPES_WHILE_OFF: Readonly<
  Record<TelemetryAiLane, TelemetryAiInsightsScope>
> = {
  [TelemetryAiLane.Profile]: {
    ...TELEMETRY_AI_INSIGHTS_SCOPES[TelemetryAiLane.Profile],
    emptyTitle:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Profile].insightsOffEmptyTitle,
    emptyDescription:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Profile]
        .insightsOffEmptyDescription,
  },
  [TelemetryAiLane.Trace]: {
    ...TELEMETRY_AI_INSIGHTS_SCOPES[TelemetryAiLane.Trace],
    emptyTitle:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Trace].insightsOffEmptyTitle,
    emptyDescription:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Trace].insightsOffEmptyDescription,
  },
  [TelemetryAiLane.Exception]: {
    ...TELEMETRY_AI_INSIGHTS_SCOPES[TelemetryAiLane.Exception],
    intro:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Exception].insightsOffIntro ||
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Exception].insightsIntro,
    emptyTitle:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Exception].insightsOffEmptyTitle,
    emptyDescription:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Exception]
        .insightsOffEmptyDescription,
  },
  [TelemetryAiLane.Log]: {
    ...TELEMETRY_AI_INSIGHTS_SCOPES[TelemetryAiLane.Log],
    emptyTitle:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Log].insightsOffEmptyTitle,
    emptyDescription:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Log].insightsOffEmptyDescription,
  },
  [TelemetryAiLane.Metric]: {
    ...TELEMETRY_AI_INSIGHTS_SCOPES[TelemetryAiLane.Metric],
    emptyTitle:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Metric].insightsOffEmptyTitle,
    emptyDescription:
      TELEMETRY_AI_LANE_COPY[TelemetryAiLane.Metric]
        .insightsOffEmptyDescription,
  },
};

// A lane's inbox scope, as its switch stands: off only once read as off.
export function getTelemetryAiInsightsScope(
  lane: TelemetryAiLane,
  isLaneOff: boolean,
): TelemetryAiInsightsScope {
  return isLaneOff
    ? TELEMETRY_AI_INSIGHTS_SCOPES_WHILE_OFF[lane]
    : TELEMETRY_AI_INSIGHTS_SCOPES[lane];
}

/*
 * Each lane's two switches:
 *   1. Read-only insights (on by default for every project, existing and
 *      new): looks for problems and files them in Insights. Changes no code.
 *   2. Automatic pull requests (off by default, opt-in): opens pull requests
 *      for what OneUptime AI can fix. Needs a repository connected in Code;
 *      nothing is merged automatically.
 */
export const TELEMETRY_AI_SWITCHES: Readonly<
  Record<
    TelemetryAiLane,
    Array<ProjectAiSwitchDefinition<TelemetryAiSwitchColumn>>
  >
> = {
  [TelemetryAiLane.Profile]: [
    {
      column: "enableProfileInsights",
      title: translationKey("Find slow code"),
      description: translationKey(
        "Every hour OneUptime looks through your profiles for slow code and files it in Insights. Changes no code.",
      ),
      // Not looked for by the server's scan yet (#14466).
      note: translationKey(
        "This server does not look through profiles for slow code yet.",
      ),
    },
    {
      column: "enableAutomaticProfileRemediation",
      title: translationKey("Fix slow code with pull requests"),
      description: translationKey(
        "OneUptime AI opens pull requests to make slow code faster. Nothing is merged automatically.",
      ),
      note: translationKey("Needs a repository connected in Code."),
    },
  ],
  [TelemetryAiLane.Trace]: [
    {
      column: "enableTraceInsights",
      title: translationKey("Find slow and failing operations"),
      description: translationKey(
        "Every hour OneUptime looks through your traces for slow and failing operations and missing tracing, and files them in Insights. Changes no code.",
      ),
      // Not looked for by the server's scan yet (#14466).
      note: translationKey(
        "This server does not look through traces for slow and failing operations or missing tracing yet.",
      ),
    },
    {
      column: "enableAutomaticTraceRemediation",
      title: translationKey(
        "Fix slow and failing operations with pull requests",
      ),
      description: translationKey(
        "OneUptime AI opens pull requests for slow and failing operations and missing tracing it can fix. Nothing is merged automatically.",
      ),
      note: translationKey("Needs a repository connected in Code."),
    },
  ],
  [TelemetryAiLane.Exception]: [
    {
      column: "enableExceptionInsights",
      title: translationKey("Find new and rising exceptions"),
      description: translationKey(
        "Every 15 minutes OneUptime looks for new and rising exceptions and ones with no stack trace, and files them in Insights. Changes no code.",
      ),
      // Not looked for by the server's scan yet (#14466).
      note: translationKey(
        "This server does not look for exceptions with no stack trace yet.",
      ),
    },
    {
      column: "enableAutomaticExceptionRemediation",
      title: translationKey("Fix new and rising exceptions with pull requests"),
      description: translationKey(
        "OneUptime AI opens pull requests for exceptions and missing stack traces it can fix. Nothing is merged automatically.",
      ),
      note: translationKey("Needs a repository connected in Code."),
    },
  ],
  [TelemetryAiLane.Metric]: [
    {
      column: "enableMetricInsights",
      title: translationKey("Find metric problems and missing metrics"),
      description: translationKey(
        "Every hour OneUptime looks for metrics to improve and metrics that are missing, and files them in Insights. Changes no code.",
      ),
      // Not looked for by the server's scan yet (#14466).
      note: translationKey(
        "This server does not look for metrics to improve or missing metrics yet.",
      ),
    },
    {
      column: "enableAutomaticMetricRemediation",
      title: translationKey(
        "Improve metrics and add missing ones with pull requests",
      ),
      description: translationKey(
        "OneUptime AI opens pull requests to improve metrics and add missing ones. Nothing is merged automatically.",
      ),
      note: translationKey("Needs a repository connected in Code."),
    },
  ],
  [TelemetryAiLane.Log]: [
    {
      column: "enableLogInsights",
      title: translationKey("Find error, missing and noisy logs"),
      description: translationKey(
        "Every hour OneUptime checks your logs for repeated errors, unlogged failures and noisy lines, and files them in Insights. Changes no code.",
      ),
      // Not looked for by the server's scan yet (#14466).
      note: translationKey(
        "This server does not check logs for repeated errors, unlogged failures or noisy lines yet.",
      ),
    },
    {
      column: "enableAutomaticLogRemediation",
      title: translationKey(
        "Fix error, missing and noisy logs with pull requests",
      ),
      description: translationKey(
        "OneUptime AI opens pull requests for error, missing and noisy logs it can fix. Nothing is merged automatically.",
      ),
      note: translationKey("Needs a repository connected in Code."),
    },
  ],
};

/*
 * Shown under the fix switch when fixing is on while the insights switch
 * above it is off, so the reader sees why nothing will open yet.
 */
export const TELEMETRY_AI_FIX_NEEDS_INSIGHTS_WARNING: string = translationKey(
  "Turn on '{{switchTitle}}' above so OneUptime has findings to fix.",
);

// The Fix step's three answers, in a lane's words: a pull request each.
export const getTelemetryAiFixOptions: (
  lane: TelemetryAiLane,
) => Array<CardSelectOption> = (
  lane: TelemetryAiLane,
): Array<CardSelectOption> => {
  const descriptions: Record<AiRuleFix, string> =
    TELEMETRY_AI_LANE_COPY[lane].fixOptionDescriptions;

  return [
    {
      value: AiRuleFix.DoNotFix,
      title: translationKey("Don't fix"),
      description: descriptions[AiRuleFix.DoNotFix],
      icon: IconProp.Search,
    },
    {
      value: AiRuleFix.AskFirst,
      title: translationKey("Ask before fixing"),
      description: descriptions[AiRuleFix.AskFirst],
      icon: IconProp.HandRaised,
    },
    {
      value: AiRuleFix.WithoutAsking,
      title: translationKey("Fix without asking"),
      description: descriptions[AiRuleFix.WithoutAsking],
      icon: IconProp.Bolt,
    },
  ];
};

/*
 * Why a rule has no Runner field: the code is changed on the Runner the
 * repository picks in Code, the only Runner that is ever handed it.
 */
export const TELEMETRY_AI_RUNNER_HINT: string = translationKey(
  "Pull requests are made on the Runner each repository picks in Code.",
);

export const TELEMETRY_AI_RIGHT_AWAY: string = translationKey("Right away");

const STILL_FOUND_AFTER: PluralTemplate = {
  one: "If still found after {{count}} minute",
  other: "If still found after {{count}} minutes",
};

/*
 * What a rules table says a rule waits for, in the reader's language:
 * "Right away", or "If still found after 60 minutes".
 */
export function describeTelemetryAiRuleTiming(minutes: unknown): string {
  const wait: number = getInvestigationRuleWaitMinutes(minutes);

  if (wait === 0) {
    return translateText(TELEMETRY_AI_RIGHT_AWAY) || TELEMETRY_AI_RIGHT_AWAY;
  }

  return translatePlural(STILL_FOUND_AFTER, wait);
}

// The Settings page's readiness card: what stands between a lane and a pull request.
export const TELEMETRY_AI_READINESS_COPY: {
  title: string;
  connectRepository: string;
  connectRepositoryLink: string;
  ready: PluralTemplate;
  automaticToday: string;
  couldNotRead: string;
} = {
  title: translationKey("Pull requests"),
  connectRepository: translationKey(
    "Connect a repository so OneUptime AI can open pull requests for what it finds.",
  ),
  connectRepositoryLink: translationKey("Connect a repository in Code"),
  ready: {
    one: "OneUptime AI can open pull requests in {{count}} connected repository.",
    other:
      "OneUptime AI can open pull requests in {{count}} connected repositories.",
  },
  automaticToday: translationKey(
    "It opens at most {{max}} on its own each day (UTC): {{today}} so far today.",
  ),
  couldNotRead: translationKey(
    "Could not check whether OneUptime AI can open pull requests.",
  ),
};

// How a log entry is labelled, by what it is.
export const TELEMETRY_AI_LOG_KIND_LABELS: Readonly<
  Record<TelemetryAiLogKind, string>
> = {
  [TelemetryAiLogKind.Investigation]: translationKey("Investigation"),
  [TelemetryAiLogKind.PullRequest]: translationKey("Pull request"),
};

export const TELEMETRY_AI_LOG_KIND_ICONS: Readonly<
  Record<TelemetryAiLogKind, IconProp>
> = {
  [TelemetryAiLogKind.Investigation]: IconProp.Search,
  [TelemetryAiLogKind.PullRequest]: IconProp.Code,
};

// How an entry stands, in a pill.
export const TELEMETRY_AI_LOG_STATE_LABELS: Readonly<
  Record<TelemetryAiLogState, string>
> = {
  [TelemetryAiLogState.Waiting]: translationKey("Waiting to start"),
  [TelemetryAiLogState.Working]: translationKey("In progress"),
  [TelemetryAiLogState.Done]: translationKey("Done"),
  [TelemetryAiLogState.NothingToChange]: translationKey("Nothing to change"),
  [TelemetryAiLogState.WaitingForYou]: translationKey("Waiting for you"),
  [TelemetryAiLogState.Failed]: translationKey("Failed"),
  [TelemetryAiLogState.Stopped]: translationKey("Stopped"),
};

// The pill's colours: a dot and its text, light and dark (Theme.css remaps).
export const TELEMETRY_AI_LOG_STATE_CLASS_NAMES: Readonly<
  Record<TelemetryAiLogState, string>
> = {
  [TelemetryAiLogState.Waiting]: "bg-gray-100 text-gray-700",
  [TelemetryAiLogState.Working]: "bg-indigo-50 text-indigo-700",
  [TelemetryAiLogState.Done]: "bg-green-50 text-green-700",
  [TelemetryAiLogState.NothingToChange]: "bg-gray-100 text-gray-700",
  [TelemetryAiLogState.WaitingForYou]: "bg-amber-50 text-amber-800",
  [TelemetryAiLogState.Failed]: "bg-red-50 text-red-700",
  [TelemetryAiLogState.Stopped]: "bg-gray-100 text-gray-700",
};

// Who an entry was started by.
export const TELEMETRY_AI_LOG_STARTED_BY_ONEUPTIME: string = translationKey(
  "Started by OneUptime",
);

export const TELEMETRY_AI_LOG_ASKED_BY: string =
  translationKey("Asked by {{name}}");

export const TELEMETRY_AI_LOG_OPEN_TASK: string = translationKey("Open task");

/*
 * The verdict words an investigation of this kind of finding says: its
 * kind's own when it has them, else its lane's.
 */
export function getTelemetryAiVerdictWords(
  lane: TelemetryAiLane,
  insightType?: string | undefined,
): Readonly<Partial<Record<ErrorClass, string>>> {
  const copy: TelemetryAiLaneCopy = TELEMETRY_AI_LANE_COPY[lane];
  const ofKind: Readonly<Partial<Record<ErrorClass, string>>> | undefined =
    insightType
      ? copy.investigationVerdictsByInsightType?.[insightType as AIInsightType]
      : undefined;

  return ofKind || copy.investigationVerdicts;
}

/*
 * What an investigation found, in its lane's words for its kind of
 * finding, for its Logs entry: null for a pull request, an investigation
 * with no verdict yet, and a verdict its kind's triage cannot reach (the
 * words have none for it).
 */
export function getTelemetryAiLogVerdict(
  lane: TelemetryAiLane,
  entry: {
    kind: TelemetryAiLogKind;
    classification?: string | undefined;
    insight?: { type?: string | undefined } | undefined;
  },
): string | null {
  if (
    entry.kind !== TelemetryAiLogKind.Investigation ||
    !entry.classification
  ) {
    return null;
  }

  return (
    getTelemetryAiVerdictWords(lane, entry.insight?.type)[
      entry.classification as ErrorClass
    ] || null
  );
}

/*
 * Which rows of a list say what their investigation found: the newest done
 * investigation of each finding that has a verdict to say, and no other. A
 * finding keeps one verdict - the one its last triage wrote, which the
 * server hands every finished investigation of it - so an older
 * investigation of the same finding, which may have found otherwise, says
 * nothing rather than borrow it, and one still on its way has found
 * nothing yet. The list is newest first and Load More appends older rows,
 * so the newer rows are always read before an older one.
 */
export function getTelemetryAiLogVerdictRunIds(
  lane: TelemetryAiLane,
  entries: ReadonlyArray<{
    runId: string;
    kind: TelemetryAiLogKind;
    state: TelemetryAiLogState;
    classification?: string | undefined;
    insight: { id: string; type?: string | undefined };
  }>,
): Set<string> {
  const saidFor: Set<string> = new Set<string>();
  const runIds: Set<string> = new Set<string>();

  for (const entry of entries) {
    if (
      entry.state !== TelemetryAiLogState.Done ||
      !getTelemetryAiLogVerdict(lane, entry) ||
      saidFor.has(entry.insight.id)
    ) {
      continue;
    }

    saidFor.add(entry.insight.id);
    runIds.add(entry.runId);
  }

  return runIds;
}

export const TELEMETRY_AI_LOGS_SHOWING: PluralTemplate = {
  one: "Showing {{shown}} of {{total}} entry",
  other: "Showing {{shown}} of {{total}} entries",
};

export const TELEMETRY_AI_LOGS_COULD_NOT_LOAD: string = translationKey(
  "Could not load the AI activity: {{error}}",
);

// The data-testids of the section's parts.
export const TELEMETRY_AI_TEST_IDS: {
  switches: string;
  fixNeedsInsightsWarning: string;
  readiness: string;
  readinessConnect: string;
  readinessReady: string;
  advancedSection: string;
  rulesTable: string;
  logs: string;
  logEntry: string;
  // An entry's kind ("Pull request", "Investigation"), before its finding.
  logKind: string;
  logVerdict: string;
  // When an entry started, in its own direction (a <bdi>).
  logTime: string;
  logsEmpty: string;
  logsSettings: string;
  logsLoadMore: string;
  runnerHint: string;
} = {
  switches: "telemetry-ai-switches",
  fixNeedsInsightsWarning: "telemetry-ai-fix-needs-insights-warning",
  readiness: "telemetry-ai-readiness",
  readinessConnect: "telemetry-ai-readiness-connect",
  readinessReady: "telemetry-ai-readiness-ready",
  advancedSection: "telemetry-ai-advanced-section",
  rulesTable: "telemetry-ai-rules-table",
  logs: "telemetry-ai-logs",
  logEntry: "telemetry-ai-log-entry",
  logKind: "telemetry-ai-log-kind",
  logVerdict: "telemetry-ai-log-verdict",
  logTime: "telemetry-ai-log-time",
  logsEmpty: "telemetry-ai-logs-empty",
  logsSettings: "telemetry-ai-logs-settings",
  logsLoadMore: "telemetry-ai-logs-load-more",
  runnerHint: "telemetry-ai-runner-hint",
};

// A lane's rules table id: also its saved column preferences' key.
export function getTelemetryAiRulesTableId(lane: TelemetryAiLane): string {
  return `${TELEMETRY_AI_TEST_IDS.rulesTable}-${lane}`;
}
