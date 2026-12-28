export enum NotificationRuleConditionCheckOn {
  MonitorName = "Monitor Name",
  IncidentTitle = "Incident Title",
  IncidentDescription = "Incident Description",
  IncidentSeverity = "Incident Severity",
  IncidentState = "Incident State",
  MonitorType = "Monitor Type",
  MonitorStatus = "Monitor Status",
  AlertTitle = "Alert Title",
  AlertDescription = "Alert Description",
  AlertSeverity = "Alert Severity",
  AlertState = "Alert State",
  AlertEpisodeTitle = "Alert Episode Title",
  AlertEpisodeDescription = "Alert Episode Description",
  AlertEpisodeSeverity = "Alert Episode Severity",
  AlertEpisodeState = "Alert Episode State",
  AlertEpisodeLabels = "Alert Episode Labels",
  IncidentEpisodeTitle = "Incident Episode Title",
  IncidentEpisodeDescription = "Incident Episode Description",
  IncidentEpisodeSeverity = "Incident Episode Severity",
  IncidentEpisodeState = "Incident Episode State",
  IncidentEpisodeLabels = "Incident Episode Labels",
  ScheduledMaintenanceTitle = "Scheduled Maintenance Title",
  ScheduledMaintenanceDescription = "Scheduled Maintenance Description",
  ScheduledMaintenanceState = "Scheduled Maintenance State",
  IncidentLabels = "Incident Labels",
  AlertLabels = "Alert Labels",
  MonitorLabels = "Monitor Labels",
  ScheduledMaintenanceLabels = "Scheduled Maintenance Labels",
  Monitors = "Monitors", // like monitor contains in the incident or scheduled event.

  // On Call Duty Policy
  OnCallDutyPolicyName = "On Call Duty Policy Name",
  OnCallDutyPolicyDescription = "On Call Duty Policy Description",
  OnCallDutyPolicyLabels = "On Call Duty Policy Labels",
  /*
   * The policy itself, picked from the project's and stored by its id
   * (#7554), as Monitors names monitors: a rule that names a policy keeps
   * matching when the policy is renamed. The name and description
   * conditions match words, for policies named alike.
   */
  OnCallDutyPolicies = "On-Call Policy",

  // Security Case
  SecurityCaseTitle = "Security Case Title",
  SecurityCaseDescription = "Security Case Description",
  SecurityCasePriority = "Security Case Priority",
  SecurityCaseStatus = "Security Case Status",
  SecurityCaseSource = "Security Case Source",
  SecurityCaseLabels = "Security Case Labels",

  // Security Hunt: the hunt whose scheduled run found events.
  SecurityHuntName = "Security Hunt Name",

  /*
   * Service Level Objective: the SLO whose error budget policy moved - by
   * its name, by the SLO itself, by its labels - and what moved
   * (SloErrorBudgetPolicyChange); or, for a rule that picks them, how its
   * status changed (SloStatusChange, #6596). Each change condition picks
   * the kind of change a rule posts (SloRuleChanges).
   */
  SloName = "SLO Name",
  Slos = "SLOs",
  SloLabels = "SLO Labels",
  SloErrorBudgetPolicyChange = "Error Budget Policy Change",
  SloStatusChange = "SLO Status Change",

  /*
   * WHO OWNS THE RECORD (#7554, #7583): the people and teams on its list of
   * owners, as they were added to it. The value is their ids, people's and
   * teams' in one list, and a record matches "is any of" when one of its
   * owner users or owner teams is picked. Owners are taken as recorded: a
   * member of an owning team is not an owner by being in the team, so
   * picking a person matches only what they own themselves. A record's
   * owners are read when it is posted about, so one added later is matched
   * from then on (an owner's arrival is posted, which checks the rules
   * again: createChannelsForRulesThatNowMatch).
   */
  IncidentOwners = "Incident Owner",
  AlertOwners = "Alert Owner",
  IncidentEpisodeOwners = "Incident Episode Owner",
  AlertEpisodeOwners = "Alert Episode Owner",
  ScheduledMaintenanceOwners = "Scheduled Maintenance Owner",
  MonitorOwners = "Monitor Owner",
  OnCallDutyPolicyOwners = "On-Call Policy Owner",
  SloOwners = "SLO Owner",
}
