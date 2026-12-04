import ObjectID from "Common/Types/ObjectID";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import RecommendationDismissal from "Common/Models/DatabaseModels/RecommendationDismissal";
import RecommendationType from "Common/Types/Recommendation/RecommendationType";
import MonitorRecommendationCatalog, {
  MonitorRecommendationResourceTypeDefinition,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationCatalog";
import {
  MonitorRecommendation,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import MonitorRecommendationCoverageApi from "./MonitorRecommendationCoverageApi";
import RecommendationDismissalUtil from "./RecommendationDismissalUtil";
import RecommendationFilterUtil from "./RecommendationFilterUtil";
import RecommendationResourceRegistry, {
  RecommendationResourceDefinition,
} from "./RecommendationResourceRegistry";
import { RecommendationViewModel } from "./RecommendationViewModel";

/*
 * WHAT THE RECOMMENDATIONS SIDE-MENU ENTRY COUNTS (RecommendationsSideMenuItem).
 *
 * The count is built from the recommendation catalog, which imports every
 * monitor type's alert templates: 1.65 MB of source. Every resource's page
 * draws the entry in its side menu, so the entry loads this module when it
 * first counts, rather than with the page (#12704). It counts as it always
 * did: the resource and its context first, then the catalog.
 *
 * Answers undefined where the entry shows no count: an unknown resource
 * type, no recommendations, no telemetry yet, or anything failing.
 */
export async function countActionableRecommendations(data: {
  resourceType: MonitorRecommendationResourceType;
  resourceId: ObjectID;
}): Promise<number | undefined> {
  const definition: MonitorRecommendationResourceTypeDefinition | undefined =
    MonitorRecommendationCatalog.getResourceTypeDefinition(data.resourceType);

  const resourceDefinition: RecommendationResourceDefinition | undefined =
    RecommendationResourceRegistry.getDefinition(data.resourceType);

  if (!definition || !resourceDefinition) {
    return undefined;
  }

  try {
    /*
     * The fetch comes FIRST, before the catalog is consulted, because for a
     * service the catalog's answer depends on the row: a Java service is
     * offered six more recommendations than the language-agnostic set, and
     * computing the set before the fetch would badge every service with the
     * agnostic count while the page next door listed the full one. Two views
     * of the same number disagreeing is a far harder bug to spot than a
     * missing badge.
     */
    let resource: BaseModel | null = null;

    // A resource type whose row the person cannot read says how to read it.
    if (resourceDefinition.loadResource) {
      resource = await resourceDefinition.loadResource(data.resourceId);
    } else {
      resource = await ModelAPI.getItem({
        modelType: resourceDefinition.modelType,
        id: data.resourceId,
        select: RecommendationResourceRegistry.getSelect(data.resourceType),
      });
    }

    /*
     * Loaded exactly as the page loads it — including the telemetry
     * question some resources need answered (have a database's engine
     * metrics arrived?) — so the badge never counts recommendations the
     * page behind it no longer offers.
     */
    const resourceContext: MonitorRecommendationContext =
      await RecommendationResourceRegistry.loadContext({
        resourceType: data.resourceType,
        model: resource,
      });

    const recommendations: Array<MonitorRecommendation> =
      MonitorRecommendationCatalog.getRecommendations(
        data.resourceType,
        resourceContext,
      );

    if (recommendations.length === 0) {
      return undefined;
    }

    const { resourceIdentifier, resourceDisplayName } =
      RecommendationResourceRegistry.readResourceFields({
        resourceType: data.resourceType,
        model: resource,
      });

    /*
     * No identifier means no telemetry has arrived yet, and the page itself
     * renders a "No telemetry yet" empty state rather than a list. Badging a
     * number next to it would send people to a page with nothing on it.
     */
    if (!resourceIdentifier) {
      return undefined;
    }

    /*
     * `MonitorRecommendationArgs` requires monitor-status and severity ids
     * because the templates write them into the criteria they build. The
     * FINGERPRINT those criteria reduce to is only (resourceIdentifier,
     * metric names, formulas) — see
     * MonitorRecommendationUtil.getFingerprintFromMonitorStep — so the diff
     * this badge needs does not depend on any of them, and fetching four more
     * project-wide lists on every page of every resource to satisfy the type
     * would be four requests spent on values that are then discarded.
     *
     * Placeholders instead. The coupling is real and would be easy to break
     * from the template side, so it is pinned by
     * "the fingerprint ignores the monitor-status and severity args" in
     * Common/Tests/.../MonitorRecommendationCoverage.test.ts rather than left
     * as a comment.
     */
    const fingerprintOnlyPlaceholderId: ObjectID = ObjectID.getZeroObjectID();

    /*
     * Coverage is decided by the server, with a query over every monitor
     * the reader may read (#11074): the badge read the first 10,000
     * monitors of each type, so one past them never covered anything.
     */
    const [coveredMonitorIds, dismissals]: [
      Map<string, ObjectID>,
      Array<RecommendationDismissal>,
    ] = await Promise.all([
      MonitorRecommendationCoverageApi.getCoveredRecommendationMonitorIds({
        recommendations: recommendations,
        args: {
          resourceIdentifier: resourceIdentifier,
          onlineMonitorStatusId: fingerprintOnlyPlaceholderId,
          offlineMonitorStatusId: fingerprintOnlyPlaceholderId,
          defaultIncidentSeverityId: fingerprintOnlyPlaceholderId,
          defaultAlertSeverityId: fingerprintOnlyPlaceholderId,
          monitorName: resourceDisplayName,
        },
      }),
      RecommendationDismissalUtil.getDismissals({
        resourceType: data.resourceType,
        resourceId: data.resourceId,
        recommendationType: RecommendationType.Monitor,
      }),
    ]);

    const viewModels: Array<RecommendationViewModel> =
      RecommendationFilterUtil.buildViewModels({
        recommendations: recommendations,
        coveredMonitorIds: coveredMonitorIds,
        dismissals: dismissals,
      });

    return RecommendationFilterUtil.getActionableCount(viewModels);
  } catch {
    // Badge simply won't show a count. The page behind it still works.
    return undefined;
  }
}
