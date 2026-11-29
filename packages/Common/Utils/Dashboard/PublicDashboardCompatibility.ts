import DashboardBaseComponent from "../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardComponentType, {
  isDashboardComponentType,
  isDataSourceComponentType,
} from "../../Types/Dashboard/DashboardComponentType";
import { isPublicDashboardUndrawnWidgetType } from "../../Types/Dashboard/PublicDashboardServedSettings";
import DashboardViewConfig from "../../Types/Dashboard/DashboardViewConfig";
import DataSourceWidgetQueries from "../DataSource/DataSourceWidgetQueries";
import StoredDashboardViewConfig from "./StoredDashboardViewConfig";

export type PublicDashboardIncompatibilityReason =
  | "undrawn_widget_type"
  | "external_data_source"
  | "unknown_widget_type";

export interface PublicDashboardIncompatibleWidget {
  componentId: string;
  componentType: string;
  title: string;
  reason: PublicDashboardIncompatibilityReason;
}

const TITLE_KEYS: ReadonlyArray<string> = [
  "title",
  "chartTitle",
  "tableTitle",
  "gaugeTitle",
  "widgetTitle",
  "text",
];

function extractWidgetTitle(component: DashboardBaseComponent): string {
  const args: Record<string, unknown> =
    (component.arguments as Record<string, unknown> | undefined) || {};

  for (const key of TITLE_KEYS) {
    const raw: unknown = args[key];
    if (typeof raw === "string" && raw.trim()) {
      return raw.trim();
    }
  }

  return "";
}

/*
 * Check whether a single widget will render on a public dashboard link, using
 * the exact same rules enforced by PublicDashboardViewConfig.sanitize on the
 * server:
 *
 *   - Undrawn widget types (logs chart, trace chart/table, security events,
 *     product analytics funnel/retention, cloud cost) show an unavailable
 *     placeholder on public links.
 *   - External Data Source widgets (anything other than This project's
 *     metrics PromQL) are omitted from public links so credentials and raw
 *     queries are never exposed.
 *   - Unknown widget types cannot be drawn on public links.
 */
export function getWidgetPublicDashboardIncompatibility(
  component: DashboardBaseComponent,
): PublicDashboardIncompatibilityReason | null {
  if (!isDashboardComponentType(component.componentType)) {
    return "unknown_widget_type";
  }

  if (isPublicDashboardUndrawnWidgetType(component.componentType)) {
    return "undrawn_widget_type";
  }

  if (
    isDataSourceComponentType(component.componentType) &&
    !DataSourceWidgetQueries.readsOnlyProjectMetrics(
      component.componentType as DashboardComponentType,
      component.arguments,
    )
  ) {
    return "external_data_source";
  }

  return null;
}

export function isWidgetSupportedOnPublicDashboard(
  component: DashboardBaseComponent,
): boolean {
  return getWidgetPublicDashboardIncompatibility(component) === null;
}

/*
 * Inspect a dashboard's stored config and list every widget that will be
 * omitted or shown as unavailable on a public dashboard link.
 */
export function getPublicDashboardIncompatibleWidgets(
  dashboardViewConfig: unknown,
): Array<PublicDashboardIncompatibleWidget> {
  if (!dashboardViewConfig) {
    return [];
  }

  const config: DashboardViewConfig =
    StoredDashboardViewConfig.read(dashboardViewConfig);
  const incompatible: Array<PublicDashboardIncompatibleWidget> = [];

  for (const component of config.components || []) {
    const reason: PublicDashboardIncompatibilityReason | null =
      getWidgetPublicDashboardIncompatibility(component);

    if (reason) {
      incompatible.push({
        componentId: component.componentId.toString(),
        componentType: String(component.componentType || ""),
        title: extractWidgetTitle(component),
        reason,
      });
    }
  }

  return incompatible;
}
