import Alert from "Common/Models/DatabaseModels/Alert";
import Incident from "Common/Models/DatabaseModels/Incident";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Service from "Common/Models/DatabaseModels/Service";
import TelemetryException from "Common/Models/DatabaseModels/TelemetryException";
import { CodeTaskContextType } from "Common/Types/AI/CodeTask";
import Includes from "Common/Types/BaseDatabase/Includes";
import MultiSearch from "Common/Types/BaseDatabase/MultiSearch";
import Query from "Common/Types/BaseDatabase/Query";
import Search from "Common/Types/BaseDatabase/Search";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Color from "Common/Types/Color";
import IconProp from "Common/Types/Icon/IconProp";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import { StateListType } from "Common/Utils/StateOrder";
import { getMonitorTypeTitle } from "../Monitor/MonitorTypeTitle";

/*
 * WHAT THE CODE "ADD CONTEXT" RECORD PICKERS READ AND FORMAT.
 *
 * Incidents, alerts, exceptions and monitors are browsed and searched right
 * inside the Add context dialog rather than in a cramped floating dropdown:
 *
 *  - Exceptions are listed most recently seen first, defaulting to unresolved
 *    ones with a one-click switch to all, searched by BOTH type and message,
 *    and named by their type and first line of message (never a raw UUID when
 *    the message is blank) alongside their status, service, environment,
 *    occurrence count and last-seen time.
 *  - Incidents and alerts are listed newest first, searched by title OR
 *    record number (INC-42, ALT-335), and shown with their number, state,
 *    severity, privacy pill and time.
 *  - Monitors are listed by name with their status (or Disabled in Paused
 *    tone) and translated monitor type.
 */

export type CodeContextRecordKind =
  | CodeTaskContextType.Exception
  | CodeTaskContextType.Incident
  | CodeTaskContextType.Alert
  | CodeTaskContextType.Monitor;

export type ExceptionStatusFilter = "unresolved" | "all";

export const CODE_CONTEXT_RECORD_PICKER_LIMIT: number = 30;
export const CODE_CONTEXT_RECORD_CHIP_MAX_LENGTH: number = 90;

const SEARCH_KEY: string = "_multiFieldSearch";

export interface CodeContextRecordPill {
  text: string;
  color?: Color | undefined;
  tone?: PillTone | undefined;
  /*
   * When set, `text` is a project record name whose default OneUptime names
   * translate in the reader's language while custom names stay as written
   * (Common/Utils/DefaultRecordNames).
   */
  list?: StateListType | undefined;
  isUserContent?: boolean | undefined;
  isDotHidden?: boolean | undefined;
  icon?: IconProp | undefined;
}

export interface CodeContextRecordItem {
  id: string;
  kind: CodeContextRecordKind;
  // "INC-87", "ALT-312", "#87", when the record has a number.
  number?: string | undefined;
  // Primary heading (exception type when present, incident/alert title, or monitor name).
  title: string;
  // Secondary text (exception message first line, or monitor description).
  subtitle?: string | undefined;
  // Whether title + subtitle are exception/code text (monospace + bdi).
  isCodeTitle?: boolean | undefined;
  // Whether `title` is a translation key ("Untitled", "Untitled exception").
  isTitleTranslatable?: boolean | undefined;
  // Label placed on the composer chip once added (shortened cleanly).
  chipLabel: string;
  // Full untruncated label for hover tooltip.
  tooltip: string;
  // Status pill (Unresolved/Resolved/Archived, Incident/Alert state, Monitor status/Disabled).
  statusPill?: CodeContextRecordPill | undefined;
  // Secondary pill (Service for Exception, Severity for Incident/Alert, Monitor type for Monitor).
  secondaryPill?: CodeContextRecordPill | undefined;
  // Optional third pill (Environment for Exception, Private lock for Incident/Alert).
  extraPill?: CodeContextRecordPill | undefined;
  // Occurrence count for Exceptions.
  occurrenceCount?: number | undefined;
  // Timestamp (lastSeenAt for Exceptions, declaredAt/createdAt for Incidents, createdAt for Alerts).
  date?: Date | undefined;
}

export interface CodeContextRecordListResult {
  items: Array<CodeContextRecordItem>;
  totalCount: number;
  hasMore: boolean;
}

export interface ExceptionHeading {
  title: string;
  subtitle?: string | undefined;
  isTitleTranslatable: boolean;
  fullText: string;
  chipLabel: string;
}

export const UNTITLED_EXCEPTION_LABEL: string =
  translationKey("Untitled exception");

export const shortenRecordLabel: (
  text: string,
  maxLength?: number,
) => string = (
  text: string,
  maxLength: number = CODE_CONTEXT_RECORD_CHIP_MAX_LENGTH,
): string => {
  const collapsed: string = text.split(/\s+/).join(" ").trim();

  if (collapsed.length <= maxLength) {
    return collapsed;
  }

  const cut: string = collapsed.substring(0, maxLength);
  const lastSpace: number = cut.lastIndexOf(" ");

  return `${(lastSpace > maxLength / 2 ? cut.substring(0, lastSpace) : cut).trimEnd()}…`;
};

const readDate: (value: unknown) => Date | undefined = (
  value: unknown,
): Date | undefined => {
  if (value instanceof Date) {
    return isNaN(value.getTime()) ? undefined : value;
  }

  if (typeof value === "string" && value.trim()) {
    const parsed: Date = new Date(value);

    return isNaN(parsed.getTime()) ? undefined : parsed;
  }

  return undefined;
};

const readColor: (value: unknown) => Color | undefined = (
  value: unknown,
): Color | undefined => {
  if (value instanceof Color) {
    return value.toString().trim() ? value : undefined;
  }

  if (typeof value === "string" && value.trim()) {
    return new Color(value.trim());
  }

  return undefined;
};

const readNumberLabel: (
  numberWithPrefix: unknown,
  number: unknown,
) => string | undefined = (
  numberWithPrefix: unknown,
  number: unknown,
): string | undefined => {
  if (typeof numberWithPrefix === "string" && numberWithPrefix.trim()) {
    return numberWithPrefix.trim();
  }

  if (typeof number === "number") {
    return `#${number}`;
  }

  return undefined;
};

/*
 * Human-readable exception heading: combines `exceptionType` and the first
 * non-empty line of `message` without repeating the type if the message
 * already starts with `${exceptionType}:`. When `message` is empty (common in
 * OTel / Java / Node errors), shows `exceptionType`; when both are empty,
 * falls back to the translatable "Untitled exception" — never a raw UUID.
 */
export const formatExceptionHeading: (
  exception: Pick<TelemetryException, "exceptionType" | "message">,
) => ExceptionHeading = (
  exception: Pick<TelemetryException, "exceptionType" | "message">,
): ExceptionHeading => {
  const rawType: string = (exception.exceptionType || "").trim();
  const firstLine: string =
    (exception.message || "")
      .split(/\r?\n/)
      .map((line: string): string => {
        return line.trim();
      })
      .find((line: string): boolean => {
        return line.length > 0;
      }) || "";

  if (rawType && firstLine) {
    const prefixWithColon: string = `${rawType}:`;
    const cleanMessage: string = firstLine.startsWith(prefixWithColon)
      ? firstLine.slice(prefixWithColon.length).trim()
      : firstLine;

    if (cleanMessage) {
      const fullText: string = `${rawType}: ${cleanMessage}`;

      return {
        title: rawType,
        subtitle: cleanMessage,
        isTitleTranslatable: false,
        fullText,
        chipLabel: shortenRecordLabel(fullText),
      };
    }

    return {
      title: rawType,
      isTitleTranslatable: false,
      fullText: rawType,
      chipLabel: shortenRecordLabel(rawType),
    };
  }

  if (rawType) {
    return {
      title: rawType,
      isTitleTranslatable: false,
      fullText: rawType,
      chipLabel: shortenRecordLabel(rawType),
    };
  }

  if (firstLine) {
    return {
      title: firstLine,
      isTitleTranslatable: false,
      fullText: firstLine,
      chipLabel: shortenRecordLabel(firstLine),
    };
  }

  return {
    title: UNTITLED_EXCEPTION_LABEL,
    isTitleTranslatable: true,
    fullText: "",
    chipLabel: "",
  };
};

export const formatExceptionRecordItem: (
  exception: TelemetryException,
  serviceById: Map<string, Service>,
) => CodeContextRecordItem | null = (
  exception: TelemetryException,
  serviceById: Map<string, Service>,
): CodeContextRecordItem | null => {
  const id: string = exception._id?.toString() || "";

  if (!id) {
    return null;
  }

  const heading: ExceptionHeading = formatExceptionHeading(exception);
  const isArchived: boolean = Boolean(exception.isArchived);
  const isResolved: boolean = Boolean(exception.isResolved);

  const statusPill: CodeContextRecordPill = isArchived
    ? {
        text: translationKey("Archived"),
        tone: PillTone.Paused,
      }
    : isResolved
      ? {
          text: translationKey("Resolved"),
          tone: PillTone.Success,
        }
      : {
          text: translationKey("Unresolved"),
          tone: PillTone.Danger,
        };

  const entityId: string = exception.primaryEntityId?.toString() || "";
  const service: Service | undefined = entityId
    ? serviceById.get(entityId)
    : undefined;
  const serviceName: string = service?.name?.trim() || "";
  const serviceColor: Color | undefined = readColor(service?.serviceColor);

  const secondaryPill: CodeContextRecordPill | undefined = serviceName
    ? {
        text: serviceName,
        isUserContent: true,
        ...(serviceColor
          ? { color: serviceColor }
          : { tone: PillTone.Neutral, isDotHidden: true }),
      }
    : undefined;

  const environment: string = (exception.environment || "").trim();
  const extraPill: CodeContextRecordPill | undefined = environment
    ? {
        text: environment,
        tone: PillTone.Neutral,
        isUserContent: true,
        isDotHidden: true,
      }
    : undefined;

  const occurrenceCount: number | undefined =
    typeof exception.occuranceCount === "number" &&
    exception.occuranceCount >= 0
      ? exception.occuranceCount
      : undefined;

  return {
    id,
    kind: CodeTaskContextType.Exception,
    title: heading.title,
    subtitle: heading.subtitle,
    isCodeTitle: !heading.isTitleTranslatable,
    isTitleTranslatable: heading.isTitleTranslatable,
    chipLabel: heading.chipLabel,
    tooltip: heading.fullText,
    statusPill,
    secondaryPill,
    extraPill,
    occurrenceCount,
    date: readDate(exception.lastSeenAt) || readDate(exception.firstSeenAt),
  };
};

export const formatIncidentRecordItem: (
  incident: Incident,
) => CodeContextRecordItem | null = (
  incident: Incident,
): CodeContextRecordItem | null => {
  const id: string = incident._id?.toString() || "";

  if (!id) {
    return null;
  }

  const number: string | undefined = readNumberLabel(
    incident.incidentNumberWithPrefix,
    incident.incidentNumber,
  );
  const rawTitle: string = (incident.title || "").trim();
  const hasTitle: boolean = rawTitle.length > 0;
  const fullText: string =
    number && hasTitle
      ? `${number}: ${rawTitle}`
      : hasTitle
        ? rawTitle
        : number || "";

  const stateName: string = incident.currentIncidentState?.name?.trim() || "";
  const severityName: string = incident.incidentSeverity?.name?.trim() || "";

  return {
    id,
    kind: CodeTaskContextType.Incident,
    number,
    title: hasTitle ? rawTitle : translationKey("Untitled"),
    isTitleTranslatable: !hasTitle,
    chipLabel: shortenRecordLabel(fullText),
    tooltip: fullText,
    statusPill: stateName
      ? {
          text: stateName,
          color: readColor(incident.currentIncidentState?.color),
          list: StateListType.IncidentState,
        }
      : undefined,
    secondaryPill: severityName
      ? {
          text: severityName,
          color: readColor(incident.incidentSeverity?.color),
          list: StateListType.IncidentSeverity,
        }
      : undefined,
    extraPill: incident.isPrivate
      ? {
          text: translationKey("Private"),
          tone: PillTone.Neutral,
          icon: IconProp.Lock,
        }
      : undefined,
    date: readDate(incident.declaredAt) || readDate(incident.createdAt),
  };
};

export const formatAlertRecordItem: (
  alert: Alert,
) => CodeContextRecordItem | null = (
  alert: Alert,
): CodeContextRecordItem | null => {
  const id: string = alert._id?.toString() || "";

  if (!id) {
    return null;
  }

  const number: string | undefined = readNumberLabel(
    alert.alertNumberWithPrefix,
    alert.alertNumber,
  );
  const rawTitle: string = (alert.title || "").trim();
  const hasTitle: boolean = rawTitle.length > 0;
  const fullText: string =
    number && hasTitle
      ? `${number}: ${rawTitle}`
      : hasTitle
        ? rawTitle
        : number || "";

  const stateName: string = alert.currentAlertState?.name?.trim() || "";
  const severityName: string = alert.alertSeverity?.name?.trim() || "";

  return {
    id,
    kind: CodeTaskContextType.Alert,
    number,
    title: hasTitle ? rawTitle : translationKey("Untitled"),
    isTitleTranslatable: !hasTitle,
    chipLabel: shortenRecordLabel(fullText),
    tooltip: fullText,
    statusPill: stateName
      ? {
          text: stateName,
          color: readColor(alert.currentAlertState?.color),
          list: StateListType.AlertState,
        }
      : undefined,
    secondaryPill: severityName
      ? {
          text: severityName,
          color: readColor(alert.alertSeverity?.color),
          list: StateListType.AlertSeverity,
        }
      : undefined,
    extraPill: alert.isPrivate
      ? {
          text: translationKey("Private"),
          tone: PillTone.Neutral,
          icon: IconProp.Lock,
        }
      : undefined,
    date: readDate(alert.createdAt),
  };
};

export const formatMonitorRecordItem: (
  monitor: Monitor,
) => CodeContextRecordItem | null = (
  monitor: Monitor,
): CodeContextRecordItem | null => {
  const id: string = monitor._id?.toString() || "";

  if (!id) {
    return null;
  }

  const rawName: string = (monitor.name || "").trim();
  const hasName: boolean = rawName.length > 0;
  const description: string =
    (monitor.description || "")
      .split(/\r?\n/)
      .map((line: string): string => {
        return line.trim();
      })
      .find((line: string): boolean => {
        return line.length > 0;
      }) || "";

  const isDisabled: boolean = Boolean(monitor.disableActiveMonitoring);
  const statusName: string = monitor.currentMonitorStatus?.name?.trim() || "";
  const statusPill: CodeContextRecordPill | undefined = isDisabled
    ? {
        text: translationKey("Disabled"),
        tone: PillTone.Paused,
      }
    : statusName
      ? {
          text: statusName,
          color: readColor(monitor.currentMonitorStatus?.color),
          list: StateListType.MonitorStatus,
        }
      : undefined;

  const monitorTypeTitle: string | undefined = monitor.monitorType
    ? getMonitorTypeTitle(monitor.monitorType as MonitorType)
    : undefined;

  return {
    id,
    kind: CodeTaskContextType.Monitor,
    title: hasName ? rawName : translationKey("Untitled"),
    subtitle: description || undefined,
    isTitleTranslatable: !hasName,
    chipLabel: shortenRecordLabel(rawName),
    tooltip: rawName,
    statusPill,
    secondaryPill: monitorTypeTitle
      ? {
          text: monitorTypeTitle,
          tone: PillTone.Neutral,
          isDotHidden: true,
          isUserContent: false,
        }
      : undefined,
  };
};

const fetchServicesForExceptions: (
  exceptions: Array<TelemetryException>,
) => Promise<Map<string, Service>> = async (
  exceptions: Array<TelemetryException>,
): Promise<Map<string, Service>> => {
  const serviceIds: Array<string> = Array.from(
    new Set(
      exceptions
        .filter((exception: TelemetryException): boolean => {
          return (
            !exception.primaryEntityType ||
            exception.primaryEntityType === ServiceType.OpenTelemetry
          );
        })
        .map((exception: TelemetryException): string => {
          return exception.primaryEntityId?.toString() || "";
        })
        .filter((id: string): boolean => {
          return Boolean(id) && ObjectID.isValidUUID(id);
        }),
    ),
  );

  const byId: Map<string, Service> = new Map();

  if (serviceIds.length === 0) {
    return byId;
  }

  try {
    const result: ListResult<Service> = await ModelAPI.getList<Service>({
      modelType: Service,
      query: {
        _id: new Includes(serviceIds),
      },
      select: {
        _id: true,
        name: true,
        serviceColor: true,
      },
      limit: serviceIds.length,
      skip: 0,
      sort: {},
    });

    for (const service of result.data || []) {
      const id: string = service._id?.toString() || "";

      if (id) {
        byId.set(id, service);
      }
    }
  } catch {
    // Best-effort service labels: missing Service read permission never blocks picking an exception.
  }

  return byId;
};

export const fetchCodeContextRecords: (data: {
  kind: CodeContextRecordKind;
  searchText: string;
  exceptionFilter?: ExceptionStatusFilter | undefined;
  limit?: number | undefined;
}) => Promise<CodeContextRecordListResult> = async (data: {
  kind: CodeContextRecordKind;
  searchText: string;
  exceptionFilter?: ExceptionStatusFilter | undefined;
  limit?: number | undefined;
}): Promise<CodeContextRecordListResult> => {
  const trimmed: string = data.searchText.trim();
  const limit: number = data.limit || CODE_CONTEXT_RECORD_PICKER_LIMIT;

  if (data.kind === CodeTaskContextType.Exception) {
    const query: Record<string, unknown> =
      data.exceptionFilter === "all"
        ? {}
        : {
            isResolved: false,
            isArchived: false,
          };

    if (trimmed) {
      query[SEARCH_KEY] = new MultiSearch({
        fields: ["exceptionType", "message"],
        value: trimmed,
      });
    }

    const result: ListResult<TelemetryException> =
      await ModelAPI.getList<TelemetryException>({
        modelType: TelemetryException,
        query: query as Query<TelemetryException>,
        select: {
          _id: true,
          exceptionType: true,
          message: true,
          occuranceCount: true,
          firstSeenAt: true,
          lastSeenAt: true,
          isResolved: true,
          isArchived: true,
          primaryEntityId: true,
          primaryEntityType: true,
          environment: true,
        },
        sort: {
          lastSeenAt: SortOrder.Descending,
        },
        limit,
        skip: 0,
      });

    const rows: Array<TelemetryException> = result.data || [];
    const serviceById: Map<string, Service> =
      await fetchServicesForExceptions(rows);
    const items: Array<CodeContextRecordItem> = rows
      .map((row: TelemetryException): CodeContextRecordItem | null => {
        return formatExceptionRecordItem(row, serviceById);
      })
      .filter(
        (item: CodeContextRecordItem | null): item is CodeContextRecordItem => {
          return item !== null;
        },
      );
    const totalCount: number =
      typeof result.count === "number" ? result.count : items.length;

    return {
      items,
      totalCount,
      hasMore: totalCount > items.length || items.length >= limit,
    };
  }

  if (data.kind === CodeTaskContextType.Incident) {
    const query: Record<string, unknown> = {};

    if (trimmed) {
      query[SEARCH_KEY] = new MultiSearch({
        fields: ["title", "incidentNumberWithPrefix"],
        value: trimmed,
      });
    }

    const result: ListResult<Incident> = await ModelAPI.getList<Incident>({
      modelType: Incident,
      query: query as Query<Incident>,
      select: {
        _id: true,
        title: true,
        incidentNumber: true,
        incidentNumberWithPrefix: true,
        createdAt: true,
        declaredAt: true,
        isPrivate: true,
        currentIncidentState: {
          name: true,
          color: true,
        },
        incidentSeverity: {
          name: true,
          color: true,
        },
      },
      sort: {
        createdAt: SortOrder.Descending,
      },
      limit,
      skip: 0,
    });

    const items: Array<CodeContextRecordItem> = (result.data || [])
      .map(formatIncidentRecordItem)
      .filter(
        (item: CodeContextRecordItem | null): item is CodeContextRecordItem => {
          return item !== null;
        },
      );
    const totalCount: number =
      typeof result.count === "number" ? result.count : items.length;

    return {
      items,
      totalCount,
      hasMore: totalCount > items.length || items.length >= limit,
    };
  }

  if (data.kind === CodeTaskContextType.Alert) {
    const query: Record<string, unknown> = {};

    if (trimmed) {
      query[SEARCH_KEY] = new MultiSearch({
        fields: ["title", "alertNumberWithPrefix"],
        value: trimmed,
      });
    }

    const result: ListResult<Alert> = await ModelAPI.getList<Alert>({
      modelType: Alert,
      query: query as Query<Alert>,
      select: {
        _id: true,
        title: true,
        alertNumber: true,
        alertNumberWithPrefix: true,
        createdAt: true,
        isPrivate: true,
        currentAlertState: {
          name: true,
          color: true,
        },
        alertSeverity: {
          name: true,
          color: true,
        },
      },
      sort: {
        createdAt: SortOrder.Descending,
      },
      limit,
      skip: 0,
    });

    const items: Array<CodeContextRecordItem> = (result.data || [])
      .map(formatAlertRecordItem)
      .filter(
        (item: CodeContextRecordItem | null): item is CodeContextRecordItem => {
          return item !== null;
        },
      );
    const totalCount: number =
      typeof result.count === "number" ? result.count : items.length;

    return {
      items,
      totalCount,
      hasMore: totalCount > items.length || items.length >= limit,
    };
  }

  const query: Query<Monitor> = trimmed ? { name: new Search(trimmed) } : {};

  const result: ListResult<Monitor> = await ModelAPI.getList<Monitor>({
    modelType: Monitor,
    query,
    select: {
      _id: true,
      name: true,
      description: true,
      monitorType: true,
      disableActiveMonitoring: true,
      currentMonitorStatus: {
        name: true,
        color: true,
      },
    },
    sort: {
      name: SortOrder.Ascending,
    },
    limit,
    skip: 0,
  });

  const items: Array<CodeContextRecordItem> = (result.data || [])
    .map(formatMonitorRecordItem)
    .filter(
      (item: CodeContextRecordItem | null): item is CodeContextRecordItem => {
        return item !== null;
      },
    );
  const totalCount: number =
    typeof result.count === "number" ? result.count : items.length;

  return {
    items,
    totalCount,
    hasMore: totalCount > items.length || items.length >= limit,
  };
};
