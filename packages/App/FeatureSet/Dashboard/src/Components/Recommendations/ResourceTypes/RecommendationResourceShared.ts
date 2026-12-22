import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import ObjectID from "Common/Types/ObjectID";

/*
 * What every resource type's module of the recommendation registry shares
 * (ResourceTypes/<Type>RecommendationResource.ts, #12734): the shape of a
 * type's definition, and what is read with one.
 */

export interface RecommendationResourceDefinition {
  resourceType: MonitorRecommendationResourceType;
  modelType: { new (): BaseModel };
  /*
   * The column whose value the monitor step is scoped to. It MUST be the same
   * value existing monitors were created with, or the already-created diff
   * finds nothing and every recommendation reappears as available.
   *
   * Note this is not uniform: the four resources that ship an agent-reported
   * identifier use it, and the four that do not fall back to `name`. That is
   * the behaviour the individual pages already had — see the table below.
   */
  identifierFieldName: string;
  // The column used to name created monitors, e.g. "prod-cluster - Job Failures".
  displayNameFieldName: string;
  /*
   * Extra columns to fetch because `readContext` reads them.
   *
   * Declared separately from the reader, rather than being implied by it, so
   * that `getSelect` and `readContext` cannot drift apart. A column that is
   * read but never selected comes back `undefined`, and `undefined` here does
   * not throw — it quietly downgrades a Java service to the language-agnostic
   * recommendations, on a page that otherwise looks completely normal.
   */
  contextFieldNames?: Array<string> | undefined;
  /*
   * What this resource type knows about ONE of its resources that changes
   * which recommendations apply. Absent for the resource types whose
   * recommendation set is a constant.
   */
  readContext?:
    | ((model: BaseModel) => MonitorRecommendationContext)
    | undefined;
  /*
   * What the fetched row cannot answer on its own: an async refinement of
   * `readContext`'s answer from telemetry, run by the static `loadContext`.
   * Absent for the resource types whose row says everything.
   */
  loadContext?:
    | ((data: {
        model: BaseModel;
        context: MonitorRecommendationContext;
      }) => Promise<MonitorRecommendationContext>)
    | undefined;
  /*
   * One sentence explaining what the context did to the list, for the page to
   * show above it.
   *
   * Without it the language filter is invisible: a service whose runtime was
   * never reported renders eight cards and a service on the JVM renders
   * fourteen, and nothing on either page says why. The user with eight cards
   * has no way to tell whether that is all OneUptime has or whether they are
   * missing something — and the answer ("your SDK has not told us what you run
   * on") is one they can act on.
   */
  describeContext?:
    | ((context: MonitorRecommendationContext) => string | undefined)
    | undefined;
  /*
   * How to read ONE resource when its model cannot be read with the
   * person's own permissions. A data store is Data Security's record,
   * readable by the Security tiers only, while anyone who may read Data
   * Observability may see its recommendations - so it is read from Data
   * Observability's own route, which hands back what they need: its id and
   * its name. Absent for every resource type its own model's read serves.
   */
  loadResource?:
    | ((resourceId: ObjectID) => Promise<BaseModel | null>)
    | undefined;
  /*
   * What the card says the recommendations are drawn from, when it is not
   * what an agent sends: a cloud resource's come from what its cloud's
   * monitoring reports about it. Absent: the card's own words.
   */
  getCardDescription?:
    | ((context: MonitorRecommendationContext) => string | undefined)
    | undefined;
  /*
   * What a monitor created from one of its recommendations is linked to,
   * beside the scope its step carries: a cloud resource's monitors hold it
   * in their Linked Resources (Monitor.cloudResources), so the monitor's
   * page names it, its incidents and alerts are linked to it, and its own
   * page lists them. Absent for the resource types a monitor names in its
   * step alone.
   */
  linkCreatedMonitor?:
    | ((data: {
        monitor: Monitor;
        resourceId: ObjectID;
        context: MonitorRecommendationContext;
      }) => void)
    | undefined;
}

// A sentence's end in the languages that write no space after one: Chinese and Japanese.
const FULL_WIDTH_SENTENCE_END: RegExp = /[\u3002\uff01\uff1f]$/u;

// Sentences one after another, the way the reader's language joins them.
export function joinCloudRecommendationNotes(
  notes: Array<string>,
): string | undefined {
  let text: string = "";

  for (const note of notes) {
    if (!text) {
      text = note;
    } else {
      text = FULL_WIDTH_SENTENCE_END.test(text)
        ? `${text}${note}`
        : `${text} ${note}`;
    }
  }

  return text || undefined;
}

/*
 * WHAT IS READ WITH ONE TYPE'S DEFINITION.
 *
 * The registry reads a resource with its type's definition
 * (RecommendationResourceRegistry.getSelect, readContext, loadContext,
 * readResourceFields); a part that loaded the one definition it needs
 * (RecommendationResourceRegistryLoader) reads with these, so the two read
 * alike.
 */

/*
 * The `select` to pass to `ModelAPI.getItem` for a resource of the type.
 *
 * Built from the definition rather than written out per page so that the
 * identifier column can never be selected on one code path and forgotten on
 * another — a forgotten select yields `undefined`, which reads as "this
 * resource has no telemetry yet" rather than as an error.
 */
export function getResourceSelect(
  definition: RecommendationResourceDefinition,
): Record<string, boolean> {
  const select: Record<string, boolean> = {};

  select[definition.identifierFieldName] = true;
  select[definition.displayNameFieldName] = true;

  for (const contextFieldName of definition.contextFieldNames || []) {
    select[contextFieldName] = true;
  }

  return select;
}

/*
 * What is known about one fetched resource that narrows its recommendations.
 *
 * Returns `{}` — not `undefined` — for a resource type without a reader and
 * for a null model. An empty context and an absent context mean the same
 * thing to the catalog ("nothing is known").
 */
export function readResourceContext(data: {
  definition: RecommendationResourceDefinition;
  model: BaseModel | null;
}): MonitorRecommendationContext {
  if (!data.definition.readContext || !data.model) {
    return {};
  }

  return data.definition.readContext(data.model);
}

/*
 * `readResourceContext`, then whatever the definition must ask telemetry to
 * complete it (a database: have the metrics its monitors read arrived?).
 * What the page and the side-menu badge should both render from, so the
 * two never disagree. A failed question leaves `readResourceContext`'s
 * answer standing — never an error on the page.
 */
export async function loadResourceContext(data: {
  definition: RecommendationResourceDefinition;
  model: BaseModel | null;
}): Promise<MonitorRecommendationContext> {
  const context: MonitorRecommendationContext = readResourceContext(data);

  if (!data.definition.loadContext || !data.model) {
    return context;
  }

  try {
    return await data.definition.loadContext({
      model: data.model,
      context: context,
    });
  } catch {
    return context;
  }
}

// What a fetched resource's monitors are scoped by and named after.
export interface RecommendationResourceIdentity {
  resourceIdentifier: string;
  resourceDisplayName: string;
}

/*
 * Pull the identifier and display name out of a fetched model.
 *
 * `resourceDisplayName` falls back to the identifier so a resource with a
 * blank name still produces meaningfully-named monitors rather than
 * monitors called " - Node Not Ready".
 */
export function readResourceIdentity(data: {
  definition: RecommendationResourceDefinition;
  model: BaseModel | null;
}): RecommendationResourceIdentity {
  if (!data.model) {
    return { resourceIdentifier: "", resourceDisplayName: "" };
  }

  const record: Record<string, unknown> = data.model as unknown as Record<
    string,
    unknown
  >;

  const identifierValue: unknown = record[data.definition.identifierFieldName];
  const displayNameValue: unknown =
    record[data.definition.displayNameFieldName];

  const resourceIdentifier: string =
    typeof identifierValue === "string" ? identifierValue : "";
  const resourceDisplayName: string =
    typeof displayNameValue === "string" ? displayNameValue : "";

  return {
    resourceIdentifier: resourceIdentifier,
    resourceDisplayName: resourceDisplayName || resourceIdentifier,
  };
}

/*
 * What a monitor created for this resource is linked to, as a function of
 * the monitor, or undefined for the types that link nothing
 * (RecommendationResourceDefinition.linkCreatedMonitor).
 */
export function getCreatedMonitorLinker(data: {
  definition: RecommendationResourceDefinition;
  resourceId: ObjectID;
  // What the page read about the resource: an app's environment, say.
  context?: MonitorRecommendationContext | undefined;
}): ((monitor: Monitor) => void) | undefined {
  const link:
    | ((link: {
        monitor: Monitor;
        resourceId: ObjectID;
        context: MonitorRecommendationContext;
      }) => void)
    | undefined = data.definition.linkCreatedMonitor;

  if (!link) {
    return undefined;
  }

  return (monitor: Monitor): void => {
    link({
      monitor: monitor,
      resourceId: data.resourceId,
      context: data.context || {},
    });
  };
}

/*
 * Reads one resource of the type, as the Recommendations tab and the
 * side-menu count both read it: as its definition says to (loadResource),
 * for a type whose row the person cannot read with its own model, or with
 * the model API, selecting what the registry reads from it.
 */
export async function fetchRecommendationResource(data: {
  definition: RecommendationResourceDefinition;
  resourceId: ObjectID;
}): Promise<BaseModel | null> {
  if (data.definition.loadResource) {
    return await data.definition.loadResource(data.resourceId);
  }

  return await ModelAPI.getItem({
    modelType: data.definition.modelType,
    id: data.resourceId,
    select: getResourceSelect(data.definition),
  });
}
