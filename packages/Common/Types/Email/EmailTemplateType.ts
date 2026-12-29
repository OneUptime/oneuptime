enum EmailTemplateType {
  BlankTemplate = "BlankTemplate.hbs",
  ForgotPassword = "ForgotPassword.hbs",
  /*
   * The first password of an account a master admin created: a link to set
   * it (Types/Accounts/SetPasswordLink).
   */
  SetPassword = "SetPassword.hbs",
  // An account's sign-in link (Types/Accounts/MagicLink).
  MagicLink = "MagicLink.hbs",
  ProbeOffline = "ProbeOffline.hbs",
  SignupWelcomeEmail = "SignupWelcomeEmail.hbs",
  // The welcome of an account that is ready at sign-up (self-hosted): nothing to verify.
  SignupAccountReadyEmail = "SignupAccountReadyEmail.hbs",
  CompleteRegistration = "CompleteRegistration.hbs",
  /*
   * A sign-up named an address that already has an account (#9816): the
   * address's owner is told, and the page that signed up is not.
   */
  AccountAlreadyExists = "AccountAlreadyExists.hbs",
  /*
   * A person's own change of address, to the new address (#9821): a link to
   * confirm a free one, or word that one another account has cannot be used.
   */
  ConfirmEmailChange = "ConfirmEmailChange.hbs",
  EmailChangeAddressTaken = "EmailChangeAddressTaken.hbs",
  /*
   * An account's address changed, however it changed (#9907): to the
   * address it had, in the account's own language
   * (Types/Accounts/EmailAddressChangedEmail).
   */
  EmailAddressChanged = "EmailAddressChanged.hbs",
  ConfirmProjectSsoSignIn = "ConfirmProjectSsoSignIn.hbs",
  /*
   * The SSO sign-in links of the organizations an account belongs to, asked
   * for on "Sign in with SSO" (#9987, Types/Accounts/SsoSignInLinks), in the
   * account's own language.
   */
  SsoSignInLinks = "SsoSignInLinks.hbs",
  ProbeConnectionStatusChange = "ProbeConnectionStatusChange.hbs",
  /*
   * A custom probe a major release or more behind the OneUptime it reports
   * to, told once to its owners (#9977, Server/Utils/Probe/
   * ProbeMajorReleaseNotice).
   */
  ProbeMajorReleaseBehind = "ProbeMajorReleaseBehind.hbs",
  // A cloud budget passed an early threshold (#11008).
  CloudBudgetThresholdPassed = "CloudBudgetThresholdPassed.hbs",
  /*
   * An XCP-ng connection's Xen Orchestra API token expires soon, told to
   * the owners of the pools it reads (#11316, Server/Utils/XcpNg/
   * XcpNgApiTokenExpiryNotice).
   */
  XcpNgApiTokenExpiring = "XcpNgApiTokenExpiring.hbs",
  AIAgentConnectionStatusChange = "AIAgentConnectionStatusChange.hbs",
  /*
   * A Runner went offline, or is back (#12963; Workers
   * Runner:UpdateLiveStatus, Server/Utils/Runner/RunnerConnectionNotification).
   */
  RunnerConnectionStatusChange = "RunnerConnectionStatusChange.hbs",
  // A workflow started failing, or works again (#14848).
  WorkflowFailing = "WorkflowFailing.hbs",
  AIAgentOwnerAdded = "AIAgentOwnerAdded.hbs",
  ConfirmStatusPageSubscription = "ConfirmStatusPageSubscription.hbs",
  EmailVerified = "EmailVerified.hbs",
  PasswordChanged = "PasswordChanged.hbs",
  TwoFactorBackupCodeUsed = "TwoFactorBackupCodeUsed.hbs",
  TwoFactorBackupCodesRegenerated = "TwoFactorBackupCodesRegenerated.hbs",
  TwoFactorBackupCodesCreated = "TwoFactorBackupCodesCreated.hbs",
  TwoFactorWrongCodes = "TwoFactorWrongCodes.hbs",
  /*
   * A session of a person's account was signed out after too many wrong
   * attempts to confirm it was them (#10218, Server/Utils/Reauthentication/
   * SignedOutEmail), in their own language.
   */
  ReauthenticationSignedOut = "ReauthenticationSignedOut.hbs",
  /*
   * Somebody signed in to a person's account with nothing but its password,
   * from a device or a country it has not been used from lately (#14905), in
   * their own language.
   */
  NewSignIn = "NewSignIn.hbs",
  /*
   * A person's password, passkeys and second steps were cleared by a server
   * admin or an owner of their projects (#9818, #9820,
   * Types/SSO/SignInSettingsClearedEmail), in their own language.
   */
  SignInSettingsCleared = "SignInSettingsCleared.hbs",
  ProbeOwnerAdded = "ProbeOwnerAdded.hbs",
  // Made an owner of a table, a pipeline or a data store (#9681).
  DataAssetOwnerAdded = "DataAssetOwnerAdded.hbs",
  DataPipelineOwnerAdded = "DataPipelineOwnerAdded.hbs",
  DataStoreOwnerAdded = "DataStoreOwnerAdded.hbs",
  /*
   * Made an owner of a service, a piece of infrastructure, a dashboard, a
   * workflow, a runbook or an on-call policy, schedule or incoming call
   * policy (#9700): one template, named by the kind of record it is about.
   */
  ResourceOwnerAdded = "ResourceOwnerAdded.hbs",
  InviteMember = "InviteMember.hbs",
  EmailChanged = "EmailChanged.hbs",
  SubscribedToStatusPage = "SubscribedToStatusPage.hbs",
  SubscriberAnnouncementCreated = "SubscriberAnnouncementCreated.hbs",
  SubscriberAnnouncementUpdated = "SubscriberAnnouncementUpdated.hbs",
  SubscriberIncidentCreated = "SubscriberIncidentCreated.hbs",
  SubscriberIncidentPostmortemCreated = "SubscriberIncidentPostmortemCreated.hbs",
  StatusPageSubscriberReport = "StatusPageSubscriberReport.hbs",
  SubscriberIncidentNoteCreated = "SubscriberIncidentNoteCreated.hbs",
  SubscriberIncidentNoteUpdated = "SubscriberIncidentNoteUpdated.hbs",
  SubscriberIncidentStateChanged = "SubscriberIncidentStateChanged.hbs",
  SubscriberScheduledMaintenanceEventCreated = "SubscriberScheduledMaintenanceEventCreated.hbs",
  ManageExistingStatusPageSubscriberSubscription = "ManageExistingStatusPageSubscriberSubscription.hbs",
  SubscriberScheduledMaintenanceEventStateChanged = "SubscriberScheduledMaintenanceEventStateChanged.hbs",
  StatusPageForgotPassword = "StatusPageForgotPassword.hbs",
  // A private user's sign-in link (Types/StatusPage/StatusPageMagicLink).
  StatusPageMagicLink = "StatusPageMagicLink.hbs",
  StatusPagePasswordChanged = "StatusPagePasswordChanged.hbs",
  /*
   * A private user's address changed (#10156): to the address they had, in
   * the status page's branding and language
   * (Types/StatusPage/PrivateUserEmailAddressChangedEmail).
   */
  StatusPagePrivateUserEmailAddressChanged = "StatusPagePrivateUserEmailAddressChanged.hbs",
  StatusPageWelcomeEmail = "StatusPageWelcomeEmail.hbs",
  /*
   * A private user of a dashboard's public link (#10250), or a form's: the
   * invitation that sets their first password, a password reset link, and
   * word that their password was changed. Named for the resource only, so
   * one template serves every kind (Server/Services/PrivateUserServiceBase).
   */
  PrivateUserInvitation = "PrivateUserInvitation.hbs",
  PrivateUserForgotPassword = "PrivateUserForgotPassword.hbs",
  PrivateUserPasswordChanged = "PrivateUserPasswordChanged.hbs",
  /*
   * A form's follow-ups (Server/Utils/Form/FormFollowUp): to the person who
   * submitted, their link to what they sent; to somebody added, their link
   * and who added them; and to everybody following, a new message.
   */
  FormFollowUpStarted = "FormFollowUpStarted.hbs",
  FormFollowUpPersonAdded = "FormFollowUpPersonAdded.hbs",
  FormFollowUpMessage = "FormFollowUpMessage.hbs",
  FormFollowUpStateChanged = "FormFollowUpStateChanged.hbs",
  SubscriberScheduledMaintenanceEventNoteCreated = "SubscriberScheduledMaintenanceEventNoteCreated.hbs",
  SubscriberScheduledMaintenanceEventNoteUpdated = "SubscriberScheduledMaintenanceEventNoteUpdated.hbs",
  SMTPTest = "SMTPTest.hbs",
  MonitorOwnerAdded = "MonitorOwnerAdded.hbs",
  MonitorOwnerResourceCreated = "MonitorOwnerResourceCreated.hbs",
  MonitorProbesStatus = "MonitorProbesStatus.hbs",
  MonitorsAffectedByProbeStatus = "MonitorsAffectedByProbeStatus.hbs",
  MonitorOwnerStatusChanged = "MonitorOwnerStatusChanged.hbs",

  SloOwnerStatusChanged = "SloOwnerStatusChanged.hbs",

  IncidentOwnerAdded = "IncidentOwnerAdded.hbs",
  IncidentOwnerStateChanged = "IncidentOwnerStateChanged.hbs",
  IncidentOwnerNotePosted = "IncidentOwnerNotePosted.hbs",
  IncidentOwnerResourceCreated = "IncidentOwnerResourceCreated.hbs",
  IncidentMemberAdded = "IncidentMemberAdded.hbs",
  IncidentOwnerUnresolvedReminder = "IncidentOwnerUnresolvedReminder.hbs",
  IncidentOwnerSlaBreached = "IncidentOwnerSlaBreached.hbs",

  AlertOwnerAdded = "AlertOwnerAdded.hbs",
  AlertOwnerStateChanged = "AlertOwnerStateChanged.hbs",
  AlertOwnerNotePosted = "AlertOwnerNotePosted.hbs",
  AlertOwnerResourceCreated = "AlertOwnerResourceCreated.hbs",
  AlertOwnerUnresolvedReminder = "AlertOwnerUnresolvedReminder.hbs",

  AlertEpisodeOwnerAdded = "AlertEpisodeOwnerAdded.hbs",
  AlertEpisodeOwnerStateChanged = "AlertEpisodeOwnerStateChanged.hbs",
  AlertEpisodeOwnerNotePosted = "AlertEpisodeOwnerNotePosted.hbs",
  AlertEpisodeOwnerResourceCreated = "AlertEpisodeOwnerResourceCreated.hbs",
  AlertEpisodeOwnerAlertAdded = "AlertEpisodeOwnerAlertAdded.hbs",

  IncidentEpisodeOwnerAdded = "IncidentEpisodeOwnerAdded.hbs",
  IncidentEpisodeOwnerStateChanged = "IncidentEpisodeOwnerStateChanged.hbs",
  IncidentEpisodeOwnerNotePosted = "IncidentEpisodeOwnerNotePosted.hbs",
  IncidentEpisodeOwnerResourceCreated = "IncidentEpisodeOwnerResourceCreated.hbs",
  IncidentEpisodeOwnerIncidentAdded = "IncidentEpisodeOwnerIncidentAdded.hbs",

  SubscriberEpisodeCreated = "SubscriberEpisodeCreated.hbs",
  SubscriberEpisodeStateChanged = "SubscriberEpisodeStateChanged.hbs",
  SubscriberEpisodeNoteCreated = "SubscriberEpisodeNoteCreated.hbs",
  SubscriberEpisodeNoteUpdated = "SubscriberEpisodeNoteUpdated.hbs",

  ScheduledMaintenanceOwnerNotePosted = "ScheduledMaintenanceOwnerNotePosted.hbs",
  ScheduledMaintenanceOwnerAdded = "ScheduledMaintenanceOwnerAdded.hbs",
  ScheduledMaintenanceOwnerStateChanged = "ScheduledMaintenanceOwnerStateChanged.hbs",
  ScheduledMaintenanceOwnerResourceCreated = "ScheduledMaintenanceOwnerResourceCreated.hbs",
  ScheduledMaintenanceOwnerUnresolvedReminder = "ScheduledMaintenanceOwnerUnresolvedReminder.hbs",
  StatusPageOwnerResourceCreated = "StatusPageOwnerResourceCreated.hbs",
  StatusPageOwnerAdded = "StatusPageOwnerAdded.hbs",
  StatusPageOwnerAnnouncementPosted = "StatusPageOwnerAnnouncementPosted.hbs",
  SimpleMessage = "SimpleMessage.hbs",
  VerificationCode = "VerificationCode.hbs",
  AcknowledgeIncident = "AcknowledgeIncident.hbs",
  AcknowledgeAlert = "AcknowledgeAlert.hbs",
  AcknowledgeAlertEpisode = "AcknowledgeAlertEpisode.hbs",
  AcknowledgeIncidentEpisode = "AcknowledgeIncidentEpisode.hbs",
  // A test page (Types/OnCallDutyPolicy/OnCallTestPage): TEST first, and Acknowledge.
  OnCallTestPage = "OnCallTestPage.hbs",

  UserAddedToOnCallPolicy = "UserAddedToOnCallPolicy.hbs",
  UserRemovedFromOnCallPolicy = "UserRemovedFromOnCallPolicy.hbs",
  UserCurrentlyOnOnCallRoster = "UserCurrentlyOnOnCallRoster.hbs",
  UserNextOnOnCallRoster = "UserNextOnOnCallRoster.hbs",
  UserNoLongerActiveOnOnCallRoster = "UserNoLongerActiveOnOnCallRoster.hbs",
  UserOnCallShiftReminder = "UserOnCallShiftReminder.hbs",
  UserOnCallShiftReassigned = "UserOnCallShiftReassigned.hbs",

  IncomingCallPolicyOwnerMissedCall = "IncomingCallPolicyOwnerMissedCall.hbs",

  // Security cases (Server/Utils/SecurityCase/SecurityCaseNotifications.ts).
  SecurityCaseOpened = "SecurityCaseOpened.hbs",
  SecurityCaseAssigned = "SecurityCaseAssigned.hbs",
  SecurityPlaybookApprovalRequested = "SecurityPlaybookApprovalRequested.hbs",
  SecurityCaseTargetDue = "SecurityCaseTargetDue.hbs",
  SecurityCaseTaskAssigned = "SecurityCaseTaskAssigned.hbs",
  SecurityCaseStepRegressed = "SecurityCaseStepRegressed.hbs",
  SecurityCaseAiHandedOff = "SecurityCaseAiHandedOff.hbs",
  // A scheduled hunt found security events (SecurityHuntNotifications).
  SecurityHuntFound = "SecurityHuntFound.hbs",

  // Public note approval (Server/Utils/Notes/PublicNoteApprovalNotifications.ts).
  PublicNoteApprovalRequested = "PublicNoteApprovalRequested.hbs",
  PublicNoteApprovalDecided = "PublicNoteApprovalDecided.hbs",

  ProjectSubscriptionOverdue = "ProjectSubscriptionOverdue.hbs",
  Invoice = "Invoice.hbs",
  /*
   * Automatic billing guardrail alert sent when a project's metered telemetry
   * spend crosses a monthly milestone or spikes sharply day-over-day
   * (ee/Server/Billing/TelemetrySpendAlertService.ts).
   */
  TelemetrySpendAlert = "TelemetrySpendAlert.hbs",

  RedisHealthWarning = "RedisHealthWarning.hbs",
  PostgresHealthWarning = "PostgresHealthWarning.hbs",
  /*
   * The server is near one of its limits - Valkey memory, background jobs,
   * PostgreSQL connections, a global probe's monitors - with the setting
   * that gives it more room (Workers' EvaluateInstanceCapacity), to its
   * master admins, on every edition.
   */
  InstanceCapacityWarning = "InstanceCapacityWarning.hbs",
  /*
   * Browsers refuse the certificate people get at the server's address, or
   * it expires within two weeks, whoever ends TLS (Workers'
   * EvaluateServedCertificate, #12970), to its master admins.
   */
  ServedCertificateWarning = "ServedCertificateWarning.hbs",
  // A backup or a restore of the instance failed (Enterprise, ee/Server/Backup).
  BackupFailed = "BackupFailed.hbs",
  AuditLogExportFailed = "AuditLogExportFailed.hbs",

  EnterpriseLicenseUserLimitBreach = "EnterpriseLicenseUserLimitBreach.hbs",
  EnterpriseLicenseExpiryReminder = "EnterpriseLicenseExpiryReminder.hbs",
  /*
   * To the people at an Enterprise license's customer, from OneUptime Cloud
   * (ee/Server/LicenseServer/CustomerAccess, #13779): their new license and
   * the link to its page, its renewal, and a link to the page they asked for.
   */
  EnterpriseLicenseReady = "EnterpriseLicenseReady.hbs",
  EnterpriseLicenseRenewed = "EnterpriseLicenseRenewed.hbs",
  EnterpriseLicensePageLink = "EnterpriseLicensePageLink.hbs",

  /*
   * A published OneUptime security advisory affects the version this
   * self-hosted installation runs (Workers/Jobs/InstanceUpdate): once per
   * advisory, to its master admins and admin notification email.
   */
  SecurityAdvisoryAffectsInstallation = "SecurityAdvisoryAffectsInstallation.hbs",

  NotificationRollup = "NotificationRollup.hbs",

  // The marketing site's Resellers page form (Home/Utils/ResellerInquiry.ts).
  ResellerInquiry = "ResellerInquiry.hbs",

  /*
   * What a person wrote in Give Feedback, to the team that reads it, the
   * person copied (Server/Utils/ProductFeedback/GiveFeedbackEmail.ts).
   */
  GiveFeedback = "GiveFeedback.hbs",

  /*
   * A scheduled cloud cost report (#11009): what the clouds cost in its
   * period, with its figures as a CSV (Server/Utils/CloudCost/
   * CloudCostReportSender.ts).
   */
  CloudCostReport = "CloudCostReport.hbs",
}

export default EmailTemplateType;
