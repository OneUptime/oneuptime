import Navigation from "Common/UI/Utils/Navigation";
import Layout from "../Pages/Alerts/Layout";
import AlertViewLayout from "../Pages/Alerts/View/Layout";
import ComponentProps from "../Pages/PageComponentProps";
import PageMap from "../Utils/PageMap";
import RouteMap, { AlertsRoutePath, RouteUtil } from "../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent } from "react";
import { Route as PageRoute, Routes } from "react-router-dom";

// Pages
import Alerts from "../Pages/Alerts/Alerts";

import AlertCreate from "../Pages/Alerts/Create";
import RemountOnAddressChange from "../Components/CreateFromRecord/RemountOnAddressChange";
import AlertView from "../Pages/Alerts/View/Index";

import AlertViewNotificationLogs from "../Pages/Alerts/View/NotificationLogs";

import AlertViewAILogs from "../Pages/Alerts/View/AILogs";

import AlertsWorkspaceConnectionSlack from "../Pages/Alerts/WorkspaceConnectionSlack";

import AlertsWorkspaceConnectionMicrosoftTeams from "../Pages/Alerts/WorkspaceConnectionMicrosoftTeams";
import AlertsWorkspaceConnectionMattermost from "../Pages/Alerts/WorkspaceConnectionMattermost";
import AlertsWorkspaceConnectionMatrix from "../Pages/Alerts/WorkspaceConnectionMatrix";
import WorkspaceConnectionsOverview from "../Components/Workspace/WorkspaceConnectionsOverview";

import AlertOnCallPolicyExecutionLogs from "../Pages/Alerts/View/OnCallPolicyExecutionLogs";

import AlertViewDelete from "../Pages/Alerts/View/Delete";

import AlertViewSettings from "../Pages/Alerts/View/Settings";
import AlertViewStateTimeline from "../Pages/Alerts/View/StateTimeline";

import AlertInternalNote from "../Pages/Alerts/View/InternalNote";

import UnresolvedAlerts from "../Pages/Alerts/Unresolved";
import AlertViewCustomFields from "../Pages/Alerts/View/CustomFields";
import AlertViewOwner from "../Pages/Alerts/View/Owners";
import AlertViewRunbooks from "../Pages/Alerts/View/Runbooks";
import AlertViewAuditLogs from "../Pages/Alerts/View/AuditLogs";
import AlertViewIncidents from "../Pages/Alerts/View/Incidents";

import AlertViewRootCause from "../Pages/Alerts/View/RootCause";

import AlertViewRemediation from "../Pages/Alerts/View/Remediation";

import AlertDescription from "../Pages/Alerts/View/Description";

// Settings Pages
import AlertRulesHub from "../Pages/Alerts/Settings/AlertRulesHub";
import AlertLifecycleSettings from "../Pages/Alerts/Settings/AlertLifecycleSettings";
import AlertTemplatesAndFieldsSettings from "../Pages/Alerts/Settings/AlertTemplatesAndFieldsSettings";

import AlertSettingsNoteTemplatesView from "../Pages/Alerts/Settings/AlertNoteTemplateDetail";

import AlertSettingsGroupingRules from "../Pages/Alerts/Settings/AlertGroupingRules";

import AlertSettingsOnCallRules from "../Pages/Alerts/Settings/AlertOnCallRules";

import AlertSettingsIncidentRules from "../Pages/Alerts/Settings/AlertIncidentRules";

import AlertSettingsOwnerRules from "../Pages/Alerts/Settings/AlertOwnerRules";
import AlertSettingsRunbookRules from "../Pages/Alerts/Settings/AlertRunbookRules";

import AlertSettingsReminderRules from "../Pages/Alerts/Settings/AlertReminderRules";
import AlertRulesAuditLogs from "../Pages/Alerts/Settings/AlertRulesAuditLogs";

import AlertSettingsPrivacyRules from "../Pages/Alerts/Settings/AlertPrivacyRules";

import AlertSettingsLabelRules from "../Pages/Alerts/Settings/AlertLabelRules";

import AlertSettingsNumbering from "../Pages/Alerts/Settings/AlertNumbering";
import AlertSettingsRetention from "../Pages/Alerts/Settings/AlertRetentionSettings";
import MovedNumberPrefixPageRedirect from "../Components/NumberPrefix/MovedNumberPrefixPageRedirect";
import {
  MORE_SETTINGS_PATH,
  NUMBER_PREFIX_PATH,
} from "../Components/NumberPrefix/NumberPrefixSettings";
import AlertSettingsAI from "../Pages/Alerts/Settings/AlertAISettings";
import AlertAIInsights from "../Pages/Alerts/AI/Insights";
import AlertAILogs from "../Pages/Alerts/AI/Logs";

// Episode Pages
import Episodes from "../Pages/Alerts/Episodes";

import EpisodeCreate from "../Pages/Alerts/EpisodeCreate";

import UnresolvedEpisodes from "../Pages/Alerts/UnresolvedEpisodes";

// Episode View Pages
import EpisodeViewLayout from "../Pages/Alerts/EpisodeView/Layout";

import EpisodeView from "../Pages/Alerts/EpisodeView/Index";

import EpisodeViewDescription from "../Pages/Alerts/EpisodeView/Description";

import EpisodeViewRootCause from "../Pages/Alerts/EpisodeView/RootCause";

import EpisodeViewOwners from "../Pages/Alerts/EpisodeView/Owners";

import EpisodeViewStateTimeline from "../Pages/Alerts/EpisodeView/StateTimeline";

import EpisodeViewAlerts from "../Pages/Alerts/EpisodeView/Alerts";

import EpisodeViewInternalNote from "../Pages/Alerts/EpisodeView/InternalNote";

import EpisodeViewRemediation from "../Pages/Alerts/EpisodeView/Remediation";

import EpisodeViewDelete from "../Pages/Alerts/EpisodeView/Delete";

import EpisodeViewAuditLogs from "../Pages/Alerts/EpisodeView/AuditLogs";

import AlertLabelRule from "Common/Models/DatabaseModels/AlertLabelRule";
import AlertEpisodeLabelRule from "Common/Models/DatabaseModels/AlertEpisodeLabelRule";
import AlertOwnerRule from "Common/Models/DatabaseModels/AlertOwnerRule";
import AlertEpisodeOwnerRule from "Common/Models/DatabaseModels/AlertEpisodeOwnerRule";
import AlertPrivacyRule from "Common/Models/DatabaseModels/AlertPrivacyRule";
import AlertEpisodePrivacyRule from "Common/Models/DatabaseModels/AlertEpisodePrivacyRule";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertEpisode from "Common/Models/DatabaseModels/AlertEpisode";
import { getDeveloperDocsRoutes } from "../Components/DeveloperDocs/DeveloperDocsRoutes";
import { DeveloperDocsScope } from "../Components/DeveloperDocs/DeveloperDocsPages";
import MovedPageRedirect from "../Components/Routing/MovedPageRedirect";
import {
  MOVED_AI_SECTION_PATHS,
  MOVED_EPISODE_DOCS_PATH,
} from "./MovedPagePaths";

const AlertsRoutes: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
) => {
  let hideSideMenu: boolean = false;

  /*
   * A create page fills the width, as Declare Incident and Create Episode
   * do under Incidents: the menu would only squeeze the form.
   */
  if (Navigation.isOnThisPage(RouteMap[PageMap.ALERT_CREATE] as Route)) {
    hideSideMenu = true;
  }

  if (
    Navigation.isOnThisPage(RouteMap[PageMap.ALERT_EPISODE_CREATE] as Route)
  ) {
    hideSideMenu = true;
  }

  return (
    <Routes>
      {/*
       * Numbering was More Settings, then Number Prefix. Their old URLs
       * forward to it - outside the layout, so the side menu never flashes
       * on the way.
       */}
      <PageRoute
        path={MORE_SETTINGS_PATH}
        element={
          <MovedNumberPrefixPageRedirect
            pageMap={PageMap.ALERTS_SETTINGS_NUMBERING}
          />
        }
      />
      <PageRoute
        path={NUMBER_PREFIX_PATH}
        element={
          <MovedNumberPrefixPageRedirect
            pageMap={PageMap.ALERTS_SETTINGS_NUMBERING}
          />
        }
      />

      {/*
       * The AI settings and the Auto Remediation Rules moved into the AI
       * section (…/ai/settings and …/ai/auto-remediation-rules), and then
       * the rules into the AI settings page's More settings. Their old URLs,
       * in bookmarks, emails and older docs, forward there - outside the
       * layout, so the side menu never flashes on the way.
       */}
      <PageRoute
        path={MOVED_AI_SECTION_PATHS.aiSettings}
        element={<MovedPageRedirect pageMap={PageMap.ALERTS_SETTINGS_AI} />}
      />
      <PageRoute
        path={MOVED_AI_SECTION_PATHS.autoRemediationRules}
        element={<MovedPageRedirect pageMap={PageMap.ALERTS_SETTINGS_AI} />}
      />
      <PageRoute
        path={MOVED_AI_SECTION_PATHS.aiAutoRemediationRules}
        element={<MovedPageRedirect pageMap={PageMap.ALERTS_SETTINGS_AI} />}
      />

      {/*
       * Episodes > Documentation was a manual drawn in the product; the docs
       * are the one place for it now, linked from the episode list (View
       * Documentation). Its old URL forwards to that list - outside the
       * layout, so the side menu never flashes on the way, and ahead of
       * episodes/:id, which would take "documentation" for an episode id.
       */}
      <PageRoute
        path={MOVED_EPISODE_DOCS_PATH}
        element={<MovedPageRedirect pageMap={PageMap.ALERT_EPISODES} />}
      />

      <PageRoute
        path="/"
        element={<Layout {...props} hideSideMenu={hideSideMenu} />}
      >
        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS] || ""}
          element={
            <Alerts {...props} pageRoute={RouteMap[PageMap.ALERTS] as Route} />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.UNRESOLVED_ALERTS] || ""}
          element={
            <UnresolvedAlerts
              {...props}
              pageRoute={RouteMap[PageMap.UNRESOLVED_ALERTS] as Route}
            />
          }
        />

        <PageRoute
          path={
            AlertsRoutePath[PageMap.ALERTS_WORKSPACE_CONNECTION_SLACK] || ""
          }
          element={
            <AlertsWorkspaceConnectionSlack
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_WORKSPACE_CONNECTION_SLACK] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            AlertsRoutePath[
              PageMap.ALERTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
            ] || ""
          }
          element={
            <AlertsWorkspaceConnectionMicrosoftTeams
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ALERTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            AlertsRoutePath[PageMap.ALERTS_WORKSPACE_CONNECTION_MATTERMOST] ||
            ""
          }
          element={
            <AlertsWorkspaceConnectionMattermost
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ALERTS_WORKSPACE_CONNECTION_MATTERMOST
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            AlertsRoutePath[PageMap.ALERTS_WORKSPACE_CONNECTION_MATRIX] || ""
          }
          element={
            <AlertsWorkspaceConnectionMatrix
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_WORKSPACE_CONNECTION_MATRIX] as Route
              }
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_WORKSPACE_CONNECTIONS] || ""}
          element={
            <WorkspaceConnectionsOverview
              slackPage={PageMap.ALERTS_WORKSPACE_CONNECTION_SLACK}
              microsoftTeamsPage={
                PageMap.ALERTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
              }
              mattermostPage={PageMap.ALERTS_WORKSPACE_CONNECTION_MATTERMOST}
              matrixPage={PageMap.ALERTS_WORKSPACE_CONNECTION_MATRIX}
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERT_CREATE] || ""}
          element={
            <RemountOnAddressChange>
              <AlertCreate
                {...props}
                pageRoute={RouteMap[PageMap.ALERT_CREATE] as Route}
              />
            </RemountOnAddressChange>
          }
        />

        {/* Settings Routes */}
        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_ALL_RULES] || ""}
          element={
            <AlertRulesHub
              {...props}
              pageRoute={RouteMap[PageMap.ALERTS_SETTINGS_ALL_RULES] as Route}
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_LIFECYCLE] || ""}
          element={
            <AlertLifecycleSettings
              {...props}
              pageRoute={RouteMap[PageMap.ALERTS_SETTINGS_LIFECYCLE] as Route}
            />
          }
        />

        <PageRoute
          path={
            AlertsRoutePath[PageMap.ALERTS_SETTINGS_TEMPLATES_AND_FIELDS] || ""
          }
          element={
            <AlertTemplatesAndFieldsSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_TEMPLATES_AND_FIELDS] as Route
              }
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_STATE] || ""}
          element={
            <AlertLifecycleSettings
              {...props}
              pageRoute={RouteMap[PageMap.ALERTS_SETTINGS_STATE] as Route}
              initialTabName="Alert State"
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_SEVERITY] || ""}
          element={
            <AlertLifecycleSettings
              {...props}
              pageRoute={RouteMap[PageMap.ALERTS_SETTINGS_SEVERITY] as Route}
              initialTabName="Alert Severity"
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES] || ""}
          element={
            <AlertTemplatesAndFieldsSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES] as Route
              }
              initialTabName="Note Templates"
            />
          }
        />

        <PageRoute
          path={
            AlertsRoutePath[PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES_VIEW] || ""
          }
          element={
            <AlertSettingsNoteTemplatesView
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_NOTE_TEMPLATES_VIEW] as Route
              }
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_CUSTOM_FIELDS] || ""}
          element={
            <AlertTemplatesAndFieldsSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_CUSTOM_FIELDS] as Route
              }
              initialTabName="Custom Fields"
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_GROUPING_RULES] || ""}
          element={
            <AlertSettingsGroupingRules
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_GROUPING_RULES] as Route
              }
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_ON_CALL_RULES] || ""}
          element={
            <AlertSettingsOnCallRules
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_ON_CALL_RULES] as Route
              }
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_INCIDENT_RULES] || ""}
          element={
            <AlertSettingsIncidentRules
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_INCIDENT_RULES] as Route
              }
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_OWNER_RULES] || ""}
          element={
            <AlertSettingsOwnerRules
              {...props}
              pageRoute={RouteMap[PageMap.ALERTS_SETTINGS_OWNER_RULES] as Route}
            />
          }
        />
        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_OWNER_RULE_VIEW] || ""}
          element={
            <AlertSettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_OWNER_RULE_VIEW] as Route
              }
              ruleViewModelType={AlertOwnerRule}
            />
          }
        />
        <PageRoute
          path={
            AlertsRoutePath[PageMap.ALERTS_SETTINGS_EPISODE_OWNER_RULE_VIEW] ||
            ""
          }
          element={
            <AlertSettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ALERTS_SETTINGS_EPISODE_OWNER_RULE_VIEW
                ] as Route
              }
              ruleViewModelType={AlertEpisodeOwnerRule}
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_RUNBOOK_RULES] || ""}
          element={
            <AlertSettingsRunbookRules
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_RUNBOOK_RULES] as Route
              }
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_REMINDER_RULES] || ""}
          element={
            <AlertSettingsReminderRules
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_REMINDER_RULES] as Route
              }
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_RULES_AUDIT_LOGS] || ""}
          element={
            <AlertRulesAuditLogs
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_RULES_AUDIT_LOGS] as Route
              }
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_PRIVACY_RULES] || ""}
          element={
            <AlertSettingsPrivacyRules
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_PRIVACY_RULES] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            AlertsRoutePath[PageMap.ALERTS_SETTINGS_PRIVACY_RULE_VIEW] || ""
          }
          element={
            <AlertSettingsPrivacyRules
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_PRIVACY_RULE_VIEW] as Route
              }
              ruleViewModelType={AlertPrivacyRule}
            />
          }
        />
        <PageRoute
          path={
            AlertsRoutePath[
              PageMap.ALERTS_SETTINGS_EPISODE_PRIVACY_RULE_VIEW
            ] || ""
          }
          element={
            <AlertSettingsPrivacyRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ALERTS_SETTINGS_EPISODE_PRIVACY_RULE_VIEW
                ] as Route
              }
              ruleViewModelType={AlertEpisodePrivacyRule}
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_LABEL_RULES] || ""}
          element={
            <AlertSettingsLabelRules
              {...props}
              pageRoute={RouteMap[PageMap.ALERTS_SETTINGS_LABEL_RULES] as Route}
            />
          }
        />
        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_LABEL_RULE_VIEW] || ""}
          element={
            <AlertSettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_LABEL_RULE_VIEW] as Route
              }
              ruleViewModelType={AlertLabelRule}
            />
          }
        />
        <PageRoute
          path={
            AlertsRoutePath[PageMap.ALERTS_SETTINGS_EPISODE_LABEL_RULE_VIEW] ||
            ""
          }
          element={
            <AlertSettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ALERTS_SETTINGS_EPISODE_LABEL_RULE_VIEW
                ] as Route
              }
              ruleViewModelType={AlertEpisodeLabelRule}
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_MEASUREMENTS] || ""}
          element={
            <AlertTemplatesAndFieldsSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_MEASUREMENTS] as Route
              }
              initialTabName="Measurements"
            />
          }
        />

        <PageRoute
          path={
            AlertsRoutePath[PageMap.ALERTS_SETTINGS_EPISODE_MEMBERSHIP] || ""
          }
          element={
            <AlertTemplatesAndFieldsSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERTS_SETTINGS_EPISODE_MEMBERSHIP] as Route
              }
              initialTabName="Episode Membership"
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_NUMBERING] || ""}
          element={
            <AlertSettingsNumbering
              {...props}
              pageRoute={RouteMap[PageMap.ALERTS_SETTINGS_NUMBERING] as Route}
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_RETENTION] || ""}
          element={
            <AlertSettingsRetention
              {...props}
              pageRoute={RouteMap[PageMap.ALERTS_SETTINGS_RETENTION] as Route}
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_AI_INSIGHTS] || ""}
          element={
            <AlertAIInsights
              {...props}
              pageRoute={RouteMap[PageMap.ALERTS_AI_INSIGHTS] as Route}
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_AI_LOGS] || ""}
          element={
            <AlertAILogs
              {...props}
              pageRoute={RouteMap[PageMap.ALERTS_AI_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERTS_SETTINGS_AI] || ""}
          element={
            <AlertSettingsAI
              {...props}
              pageRoute={RouteMap[PageMap.ALERTS_SETTINGS_AI] as Route}
            />
          }
        />

        {/* Episode Routes */}
        <PageRoute
          path={AlertsRoutePath[PageMap.ALERT_EPISODE_CREATE] || ""}
          element={
            <EpisodeCreate
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_EPISODE_CREATE] as Route}
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.ALERT_EPISODES] || ""}
          element={
            <Episodes
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_EPISODES] as Route}
            />
          }
        />

        <PageRoute
          path={AlertsRoutePath[PageMap.UNRESOLVED_ALERT_EPISODES] || ""}
          element={
            <UnresolvedEpisodes
              {...props}
              pageRoute={RouteMap[PageMap.UNRESOLVED_ALERT_EPISODES] as Route}
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: Alert,
          scope: DeveloperDocsScope.List,
          props,
          mountPageKey: PageMap.ALERTS_ROOT,
        })}
      </PageRoute>

      <PageRoute
        path={AlertsRoutePath[PageMap.ALERT_VIEW] || ""}
        element={<AlertViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <AlertView
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_VIEW] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ALERT_VIEW_NOTIFICATION_LOGS,
          )}
          element={
            <AlertViewNotificationLogs
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERT_VIEW_NOTIFICATION_LOGS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_VIEW_AI_LOGS)}
          element={
            <AlertViewAILogs
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_VIEW_AI_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_VIEW_DESCRIPTION)}
          element={
            <AlertDescription
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_VIEW_DESCRIPTION] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_VIEW_ROOT_CAUSE)}
          element={
            <AlertViewRootCause
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_VIEW_ROOT_CAUSE] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_VIEW_REMEDIATION)}
          element={
            <AlertViewRemediation
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_VIEW_REMEDIATION] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_VIEW_STATE_TIMELINE)}
          element={
            <AlertViewStateTimeline
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_VIEW_STATE_TIMELINE] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_VIEW_INTERNAL_NOTE)}
          element={
            <AlertInternalNote
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_VIEW_INTERNAL_NOTE] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_VIEW_CUSTOM_FIELDS)}
          element={
            <AlertViewCustomFields
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_VIEW_CUSTOM_FIELDS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_VIEW_OWNERS)}
          element={
            <AlertViewOwner
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_VIEW_OWNERS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ALERT_VIEW_ON_CALL_POLICY_EXECUTION_LOGS,
          )}
          element={
            <AlertOnCallPolicyExecutionLogs
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.ALERT_VIEW_ON_CALL_POLICY_EXECUTION_LOGS
                ] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_VIEW_DELETE)}
          element={
            <AlertViewDelete
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_VIEW_DELETE] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_VIEW_SETTINGS)}
          element={
            <AlertViewSettings
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_VIEW_SETTINGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_VIEW_RUNBOOKS)}
          element={
            <AlertViewRunbooks
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_VIEW_RUNBOOKS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_VIEW_AUDIT_LOGS)}
          element={
            <AlertViewAuditLogs
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_VIEW_AUDIT_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_VIEW_INCIDENTS)}
          element={
            <AlertViewIncidents
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_VIEW_INCIDENTS] as Route}
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: Alert,
          scope: DeveloperDocsScope.View,
          props,
        })}
      </PageRoute>

      {/* Episode View Routes */}
      <PageRoute
        path={AlertsRoutePath[PageMap.ALERT_EPISODE_VIEW] || ""}
        element={<EpisodeViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <EpisodeView
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_EPISODE_VIEW] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ALERT_EPISODE_VIEW_DESCRIPTION,
          )}
          element={
            <EpisodeViewDescription
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERT_EPISODE_VIEW_DESCRIPTION] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ALERT_EPISODE_VIEW_ROOT_CAUSE,
          )}
          element={
            <EpisodeViewRootCause
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERT_EPISODE_VIEW_ROOT_CAUSE] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_EPISODE_VIEW_OWNERS)}
          element={
            <EpisodeViewOwners
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_EPISODE_VIEW_OWNERS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ALERT_EPISODE_VIEW_STATE_TIMELINE,
          )}
          element={
            <EpisodeViewStateTimeline
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERT_EPISODE_VIEW_STATE_TIMELINE] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_EPISODE_VIEW_ALERTS)}
          element={
            <EpisodeViewAlerts
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_EPISODE_VIEW_ALERTS] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ALERT_EPISODE_VIEW_INTERNAL_NOTE,
          )}
          element={
            <EpisodeViewInternalNote
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERT_EPISODE_VIEW_INTERNAL_NOTE] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ALERT_EPISODE_VIEW_REMEDIATION,
          )}
          element={
            <EpisodeViewRemediation
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERT_EPISODE_VIEW_REMEDIATION] as Route
              }
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.ALERT_EPISODE_VIEW_DELETE)}
          element={
            <EpisodeViewDelete
              {...props}
              pageRoute={RouteMap[PageMap.ALERT_EPISODE_VIEW_DELETE] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.ALERT_EPISODE_VIEW_AUDIT_LOGS,
          )}
          element={
            <EpisodeViewAuditLogs
              {...props}
              pageRoute={
                RouteMap[PageMap.ALERT_EPISODE_VIEW_AUDIT_LOGS] as Route
              }
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: AlertEpisode,
          scope: DeveloperDocsScope.View,
          props,
        })}
      </PageRoute>
    </Routes>
  );
};

export default AlertsRoutes;
