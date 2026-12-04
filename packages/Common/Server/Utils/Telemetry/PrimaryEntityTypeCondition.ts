import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import { SQL, Statement } from "../AnalyticsDatabase/Statement";

/*
 * A TELEMETRY ROW'S OWNER TYPE, READ SO ITS SKIP INDEX CAN SKIP (issue
 * #12641).
 *
 * Log, Span, Metric, ExceptionInstance, SecurityEvent, Profile and
 * ProfileSample keep primaryEntityType as LowCardinality(Nullable(String)),
 * with a set skip index over it (idx_service_type). ClickHouse 26.7 cannot
 * use that index for a condition on the column itself - `= 'Host'`,
 * `IN (...)`, `ifNull(primaryEntityType, '') = ...` - and reads every granule
 * of the range. It does use it for a condition on
 * assumeNotNull(primaryEntityType). The same index over a column that is
 * only LowCardinality, or only Nullable, works with either form.
 *
 * Measured on ClickHouse 26.7.38.18, on 800,000 rows with one block of
 * 100,000 Host rows. `= 'Host'` read 98 of 98 granules and the assumeNotNull
 * form read 16. For a type no row has, the two read 98 and 0. On a table
 * keyed like the Metric table (by name first, so a Host's series lie
 * together), the Hosts facet read 98,304 rows of an hour's 1.17 million;
 * before, it read them all. The Log and Span tables are keyed by time, so a
 * type that writes every few seconds is in every granule. There the index
 * skips only where a type is rare or absent in the window.
 *
 * The rows are the same as the plain comparison's. LowCardinality(Nullable)
 * stores a NULL as its dictionary's default, '', so assumeNotNull reads a
 * NULL row as '' and no type matches it, just as `=` never matched NULL. The
 * conditions that name '' state what they do with NULL themselves.
 *
 * Every read of the seven tables that names an owner type writes it with
 * these (PrimaryEntityTypeReadsGuard). MutableMetric is the exception: its
 * primaryEntityType is not Nullable and is in its sort key, where a plain `=`
 * prunes by the primary key.
 */

// The rows of one owner type: a Host's, a RUM application's, ...
export function primaryEntityTypeIs(type: ServiceType): Statement {
  return SQL`assumeNotNull(primaryEntityType) = ${{
    type: TableColumnType.Text,
    value: type,
  }}`;
}

/*
 * The same condition as text, for SQL written as a string. The type is one
 * of ServiceType's own values, quoted as a string literal.
 */
export function primaryEntityTypeIsSql(type: ServiceType): string {
  return `assumeNotNull(primaryEntityType) = '${type.replace(/\\/g, "\\\\").replace(/'/g, "\\'")}'`;
}

/*
 * A Service's rows: typed OpenTelemetry, or '' (written without a type). A
 * NULL is neither, as it was for `(primaryEntityType = '' OR
 * primaryEntityType = 'OpenTelemetry')`, which this replaces.
 */
export function primaryEntityTypeIsService(): Statement {
  return SQL`(assumeNotNull(primaryEntityType) IN ('', ${{
    type: TableColumnType.Text,
    value: ServiceType.OpenTelemetry,
  }}) AND isNotNull(primaryEntityType))`;
}

/*
 * The rows of any of several owner types, for one read that counts the
 * facets of several types at once (#12274): a Service's (OpenTelemetry or
 * '', as primaryEntityTypeIsService reads them) when `services` is set, and
 * the rows of each of `types`. A NULL is none of them. Neither asked for:
 * no row. The index skips the granules that hold none of the types, as it
 * does for one: on ClickHouse 26.7.38.18, a day of 1.45M exceptions read 0
 * of its 258 granules for two types no row has, with either analyzer.
 */
export function primaryEntityTypeIsAnyOf(data: {
  services: boolean;
  types: ReadonlyArray<ServiceType>;
}): Statement {
  const types: Array<ServiceType> = Array.from(new Set(data.types));

  if (!data.services && types.length === 0) {
    return SQL`0`;
  }

  const statement: Statement = SQL`(assumeNotNull(primaryEntityType) IN (`;

  if (data.services) {
    statement.append(
      SQL`'', ${{ type: TableColumnType.Text, value: ServiceType.OpenTelemetry }}`,
    );
  }

  types.forEach((type: ServiceType, index: number): void => {
    if (data.services || index > 0) {
      statement.append(", ");
    }

    statement.append(SQL`${{ type: TableColumnType.Text, value: type }}`);
  });

  statement.append(") AND isNotNull(primaryEntityType))");

  return statement;
}

/*
 * A Service's rows, or rows with no type at all: OpenTelemetry, '' or NULL,
 * as `(ifNull(primaryEntityType, '') = '' OR primaryEntityType =
 * 'OpenTelemetry')` read them.
 */
export function primaryEntityTypeIsServiceOrUntyped(): Statement {
  return SQL`assumeNotNull(primaryEntityType) IN ('', ${{
    type: TableColumnType.Text,
    value: ServiceType.OpenTelemetry,
  }})`;
}
