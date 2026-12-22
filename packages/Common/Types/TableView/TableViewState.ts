import { JSONObject } from "../JSON";

export const TABLE_VIEW_SHARED_KEY: string = "_isSharedWithProject";
export const TABLE_VIEW_SEARCH_KEY: string = "_search";

/*
 * The chip operators that filter with no value picked - "is empty" and "is
 * not empty" (useResourceOwners' operator strings): on their own they are a
 * filter, and a view worth saving.
 */
export const VALUELESS_FACET_OPERATORS: ReadonlyArray<string> = [
  "is_empty",
  "is_not_empty",
];

export const isValuelessFacetOperator: (value: string) => boolean = (
  value: string,
): boolean => {
  return VALUELESS_FACET_OPERATORS.includes(value);
};

export interface TableViewSearchState {
  text: string;
  labelIds: Array<string>;
}

type FacetsHolder =
  | JSONObject
  | { facets?: JSONObject | undefined }
  | null
  | undefined;

function extractFacets(holder: FacetsHolder): JSONObject | null {
  if (!holder || typeof holder !== "object") {
    return null;
  }

  if (
    "facets" in holder &&
    (holder.facets === undefined ||
      holder.facets === null ||
      typeof holder.facets === "object")
  ) {
    return (holder.facets as JSONObject | null | undefined) || null;
  }

  return holder as JSONObject;
}

export function isTableViewSharedWithProject(holder: FacetsHolder): boolean {
  const facets: JSONObject | null = extractFacets(holder);

  if (!facets) {
    return false;
  }

  return facets[TABLE_VIEW_SHARED_KEY] === true;
}

export function getTableViewSearchState(
  holder: FacetsHolder,
): TableViewSearchState {
  const facets: JSONObject | null = extractFacets(holder);

  if (!facets) {
    return { text: "", labelIds: [] };
  }

  const raw: unknown = facets[TABLE_VIEW_SEARCH_KEY];

  if (!raw || typeof raw !== "object") {
    return { text: "", labelIds: [] };
  }

  const record: Record<string, unknown> = raw as Record<string, unknown>;
  const text: string =
    typeof record["text"] === "string" ? record["text"].trim() : "";
  const labelIds: Array<string> = Array.isArray(record["labelIds"])
    ? record["labelIds"]
        .filter((id: unknown): id is string => {
          return typeof id === "string" && id.trim().length > 0;
        })
        .map((id: string) => {
          return id.trim();
        })
    : [];

  return { text, labelIds };
}

/*
 * Returns only the caller-owned facet selections from a TableView's `facets`
 * JSON, stripping reserved metadata keys (_isSharedWithProject, _search).
 */
export function getTableViewFacetSelections(
  holder: FacetsHolder,
): JSONObject | null {
  const facets: JSONObject | null = extractFacets(holder);

  if (!facets) {
    return null;
  }

  const cleaned: JSONObject = {};
  let hasKeys: boolean = false;

  for (const key of Object.keys(facets)) {
    if (key === TABLE_VIEW_SHARED_KEY || key === TABLE_VIEW_SEARCH_KEY) {
      continue;
    }

    cleaned[key] = facets[key];
    hasKeys = true;
  }

  return hasKeys ? cleaned : null;
}

export interface BuildTableViewFacetsInput {
  facets?: JSONObject | undefined;
  searchText?: string | undefined;
  searchLabelIds?: Array<string> | undefined;
  isSharedWithProject?: boolean | undefined;
}

export function buildTableViewFacets(
  input: BuildTableViewFacetsInput,
): JSONObject | undefined {
  const base: JSONObject = {};

  if (input.facets) {
    for (const key of Object.keys(input.facets)) {
      if (key === TABLE_VIEW_SHARED_KEY || key === TABLE_VIEW_SEARCH_KEY) {
        continue;
      }

      base[key] = input.facets[key];
    }
  }

  const trimmedText: string = (input.searchText || "").trim();
  const labelIds: Array<string> = (input.searchLabelIds || [])
    .map((id: string) => {
      return id.trim();
    })
    .filter(Boolean);

  if (trimmedText.length > 0 || labelIds.length > 0) {
    const searchPayload: JSONObject = {};
    if (trimmedText.length > 0) {
      searchPayload["text"] = trimmedText;
    }
    if (labelIds.length > 0) {
      searchPayload["labelIds"] = labelIds;
    }
    base[TABLE_VIEW_SEARCH_KEY] = searchPayload;
  }

  if (input.isSharedWithProject) {
    base[TABLE_VIEW_SHARED_KEY] = true;
  }

  return Object.keys(base).length > 0 ? base : undefined;
}

export function setTableViewSharedInFacets(
  existingFacets: JSONObject | undefined,
  isSharedWithProject: boolean,
): JSONObject | undefined {
  const next: JSONObject = { ...(existingFacets || {}) };

  if (isSharedWithProject) {
    next[TABLE_VIEW_SHARED_KEY] = true;
  } else {
    delete next[TABLE_VIEW_SHARED_KEY];
  }

  return Object.keys(next).length > 0 ? next : undefined;
}
