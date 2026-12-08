import CustomFieldType from "Common/Types/CustomField/CustomFieldType";
import { FORM_FILE_QUESTION_MAX_FILES } from "Common/Types/Form/FormFileAnswer";
import { PluralTemplate } from "Common/Types/Translator";

/*
 * The text of the Forms product's pages: the list of forms, the form
 * builder and its Branding section, the Templates page, the On Submit page,
 * the Share page, the submissions and Duplicate Form.
 *
 * Kept in one module free of React and of the dashboard's UI code, so the
 * pages, the builder and App/Tests/Dashboard/FormsI18n all read these exact
 * strings - the dashboard translates a string by looking up its English text
 * in the seventeen Dashboard locale files, and a string with no entry there
 * silently stays English. Words the dashboard already has ("Name", "Labels",
 * "Delete", ...) are written where they are used, as on every other page.
 *
 * No string here may contain "{{": the lookup would read it as one of its
 * own placeholders. Every string is a whole sentence or a whole name, so a
 * translation never has to be put together from pieces. The one sentence
 * with a value in it, the Multiple Files question type's count, is a plural
 * the builder fills in (getFormQuestionTypeDescription).
 */
export const FormsCopy: {
  // The product.
  productTitle: string;

  // The list of forms.
  listDescription: string;
  listEmpty: string;
  nameDescription: string;
  namePlaceholder: string;
  descriptionDescription: string;
  createsTitle: string;
  createsDescription: string;
  createFormNoTargetPermission: string;
  statusTitle: string;
  statusAccepting: string;
  statusOff: string;

  // The builder.
  builderTitle: string;
  builderDescription: string;
  preview: string;
  saveChanges: string;
  discardChanges: string;
  unsavedChanges: string;
  savedChanges: string;
  editFormDetails: string;
  noDescription: string;
  emptyCanvasTitle: string;
  emptyCanvasDescription: string;
  addQuestionTitle: string;
  addQuestionDescription: string;
  paletteQuestions: string;
  paletteIncidentFields: string;
  paletteAlertFields: string;
  paletteScheduledMaintenanceFields: string;
  paletteCustomFields: string;
  paletteSubmitter: string;
  paletteAdded: string;
  paletteFull: string;
  noCustomFieldsIncident: string;
  noCustomFieldsAlert: string;
  noCustomFieldsScheduledMaintenance: string;
  manageCustomFields: string;
  newQuestionLabel: string;

  // The Branding section, over the builder.
  brandingDescription: string;
  brandingSummaryDefault: string;
  brandingSummaryDefaultLogo: string;
  brandingSummaryDefaultFavicon: string;
  editBranding: string;
  logoDescription: string;
  logoDefault: string;
  logoAltTextDescription: string;
  logoAltTextPlaceholder: string;
  logoAltTextEmpty: string;
  faviconDescription: string;
  faviconDefault: string;
  uploadFavicon: string;

  // A question on the canvas, and its settings.
  dragToReorder: string;
  moveUp: string;
  moveDown: string;
  duplicate: string;
  deleteQuestion: string;
  done: string;
  questionRemoved: string;
  conditionCheckedYes: string;
  conditionUncheckedNo: string;
  conditionSelectValuePlaceholder: string;
  questionLabel: string;
  questionLabelPlaceholder: string;
  helpText: string;
  helpTextPlaceholder: string;
  required: string;
  requiredDescription: string;
  requiredLocked: string;
  requiredHidden: string;
  hiddenDescription: string;
  answerType: string;
  options: string;
  choicesOffered: string;
  choicesOfferedMustChoose: string;
  choicesOfferedSeverity: string;
  choicesOfferedPlaceholder: string;
  linkedTargetFieldNote: string;
  linkedCustomFieldNote: string;
  submitterNote: string;
  questionNote: string;
  issueCustomFieldDeleted: string;
  copiedFromMonitor: string;
  issueNoAllowedOptions: string;
  issueNoOptions: string;
  issueNoLabel: string;
  badgeCustomField: string;
  badgeSubmitter: string;
  inputPlaceholderText: string;
  inputPlaceholderChoose: string;
  inputPlaceholderChooseMany: string;
  inputPlaceholderDate: string;
  inputPlaceholderDateTime: string;
  inputPlaceholderNumber: string;
  inputPlaceholderEmail: string;
  inputPlaceholderRichText: string;
  inputCheckbox: string;

  // The preview.
  previewTitle: string;
  previewDescription: string;
  previewSubmitted: string;
  previewAgain: string;
  previewSkipped: string;
  previewViewport: string;

  // Templates.
  templatesDescription: string;
  templatesEmpty: string;
  templatesFull: string;
  addTemplate: string;
  editTemplate: string;
  templateNameDescription: string;
  templateNamePlaceholder: string;
  defaultTemplateDescription: string;
  templateEditorDescription: string;
  templateQuestionsDescription: string;
  templateAnswersDescription: string;
  templateHiddenAnswerNote: string;
  settingFormDefaultRequired: string;
  settingFormDefaultOptional: string;
  settingFormDefaultHidden: string;
  settingRequired: string;
  settingOptional: string;
  settingHidden: string;
  templatePickerLabel: string;
  templatePickerDescription: string;
  deleteTemplateTitle: string;
  deleteTemplateDescription: string;

  // On Submit.
  targetCardTitle: string;
  targetCardDescription: string;
  changeTargetTitle: string;
  changeTargetToIncident: string;
  changeTargetToScheduledMaintenance: string;
  changeTargetToAlert: string;
  changeTargetFromAlertToIncident: string;
  changeTargetFromAlertToScheduledMaintenance: string;
  changeTargetConfirm: string;
  mappingIncidentTitle: string;
  mappingAlertTitle: string;
  mappingScheduledMaintenanceTitle: string;
  mappingIncidentDescription: string;
  mappingAlertDescription: string;
  mappingScheduledMaintenanceDescription: string;
  editOnSubmitSettings: string;
  mappingFieldColumn: string;
  mappingSourceColumn: string;
  ifLeftEmpty: string;
  alwaysAdded: string;
  notAsked: string;
  notSet: string;
  formNameAsTitle: string;
  defaultTitle: string;
  defaultTitleDescription: string;
  defaultSeverity: string;
  defaultSeverityDescription: string;
  noSeverityWarning: string;
  noAlertSeverityWarning: string;
  severityFromTemplate: string;
  incidentTemplate: string;
  incidentTemplateDescription: string;
  noTemplate: string;
  alwaysMonitors: string;
  alwaysMonitorsDescription: string;
  alwaysLabels: string;
  alwaysLabelsDescription: string;
  alwaysStatusPages: string;
  alwaysStatusPagesDescription: string;
  onCallPolicies: string;
  onCallPoliciesDescription: string;
  alertOnCallPoliciesDescription: string;
  initialState: string;
  initialStateDescription: string;
  usualStartingState: string;
  defaultMonitor: string;
  defaultMonitorDescription: string;
  owners: string;
  ownersDescription: string;
  showOnStatusPages: string;
  showOnStatusPagesDescription: string;
  notifySubscribers: string;
  notifySubscribersDescription: string;
  customFieldsRow: string;
  otherAnswersRow: string;
  otherAnswersIncident: string;
  otherAnswersAlert: string;
  otherAnswersScheduledMaintenance: string;
  statusPagesIncident: string;
  yes: string;
  no: string;
  stepDefaults: string;
  stepAlwaysAttach: string;
  stepOwners: string;
  stepPublishing: string;
  deletedRecord: string;

  // On Submit: follow-ups.
  followUpsCardTitle: string;
  followUpsCardDescription: string;
  followUpsToggle: string;
  followUpsOn: string;
  followUpsOff: string;
  followUpsShowAllRequestsToggle: string;
  followUpsShowAllRequestsOn: string;
  followUpsShowAllRequestsOff: string;

  // A record's page: its follow-up.
  followUpRecordTitle: string;
  followUpRecordDescription: string;
  followUpRecordOff: string;
  followUpSubmittedThrough: string;
  followUpPeopleTitle: string;
  followUpSubmitterBadge: string;
  followUpAddPerson: string;
  followUpAddPersonDescription: string;
  followUpRemovePerson: string;
  followUpRemovePersonTitle: string;
  followUpRemovePersonDescription: string;
  followUpConversationTitle: string;
  followUpNoMessages: string;
  followUpTeamBadge: string;
  followUpReplyLabel: string;
  followUpReplyHelp: string;
  followUpSendReply: string;
  followUpReplySent: string;

  // Share.
  statusCardTitle: string;
  statusCardDescription: string;
  acceptingSubmissions: string;
  acceptingSubmissionsOn: string;
  acceptingSubmissionsOff: string;
  shareLinkTitle: string;
  shareLinkDescription: string;
  copyLink: string;
  resetLink: string;
  resetLinkConfirmation: string;
  /*
   * The same, for a form on custom domains of its own: they name no key,
   * so Reset Link leaves them as they are.
   */
  resetLinkConfirmationWithCustomDomains: string;
  newLinkTitle: string;
  newLinkDescription: string;
  formTurnedOff: string;
  shareLinkNotFound: string;
  formNotFound: string;
  afterSubmittingTitle: string;
  afterSubmittingDescription: string;
  editSuccessMessage: string;
  successMessageTitle: string;
  successMessageDescription: string;
  successMessageEmpty: string;
  accessDescription: string;
  editIpAllowlist: string;
  ipAllowlistTitle: string;
  ipAllowlistDescription: string;
  ipAllowlistEmpty: string;
  ipAllowlistNoAddress: string;
  /*
   * The Share page's More settings, which holds the IP allowlist: what it
   * is set to, folded. Open, the card says what it is.
   */
  moreSettingsSummaryOpen: string;
  moreSettingsSummaryConfigured: string;
  embedAndQrTitle: string;
  embedSnippetTitle: string;
  embedSnippetDescription: string;
  embedHeightLabel: string;
  copyEmbedCode: string;
  qrCodeTitle: string;
  qrCodeDescription: string;
  downloadSvg: string;

  // Submissions.
  submissionsTitle: string;
  submissionsDescription: string;
  allSubmissionsDescription: string;
  submissionsEmpty: string;
  submission: string;
  submittedAt: string;
  submittedBy: string;
  submitterName: string;
  submitterEmail: string;
  anonymous: string;
  created: string;
  createdDeleted: string;
  // A private incident the reader may not see: named, never linked (#9102).
  createdPrivate: string;
  // The same for an alert a privacy rule made private.
  createdPrivateAlert: string;
  viewAnswers: string;
  answersTitle: string;
  noAnswers: string;
  copyAnswers: string;
  exportAnswersCsv: string;
  deleteSubmissionTitle: string;
  deleteSubmissionDescription: string;

  // Duplicating the form.
  duplicateFormNote: string;

  // The picture of a file question on its card.
  inputFile: string;
  inputFiles: string;
} = {
  productTitle: "Forms",

  listDescription:
    "Forms anyone with the link can fill in, without a OneUptime account. Each submission creates an incident, an alert or a maintenance event.",
  listEmpty:
    "No forms yet. Create one, choose its questions, then share its link with the people who should use it.",
  nameDescription:
    "The heading of the form's public page. Unique within the project.",
  namePlaceholder: "Report a Problem",
  descriptionDescription:
    "Shown at the top of the form's public page: what the form is for and what happens after it is sent.",
  createsTitle: "Each Submission Creates",
  createsDescription: "You can change this later on the form's On Submit page.",
  createFormNoTargetPermission:
    "You need permission to create incidents, alerts or maintenance events to create a form.",
  statusTitle: "Status",
  statusAccepting: "Accepting submissions",
  statusOff: "Off",

  builderTitle: "Questions",
  builderDescription:
    "What people are asked when they open the form's link. Drag a question to move it, and select it to edit it.",
  preview: "Preview",
  saveChanges: "Save Changes",
  discardChanges: "Discard Changes",
  unsavedChanges: "Unsaved changes",
  savedChanges: "All changes saved",
  editFormDetails: "Edit Name and Description",
  noDescription: "No description. Add one to tell people what the form is for.",
  emptyCanvasTitle: "This form asks nothing yet",
  emptyCanvasDescription:
    "Add a question from the list. A submission with no answers still creates its incident, alert or event, from the On Submit settings.",
  addQuestionTitle: "Add a Question",
  addQuestionDescription:
    "Questions of your own, fields of what the form creates, and who is submitting.",
  paletteQuestions: "Questions",
  paletteIncidentFields: "Incident Fields",
  paletteAlertFields: "Alert Fields",
  paletteScheduledMaintenanceFields: "Scheduled Maintenance Fields",
  paletteCustomFields: "Custom Fields",
  paletteSubmitter: "Submitter",
  paletteAdded: "Added",
  paletteFull: "This form has as many questions as a form can have.",
  noCustomFieldsIncident:
    "No incident custom fields yet. Create them in Incidents > Settings > Fields & Workflow.",
  noCustomFieldsAlert:
    "No alert custom fields yet. Create them in Alerts > Settings > Templates & Fields.",
  noCustomFieldsScheduledMaintenance:
    "No scheduled maintenance custom fields yet. Create them in Scheduled Maintenance > Settings > Custom Fields.",
  manageCustomFields: "Manage Custom Fields",
  newQuestionLabel: "Untitled question",

  brandingDescription:
    "Your logo at the top of the form's page, and your favicon in the browser tab.",
  brandingSummaryDefault:
    "The form shows the OneUptime logo and favicon until you upload your own.",
  brandingSummaryDefaultLogo:
    "The form shows the OneUptime logo until you upload yours.",
  brandingSummaryDefaultFavicon:
    "The form shows the OneUptime favicon until you upload yours.",
  editBranding: "Edit Branding",
  logoDescription:
    "Shown at the top of the form's page, above its name, in place of the OneUptime logo. A PNG, JPEG, GIF, WebP or SVG image of 512 KB or less.",
  logoDefault: "The OneUptime logo, until you upload yours.",
  logoAltTextDescription:
    "What the logo says, read out by screen readers: usually your organization's name. Leave it empty and screen readers skip the logo.",
  logoAltTextPlaceholder: "Your organization's name",
  logoAltTextEmpty: "None. Screen readers skip the logo.",
  faviconDescription:
    "The icon in the browser tab while the form is open, in place of the OneUptime favicon. A square PNG, SVG or ICO image of 128 KB or less works best.",
  faviconDefault: "The OneUptime favicon, until you upload yours.",
  uploadFavicon: "Upload favicon",

  dragToReorder: "Drag to move this question",
  moveUp: "Move Up",
  moveDown: "Move Down",
  duplicate: "Duplicate",
  deleteQuestion: "Delete Question",
  done: "Done",
  questionRemoved: "Question removed",
  conditionCheckedYes: "Checked (Yes)",
  conditionUncheckedNo: "Unchecked (No)",
  conditionSelectValuePlaceholder: "Choose expected answer",
  questionLabel: "Question",
  questionLabelPlaceholder: "What would you like to ask?",
  helpText: "Help Text",
  helpTextPlaceholder: "Shown under the question. Optional.",
  required: "Required",
  requiredDescription: "The form cannot be submitted without an answer.",
  requiredLocked:
    "Always required: a maintenance event cannot be created without it.",
  requiredHidden: "A hidden question is never required: nobody is asked it.",
  hiddenDescription:
    "Not shown on the form unless the template a submission starts from asks it. Otherwise only that template can answer it.",
  answerType: "Answer Type",
  options: "Options",
  choicesOffered: "Choices Offered",
  choicesOfferedMustChoose:
    "Only the ones you choose are listed on the public form.",
  choicesOfferedSeverity: "Leave it empty to offer every severity.",
  choicesOfferedPlaceholder: "Choose what to offer",
  linkedTargetFieldNote:
    "The answer fills in this field of what the form creates.",
  linkedCustomFieldNote:
    "The answer fills in this custom field. Its type and options come from the custom field.",
  submitterNote:
    "Kept with the submission and named on the private note. Never shown on the incident, alert or event itself.",
  questionNote:
    "The answer is kept with the submission and listed on the private note of what the form creates.",
  issueCustomFieldDeleted:
    "This custom field was deleted, so the question is not asked. Delete the question.",
  copiedFromMonitor:
    "Copied from a monitor custom field: when what this form creates has monitors that agree on a value for it, that value replaces the answer.",
  issueNoAllowedOptions:
    "Choose at least one to offer, or the question is not asked.",
  issueNoOptions: "Add at least one option.",
  issueNoLabel: "Write the question.",
  badgeCustomField: "Custom Field",
  badgeSubmitter: "Submitter",
  inputPlaceholderText: "Short answer",
  inputPlaceholderChoose: "Choose one",
  inputPlaceholderChooseMany: "Choose one or more",
  inputPlaceholderDate: "Pick a date",
  inputPlaceholderDateTime: "Pick a date and time",
  inputPlaceholderNumber: "A number",
  inputPlaceholderEmail: "name@example.com",
  inputPlaceholderRichText: "Long answer, with formatting",
  inputCheckbox: "Checked or not",

  previewTitle: "Preview",
  previewDescription:
    "The form as people see it when they open its link. Nothing you enter here is submitted.",
  previewSubmitted: "Looks good. This is a preview, so nothing was submitted.",
  previewAgain: "Fill It In Again",
  previewSkipped:
    "Some questions are not shown, because they cannot be answered yet. Their cards say why.",
  previewViewport: "Preview viewport",

  templatesDescription:
    "Named sets of answers people can start the form from, so one form covers each case your team reports often. Choosing a template fills the form in, and every answer can still be changed before submitting.",
  templatesEmpty:
    "No templates yet. Add one for each case people report often, such as an outage or planned maintenance.",
  templatesFull: "This form has as many templates as a form can have.",
  addTemplate: "Add Template",
  editTemplate: "Edit Template",
  templateNameDescription:
    "What the form's list of templates shows. Unique within this form.",
  templateNamePlaceholder: "Application Outage",
  defaultTemplateDescription:
    "The form opens with this template filled in. Only one template can be the default.",
  templateEditorDescription:
    "Which questions the form asks when someone starts from this template, and what it fills in.",
  templateQuestionsDescription:
    "Make a question required, optional or hidden for this template. Form default follows the form's own setting.",
  templateAnswersDescription:
    "What the template fills in. Leave a question empty to leave it to the person submitting.",
  templateHiddenAnswerNote:
    "Not asked when someone starts from this template. What you fill in here is used as the answer.",
  settingFormDefaultRequired: "Form default (Required)",
  settingFormDefaultOptional: "Form default (Optional)",
  settingFormDefaultHidden: "Form default (Hidden)",
  settingRequired: "Required",
  settingOptional: "Optional",
  settingHidden: "Hidden",
  templatePickerLabel: "Start From a Template",
  templatePickerDescription:
    "Choose a template to fill in the form. You can change any answer before you submit.",
  deleteTemplateTitle: "Delete Template",
  deleteTemplateDescription:
    "Delete this template? Links that name it open the form without a template. Submissions already made from it are not changed.",

  targetCardTitle: "What Each Submission Creates",
  targetCardDescription:
    "Every submission through this form creates one of these in your project.",
  changeTargetTitle: "Change What Submissions Create",
  changeTargetToIncident:
    "Each submission will declare an incident. Title, description, monitors and labels stay linked; On Submit settings start over.",
  changeTargetToScheduledMaintenance:
    "Each submission will schedule a maintenance event. Title, description, monitors and labels stay linked; On Submit settings start over.",
  /*
   * An alert has its own severities and one monitor, so only the title,
   * the description and the labels keep their link, to or from an alert
   * (convertFormFieldsForTarget): the other linked questions become the
   * form's own.
   */
  changeTargetToAlert:
    "Each submission will create an alert. Title, description and labels stay linked; On Submit settings start over.",
  changeTargetFromAlertToIncident:
    "Each submission will declare an incident. Title, description and labels stay linked; On Submit settings start over.",
  changeTargetFromAlertToScheduledMaintenance:
    "Each submission will schedule a maintenance event. Title, description and labels stay linked; On Submit settings start over.",
  changeTargetConfirm: "Change",
  mappingIncidentTitle: "How a Submission Becomes an Incident",
  mappingAlertTitle: "How a Submission Becomes an Alert",
  mappingScheduledMaintenanceTitle:
    "How a Submission Becomes a Maintenance Event",
  mappingIncidentDescription:
    "Where each field of the new incident comes from: an answer or a setting of this form. The incident template fills the rest.",
  mappingAlertDescription:
    "Each field of the new alert, and where its value comes from: an answer, or a setting of this form.",
  mappingScheduledMaintenanceDescription:
    "Each field of the new maintenance event, and where its value comes from: an answer, or a setting of this form.",
  editOnSubmitSettings: "Edit Settings",
  mappingFieldColumn: "Field",
  mappingSourceColumn: "Comes From",
  ifLeftEmpty: "If it is left empty:",
  alwaysAdded: "Always added:",
  notAsked: "Not asked",
  notSet: "Not set",
  formNameAsTitle: "The form's name",
  defaultTitle: "Default Title",
  defaultTitleDescription:
    "The title when the form does not ask for one, or it is left empty. Without it, the form's name is the title.",
  defaultSeverity: "Severity",
  defaultSeverityDescription:
    "The severity when the form does not ask for one, or it is left empty.",
  noSeverityWarning:
    "No severity: submissions are refused until you choose one here, or an incident template that sets one.",
  noAlertSeverityWarning:
    "No severity: submissions are refused until you choose one here.",
  severityFromTemplate: "The incident template's severity",
  incidentTemplate: "Incident Template",
  incidentTemplateDescription:
    "Incidents are declared from this template, which fills in whatever the answers and these settings leave unset.",
  noTemplate: "No template",
  alwaysMonitors: "Monitors",
  alwaysMonitorsDescription:
    "Attached to every submission, together with any the submitter chooses.",
  alwaysLabels: "Labels",
  alwaysLabelsDescription:
    "Added to every submission, together with any the submitter chooses.",
  alwaysStatusPages: "Status Pages",
  alwaysStatusPagesDescription:
    "The status pages the event belongs to, together with any the submitter chooses.",
  onCallPolicies: "On-Call Policies",
  onCallPoliciesDescription: "Executed for every incident the form declares.",
  alertOnCallPoliciesDescription: "Executed for every alert the form creates.",
  initialState: "Initial State",
  initialStateDescription:
    "Leave empty for the usual starting state. A later state, such as Acknowledged, pages nobody.",
  usualStartingState: "The usual starting state.",
  defaultMonitor: "Monitor",
  defaultMonitorDescription:
    "The alert's monitor when the form does not ask for one, or it is left empty.",
  owners: "Owners",
  ownersDescription: "Own every submission, and are told about it.",
  showOnStatusPages: "Show on Status Pages",
  showOnStatusPagesDescription:
    "Off: the event stays off its status pages until someone on your team shows it. Turn it on only when you trust everyone with the link.",
  notifySubscribers: "Notify Subscribers",
  notifySubscribersDescription:
    "Off: status page subscribers are not told about the event when it is created, starts or ends.",
  customFieldsRow: "Custom Fields",
  otherAnswersRow: "Other Answers",
  otherAnswersIncident:
    "Listed on a private note on the incident, with who submitted it.",
  otherAnswersAlert:
    "Listed on a private note on the alert, with who submitted it.",
  otherAnswersScheduledMaintenance:
    "Listed on a private note on the event, with who submitted it.",
  statusPagesIncident:
    "Never shown on status pages, and subscribers are not told, until someone on your team publishes it.",
  yes: "Yes",
  no: "No",
  stepDefaults: "Defaults",
  stepAlwaysAttach: "Always Attach",
  stepOwners: "Owners",
  stepPublishing: "Publishing",
  deletedRecord: "Deleted",

  followUpsCardTitle: "Follow-Ups",
  followUpsCardDescription:
    "Let the people who submit the form follow what they sent, write to your team and add others.",
  followUpsToggle: "Follow-Ups",
  followUpsOn:
    "Submitters are emailed a private link to what they sent, and are told whenever its state changes. Your team replies from the record's page.",
  followUpsOff:
    "Nothing is sent to the people who submit the form, and nobody can follow what they sent.",
  followUpsShowAllRequestsToggle: "Let signed-in visitors see all requests",
  followUpsShowAllRequestsOn:
    "Signed-in visitors on this form, or on a private status page showing it, can view and reply to all requests submitted to this form, not only the ones they follow.",
  followUpsShowAllRequestsOff:
    "Signed-in visitors only see requests they submitted or were added to. Turn this on for a shared team or client portal so colleagues do not file duplicate requests.",

  followUpRecordTitle: "Follow-Ups",
  followUpRecordDescription:
    "The people following this form request are emailed every reply, and whenever its state changes. What they write arrives here and as a private note.",
  followUpRecordOff:
    "Follow-ups are off for this form, so nobody is emailed and nobody can write. Turn them on in the form's On Submit page.",
  followUpSubmittedThrough: "Submitted Through",
  followUpPeopleTitle: "People Following",
  followUpSubmitterBadge: "Submitted It",
  followUpAddPerson: "Add Person",
  followUpAddPersonDescription:
    "They are emailed a private link to this request, and every reply after.",
  followUpRemovePerson: "Remove",
  followUpRemovePersonTitle: "Remove This Person?",
  followUpRemovePersonDescription:
    "They get no more emails about this request, and their link stops working.",
  followUpConversationTitle: "Conversation",
  followUpNoMessages: "No messages yet.",
  followUpTeamBadge: "Team",
  followUpReplyLabel: "Reply",
  followUpReplyHelp:
    "Emailed to everybody following this request, and kept as your private note on this record.",
  followUpSendReply: "Send Reply",
  followUpReplySent: "Reply sent",

  statusCardTitle: "Status",
  statusCardDescription:
    "Turn the form off to stop submissions without deleting it. Its link then shows a not-available message.",
  acceptingSubmissions: "Accepting Submissions",
  acceptingSubmissionsOn:
    "The form's link works, and submissions are accepted.",
  acceptingSubmissionsOff:
    "The form's link shows a not-available message. Nothing can be submitted.",
  shareLinkTitle: "Share Link",
  shareLinkDescription:
    "Anyone with this link can open the form and submit it, without a OneUptime account. Share it where the people who should use it will find it.",
  copyLink: "Copy Link",
  resetLink: "Reset Link",
  resetLinkConfirmation:
    "The form gets a new link, and the current one stops working at once. Everybody you shared it with sees a 'not available' message until you send them the new one.",
  resetLinkConfirmationWithCustomDomains:
    "The form gets a new link, and the current one stops working at once. Everybody you shared it with sees a 'not available' message until you send them the new one. Its custom domains are not affected.",
  newLinkTitle: "New Link",
  newLinkDescription:
    "The form has a new link, shown on the Share Link card. The old link no longer works.",
  /*
   * Under every address the form answers at - its link and its custom
   * domains alike, which show the same message while it is off.
   */
  formTurnedOff:
    "This form is turned off, so people who open it see a 'not available' message.",
  shareLinkNotFound:
    "This form's link could not be loaded. The form may have been deleted.",
  formNotFound: "This form could not be loaded. It may have been deleted.",
  afterSubmittingTitle: "After Submitting",
  afterSubmittingDescription:
    "What people see once they submit the form, together with the number of what it created.",
  editSuccessMessage: "Edit Message",
  successMessageTitle: "Thank-You Message",
  successMessageDescription:
    "Shown after the form is submitted. Use it to say what happens next.",
  successMessageEmpty: "The standard thank-you message",
  accessDescription:
    "Limit the form to your own networks: only requests from these IP addresses can open and submit it.",
  editIpAllowlist: "Edit IP Allowlist",
  ipAllowlistTitle: "IP Allowlist",
  ipAllowlistDescription:
    "One IP address or IPv4 CIDR range per line, such as 203.0.113.7, 2001:db8::1 or 10.0.0.0/8. IPv6 ranges are not supported. Leave it empty to allow every network.",
  ipAllowlistEmpty: "Any network",
  ipAllowlistNoAddress:
    "The list holds no address, so no network can open the form.",
  moreSettingsSummaryOpen: "Every IP address can open this form.",
  moreSettingsSummaryConfigured:
    "Only the IP addresses on the allowlist can open this form.",
  embedAndQrTitle: "Embed & QR Code",
  embedSnippetTitle: "Embed on your site",
  embedSnippetDescription:
    "Paste this snippet into an HTML page to embed this form directly.",
  embedHeightLabel: "Height (px)",
  copyEmbedCode: "Copy embed code",
  qrCodeTitle: "QR Code",
  qrCodeDescription:
    "Scan with a phone camera to open the form, or download the vector graphic.",
  downloadSvg: "Download SVG",

  submissionsTitle: "Submissions",
  submissionsDescription:
    "Every submission made through this form, newest first, with what it created.",
  allSubmissionsDescription:
    "Every submission made through your forms, newest first, with what it created.",
  submissionsEmpty: "Nothing has been submitted yet.",
  submission: "Submission",
  submittedAt: "Submitted At",
  submittedBy: "Submitted By",
  submitterName: "Submitter Name",
  submitterEmail: "Submitter Email",
  anonymous: "Anonymous",
  created: "Created",
  createdDeleted: "Deleted since",
  createdPrivate: "Private Incident",
  createdPrivateAlert: "Private Alert",
  viewAnswers: "View Answers",
  answersTitle: "Answers",
  noAnswers: "This submission has no answers.",
  copyAnswers: "Copy answers",
  exportAnswersCsv: "Export Answers (CSV)",
  deleteSubmissionTitle: "Delete Submission",
  deleteSubmissionDescription:
    "Its answers and the submitter's name and email are removed. What it created, and its private note, are kept.",

  /*
   * A custom domain shows one form, so the copy gets none of this form's:
   * "everything this form has" promised them. At most 150 characters, as
   * every dialog description (ShortDescriptionsGuard).
   */
  duplicateFormNote:
    "The copy has everything but this form's custom domains, and a link of its own. It starts turned off: turn it on from its Share page when ready.",

  // The picture of a file question on its card.
  inputFile: "Drop a file here or choose one",
  inputFiles: "Drop files here or choose them",
};

/*
 * What the builder's list of question types says a type takes: a sentence,
 * or - for a type that takes a number of things - a plural whose {{count}}
 * is that number (getFormQuestionTypeDescription).
 */
export type FormQuestionTypeDescription = string | PluralTemplate;

export interface FormQuestionTypeText {
  title: string;
  description: FormQuestionTypeDescription;
}

// How each kind of question of the form's own is named in the builder.
export const FORM_QUESTION_TYPE_TEXT: Record<
  CustomFieldType,
  FormQuestionTypeText
> = {
  [CustomFieldType.Text]: {
    title: "Short Answer",
    description: "One line of text.",
  },
  [CustomFieldType.LongText]: {
    title: "Paragraph",
    description: "Several lines of text.",
  },
  [CustomFieldType.Markdown]: {
    title: "Rich Text",
    description: "Text with formatting and links.",
  },
  [CustomFieldType.Number]: {
    title: "Number",
    description: "A number.",
  },
  [CustomFieldType.Dropdown]: {
    title: "Dropdown",
    description: "One choice from a list.",
  },
  [CustomFieldType.MultiSelectDropdown]: {
    title: "Multi-Select",
    description: "Any number of choices from a list.",
  },
  [CustomFieldType.Boolean]: {
    title: "Checkbox",
    description: "A box to tick, such as a confirmation.",
  },
  [CustomFieldType.Date]: {
    title: "Date",
    description: "A day.",
  },
  [CustomFieldType.DateTime]: {
    title: "Date and Time",
    description: "A day and a time.",
  },
  [CustomFieldType.File]: {
    title: "File",
    description: "One file, such as a screenshot or a signed document.",
  },
  /*
   * How many files every Multiple Files question takes is the plural's
   * count (FORM_FILE_QUESTION_MAX_FILES). Written into the words, "Up to 10
   * files" would go on saying 10 the day that number changed, beside a
   * picker saying its own (#8039), as the picker's hint once did (#7421).
   */
  [CustomFieldType.MultipleFiles]: {
    title: "Multiple Files",
    description: {
      one: "One file, such as a screenshot or a log.",
      other: "Up to {{count}} files, such as screenshots and logs.",
    },
  },
};

export interface GetFormQuestionTypeDescriptionData {
  type: CustomFieldType;
  // A sentence in the reader's language (the page's lookup).
  translateText: (text: string) => string;
  // A plural in the reader's language, its count in the reader's digits.
  translatePlural: (template: PluralTemplate, count: number) => string;
  /*
   * How many files a Multiple Files question takes: every such question's
   * (FORM_FILE_QUESTION_MAX_FILES) unless said.
   */
  maxFiles?: number | undefined;
}

/*
 * What the list of question types says a type takes, in the reader's
 * words: its sentence looked up, or its plural filled with its count.
 */
export const getFormQuestionTypeDescription: (
  data: GetFormQuestionTypeDescriptionData,
) => string = (data: GetFormQuestionTypeDescriptionData): string => {
  const description: FormQuestionTypeDescription =
    FORM_QUESTION_TYPE_TEXT[data.type].description;

  if (typeof description === "string") {
    return data.translateText(description);
  }

  return data.translatePlural(
    description,
    data.maxFiles ?? FORM_FILE_QUESTION_MAX_FILES,
  );
};

export default FormsCopy;
