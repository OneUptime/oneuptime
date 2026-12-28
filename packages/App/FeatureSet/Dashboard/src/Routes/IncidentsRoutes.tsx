import Navigation from "Common/UI/Utils/Navigation";
import Layout from "../Pages/Incidents/Layout";
import IncidentViewLayout from "../Pages/Incidents/View/Layout";
import IncidentEpisodeViewLayout from "../Pages/Incidents/EpisodeView/Layout";
import ComponentProps from "../Pages/PageComponentProps";
import PageMap from "../Utils/PageMap";
import RouteMap, { IncidentsRoutePath, RouteUtil } from "../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import React, { FunctionComponent } from "react";
import { Route as PageRoute, Routes } from "react-router-dom";

// Pages
import Incidents from "../Pages/Incidents/Incidents";

import IncidentViewSettings from "../Pages/Incidents/View/Settings";

import IncidentViewOnCallPolicyExecutionLogs from "../Pages/Incidents/View/OnCallPolicyExecutionLogs";

import IncidentView from "../Pages/Incidents/View/Index";

import IncidentViewNotificationLogs from "../Pages/Incidents/View/NotificationLogs";

import IncidentViewAILogs from "../Pages/Incidents/View/AILogs";
import IncidentViewAuditLogs from "../Pages/Incidents/View/AuditLogs";
import IncidentViewRunbooks from "../Pages/Incidents/View/Runbooks";
import IncidentViewAlerts from "../Pages/Incidents/View/Alerts";

import IncidentViewDelete from "../Pages/Incidents/View/Delete";

import IncidentWorkspaceConnectionSlack from "../Pages/Incidents/WorkspaceConnectionSlack";

import IncidentWorkspaceConnectionMicrosoftTeams from "../Pages/Incidents/WorkspaceConnectionMicrosoftTeams";
import IncidentWorkspaceConnectionMattermost from "../Pages/Incidents/WorkspaceConnectionMattermost";
import IncidentWorkspaceConnectionMatrix from "../Pages/Incidents/WorkspaceConnectionMatrix";
import WorkspaceConnectionsOverview from "../Components/Workspace/WorkspaceConnectionsOverview";

import IncidentViewStateTimeline from "../Pages/Incidents/View/StateTimeline";

import IncidentViewSla from "../Pages/Incidents/View/Sla";

import IncidentInternalNote from "../Pages/Incidents/View/InternalNote";
import IncidentPublicNote from "../Pages/Incidents/View/PublicNote";
import UnresolvedIncidents from "../Pages/Incidents/Unresolved";
import IncidentPostmortems from "../Pages/Incidents/Postmortems";
import IncidentActionItems from "../Pages/Incidents/ActionItems";
import IncidentViewCustomFields from "../Pages/Incidents/View/CustomFields";
import IncidentViewOwner from "../Pages/Incidents/View/Owners";

import IncidentViewRoles from "../Pages/Incidents/View/Roles";

import IncidentViewRemediation from "../Pages/Incidents/View/Remediation";

import IncidentViewRootCause from "../Pages/Incidents/View/RootCause";

import IncidentViewPostmortem from "../Pages/Incidents/View/Postmortem";

import IncidentViewDescription from "../Pages/Incidents/View/Description";

import IncidentCreate from "../Pages/Incidents/Create";
import RemountOnAddressChange from "../Components/CreateFromRecord/RemountOnAddressChange";

// Settings Pages
import IncidentRulesHub from "../Pages/Incidents/Settings/IncidentRulesHub";
import IncidentLifecycleSettings from "../Pages/Incidents/Settings/IncidentLifecycleSettings";
import IncidentTemplatesAndNotesSettings from "../Pages/Incidents/Settings/IncidentTemplatesAndNotesSettings";
import IncidentFieldsAndWorkflowSettings from "../Pages/Incidents/Settings/IncidentFieldsAndWorkflowSettings";

import IncidentSettingsTemplatesView from "../Pages/Incidents/Settings/IncidentTemplatesView";

import IncidentSettingsNoteTemplatesView from "../Pages/Incidents/Settings/IncidentNoteTemplateView";

import IncidentSettingsPostmortemTemplatesView from "../Pages/Incidents/Settings/IncidentPostmortemTemplateView";

import IncidentSettingsGroupingRules from "../Pages/Incidents/Settings/IncidentGroupingRules";

import IncidentSettingsOnCallRules from "../Pages/Incidents/Settings/IncidentOnCallRules";

import IncidentSettingsOwnerRules from "../Pages/Incidents/Settings/IncidentOwnerRules";
import IncidentSettingsRunbookRules from "../Pages/Incidents/Settings/IncidentRunbookRules";

import IncidentSettingsPrivacyRules from "../Pages/Incidents/Settings/IncidentPrivacyRules";

import IncidentSettingsLabelRules from "../Pages/Incidents/Settings/IncidentLabelRules";

import IncidentSettingsSlaRules from "../Pages/Incidents/Settings/IncidentSlaRules";

import IncidentSettingsReminderRules from "../Pages/Incidents/Settings/IncidentReminderRules";

import IncidentSettingsNumbering from "../Pages/Incidents/Settings/IncidentNumbering";
import IncidentSettingsRetention from "../Pages/Incidents/Settings/IncidentRetentionSettings";
import MovedNumberPrefixPageRedirect from "../Components/NumberPrefix/MovedNumberPrefixPageRedirect";
import {
  MORE_SETTINGS_PATH,
  NUMBER_PREFIX_PATH,
} from "../Components/NumberPrefix/NumberPrefixSettings";
import IncidentSettingsAI from "../Pages/Incidents/Settings/IncidentAISettings";
import IncidentRulesAuditLogs from "../Pages/Incidents/Settings/IncidentRulesAuditLogs";
import IncidentAIInsights from "../Pages/Incidents/AI/Insights";
import IncidentAILogs from "../Pages/Incidents/AI/Logs";

// Incident Episode Pages
import IncidentEpisodes from "../Pages/Incidents/Episodes";

import UnresolvedIncidentEpisodes from "../Pages/Incidents/UnresolvedEpisodes";

import IncidentEpisodeView from "../Pages/Incidents/EpisodeView/Index";

import IncidentEpisodeViewDelete from "../Pages/Incidents/EpisodeView/Delete";

import IncidentEpisodeViewDescription from "../Pages/Incidents/EpisodeView/Description";

import IncidentEpisodeViewRootCause from "../Pages/Incidents/EpisodeView/RootCause";

import IncidentEpisodeViewPostmortem from "../Pages/Incidents/EpisodeView/Postmortem";

import IncidentEpisodeViewRemediation from "../Pages/Incidents/EpisodeView/Remediation";

import IncidentEpisodeViewOwners from "../Pages/Incidents/EpisodeView/Owners";

import IncidentEpisodeViewAuditLogs from "../Pages/Incidents/EpisodeView/AuditLogs";

import IncidentEpisodeViewStateTimeline from "../Pages/Incidents/EpisodeView/StateTimeline";

import IncidentEpisodeViewIncidents from "../Pages/Incidents/EpisodeView/Incidents";

import IncidentEpisodeViewInternalNote from "../Pages/Incidents/EpisodeView/InternalNote";

import IncidentEpisodeViewPublicNote from "../Pages/Incidents/EpisodeView/PublicNote";

import IncidentEpisodeViewSettings from "../Pages/Incidents/EpisodeView/Settings";

import IncidentEpisodeViewMembers from "../Pages/Incidents/EpisodeView/Members";

import IncidentEpisodeCreate from "../Pages/Incidents/EpisodeCreate";

import IncidentLabelRule from "Common/Models/DatabaseModels/IncidentLabelRule";
import IncidentEpisodeLabelRule from "Common/Models/DatabaseModels/IncidentEpisodeLabelRule";
import IncidentOwnerRule from "Common/Models/DatabaseModels/IncidentOwnerRule";
import IncidentEpisodeOwnerRule from "Common/Models/DatabaseModels/IncidentEpisodeOwnerRule";
import IncidentPrivacyRule from "Common/Models/DatabaseModels/IncidentPrivacyRule";
import IncidentEpisodePrivacyRule from "Common/Models/DatabaseModels/IncidentEpisodePrivacyRule";
import IncidentModel from "Common/Models/DatabaseModels/Incident";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import { getDeveloperDocsRoutes } from "../Components/DeveloperDocs/DeveloperDocsRoutes";
import { DeveloperDocsScope } from "../Components/DeveloperDocs/DeveloperDocsPages";
import MovedFormPageRedirect from "../Components/FormBuilder/MovedFormPageRedirect";
import MovedPageRedirect from "../Components/Routing/MovedPageRedirect";
import {
  MOVED_AI_SECTION_PATHS,
  MOVED_EPISODE_DOCS_PATH,
  MOVED_HUNTRESS_PATHS,
  MOVED_INCIDENT_FORM_PATHS,
} from "./MovedPagePaths";

const IncidentsRoutes: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
) => {
  let hideSideMenu: boolean = false;

  if (Navigation.isOnThisPage(RouteMap[PageMap.INCIDENT_CREATE] as Route)) {
    hideSideMenu = true;
  }

  if (
    Navigation.isOnThisPage(RouteMap[PageMap.INCIDENT_EPISODE_CREATE] as Route)
  ) {
    hideSideMenu = true;
  }

  return (
    <Routes>
      {/*
       * Incident forms became Forms, a product of its own, and kept their
       * ids. Their old URLs forward there (see MovedFormPageRedirect) -
       * outside the Incidents layout, so its menu never flashes on the way.
       */}
      <PageRoute
        path={MOVED_INCIDENT_FORM_PATHS.forms}
        element={<MovedFormPageRedirect pageMap={PageMap.FORMS} />}
      />
      <PageRoute
        path={MOVED_INCIDENT_FORM_PATHS.formView}
        element={<MovedFormPageRedirect pageMap={PageMap.FORM_VIEW} />}
      />

      {/*
       * Numbering was More Settings, then Number Prefix. Their old URLs
       * forward to it - outside the layout, so the side menu never flashes
       * on the way.
       */}
      <PageRoute
        path={MORE_SETTINGS_PATH}
        element={
          <MovedNumberPrefixPageRedirect
            pageMap={PageMap.INCIDENTS_SETTINGS_NUMBERING}
          />
        }
      />
      <PageRoute
        path={NUMBER_PREFIX_PATH}
        element={
          <MovedNumberPrefixPageRedirect
            pageMap={PageMap.INCIDENTS_SETTINGS_NUMBERING}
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
        element={<MovedPageRedirect pageMap={PageMap.INCIDENTS_SETTINGS_AI} />}
      />
      <PageRoute
        path={MOVED_AI_SECTION_PATHS.autoRemediationRules}
        element={<MovedPageRedirect pageMap={PageMap.INCIDENTS_SETTINGS_AI} />}
      />
      <PageRoute
        path={MOVED_AI_SECTION_PATHS.aiAutoRemediationRules}
        element={<MovedPageRedirect pageMap={PageMap.INCIDENTS_SETTINGS_AI} />}
      />

      {/*
       * Huntress connections became workflows with a Huntress trigger, each
       * keeping its connection's id: the old list forwards to Workflows,
       * and a connection's page to its workflow - outside the layout, so
       * the side menu never flashes on the way.
       */}
      <PageRoute
        path={MOVED_HUNTRESS_PATHS.connections}
        element={<MovedPageRedirect pageMap={PageMap.WORKFLOWS} />}
      />
      <PageRoute
        path={MOVED_HUNTRESS_PATHS.connectionView}
        element={<MovedPageRedirect pageMap={PageMap.WORKFLOW_VIEW} />}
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
        element={<MovedPageRedirect pageMap={PageMap.INCIDENT_EPISODES} />}
      />

      <PageRoute
        path="/"
        element={<Layout {...props} hideSideMenu={hideSideMenu} />}
      >
        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENTS] || ""}
          element={
            <Incidents
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENTS] as Route}
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.UNRESOLVED_INCIDENTS] || ""}
          element={
            <UnresolvedIncidents
              {...props}
              pageRoute={RouteMap[PageMap.UNRESOLVED_INCIDENTS] as Route}
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENT_POSTMORTEMS] || ""}
          element={
            <IncidentPostmortems
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_POSTMORTEMS] as Route}
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENT_ACTION_ITEMS] || ""}
          element={
            <IncidentActionItems
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_ACTION_ITEMS] as Route}
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_WORKSPACE_CONNECTION_SLACK] ||
            ""
          }
          element={
            <IncidentWorkspaceConnectionSlack
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_WORKSPACE_CONNECTION_SLACK] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[
              PageMap.INCIDENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
            ] || ""
          }
          element={
            <IncidentWorkspaceConnectionMicrosoftTeams
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INCIDENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[
              PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATTERMOST
            ] || ""
          }
          element={
            <IncidentWorkspaceConnectionMattermost
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATTERMOST
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATRIX] ||
            ""
          }
          element={
            <IncidentWorkspaceConnectionMatrix
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATRIX] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_WORKSPACE_CONNECTIONS] || ""
          }
          element={
            <WorkspaceConnectionsOverview
              slackPage={PageMap.INCIDENTS_WORKSPACE_CONNECTION_SLACK}
              microsoftTeamsPage={
                PageMap.INCIDENTS_WORKSPACE_CONNECTION_MICROSOFT_TEAMS
              }
              mattermostPage={PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATTERMOST}
              matrixPage={PageMap.INCIDENTS_WORKSPACE_CONNECTION_MATRIX}
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENT_CREATE] || ""}
          element={
            <RemountOnAddressChange>
              <IncidentCreate
                {...props}
                pageRoute={RouteMap[PageMap.INCIDENT_CREATE] as Route}
              />
            </RemountOnAddressChange>
          }
        />

        {/* Settings Routes */}
        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_ALL_RULES] || ""}
          element={
            <IncidentRulesHub
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_ALL_RULES] as Route
              }
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_LIFECYCLE] || ""}
          element={
            <IncidentLifecycleSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_LIFECYCLE] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[
              PageMap.INCIDENTS_SETTINGS_TEMPLATES_AND_NOTES
            ] || ""
          }
          element={
            <IncidentTemplatesAndNotesSettings
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INCIDENTS_SETTINGS_TEMPLATES_AND_NOTES
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[
              PageMap.INCIDENTS_SETTINGS_FIELDS_AND_WORKFLOW
            ] || ""
          }
          element={
            <IncidentFieldsAndWorkflowSettings
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INCIDENTS_SETTINGS_FIELDS_AND_WORKFLOW
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_STATE] || ""}
          element={
            <IncidentLifecycleSettings
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENTS_SETTINGS_STATE] as Route}
              initialTabName="Incident State"
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_SEVERITY] || ""}
          element={
            <IncidentLifecycleSettings
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENTS_SETTINGS_SEVERITY] as Route}
              initialTabName="Incident Severity"
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_TEMPLATES] || ""}
          element={
            <IncidentTemplatesAndNotesSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_TEMPLATES] as Route
              }
              initialTabName="Incident Templates"
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_TEMPLATES_VIEW] || ""
          }
          element={
            <IncidentSettingsTemplatesView
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_TEMPLATES_VIEW] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES] || ""
          }
          element={
            <IncidentTemplatesAndNotesSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES] as Route
              }
              initialTabName="Note Templates"
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[
              PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES_VIEW
            ] || ""
          }
          element={
            <IncidentSettingsNoteTemplatesView
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INCIDENTS_SETTINGS_NOTE_TEMPLATES_VIEW
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[
              PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES
            ] || ""
          }
          element={
            <IncidentTemplatesAndNotesSettings
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES
                ] as Route
              }
              initialTabName="Postmortem Templates"
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[
              PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES_VIEW
            ] || ""
          }
          element={
            <IncidentSettingsPostmortemTemplatesView
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INCIDENTS_SETTINGS_POSTMORTEM_TEMPLATES_VIEW
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[
              PageMap.INCIDENTS_SETTINGS_POSTMORTEM_STATUSES
            ] || ""
          }
          element={
            <IncidentTemplatesAndNotesSettings
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INCIDENTS_SETTINGS_POSTMORTEM_STATUSES
                ] as Route
              }
              initialTabName="Postmortem Statuses"
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_CUSTOM_FIELDS] || ""
          }
          element={
            <IncidentFieldsAndWorkflowSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_CUSTOM_FIELDS] as Route
              }
              initialTabName="Custom Fields"
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_GROUPING_RULES] || ""
          }
          element={
            <IncidentSettingsGroupingRules
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_GROUPING_RULES] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_ON_CALL_RULES] || ""
          }
          element={
            <IncidentSettingsOnCallRules
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_ON_CALL_RULES] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_OWNER_RULES] || ""
          }
          element={
            <IncidentSettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_OWNER_RULES] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_OWNER_RULE_VIEW] || ""
          }
          element={
            <IncidentSettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_OWNER_RULE_VIEW] as Route
              }
              ruleViewModelType={IncidentOwnerRule}
            />
          }
        />
        <PageRoute
          path={
            IncidentsRoutePath[
              PageMap.INCIDENTS_SETTINGS_EPISODE_OWNER_RULE_VIEW
            ] || ""
          }
          element={
            <IncidentSettingsOwnerRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INCIDENTS_SETTINGS_EPISODE_OWNER_RULE_VIEW
                ] as Route
              }
              ruleViewModelType={IncidentEpisodeOwnerRule}
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_RUNBOOK_RULES] || ""
          }
          element={
            <IncidentSettingsRunbookRules
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_RUNBOOK_RULES] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_PRIVACY_RULES] || ""
          }
          element={
            <IncidentSettingsPrivacyRules
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_PRIVACY_RULES] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_PRIVACY_RULE_VIEW] ||
            ""
          }
          element={
            <IncidentSettingsPrivacyRules
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_PRIVACY_RULE_VIEW] as Route
              }
              ruleViewModelType={IncidentPrivacyRule}
            />
          }
        />
        <PageRoute
          path={
            IncidentsRoutePath[
              PageMap.INCIDENTS_SETTINGS_EPISODE_PRIVACY_RULE_VIEW
            ] || ""
          }
          element={
            <IncidentSettingsPrivacyRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INCIDENTS_SETTINGS_EPISODE_PRIVACY_RULE_VIEW
                ] as Route
              }
              ruleViewModelType={IncidentEpisodePrivacyRule}
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_LABEL_RULES] || ""
          }
          element={
            <IncidentSettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_LABEL_RULES] as Route
              }
            />
          }
        />
        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_LABEL_RULE_VIEW] || ""
          }
          element={
            <IncidentSettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_LABEL_RULE_VIEW] as Route
              }
              ruleViewModelType={IncidentLabelRule}
            />
          }
        />
        <PageRoute
          path={
            IncidentsRoutePath[
              PageMap.INCIDENTS_SETTINGS_EPISODE_LABEL_RULE_VIEW
            ] || ""
          }
          element={
            <IncidentSettingsLabelRules
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INCIDENTS_SETTINGS_EPISODE_LABEL_RULE_VIEW
                ] as Route
              }
              ruleViewModelType={IncidentEpisodeLabelRule}
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_SLA_RULES] || ""}
          element={
            <IncidentSettingsSlaRules
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_SLA_RULES] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_REMINDER_RULES] || ""
          }
          element={
            <IncidentSettingsReminderRules
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_REMINDER_RULES] as Route
              }
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_RULES_AUDIT_LOGS] ||
            ""
          }
          element={
            <IncidentRulesAuditLogs
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_RULES_AUDIT_LOGS] as Route
              }
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_ROLES] || ""}
          element={
            <IncidentFieldsAndWorkflowSettings
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENTS_SETTINGS_ROLES] as Route}
              initialTabName="Incident Roles"
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_MEASUREMENTS] || ""
          }
          element={
            <IncidentFieldsAndWorkflowSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_MEASUREMENTS] as Route
              }
              initialTabName="Measurements"
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_LINKED_ALERTS] || ""
          }
          element={
            <IncidentFieldsAndWorkflowSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_LINKED_ALERTS] as Route
              }
              initialTabName="Linked Alerts"
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[
              PageMap.INCIDENTS_SETTINGS_PUBLIC_NOTE_APPROVAL
            ] || ""
          }
          element={
            <IncidentTemplatesAndNotesSettings
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INCIDENTS_SETTINGS_PUBLIC_NOTE_APPROVAL
                ] as Route
              }
              initialTabName="Public Note Approval"
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[
              PageMap.INCIDENTS_SETTINGS_SUBSCRIBER_NOTIFICATIONS
            ] || ""
          }
          element={
            <IncidentTemplatesAndNotesSettings
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INCIDENTS_SETTINGS_SUBSCRIBER_NOTIFICATIONS
                ] as Route
              }
              initialTabName="Subscriber Notifications"
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_EPISODE_MEMBERSHIP] ||
            ""
          }
          element={
            <IncidentFieldsAndWorkflowSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_EPISODE_MEMBERSHIP] as Route
              }
              initialTabName="Episode Membership"
            />
          }
        />

        <PageRoute
          path={
            IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_ON_CALL_POLICY] || ""
          }
          element={
            <IncidentFieldsAndWorkflowSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_ON_CALL_POLICY] as Route
              }
              initialTabName="On-Call Policy"
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_NUMBERING] || ""}
          element={
            <IncidentSettingsNumbering
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_NUMBERING] as Route
              }
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_RETENTION] || ""}
          element={
            <IncidentSettingsRetention
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENTS_SETTINGS_RETENTION] as Route
              }
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENTS_AI_INSIGHTS] || ""}
          element={
            <IncidentAIInsights
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENTS_AI_INSIGHTS] as Route}
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENTS_AI_LOGS] || ""}
          element={
            <IncidentAILogs
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENTS_AI_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENTS_SETTINGS_AI] || ""}
          element={
            <IncidentSettingsAI
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENTS_SETTINGS_AI] as Route}
            />
          }
        />

        {/* Incident Episode Routes */}
        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENT_EPISODES] || ""}
          element={
            <IncidentEpisodes
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_EPISODES] as Route}
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.UNRESOLVED_INCIDENT_EPISODES] || ""}
          element={
            <UnresolvedIncidentEpisodes
              {...props}
              pageRoute={
                RouteMap[PageMap.UNRESOLVED_INCIDENT_EPISODES] as Route
              }
            />
          }
        />

        <PageRoute
          path={IncidentsRoutePath[PageMap.INCIDENT_EPISODE_CREATE] || ""}
          element={
            <IncidentEpisodeCreate
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_EPISODE_CREATE] as Route}
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: IncidentModel,
          scope: DeveloperDocsScope.List,
          props,
          mountPageKey: PageMap.INCIDENTS_ROOT,
        })}
      </PageRoute>

      {/* Incident Episode View Layout */}
      <PageRoute
        path={IncidentsRoutePath[PageMap.INCIDENT_EPISODE_VIEW] || ""}
        element={<IncidentEpisodeViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <IncidentEpisodeView
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_EPISODE_VIEW] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_EPISODE_VIEW_DELETE,
          )}
          element={
            <IncidentEpisodeViewDelete
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_EPISODE_VIEW_DELETE] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_EPISODE_VIEW_DESCRIPTION,
          )}
          element={
            <IncidentEpisodeViewDescription
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_EPISODE_VIEW_DESCRIPTION] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_EPISODE_VIEW_ROOT_CAUSE,
          )}
          element={
            <IncidentEpisodeViewRootCause
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_EPISODE_VIEW_ROOT_CAUSE] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_EPISODE_VIEW_POSTMORTEM,
          )}
          element={
            <IncidentEpisodeViewPostmortem
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_EPISODE_VIEW_POSTMORTEM] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_EPISODE_VIEW_REMEDIATION,
          )}
          element={
            <IncidentEpisodeViewRemediation
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_EPISODE_VIEW_REMEDIATION] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_EPISODE_VIEW_OWNERS,
          )}
          element={
            <IncidentEpisodeViewOwners
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_EPISODE_VIEW_OWNERS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_EPISODE_VIEW_STATE_TIMELINE,
          )}
          element={
            <IncidentEpisodeViewStateTimeline
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_EPISODE_VIEW_STATE_TIMELINE] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_EPISODE_VIEW_INCIDENTS,
          )}
          element={
            <IncidentEpisodeViewIncidents
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_EPISODE_VIEW_INCIDENTS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_EPISODE_VIEW_INTERNAL_NOTE,
          )}
          element={
            <IncidentEpisodeViewInternalNote
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_EPISODE_VIEW_INTERNAL_NOTE] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_EPISODE_VIEW_PUBLIC_NOTE,
          )}
          element={
            <IncidentEpisodeViewPublicNote
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_EPISODE_VIEW_PUBLIC_NOTE] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_EPISODE_VIEW_MEMBERS,
          )}
          element={
            <IncidentEpisodeViewMembers
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_EPISODE_VIEW_MEMBERS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_EPISODE_VIEW_SETTINGS,
          )}
          element={
            <IncidentEpisodeViewSettings
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_EPISODE_VIEW_SETTINGS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_EPISODE_VIEW_AUDIT_LOGS,
          )}
          element={
            <IncidentEpisodeViewAuditLogs
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_EPISODE_VIEW_AUDIT_LOGS] as Route
              }
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: IncidentEpisode,
          scope: DeveloperDocsScope.View,
          props,
        })}
      </PageRoute>

      <PageRoute
        path={IncidentsRoutePath[PageMap.INCIDENT_VIEW] || ""}
        element={<IncidentViewLayout {...props} />}
      >
        <PageRoute
          index
          element={
            <IncidentView
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW] as Route}
            />
          }
        />
        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INCIDENT_VIEW_DELETE)}
          element={
            <IncidentViewDelete
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_DELETE] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INCIDENT_VIEW_SETTINGS)}
          element={
            <IncidentViewSettings
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_SETTINGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_VIEW_STATE_TIMELINE,
          )}
          element={
            <IncidentViewStateTimeline
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_VIEW_STATE_TIMELINE] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INCIDENT_VIEW_SLA)}
          element={
            <IncidentViewSla
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_SLA] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INCIDENT_VIEW_REMEDIATION)}
          element={
            <IncidentViewRemediation
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_REMEDIATION] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INCIDENT_VIEW_ROOT_CAUSE)}
          element={
            <IncidentViewRootCause
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_ROOT_CAUSE] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INCIDENT_VIEW_POSTMORTEM)}
          element={
            <IncidentViewPostmortem
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_POSTMORTEM] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INCIDENT_VIEW_DESCRIPTION)}
          element={
            <IncidentViewDescription
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_DESCRIPTION] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_VIEW_INTERNAL_NOTE,
          )}
          element={
            <IncidentInternalNote
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_INTERNAL_NOTE] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_VIEW_CUSTOM_FIELDS,
          )}
          element={
            <IncidentViewCustomFields
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_CUSTOM_FIELDS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INCIDENT_VIEW_PUBLIC_NOTE)}
          element={
            <IncidentPublicNote
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_PUBLIC_NOTE] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INCIDENT_VIEW_OWNERS)}
          element={
            <IncidentViewOwner
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_OWNERS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INCIDENT_VIEW_ROLES)}
          element={
            <IncidentViewRoles
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_ROLES] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_VIEW_ON_CALL_POLICY_EXECUTION_LOGS,
          )}
          element={
            <IncidentViewOnCallPolicyExecutionLogs
              {...props}
              pageRoute={
                RouteMap[
                  PageMap.INCIDENT_VIEW_ON_CALL_POLICY_EXECUTION_LOGS
                ] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(
            PageMap.INCIDENT_VIEW_NOTIFICATION_LOGS,
          )}
          element={
            <IncidentViewNotificationLogs
              {...props}
              pageRoute={
                RouteMap[PageMap.INCIDENT_VIEW_NOTIFICATION_LOGS] as Route
              }
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INCIDENT_VIEW_AI_LOGS)}
          element={
            <IncidentViewAILogs
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_AI_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INCIDENT_VIEW_AUDIT_LOGS)}
          element={
            <IncidentViewAuditLogs
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_AUDIT_LOGS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INCIDENT_VIEW_RUNBOOKS)}
          element={
            <IncidentViewRunbooks
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_RUNBOOKS] as Route}
            />
          }
        />

        <PageRoute
          path={RouteUtil.getLastPathForKey(PageMap.INCIDENT_VIEW_ALERTS)}
          element={
            <IncidentViewAlerts
              {...props}
              pageRoute={RouteMap[PageMap.INCIDENT_VIEW_ALERTS] as Route}
            />
          }
        />

        {getDeveloperDocsRoutes({
          modelType: IncidentModel,
          scope: DeveloperDocsScope.View,
          props,
        })}
      </PageRoute>
    </Routes>
  );
};

export default IncidentsRoutes;
