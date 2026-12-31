import AppLink from "../AppLink/AppLink";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import Tooltip from "Common/UI/Components/Tooltip/Tooltip";
import {
  PluralTemplate,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

const ON_DUTY: string = translationKey("On duty");

const ON_DUTY_FOR: PluralTemplate = {
  one: "On duty for {{count}} policy",
  other: "On duty for {{count}} policies",
};

export interface ComponentProps {
  // How many on-call policies would page the person right now.
  policyCount: number;
}

/*
 * ON DUTY, IN THE TOP BAR (#16254).
 *
 * Being on call is a state, not a notification: it was a line of the bell,
 * found by whoever opened it, and it made a quiet bell look busy. Now it is
 * in sight on every page for as long as it lasts, and there is nothing to
 * see the rest of the time. It opens My On-Call Policies, which says for
 * what.
 *
 * It has its words from xl (1280px). In a narrower bar, where the project's
 * name needs the room, it is its icon alone, and a screen reader still hears
 * the words.
 */
const OnDutyPill: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  if (props.policyCount <= 0) {
    return <></>;
  }

  return (
    <Tooltip
      text={translator.translatePlural(ON_DUTY_FOR, props.policyCount)}
      isTextTranslated={true}
      isShownOnFocusWithin={true}
      isShownOnKeyboardFocusOnly={true}
      placement="bottom"
    >
      <span className="flex flex-none">
        <AppLink
          to={RouteUtil.populateRouteParams(
            RouteMap[PageMap.MY_ON_CALL_POLICIES] as Route,
          )}
          dataTestId="on-duty-pill"
          className="inline-flex h-9 items-center justify-center gap-1.5 whitespace-nowrap rounded-full border border-emerald-200 bg-emerald-50 px-3 text-sm font-medium text-emerald-700 transition-colors duration-150 hover:bg-emerald-100 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-1 max-xl:w-9 max-xl:px-0"
        >
          <Icon icon={IconProp.Call} className="h-4 w-4 flex-none" />
          <span className="max-xl:sr-only">
            {translator.translateText(ON_DUTY)}
          </span>
        </AppLink>
      </span>
    </Tooltip>
  );
};

export default OnDutyPill;
