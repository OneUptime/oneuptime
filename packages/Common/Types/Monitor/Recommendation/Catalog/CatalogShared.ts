import MonitorStep from "../../MonitorStep";
import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import RecommendationType from "../../../Recommendation/RecommendationType";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
  MonitorRecommendationSeverity,
  buildRecommendationId,
} from "../MonitorRecommendationTypes";

/*
 * What every type's module of the recommendation catalog shares
 * (Catalog/<Type>Recommendations.ts, #12734): the shape of a type's
 * definition, and normalize(), which turns a module's template into a
 * recommendation.
 */

/*
 * A resource type's entry in the registry.
 *
 * `identifierFieldName` is documentation that the tests enforce: it names the
 * field the underlying module's `<X>AlertTemplateArgs` actually uses, so that
 * a future rename in a template module fails a test here instead of silently
 * producing monitors scoped to `undefined`.
 */
export interface MonitorRecommendationResourceTypeDefinition {
  resourceType: MonitorRecommendationResourceType;
  /*
   * Infrastructure recommendations all use their resource's dedicated
   * MonitorType. RUM recommendations intentionally span Metrics, Traces and
   * Exceptions, so coverage queries must consider every type in this list.
   */
  monitorTypes: Array<MonitorType>;
  // Human label, singular, e.g. "Kubernetes Cluster".
  resourceLabel: string;
  // The field name in the owning module's own args interface.
  identifierFieldName:
    | "clusterIdentifier"
    | "cloudIdentifier"
    | "vcenterIdentifier"
    | "poolIdentifier"
    | "hostIdentifier"
    | "fleetIdentifier"
    | "arrayIdentifier"
    | "rumApplicationId"
    | "serviceId"
    | "databaseServerId"
    | "dataStoreId"
    | "dataPipelineId"
    | "cloudResourceId"
    | "cloudAppId"
    | "serverlessFunctionId"
    | "messageQueueId"
    | "deviceManagementConnectionId";
  icon: IconProp;
  /*
   * What to recommend for ONE resource of this type.
   *
   * Most resource types ignore the argument entirely — every Docker host
   * is offered the same recommendations, and a zero-argument function
   * satisfies this type, so those are declared exactly as they were.
   * Services, databases, RUM applications and Kubernetes clusters (OpenShift,
   * an image disk of a node's own) are among the exceptions: see
   * `MonitorRecommendationContext`.
   *
   * Passing no context means "nothing is known about this resource", and the
   * only honest answer to that is the context-free subset. It does NOT mean
   * "give me everything" — that is what `getAllPossibleRecommendations` is
   * for, and conflating the two is how a UI ends up offering JVM monitors to
   * a Go service.
   */
  getRecommendations: (
    context?: MonitorRecommendationContext | undefined,
  ) => Array<MonitorRecommendation>;
  /*
   * Every recommendation this resource type can EVER produce, across every
   * context. Only worth setting on a resource type whose set actually varies;
   * `getAllRecommendations` falls back to `getRecommendations()` for the rest.
   *
   * This is what the registry-wide invariants have to run against — globally
   * unique recommendation ids, globally distinct coverage fingerprints,
   * a severity every mapper understands. Running them over the context-free
   * subset instead would leave every language-specific template unchecked,
   * which is precisely the set most likely to collide.
   */
  getAllPossibleRecommendations?:
    | (() => Array<MonitorRecommendation>)
    | undefined;
}

/*
 * The distinct categories of a set of recommendations, in the order they
 * first appear (MonitorRecommendationCatalog.getCategories): the order the
 * template modules declare them, most important first, which the
 * Recommendations tab renders its sections in.
 */
export function getRecommendationCategories(
  recommendations: Array<MonitorRecommendation>,
): Array<string> {
  const categories: Array<string> = [];

  for (const recommendation of recommendations) {
    if (!categories.includes(recommendation.category)) {
      categories.push(recommendation.category);
    }
  }

  return categories;
}

/*
 * Every recommendation a type's definition can ever produce
 * (MonitorRecommendationCatalog.getAllPossibleRecommendations): its own list
 * of them, or getRecommendations() for a type whose set never varies.
 */
export function getAllPossibleRecommendationsOf(
  definition: MonitorRecommendationResourceTypeDefinition,
): Array<MonitorRecommendation> {
  return definition.getAllPossibleRecommendations
    ? definition.getAllPossibleRecommendations()
    : definition.getRecommendations();
}

/*
 * The structural shape every `<X>AlertTemplate` interface shares. The ten
 * modules declare ten separate interfaces that differ only in the literal
 * union used for `category` (and the args type of `getMonitorStep`), so the
 * normalizer below widens `category` to `string` rather than trying to union
 * ten unrelated literal unions.
 */
export interface StructuralAlertTemplate {
  id: string;
  name: string;
  // The one-line summary, on the catalogs that write one.
  summary?: string | undefined;
  description: string;
  category: string;
  severity: MonitorRecommendationSeverity;
  // How often its monitor is evaluated, on the catalogs that say.
  monitoringInterval?: string | undefined;
}

export type MonitorStepBuilder = (
  args: MonitorRecommendationArgs,
) => MonitorStep;

export function normalize(data: {
  resourceType: MonitorRecommendationResourceType;
  monitorType: MonitorType;
  template: StructuralAlertTemplate;
  getMonitorStep: MonitorStepBuilder;
}): MonitorRecommendation {
  return {
    recommendationId: buildRecommendationId(
      data.resourceType,
      data.template.id,
    ),
    recommendationType: RecommendationType.Monitor,
    resourceType: data.resourceType,
    monitorType: data.monitorType,
    templateId: data.template.id,
    name: data.template.name,
    summary: data.template.summary,
    description: data.template.description,
    category: data.template.category,
    severity: data.template.severity,
    getMonitorStep: data.getMonitorStep,
    ...(data.template.monitoringInterval
      ? { monitoringInterval: data.template.monitoringInterval }
      : {}),
  };
}

/*
 * One adapter per module. Each is deliberately written out rather than
 * generated from a lookup table: the args field rename is the only thing that
 * differs, and doing it explicitly keeps every call site fully type-checked
 * against that module's real args interface. A generic version would need
 * `any` and would not catch a renamed field.
 */
