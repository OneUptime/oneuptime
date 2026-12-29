export const DASHBOARD_HEADER_COUNTS_ROUTE: string = "/dashboard/header-counts";

/*
 * What the bell counts until somebody acknowledges it, in every project the
 * person belongs to. Each names its counts in the answer: `incidentsCount`,
 * `incidentsForOthersCount`, `incidentsWithoutOwnerCount`.
 */
export enum BellKind {
  Incidents = "incidents",
  Alerts = "alerts",
  AlertEpisodes = "alertEpisodes",
  IncidentEpisodes = "incidentEpisodes",
}

// Every kind, in the order the bell shows them.
export const BELL_KINDS: ReadonlyArray<BellKind> = [
  BellKind.Incidents,
  BellKind.Alerts,
  BellKind.AlertEpisodes,
  BellKind.IncidentEpisodes,
];

export interface DashboardHeaderCountsRequest {
  // The kinds to count; every one of them when it is left out.
  kinds?: Array<BellKind> | undefined;
  includeSecurityEvents?: boolean | undefined;
  includeDataSecurity?: boolean | undefined;
  includeDataObservability?: boolean | undefined;
  includeExceptions?: boolean | undefined;
  includeAiInsights?: boolean | undefined;
}

/*
 * What nobody has acknowledged of each kind asked for: how much there is, how
 * much of it waits for others alone - somebody else owns it, holds a role on
 * it or is paged by its on-call policy, and the reader does not - and how
 * much nobody was given at all. The rest waits for the reader. A server that
 * cannot tell whose it is leaves the last two out: all of it is the reader's.
 */
export interface DashboardHeaderCountsResponse {
  incidentsCount?: number;
  incidentsForOthersCount?: number;
  incidentsWithoutOwnerCount?: number;
  alertsCount?: number;
  alertsForOthersCount?: number;
  alertsWithoutOwnerCount?: number;
  alertEpisodesCount?: number;
  alertEpisodesForOthersCount?: number;
  alertEpisodesWithoutOwnerCount?: number;
  incidentEpisodesCount?: number;
  incidentEpisodesForOthersCount?: number;
  incidentEpisodesWithoutOwnerCount?: number;
  invitationsCount: number;
  securityCasesCount: number;
  securityApprovalsCount: number;
  dataSecurityIssuesCount: number;
  dataObservabilityIssuesCount: number;
  unresolvedExceptionsCount: number;
  aiInsightsCount: number;
}
