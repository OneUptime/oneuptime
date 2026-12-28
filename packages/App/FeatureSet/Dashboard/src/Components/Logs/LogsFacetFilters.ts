import Log from "Common/Models/AnalyticsModels/Log";
import Includes from "Common/Types/BaseDatabase/Includes";
import IncludesNone from "Common/Types/BaseDatabase/IncludesNone";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import NotContains from "Common/Types/BaseDatabase/NotContains";
import NotEqual from "Common/Types/BaseDatabase/NotEqual";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import NotWildcard from "Common/Types/BaseDatabase/NotWildcard";
import Query from "Common/Types/BaseDatabase/Query";
import Search from "Common/Types/BaseDatabase/Search";
import Wildcard from "Common/Types/BaseDatabase/Wildcard";
import { queryStringToFilter } from "Common/Types/Log/LogQueryToFilter";
import ObjectID from "Common/Types/ObjectID";
import {
  RESOURCE_FACET_CATALOG_KEYS,
  getResourceFacetLabelMap,
} from "Common/Types/Telemetry/ResourceFacetCatalog";
import {
  EXCLUDED_RESOURCE_FILTERS_FIELD,
  ResourceEntityFacetSelections,
  parseResourceEntityFacetSelections,
} from "Common/Types/Telemetry/ResourceEntityFacet";
import { queryValueToChipValues } from "Common/Types/Telemetry/TelemetrySearchQuery";
import {
  getBaseFacetKey,
  toExcludeFacetKey,
} from "Common/Types/Telemetry/FacetExcludeKey";
import { readOwnValue } from "Common/Utils/LookupTable";
import { buildSearchTokenForOperatorValue } from "Common/Utils/Telemetry/LockedFilterSearch";
import { BODY_FACET_KEY } from "../../Utils/LogsCrossSignalPivot";
import { ATTRIBUTE_FACET_PREFIX } from "./LogsHistogramRequest";
import {
  LOGS_CHIP_FACET_KEYS,
  getConditionsBesideThePage,
} from "../../Utils/SavedViewQueryMerge";

/*
 * The logs explorer's facet chips: which facets the sidebar asks the server
 * for, what a chip's key reads, and how a saved view's / URL's query is read
 * back into chips.
 *
 * The facet list and the chip labels used to be copied inline in the viewer
 * and only knew Host / Docker / Podman / Kubernetes, so a project with
 * Proxmox, vCenter, Ceph, Docker Swarm, serverless, cloud, RUM or IoT
 * resources never saw those facets — and a chip restored for one of them
 * read its raw key ("proxmoxClusterId: …"). Both are derived from the shared
 * resource facet catalog now, so a new resource type is picked up here
 * without an edit.
 *
 * Pure and React-free so App/Tests can pin it without mounting the viewer.
 */

/*
 * Facet keys requested from `/telemetry/logs/facets` for the sidebar:
 * severity, the Service facet, then every non-Service resource type in
 * catalog (sidebar) order. The server lists every resource of a requested
 * type the project has, so a type the project has none of comes back empty
 * and the sidebar folds it away.
 */
export const LOGS_EXPLORER_FACET_KEYS: ReadonlyArray<string> = [
  "severityText",
  "primaryEntityId",
  ...RESOURCE_FACET_CATALOG_KEYS,
];

// Chip key label per facet key. Anything not listed shows its raw key.
export const LOGS_FACET_CHIP_KEY_LABELS: Readonly<Record<string, string>> = {
  severityText: "Severity",
  primaryEntityId: "Service",
  ...getResourceFacetLabelMap(),
  traceId: "Trace",
  spanId: "Span",
  /*
   * The one chip whose value is a substring rather than an exact id —
   * "Message contains" says so, since "body: connection refused" reads
   * like an equality the filter is not.
   */
  body: "Message contains",
};

/*
 * What a chip's key reads. An `attributes.<key>` chip drops the prefix so it
 * reads as `<key>: <value>`; a known facet gets its label; anything else
 * keeps its raw key rather than guessing. A chip that leaves its value out
 * (`!severityText`) is named as its facet is: the chip row says it excludes
 * ("Severity is not"), as it does in every explorer.
 */
export function getLogsFacetChipDisplayKey(chipKey: string): string {
  const facetKey: string = getBaseFacetKey(chipKey);

  if (facetKey.startsWith(ATTRIBUTE_FACET_PREFIX)) {
    return facetKey.substring(ATTRIBUTE_FACET_PREFIX.length);
  }

  return LOGS_FACET_CHIP_KEY_LABELS[facetKey] || facetKey;
}

/*
 * The facet keys read BACK out of a query into chips. Must stay the mirror
 * of what applyLogsFacetFiltersToQuery compiles INTO a query, or a filter
 * that survives a saved view / URL round-trip filters the list while no
 * chip says so — and the histogram, which builds its request from the
 * chips, then counts rows the list excludes.
 */
const FACET_FILTER_KEYS: ReadonlyArray<string> = LOGS_CHIP_FACET_KEYS;

// The chip values a stored query predicate stands for.
export function getLogsQueryValues(value: unknown): Array<string> {
  if (value instanceof Includes) {
    return value.values.map((item: string | number | ObjectID) => {
      return item.toString();
    });
  }

  /*
   * The body chip compiles to a contains-match, so its stored form is a
   * Search rather than a bare string. Without this branch a saved view or
   * deep link carrying one round-trips into a filtered list with no chip.
   */
  if (value instanceof Search) {
    const text: string = value.toString();

    return text.trim().length > 0 ? [text] : [];
  }

  if (
    typeof value === "string" ||
    typeof value === "number" ||
    value instanceof ObjectID
  ) {
    return [value.toString()];
  }

  return [];
}

/*
 * The chip values a stored predicate LEAVES OUT: a NotEqual or an
 * IncludesNone, what applyLogsFacetFiltersToQuery compiles a `!severityText`
 * or `!primaryEntityId` chip to, or the NotContains of a `!body` chip. Read
 * back under the `!` key, so a saved view or a link keeps its "Severity is
 * not debug" as that chip.
 */
export function getLogsQueryExcludedValues(value: unknown): Array<string> {
  if (value instanceof IncludesNone) {
    return value.values
      .map((item: string | number | ObjectID): string => {
        return item.toString();
      })
      .filter((item: string): boolean => {
        return item.length > 0;
      });
  }

  if (value instanceof NotEqual) {
    const text: string = String(value.value ?? "");

    return text.length > 0 ? [text] : [];
  }

  if (value instanceof NotContains) {
    const text: string = value.toString();

    return text.trim().length > 0 ? [text] : [];
  }

  return [];
}

/*
 * Whether a chip says what a stored column predicate filters by. The message
 * chip is a text the message contains; every other column's chip is a value it
 * is. A level that contains "err" (`severity:~err`) as the chip
 * "Severity: err" would be another filter, and the next change of a chip would
 * ask for it.
 */
const isChipPredicate: (facetKey: string, value: unknown) => boolean = (
  facetKey: string,
  value: unknown,
): boolean => {
  const isText: boolean =
    value instanceof Search || value instanceof NotContains;

  return facetKey === BODY_FACET_KEY ? isText : !isText;
};

/*
 * What a stored attribute condition leaves out, as the values of the key's `!`
 * chip: `a*` for "is not like a*". None for a condition that keeps values.
 *
 * An attribute's chip that keeps values has no way to say this: `-a*` as its
 * value is a name that begins with a hyphen, and the next change of a chip
 * would ask for that.
 */
const getLeftOutChipValues: (condition: unknown) => Array<string> = (
  condition: unknown,
): Array<string> => {
  if (condition instanceof NotEqual) {
    return queryValueToChipValues(String(condition.value ?? ""));
  }

  if (condition instanceof IncludesNone) {
    return queryValueToChipValues(new Includes(condition.values));
  }

  if (condition instanceof NotWildcard) {
    return queryValueToChipValues(new Wildcard(condition.values));
  }

  if (condition instanceof NotContains) {
    return queryValueToChipValues(new Search(condition.toString()));
  }

  return condition instanceof IsNull
    ? queryValueToChipValues(new NotNull())
    : [];
};

/*
 * Read the chips a saved view's (or deep link's) query carries. A predicate
 * the host page pins in `baseQuery` is the page's, not the user's, so it
 * never becomes a removable chip.
 */
export function buildLogsFacetFiltersFromQuery(
  query: Query<Log>,
  baseQuery: Query<Log>,
): Map<string, Set<string>> {
  const nextFilters: Map<string, Set<string>> = new Map();

  for (const facetKey of FACET_FILTER_KEYS) {
    const stored: unknown = (query as any)[facetKey];

    if (
      (baseQuery as any)[facetKey] !== undefined ||
      !isChipPredicate(facetKey, stored)
    ) {
      continue;
    }

    const values: Array<string> = getLogsQueryValues(stored);

    if (values.length > 0) {
      nextFilters.set(facetKey, new Set(values));
    }

    // A value the view leaves out comes back as the chip that leaves it out.
    const excludedValues: Array<string> = getLogsQueryExcludedValues(stored);

    if (excludedValues.length > 0) {
      nextFilters.set(toExcludeFacetKey(facetKey), new Set(excludedValues));
    }
  }

  /*
   * `attributes.<key>` chips, the same way. Attribute filters were the one
   * group applyLogsFacetFiltersToQuery compiled INTO a query and nothing read
   * back out, so a saved view carrying `@platform.team:a*` reopened with the
   * filter applied and no chip showing it — and the next chip edit, which
   * recompiles from the chips it can see, silently dropped it.
   */
  const savedAttributes: Record<string, unknown> =
    ((query as any)["attributes"] as Record<string, unknown>) || {};
  const baseAttributes: Record<string, unknown> =
    ((baseQuery as any)["attributes"] as Record<string, unknown>) || {};

  for (const attributeKey of Object.keys(savedAttributes)) {
    const stored: unknown = savedAttributes[attributeKey];
    const pinned: unknown = readOwnValue(baseAttributes, attributeKey);

    /*
     * A filter pinned by the host page is not the user's to edit or remove.
     * What the user asks of the same attribute beside it is.
     */
    const conditions: Array<unknown> =
      pinned === undefined
        ? [stored].flat()
        : getConditionsBesideThePage(stored, pinned);
    const facetKey: string = `${ATTRIBUTE_FACET_PREFIX}${attributeKey}`;

    const chipValues: Array<string> = queryValueToChipValues(
      conditions.filter((condition: unknown): boolean => {
        return getLeftOutChipValues(condition).length === 0;
      }),
    );

    if (chipValues.length > 0) {
      nextFilters.set(facetKey, new Set(chipValues));
    }

    // What the view leaves out comes back as the chip that leaves it out.
    const leftOutValues: Array<string> =
      conditions.flatMap(getLeftOutChipValues);

    if (leftOutValues.length > 0) {
      nextFilters.set(toExcludeFacetKey(facetKey), new Set(leftOutValues));
    }
  }

  /*
   * Resource chips (host, Docker / Podman host, Kubernetes / Proxmox /
   * Docker Swarm / Ceph cluster, vCenter, serverless function, cloud
   * resource, RUM application, IoT fleet) live under `resourceFilters`
   * rather than in a column of their own (see applyLogsFacetFiltersToQuery).
   * Restoring them here is what makes a saved view keep its cluster chip:
   * without it the chip row would come back empty and the next chip edit
   * would recompile the query without the cluster.
   */
  const savedResourceFilters: ResourceEntityFacetSelections =
    parseResourceEntityFacetSelections((query as any)["resourceFilters"]);

  for (const facetKey of Object.keys(savedResourceFilters)) {
    if ((baseQuery as any)[facetKey] !== undefined) {
      continue;
    }

    const values: Array<string> = savedResourceFilters[facetKey] || [];

    if (values.length > 0) {
      nextFilters.set(facetKey, new Set(values));
    }
  }

  // And the resources the view leaves out, as `!<facet>` chips.
  const savedExcludedResourceFilters: ResourceEntityFacetSelections =
    parseResourceEntityFacetSelections(
      (query as any)[EXCLUDED_RESOURCE_FILTERS_FIELD],
    );

  for (const facetKey of Object.keys(savedExcludedResourceFilters)) {
    if ((baseQuery as any)[facetKey] !== undefined) {
      continue;
    }

    const values: Array<string> = savedExcludedResourceFilters[facetKey] || [];

    if (values.length > 0) {
      nextFilters.set(toExcludeFacetKey(facetKey), new Set(values));
    }
  }

  return nextFilters;
}

// The name the search bar knows each of the columns by (LOG_FIELD_ALIASES).
const LOGS_SEARCH_FIELDS: ReadonlyArray<[string, string]> = [
  ["severityText", "severity"],
  ["primaryEntityId", "service"],
  ["traceId", "trace"],
  ["spanId", "span"],
  [BODY_FACET_KEY, "message"],
];

/**
 * The filters of a saved view that no chip can show, as the text the search
 * bar takes for them: `severity:Err*`, `message:~timeout message:~checkout`.
 *
 * A view keeps the query its list ran, not the text that was typed for it.
 * Most of it reads back as chips; a pattern of a level, a trace left out by one
 * or a message that has to contain two texts does not. In the search bar they
 * are said, can be taken out, and are kept by the next change of a chip, which
 * builds the list from the bar's text and the chips.
 *
 * Only a text that the bar reads as exactly the stored filter is given: one it
 * has no spelling for goes on filtering the list, as the view holds it.
 */
export function buildLogsSearchTextFromQuery(
  query: Query<Log>,
  baseQuery: Query<Log>,
): string {
  const chips: Map<string, Set<string>> = buildLogsFacetFiltersFromQuery(
    query,
    baseQuery,
  );
  const texts: Array<string> = [];

  for (const [column, field] of LOGS_SEARCH_FIELDS) {
    const stored: unknown = (query as any)[column];

    if (
      stored === undefined ||
      (baseQuery as any)[column] !== undefined ||
      chips.has(column) ||
      chips.has(toExcludeFacetKey(column))
    ) {
      continue;
    }

    const text: string = [stored]
      .flat()
      .map((condition: unknown): string => {
        // The `@` makes a name an attribute; the column is the bare name.
        return (
          buildSearchTokenForOperatorValue(field, condition) || ""
        ).replace("@", "");
      })
      .join(" ");

    if (
      text.length > 0 &&
      JSON.stringify(queryStringToFilter(text)[column]) ===
        JSON.stringify(stored)
    ) {
      texts.push(text);
    }
  }

  return texts.join(" ");
}
