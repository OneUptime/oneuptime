import Includes from "../../Types/BaseDatabase/Includes";
import DashboardVariable, {
  DashboardVariableType,
} from "../../Types/Dashboard/DashboardVariable";
import DashboardVariableInterpolation, {
  ResolvedVariableValue,
} from "./VariableInterpolation";

/*
 * Maps a dashboard variable's OpenTelemetry attribute key (e.g.
 * "host.name", "k8s.namespace.name") to the Postgres model column
 * that should be filtered for a given list widget. Each list widget
 * declares the subset of attribute keys it understands.
 */
export type AttributeToColumnMap = Record<string, string>;

/*
 * An attribute of the resource is the same one by either of its names,
 * "host.name" and "resource.host.name": a widget that declares one follows
 * a variable on the other.
 */
function columnOf(
  attributeToColumn: AttributeToColumnMap,
  attributeKey: string,
): string | undefined {
  const mappedKeys: Array<string> = Object.keys(attributeToColumn);
  const mappedKey: string | undefined = [
    attributeKey,
    attributeKey.replace(/^resource\./, ""),
  ].find((key: string) => {
    return mappedKeys.includes(key);
  });
  return mappedKey ? attributeToColumn[mappedKey] : undefined;
}

/*
 * Applies dashboard variables to a Postgres model query at render time.
 *
 * Companion to `DashboardVariableInterpolation`, which targets OTel
 * attribute filters used by metric/log widgets. Resource list widgets
 * (Host, Kubernetes resources, Docker resources) query the model store
 * by column instead, so this helper translates the variable's bound
 * OTel attribute key into the matching column name before writing the
 * predicate. An empty/unset selection removes any prior filter on that
 * column so the list falls back to its widget-default view.
 */
export default class DashboardModelQueryInterpolation {
  public static applyToQuery(
    query: Record<string, unknown>,
    variables: Array<DashboardVariable> | undefined,
    attributeToColumn: AttributeToColumnMap,
  ): Record<string, unknown> {
    if (!variables || variables.length === 0) {
      return query;
    }

    let next: Record<string, unknown> = query;
    let changed: boolean = false;

    for (const variable of variables) {
      if (
        variable.type !== DashboardVariableType.TelemetryAttribute ||
        !variable.attributeKey
      ) {
        continue;
      }
      const column: string | undefined = columnOf(
        attributeToColumn,
        variable.attributeKey,
      );
      if (!column) {
        continue;
      }
      const resolved: ResolvedVariableValue | undefined =
        DashboardVariableInterpolation.resolveValue(variable);

      if (!resolved) {
        if (column in next) {
          if (!changed) {
            next = { ...query };
            changed = true;
          }
          delete next[column];
        }
        continue;
      }

      if (resolved.multi && resolved.multi.length > 0) {
        if (!changed) {
          next = { ...query };
          changed = true;
        }
        next[column] = new Includes(resolved.multi);
        continue;
      }

      if (resolved.scalar !== undefined && next[column] !== resolved.scalar) {
        if (!changed) {
          next = { ...query };
          changed = true;
        }
        next[column] = resolved.scalar;
      }
    }

    return changed ? next : query;
  }
}
