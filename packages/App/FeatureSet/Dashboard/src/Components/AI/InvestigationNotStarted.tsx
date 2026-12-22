import { InvestigationStatusIndicator } from "./InvestigationStatusBadge";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import InvestigationNotStartedReason, {
  InvestigationNotStartedCode,
  InvestigationNotStartedFacts,
} from "Common/Types/AI/InvestigationNotStartedReason";
import {
  getInvestigationNotStartedWords,
  InvestigationNotStartedWords,
  WORDED_NOT_STARTED_CODES,
} from "./InvestigationNotStartedWords";
import Project from "Common/Models/DatabaseModels/Project";
import { PROJECT_AI_DAILY_TOKEN_LIMIT_COLUMN } from "Common/Types/AI/ProjectAiDailyLimits";
import { PROJECT_BALANCE_RECHARGE_PERMISSIONS } from "Common/Utils/Project/ProjectBalance";
import { WHO_CAN_ADD_AI_CREDITS } from "../ProjectBalance/ProjectBalanceCopy";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import Permission from "Common/Types/Permission";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import PermissionGate from "Common/UI/Utils/PermissionGate";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import readAsWritten from "Common/UI/Components/IsolatedText/ReadAsWritten";
import OneUptimeDate from "Common/Types/Date";

interface ComponentProps {
  subjectType: "incident" | "alert";
  reason: InvestigationNotStartedReason | null;
  isLoading: boolean;
  hasError: boolean;
  hasSuccessfulResponse: boolean;
  isRefreshing: boolean;
  onRefresh: () => void;
}

export interface InvestigationNotStartedStatus {
  text: string;
  indicator: InvestigationStatusIndicator;
}

/*
 * What the card's status pill says while there is no run to show: the card
 * is still asking, the answer could not be loaded, or nothing ran.
 */
export function getInvestigationNotStartedStatus(data: {
  isLoading: boolean;
  hasError: boolean;
  hasSuccessfulResponse: boolean;
}): InvestigationNotStartedStatus {
  if (data.isLoading) {
    return { text: "Checking", indicator: "checking" };
  }

  if (data.hasError && !data.hasSuccessfulResponse) {
    return { text: "Unable to check", indicator: "attention" };
  }

  return { text: "Not investigated", indicator: "idle" };
}

export interface SettingsAction {
  // An English key, translated where it is drawn.
  label: string;
  page: PageMap;
  permissions: Array<Permission>;
  /*
   * Shown instead of the link to people who lack `permissions`, so it must
   * name who can act — a Project Admin cannot turn AI on or add credits.
   * An English key, translated where it is drawn.
   */
  whoCanAct: string;
}

const PROJECT_ADMIN_CAN_ACT: string = translationKey(
  "A Project Admin can review these settings.",
);

/*
 * A reason's code: lowercase words joined by underscores. A code the card
 * does not word yet - one a newer server sends - is still a reason, drawn
 * in the server's own English.
 */
const REASON_CODE: RegExp = /^[a-z][a-z0-9_]{0,63}$/;

const FACT_NAMES: ReadonlyArray<
  "severityName" | "minimumSeverityName" | "coveringAlertNumber"
> = ["severityName", "minimumSeverityName", "coveringAlertNumber"];

const FACT_COUNTS: ReadonlyArray<"cooldownWindowMinutes" | "dailyTokenLimit"> =
  ["cooldownWindowMinutes", "dailyTokenLimit"];

// Whether the card words this code itself (InvestigationNotStartedWords).
export function isWordedInvestigationNotStartedCode(
  code: string | undefined,
): code is InvestigationNotStartedCode {
  return WORDED_NOT_STARTED_CODES.includes(code as InvestigationNotStartedCode);
}

/*
 * The facts sent with a reason, each kept only when it has the shape the
 * server sends: a name, or a count that is not negative.
 */
export function parseInvestigationNotStartedFacts(
  value: unknown,
): InvestigationNotStartedFacts | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    return undefined;
  }

  const raw: Record<string, unknown> = value as Record<string, unknown>;
  const facts: InvestigationNotStartedFacts = {};

  for (const key of FACT_NAMES) {
    const name: unknown = raw[key];

    if (typeof name === "string" && name.trim()) {
      facts[key] = name;
    }
  }

  for (const key of FACT_COUNTS) {
    const count: unknown = raw[key];

    if (typeof count === "number" && Number.isFinite(count) && count >= 0) {
      facts[key] = count;
    }
  }

  return Object.keys(facts).length > 0 ? facts : undefined;
}

/*
 * Treat missing/malformed data from an older API replica as unknown, never as
 * a disabled feature. All server-authored copy is rendered as plain text. A
 * code the card does not know is kept: its sentences are the server's.
 */
export function parseInvestigationNotStartedReason(
  value: unknown,
): InvestigationNotStartedReason | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    return null;
  }

  const reason: Partial<InvestigationNotStartedReason> = value;
  if (
    typeof reason.code !== "string" ||
    !REASON_CODE.test(reason.code) ||
    typeof reason.title !== "string" ||
    !reason.title.trim() ||
    typeof reason.description !== "string" ||
    !reason.description.trim() ||
    typeof reason.nextStep !== "string" ||
    !reason.nextStep.trim() ||
    !["recorded", "current_configuration", "unknown"].includes(
      reason.source || "",
    ) ||
    typeof reason.evaluatedAt !== "string" ||
    !Number.isFinite(Date.parse(reason.evaluatedAt))
  ) {
    return null;
  }

  const parsed: InvestigationNotStartedReason = {
    ...(reason as InvestigationNotStartedReason),
  };
  const facts: InvestigationNotStartedFacts | undefined =
    parseInvestigationNotStartedFacts(reason.facts);

  delete parsed.facts;

  return facts ? { ...parsed, facts } : parsed;
}

/*
 * When the decision was taken, as every other date and time on the
 * Dashboard writes it (OneUptimeDate): in the reader's zone, on their 12- or
 * 24-hour clock and in their language - "Sep 17, 2026, 12:24 PM", "17.
 * Sept. 2026, 05:14". Written with the language's own clock and the
 * browser's zone, it read "5:14" in German, French or British English
 * beside a table's "05:14" (issue #7649). Null for a time the server did
 * not send as one.
 */
export function formatInvestigationCheckedAt(
  evaluatedAt: string,
): string | null {
  const time: number = Date.parse(evaluatedAt);

  if (!Number.isFinite(time)) {
    return null;
  }

  return OneUptimeDate.getDateAsLocalShortDateTimeString(new Date(time), {
    showYear: true,
  });
}

/*
 * Who may flip the project's AI switch, from the column's own update access
 * control, so the link is offered to exactly the people whose save the
 * server accepts.
 */
function getEnableAiUpdatePermissions(): Array<Permission> {
  return new Project().getColumnAccessControlFor("enableAi")?.update || [];
}

/*
 * Who may change the project's own daily AI limits, the same way: from the
 * token limit column's update access control.
 */
function getDailyAiLimitUpdatePermissions(): Array<Permission> {
  return (
    new Project().getColumnAccessControlFor(PROJECT_AI_DAILY_TOKEN_LIMIT_COLUMN)
      ?.update || []
  );
}

export function getSettingsAction(
  code: InvestigationNotStartedCode,
  subjectType: "incident" | "alert",
): SettingsAction | null {
  /*
   * The project's AI switch lives on Project Settings → AI → AI Features, which
   * every install shows (AI Credits is listed only when billing is on).
   */
  if (code === "ai_disabled") {
    return {
      label: "Go to Project Settings → AI → AI Features",
      page: PageMap.SETTINGS_AI_FEATURES,
      permissions: getEnableAiUpdatePermissions(),
      whoCanAct: translationKey(
        "A Project Owner or someone with Manage Billing can turn AI on in Project Settings → AI → AI Features.",
      ),
    };
  }

  /*
   * Only produced when billing is on, which is exactly when AI Credits is
   * in the settings menu. Recharging takes the permissions AIBillingAPI's
   * /ai/recharge checks (Utils/Project/ProjectBalance), and everyone else is
   * told who has them.
   */
  if (code === "insufficient_ai_balance") {
    return {
      label: "Add AI credits",
      page: PageMap.SETTINGS_AI_CREDITS,
      permissions: [...PROJECT_BALANCE_RECHARGE_PERMISSIONS],
      whoCanAct: WHO_CAN_ADD_AI_CREDITS,
    };
  }

  /*
   * The project's own daily AI limits live under More settings on Project
   * Settings → AI Features, which every install shows.
   */
  if (code === "project_daily_limit_reached") {
    return {
      label: "Go to Project Settings → AI → AI Features",
      page: PageMap.SETTINGS_AI_FEATURES,
      permissions: getDailyAiLimitUpdatePermissions(),
      whoCanAct: translationKey(
        "A Project Owner or someone with Manage Billing can change the project's daily AI limits in Project Settings → AI → AI Features.",
      ),
    };
  }

  /*
   * The page is LLM Providers, and the card's words name it so: the same
   * link a security case's AI triage offers.
   */
  if (code === "provider_missing") {
    return {
      label: "Set up an LLM provider",
      page: PageMap.SETTINGS_AI_LLM_PROVIDERS,
      permissions: [
        Permission.ProjectOwner,
        Permission.ProjectAdmin,
        Permission.ProjectMember,
        Permission.SettingsAdmin,
        Permission.SettingsMember,
        Permission.CreateProjectLlm,
      ],
      whoCanAct: PROJECT_ADMIN_CAN_ACT,
    };
  }

  /*
   * No setting would have changed these, so there is no page to send anyone
   * to - a record created already resolved, or one another's investigation
   * covers, among them: the reason's own next step says what to do.
   */
  if (
    code === "budget_check_failed" ||
    code === "enqueue_failed" ||
    code === "eligibility_check_failed" ||
    code === "created_resolved" ||
    code === "covered_by_investigation"
  ) {
    return null;
  }

  return {
    label:
      subjectType === "alert"
        ? "Review alert AI settings"
        : "Review incident AI settings",
    page:
      subjectType === "alert"
        ? PageMap.ALERTS_SETTINGS_AI
        : PageMap.INCIDENTS_SETTINGS_AI,
    permissions: [Permission.ProjectOwner, Permission.ProjectAdmin],
    whoCanAct: PROJECT_ADMIN_CAN_ACT,
  };
}

/*
 * What the AI Investigation card says when there is no run to show: why
 * OneUptime AI did not investigate (or that the card is still asking, or
 * could not find out), and what a reader can do about it.
 *
 * It is the card's body, not a card: InvestigationPanel draws the one card,
 * its header and its status pill for every state, and closes it with the
 * conversation. This state used to be a card of its own, with the
 * conversation in a second card under it.
 */
const InvestigationNotStarted: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { subjectType, isLoading, hasError, hasSuccessfulResponse } = props;
  const isUnavailable: boolean = hasError && !hasSuccessfulResponse;
  const isIncident: boolean = subjectType === "incident";
  const reason: InvestigationNotStartedReason | null = props.reason;
  /*
   * The reason in the reader's language, worded here from its code and its
   * facts (InvestigationNotStartedWords); the server's own English only for
   * a code the Dashboard does not word yet.
   */
  const words: InvestigationNotStartedWords | null =
    reason && !isLoading && !isUnavailable
      ? getInvestigationNotStartedWords({ reason, subjectType, translator })
      : null;
  const title: string = isLoading
    ? (translator.translateText("Checking investigation status…") as string)
    : isUnavailable
      ? (translator.translateText(
          "Investigation status is unavailable",
        ) as string)
      : words?.title ||
        reason?.title ||
        (translator.translateText(
          "No investigation has been recorded",
        ) as string);
  let description: string = "";

  if (isLoading) {
    description = translator.translateText(
      isIncident
        ? "Checking whether OneUptime AI has investigated this incident."
        : "Checking whether OneUptime AI has investigated this alert.",
    ) as string;
  } else if (isUnavailable) {
    description = translator.translateText(
      "We could not load the investigation status. This does not mean AI is disabled or that the investigation was skipped.",
    ) as string;
  } else {
    description =
      words?.description ||
      reason?.description ||
      (translator.translateText(
        isIncident
          ? "There is no AI investigation linked to this incident, and no recorded explanation is available. It may have been created before automatic investigation was enabled, or before reasons were recorded."
          : "There is no AI investigation linked to this alert, and no recorded explanation is available. It may have been created before automatic investigation was enabled, or before reasons were recorded.",
      ) as string);
  }

  const nextStep: string =
    words?.nextStep ||
    reason?.nextStep ||
    (translator.translateText(
      "Review the investigation settings and AI logs. Enabling automatic investigation applies to new events; it does not automatically investigate older ones.",
    ) as string);
  /*
   * A code the card does not know points nowhere: its next step is the
   * server's, and the card cannot tell which page that step means.
   */
  const action: SettingsAction | null =
    !isLoading &&
    !isUnavailable &&
    (!reason || isWordedInvestigationNotStartedCode(reason.code))
      ? getSettingsAction(reason?.code || "no_run_recorded", subjectType)
      : null;
  const canReviewSettings: boolean = Boolean(
    action && PermissionGate.holdsAnyOf(action.permissions),
  );
  /*
   * A decision taken when an investigation rule's wait ended (issue #5074)
   * rather than when the record was created says so.
   */
  const sourceLabel: string = translator.translateText(
    reason?.source === "recorded"
      ? reason.decidedAfterWaitMinutes
        ? "Decision recorded when the wait ended"
        : "Decision recorded at creation"
      : reason?.source === "current_configuration"
        ? "Based on current settings"
        : "No recorded decision",
  ) as string;
  const checkedAt: string | null = reason
    ? formatInvestigationCheckedAt(reason.evaluatedAt)
    : null;

  return (
    <div
      aria-live="polite"
      data-testid="investigation-not-started"
      className="space-y-6"
    >
      <div>
        {/*
         * The card's own words read as the page does. The server's English,
         * for a code the card does not word yet, reads as written on an
         * Arabic page, its full stop at its end (ReadAsWritten).
         */}
        <h3 className="text-sm font-semibold text-gray-900">
          {readAsWritten(title, translator.language)}
        </h3>
        <p className="mt-1 text-sm leading-6 text-gray-600">
          {readAsWritten(description, translator.language)}
        </p>
        {!isLoading && !isUnavailable ? (
          <div className="mt-3 flex flex-wrap items-center gap-x-1.5 gap-y-1 text-xs leading-relaxed text-gray-500">
            <Icon icon={IconProp.Clock} className="h-3.5 w-3.5" />
            <span>{sourceLabel}</span>
            {checkedAt && reason ? (
              <>
                <span aria-hidden="true">
                  <InlineSeparator markOnly />
                </span>
                <time dateTime={reason.evaluatedAt}>{checkedAt}</time>
              </>
            ) : null}
          </div>
        ) : null}
        {reason?.source === "current_configuration" &&
        !isLoading &&
        !isUnavailable ? (
          <p className="mt-1 text-xs leading-relaxed text-gray-500">
            {translator.translateText(
              isIncident
                ? "Settings may have changed since this incident was created; this is not a recorded decision from that time."
                : "Settings may have changed since this alert was created; this is not a recorded decision from that time.",
            )}
          </p>
        ) : null}
      </div>

      {!isLoading && !isUnavailable ? (
        <div>
          <h3 className="text-sm font-semibold text-gray-900">
            {translator.translateText("What you can do")}
          </h3>
          <p className="mt-1 text-sm leading-6 text-gray-600">
            {readAsWritten(nextStep, translator.language)}
          </p>
          {action && canReviewSettings ? (
            <Link
              to={RouteUtil.populateRouteParams(RouteMap[action.page] as Route)}
              className="mt-2 inline-flex items-center gap-1.5 rounded text-sm font-medium text-indigo-600 hover:text-indigo-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2"
            >
              <span>{translator.translateText(action.label)}</span>
              <Icon icon={IconProp.ArrowRight} className="h-4 w-4" />
            </Link>
          ) : action ? (
            <p className="mt-2 text-xs leading-relaxed text-gray-500">
              {translator.translateText(action.whoCanAct)}
            </p>
          ) : null}
        </div>
      ) : null}

      {hasError && !isLoading ? (
        <div className="flex flex-wrap items-center justify-between gap-3 border-t border-gray-200 pt-5">
          {/* A div, not a p: Icon renders its own div around the svg. */}
          <div className="flex min-w-0 items-start gap-2 text-sm leading-6 text-gray-700">
            <Icon
              icon={IconProp.Alert}
              className="mt-1 h-4 w-4 flex-shrink-0 text-amber-500"
            />
            <p>
              {hasSuccessfulResponse
                ? translator.translateText(
                    "Could not refresh this status. Showing the last successful check.",
                  )
                : translator.translateText(
                    "Try again to check this investigation.",
                  )}
            </p>
          </div>
          <Button
            title="Retry"
            ariaLabel="Retry investigation status"
            icon={IconProp.Refresh}
            buttonSize={ButtonSize.Small}
            buttonStyle={ButtonStyleType.OUTLINE}
            isLoading={props.isRefreshing}
            disabled={props.isRefreshing}
            onClick={props.onRefresh}
          />
        </div>
      ) : null}
    </div>
  );
};

export default InvestigationNotStarted;
