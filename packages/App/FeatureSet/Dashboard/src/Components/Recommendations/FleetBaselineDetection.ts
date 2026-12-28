import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";

/*
 * THE FIRST ROW OF A LIST THAT HAS FLEET BASELINE ALERTS (#12704).
 *
 * The Databases and Cloud resources lists offer baseline alerts above the
 * list for the first engine or cloud provider in it that has some. Which
 * ones have them is FleetAlertPolicyBuilder's answer, built from the type's
 * alert templates. So the list asks once its rows arrive, and loads the
 * answer then (FleetBaselineAlertsUtil.hasFleetBaselines), instead of with
 * the page, with the one type's templates (#12734). The banner that makes
 * the offer is loaded with it (FleetBaselineAlertsBanner).
 */
export async function findFirstWithFleetBaselines<T>(data: {
  resourceType: MonitorRecommendationResourceType;
  rows: Array<T>;
  // What a row says about itself, or null for a row that offers nothing.
  contextOf: (row: T) => MonitorRecommendationContext | null;
}): Promise<T | undefined> {
  if (data.rows.length === 0) {
    return undefined;
  }

  /*
   * The module the banner's body and the dialogs load too: one more file
   * for the build to cut the shared ones by would make other pages heavier.
   */
  const { hasFleetBaselines } = await import("./FleetBaselineAlertsUtil");

  /*
   * In order, one at a time: the first row that has some is the answer, and
   * rows of one engine or provider ask after its templates are loaded.
   */
  for (const row of data.rows) {
    const context: MonitorRecommendationContext | null = data.contextOf(row);

    if (
      context &&
      (await hasFleetBaselines({
        resourceType: data.resourceType,
        context: context,
      }))
    ) {
      return row;
    }
  }

  return undefined;
}
