import React, { FunctionComponent, ReactElement } from "react";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import RecommendationCard from "./RecommendationCard";
import RecommendationFilterUtil from "./RecommendationFilterUtil";
import {
  RecommendationCategoryGroup,
  RecommendationStatus,
  RecommendationViewModel,
} from "./RecommendationViewModel";
import { PermissionGateResult } from "Common/UI/Utils/PermissionGate";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { getAlertTemplateCategoryLabel } from "../Form/Monitor/AlertTemplatePicker/AlertTemplateCategories";

export interface ComponentProps {
  groups: Array<RecommendationCategoryGroup>;
  selectedRecommendationIds: Set<string>;
  onSelectionChange: (selectedRecommendationIds: Set<string>) => void;
  // Whether the reader may dismiss one, or bring one back.
  dismissGate: PermissionGateResult;
  restoreGate: PermissionGateResult;
  onDismiss: (viewModel: RecommendationViewModel) => void;
  onRestore: (viewModel: RecommendationViewModel) => void;
  getMonitorRoute: (monitorId: ObjectID) => Route;
  isDisabled?: boolean | undefined;
}

/*
 * Category sections of recommendation cards.
 *
 * Categories come from the catalog in declaration order — the template modules
 * put their most important category first — so this renders them in the order
 * given rather than sorting. Empty groups never reach here; the filter util
 * drops them so a narrow search shows two headings instead of five with
 * nothing under them.
 */
const RecommendationsList: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  type ToggleOneFunction = (
    recommendationId: string,
    isChecked: boolean,
  ) => void;

  const toggleOne: ToggleOneFunction = (
    recommendationId: string,
    isChecked: boolean,
  ): void => {
    const selected: Set<string> = new Set<string>(
      props.selectedRecommendationIds,
    );

    if (isChecked) {
      selected.add(recommendationId);
    } else {
      selected.delete(recommendationId);
    }

    props.onSelectionChange(selected);
  };

  return (
    <div className="space-y-8">
      {props.groups.map((group: RecommendationCategoryGroup) => {
        const availableInGroup: Array<RecommendationViewModel> =
          group.recommendations.filter((viewModel: RecommendationViewModel) => {
            return viewModel.status === RecommendationStatus.Available;
          });

        const handledInGroup: number =
          group.recommendations.length - availableInGroup.length;

        const areAllSelected: boolean =
          availableInGroup.length > 0 &&
          availableInGroup.every((viewModel: RecommendationViewModel) => {
            return props.selectedRecommendationIds.has(
              viewModel.recommendation.recommendationId,
            );
          });

        /*
         * The heading the monitor form's template picker gives this
         * category ("Control Plane", not the catalog's "ControlPlane"), in
         * the reader's language; a category it names no heading for (a
         * host's, a service's) is looked up as it is, so a word the
         * product translates elsewhere ("Memory", "Errors") is not left in
         * English.
         */
        const categoryLabel: string | undefined = group.recommendations[0]
          ? getAlertTemplateCategoryLabel(
              group.recommendations[0].recommendation.resourceType,
              group.category,
            )
          : undefined;

        return (
          <div key={group.category}>
            {/*
             * The heading carries the category, then the two numbers that
             * decide whether it is worth reading: how much is left to do here,
             * and how much has already been handled. They used to run together
             * in one grey sentence a shade lighter than the cards' own body
             * text; the counts are chips now, so the heading row scans as a
             * heading rather than as more prose.
             */}
            <div className="mb-3 flex items-center justify-between gap-3 border-b border-gray-100 pb-2">
              <div className="flex min-w-0 items-center gap-2.5">
                <h4 className="truncate text-sm font-semibold text-gray-900">
                  {translator.translateText(categoryLabel || group.category) ||
                    group.category}
                </h4>
                {availableInGroup.length > 0 ? (
                  <Pill
                    text={translator.translateTemplate("{{count}} to set up", {
                      count: translator.formatNumber(availableInGroup.length),
                    })}
                    isUserContent={true}
                    tone={PillTone.Warning}
                  />
                ) : (
                  <Pill text="All handled" tone={PillTone.Success} />
                )}
                {handledInGroup > 0 && availableInGroup.length > 0 ? (
                  <span className="max-sm:hidden text-xs text-gray-500 sm:inline">
                    {translator.translateTemplate("{{count}} handled", {
                      count: translator.formatNumber(handledInGroup),
                    })}
                  </span>
                ) : (
                  <></>
                )}
              </div>

              {availableInGroup.length > 0 && !props.isDisabled ? (
                <button
                  type="button"
                  className="flex-shrink-0 rounded text-xs font-medium text-indigo-600 hover:text-indigo-500 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2"
                  data-testid={`recommendation-group-select-all-${group.category}`}
                  onClick={() => {
                    props.onSelectionChange(
                      RecommendationFilterUtil.toggleSelectionForGroup({
                        selectedRecommendationIds:
                          props.selectedRecommendationIds,
                        groupViewModels: group.recommendations,
                      }),
                    );
                  }}
                >
                  {areAllSelected
                    ? translator.translateText("Clear all")
                    : translator.translateTemplate("Select all {{count}}", {
                        count: translator.formatNumber(availableInGroup.length),
                      })}
                </button>
              ) : (
                <></>
              )}
            </div>

            <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
              {group.recommendations.map(
                (viewModel: RecommendationViewModel) => {
                  return (
                    <RecommendationCard
                      key={viewModel.recommendation.recommendationId}
                      viewModel={viewModel}
                      isSelected={props.selectedRecommendationIds.has(
                        viewModel.recommendation.recommendationId,
                      )}
                      isDisabled={props.isDisabled}
                      monitorRoute={
                        viewModel.monitorId
                          ? props.getMonitorRoute(viewModel.monitorId)
                          : undefined
                      }
                      onSelectChange={(isSelected: boolean) => {
                        toggleOne(
                          viewModel.recommendation.recommendationId,
                          isSelected,
                        );
                      }}
                      dismissGate={props.dismissGate}
                      restoreGate={props.restoreGate}
                      onDismiss={() => {
                        props.onDismiss(viewModel);
                      }}
                      onRestore={() => {
                        props.onRestore(viewModel);
                      }}
                    />
                  );
                },
              )}
            </div>
          </div>
        );
      })}
    </div>
  );
};

export default RecommendationsList;
