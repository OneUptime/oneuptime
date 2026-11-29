import { CloudResourceInventoryColumns } from "../../../../Server/Services/CloudResourceService";
import CloudConnectionResourceSync from "../../../../Server/Utils/CloudConnection/CloudConnectionResourceSync";
import { CloudInventoryItem } from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import ObjectID from "../../../../Types/ObjectID";
import { FindOperator } from "typeorm";

/*
 * A PROJECT'S CLOUD INVENTORY AS THE DATABASE HOLDS IT, for a test of what
 * Security Events reads of it (Server/Utils/SecurityEvent/
 * SecurityOwnLoadBalancers).
 *
 * Each item a cloud's inventory listed is stored as CloudConnectionResourceSync
 * stores it - its name the listing's display name, its properties,
 * relationships and endpoints the inventory's columns - in the cloud account
 * the test names. The reader's queries are then answered as Postgres would
 * answer them, so a test reads the inventory through the same queries the
 * scans make: by its type (one, or any of several), by a search of its
 * properties' text, by its provider's ID whatever its case, up to the
 * query's limit. Nothing else of a query is read: a test stores one
 * project's rows, none archived.
 */

export function storeInventoryItem(
  item: CloudInventoryItem,
  where: string,
): CloudResource {
  const columns: CloudResourceInventoryColumns =
    CloudConnectionResourceSync.inventoryColumnsOf(item);
  const row: CloudResource = new CloudResource();

  Object.assign(row, {
    _id: ObjectID.generate().toString(),
    name: item.displayName || item.resource.name,
    cloudResourceType: item.resource.resourceType,
    providerResourceId: item.resource.providerResourceId,
    cloudProperties: columns.cloudProperties,
    cloudRelationships: columns.cloudRelationships,
    cloudEndpoints: columns.cloudEndpoints,
    cloudConnection: { name: where },
  });

  return row;
}

export function storeInventory(
  items: ReadonlyArray<CloudInventoryItem>,
  where: string,
): Array<CloudResource> {
  return items.map((item: CloudInventoryItem): CloudResource => {
    return storeInventoryItem(item, where);
  });
}

function isOperator(value: unknown): value is FindOperator<unknown> {
  return value instanceof FindOperator;
}

// The one value a raw condition binds: a search's "%term%", or a list of IDs.
function rawParameter(operator: FindOperator<unknown>): unknown {
  const parameters: Record<string, unknown> =
    (operator.objectLiteralParameters as Record<string, unknown>) || {};

  return Object.values(parameters)[0];
}

// Whether a column's value meets the query's condition on it.
function meets(data: {
  condition: unknown;
  value: unknown;
  column: string;
}): boolean {
  const condition: unknown = data.condition;

  if (condition === undefined) {
    return true;
  }

  if (!isOperator(condition)) {
    return data.value === condition;
  }

  if (condition.type === "in") {
    return (condition.value as Array<unknown>).includes(data.value);
  }

  if (condition.type !== "raw") {
    throw new Error(
      `No answer for a ${condition.type} condition on ${data.column}.`,
    );
  }

  const parameter: unknown = rawParameter(condition);
  // A raw condition's SQL, as its generator writes it for a column.
  const sql: string = condition.getSql
    ? String(condition.getSql("column"))
    : "";

  // An empty list: QueryHelper.any's "TRUE = FALSE".
  if (sql.includes("TRUE = FALSE")) {
    return false;
  }

  if (Array.isArray(parameter)) {
    // LOWER(column) IN (...): QueryHelper.findWithSameTextAnyOf, whatever the case.
    if (sql.includes("LOWER(")) {
      return parameter.includes(String(data.value || "").toLowerCase());
    }

    // column IN (...): QueryHelper.any, exactly.
    return parameter.includes(data.value);
  }

  /*
   * CAST(column AS TEXT) ILIKE '%term%': QueryHelper.search, whose term has
   * LIKE's own characters escaped ("managed\_proxy"), as Postgres reads it.
   */
  if (typeof parameter === "string") {
    const term: string = parameter
      .replace(/^%/, "")
      .replace(/%$/, "")
      .replace(/\\(.)/g, "$1")
      .toLowerCase();
    const text: string = (
      typeof data.value === "string"
        ? data.value
        : JSON.stringify(data.value || "")
    ).toLowerCase();

    return text.includes(term);
  }

  throw new Error(`No answer for the raw condition on ${data.column}.`);
}

/*
 * The rows a CloudResourceService.findBy of `args` finds among `rows`, in
 * their order, up to its limit.
 */
export function answerCloudResourceQuery(
  rows: ReadonlyArray<CloudResource>,
  args: { query: Record<string, unknown>; limit?: unknown },
): Array<CloudResource> {
  const found: Array<CloudResource> = rows.filter(
    (row: CloudResource): boolean => {
      return [
        "cloudResourceType",
        "providerResourceId",
        "cloudProperties",
      ].every((column: string): boolean => {
        return meets({
          condition: args.query[column],
          value: (row as unknown as Record<string, unknown>)[column],
          column,
        });
      });
    },
  );

  return typeof args.limit === "number" ? found.slice(0, args.limit) : found;
}
