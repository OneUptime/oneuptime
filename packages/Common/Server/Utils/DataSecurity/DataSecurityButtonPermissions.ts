import DataSecurityAiProposal from "../../../Models/DatabaseModels/DataSecurityAiProposal";
import DataStoreFinding from "../../../Models/DatabaseModels/DataStoreFinding";
import Permission from "../../../Types/Permission";

/*
 * WHO MAY PRESS EACH OF DATA SECURITY'S BUTTONS (#10378): the route's
 * permission list, and Ask AI's action's - the toolbox asks for them
 * before it runs one (AIToolbox.refuseByGates), so both refuse the same
 * people (DataSecurityButtons says what each button does).
 *
 * In a file of its own that imports nothing of the server, and that is
 * load-bearing: Ask AI's Data Security actions write these lists into
 * their definitions as their modules load, and DataSecurityButtons, where
 * they were declared, reads the services. An action's module loaded while
 * DataSecurityButtons was still loading - with DataSecurityButtons loaded
 * first - took its list as undefined, and the toolbox's permission check
 * then threw on the action for a project member, for the life of the
 * process (#11566). Read from here, they are whole in any load order.
 * DataSecurityButtons still exports them.
 */

// Reads Data Security: the Overview, compliance, which response actions a store can take.
export const DATA_SECURITY_READ_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
  Permission.ReadDataStore,
];

// Changes a store: Scan Now, Check Now, a response action.
export const DATA_SECURITY_OPERATE_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.EditDataStore,
];

/*
 * Who may make a scrub rule of any signal - a log or trace scrub rule, or
 * the metric pipeline rule that redacts a metric's attribute; the rule
 * itself is made with the person's own permissions, so a log rule still
 * needs the log permission, a trace rule the trace one and a metric rule
 * the metric pipeline rule one.
 */
export const DATA_SECURITY_SCRUB_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.CreateProjectLogScrubRule,
  Permission.CreateProjectTraceScrubRule,
  Permission.CreateProjectMetricPipelineRule,
];

// Changes an issue: Fix with AI, and its fix plan.
export const DATA_SECURITY_ISSUE_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.EditDataSecurityIssue,
];

/*
 * Who may press on a proposal of OneUptime AI's (#10364): who may read it,
 * the issue's readers. Each press then takes the change's own permission
 * (DataSecurityAiProposals), so a reader who may make no change is refused
 * with what it takes.
 */
export const DATA_SECURITY_AI_PROPOSAL_PERMISSIONS: Array<Permission> = [
  ...new DataSecurityAiProposal().readRecordPermissions,
];

/*
 * Who may apply a decision to the findings like one (#10372): who may
 * change findings. Each finding is then read and changed with the
 * person's own permissions, store by store.
 */
export const DATA_SECURITY_APPLY_TO_SIMILAR_PERMISSIONS: Array<Permission> = [
  ...new DataStoreFinding().updateRecordPermissions,
];
