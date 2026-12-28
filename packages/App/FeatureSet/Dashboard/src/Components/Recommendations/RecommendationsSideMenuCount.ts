import ObjectID from "Common/Types/ObjectID";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import RecommendationDismissal from "Common/Models/DatabaseModels/RecommendationDismissal";
import RecommendationType from "Common/Types/Recommendation/RecommendationType";
import { MonitorRecommendationResourceTypeDefinition } from "Common/Types/Monitor/Recommendation/Catalog/CatalogShared";
import { loadResourceTypeDefinition } from "Common/Types/Monitor/Recommendation/MonitorRecommendationCatalogLoader";
import {
  MonitorRecommendation,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import MonitorRecommendationCoverageApi from "./MonitorRecommendationCoverageApi";
import RecommendationDismissalUtil from "./RecommendationDismissalUtil";
import RecommendationFilterUtil from "./RecommendationFilterUtil";
import { loadRecommendationResourceDefinition } from "./RecommendationResourceRegistryLoader";
import {
  RecommendationResourceDefinition,
  fetchRecommendationResource,
  loadResourceContext,
  readResourceIdentity,
} from "./ResourceTypes/RecommendationResourceShared";
import { RecommendationViewModel } from "./RecommendationViewModel";

/*
 * WHAT THE RECOMMENDATIONS SIDE-MENU ENTRY COUNTS (RecommendationsSideMenuItem).
 *
 * The count is built from the recommendation catalog's entry for the
 * resource's type, and read with the registry's. Every resource's page
 * draws the entry in its side menu, so the entry loads this module when it
 * first counts, rather than with the page (#12704), and this module loads
 * those two entries of the resource's type alone, with its alert templates,
 * rather than the whole catalog and registry and every type's
 * (MonitorRecommendationCatalogLoader, RecommendationResourceRegistryLoader,
 * #12734). It counts as the registry and the page do: the resource and its
 * context first, then the catalog.
 *
 * Answers undefined where the entry shows no count: an unknown resource
 * type, no recommendations, no telemetry yet, or anything failing.
 */
export async function countActionableRecommendations(data: {
  resourceType: MonitorRecommendationResourceType;
  resourceId: ObjectID;
}): Promise<number | undefined> {
  try {
    /*
     * How a resource of the type is read, and what the catalog offers one:
     * the type's own modules, with its model and its alert templates and no
     * other type's (#12734). Each is a download, and one that fails is a
     * failure like any other here: no count.
     */
    const [resourceDefinition, definition]: [
      RecommendationResourceDefinition | undefined,
      MonitorRecommendationResourceTypeDefinition | undefined,
    ] = await Promise.all([
      loadRecommendationResourceDefinition(data.resourceType),
      loadResourceTypeDefinition(data.resourceType),
    ]);

    if (!resourceDefinition || !definition) {
      return undefined;
    }

    /*
     * The fetch comes FIRST, before the catalog is consulted, because for a
     * service the catalog's answer depends on the row: a Java service is
     * offered six more recommendations than the language-agnostic set, and
     * computing the set before the fetch would badge every service with the
     * agnostic count while the page next door listed the full one. Two views
     * of the same number disagreeing is a far harder bug to spot than a
     * missing badge.
     */
    const resource: BaseModel | null = await fetchRecommendationResource({
      definition: resourceDefinition,
      resourceId: data.resourceId,
    });

    /*
     * Loaded exactly as the page loads it — including the telemetry
     * question some resources need answered (have a database's engine
     * metrics arrived?) — so the badge never counts recommendations the
     * page behind it no longer offers.
     */
    const resourceContext: MonitorRecommendationContext =
      await loadResourceContext({
        definition: resourceDefinition,
        model: resource,
      });

    // What the catalog offers this resource (MonitorRecommendationCatalog.getRecommendations).
    const recommendations: Array<MonitorRecommendation> =
      definition.getRecommendations(resourceContext);

    if (recommendations.length === 0) {
      return undefined;
    }

    const { resourceIdentifier, resourceDisplayName } = readResourceIdentity({
      definition: resourceDefinition,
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
