import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import ObjectID from "Common/Types/ObjectID";
import Card from "Common/UI/Components/Card/Card";
import { useCardRuledListClassName } from "Common/UI/Components/Card/CardSurface";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  RecommendationStatus,
  RecommendationViewModel,
} from "../Recommendations/RecommendationViewModel";
import { getResourcePartAlertsToTurnOn } from "./ResourcePartAlertStatus";

/*
 * "Will I hear about it when this part is in trouble?" on a part's own page:
 * the resource's recommended alerts that watch parts of this kind, which of
 * them are on, and one step to turn on the rest - the resource's
 * Recommendations page, opened with those alerts already ticked, where one
 * button creates them. Each alert is one monitor on the resource that fires
 * for every part that crosses it, which the card's description says.
 *
 * It is supplementary: when the monitors cannot be read (a role without
 * monitor access) the card is left out rather than showing an error. An
 * alert that is not set up reads grey, as "Not set up" does everywhere in
 * the product: a row of amber pills would read as that many warnings, and
 * the one button is what to do about them.
 */

export const RESOURCE_PART_TURN_ON_CLASS_NAME: string =
  "inline-flex items-center gap-1.5 rounded-md border border-gray-300 bg-white px-3 py-2 text-sm font-medium text-gray-700 shadow-sm hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2";

export interface ComponentProps {
  testId: string;
  // "Node alerts" - English.
  title: string;
  description: string;
  resourceType: MonitorRecommendationResourceType;
  // The templates that watch this kind of part, in the order to list them.
  templateIds: Array<string>;
  resourceId: ObjectID;
  resourceIdentifier: string;
  /*
   * What the resource's recommendations depend on: a storage array's
   * platform (a FlashBlade is offered no FlashArray template).
   */
  context?: MonitorRecommendationContext | undefined;
  // The resource's Recommendations page, with the alerts to turn on ticked.
  getRecommendationsRoute: (recommendationIds: Array<string>) => Route;
  getMonitorRoute: (monitorId: ObjectID) => Route;
  refreshToken?: number | undefined;
}

const ResourcePartAlertsCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const tx: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };
  const listClassName: string = useCardRuledListClassName();

  const [viewModels, setViewModels] =
    useState<Array<RecommendationViewModel> | null>(null);
  const [hasFailed, setHasFailed] = useState<boolean>(false);

  useEffect(() => {
    let ignore: boolean = false;

    /*
     * The reading comes with the card's first read, not with the page
     * (#12704): it is built from the resource type's alert templates, which
     * it loads then (#12734).
     */
    import("./ResourcePartAlertCoverage")
      .then((coverage: typeof import("./ResourcePartAlertCoverage")) => {
        return coverage.loadResourcePartAlertCoverage({
          resourceType: props.resourceType,
          templateIds: props.templateIds,
          resourceId: props.resourceId,
          resourceIdentifier: props.resourceIdentifier,
          context: props.context,
        });
      })
      .then((loaded: Array<RecommendationViewModel>) => {
        if (ignore) {
          return;
        }
        setViewModels(loaded);
        setHasFailed(false);
      })
      .catch(() => {
        if (ignore) {
          return;
        }
        setHasFailed(true);
      });

    return () => {
      ignore = true;
    };
  }, [
    props.resourceId.toString(),
    props.resourceIdentifier,
    props.templateIds.join(","),
    JSON.stringify(props.context || {}),
    props.refreshToken,
  ]);

  if (hasFailed || !viewModels || viewModels.length === 0) {
    return <></>;
  }

  const toTurnOn: Array<string> = getResourcePartAlertsToTurnOn(viewModels);

  const renderStatus: (viewModel: RecommendationViewModel) => ReactElement = (
    viewModel: RecommendationViewModel,
  ): ReactElement => {
    if (
      viewModel.status === RecommendationStatus.Created &&
      viewModel.monitorId
    ) {
      return (
        <Link
          to={props.getMonitorRoute(viewModel.monitorId)}
          className="inline-flex items-center gap-1 whitespace-nowrap rounded-full bg-emerald-50 px-2 py-0.5 text-xs font-medium text-emerald-700 ring-1 ring-inset ring-emerald-200 hover:underline"
        >
          <Icon icon={IconProp.Check} className="h-3 w-3" />
          {tx("On")}
        </Link>
      );
    }

    if (viewModel.status === RecommendationStatus.Dismissed) {
      return <Pill text="Dismissed" tone={PillTone.Paused} />;
    }

    return <Pill text="Not set up" tone={PillTone.Neutral} />;
  };

  return (
    <div className="mb-6" data-testid={props.testId}>
      <Card
        title={props.title}
        description={props.description}
        buttons={
          toTurnOn.length > 0
            ? [
                <Link
                  key="turn-on-part-alerts"
                  to={props.getRecommendationsRoute(toTurnOn)}
                  className={RESOURCE_PART_TURN_ON_CLASS_NAME}
                  dataTestId={`${props.testId}-turn-on`}
                >
                  <Icon
                    icon={IconProp.Bell}
                    className="h-4 w-4 flex-shrink-0 text-gray-500"
                  />
                  <span>
                    {translator.translatePlural(
                      {
                        one: "Turn on {{count}} alert",
                        other: "Turn on {{count}} alerts",
                      },
                      toTurnOn.length,
                    )}
                  </span>
                </Link>,
              ]
            : []
        }
      >
        <ul className={listClassName}>
          {viewModels.map(
            (viewModel: RecommendationViewModel): ReactElement => {
              return (
                <li
                  key={viewModel.recommendation.recommendationId}
                  data-testid={`${props.testId}-item`}
                  data-status={viewModel.status}
                  className="flex items-start justify-between gap-3 px-5 py-3 md:px-6"
                >
                  {/*
                   * The template's own name and summary, as the
                   * Recommendations page shows them - in English, so each
                   * reads in its own direction: on a Persian page an
                   * English summary kept its full stop at its start.
                   */}
                  <div className="min-w-0">
                    <div className="text-sm font-medium text-gray-900">
                      <bdi>{viewModel.recommendation.name}</bdi>
                    </div>
                    {viewModel.recommendation.summary ? (
                      <div className="mt-0.5 text-xs text-gray-500">
                        <bdi>{viewModel.recommendation.summary}</bdi>
                      </div>
                    ) : (
                      <></>
                    )}
                  </div>
                  <div className="flex-shrink-0 pt-0.5">
                    {renderStatus(viewModel)}
                  </div>
                </li>
              );
            },
          )}
        </ul>
      </Card>
    </div>
  );
};

export default ResourcePartAlertsCard;
