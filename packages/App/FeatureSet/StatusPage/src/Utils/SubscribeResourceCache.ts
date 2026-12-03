import ObjectID from "Common/Types/ObjectID";
import { CategoryCheckboxOptionsAndCategories } from "Common/UI/Components/CategoryCheckbox/Index";

/*
 * Lightweight status-page-scoped cache of selectable subscriber resources.
 * Switching between Email, SMS, Slack, Microsoft Teams, and Webhook subscribe
 * channels on the same status page reads synchronously from this cache so the
 * form renders immediately with zero FormSkeleton flicker and zero duplicate
 * /resources/:statusPageId requests.
 *
 * Keyed strictly by statusPageId so separate status pages stay isolated.
 */
const resolvedResourceCache: Map<string, CategoryCheckboxOptionsAndCategories> =
  new Map();
const inFlightResourceCache: Map<
  string,
  Promise<CategoryCheckboxOptionsAndCategories>
> = new Map();

export const getCachedSubscribeResources: (
  statusPageId: ObjectID | null | undefined,
) => CategoryCheckboxOptionsAndCategories | null = (
  statusPageId: ObjectID | null | undefined,
): CategoryCheckboxOptionsAndCategories | null => {
  if (!statusPageId) {
    return null;
  }

  return resolvedResourceCache.get(statusPageId.toString()) ?? null;
};

export const getOrFetchSubscribeResources: (
  statusPageId: ObjectID,
  fetcher: () => Promise<CategoryCheckboxOptionsAndCategories>,
) => Promise<CategoryCheckboxOptionsAndCategories> = (
  statusPageId: ObjectID,
  fetcher: () => Promise<CategoryCheckboxOptionsAndCategories>,
): Promise<CategoryCheckboxOptionsAndCategories> => {
  const key: string = statusPageId.toString();
  const cached: CategoryCheckboxOptionsAndCategories | undefined =
    resolvedResourceCache.get(key);

  if (cached) {
    return Promise.resolve(cached);
  }

  const existing: Promise<CategoryCheckboxOptionsAndCategories> | undefined =
    inFlightResourceCache.get(key);

  if (existing) {
    return existing;
  }

  const request: Promise<CategoryCheckboxOptionsAndCategories> = fetcher()
    .then((result: CategoryCheckboxOptionsAndCategories) => {
      resolvedResourceCache.set(key, result);
      return result;
    })
    .finally(() => {
      inFlightResourceCache.delete(key);
    });

  inFlightResourceCache.set(key, request);
  return request;
};

export const clearSubscribeResourceCache: () => void = (): void => {
  resolvedResourceCache.clear();
  inFlightResourceCache.clear();
};
