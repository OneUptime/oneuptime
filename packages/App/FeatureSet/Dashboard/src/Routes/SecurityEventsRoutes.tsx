import ComponentProps from "../Pages/PageComponentProps";
import SecurityEventsLayout from "../Pages/SecurityEvents/Layout";
import PageMap from "../Utils/PageMap";
import RouteMap, {
  RouteUtil,
  SecurityEventsRoutePath,
} from "../Utils/RouteMap";
import {
  SECURITY_CASE_QUEUE_VIEWS,
  SecurityCaseQueueView,
} from "../Components/SecurityCase/SecurityCaseQueueViews";
import {
  SECURITY_PLAYBOOK_RUN_VIEWS,
  SecurityPlaybookRunView,
} from "../Components/SecurityPlaybook/SecurityPlaybookRunViews";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent, ReactElement } from "react";
import { Navigate, Route as PageRoute, Routes } from "react-router-dom";

// Pages
import SecurityEventsPage from "../Pages/SecurityEvents/Index";
import SecurityEventsCorrelatePage from "../Pages/SecurityEvents/Correlate";
import SecurityEventsCampaignsPage from "../Pages/SecurityEvents/Campaigns";
import SecurityEventsDetectionRulesPage from "../Pages/SecurityEvents/DetectionRules";
import SecurityEventsRuleExceptionsPage from "../Pages/SecurityEvents/RuleExceptions";
import SecurityWatchlistsPage from "../Pages/SecurityEvents/Watchlists";
import SecurityWatchlistViewPage from "../Pages/SecurityEvents/WatchlistView";
import SecurityHuntsPage from "../Pages/SecurityEvents/Hunts";
import SecurityHuntViewPage from "../Pages/SecurityEvents/HuntView";
import SecurityEventsDocumentationPage from "../Pages/SecurityEvents/Documentation";
import SecurityEventsConnectionsPage from "../Pages/SecurityEvents/Connections";
import SecurityEventsThreatIntelPage from "../Pages/SecurityEvents/ThreatIntel";
import SecurityOverviewPage from "../Pages/SecurityEvents/Overview";
import SecurityCasesPage from "../Pages/SecurityEvents/Cases";
import SecurityCaseViewLayout from "../Pages/SecurityEvents/CaseView/Layout";
import SecurityCaseOverviewPage from "../Pages/SecurityEvents/CaseView/Index";
import SecurityCaseTimelinePage from "../Pages/SecurityEvents/CaseView/Timeline";
import SecurityCaseStoryPage from "../Pages/SecurityEvents/CaseView/Story";
import SecurityCaseDetectionsPage from "../Pages/SecurityEvents/CaseView/Detections";
import SecurityCaseEntitiesPage from "../Pages/SecurityEvents/CaseView/Entities";
import SecurityCaseConnectedSignalsPage from "../Pages/SecurityEvents/CaseView/ConnectedSignals";
import SecurityCaseEvidencePage from "../Pages/SecurityEvents/CaseView/Evidence";
import SecurityCaseTasksPage from "../Pages/SecurityEvents/CaseView/Tasks";
import SecurityCasePlaybookRunsPage from "../Pages/SecurityEvents/CaseView/PlaybookRuns";
import SecurityCaseNotesPage from "../Pages/SecurityEvents/CaseView/Notes";
import SecurityCaseCustomFieldsPage from "../Pages/SecurityEvents/CaseView/CustomFields";
import SecurityCaseAuditLogsPage from "../Pages/SecurityEvents/CaseView/AuditLogs";
import SecurityCaseDeletePage from "../Pages/SecurityEvents/CaseView/Delete";
import RuleLibraryPage from "../Pages/SecurityEvents/RuleLibrary";
import HuntLibraryPage from "../Pages/SecurityEvents/HuntLibrary";
import AttackCoveragePage from "../Pages/SecurityEvents/AttackCoverage";
import SecurityPlaybooksPage from "../Pages/SecurityEvents/Playbooks";
import SecurityPlaybookViewPage from "../Pages/SecurityEvents/PlaybookView";
import SecurityPlaybookRunsPage from "../Pages/SecurityEvents/PlaybookRuns";
import SecurityProtectedEntitiesPage from "../Pages/SecurityEvents/ProtectedEntities";
import SecurityAutomaticResponsePage from "../Pages/SecurityEvents/AutomaticResponse";
import SecurityBlocklistPage from "../Pages/SecurityEvents/Blocklist";
import SecurityBlocklistFeedsPage from "../Pages/SecurityEvents/BlocklistFeeds";
import SecurityBlocklistFeedViewPage from "../Pages/SecurityEvents/BlocklistFeedView";
import SecurityEventsWorkspaceConnectionSlackPage from "../Pages/SecurityEvents/WorkspaceConnectionSlack";
import SecurityEventsWorkspaceConnectionMicrosoftTeamsPage from "../Pages/SecurityEvents/WorkspaceConnectionMicrosoftTeams";
import SecurityEventsWorkspaceConnectionMattermostPage from "../Pages/SecurityEvents/WorkspaceConnectionMattermost";
import SecurityEventsWorkspaceConnectionMatrixPage from "../Pages/SecurityEvents/WorkspaceConnectionMatrix";
import WorkspaceConnectionsOverview from "../Components/Workspace/WorkspaceConnectionsOverview";
import SecurityEventsAISettingsPage from "../Pages/SecurityEvents/AISettings";
import SecurityCasePrioritiesPage from "../Pages/SecurityEvents/Settings/CasePriorities";
import SecurityResponseTargetsPage from "../Pages/SecurityEvents/Settings/ResponseTargets";
import SecurityCaseStatusesPage from "../Pages/SecurityEvents/Settings/CaseStatuses";
import SecurityEntityRiskPage from "../Pages/SecurityEvents/EntityRisk";
import SecurityEntityRiskViewPage from "../Pages/SecurityEvents/EntityRiskView";
import SecurityRiskScoringPage from "../Pages/SecurityEvents/Settings/RiskScoring";
import SecurityErasureRequestsPage from "../Pages/SecurityEvents/Settings/ErasureRequests";
import SecurityCaseCustomFieldsSettingsPage from "../Pages/SecurityEvents/Settings/CustomFields";
import SecurityCaseNoteTemplatesPage from "../Pages/SecurityEvents/Settings/NoteTemplates";
import SecurityCaseNoteTemplateViewPage from "../Pages/SecurityEvents/Settings/NoteTemplateView";
import SecurityCaseNumberingPage from "../Pages/SecurityEvents/Settings/Numbering";

/*
 * Every page under the product's side menu renders inside its layout. A case
 * is worked on pages of its own, under its own layout and side menu
 * (Pages/SecurityEvents/CaseView): its Overview at the case's address, and
 * each of its other pages one level under it, as an incident's are. A
 * playbook is worked on a full-width page of its own. Both sit outside the
 * product's layout. The case queue's pages and the two runs pages are one page
 * component each, mounted once per page with the list it shows - and keyed
 * by it, so going from one to the next starts the page afresh. The
 * Workspace pages - Slack, Microsoft Teams, and the page that connects one
 * - are every product's, here for security cases.
 */
const SecurityEventsRoutes: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Routes>
      <PageRoute path="/" element={<SecurityEventsLayout {...props} />}>
        <PageRoute
          index
          element={
            <SecurityEventsPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_EVENTS] as Route}
            />
          }
        />
        <PageRoute
          path={SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_OVERVIEW] || ""}
          element={
            <SecurityOverviewPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_EVENTS_OVERVIEW] as Route}
            />
          }
        />
        {SECURITY_CASE_QUEUE_VIEWS.map(
          (view: SecurityCaseQueueView): ReactElement => {
            return (
              <PageRoute
                key={view.page}
                path={SecurityEventsRoutePath[view.page] || ""}
                element={
                  <SecurityCasesPage
                    {...props}
                    key={view.key}
                    view={view.key}
                    pageRoute={RouteMap[view.page] as Route}
                  />
                }
              />
            );
          },
        )}
        <PageRoute
          path={SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_HUNTS] || ""}
          element={
            <SecurityHuntsPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_EVENTS_HUNTS] as Route}
            />
          }
        />
        {/* Ready-made hunts, under Hunts in the menu. */}
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_HUNT_LIBRARY] || ""
          }
          element={
            <HuntLibraryPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_EVENTS_HUNT_LIBRARY] as Route
              }
            />
          }
        />
        {/* One hunt's page, under Hunts in the menu: its search, opened. */}
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_HUNT_VIEW] || ""
          }
          element={
            <SecurityHuntViewPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_EVENTS_HUNT_VIEW] as Route}
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_CAMPAIGNS] || ""
          }
          element={
            <SecurityEventsCampaignsPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_EVENTS_CAMPAIGNS] as Route}
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_CORRELATE] || ""
          }
          element={
            <SecurityEventsCorrelatePage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_EVENTS_CORRELATE] as Route}
            />
          }
        />
        {/*
         * Entities ranked values by how many findings named them, beside
         * Entity Risk's scores: two riskiest lists. Entity Risk is the one
         * ranking now, with Entities' lookup under it, so the old address
         * opens it (SECURITY_EVENTS_REDIRECTED_PAGES).
         */}
        <PageRoute
          path={SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_ENTITIES] || ""}
          element={
            <Navigate
              replace={true}
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.SECURITY_EVENTS_ENTITY_RISK] as Route,
              ).toString()}
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_ENTITY_RISK] || ""
          }
          element={
            <SecurityEntityRiskPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_EVENTS_ENTITY_RISK] as Route}
            />
          }
        />
        {/* One entity's page: its value is in the query (?value=). */}
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_ENTITY_RISK_VIEW] ||
            ""
          }
          element={
            <SecurityEntityRiskViewPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_EVENTS_ENTITY_RISK_VIEW] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_DETECTION_RULES] ||
            ""
          }
          element={
            <SecurityEventsDetectionRulesPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_EVENTS_DETECTION_RULES] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_RULE_EXCEPTIONS] ||
            ""
          }
          element={
            <SecurityEventsRuleExceptionsPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_EVENTS_RULE_EXCEPTIONS] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_WATCHLISTS] || ""
          }
          element={
            <SecurityWatchlistsPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_EVENTS_WATCHLISTS] as Route}
            />
          }
        />
        {/* One watchlist's page, under Watchlists in the menu: its values. */}
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_WATCHLIST_VIEW] ||
            ""
          }
          element={
            <SecurityWatchlistViewPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_EVENTS_WATCHLIST_VIEW] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_RULE_LIBRARY] || ""
          }
          element={
            <RuleLibraryPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_EVENTS_RULE_LIBRARY] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_ATTACK_COVERAGE] ||
            ""
          }
          element={
            <AttackCoveragePage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_EVENTS_ATTACK_COVERAGE] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_THREAT_INTEL] || ""
          }
          element={
            <SecurityEventsThreatIntelPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_EVENTS_THREAT_INTEL] as Route
              }
            />
          }
        />
        {/*
         * Security Events monitors are listed with every other monitor, so
         * the old address opens Monitors (SECURITY_EVENTS_REDIRECTED_PAGES).
         */}
        <PageRoute
          path={SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_MONITORS] || ""}
          element={
            <Navigate
              replace={true}
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.MONITORS] as Route,
              ).toString()}
            />
          }
        />
        <PageRoute
          path={SecurityEventsRoutePath[PageMap.SECURITY_PLAYBOOKS] || ""}
          element={
            <SecurityPlaybooksPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_PLAYBOOKS] as Route}
            />
          }
        />
        {SECURITY_PLAYBOOK_RUN_VIEWS.map(
          (view: SecurityPlaybookRunView): ReactElement => {
            return (
              <PageRoute
                key={view.page}
                path={SecurityEventsRoutePath[view.page] || ""}
                element={
                  <SecurityPlaybookRunsPage
                    {...props}
                    key={view.key}
                    view={view.key}
                    pageRoute={RouteMap[view.page] as Route}
                  />
                }
              />
            );
          },
        )}
        {/* The policies that challenge or block as a detection is made (#10350). */}
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_AUTOMATIC_RESPONSE] || ""
          }
          element={
            <SecurityAutomaticResponsePage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_AUTOMATIC_RESPONSE] as Route}
            />
          }
        />
        <PageRoute
          path={SecurityEventsRoutePath[PageMap.SECURITY_BLOCKLIST] || ""}
          element={
            <SecurityBlocklistPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_BLOCKLIST] as Route}
            />
          }
        />
        {/* The blocklist's feeds, and one feed's page under them (#10345). */}
        <PageRoute
          path={SecurityEventsRoutePath[PageMap.SECURITY_BLOCKLIST_FEEDS] || ""}
          element={
            <SecurityBlocklistFeedsPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_BLOCKLIST_FEEDS] as Route}
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_BLOCKLIST_FEED_VIEW] || ""
          }
          element={
            <SecurityBlocklistFeedViewPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_BLOCKLIST_FEED_VIEW] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_PROTECTED_ENTITIES] || ""
          }
          element={
            <SecurityProtectedEntitiesPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_PROTECTED_ENTITIES] as Route}
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_CONNECTIONS] || ""
          }
          element={
            <SecurityEventsConnectionsPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_EVENTS_CONNECTIONS] as Route}
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_DOCUMENTATION] || ""
          }
          element={
            <SecurityEventsDocumentationPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_EVENTS_DOCUMENTATION] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[
              PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_SLACK
            ] || ""
          }
          element={
            <SecurityEventsWorkspaceConnectionSlackPage
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_SLACK
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[
              PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
            ] || ""
          }
          element={
            <SecurityEventsWorkspaceConnectionMicrosoftTeamsPage
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            SecurityEventsRoutePath[
              PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATTERMOST
            ] || ""
          }
          element={
            <SecurityEventsWorkspaceConnectionMattermostPage
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATTERMOST
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[
              PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATRIX
            ] || ""
          }
          element={
            <SecurityEventsWorkspaceConnectionMatrixPage
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATRIX
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[
              PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTIONS
            ] || ""
          }
          element={
            <WorkspaceConnectionsOverview
              slackPage={PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_SLACK}
              microsoftTeamsPage={
                PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
              }
              mattermostPage={
                PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATTERMOST
              }
              matrixPage={PageMap.SECURITY_EVENTS_WORKSPACE_CONNECTION_MATRIX}
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_SETTINGS_AI] || ""
          }
          element={
            <SecurityEventsAISettingsPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_EVENTS_SETTINGS_AI] as Route}
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[
              PageMap.SECURITY_EVENTS_SETTINGS_CASE_PRIORITIES
            ] || ""
          }
          element={
            <SecurityCasePrioritiesPage
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SECURITY_EVENTS_SETTINGS_CASE_PRIORITIES
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[
              PageMap.SECURITY_EVENTS_SETTINGS_RESPONSE_TARGETS
            ] || ""
          }
          element={
            <SecurityResponseTargetsPage
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SECURITY_EVENTS_SETTINGS_RESPONSE_TARGETS
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[
              PageMap.SECURITY_EVENTS_SETTINGS_CASE_STATUSES
            ] || ""
          }
          element={
            <SecurityCaseStatusesPage
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SECURITY_EVENTS_SETTINGS_CASE_STATUSES
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[
              PageMap.SECURITY_EVENTS_SETTINGS_RISK_SCORING
            ] || ""
          }
          element={
            <SecurityRiskScoringPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_EVENTS_SETTINGS_RISK_SCORING] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[
              PageMap.SECURITY_EVENTS_SETTINGS_ERASURE_REQUESTS
            ] || ""
          }
          element={
            <SecurityErasureRequestsPage
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SECURITY_EVENTS_SETTINGS_ERASURE_REQUESTS
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[
              PageMap.SECURITY_EVENTS_SETTINGS_CUSTOM_FIELDS
            ] || ""
          }
          element={
            <SecurityCaseCustomFieldsSettingsPage
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SECURITY_EVENTS_SETTINGS_CUSTOM_FIELDS
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[
              PageMap.SECURITY_EVENTS_SETTINGS_NOTE_TEMPLATES
            ] || ""
          }
          element={
            <SecurityCaseNoteTemplatesPage
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SECURITY_EVENTS_SETTINGS_NOTE_TEMPLATES
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[
              PageMap.SECURITY_EVENTS_SETTINGS_NOTE_TEMPLATE_VIEW
            ] || ""
          }
          element={
            <SecurityCaseNoteTemplateViewPage
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.SECURITY_EVENTS_SETTINGS_NOTE_TEMPLATE_VIEW
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            SecurityEventsRoutePath[
              PageMap.SECURITY_EVENTS_SETTINGS_NUMBERING
            ] || ""
          }
          element={
            <SecurityCaseNumberingPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_EVENTS_SETTINGS_NUMBERING] as Route
              }
            />
          }
        />
      </PageRoute>
      <PageRoute
        path={SecurityEventsRoutePath[PageMap.SECURITY_CASE_VIEW] || ""}
        element={<SecurityCaseViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <SecurityCaseOverviewPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_CASE_VIEW] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SECURITY_CASE_VIEW_TIMELINE,
          )}
          element={
            <SecurityCaseTimelinePage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_CASE_VIEW_TIMELINE] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SECURITY_CASE_VIEW_STORY)}
          element={
            <SecurityCaseStoryPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_CASE_VIEW_STORY] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SECURITY_CASE_VIEW_DETECTIONS,
          )}
          element={
            <SecurityCaseDetectionsPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_CASE_VIEW_DETECTIONS] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SECURITY_CASE_VIEW_ENTITIES,
          )}
          element={
            <SecurityCaseEntitiesPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_CASE_VIEW_ENTITIES] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SECURITY_CASE_VIEW_CONNECTED_SIGNALS,
          )}
          element={
            <SecurityCaseConnectedSignalsPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_CASE_VIEW_CONNECTED_SIGNALS] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SECURITY_CASE_VIEW_EVIDENCE,
          )}
          element={
            <SecurityCaseEvidencePage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_CASE_VIEW_EVIDENCE] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SECURITY_CASE_VIEW_TASKS)}
          element={
            <SecurityCaseTasksPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_CASE_VIEW_TASKS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SECURITY_CASE_VIEW_PLAYBOOK_RUNS,
          )}
          element={
            <SecurityCasePlaybookRunsPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_CASE_VIEW_PLAYBOOK_RUNS] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SECURITY_CASE_VIEW_NOTES)}
          element={
            <SecurityCaseNotesPage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_CASE_VIEW_NOTES] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SECURITY_CASE_VIEW_CUSTOM_FIELDS,
          )}
          element={
            <SecurityCaseCustomFieldsPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_CASE_VIEW_CUSTOM_FIELDS] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.SECURITY_CASE_VIEW_AUDIT_LOGS,
          )}
          element={
            <SecurityCaseAuditLogsPage
              {...props}
              pageRoute={
                RouteMap[PageMap.SECURITY_CASE_VIEW_AUDIT_LOGS] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.SECURITY_CASE_VIEW_DELETE)}
          element={
            <SecurityCaseDeletePage
              {...props}
              pageRoute={RouteMap[PageMap.SECURITY_CASE_VIEW_DELETE] as Route}
            />
          }
        />
      </PageRoute>
      <PageRoute
        path={SecurityEventsRoutePath[PageMap.SECURITY_PLAYBOOK_VIEW] || ""}
        element={
          <SecurityPlaybookViewPage
            {...props}
            pageRoute={RouteMap[PageMap.SECURITY_PLAYBOOK_VIEW] as Route}
          />
        }
      />
    </Routes>
  );
};

export default SecurityEventsRoutes;
