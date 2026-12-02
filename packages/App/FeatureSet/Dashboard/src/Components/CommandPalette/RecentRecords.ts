import IconProp from "Common/Types/Icon/IconProp";

/*
 * Recently opened records/entities from the command palette, persisted per
 * project in localStorage so a monitor, incident, alert, status page or user
 * opened through Search reappears in Recents on the next Cmd/Ctrl+K in that
 * project (and never leaks across projects).
 */

export const RECENT_RECORDS_STORAGE_KEY_PREFIX: string =
  "oneuptime-command-palette-recent-records";
export const RECENT_RECORDS_LIMIT: number = 7;

export interface RecentPaletteRecord {
  /** Stable id scoped to kind + modelId (e.g. "monitors-abc123"). */
  id: string;
  title: string;
  routePath: string;
  icon?: IconProp | undefined;
  iconColor?: string | undefined;
  /** Section/kind name shown as the breadcrumb (e.g. "Monitors", "Users"). */
  kindTitle: string;
}

export const getRecentRecordsStorageKey: (projectId: string) => string = (
  projectId: string,
): string => {
  return `${RECENT_RECORDS_STORAGE_KEY_PREFIX}-${projectId}`;
};

export const getRecentRecordCommandId: (recordId: string) => string = (
  recordId: string,
): string => {
  return `recent-record-${recordId}`;
};

const isValidRecentRecord: (value: unknown) => value is RecentPaletteRecord = (
  value: unknown,
): value is RecentPaletteRecord => {
  if (!value || typeof value !== "object") {
    return false;
  }

  const candidate: Record<string, unknown> = value as Record<string, unknown>;

  return (
    typeof candidate["id"] === "string" &&
    candidate["id"].length > 0 &&
    typeof candidate["title"] === "string" &&
    candidate["title"].length > 0 &&
    typeof candidate["routePath"] === "string" &&
    candidate["routePath"].length > 0 &&
    typeof candidate["kindTitle"] === "string" &&
    candidate["kindTitle"].length > 0
  );
};

export const readRecentRecords: (
  projectId: string,
) => Array<RecentPaletteRecord> = (
  projectId: string,
): Array<RecentPaletteRecord> => {
  if (!projectId) {
    return [];
  }

  try {
    if (typeof window === "undefined" || !window.localStorage) {
      return [];
    }

    const raw: string | null = window.localStorage.getItem(
      getRecentRecordsStorageKey(projectId),
    );

    if (!raw) {
      return [];
    }

    const parsed: unknown = JSON.parse(raw);

    if (!Array.isArray(parsed)) {
      return [];
    }

    return parsed
      .filter(isValidRecentRecord)
      .slice(0, RECENT_RECORDS_LIMIT);
  } catch {
    return [];
  }
};

export const writeRecentRecord: (
  projectId: string,
  record: RecentPaletteRecord,
) => void = (projectId: string, record: RecentPaletteRecord): void => {
  if (!projectId || !record.id || !record.title || !record.routePath) {
    return;
  }

  try {
    if (typeof window === "undefined" || !window.localStorage) {
      return;
    }

    const existing: Array<RecentPaletteRecord> = readRecentRecords(
      projectId,
    ).filter((item: RecentPaletteRecord): boolean => {
      return item.id !== record.id;
    });

    const next: Array<RecentPaletteRecord> = [record, ...existing].slice(
      0,
      RECENT_RECORDS_LIMIT,
    );

    window.localStorage.setItem(
      getRecentRecordsStorageKey(projectId),
      JSON.stringify(next),
    );
  } catch {
    // Ignore storage write errors (e.g. private mode, quota exceeded).
  }
};
