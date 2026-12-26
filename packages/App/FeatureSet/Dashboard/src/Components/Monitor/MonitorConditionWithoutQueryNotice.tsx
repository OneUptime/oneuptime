import { getMonitorPageRoute } from "./Overview/MonitorOverviewLinks";
import PageMap from "../../Utils/PageMap";
import IconProp from "Common/Types/Icon/IconProp";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import AlertBanner, {
  AlertBannerType,
} from "Common/UI/Components/AlertBanner/AlertBanner";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Navigation from "Common/UI/Utils/Navigation";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import MetricConditionNames, {
  CONDITION_WITHOUT_QUERY_TEXT,
  CONDITION_WITHOUT_QUERY_TITLE,
  ConditionWithoutQuery,
} from "Common/Utils/Monitor/MetricConditionNames";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * A monitor whose criteria compare a query or formula that was deleted
 * (#20119): which criteria, which name, and by what it is judged instead.
 * Above the monitor's Overview and Criteria, until somebody chooses. Criteria
 * that are off judge nothing, so nothing is said of them here.
 */

export const CONDITION_WITHOUT_QUERY_NOTICE_TEST_ID: string =
  "monitor-condition-without-query-notice";
export const CONDITION_WITHOUT_QUERY_BUTTON_TEST_ID: string =
  "monitor-condition-without-query-open-criteria";

export interface ComponentProps {
  monitorType: MonitorType;
  monitorSteps: MonitorSteps | undefined;
  // Given where the criteria are on another page: the notice leads to them.
  monitorId?: ObjectID | undefined;
}

const MonitorConditionWithoutQueryNotice: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const monitorId: ObjectID | undefined = props.monitorId;

  // One for each name in a criteria. "b" and "B" are the same name.
  const sentences: Map<string, string> = new Map<string, string>();

  for (const step of props.monitorSteps?.data?.monitorStepsInstanceArray ||
    []) {
    const conditions: Array<ConditionWithoutQuery> =
      MetricConditionNames.getConditionsWithoutQuery({
        step: step.data,
        monitorType: props.monitorType,
      });

    for (const condition of conditions) {
      const key: string = JSON.stringify([
        condition.criteriaName,
        condition.name.toLowerCase(),
        condition.judgedBy,
      ]);

      if (condition.isOn && !sentences.has(key)) {
        sentences.set(
          key,
          translator.translateTemplate(CONDITION_WITHOUT_QUERY_TEXT, {
            criteria: condition.criteriaName,
            name: condition.name,
            judgedBy: condition.judgedBy,
          }),
        );
      }
    }
  }

  if (!sentences.size) {
    return <></>;
  }

  return (
    <AlertBanner
      type={AlertBannerType.Warning}
      icon={IconProp.Alert}
      title={CONDITION_WITHOUT_QUERY_TITLE}
      dataTestId={CONDITION_WITHOUT_QUERY_NOTICE_TEST_ID}
      rightElement={
        monitorId ? (
          <Button
            title="Open Criteria"
            icon={IconProp.Criteria}
            buttonStyle={ButtonStyleType.NORMAL}
            buttonSize={ButtonSize.Small}
            dataTestId={CONDITION_WITHOUT_QUERY_BUTTON_TEST_ID}
            onClick={() => {
              Navigation.navigate(
                getMonitorPageRoute({
                  pageMap: PageMap.MONITOR_VIEW_CRITERIA,
                  monitorId: monitorId,
                }),
              );
            }}
          />
        ) : undefined
      }
    >
      <>
        {Array.from(sentences).map(
          ([key, sentence]: [string, string]): ReactElement => {
            return <p key={key}>{sentence}</p>;
          },
        )}
      </>
    </AlertBanner>
  );
};

export default MonitorConditionWithoutQueryNotice;
