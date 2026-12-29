import DashboardBaseComponent from "Common/Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardViewConfig, {
  DashboardVersionSnapshot,
} from "Common/Types/Dashboard/DashboardViewConfig";
import { getDashboardRowHeight } from "Common/Types/Dashboard/DashboardRowHeight";
import { JSONValue } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import { getDashboardViewConfigSignature } from "Common/Utils/Dashboard/DashboardViewConfigSignature";
import StoredDashboardViewConfig from "Common/Utils/Dashboard/StoredDashboardViewConfig";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { getWidgetDisplayName } from "../Canvas/ComponentSettingsModal";

export const MAX_DASHBOARD_HISTORY_STEPS: number = 50;
export const MAX_DASHBOARD_VERSION_SNAPSHOTS: number = 15;
// Keep embedded JSONB history comfortably bounded even on large dashboards.
export const MAX_DASHBOARD_VERSION_HISTORY_BYTES: number = 512 * 1024;

export interface DashboardEditHistoryState {
  past: Array<DashboardViewConfig>;
  present: DashboardViewConfig;
  future: Array<DashboardViewConfig>;
}

export interface DashboardSaveConflict {
  base: DashboardViewConfig;
  theirs: DashboardViewConfig;
  theirsUpdatedAt: number | null;
  ours: DashboardViewConfig;
}

export type DashboardConfigChangeKind =
  | "added"
  | "removed"
  | "updated"
  | "moved"
  | "variables"
  | "timeRange"
  | "refreshInterval"
  | "rowHeight";

export interface DashboardConfigChange {
  kind: DashboardConfigChangeKind;
  widgetName?: string | undefined;
}

export class DashboardSaveConflictError extends Error {
  public readonly isDashboardSaveConflict: boolean = true;

  public constructor(
    message: string = "Someone else saved this dashboard while you were editing it.",
  ) {
    super(message);
    this.name = "DashboardSaveConflictError";
  }
}

export function isDashboardSaveConflictError(error: unknown): boolean {
  if (error instanceof DashboardSaveConflictError) {
    return true;
  }

  return (
    typeof error === "object" &&
    error !== null &&
    (error as { isDashboardSaveConflict?: unknown }).isDashboardSaveConflict ===
      true
  );
}

export function cloneDashboardViewConfig(
  config: DashboardViewConfig,
): DashboardViewConfig {
  const serialized: string = JSON.stringify(
    JSONFunctions.serializeValue(config as unknown as JSONValue),
  );
  const parsed: unknown = JSON.parse(serialized);
  const revived: DashboardViewConfig = StoredDashboardViewConfig.read(parsed);

  if (Array.isArray(config.versionHistory)) {
    revived.versionHistory = config.versionHistory.map(
      (snapshot: DashboardVersionSnapshot): DashboardVersionSnapshot => {
        return {
          ...snapshot,
          config: JSON.parse(JSON.stringify(snapshot.config)) as Omit<
            DashboardViewConfig,
            "versionHistory"
          >,
        };
      },
    );
  } else {
    delete revived.versionHistory;
  }

  return revived;
}

export function stripDashboardVersionHistory(
  config: DashboardViewConfig,
): Omit<DashboardViewConfig, "versionHistory"> {
  const serialized: unknown = JSON.parse(
    JSON.stringify(
      JSONFunctions.serializeValue(config as unknown as JSONValue),
    ),
  );

  if (
    serialized &&
    typeof serialized === "object" &&
    !Array.isArray(serialized)
  ) {
    delete (serialized as { versionHistory?: unknown }).versionHistory;
  }

  return serialized as Omit<DashboardViewConfig, "versionHistory">;
}

export function createDashboardEditHistory(
  initial: DashboardViewConfig,
): DashboardEditHistoryState {
  return {
    past: [],
    present: cloneDashboardViewConfig(initial),
    future: [],
  };
}

export function pushDashboardEditHistory(
  history: DashboardEditHistoryState,
  next: DashboardViewConfig,
): DashboardEditHistoryState {
  if (
    getDashboardViewConfigSignature(history.present) ===
    getDashboardViewConfigSignature(next)
  ) {
    return history;
  }

  const past: Array<DashboardViewConfig> = [
    ...history.past,
    cloneDashboardViewConfig(history.present),
  ];

  const boundedPast: Array<DashboardViewConfig> =
    past.length > MAX_DASHBOARD_HISTORY_STEPS
      ? past.slice(past.length - MAX_DASHBOARD_HISTORY_STEPS)
      : past;

  return {
    past: boundedPast,
    present: cloneDashboardViewConfig(next),
    future: [],
  };
}

export function canUndoDashboardEditHistory(
  history: DashboardEditHistoryState,
): boolean {
  return history.past.length > 0;
}

export function canRedoDashboardEditHistory(
  history: DashboardEditHistoryState,
): boolean {
  return history.future.length > 0;
}

export function undoDashboardEditHistory(
  history: DashboardEditHistoryState,
): DashboardEditHistoryState {
  if (history.past.length === 0) {
    return history;
  }

  const previous: DashboardViewConfig = history.past[history.past.length - 1]!;
  const nextPast: Array<DashboardViewConfig> = history.past.slice(0, -1);
  const nextFuture: Array<DashboardViewConfig> = [
    cloneDashboardViewConfig(history.present),
    ...history.future,
  ].slice(0, MAX_DASHBOARD_HISTORY_STEPS);

  return {
    past: nextPast,
    present: cloneDashboardViewConfig(previous),
    future: nextFuture,
  };
}

export function redoDashboardEditHistory(
  history: DashboardEditHistoryState,
): DashboardEditHistoryState {
  if (history.future.length === 0) {
    return history;
  }

  const [next, ...restFuture] = history.future;
  const nextPast: Array<DashboardViewConfig> = [
    ...history.past,
    cloneDashboardViewConfig(history.present),
  ].slice(-MAX_DASHBOARD_HISTORY_STEPS);

  return {
    past: nextPast,
    present: cloneDashboardViewConfig(next!),
    future: restFuture,
  };
}

function getWidgetChangeLabel(component: DashboardBaseComponent): string {
  const displayName: string = getWidgetDisplayName(component);

  if (displayName) {
    return displayName;
  }

  return String(component.componentType || "Widget");
}

function serializeForCompare(value: unknown): string {
  return JSON.stringify(
    JSONFunctions.serializeValue(value as unknown as JSONValue),
  );
}

export function describeDashboardConfigChanges(
  before: DashboardViewConfig,
  after: DashboardViewConfig,
): Array<DashboardConfigChange> {
  const changes: Array<DashboardConfigChange> = [];

  const beforeById: Map<string, DashboardBaseComponent> = new Map(
    (before.components || []).map(
      (component: DashboardBaseComponent): [string, DashboardBaseComponent] => {
        return [component.componentId.toString(), component];
      },
    ),
  );
  const afterById: Map<string, DashboardBaseComponent> = new Map(
    (after.components || []).map(
      (component: DashboardBaseComponent): [string, DashboardBaseComponent] => {
        return [component.componentId.toString(), component];
      },
    ),
  );

  for (const [id, afterWidget] of afterById.entries()) {
    const beforeWidget: DashboardBaseComponent | undefined = beforeById.get(id);

    if (!beforeWidget) {
      changes.push({
        kind: "added",
        widgetName: getWidgetChangeLabel(afterWidget),
      });
      continue;
    }

    const argsChanged: boolean =
      beforeWidget.componentType !== afterWidget.componentType ||
      serializeForCompare(beforeWidget.arguments) !==
        serializeForCompare(afterWidget.arguments);

    if (argsChanged) {
      changes.push({
        kind: "updated",
        widgetName: getWidgetChangeLabel(afterWidget),
      });
      continue;
    }

    const layoutChanged: boolean =
      beforeWidget.topInDashboardUnits !== afterWidget.topInDashboardUnits ||
      beforeWidget.leftInDashboardUnits !== afterWidget.leftInDashboardUnits ||
      beforeWidget.widthInDashboardUnits !==
        afterWidget.widthInDashboardUnits ||
      beforeWidget.heightInDashboardUnits !==
        afterWidget.heightInDashboardUnits;

    if (layoutChanged) {
      changes.push({
        kind: "moved",
        widgetName: getWidgetChangeLabel(afterWidget),
      });
    }
  }

  for (const [id, beforeWidget] of beforeById.entries()) {
    if (!afterById.has(id)) {
      changes.push({
        kind: "removed",
        widgetName: getWidgetChangeLabel(beforeWidget),
      });
    }
  }

  const beforeVars: string = serializeForCompare(before.variables || []);
  const afterVars: string = serializeForCompare(after.variables || []);
  if (beforeVars !== afterVars) {
    changes.push({ kind: "variables" });
  }

  if ((before.timeRange || "") !== (after.timeRange || "")) {
    changes.push({ kind: "timeRange" });
  }

  if ((before.refreshInterval || "") !== (after.refreshInterval || "")) {
    changes.push({ kind: "refreshInterval" });
  }

  if (
    getDashboardRowHeight(before.rowHeight) !==
    getDashboardRowHeight(after.rowHeight)
  ) {
    changes.push({ kind: "rowHeight" });
  }

  return changes;
}

export function formatDashboardConfigChange(
  change: DashboardConfigChange,
  translator?: Translator | undefined,
): string {
  const widgetName: string = change.widgetName || "Widget";

  switch (change.kind) {
    case "added":
      return translator
        ? translator.translateTemplate('Added "{{name}}"', { name: widgetName })
        : `Added "${widgetName}"`;
    case "removed":
      return translator
        ? translator.translateTemplate('Removed "{{name}}"', {
            name: widgetName,
          })
        : `Removed "${widgetName}"`;
    case "updated":
      return translator
        ? translator.translateTemplate('Updated "{{name}}"', {
            name: widgetName,
          })
        : `Updated "${widgetName}"`;
    case "moved":
      return translator
        ? translator.translateTemplate('Moved or resized "{{name}}"', {
            name: widgetName,
          })
        : `Moved or resized "${widgetName}"`;
    case "variables":
      return (
        translator?.translateText("Updated dashboard variables") ||
        "Updated dashboard variables"
      );
    case "timeRange":
      return (
        translator?.translateText("Updated default time range") ||
        "Updated default time range"
      );
    case "refreshInterval":
      return (
        translator?.translateText("Updated default auto-refresh") ||
        "Updated default auto-refresh"
      );
    case "rowHeight":
      return (
        translator?.translateText("Updated row height") || "Updated row height"
      );
  }
}

function summarizeChangesForSnapshot(
  previousConfig: DashboardViewConfig | null | undefined,
  nextConfig: DashboardViewConfig,
): string {
  if (!previousConfig) {
    const count: number = nextConfig.components?.length || 0;
    return count === 1 ? "Saved 1 widget" : `Saved ${count} widgets`;
  }

  const changes: Array<DashboardConfigChange> = describeDashboardConfigChanges(
    previousConfig,
    nextConfig,
  );

  if (changes.length === 0) {
    return "Saved dashboard";
  }

  const first: string = formatDashboardConfigChange(changes[0]!);
  if (changes.length === 1) {
    return first;
  }

  return `${first} (+${changes.length - 1} more)`;
}

function boundVersionHistory(
  snapshots: Array<DashboardVersionSnapshot>,
): Array<DashboardVersionSnapshot> {
  const trimmed: Array<DashboardVersionSnapshot> = snapshots.slice(
    0,
    MAX_DASHBOARD_VERSION_SNAPSHOTS,
  );

  while (
    trimmed.length > 1 &&
    JSON.stringify(trimmed).length > MAX_DASHBOARD_VERSION_HISTORY_BYTES
  ) {
    trimmed.pop();
  }

  return trimmed;
}

export function appendDashboardVersionSnapshot(data: {
  previousConfig?: DashboardViewConfig | null | undefined;
  nextConfig: DashboardViewConfig;
  savedAt?: string | undefined;
  summary?: string | undefined;
}): DashboardViewConfig {
  const existingHistory: Array<DashboardVersionSnapshot> = Array.isArray(
    data.nextConfig.versionHistory,
  )
    ? data.nextConfig.versionHistory
    : Array.isArray(data.previousConfig?.versionHistory)
      ? data.previousConfig.versionHistory
      : [];

  let history: Array<DashboardVersionSnapshot> = [...existingHistory];
  let highestVersion: number = history.reduce(
    (max: number, item: DashboardVersionSnapshot): number => {
      return Math.max(max, item.versionNumber || 0);
    },
    0,
  );

  const savedAt: string = data.savedAt || new Date().toISOString();

  /*
   * On the first save of a dashboard that has no version history yet,
   * capture the previous saved board as v1 when it differs so the editor can
   * always roll back to the state before their first versioned save.
   */
  if (
    history.length === 0 &&
    data.previousConfig &&
    (data.previousConfig.components?.length || 0) > 0 &&
    getDashboardViewConfigSignature(data.previousConfig) !==
      getDashboardViewConfigSignature(data.nextConfig)
  ) {
    highestVersion += 1;
    history.unshift({
      id: ObjectID.generate().toString(),
      versionNumber: highestVersion,
      savedAt: savedAt,
      summary: "Previous saved version",
      widgetCount: data.previousConfig.components?.length || 0,
      config: stripDashboardVersionHistory(data.previousConfig),
    });
  }

  highestVersion += 1;
  const newSnapshot: DashboardVersionSnapshot = {
    id: ObjectID.generate().toString(),
    versionNumber: highestVersion,
    savedAt: savedAt,
    summary:
      data.summary ||
      summarizeChangesForSnapshot(data.previousConfig, data.nextConfig),
    widgetCount: data.nextConfig.components?.length || 0,
    config: stripDashboardVersionHistory(data.nextConfig),
  };

  history = boundVersionHistory([newSnapshot, ...history]);

  return {
    ...data.nextConfig,
    versionHistory: history,
  };
}

export function restoreDashboardVersionSnapshot(
  currentConfig: DashboardViewConfig,
  snapshot: DashboardVersionSnapshot,
): DashboardViewConfig {
  const restored: DashboardViewConfig = StoredDashboardViewConfig.read(
    snapshot.config,
  );

  if (Array.isArray(currentConfig.versionHistory)) {
    restored.versionHistory = currentConfig.versionHistory;
  }

  return restored;
}

export function toTimestampMs(value: unknown): number | null {
  if (value === null || value === undefined) {
    return null;
  }

  if (value instanceof Date) {
    const time: number = value.getTime();
    return Number.isNaN(time) ? null : time;
  }

  if (typeof value === "number") {
    return Number.isFinite(value) ? value : null;
  }

  if (typeof value === "string") {
    const trimmed: string = value.trim();
    if (!trimmed) {
      return null;
    }
    const parsed: number = Date.parse(trimmed);
    return Number.isNaN(parsed) ? null : parsed;
  }

  if (
    typeof value === "object" &&
    "value" in (value as Record<string, unknown>)
  ) {
    return toTimestampMs((value as { value?: unknown }).value);
  }

  return null;
}
