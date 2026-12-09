import {
  SCHEDULE_ON_CALL_HOURS_PLACE,
  SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID,
  ScheduleOnCallHoursCopy,
} from "./ScheduleOnCallHoursCopy";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import Link from "Common/UI/Components/Link/Link";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { getRouteToPageAnchor } from "Common/UI/Utils/PageAnchor";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * "If nobody is meant to be on call outside the layers' active hours, cover
 * only those hours." (#12654)
 *
 * Said once, beside the coverage gaps of a schedule that covers around the
 * clock, when some of them are outside its layers' active hours - an
 * office-hours schedule's evenings and weekends. The link opens the switch
 * on the schedule's Overview (ScheduleOnCallHoursCopy), and on the Overview
 * itself brings it into view where it is (onShowSwitch).
 */

export interface OnCallHoursSuggestionProps {
  scheduleId: ObjectID;
  // On the page the switch is on: brings it into view there.
  onShowSwitch?: (() => void) | undefined;
  // In a banner of its own colour; left out, quiet gray text.
  className?: string | undefined;
}

const OnCallHoursSuggestion: FunctionComponent<OnCallHoursSuggestionProps> = (
  props: OnCallHoursSuggestionProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const route: Route = getRouteToPageAnchor(
    RouteUtil.populateRouteParams(
      RouteMap[PageMap.ON_CALL_DUTY_SCHEDULE_VIEW] as Route,
      { modelId: props.scheduleId },
    ),
    SCHEDULE_ON_CALL_HOURS_PLACE,
  );

  return (
    <p
      className={props.className || "text-xs text-gray-600"}
      data-testid={SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID}
    >
      <TranslatedSentence
        template={ScheduleOnCallHoursCopy.suggestion}
        slots={{
          link: (
            <Link
              to={route}
              onClick={props.onShowSwitch}
              className="font-medium text-indigo-600 hover:underline"
              dataTestId={`${SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID}-link`}
            >
              {translator.translateText(ScheduleOnCallHoursCopy.suggestionLink)}
            </Link>
          ),
        }}
      />
    </p>
  );
};

export default OnCallHoursSuggestion;
