enum ComponentID {
  Webhook = "webhook",
  IncomingEmail = "incoming-email",
  // Huntress incident reports, as signed webhooks (Components/Huntress).
  HuntressIncidentReport = "huntress-incident-report",
  Log = "log",
  SlackSendMessageToChannel = "slack-send-message-to-channel",
  MicrosoftTeamsSendMessageToChannel = "microsoft-teams-send-message-to-channel",
  DiscordSendMessageToChannel = "discord-send-message-to-channel",
  TelegramSendMessageToChat = "telegram-send-message-to-chat",
  IRCSendMessageToChannel = "irc-send-message-to-channel",
  MattermostSendMessageToChannel = "mattermost-send-message-to-channel",
  Schedule = "schedule",
  JavaScriptCode = "javascript",
  // Run Custom JavaScript and an If / Else on what it returned, in one step.
  JavaScriptCheck = "javascript-check",
  Manual = "manual",
  JsonToText = "json-to-text",
  TextToJson = "text-to-json",
  MergeJson = "merge-json",
  ApiGet = "api-get",
  // One item by an ID from an earlier step, placed in the address safely.
  ApiGetById = "api-get-by-id",
  ApiPut = "api-put",
  ApiPost = "api-post",
  ApiDelete = "api-delete",
  ApiPatch = "api-patch",
  SendEmail = "send-email",
  IfElse = "if-else",
  Switch = "switch",
  TransformData = "transform-data",
  ForEach = "for-each",
  WorkflowRun = "workflow-run",
  RunbookRun = "runbook-run",
  Sleep = "sleep",
  // Human-in-the-loop approval gate integrated with the Unified Approval Inbox.
  RequestApproval = "request-approval",
  // Post-action production health verification using canary scoring and live telemetry.
  VerifyProductionHealth = "verify-production-health",
  /*
   * The pictures a record's Markdown shows, with their bytes, ready to attach
   * to an email (Components/MarkdownFiles, #11256).
   */
  GetFilesFromMarkdown = "get-files-from-markdown",
  /*
   * The files a record holds - its File custom fields, a note's or a
   * postmortem's attachments - with their bytes, ready to attach to an
   * email (Components/RecordAttachments, #11477).
   */
  GetAttachmentsFromRecord = "get-attachments-from-record",
  AIGenerateText = "ai-generate-text",
  OpenStackProposeFix = "openstack-propose-fix",
  /*
   * Open, acknowledge or resolve an incident or an alert for a problem in
   * another tool, or note on it, by that tool's ID (Components/FromAnotherTool).
   */
  IncidentFromAnotherTool = "incident-from-another-tool",
  AlertFromAnotherTool = "alert-from-another-tool",
  // Acknowledge, close or message a Zabbix problem (Components/Zabbix).
  ZabbixUpdateProblem = "zabbix-update-problem",
  // The Page steps (Components/OnCall).
  PageUsers = "page-users",
  PageTeam = "page-team",
  PageOnCall = "page-on-call",
  PageOnCallPolicy = "page-on-call-policy",
}

export default ComponentID;
