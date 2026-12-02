import React, { useEffect, useMemo, useState } from "react";
import { View } from "react-native";
import { useTheme } from "../theme";
import { spacing } from "../theme/tokens";
import { useAllProjectIncidents } from "../hooks/useAllProjectIncidents";
import { useAllProjectAlerts } from "../hooks/useAllProjectAlerts";
import { useAllProjectMonitors } from "../hooks/useAllProjectMonitors";
import { getMonitorStatusColor } from "../monitors/statusGuidance";
import { getMonitorRowStatus } from "../utils/monitorHealth";
import { matchesSearch } from "../utils/search";
import { getReadableIndicatorColor, rgbToHex } from "../utils/color";
import { formatRelativeTime } from "../utils/date";
import type {
  ColorField,
  ProjectAlertItem,
  ProjectIncidentItem,
  ProjectMonitorItem,
} from "../api/types";
import AppText from "./AppText";
import EmptyState from "./EmptyState";
import {
  ListGroup,
  ListItem,
  LIST_SEPARATOR_INSET_WITH_ICON,
} from "./ListGroup";
import { getMonitorTypeLabel } from "./MonitorCard";
import SectionHeader from "./SectionHeader";

/** How many matches a section shows before "Show all". */
export const SEARCH_SECTION_PREVIEW: number = 5;

export type SearchKind = "incidents" | "alerts" | "monitors";

interface SearchMatch {
  key: string;
  title: string;
  subtitle: string;
  dotColor: string;
  accessibilityLabel: string;
  /** 0 for a reference typed in full, 1 for a title it starts, 2 otherwise. */
  rank: number;
  onPress: () => void;
}

interface SectionState {
  matches: number;
  isLoading: boolean;
  isError: boolean;
}

export interface GlobalSearchResultsProps {
  query: string;
  showIncidents: boolean;
  showAlerts: boolean;
  showMonitors: boolean;
  onOpenIncident: (incidentId: string, projectId: string) => void;
  onOpenAlert: (alertId: string, projectId: string) => void;
  onOpenMonitor: (monitorId: string, projectId: string) => void;
}

/** "incidents, alerts and monitors": the kinds a search covers, in words. */
export function describeSearchKinds(kinds: SearchKind[]): string {
  if (kinds.length <= 1) {
    return kinds[0] ?? "";
  }
  return `${kinds.slice(0, -1).join(", ")} and ${kinds[kinds.length - 1]}`;
}

/*
 * How well a record answers a query. A reference typed in full ("INC-1042",
 * "#1042" or "1042") is what somebody pasted from a page or a chat, so it
 * goes first; a title the query starts comes next; then everything else
 * that matched, newest first, as the list came.
 */
export function rankMatch(
  query: string,
  references: Array<string | number | null | undefined>,
  title: string,
): number {
  const typed: string = query.trim().toLocaleLowerCase();
  const exact: boolean = references.some(
    (reference: string | number | null | undefined) => {
      if (reference === null || reference === undefined || reference === "") {
        return false;
      }
      const value: string = String(reference).toLocaleLowerCase();
      return typed === value || typed === `#${value}`;
    },
  );
  if (exact) {
    return 0;
  }
  return title.toLocaleLowerCase().startsWith(typed) ? 1 : 2;
}

function byRank(a: SearchMatch, b: SearchMatch): number {
  // Array.prototype.sort is stable, so equal ranks keep the newest first.
  return a.rank - b.rank;
}

function readableDot(
  color: ColorField | undefined,
  fallback: string,
  background: string,
  dark: boolean,
): string {
  return getReadableIndicatorColor(
    color ? rgbToHex(color) : fallback,
    background,
    dark,
  );
}

/**
 * One kind of record's matches: a heading with the count, the first few
 * rows, and a row that shows the rest. While its list loads, or when it
 * fails, the section says so in a row of its own, so the other kinds'
 * results stay in place.
 */
function MatchSection({
  kind,
  title,
  matches,
  isLoading,
  isError,
  onRetry,
}: {
  kind: SearchKind;
  title: string;
  matches: SearchMatch[];
  isLoading: boolean;
  isError: boolean;
  onRetry: () => void;
}): React.JSX.Element | null {
  const { theme } = useTheme();
  const [expanded, setExpanded] = useState<boolean>(false);
  const loadingOnly: boolean = isLoading && matches.length === 0;
  const failedOnly: boolean = isError && matches.length === 0;

  if (!loadingOnly && !failedOnly && matches.length === 0) {
    return null;
  }

  const visible: SearchMatch[] = expanded
    ? matches
    : matches.slice(0, SEARCH_SECTION_PREVIEW);
  const hidden: number = matches.length - visible.length;

  return (
    <View testID={`global-search-${kind}`}>
      <SectionHeader
        title={title}
        count={loadingOnly || failedOnly ? undefined : matches.length}
      />
      <ListGroup separatorInset={LIST_SEPARATOR_INSET_WITH_ICON}>
        {loadingOnly ? (
          <ListItem
            testID={`global-search-${kind}-loading`}
            title={`Searching ${kind}…`}
            icon="hourglass-outline"
          />
        ) : null}
        {failedOnly ? (
          <ListItem
            testID={`global-search-${kind}-error`}
            title={`Could not search ${kind}`}
            subtitle="Check your connection, then tap to try again."
            icon="cloud-offline-outline"
            accessibilityHint={`Searches ${kind} again`}
            onPress={onRetry}
          />
        ) : null}
        {visible.map((match: SearchMatch) => {
          return (
            <ListItem
              key={match.key}
              testID={`global-search-result-${match.key}`}
              title={match.title}
              subtitle={match.subtitle}
              accessibilityLabel={match.accessibilityLabel}
              showChevron
              onPress={match.onPress}
              leading={
                <View
                  style={{
                    width: 24,
                    alignSelf: "flex-start",
                    alignItems: "center",
                    paddingTop: 8,
                  }}
                >
                  <View
                    testID={`global-search-result-${match.key}-dot`}
                    style={{
                      width: 9,
                      height: 9,
                      borderRadius: 5,
                      backgroundColor: match.dotColor,
                    }}
                  />
                </View>
              }
            />
          );
        })}
        {hidden > 0 ? (
          <ListItem
            testID={`global-search-${kind}-show-all`}
            title={`Show all ${matches.length} ${kind}`}
            icon="chevron-down"
            iconColor={theme.colors.actionPrimary}
            accessibilityHint={`Shows the other ${hidden} matching ${kind}`}
            onPress={() => {
              setExpanded(true);
            }}
          />
        ) : null}
      </ListGroup>
    </View>
  );
}

interface KindResultsProps {
  query: string;
  onState: (kind: SearchKind, state: SectionState) => void;
}

function useReportState(
  kind: SearchKind,
  state: SectionState,
  onState: KindResultsProps["onState"],
): void {
  const { matches, isLoading, isError } = state;
  useEffect(() => {
    onState(kind, { matches, isLoading, isError });
  }, [kind, matches, isLoading, isError, onState]);
}

function IncidentResults({
  query,
  onState,
  onOpen,
}: KindResultsProps & {
  onOpen: GlobalSearchResultsProps["onOpenIncident"];
}): React.JSX.Element | null {
  const { theme } = useTheme();
  const { items, isLoading, isError, refetch } = useAllProjectIncidents();
  const matches: SearchMatch[] = useMemo(() => {
    return items
      .filter((wrapped: ProjectIncidentItem) => {
        const incident: ProjectIncidentItem["item"] = wrapped.item;
        return matchesSearch(query, [
          incident.title,
          incident._id,
          incident.incidentNumber,
          incident.incidentNumberWithPrefix,
          incident.description,
          incident.currentIncidentState?.name,
          incident.incidentSeverity?.name,
          wrapped.projectName,
          ...(incident.monitors ?? []).map((monitor: { name: string }) => {
            return monitor.name;
          }),
        ]);
      })
      .map((wrapped: ProjectIncidentItem): SearchMatch => {
        const incident: ProjectIncidentItem["item"] = wrapped.item;
        const reference: string =
          incident.incidentNumberWithPrefix ||
          (incident.incidentNumber !== undefined
            ? `#${incident.incidentNumber}`
            : "Incident");
        const age: string = formatRelativeTime(
          incident.declaredAt || incident.createdAt,
        );
        const facts: string[] = [
          reference,
          incident.incidentSeverity?.name,
          incident.currentIncidentState?.name,
          age !== "—" ? age : undefined,
        ].filter((part: string | undefined): part is string => {
          return Boolean(part);
        });
        return {
          key: `incident-${incident._id}`,
          title: incident.title,
          subtitle: facts.join(" · "),
          dotColor: readableDot(
            incident.incidentSeverity?.color ??
              incident.currentIncidentState?.color,
            theme.colors.textTertiary,
            theme.colors.backgroundElevated,
            theme.dark,
          ),
          accessibilityLabel: `Incident ${reference}: ${incident.title}. ${facts.slice(1).join(", ")}. Opens the incident.`,
          rank: rankMatch(
            query,
            [incident.incidentNumberWithPrefix, incident.incidentNumber],
            incident.title,
          ),
          onPress: () => {
            onOpen(incident._id, wrapped.projectId);
          },
        };
      })
      .sort(byRank);
  }, [items, query, theme, onOpen]);

  useReportState(
    "incidents",
    { matches: matches.length, isLoading, isError },
    onState,
  );

  return (
    <MatchSection
      kind="incidents"
      title="Incidents"
      matches={matches}
      isLoading={isLoading}
      isError={isError}
      onRetry={() => {
        void refetch();
      }}
    />
  );
}

function AlertResults({
  query,
  onState,
  onOpen,
}: KindResultsProps & {
  onOpen: GlobalSearchResultsProps["onOpenAlert"];
}): React.JSX.Element | null {
  const { theme } = useTheme();
  const { items, isLoading, isError, refetch } = useAllProjectAlerts();
  const matches: SearchMatch[] = useMemo(() => {
    return items
      .filter((wrapped: ProjectAlertItem) => {
        const alert: ProjectAlertItem["item"] = wrapped.item;
        return matchesSearch(query, [
          alert.title,
          alert._id,
          alert.alertNumber,
          alert.alertNumberWithPrefix,
          alert.description,
          alert.currentAlertState?.name,
          alert.alertSeverity?.name,
          alert.monitor?.name,
          wrapped.projectName,
        ]);
      })
      .map((wrapped: ProjectAlertItem): SearchMatch => {
        const alert: ProjectAlertItem["item"] = wrapped.item;
        const reference: string =
          alert.alertNumberWithPrefix ||
          (alert.alertNumber !== undefined ? `#${alert.alertNumber}` : "Alert");
        const age: string = formatRelativeTime(alert.createdAt);
        const facts: string[] = [
          reference,
          alert.alertSeverity?.name,
          alert.currentAlertState?.name,
          age !== "—" ? age : undefined,
        ].filter((part: string | undefined): part is string => {
          return Boolean(part);
        });
        return {
          key: `alert-${alert._id}`,
          title: alert.title,
          subtitle: facts.join(" · "),
          dotColor: readableDot(
            alert.alertSeverity?.color ?? alert.currentAlertState?.color,
            theme.colors.textTertiary,
            theme.colors.backgroundElevated,
            theme.dark,
          ),
          accessibilityLabel: `Alert ${reference}: ${alert.title}. ${facts.slice(1).join(", ")}. Opens the alert.`,
          rank: rankMatch(
            query,
            [alert.alertNumberWithPrefix, alert.alertNumber],
            alert.title,
          ),
          onPress: () => {
            onOpen(alert._id, wrapped.projectId);
          },
        };
      })
      .sort(byRank);
  }, [items, query, theme, onOpen]);

  useReportState(
    "alerts",
    { matches: matches.length, isLoading, isError },
    onState,
  );

  return (
    <MatchSection
      kind="alerts"
      title="Alerts"
      matches={matches}
      isLoading={isLoading}
      isError={isError}
      onRetry={() => {
        void refetch();
      }}
    />
  );
}

function MonitorResults({
  query,
  onState,
  onOpen,
}: KindResultsProps & {
  onOpen: GlobalSearchResultsProps["onOpenMonitor"];
}): React.JSX.Element | null {
  const { theme } = useTheme();
  const { items, isLoading, isError, refetch } = useAllProjectMonitors();
  const matches: SearchMatch[] = useMemo(() => {
    const now: Date = new Date();
    return items
      .filter((wrapped: ProjectMonitorItem) => {
        const monitor: ProjectMonitorItem["item"] = wrapped.item;
        return matchesSearch(query, [
          monitor.name,
          monitor._id,
          monitor.monitorType,
          monitor.description,
          monitor.currentMonitorStatus?.name,
          wrapped.projectName,
        ]);
      })
      .map((wrapped: ProjectMonitorItem): SearchMatch => {
        const monitor: ProjectMonitorItem["item"] = wrapped.item;
        // The words and colour the Monitors list gives the same monitor.
        const status: ReturnType<typeof getMonitorRowStatus> =
          getMonitorRowStatus(monitor, now);
        const typeLabel: string = getMonitorTypeLabel(monitor.monitorType);
        return {
          key: `monitor-${monitor._id}`,
          title: monitor.name,
          subtitle: `${status.text} · ${typeLabel}`,
          dotColor: getReadableIndicatorColor(
            getMonitorStatusColor(
              theme.colors,
              status,
              monitor.currentMonitorStatus?.color,
            ),
            theme.colors.backgroundElevated,
            theme.dark,
          ),
          accessibilityLabel: `Monitor ${monitor.name}. Status: ${status.text}. Opens the monitor.`,
          rank: rankMatch(query, [], monitor.name),
          onPress: () => {
            onOpen(monitor._id, wrapped.projectId);
          },
        };
      })
      .sort(byRank);
  }, [items, query, theme, onOpen]);

  useReportState(
    "monitors",
    { matches: matches.length, isLoading, isError },
    onState,
  );

  return (
    <MatchSection
      kind="monitors"
      title="Monitors"
      matches={matches}
      isLoading={isLoading}
      isError={isError}
      onRetry={() => {
        void refetch();
      }}
    />
  );
}

/**
 * Everything in the project that answers a search typed on Home: incidents,
 * alerts and monitors, each kind in its own section, a reference typed in
 * full first. It reads the same recent lists the Inbox and Monitors tabs
 * show (so it searches their cache, and asks the server only for a kind
 * nothing has loaded yet), and only for the kinds this server offers.
 */
export default function GlobalSearchResults({
  query,
  showIncidents,
  showAlerts,
  showMonitors,
  onOpenIncident,
  onOpenAlert,
  onOpenMonitor,
}: GlobalSearchResultsProps): React.JSX.Element {
  const kinds: SearchKind[] = [
    ...(showIncidents ? (["incidents"] as SearchKind[]) : []),
    ...(showAlerts ? (["alerts"] as SearchKind[]) : []),
    ...(showMonitors ? (["monitors"] as SearchKind[]) : []),
  ];
  const [states, setStates] = useState<
    Partial<Record<SearchKind, SectionState>>
  >({});
  const onState: KindResultsProps["onState"] = React.useCallback(
    (kind: SearchKind, state: SectionState): void => {
      setStates((previous: Partial<Record<SearchKind, SectionState>>) => {
        const current: SectionState | undefined = previous[kind];
        if (
          current &&
          current.matches === state.matches &&
          current.isLoading === state.isLoading &&
          current.isError === state.isError
        ) {
          return previous;
        }
        return { ...previous, [kind]: state };
      });
    },
    [],
  );

  // Nothing matched anywhere, and every kind has answered.
  const nothingFound: boolean =
    kinds.length > 0 &&
    kinds.every((kind: SearchKind) => {
      const state: SectionState | undefined = states[kind];
      return (
        state !== undefined &&
        !state.isLoading &&
        !state.isError &&
        state.matches === 0
      );
    });
  const covered: string = describeSearchKinds(kinds);

  return (
    <View testID="global-search-results" style={{ gap: spacing.xxl }}>
      {showIncidents ? (
        <IncidentResults
          query={query}
          onState={onState}
          onOpen={onOpenIncident}
        />
      ) : null}
      {showAlerts ? (
        <AlertResults query={query} onState={onState} onOpen={onOpenAlert} />
      ) : null}
      {showMonitors ? (
        <MonitorResults
          query={query}
          onState={onState}
          onOpen={onOpenMonitor}
        />
      ) : null}
      {nothingFound ? (
        <View testID="global-search-empty">
          <EmptyState
            icon="search"
            title="No matches"
            subtitle={`No recent ${covered} match “${query.trim()}”. Try a title, a number such as INC-42, or a monitor's name.`}
            compact
          />
        </View>
      ) : null}
      {kinds.length > 0 ? (
        <AppText
          testID="global-search-scope"
          variant="footnote"
          tone="secondary"
          style={{ textAlign: "center" }}
        >
          {`Search covers the 100 most recent ${covered} in this project.`}
        </AppText>
      ) : null}
    </View>
  );
}
