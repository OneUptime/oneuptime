import { FacetValue } from "Common/UI/Components/TelemetryViewer/types";
import {
  CountByGroupRow,
  CountByGroupValue,
} from "Common/Types/Database/CountByGroup";
import ErrorClass from "Common/Types/Telemetry/ErrorClass";

/*
 * THE ERROR CLASS FACET'S NUMBERS IN ONE READ (#12442).
 *
 * The exceptions explorer counts its Error Class facet itself, from the
 * Postgres exception groups the list reads (ExceptionsViewer). It asked one
 * count a class: five requests with the list's filters, and five scans. It
 * asks one grouped count instead, of the same groups by class, and makes
 * the facet's values out of it (getErrorClassFacetValues).
 *
 * React-free, so tests read the same rule the facet follows.
 */
export const EXCEPTION_ERROR_CLASS_GROUP_BY: Array<"errorClass"> = [
  "errorClass",
];

/*
 * The facet's values: each class's number, as its own count counted the
 * groups holding that class word for word. A class with none is left out,
 * as the server-side facets leave empty values out, and so is a value no
 * class names (a row an older release wrote). The largest first.
 */
export const getErrorClassFacetValues: (
  groups: ReadonlyArray<CountByGroupRow>,
) => Array<FacetValue> = (
  groups: ReadonlyArray<CountByGroupRow>,
): Array<FacetValue> => {
  const classes: Array<string> = Object.values(ErrorClass);
  const counts: Map<string, number> = new Map();

  for (const group of groups) {
    const errorClass: CountByGroupValue | undefined =
      group.values["errorClass"];

    if (typeof errorClass !== "string" || !classes.includes(errorClass)) {
      continue;
    }

    counts.set(errorClass, (counts.get(errorClass) || 0) + group.count);
  }

  const values: Array<FacetValue> = [];

  for (const errorClass of classes) {
    const count: number = counts.get(errorClass) || 0;

    if (count > 0) {
      values.push({ value: errorClass, count: count });
    }
  }

  values.sort((a: FacetValue, b: FacetValue): number => {
    return b.count - a.count;
  });

  return values;
};
