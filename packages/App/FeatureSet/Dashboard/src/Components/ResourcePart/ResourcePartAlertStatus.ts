import {
  RecommendationStatus,
  RecommendationViewModel,
} from "../Recommendations/RecommendationViewModel";

/*
 * What a part's alerts say once they are read (ResourcePartAlertCoverage):
 * which to turn on, and how many are on. Kept apart from the reading, which
 * needs the recommendation catalog and with it every monitor type's alert
 * templates, so a part's page draws its card with these and loads the
 * reading when the card first reads (ResourcePartAlertsCard, #12704).
 */

/*
 * The alerts nobody turned on or dismissed yet: what "Turn on" ticks on the
 * Recommendations page. A dismissed one stays dismissed - the team said no
 * to it there, and restoring it is that page's call.
 */
export function getResourcePartAlertsToTurnOn(
  viewModels: Array<RecommendationViewModel>,
): Array<string> {
  return viewModels
    .filter((viewModel: RecommendationViewModel): boolean => {
      return viewModel.status === RecommendationStatus.Available;
    })
    .map((viewModel: RecommendationViewModel): string => {
      return viewModel.recommendation.recommendationId;
    });
}

export function countResourcePartAlertsOn(
  viewModels: Array<RecommendationViewModel>,
): number {
  return viewModels.filter((viewModel: RecommendationViewModel): boolean => {
    return viewModel.status === RecommendationStatus.Created;
  }).length;
}
