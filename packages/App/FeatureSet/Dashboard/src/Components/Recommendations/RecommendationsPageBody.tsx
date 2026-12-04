import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";
import useAsyncEffect from "use-async-effect";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { MonitorRecommendationResourceTypeDefinition } from "Common/Types/Monitor/Recommendation/Catalog/CatalogShared";
import { loadResourceTypeDefinition } from "Common/Types/Monitor/Recommendation/MonitorRecommendationCatalogLoader";
import MonitorRecommendations from "./MonitorRecommendations";
import { loadRecommendationResourceDefinition } from "./RecommendationResourceRegistryLoader";
import {
  RecommendationResourceDefinition,
  fetchRecommendationResource,
  getCreatedMonitorLinker,
  loadResourceContext,
  readResourceIdentity,
} from "./ResourceTypes/RecommendationResourceShared";
import { translateTemplate } from "Common/UI/Utils/TranslateTemplate";

export interface ComponentProps {
  resourceType: MonitorRecommendationResourceType;
  /*
   * The resource, when the page is a tab of a record's own page (an App
   * Platforms app's) rather than a route of its own: by default it is the
   * route's own record.
   */
  resourceId?: ObjectID | undefined;
}

/*
 * The whole of a `View/Recommendations.tsx` page, for any resource type.
 *
 * Each of the eight resource types used to ship its own copy of this: fetch
 * the model, read one identifier column, pass three props. Eight copies meant
 * eight chances for the identifier column to be selected on one page and
 * forgotten on another — and a forgotten select does not error, it renders
 * "No telemetry yet" on a resource that has been reporting for months.
 * The column names live in `RecommendationResourceRegistry` now, and this
 * reads them from there: from the registry's entry for the resource's type,
 * loaded with the catalog's entry for it, and so with the type's alert
 * templates and no other type's, as the side-menu count loads them
 * (RecommendationResourceRegistryLoader, MonitorRecommendationCatalogLoader,
 * #12734).
 */
const RecommendationsPage: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const modelId: ObjectID =
    props.resourceId || Navigation.getLastParamAsObjectID(1);

  const [resource, setResource] = useState<BaseModel | null>(null);
  const [resourceContext, setResourceContext] =
    useState<MonitorRecommendationContext>({});
  // The type's registry and catalog entries, loaded with the resource.
  const [definition, setDefinition] = useState<
    RecommendationResourceDefinition | undefined
  >(undefined);
  const [catalogDefinition, setCatalogDefinition] = useState<
    MonitorRecommendationResourceTypeDefinition | undefined
  >(undefined);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  useAsyncEffect(async () => {
    setIsLoading(true);

    try {
      const [loadedDefinition, loadedCatalogDefinition]: [
        RecommendationResourceDefinition | undefined,
        MonitorRecommendationResourceTypeDefinition | undefined,
      ] = await Promise.all([
        loadRecommendationResourceDefinition(props.resourceType),
        loadResourceTypeDefinition(props.resourceType),
      ]);

      if (!loadedDefinition) {
        setError(
          translateTemplate(
            "Recommendations are not wired up for {{resourceType}} resources.",
            { resourceType: props.resourceType },
          ),
        );
        setIsLoading(false);
        return;
      }

      // As the side-menu count reads it (fetchRecommendationResource).
      const item: BaseModel | null = await fetchRecommendationResource({
        definition: loadedDefinition,
        resourceId: modelId,
      });

      /*
       * What narrows the catalog, from the SAME fetched row the identifier
       * comes from — rather than fetched separately — so the page cannot end
       * up showing one service's recommendations narrowed by another's
       * runtime. Loaded, not just read: some resources need telemetry to
       * finish the answer (a database's heartbeat says that a batch arrived,
       * not that the metrics its monitors read did), and the side-menu badge
       * asks exactly the same question. Set together with the row, behind
       * the loader, so the list never renders from the row alone first.
       */
      const context: MonitorRecommendationContext = await loadResourceContext({
        definition: loadedDefinition,
        model: item,
      });

      setDefinition(loadedDefinition);
      setCatalogDefinition(loadedCatalogDefinition);
      setResource(item);
      setResourceContext(context);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
    /*
     * `modelId` is in the dependency list even though it comes from the URL
     * rather than from props. Today every route change remounts this page, so
     * omitting it would be inert — but the day the router starts reusing the
     * component between two resources of the SAME type, this page would keep
     * rendering the previous resource's recommendations while
     * RecommendationsSideMenuItem next door (which keys on resourceId) showed
     * the new one's count. Two views of the same thing disagreeing is a much
     * harder bug to recognise than a page that simply reloads.
     */
  }, [props.resourceType, modelId.toString()]);

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!resource || !definition) {
    return <ErrorMessage message="This resource was not found." />;
  }

  const { resourceIdentifier, resourceDisplayName } = readResourceIdentity({
    definition: definition,
    model: resource,
  });

  return (
    <Fragment>
      <MonitorRecommendations
        resourceType={props.resourceType}
        catalogDefinition={catalogDefinition}
        resourceIdentifier={resourceIdentifier}
        resourceDisplayName={resourceDisplayName}
        resourceId={modelId}
        resourceContext={resourceContext}
        resourceContextNote={definition.describeContext?.(resourceContext)}
        cardDescription={definition.getCardDescription?.(resourceContext)}
        linkCreatedMonitor={getCreatedMonitorLinker({
          definition: definition,
          resourceId: modelId,
          context: resourceContext,
        })}
      />
    </Fragment>
  );
};

export default RecommendationsPage;
