import AppLink from "../../AppLink/AppLink";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import AlertBanner, {
  AlertBannerType,
} from "Common/UI/Components/AlertBanner/AlertBanner";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import {
  PluralTemplate,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import { MonitorsThatDiffer } from "./MonitorTemplateChangeApi";

/*
 * THE LINKED MONITORS THAT DO NOT HAVE WHAT THEIR TEMPLATE SAYS (#16490).
 *
 * A monitor has a copy of its template's criteria, and an edit of the
 * template reaches it when somebody syncs. Nothing said so: a template that
 * was given an incident to open stood above thousands of monitors that
 * opened none. Above the criteria and above the interval of a template, while
 * any linked monitor differs, with the sync.
 */

export const MONITORS_THAT_DIFFER: {
  criteria: PluralTemplate;
  interval: PluralTemplate;
} = {
  criteria: {
    one: "{{count}} of {{total}} linked monitors does not use these criteria",
    other: "{{count}} of {{total}} linked monitors do not use these criteria",
  },
  interval: {
    one: "{{count}} of {{total}} linked monitors does not use this interval and probe agreement",
    other:
      "{{count}} of {{total}} linked monitors do not use this interval and probe agreement",
  },
};

export const DIFFERENT_UNTIL_SYNCED: string = translationKey(
  "An edit of the template reaches them when you sync it.",
);

export interface ComponentProps {
  sentence: PluralTemplate;
  linkedMonitors: number;
  differ: MonitorsThatDiffer;
  // The sync's button, as the card below would draw it.
  buttonTitle: string;
  // Whether that title is in the reader's words already.
  isButtonTitleTranslated: boolean;
  onSync: () => void;
  dataTestId: string;
}

const MonitorsThatDifferNotice: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  // A few are named, each a link to its own page. Of many, only the number.
  const isEachNamed: boolean =
    props.differ.monitors.length === props.differ.count;

  return (
    <AlertBanner
      type={AlertBannerType.Info}
      title={translator.translatePlural(props.sentence, props.differ.count, {
        total: translator.formatNumber(props.linkedMonitors),
      })}
      isTitleTranslated={true}
      className="mb-5"
      dataTestId={props.dataTestId}
      rightElement={
        <Button
          title={props.buttonTitle}
          isTitleTranslated={props.isButtonTitleTranslated}
          icon={IconProp.Refresh}
          buttonStyle={ButtonStyleType.NORMAL}
          buttonSize={ButtonSize.Small}
          onClick={props.onSync}
        />
      }
    >
      <>
        <p>{translator.translateText(DIFFERENT_UNTIL_SYNCED)}</p>
        {isEachNamed && (
          <ul className="mt-1 flex flex-wrap gap-x-3 gap-y-1">
            {props.differ.monitors.map(
              (monitor: { id: string; name: string }): ReactElement => {
                return (
                  <li key={monitor.id} className="min-w-0 break-words">
                    <AppLink
                      to={RouteUtil.populateRouteParams(
                        RouteMap[PageMap.MONITOR_VIEW_CRITERIA] as Route,
                        { modelId: new ObjectID(monitor.id) },
                      )}
                      className="font-medium text-indigo-600 hover:text-indigo-700 hover:underline"
                    >
                      <IsolatedText text={monitor.name} />
                    </AppLink>
                  </li>
                );
              },
            )}
          </ul>
        )}
      </>
    </AlertBanner>
  );
};

export default MonitorsThatDifferNotice;
