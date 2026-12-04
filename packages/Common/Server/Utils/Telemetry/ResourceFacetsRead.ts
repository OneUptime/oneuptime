import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { SERVICE_FACET_KEYS } from "../../../Types/Telemetry/ResourceEntityFacet";
import { getResourceFacetServiceTypeMap } from "../../../Types/Telemetry/ResourceFacetCatalog";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import { primaryEntityTypeIsAnyOf } from "./PrimaryEntityTypeCondition";

/*
 * SEVERAL RESOURCE FACETS COUNTED BY ONE READ (#12274, #12698).
 *
 * A resource facet counts the ids of one owner type's rows: the Services
 * facet a Service's (typed OpenTelemetry, or '' when written without a
 * type), the Hosts facet a Host's, and so on. The Logs and Exceptions
 * tables are sorted by time, so a type that writes all day lies in nearly
 * every granule, and idx_service_type skips little for it: a read per type
 * reads the whole window again for each type. This read counts every facet
 * asked for at once. It reads the rows of their types, groups them by type
 * and id, and keeps the busiest `limit` ids of each type with LIMIT BY. Each
 * facet answers what its own read answers.
 *
 * It groups by a number for the type (ownerCode), not by the type's name. A
 * UInt8 beside the UUID is a key of fixed size, which ClickHouse hashes
 * whole; a String beside it is serialized for every row. Measured on
 * ClickHouse 26.7.38.18, on a week of 26.8M log lines from 500 Services, 40
 * Hosts and 18 other resources: the read of Services and four types took
 * 1.64 s of CPU grouped by the type's name and 1.54 s by its number (in
 * other runs, 6 to 14% less by the number).
 *
 * A facet alone is cheaper to count by its own read, which groups by the id
 * alone: the same week's Services cost 1.66 s that way and 1.80 s this way.
 * ResourceFacetPlanner sends facets here only when two or more share the
 * read.
 */

// A facet value as every aggregation service's FacetValue holds it.
export interface ResourceFacetCount {
  value: string;
  count: number;
}

/*
 * The facets one read counts. Each facet key has the number its rows are
 * grouped under: SERVICES_CODE for the Services facet, and i + 1 for the
 * type types[i]. Two keys of one type share its number.
 */
export interface ResourceFacetsReadPlan {
  codes: Map<string, number>;
  services: boolean;
  types: Array<ServiceType>;
}

const SERVICES_CODE: number = 0;

/*
 * transform's answer for a type the read did not ask for. The read's own
 * condition leaves no such row; the number is only there because transform
 * needs one.
 */
const UNKNOWN_CODE: number = 255;

const RESOURCE_FACET_KEYS: Map<string, ServiceType> =
  getResourceFacetServiceTypeMap();

export default class ResourceFacetsRead {
  /*
   * Each resource facet key, in request order, with the number its type's
   * rows are grouped under. Any other key is no resource facet, and is
   * refused with the explorer's name.
   */
  public static plan(data: {
    facetKeys: Array<string>;
    // The explorer the read is for, as a sentence names it ("Logs").
    explorer: string;
  }): ResourceFacetsReadPlan {
    const codes: Map<string, number> = new Map<string, number>();
    const types: Array<ServiceType> = [];
    let services: boolean = false;

    for (const facetKey of data.facetKeys) {
      if (SERVICE_FACET_KEYS.includes(facetKey)) {
        services = true;
        codes.set(facetKey, SERVICES_CODE);
        continue;
      }

      const type: ServiceType | undefined = RESOURCE_FACET_KEYS.get(facetKey);

      if (!type) {
        throw new BadDataException(
          `The ${data.explorer} explorer has no resource facet named ${facetKey}. Ask for Services or one of the resource types it lists.`,
        );
      }

      if (!types.includes(type)) {
        types.push(type);
      }

      codes.set(facetKey, types.indexOf(type) + 1);
    }

    return { codes, services, types };
  }

  /*
   * The read of a plan's facets: their rows in the window, by type number
   * and id, the busiest `limit` of each type. `appendFilters` adds what the
   * explorer's own facet read adds after its owner type (retention, the
   * request's filters); `settings` are that read's settings.
   */
  public static buildStatement(data: {
    plan: ResourceFacetsReadPlan;
    table: string;
    projectId: ObjectID;
    startTime: Date;
    endTime: Date;
    limit: number;
    appendFilters: (statement: Statement) => void;
    settings: string;
  }): Statement {
    const names: Array<string> = [];
    const numbers: Array<number> = [];

    if (data.plan.services) {
      names.push("", ServiceType.OpenTelemetry);
      numbers.push(SERVICES_CODE, SERVICES_CODE);
    }

    data.plan.types.forEach((type: ServiceType, index: number): void => {
      names.push(type);
      numbers.push(index + 1);
    });

    const statement: Statement = SQL`SELECT transform(assumeNotNull(primaryEntityType), ${{
      type: TableColumnType.ArrayText,
      value: names,
    }}, `;

    // Numbers the code wrote, each below UNKNOWN_CODE: an Array(UInt8).
    statement.append(`[${numbers.join(", ")}], ${UNKNOWN_CODE})`);

    statement.append(
      SQL` AS ownerCode, toString(primaryEntityId) AS val, count() AS cnt FROM ${data.table} WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND time >= ${{
        type: TableColumnType.Date,
        value: data.startTime,
      }} AND time <= ${{
        type: TableColumnType.Date,
        value: data.endTime,
      }}`,
    );

    // Written so idx_service_type skips the granules of no type asked for.
    statement.append(" AND ");
    statement.append(
      primaryEntityTypeIsAnyOf({
        services: data.plan.services,
        types: data.plan.types,
      }),
    );

    data.appendFilters(statement);

    statement.append(
      SQL` GROUP BY ownerCode, val ORDER BY cnt DESC LIMIT ${{
        type: TableColumnType.Number,
        value: data.limit,
      }} BY ownerCode`,
    );

    statement.append(data.settings);

    return statement;
  }

  /*
   * The read's rows, split back into the plan's facets: facet key -> its
   * values, the busiest first, as the read ordered them. An empty id is no
   * value, as in a facet's own read; a number the plan gave no facet is
   * dropped.
   */
  public static toFacetValues(
    plan: ResourceFacetsReadPlan,
    rows: Array<JSONObject>,
  ): Record<string, Array<ResourceFacetCount>> {
    const valuesByCode: Map<number, Array<ResourceFacetCount>> = new Map<
      number,
      Array<ResourceFacetCount>
    >();

    for (const row of rows) {
      const value: string = String(row["val"] || "");

      if (value.length === 0) {
        continue;
      }

      const code: number = Number(row["ownerCode"]);
      const values: Array<ResourceFacetCount> = valuesByCode.get(code) || [];

      values.push({ value, count: Number(row["cnt"] || 0) });
      valuesByCode.set(code, values);
    }

    return Object.fromEntries(
      Array.from(plan.codes.entries()).map(
        ([facetKey, code]: [string, number]): [
          string,
          Array<ResourceFacetCount>,
        ] => {
          return [facetKey, [...(valuesByCode.get(code) || [])]];
        },
      ),
    );
  }
}
