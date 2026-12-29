enum NotificationSettingEventType {
  // Incident
  SEND_INCIDENT_CREATED_OWNER_NOTIFICATION = "Send incident created notification when I am the owner of the incident",
  SEND_INCIDENT_NOTE_POSTED_OWNER_NOTIFICATION = "Send incident note posted notification when I am the owner of the incident",
  SEND_INCIDENT_STATE_CHANGED_OWNER_NOTIFICATION = "Send incident state changed notification when I am the owner of the incident",
  SEND_INCIDENT_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as a owner to the incident",
  SEND_INCIDENT_MEMBER_ADDED_NOTIFICATION = "Send notification when I am assigned to an incident as a member",
  SEND_INCIDENT_REMINDER_OWNER_NOTIFICATION = "Send reminder notification when an incident I own is still open",
  /*
   * An incident SLA rule's response or resolution deadline passed
   * (Workers IncidentSla/CheckSlaBreaches). Its own event since it had
   * borrowed SEND_INCIDENT_CREATED_OWNER_NOTIFICATION, so switching off
   * "Incident created" silenced SLA breaches too.
   */
  SEND_INCIDENT_SLA_BREACHED_OWNER_NOTIFICATION = "Send notification when an incident I own misses an SLA deadline",

  // Alerts

  SEND_ALERT_CREATED_OWNER_NOTIFICATION = "Send alert created notification when I am the owner of the alert",
  SEND_ALERT_NOTE_POSTED_OWNER_NOTIFICATION = "Send alert note posted notification when I am the owner of the alert",
  SEND_ALERT_STATE_CHANGED_OWNER_NOTIFICATION = "Send alert state changed notification when I am the owner of the alert",
  SEND_ALERT_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as a owner to the alert",
  SEND_ALERT_REMINDER_OWNER_NOTIFICATION = "Send reminder notification when an alert I own is still open",

  // Alert Episodes

  SEND_ALERT_EPISODE_CREATED_OWNER_NOTIFICATION = "Send alert episode created notification when I am the owner of the alert episode",
  SEND_ALERT_EPISODE_NOTE_POSTED_OWNER_NOTIFICATION = "Send alert episode note posted notification when I am the owner of the alert episode",
  SEND_ALERT_EPISODE_STATE_CHANGED_OWNER_NOTIFICATION = "Send alert episode state changed notification when I am the owner of the alert episode",
  SEND_ALERT_EPISODE_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as a owner to the alert episode",
  SEND_ALERT_ADDED_TO_EPISODE_OWNER_NOTIFICATION = "Send notification when a new alert is added to an alert episode I own",

  // Incident Episodes

  SEND_INCIDENT_EPISODE_CREATED_OWNER_NOTIFICATION = "Send incident episode created notification when I am the owner of the incident episode",
  SEND_INCIDENT_EPISODE_NOTE_POSTED_OWNER_NOTIFICATION = "Send incident episode note posted notification when I am the owner of the incident episode",
  SEND_INCIDENT_EPISODE_STATE_CHANGED_OWNER_NOTIFICATION = "Send incident episode state changed notification when I am the owner of the incident episode",
  SEND_INCIDENT_EPISODE_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as a owner to the incident episode",
  SEND_INCIDENT_ADDED_TO_EPISODE_OWNER_NOTIFICATION = "Send notification when a new incident is added to an incident episode I own",

  // Monitors
  SEND_MONITOR_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as a owner to the monitor",
  SEND_MONITOR_CREATED_OWNER_NOTIFICATION = "Send monitor created notification when I am the owner of the monitor",
  SEND_MONITOR_STATUS_CHANGED_OWNER_NOTIFICATION = "Send monitor status changed notification when I am the owner of the monitor",
  SEND_MONITOR_NOTIFICATION_WHEN_PORBE_STATUS_CHANGES = "Send monitor notification when probe status changes",
  SEND_MONITOR_NOTIFICATION_WHEN_NO_PROBES_ARE_MONITORING_THE_MONITOR = "Send monitor notification when no probes are monitoring the monitor",
  /*
   * Being made an owner of a monitor group, by a person on its Owners page
   * (#9758; Workers MonitorGroupOwners, on ResourceOwnersAdded).
   */
  SEND_MONITOR_GROUP_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as an owner of a monitor group",

  // Scheduled Maintenance
  SEND_SCHEDULED_MAINTENANCE_CREATED_OWNER_NOTIFICATION = "Send event created notification when I am the owner of the event",
  SEND_SCHEDULED_MAINTENANCE_NOTE_POSTED_OWNER_NOTIFICATION = "Send event note posted notification when I am the owner of the event",
  SEND_SCHEDULED_MAINTENANCE_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as a owner to the event",
  SEND_SCHEDULED_MAINTENANCE_STATE_CHANGED_OWNER_NOTIFICATION = "Send event state changed notification when I am the owner of the event",
  SEND_SCHEDULED_MAINTENANCE_REMINDER_OWNER_NOTIFICATION = "Send reminder notification when a scheduled maintenance event I own is still not complete",

  // Status Page
  SEND_STATUS_PAGE_ANNOUNCEMENT_CREATED_OWNER_NOTIFICATION = "Send status page announcement created notification when I am the owner of the status page",
  SEND_STATUS_PAGE_CREATED_OWNER_NOTIFICATION = "Send status page created notification when I am the owner of the status page",
  SEND_STATUS_PAGE_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as a owner to the status page",

  // Probe Status change Notification
  SEND_PROBE_STATUS_CHANGED_OWNER_NOTIFICATION = "Send probe status changed notification when I am the owner of the probe",
  SEND_PROBE_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as a owner to the probe",
  /*
   * A custom probe the person owns runs a release a major release or more
   * behind the OneUptime it reports to (#9977; Workers
   * Probe:NotifyMajorReleaseBehind): told once for each major release of
   * OneUptime, with what the probe misses until it is updated. Its own
   * event, so switching off a probe's status changes never silences it.
   */
  SEND_PROBE_MAJOR_RELEASE_BEHIND_OWNER_NOTIFICATION = "Send notification when a custom probe I own falls a major release behind OneUptime",

  // AI Agent Status change Notification
  SEND_AI_AGENT_STATUS_CHANGED_OWNER_NOTIFICATION = "Send AI agent status changed notification when I am the owner of the AI agent",
  SEND_AI_AGENT_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as a owner to the AI agent",

  // SLO
  SEND_SLO_OWNER_STATUS_CHANGE_NOTIFICATION = "Send SLO status change notification when I am the owner of the SLO",
  SEND_SLO_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as a owner to the SLO",

  /*
   * Data Observability's tables and pipelines, and the data stores it shares
   * with Data Security (#9681): an owner rule, or a person on an Owners
   * page, makes the person an owner (Workers DataAssetOwners,
   * DataPipelineOwners, DataStoreOwners).
   */
  SEND_DATA_ASSET_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as an owner of a table",
  SEND_DATA_PIPELINE_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as an owner of a pipeline",
  SEND_DATA_STORE_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as an owner of a data store",

  /*
   * Being made an owner, by an owner rule whose Notify Owners is on or by a
   * person on an Owners page (#9700; Workers ResourceOwnersAdded). One event
   * for every service, app and piece of infrastructure - services, RUM
   * applications, databases, queues, hosts, clusters, cloud resources,
   * serverless functions, IoT fleets, storage arrays and the rest - so one
   * switch says whether the person hears of them; the message names which
   * it is.
   */
  SEND_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as an owner of a service or infrastructure",
  // Dashboards & Automation (#9700).
  SEND_DASHBOARD_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as an owner of a dashboard",
  SEND_WORKFLOW_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as an owner of a workflow",
  SEND_RUNBOOK_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as an owner of a runbook",
  /*
   * A runner, which runs runbooks' steps and AI code fixes on the project's
   * own machines: being made its owner on its page (#9758; Workers
   * RunnerOwners, on ResourceOwnersAdded).
   */
  SEND_RUNNER_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as an owner of a runner",
  /*
   * A runner the person owns - or one of the project's, when it has no
   * owners - goes offline, and comes back (#12963; Workers
   * Runner:UpdateLiveStatus): told once for each time it is away, and once
   * that it is back, as a probe's owners are.
   */
  SEND_RUNNER_STATUS_CHANGED_OWNER_NOTIFICATION = "Send runner status changed notification when I am the owner of the runner",
  /*
   * A workflow the person owns - or one of the project's, when it has no
   * owners - starts failing, and works again (#14848): told once of the first
   * run that fails, and once when no run has failed for an hour.
   */
  SEND_WORKFLOW_FAILING_OWNER_NOTIFICATION = "Send notification when a workflow I own starts failing or works again",
  // On-call policies and schedules (#9700).
  SEND_ON_CALL_POLICY_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as an owner of an on-call policy",
  SEND_ON_CALL_SCHEDULE_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as an owner of an on-call schedule",

  // Incoming Call Policies
  SEND_INCOMING_CALL_MISSED_OWNER_NOTIFICATION = "Send missed call notification when I am the owner of the incoming call policy",
  // Being made an owner of an incoming call policy (#9700).
  SEND_INCOMING_CALL_POLICY_OWNER_ADDED_NOTIFICATION = "Send notification when I am added as an owner of an incoming call policy",

  /*
   * Exceptions (ExceptionAssignmentNotifications). An exception is assigned
   * to the person, or to a team they are on: told once, by the Workers, to
   * the people who can read the exception - never to the one who assigned
   * it. The exception's owner-added notification, as the other products'
   * SEND_*_OWNER_ADDED_NOTIFICATION are.
   */
  SEND_EXCEPTION_ASSIGNED_NOTIFICATION = "Send notification when an exception is assigned to me or to a team I am on",

  /*
   * Postmortems (PostmortemMentionNotifications, #12074). Someone mentions
   * the person in an incident's postmortem, or in a comment on it: told
   * once per mention, by the Workers, only when they can read the incident
   * - never about mentioning themselves.
   */
  SEND_POSTMORTEM_MENTION_NOTIFICATION = "Send notification when someone mentions me in a postmortem",

  /*
   * Security Cases (SecurityCaseNotifications). Sent only to people who can
   * read the case. The first is sent at the priority each person picks on
   * their setting (minimumSecurityCasePriority), High and above when they
   * pick none.
   */
  SEND_SECURITY_CASE_OPENED_NOTIFICATION = "Send notification when a security case opens or rises to my chosen priority",
  SEND_SECURITY_CASE_ASSIGNED_NOTIFICATION = "Send notification when a security case is assigned to me or to a team I am on",
  SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION = "Send notification when a playbook step on a security case is waiting for my approval",
  /*
   * A case is about to miss, or misses, a response target its priority sets
   * (SecurityCaseTargetCheck): told to the people on the case - its assignee
   * and its team - or, when nobody is, to the people told about cases at its
   * priority. Never held back in a rollup: it is about a deadline.
   */
  SEND_SECURITY_CASE_TARGET_NOTIFICATION = "Send notification when a security case is about to miss, or misses, a response target",
  // A task on a security case is handed to the person (SecurityCaseTaskService).
  SEND_SECURITY_CASE_TASK_ASSIGNED_NOTIFICATION = "Send notification when a task on a security case is assigned to me",
  /*
   * A step of a security case's Response Plan that OneUptime saw done stops
   * holding - the address got through again, the account is active again
   * (SecurityCaseStepCheckRunner, #10340): told to the people on the case -
   * its assignee and its team - or, when nobody is, to the people told about
   * cases at its priority. Never held back in a rollup: the attacker is back.
   */
  SEND_SECURITY_CASE_STEP_REGRESSED_NOTIFICATION = "Send notification when a step of a security case I am on stops holding",
  /*
   * OneUptime AI handed a security case it was working to people, and why
   * (SecurityCaseHandOff, #10352): told to the people on the case - its
   * assignee and its team - or, when nobody is, to the people told about
   * cases at its priority. Never held back in a rollup: a case nobody is
   * working has to be picked up now.
   */
  SEND_SECURITY_CASE_AI_HANDED_OFF_NOTIFICATION = "Send notification when OneUptime AI hands a security case to people",
  /*
   * A scheduled hunt found security events (SecurityHuntNotifications): told
   * to the people the hunt names and the members of the teams it names, who
   * can read its project's hunts and security events.
   */
  SEND_SECURITY_HUNT_FOUND_NOTIFICATION = "Send notification when a scheduled hunt that names me or my team finds security events",

  /*
   * A cloud budget that names the person, or a team they are on - a cost
   * group's budget names the group's team too - passes one of its early
   * thresholds, below 100% (CloudBudgetNotices, #11008): told with no alert
   * raised, so nobody is paged for spend that is still within the budget.
   * From 100% the budget raises an alert, and they hear of it as its owners.
   */
  SEND_CLOUD_BUDGET_THRESHOLD_NOTIFICATION = "Send notification when a cloud budget that names me or my team passes a threshold",

  /*
   * A scheduled cloud cost report (CloudCostReportSender, #11009) that
   * names the person or a team they are on, or that sends a cost group's
   * section to its team: the report itself, read as they may read the
   * costs, by email with its CSV unless they choose otherwise. Never held
   * back in a rollup: it carries a file, and goes out once a week or month.
   */
  SEND_CLOUD_COST_REPORT_NOTIFICATION = "Send the cloud cost reports sent to me or to a team I am on",

  /*
   * The Xen Orchestra API token of an XCP-ng connection that reads pools the
   * person owns is about to expire (#11316; Workers
   * XcpNg:WarnExpiringApiTokens, XcpNgApiTokenExpiryNotice): told two weeks
   * before it does and again on its last day, once at each, until a new
   * token is entered. The project's owners are told in their place when the
   * pools have no owners. Its own event, so the owner-added switch never
   * silences it.
   */
  SEND_XCP_NG_API_TOKEN_EXPIRING_NOTIFICATION = "Send notification when the API token of an XCP-ng connection reading my pools is about to expire",

  /*
   * Public note approval (PublicNoteApprovalNotifications). A public note on
   * an incident, an episode or a scheduled maintenance event waits for the
   * person - named on the approval step it waits for, or on a team the step
   * names - and is published only once somebody approves it. The second
   * tells the person who sent a note for approval how it was decided.
   */
  SEND_PUBLIC_NOTE_APPROVAL_REQUESTED_NOTIFICATION = "Send notification when a public note is waiting for my approval",
  SEND_PUBLIC_NOTE_APPROVAL_DECIDED_NOTIFICATION = "Send notification when a public note I sent for approval is approved or rejected",

  // On Call Notifications
  SEND_WHEN_USER_IS_ON_CALL_ROSTER = "When user is on-call roster",
  SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER = "When user is next on-call roster",
  SEND_WHEN_USER_IS_ADDED_TO_ON_CALL_POLICY = "When user is added to on-call policy",
  SEND_WHEN_USER_IS_REMOVED_FROM_ON_CALL_POLICY = "When user is removed from on-call policy",
  SEND_WHEN_USER_IS_NO_LONGER_ACTIVE_ON_ON_CALL_ROSTER = "When user is no longer active on on-call roster",

  // On Call Shift Reminders (see UserOnCallShiftReminder)
  SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS = "Before user's on-call shift starts",
  SEND_WHEN_USER_ON_CALL_SHIFT_IS_REASSIGNED = "User's upcoming on-call shift is reassigned",
}

export default NotificationSettingEventType;
