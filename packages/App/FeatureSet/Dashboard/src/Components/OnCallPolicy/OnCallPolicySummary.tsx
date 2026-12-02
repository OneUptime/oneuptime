import { ON_CALL_SECTION_LABEL_ON_WHITE_CLASS_NAME } from "./OnCallLabelClasses";
import {
  getSummaryRuleId,
  normalizeSummaryId,
  OrderedSummaryResponder,
  orderSummaryResponders,
  sortEscalationRulesInOrder,
  SummaryResponderEntry,
} from "./OnCallPolicySummaryOrder";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import { getFigure } from "Common/UI/Components/EmptyFigure/EmptyFigure";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyEscalationRuleSchedule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicyEscalationRuleTeam from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleTeam";
import OnCallDutyPolicyEscalationRuleUser from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleUser";
import AcknowledgementTimeoutPolicySentence from "./AcknowledgementTimeout/AcknowledgementTimeoutPolicySentence";
import { getAcknowledgementTimeoutMinutes } from "./AcknowledgementTimeout/AcknowledgementTimeout";
import React, { FunctionComponent, ReactElement, useState } from "react";
import useAsyncEffect from "use-async-effect";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";

export interface ComponentProps {
  onCallDutyPolicyId: ObjectID;
  projectId: ObjectID;
}

interface PolicyOverview {
  levels: number;
  timeToFinalLevelMinutes: number;
  repeatEnabled: boolean;
  repeatCount: number;
  /*
   * The acknowledgement timeout in minutes while the policy pages again
   * when what it paged about is acknowledged but not resolved; null while
   * it does not. The narrative ends by saying so.
   */
  acknowledgementTimeoutInMinutes: number | null;
  schedules: Array<OrderedSummaryResponder>;
  teams: Array<OrderedSummaryResponder>;
  users: Array<OrderedSummaryResponder>;
  levelsWithNoResponders: number;
  /*
   * Levels whose only responders are schedules with nobody on call right now.
   * These pass the "has responders" check but would still notify no one.
   */
  levelsUncoveredBySchedule: number;
}

// Compact human duration, e.g. "5 min", "1 hr", "1 hr 30 min".
const formatDuration: (minutes: number, translator: Translator) => string = (
  minutes: number,
  translator: Translator,
): string => {
  if (!minutes || minutes <= 0) {
    return translator.translateTemplate("{{minutes}} min", { minutes: 0 });
  }
  if (minutes < 60) {
    return translator.translateTemplate("{{minutes}} min", {
      minutes: minutes,
    });
  }
  const hours: number = Math.floor(minutes / 60);
  const remaining: number = minutes % 60;
  if (remaining === 0) {
    return translator.translatePlural(
      { one: "{{count}} hr", other: "{{count}} hrs" },
      hours,
    );
  }
  return translator.translateTemplate("{{hours}} hr {{minutes}} min", {
    hours: hours,
    minutes: remaining,
  });
};

const OnCallPolicySummary: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [overview, setOverview] = useState<PolicyOverview | null>(null);

  /*
   * Where a policy that pages nobody is fixed: its Escalation Rules page,
   * which adds the first rule or the responders a rule is missing. Offered
   * where the summary says nobody is paged, so the fix is one click away.
   */
  const getEscalationRulesButton: () => ReactElement = (): ReactElement => {
    return (
      <Button
        title="Go to Escalation Rules"
        icon={IconProp.BarsArrowDown}
        buttonStyle={ButtonStyleType.NORMAL}
        buttonSize={ButtonSize.Small}
        dataTestId="policy-summary-escalation-rules-button"
        onClick={() => {
          Navigation.navigate(
            RouteUtil.populateRouteParams(
              RouteMap[PageMap.ON_CALL_DUTY_POLICY_VIEW_ESCALATION] as Route,
              { modelId: props.onCallDutyPolicyId },
            ),
          );
        }}
      />
    );
  };

  const loadData: () => Promise<void> = async (): Promise<void> => {
    try {
      setIsLoading(true);
      setError("");

      const [rulesResult, userJoins, teamJoins, scheduleJoins, policy]: [
        ListResult<OnCallDutyPolicyEscalationRule>,
        ListResult<OnCallDutyPolicyEscalationRuleUser>,
        ListResult<OnCallDutyPolicyEscalationRuleTeam>,
        ListResult<OnCallDutyPolicyEscalationRuleSchedule>,
        OnCallDutyPolicy | null,
      ] = await Promise.all([
        ModelAPI.getList<OnCallDutyPolicyEscalationRule>({
          modelType: OnCallDutyPolicyEscalationRule,
          query: {
            onCallDutyPolicyId: props.onCallDutyPolicyId,
            projectId: props.projectId,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            escalateAfterInMinutes: true,
            order: true,
          },
          sort: { order: SortOrder.Ascending },
        }),
        ModelAPI.getList<OnCallDutyPolicyEscalationRuleUser>({
          modelType: OnCallDutyPolicyEscalationRuleUser,
          query: { onCallDutyPolicyId: props.onCallDutyPolicyId },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            onCallDutyPolicyEscalationRuleId: true,
            user: { _id: true, name: true, email: true },
          },
          sort: {},
        }),
        ModelAPI.getList<OnCallDutyPolicyEscalationRuleTeam>({
          modelType: OnCallDutyPolicyEscalationRuleTeam,
          query: { onCallDutyPolicyId: props.onCallDutyPolicyId },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            onCallDutyPolicyEscalationRuleId: true,
            team: { _id: true, name: true },
          },
          sort: {},
        }),
        ModelAPI.getList<OnCallDutyPolicyEscalationRuleSchedule>({
          modelType: OnCallDutyPolicyEscalationRuleSchedule,
          query: { onCallDutyPolicyId: props.onCallDutyPolicyId },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            onCallDutyPolicyEscalationRuleId: true,
            onCallDutyPolicySchedule: {
              _id: true,
              name: true,
              // See levelsUncoveredBySchedule below.
              currentUserIdOnRoster: true,
            },
          },
          sort: {},
        }),
        ModelAPI.getItem<OnCallDutyPolicy>({
          modelType: OnCallDutyPolicy,
          id: props.onCallDutyPolicyId,
          select: {
            repeatPolicyIfNoOneAcknowledges: true,
            repeatPolicyIfNoOneAcknowledgesNoOfTimes: true,
            acknowledgementTimeoutInMinutes: true,
          },
        }),
      ]);

      const orderedRules: Array<OnCallDutyPolicyEscalationRule> =
        sortEscalationRulesInOrder(rulesResult.data);

      /*
       * Collect responders per type with their escalation rule ID so they can
       * be deduplicated and ordered by their earliest escalation level, plus
       * track the set of rules that have at least one responder (to flag
       * levels that would notify no one).
       */
      const scheduleEntries: Array<SummaryResponderEntry> = [];
      const teamEntries: Array<SummaryResponderEntry> = [];
      const userEntries: Array<SummaryResponderEntry> = [];
      const rulesWithResponders: Set<string> = new Set<string>();

      /*
       * Rules whose ONLY responders are schedules that currently have nobody on
       * call. Such a rule passes the "has responders" check above — a join row
       * exists — but would notify no one if reached right now, which is exactly
       * the failure this summary is supposed to warn about. Tracked separately
       * from levelsWithNoResponders because the remedy differs: one needs a
       * responder added to the rule, the other needs the schedule's coverage
       * fixed.
       */
      const rulesWithCoveredResponders: Set<string> = new Set<string>();
      const rulesTargetingSchedules: Set<string> = new Set<string>();

      for (const join of scheduleJoins.data) {
        const id: string = normalizeSummaryId(
          join.onCallDutyPolicySchedule?.id ||
            join.onCallDutyPolicySchedule?._id,
        );
        const ruleId: string = normalizeSummaryId(
          join.onCallDutyPolicyEscalationRuleId,
        );
        if (id) {
          scheduleEntries.push({
            id,
            name:
              join.onCallDutyPolicySchedule?.name?.toString() ||
              translator.translateTemplate("On-call schedule"),
            ruleId,
          });
        }
        if (ruleId) {
          rulesWithResponders.add(ruleId);
          rulesTargetingSchedules.add(ruleId);
          if (join.onCallDutyPolicySchedule?.currentUserIdOnRoster) {
            rulesWithCoveredResponders.add(ruleId);
          }
        }
      }
      for (const join of teamJoins.data) {
        const id: string = normalizeSummaryId(join.team?.id || join.team?._id);
        const ruleId: string = normalizeSummaryId(
          join.onCallDutyPolicyEscalationRuleId,
        );
        if (id) {
          teamEntries.push({
            id,
            name:
              join.team?.name?.toString() ||
              translator.translateTemplate("Team"),
            ruleId,
          });
        }
        if (ruleId) {
          rulesWithResponders.add(ruleId);
          // A team responder is reachable regardless of any schedule's coverage.
          rulesWithCoveredResponders.add(ruleId);
        }
      }
      for (const join of userJoins.data) {
        const id: string = normalizeSummaryId(join.user?.id || join.user?._id);
        const ruleId: string = normalizeSummaryId(
          join.onCallDutyPolicyEscalationRuleId,
        );
        if (id) {
          userEntries.push({
            id,
            name:
              join.user?.name?.toString() ||
              join.user?.email?.toString() ||
              translator.translateTemplate("User"),
            ruleId,
          });
        }
        if (ruleId) {
          rulesWithResponders.add(ruleId);
          // A directly-assigned user is reachable regardless of schedule coverage.
          rulesWithCoveredResponders.add(ruleId);
        }
      }

      const levelsWithNoResponders: number = orderedRules.filter(
        (rule: OnCallDutyPolicyEscalationRule) => {
          return !rulesWithResponders.has(getSummaryRuleId(rule));
        },
      ).length;

      /*
       * Time from trigger until the final level is engaged: the sum of the wait
       * times of every level except the last (the last level's wait governs the
       * repeat, not another level). A level with no responders pages nobody,
       * and a run passes it at once, its wait never waited (OnCallEmptyLevel).
       */
      let timeToFinalLevelMinutes: number = 0;
      for (let i: number = 0; i < orderedRules.length - 1; i++) {
        if (!rulesWithResponders.has(getSummaryRuleId(orderedRules[i]!))) {
          continue;
        }

        timeToFinalLevelMinutes += Math.max(
          0,
          orderedRules[i]!.escalateAfterInMinutes || 0,
        );
      }

      /*
       * Levels that DO have responders assigned but would still page nobody
       * right now, because every responder they have is an uncovered schedule.
       */
      const levelsUncoveredBySchedule: number = orderedRules.filter(
        (rule: OnCallDutyPolicyEscalationRule) => {
          const ruleId: string = getSummaryRuleId(rule);
          return (
            rulesTargetingSchedules.has(ruleId) &&
            !rulesWithCoveredResponders.has(ruleId)
          );
        },
      ).length;

      setOverview({
        levels: orderedRules.length,
        timeToFinalLevelMinutes,
        repeatEnabled: Boolean(policy?.repeatPolicyIfNoOneAcknowledges),
        repeatCount: policy?.repeatPolicyIfNoOneAcknowledgesNoOfTimes || 0,
        acknowledgementTimeoutInMinutes: getAcknowledgementTimeoutMinutes({
          acknowledgementTimeoutInMinutes:
            policy?.acknowledgementTimeoutInMinutes,
        }),
        schedules: orderSummaryResponders({
          orderedRules,
          entries: scheduleEntries,
        }),
        teams: orderSummaryResponders({
          orderedRules,
          entries: teamEntries,
        }),
        users: orderSummaryResponders({
          orderedRules,
          entries: userEntries,
        }),
        levelsWithNoResponders,
        levelsUncoveredBySchedule,
      });
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  useAsyncEffect(async () => {
    await loadData();
  }, [props.onCallDutyPolicyId.toString(), props.projectId.toString()]);

  /*
   * A single quiet metric cell in the supporting stat strip. valueClassName lets
   * a cell recolor its figure to reflect state — amber to flag a coverage gap,
   * or a dimmed grey when a capability (repeats) is switched off — so the strip
   * reads as a status row, not just four equal-weight numbers.
   */
  const getMetric: (params: {
    icon: IconProp;
    label: string;
    value: string;
    valueClassName?: string;
  }) => ReactElement = (params: {
    icon: IconProp;
    label: string;
    value: string;
    valueClassName?: string;
  }): ReactElement => {
    return (
      <div className="bg-white px-4 py-3.5">
        <div className={ON_CALL_SECTION_LABEL_ON_WHITE_CLASS_NAME}>
          <Icon icon={params.icon} className="h-3.5 w-3.5 text-gray-400" />
          <span className="truncate">
            {translator.translateText(params.label)}
          </span>
        </div>
        <div
          className={`mt-2 truncate text-xl font-semibold leading-none ${
            params.valueClassName || "text-gray-900"
          }`}
        >
          {getFigure(params.value)}
        </div>
      </div>
    );
  };

  // One responder category (schedules / teams / users) with its chips.
  const getResponderGroup: (params: {
    icon: IconProp;
    iconColor: string;
    label: string;
    responders: Array<OrderedSummaryResponder>;
    dataTestId: string;
  }) => ReactElement = (params: {
    icon: IconProp;
    iconColor: string;
    label: string;
    responders: Array<OrderedSummaryResponder>;
    dataTestId: string;
  }): ReactElement => {
    return (
      <div
        className="flex flex-col gap-2 sm:flex-row sm:items-start sm:gap-4"
        data-testid={params.dataTestId}
      >
        <span
          className={`${ON_CALL_SECTION_LABEL_ON_WHITE_CLASS_NAME} shrink-0 sm:w-40 sm:pt-0.5`}
        >
          <Icon
            icon={params.icon}
            className={`h-3.5 w-3.5 ${params.iconColor}`}
          />
          {translator.translateText(params.label)}
          <span className="text-gray-300">
            <InlineSeparator markOnly />
          </span>
          <span className="tabular-nums text-gray-500">
            {params.responders.length}
          </span>
        </span>
        <div className="flex flex-1 flex-wrap gap-1.5">
          {params.responders.map((responder: OrderedSummaryResponder) => {
            return (
              <Pill
                key={`${params.label}-${responder.id}`}
                text={responder.name}
                isUserContent={true}
                tone={PillTone.Neutral}
                isDotHidden={true}
              />
            );
          })}
        </div>
      </div>
    );
  };

  const getBody: () => ReactElement = (): ReactElement => {
    if (isLoading) {
      return (
        <div className="flex w-full justify-center py-10">
          <DetailListSkeleton fields={4} />
        </div>
      );
    }

    if (error) {
      return <ErrorMessage message={error} onRefreshClick={loadData} />;
    }

    if (!overview) {
      return <></>;
    }

    if (overview.levels === 0) {
      return (
        <div
          className="rounded-xl border border-dashed border-gray-200 bg-gray-50/60 px-4 py-8 text-center"
          data-testid="policy-summary-no-rules"
        >
          <p className="mx-auto max-w-md text-sm leading-relaxed text-gray-600">
            {translator.translateText(
              "This policy has no escalation rules yet, so triggering it will not page anyone.",
            )}
          </p>
          <div className="mt-4 flex justify-center">
            {getEscalationRulesButton()}
          </div>
        </div>
      );
    }

    const totalResponders: number =
      overview.schedules.length + overview.teams.length + overview.users.length;
    const hasResponders: boolean = totalResponders > 0;
    const repeatsEnabled: boolean =
      overview.repeatEnabled && overview.repeatCount > 0;
    const timeToFinalValue: string =
      overview.levels <= 1
        ? EMPTY_VALUE_MARK
        : overview.timeToFinalLevelMinutes > 0
          ? formatDuration(overview.timeToFinalLevelMinutes, translator)
          : translator.translateText("Instant") || "Instant";

    const boldText: (text: string) => ReactElement = (
      text: string,
    ): ReactElement => {
      return <span className="font-semibold text-gray-900">{text}</span>;
    };

    const levelsText: string = translator.translatePlural(
      {
        one: "{{count}} escalation level",
        other: "{{count}} escalation levels",
      },
      overview.levels,
    );

    /*
     * The rest of the narrative: how the alert climbs the levels, whether
     * the policy repeats, and whether it pages again after an
     * acknowledgement - each sentence after a space.
     */
    const getEscalationNarrative: () => ReactElement = (): ReactElement => {
      return (
        <>
          {" "}
          {overview.levels > 1 ? (
            overview.timeToFinalLevelMinutes > 0 ? (
              <TranslatedSentence
                template="The first level is notified immediately; if no one acknowledges, the alert climbs to the final level after {{duration}}."
                slots={{
                  duration: boldText(
                    formatDuration(
                      overview.timeToFinalLevelMinutes,
                      translator,
                    ),
                  ),
                }}
              />
            ) : (
              <TranslatedSentence
                template="The first level is notified immediately; if no one acknowledges, every remaining level is engaged {{rightAway}}."
                slots={{
                  rightAway: boldText(
                    translator.translateText("right away") || "right away",
                  ),
                }}
              />
            )
          ) : (
            translator.translateText(
              "The first level is notified immediately; there are no further levels to escalate to.",
            )
          )}{" "}
          {repeatsEnabled ? (
            <TranslatedSentence
              template="If it is still unacknowledged, the whole policy repeats up to {{times}} before stopping."
              slots={{
                times: boldText(
                  translator.translatePlural(
                    {
                      one: "{{count}} more time",
                      other: "{{count}} more times",
                    },
                    overview.repeatCount,
                  ),
                ),
              }}
            />
          ) : (
            translator.translateText(
              "If it is still unacknowledged after the final level, escalation stops.",
            )
          )}
          {overview.acknowledgementTimeoutInMinutes ? (
            <>
              {" "}
              <AcknowledgementTimeoutPolicySentence
                duration={formatDuration(
                  overview.acknowledgementTimeoutInMinutes,
                  translator,
                )}
              />
            </>
          ) : (
            <></>
          )}
        </>
      );
    };

    return (
      <div>
        {/* Hero narrative — the confident, read-it-in-five-seconds summary. */}
        <p
          className="mb-6 text-base leading-relaxed text-gray-600"
          data-testid="policy-summary-narrative"
        >
          {hasResponders ? (
            <TranslatedSentence
              template="When this policy is triggered, it works through {{levels}} and can page up to {{responders}}."
              slots={{
                levels: boldText(levelsText),
                responders: boldText(
                  translator.translatePlural(
                    {
                      one: "{{count}} responder",
                      other: "{{count}} responders",
                    },
                    totalResponders,
                  ),
                ),
              }}
            />
          ) : (
            <TranslatedSentence
              template="When this policy is triggered, it works through {{levels}}, but {{noResponders}}."
              slots={{
                levels: boldText(levelsText),
                noResponders: (
                  <span className="font-semibold text-amber-700">
                    {translator.translateText("no responders are assigned yet")}
                  </span>
                ),
              }}
            />
          )}
          {/*
           * How the levels climb, repeat and page again - only while there
           * is somebody to page. With no responders a run passes every
           * level at once, pages nobody and stops without repeating
           * (OnCallEmptyLevel): the notice below says so, and the timing
           * would describe a run that never happens.
           */}
          {hasResponders ? getEscalationNarrative() : <></>}
        </p>

        {/* Supporting metrics — a quiet, segmented stat strip. */}
        <div className="mb-6 grid grid-cols-2 gap-px overflow-hidden rounded-xl border border-gray-200 bg-gray-200 sm:grid-cols-4">
          {getMetric({
            icon: IconProp.List,
            label: "Levels",
            value: `${overview.levels}`,
          })}
          {getMetric({
            icon: IconProp.User,
            label: "Responders",
            value: `${totalResponders}`,
            valueClassName: hasResponders ? "text-gray-900" : "text-amber-600",
          })}
          {getMetric({
            icon: IconProp.Clock,
            label: "To final level",
            value: timeToFinalValue,
          })}
          {getMetric({
            icon: IconProp.Reload,
            label: "Repeats",
            value: repeatsEnabled
              ? `${overview.repeatCount}×`
              : translator.translateText("None") || "None",
            valueClassName: repeatsEnabled ? "text-gray-900" : "text-gray-400",
          })}
        </div>

        {/* Responders — a refined, well-grouped list with integrated coverage note. */}
        {hasResponders ? (
          <div className="rounded-xl border border-gray-200 bg-gray-50/60 p-4">
            <div className="mb-3.5 flex items-center justify-between">
              <span className={ON_CALL_SECTION_LABEL_ON_WHITE_CLASS_NAME}>
                {translator.translateText("Who gets paged")}
              </span>
              <span className="text-xs font-medium tabular-nums text-gray-500">
                {translator.translateTemplate("{{count}} total", {
                  count: totalResponders,
                })}
              </span>
            </div>
            <div className="space-y-3.5">
              {overview.schedules.length > 0 &&
                getResponderGroup({
                  icon: IconProp.Calendar,
                  iconColor: "text-indigo-500",
                  label: "On-call",
                  responders: overview.schedules,
                  dataTestId: "policy-summary-responders-schedules",
                })}
              {overview.teams.length > 0 &&
                getResponderGroup({
                  icon: IconProp.Team,
                  iconColor: "text-violet-500",
                  label: "Teams",
                  responders: overview.teams,
                  dataTestId: "policy-summary-responders-teams",
                })}
              {overview.users.length > 0 &&
                getResponderGroup({
                  icon: IconProp.User,
                  iconColor: "text-gray-500",
                  label: "Users",
                  responders: overview.users,
                  dataTestId: "policy-summary-responders-users",
                })}
            </div>
            {overview.levelsWithNoResponders > 0 ? (
              <div
                data-testid="policy-summary-levels-skipped"
                className="mt-4 flex items-start gap-2 border-t border-amber-200/70 pt-3 text-xs leading-relaxed text-amber-700"
              >
                <Icon
                  icon={IconProp.Alert}
                  className="mt-px h-3.5 w-3.5 flex-shrink-0 text-amber-500"
                />
                <span>
                  <TranslatedSentence
                    template={{
                      one: "{{levels}} along the way has no responders, so it is skipped without waiting.",
                      other:
                        "{{levels}} along the way have no responders, so they are skipped without waiting.",
                    }}
                    count={overview.levelsWithNoResponders}
                    slots={{
                      levels: (
                        <span className="font-semibold">
                          {translator.translatePlural(
                            {
                              one: "{{count}} level",
                              other: "{{count}} levels",
                            },
                            overview.levelsWithNoResponders,
                          )}
                        </span>
                      ),
                    }}
                  />
                </span>
              </div>
            ) : (
              <></>
            )}
            {overview.levelsUncoveredBySchedule > 0 ? (
              <div className="mt-4 flex items-start gap-2 border-t border-amber-200/70 pt-3 text-xs leading-relaxed text-amber-700">
                <Icon
                  icon={IconProp.Alert}
                  className="mt-px h-3.5 w-3.5 flex-shrink-0 text-amber-500"
                />
                <span>
                  <TranslatedSentence
                    template={{
                      one: "{{levels}} has responders assigned, but every one of them is an on-call schedule with no one on call right now — so it would still notify no one if reached now.",
                      other:
                        "{{levels}} have responders assigned, but every one of them is an on-call schedule with no one on call right now — so they would still notify no one if reached now.",
                    }}
                    count={overview.levelsUncoveredBySchedule}
                    slots={{
                      levels: (
                        <span className="font-semibold">
                          {translator.translatePlural(
                            {
                              one: "{{count}} level",
                              other: "{{count}} levels",
                            },
                            overview.levelsUncoveredBySchedule,
                          )}
                        </span>
                      ),
                    }}
                  />
                </span>
              </div>
            ) : (
              <></>
            )}
          </div>
        ) : (
          <div
            className="rounded-xl border border-amber-200 bg-amber-50 p-4"
            data-testid="policy-summary-no-responders"
          >
            <div className="flex items-start gap-2.5">
              <Icon
                icon={IconProp.Alert}
                className="mt-0.5 h-4 w-4 flex-shrink-0 text-amber-500"
              />
              <div>
                <p className="text-sm font-semibold text-amber-800">
                  {translator.translateText("No responders are assigned")}
                </p>
                <p className="mt-1 text-sm leading-relaxed text-amber-700">
                  {translator.translateText(
                    "This policy will not page anyone when it is triggered.",
                  )}
                </p>
                {/* Lined up with the text above it. */}
                <div className="mt-3">{getEscalationRulesButton()}</div>
              </div>
            </div>
          </div>
        )}
      </div>
    );
  };

  return (
    <div className="mb-6 rounded-xl border border-gray-200 bg-white shadow-sm">
      {/* Header — plain title, no icon box (matches the standard Card). */}
      <div className="border-b border-gray-100 px-6 py-5">
        <h2 className="text-lg font-semibold text-gray-900">
          {translator.translateText("Policy at a glance")}
        </h2>
        <p className="mt-1.5 text-sm leading-relaxed text-gray-500">
          {translator.translateText(
            "A quick snapshot of how this on-call policy responds when it is triggered.",
          )}
        </p>
      </div>

      {/* Body */}
      <div className="p-6">{getBody()}</div>
    </div>
  );
};

export default OnCallPolicySummary;
