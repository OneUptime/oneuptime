import Project from "Common/Models/DatabaseModels/Project";
import {
  TELEMETRY_AI_LANES,
  TelemetryAiLane,
  TelemetryAiSwitchColumn,
} from "Common/Types/AI/TelemetryAi";
import AdvancedPageSection from "Common/UI/Components/AdvancedPageSection/AdvancedPageSection";
import {
  FoldedSectionItem,
  foldedSectionItem,
} from "Common/UI/Components/FoldedSection/FoldedSectionItem";
import { ModelSwitchColumn } from "Common/UI/Components/ModelSwitch/ModelSwitchUtil";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useState,
} from "react";
import ProjectAiNotice from "../AISettings/ProjectAiNotice";
import { ProjectAiSwitchDefinition } from "../AISettings/ProjectAiSettingsCopy";
import ProjectAiSwitchesCard from "../AISettings/ProjectAiSwitchesCard";
import {
  TELEMETRY_AI_FIX_NEEDS_INSIGHTS_WARNING,
  TELEMETRY_AI_LANE_COPY,
  TELEMETRY_AI_RULES_CARD_TITLE,
  TELEMETRY_AI_SWITCHES,
  TELEMETRY_AI_SWITCHES_CARD_TITLE,
  TELEMETRY_AI_TEST_IDS,
  TelemetryAiLaneCopy,
  getTelemetryAiRulesTableId,
} from "./TelemetryAiCopy";
import TelemetryAiReadiness, {
  TelemetryAiReadinessState,
  isTelemetryAiReadinessShown,
  useTelemetryAiReadiness,
} from "./TelemetryAiReadiness";
import TelemetryAiRulesTable from "./TelemetryAiRulesTable";
import { useAiRulesFixNothingSwitchWarning } from "../AISettings/AiRulesFixNothingWarning";
import { AiRulesFixNothingLaneKind } from "../AISettings/AiRulesFixNothing";

/*
 * A telemetry product's AI → Settings - the Profiler's first: what
 * OneUptime AI does with the problems OneUptime finds in the product's data,
 * as the incidents' AI settings say it.
 *
 *   - Enable AI's notice, only while it is off (or the project has no LLM
 *     provider): with it off, the problems are still found, and nothing
 *     else happens;
 *   - the lane's two switches - finding insights (on by default, read-only)
 *     and opening pull requests (off by default, opt-in) - which save the
 *     moment they are flipped; under them, inside the card, whether OneUptime
 *     AI can open pull requests now, and what to do first when it cannot
 *     (TelemetryAiReadiness) - only while both switches and Enable AI are on,
 *     since otherwise no pull requests are opened;
 *   - folded under More settings, the lane's AI rules (TelemetryAiRulesTable):
 *     which services' problems it works on, when, and whether it opens pull
 *     requests on its own. The folded header names the table, as a chip
 *     with how many rules are on once there are any, and - with none - says
 *     what OneUptime AI does without them.
 */

export interface ComponentProps {
  lane: TelemetryAiLane;
}

// The folded header's one card: the rules, as a chip once there are any.
export function getTelemetryAiAdvancedItems(
  lane: TelemetryAiLane,
  ruleCount: number | null,
): Array<FoldedSectionItem> {
  const count: number = ruleCount && ruleCount > 0 ? Math.floor(ruleCount) : 0;

  return [
    foldedSectionItem(TELEMETRY_AI_RULES_CARD_TITLE, {
      key: getTelemetryAiRulesTableId(lane),
      isSet: count > 0,
      value: count > 0 ? String(count) : undefined,
    }),
  ];
}

/*
 * What the folded header says the defaults do: only once the rules have
 * been counted and there are none.
 */
export function getTelemetryAiAdvancedSummary(
  lane: TelemetryAiLane,
  ruleCount: number | null,
): string | undefined {
  return ruleCount === 0
    ? TELEMETRY_AI_LANE_COPY[lane].advancedDefaultsSummary
    : undefined;
}

const TelemetryAiSettingsPage: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const copy: TelemetryAiLaneCopy = TELEMETRY_AI_LANE_COPY[props.lane];
  const insightsSwitchColumn: string =
    TELEMETRY_AI_LANES[props.lane].insightsSwitchColumn;
  const fixSwitchColumn: string =
    TELEMETRY_AI_LANES[props.lane].fixSwitchColumn;
  const insightsSwitchTitle: string =
    TELEMETRY_AI_SWITCHES[props.lane].find(
      (sw: ProjectAiSwitchDefinition<TelemetryAiSwitchColumn>): boolean => {
        return sw.column === insightsSwitchColumn;
      },
    )?.title || "";

  const [ruleCount, setRuleCount] = useState<number | null>(null);
  const readiness: TelemetryAiReadinessState = useTelemetryAiReadiness(
    props.lane,
  );
  // Where the lane's two switches are on screen: null until the card reads them.
  const [isInsightsOn, setIsInsightsOn] = useState<boolean | null>(null);
  const [isFixOn, setIsFixOn] = useState<boolean | null>(null);
  /*
   * With rules that all say Don't fix, the lane finds and looks into its
   * problems and opens no pull request on its own, while its fix switch is
   * on: the switch says so (AiRulesFixNothing).
   */
  const fixNothing: {
    getWarning: (column: string, isOn: boolean) => ReactNode;
    refresh: () => void;
  } = useAiRulesFixNothingSwitchWarning({
    triggerEntityType: TELEMETRY_AI_LANES[props.lane].triggerEntityType,
    switchColumn: fixSwitchColumn,
    kind: AiRulesFixNothingLaneKind.Telemetry,
    rulesAnchor: getTelemetryAiRulesTableId(props.lane),
  });

  const getSwitchWarning: (
    column: ModelSwitchColumn<Project>,
    isOn: boolean,
  ) => ReactNode = (
    column: ModelSwitchColumn<Project>,
    isOn: boolean,
  ): ReactNode => {
    if (column === fixSwitchColumn && isOn && isInsightsOn === false) {
      return (
        <span data-testid={TELEMETRY_AI_TEST_IDS.fixNeedsInsightsWarning}>
          {translator.translateTemplate(
            TELEMETRY_AI_FIX_NEEDS_INSIGHTS_WARNING,
            {
              switchTitle:
                translator.translateText(insightsSwitchTitle) ||
                insightsSwitchTitle,
            },
          )}
        </span>
      );
    }

    return fixNothing.getWarning(column, isOn);
  };

  return (
    <>
      <ProjectAiNotice context={copy.noticeContext} />

      <ProjectAiSwitchesCard
        cardTitle={TELEMETRY_AI_SWITCHES_CARD_TITLE}
        cardDescription={copy.switchesCardDescription}
        switches={TELEMETRY_AI_SWITCHES[props.lane]}
        getWarning={getSwitchWarning}
        onChange={(column: ModelSwitchColumn<Project>, isOn: boolean): void => {
          if (column === insightsSwitchColumn) {
            setIsInsightsOn(isOn);
          }

          if (column === fixSwitchColumn) {
            setIsFixOn(isOn);
          }
        }}
        details={
          isTelemetryAiReadinessShown(readiness, isInsightsOn, isFixOn) ? (
            <TelemetryAiReadiness state={readiness} />
          ) : undefined
        }
        dataTestId={TELEMETRY_AI_TEST_IDS.switches}
      />

      <AdvancedPageSection
        description={copy.advancedDescription}
        items={getTelemetryAiAdvancedItems(props.lane, ruleCount)}
        summary={getTelemetryAiAdvancedSummary(props.lane, ruleCount)}
        dataTestId={TELEMETRY_AI_TEST_IDS.advancedSection}
      >
        <TelemetryAiRulesTable
          lane={props.lane}
          onRulesLoaded={(count: number): void => {
            setRuleCount(count);
            // A rule added, changed or turned off: read what they fix again.
            fixNothing.refresh();
          }}
        />
      </AdvancedPageSection>
    </>
  );
};

export default TelemetryAiSettingsPage;
