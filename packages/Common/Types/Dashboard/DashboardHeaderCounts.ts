export const DASHBOARD_HEADER_COUNTS_ROUTE: string = "/dashboard/header-counts";

export interface DashboardHeaderCountsRequest {
  includeSecurityEvents?: boolean | undefined;
  includeDataSecurity?: boolean | undefined;
  includeDataObservability?: boolean | undefined;
  includeExceptions?: boolean | undefined;
  includeAiInsights?: boolean | undefined;
}

export interface DashboardHeaderCountsResponse {
  incidentsCount: number;
  alertsCount: number;
  alertEpisodesCount: number;
  incidentEpisodesCount: number;
  invitationsCount: number;
  securityCasesCount: number;
  securityApprovalsCount: number;
  dataSecurityIssuesCount: number;
  dataObservabilityIssuesCount: number;
  unresolvedExceptionsCount: number;
  aiInsightsCount: number;
}
