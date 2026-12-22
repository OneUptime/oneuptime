import SloBudgetBar, { SLO_BUDGET_TIER_TEXT_CLASS } from "./SloBudgetBar";
import { getErrorBudgetRemainingOfTotalInLanguage } from "./SloOverviewTextInLanguage";
import { getRequestBudgetRemainingOfTotalInLanguage } from "./SloRequestTextInLanguage";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import TableEmptyValue, {
  getValueOrQuietDash,
} from "Common/UI/Components/Table/TableEmptyValue";
import { SentenceOptions, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { getSloBudgetTier, SloBudgetTier } from "Common/Utils/Slo/SloHealth";
import { isEventSliType } from "Common/Utils/Slo/SloRequestSli";
import {
  formatSloPercent,
  SLI_DECIMALS,
} from "Common/Utils/Slo/SloWidgetFormat";
import React, { FunctionComponent, ReactElement } from "react";

const SUBLINE_OPTIONS: SentenceOptions = { setsValuesApart: true };

export interface ComponentProps {
  slo: ServiceLevelObjective;
}

/*
 * Inline Budget Remaining cell for live SLO tables: shows the tier-coloured
 * percentage, a compact visual SloBudgetBar with its per-SLO at-risk threshold
 * tick, and a concise muted subline naming the remaining downtime or error
 * events in the reader's language.
 */
const SloBudgetRemainingCell: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const slo: ServiceLevelObjective = props.slo;
  const remaining: number | undefined | null =
    slo.errorBudgetRemainingPercentage;

  if (remaining === undefined || remaining === null) {
    return <TableEmptyValue />;
  }

  const tier: SloBudgetTier = getSloBudgetTier({
    errorBudgetRemainingPercentage: remaining,
    atRiskThresholdPercentage: slo.atRiskThresholdPercentage,
  });

  const formattedPercentage: string =
    formatSloPercent(remaining, SLI_DECIMALS, translator) ?? EMPTY_VALUE_MARK;

  const isRequestSlo: boolean = isEventSliType(slo.sliType);

  const subline: string | null = isRequestSlo
    ? getRequestBudgetRemainingOfTotalInLanguage(
        {
          sliType: slo.sliType,
          remainingEvents: slo.errorBudgetRemainingEvents,
          totalEvents: slo.errorBudgetTotalEvents,
        },
        translator,
        SUBLINE_OPTIONS,
      )
    : getErrorBudgetRemainingOfTotalInLanguage(
        {
          remainingSeconds: slo.errorBudgetRemainingSeconds,
          totalSeconds: slo.errorBudgetTotalSeconds,
        },
        translator,
        SUBLINE_OPTIONS,
      );

  return (
    <div
      data-testid="slo-budget-remaining-cell"
      className="min-w-[8.5rem] max-w-[13rem]"
    >
      <span
        data-testid="slo-budget-remaining-percentage"
        className={`block text-sm font-medium tabular-nums ${SLO_BUDGET_TIER_TEXT_CLASS[tier]}`}
      >
        {getValueOrQuietDash(formattedPercentage)}
      </span>
      <SloBudgetBar
        isCompact={true}
        className="mt-1.5"
        errorBudgetRemainingPercentage={remaining}
        atRiskThresholdPercentage={slo.atRiskThresholdPercentage}
      />
      {subline ? (
        <span
          data-testid="slo-budget-remaining-subline"
          className="mt-1 block truncate text-xs text-gray-500 tabular-nums"
          title={subline}
        >
          {subline}
        </span>
      ) : (
        <></>
      )}
    </div>
  );
};

export default SloBudgetRemainingCell;
