import IconProp from "../Icon/IconProp";
import SecurityEventConnectorProvider from "../SecurityEvent/Connectors/SecurityEventConnectorProvider";
import { SecurityEntityType } from "../SecurityCase/SecurityEntity";

/*
 * What a playbook step can do. Each action is one verb an analyst would
 * otherwise do by hand on a case: change the case, look something up, tell
 * somebody, escalate it, contain a threat through a connected product, or
 * hand the case to something else - or, for the run itself, stop it there.
 */
export enum SecurityPlaybookActionType {
  // Case
  AssignCase = "Assign Case",
  SetCasePriority = "Set Case Priority",
  SetCaseStatus = "Set Case Status",
  AddCaseNote = "Add Case Note",
  AddCaseLabels = "Add Case Labels",
  AddCaseTasks = "Add Case Tasks",

  // Investigate
  CheckThreatIntel = "Check Threat Intel",
  LookUpEntityActivity = "Look Up Entity Activity",
  PreserveEvidence = "Preserve Evidence",

  // Notify
  EmailPeople = "Email People",
  NotifyDataStoreOwners = "Notify Data Store Owners",
  PostToSlack = "Post to Slack",
  PostToMicrosoftTeams = "Post to Microsoft Teams",
  PostStatusPageAnnouncement = "Post Status Page Announcement",

  // Escalate
  PageOnCall = "Page On-Call",
  DeclareIncident = "Declare Incident",

  // Contain
  SuspendOktaUser = "Suspend Okta User",
  EndOktaSessions = "End Okta Sessions",
  ContainCrowdStrikeHost = "Contain CrowdStrike Host",
  IsolateDefenderDevice = "Isolate Defender Device",
  QuarantineNeuVectorWorkload = "Quarantine NeuVector Workload",
  DisableEntraIdUser = "Disable Entra ID User",
  SignOutEntraIdUser = "Sign Out Entra ID User",
  SuspendGoogleWorkspaceUser = "Suspend Google Workspace User",
  SignOutGoogleWorkspaceUser = "Sign Out Google Workspace User",
  UnsuspendOktaUser = "Unsuspend Okta User",
  LiftCrowdStrikeContainment = "Lift CrowdStrike Containment",
  ReleaseDefenderDevice = "Release Defender Device",
  UnquarantineNeuVectorWorkload = "Unquarantine NeuVector Workload",
  EnableEntraIdUser = "Enable Entra ID User",
  UnsuspendGoogleWorkspaceUser = "Unsuspend Google Workspace User",
  BlockDataStorePublicAccess = "Block Data Store Public Access",
  RevokeDataStoreSharing = "Revoke Data Store Sharing",
  BlockAddress = "Block Address",
  LiftAddressBlock = "Lift Address Block",

  // Automate
  SendWebhook = "Send Webhook",
  RunWorkflow = "Run Workflow",
  RunRunbook = "Run Runbook",
  FixWithAi = "Fix With AI",

  // Flow control
  StopRun = "Stop Run",
}

export enum SecurityPlaybookActionCategory {
  Case = "Case",
  Investigate = "Investigate",
  Notify = "Notify",
  Escalate = "Escalate",
  Contain = "Contain",
  Automate = "Automate",
  // What the run itself does next: stop there.
  FlowControl = "Flow control",
}

// The order the step picker shows the categories in: the order of a response, then the run's own.
export const SECURITY_PLAYBOOK_ACTION_CATEGORIES: ReadonlyArray<SecurityPlaybookActionCategory> =
  [
    SecurityPlaybookActionCategory.Case,
    SecurityPlaybookActionCategory.Investigate,
    SecurityPlaybookActionCategory.Notify,
    SecurityPlaybookActionCategory.Escalate,
    SecurityPlaybookActionCategory.Contain,
    SecurityPlaybookActionCategory.Automate,
    SecurityPlaybookActionCategory.FlowControl,
  ];

export interface SecurityPlaybookActionDefinition {
  type: SecurityPlaybookActionType;
  // A verb phrase, as the step list reads: "Assign the case".
  title: string;
  description: string;
  category: SecurityPlaybookActionCategory;
  icon: IconProp;
  /*
   * Cuts somebody or something off: suspending an account, cutting a host
   * off the network. A step of one of these waits for a person's approval,
   * unless a Security Admin turned that off (doesStepNeedApproval).
   */
  isDisruptive: boolean;
  /*
   * The connected product it acts through, for the actions that act on one.
   * A block of an address has none: it is written to the project's
   * blocklist, and the blocklist's destinations enforce it (#10342).
   */
  connectionProvider?: SecurityEventConnectorProvider | undefined;
  /*
   * The kind of entity it acts on, for the actions that act on the case's
   * users, hosts or addresses: only the ones the case is about
   * (SecurityPlaybookTargets).
   */
  entityType?: SecurityEntityType | undefined;
  // For an action that undoes a containment action: the action it undoes.
  undoes?: SecurityPlaybookActionType | undefined;
  /*
   * A new step of it starts needing approval, though nothing about it cuts
   * anyone off: it runs commands on the project's own systems, or speaks to
   * its customers. Whoever adds the step may turn that off.
   */
  needsApprovalByDefault?: boolean | undefined;
}

export const SECURITY_PLAYBOOK_ACTIONS: ReadonlyArray<SecurityPlaybookActionDefinition> =
  [
    {
      type: SecurityPlaybookActionType.AssignCase,
      title: "Assign the case",
      description:
        "Give the case to a person, a team, or both, so it lands in somebody's queue.",
      category: SecurityPlaybookActionCategory.Case,
      icon: IconProp.User,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.SetCasePriority,
      title: "Set the priority",
      description: "Raise or lower the case's priority.",
      category: SecurityPlaybookActionCategory.Case,
      icon: IconProp.Flag,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.SetCaseStatus,
      title: "Set the status",
      description:
        "Move the case to one of the project's statuses, such as Investigating, Contained or Closed. Closing sets the verdict you choose.",
      category: SecurityPlaybookActionCategory.Case,
      icon: IconProp.CheckCircle,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.AddCaseNote,
      title: "Add a note",
      description:
        "Write a note on the case: context for the analyst, a reminder, or what to check first.",
      category: SecurityPlaybookActionCategory.Case,
      icon: IconProp.Book,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.AddCaseLabels,
      title: "Add labels",
      description: "Tag the case with labels, to filter and report on it.",
      category: SecurityPlaybookActionCategory.Case,
      icon: IconProp.Tag,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.AddCaseTasks,
      title: "Add tasks",
      description:
        "Add tasks to the case's checklist, one a line: handed to a person, or left for whoever works the case.",
      category: SecurityPlaybookActionCategory.Case,
      icon: IconProp.ClipboardDocumentCheck,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.CheckThreatIntel,
      title: "Check entities against threat intel",
      description:
        "Look every entity of the case up in your threat intel feeds and note what is known-bad. Can raise the priority on a match, and later steps can run only when something matched, or only when nothing did.",
      category: SecurityPlaybookActionCategory.Investigate,
      icon: IconProp.ShieldExclamation,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.LookUpEntityActivity,
      title: "Look up entity activity",
      description:
        "Count each entity's security events over a recent window, with when it was first and last seen, and note it on the case.",
      category: SecurityPlaybookActionCategory.Investigate,
      icon: IconProp.Search,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.PreserveEvidence,
      title: "Preserve the evidence",
      description:
        "Keep the events behind the case's detections on its Evidence page and the session replays of its requests past their retention, and note the traces, sessions and exceptions they link to.",
      category: SecurityPlaybookActionCategory.Investigate,
      icon: IconProp.Archive,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.EmailPeople,
      title: "Email people",
      description:
        "Email users and teams a summary of the case with a link to it.",
      category: SecurityPlaybookActionCategory.Notify,
      icon: IconProp.Email,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.NotifyDataStoreOwners,
      title: "Notify data store owners",
      description:
        "Email the owners of each data store the case is about, as Data Security lists them, with the store and a link to the case.",
      category: SecurityPlaybookActionCategory.Notify,
      icon: IconProp.Database,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.PostToSlack,
      title: "Post to Slack",
      description:
        "Post a summary of the case to a Slack channel, through the project's Slack connection.",
      category: SecurityPlaybookActionCategory.Notify,
      icon: IconProp.Slack,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.PostToMicrosoftTeams,
      title: "Post to Microsoft Teams",
      description:
        "Post a summary of the case to a Microsoft Teams channel, through the project's Microsoft Teams connection.",
      category: SecurityPlaybookActionCategory.Notify,
      icon: IconProp.MicrosoftTeams,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.PostStatusPageAnnouncement,
      title: "Post a status page announcement",
      description:
        "Publish an announcement on your status pages, for an attack your customers should hear about from you first. Waits for approval unless you turn that off.",
      category: SecurityPlaybookActionCategory.Notify,
      icon: IconProp.Announcement,
      isDisruptive: false,
      needsApprovalByDefault: true,
    },
    {
      type: SecurityPlaybookActionType.PageOnCall,
      title: "Page on-call",
      description:
        "Run an on-call policy, so whoever is on call is notified and escalated to until somebody acknowledges.",
      category: SecurityPlaybookActionCategory.Escalate,
      icon: IconProp.Call,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.DeclareIncident,
      title: "Declare an incident",
      description:
        "Open a OneUptime incident linked to the case, for a breach that needs your incident process: on-call, workspace channels, status page and postmortem.",
      category: SecurityPlaybookActionCategory.Escalate,
      icon: IconProp.Alert,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.SuspendOktaUser,
      title: "Suspend the user in Okta",
      description:
        "Suspend in Okta the user the case is about: the one its detections are grouped on, or one threat intel knows. Signs them out and blocks sign-in until they are unsuspended.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.Lock,
      isDisruptive: true,
      connectionProvider: SecurityEventConnectorProvider.OktaSystemLog,
      entityType: SecurityEntityType.User,
    },
    {
      type: SecurityPlaybookActionType.EndOktaSessions,
      title: "End the user's Okta sessions",
      description:
        "Sign the user the case is about out of Okta everywhere and revoke their tokens, without suspending the account.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.Logout,
      isDisruptive: true,
      connectionProvider: SecurityEventConnectorProvider.OktaSystemLog,
      entityType: SecurityEntityType.User,
    },
    {
      type: SecurityPlaybookActionType.ContainCrowdStrikeHost,
      title: "Contain the host in CrowdStrike",
      description:
        "Network-contain the host the case is about with CrowdStrike Falcon: it can reach only the Falcon cloud until containment is lifted.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.ShieldCheck,
      isDisruptive: true,
      connectionProvider: SecurityEventConnectorProvider.CrowdStrikeFalcon,
      entityType: SecurityEntityType.Host,
    },
    {
      type: SecurityPlaybookActionType.IsolateDefenderDevice,
      title: "Isolate the device in Microsoft Defender",
      description:
        "Isolate the host the case is about with Microsoft Defender for Endpoint, cutting it off the network except for Defender itself.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.ShieldCheck,
      isDisruptive: true,
      connectionProvider: SecurityEventConnectorProvider.MicrosoftDefenderXdr,
      entityType: SecurityEntityType.Host,
    },
    {
      type: SecurityPlaybookActionType.QuarantineNeuVectorWorkload,
      title: "Quarantine the container in NeuVector",
      description:
        "Quarantine the container or Kubernetes pod the case is about in NeuVector, blocking all network traffic until it is released.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.Cube,
      isDisruptive: true,
      connectionProvider: SecurityEventConnectorProvider.NeuVector,
      entityType: SecurityEntityType.Container,
    },
    {
      type: SecurityPlaybookActionType.DisableEntraIdUser,
      title: "Disable the user in Microsoft Entra ID",
      description:
        "Disable in Microsoft Entra ID the user the case is about: the one its detections are grouped on, or one threat intel knows. Blocks new sign-ins until the account is enabled again.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.Lock,
      isDisruptive: true,
      connectionProvider: SecurityEventConnectorProvider.MicrosoftEntraId,
      entityType: SecurityEntityType.User,
    },
    {
      type: SecurityPlaybookActionType.SignOutEntraIdUser,
      title: "Sign the user out of Microsoft Entra ID",
      description:
        "Sign the user the case is about out of Microsoft Entra ID everywhere, revoking their refresh tokens, without disabling the account.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.Logout,
      isDisruptive: true,
      connectionProvider: SecurityEventConnectorProvider.MicrosoftEntraId,
      entityType: SecurityEntityType.User,
    },
    {
      type: SecurityPlaybookActionType.SuspendGoogleWorkspaceUser,
      title: "Suspend the user in Google Workspace",
      description:
        "Suspend in Google Workspace the user the case is about: the one its detections are grouped on, or one threat intel knows. Blocks sign-in until they are unsuspended.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.Lock,
      isDisruptive: true,
      connectionProvider: SecurityEventConnectorProvider.GoogleWorkspace,
      entityType: SecurityEntityType.User,
    },
    {
      type: SecurityPlaybookActionType.SignOutGoogleWorkspaceUser,
      title: "Sign the user out of Google Workspace",
      description:
        "Sign the user the case is about out of Google Workspace on every browser and device, without suspending the account.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.Logout,
      isDisruptive: true,
      connectionProvider: SecurityEventConnectorProvider.GoogleWorkspace,
      entityType: SecurityEntityType.User,
    },
    {
      type: SecurityPlaybookActionType.UnsuspendOktaUser,
      title: "Unsuspend the user in Okta",
      description:
        "Unsuspend in Okta the user the case is about, so they can sign in again: the undo of Suspend the user in Okta.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.LockOpen,
      isDisruptive: false,
      connectionProvider: SecurityEventConnectorProvider.OktaSystemLog,
      entityType: SecurityEntityType.User,
      undoes: SecurityPlaybookActionType.SuspendOktaUser,
    },
    {
      type: SecurityPlaybookActionType.LiftCrowdStrikeContainment,
      title: "Lift containment in CrowdStrike",
      description:
        "Lift CrowdStrike Falcon's network containment from the host the case is about, so it reaches the network again.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.LockOpen,
      isDisruptive: false,
      connectionProvider: SecurityEventConnectorProvider.CrowdStrikeFalcon,
      entityType: SecurityEntityType.Host,
      undoes: SecurityPlaybookActionType.ContainCrowdStrikeHost,
    },
    {
      type: SecurityPlaybookActionType.ReleaseDefenderDevice,
      title: "Release the device in Microsoft Defender",
      description:
        "Release the host the case is about from isolation in Microsoft Defender for Endpoint, so it reaches the network again.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.LockOpen,
      isDisruptive: false,
      connectionProvider: SecurityEventConnectorProvider.MicrosoftDefenderXdr,
      entityType: SecurityEntityType.Host,
      undoes: SecurityPlaybookActionType.IsolateDefenderDevice,
    },
    {
      type: SecurityPlaybookActionType.UnquarantineNeuVectorWorkload,
      title: "Release the container in NeuVector",
      description:
        "Release the container or Kubernetes pod the case is about from NeuVector quarantine, so it reaches the network again.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.LockOpen,
      isDisruptive: false,
      connectionProvider: SecurityEventConnectorProvider.NeuVector,
      entityType: SecurityEntityType.Container,
      undoes: SecurityPlaybookActionType.QuarantineNeuVectorWorkload,
    },
    {
      type: SecurityPlaybookActionType.EnableEntraIdUser,
      title: "Enable the user in Microsoft Entra ID",
      description:
        "Enable in Microsoft Entra ID the user the case is about, so they can sign in again: the undo of Disable the user in Microsoft Entra ID.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.LockOpen,
      isDisruptive: false,
      connectionProvider: SecurityEventConnectorProvider.MicrosoftEntraId,
      entityType: SecurityEntityType.User,
      undoes: SecurityPlaybookActionType.DisableEntraIdUser,
    },
    {
      type: SecurityPlaybookActionType.UnsuspendGoogleWorkspaceUser,
      title: "Unsuspend the user in Google Workspace",
      description:
        "Unsuspend in Google Workspace the user the case is about, so they can sign in again: the undo of Suspend the user in Google Workspace.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.LockOpen,
      isDisruptive: false,
      connectionProvider: SecurityEventConnectorProvider.GoogleWorkspace,
      entityType: SecurityEntityType.User,
      undoes: SecurityPlaybookActionType.SuspendGoogleWorkspaceUser,
    },
    /*
     * A data store's exposure, closed through its cloud connection's "Data
     * security response" role (Server/Utils/DataSecurity/
     * DataSecurityResponse): the stores the case is about, never one marked
     * public by design. They cut nobody off, but they change a cloud's
     * settings - a public website stops being public - so a new step starts
     * needing approval, which whoever adds it may turn off.
     */
    {
      type: SecurityPlaybookActionType.BlockDataStorePublicAccess,
      title: "Block public access to data stores",
      description:
        "Block public access to each bucket or storage account the case is about, through its cloud connection. A store marked public by design is left alone.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.Lock,
      isDisruptive: false,
      needsApprovalByDefault: true,
    },
    {
      type: SecurityPlaybookActionType.RevokeDataStoreSharing,
      title: "Revoke data store sharing",
      description:
        "Stop sharing the snapshots of each database the case is about with everyone and with accounts outside the project's, through its cloud connection.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.Lock,
      isDisruptive: false,
      needsApprovalByDefault: true,
    },
    /*
     * An address, blocked or challenged on the project's blocklist (#10342):
     * the blocklist's destinations - Cloudflare, AWS WAF, a firewall that
     * reads the list - enforce it, so it acts through no connection of its
     * own, as Block public access to data stores does not. Every block goes
     * through SecurityBlockService, which refuses a protected or own
     * address and expires it; the step waits for approval as every step
     * that cuts somebody off does.
     */
    {
      type: SecurityPlaybookActionType.BlockAddress,
      title: "Block the address",
      description:
        "Block or challenge the address the case is about at every destination that enforces your blocklist: Cloudflare, AWS WAF or a firewall that reads a list. The block expires unless someone keeps it.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.NoSymbol,
      isDisruptive: true,
      entityType: SecurityEntityType.IpAddress,
    },
    {
      type: SecurityPlaybookActionType.LiftAddressBlock,
      title: "Lift the block on the address",
      description:
        "Lift the block on the address the case is about, so its requests reach your app again: the undo of Block the address.",
      category: SecurityPlaybookActionCategory.Contain,
      icon: IconProp.LockOpen,
      isDisruptive: false,
      entityType: SecurityEntityType.IpAddress,
      undoes: SecurityPlaybookActionType.BlockAddress,
    },
    {
      type: SecurityPlaybookActionType.SendWebhook,
      title: "Send a webhook",
      description:
        "POST the case as JSON to a URL: a ticketing system, a firewall's API gateway, or your own automation.",
      category: SecurityPlaybookActionCategory.Automate,
      icon: IconProp.Webhook,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.RunWorkflow,
      title: "Run a workflow",
      description:
        "Start a OneUptime workflow with the case as its input, for anything a workflow's integrations can do.",
      category: SecurityPlaybookActionCategory.Automate,
      icon: IconProp.Workflow,
      isDisruptive: false,
    },
    {
      type: SecurityPlaybookActionType.RunRunbook,
      title: "Run a runbook",
      description:
        "Start one of your OneUptime runbooks with the case's users, hosts and addresses as its inputs: block an address, stop a process, cordon a node. Waits for approval unless you turn that off.",
      category: SecurityPlaybookActionCategory.Automate,
      icon: IconProp.CommandLine,
      isDisruptive: false,
      needsApprovalByDefault: true,
    },
    {
      type: SecurityPlaybookActionType.FixWithAi,
      title: "Fix the code with AI",
      description:
        "Ask OneUptime AI to fix the code behind the exceptions the case's requests threw, as a pull request on the repository that holds it. On a Data Security case, it asks for the one pull request that fixes the cause its issues share, and a pull request of its own for each of its other issues.",
      category: SecurityPlaybookActionCategory.Automate,
      icon: IconProp.Sparkles,
      isDisruptive: false,
    },
    /*
     * The run's own: end it there, as done - with Run This Step, only after
     * a result, such as when threat intel found nothing to contain.
     */
    {
      type: SecurityPlaybookActionType.StopRun,
      title: "Stop the run",
      description:
        "End the run here, as done: the steps after it do not run. With Run This Step, stop only after a result, such as when threat intel found nothing.",
      category: SecurityPlaybookActionCategory.FlowControl,
      icon: IconProp.StopCircle,
      isDisruptive: false,
    },
  ];

export function getSecurityPlaybookAction(
  type: SecurityPlaybookActionType | string | undefined | null,
): SecurityPlaybookActionDefinition | undefined {
  return SECURITY_PLAYBOOK_ACTIONS.find(
    (action: SecurityPlaybookActionDefinition): boolean => {
      return action.type === type;
    },
  );
}

/*
 * Whether a step of this action acts on the case's users, hosts or
 * addresses: a containment action, or its undo, with a kind of entity -
 * through a connected product (suspend in Okta, contain in CrowdStrike) or
 * the project's blocklist (block an address, #10342). Its targets are
 * picked by the target rule (SecurityPlaybookTargets), and an approver
 * sees them and may leave any out.
 */
export function actsOnSecurityEntities(
  definition: SecurityPlaybookActionDefinition | undefined,
): boolean {
  return Boolean(
    definition?.entityType &&
      definition.category === SecurityPlaybookActionCategory.Contain,
  );
}

/*
 * Whether a step of this action acts through the project's blocklist rather
 * than a connection: a block of an address and its lift (#10342).
 */
export function actsThroughBlocklist(
  type: SecurityPlaybookActionType | string | undefined | null,
): boolean {
  return (
    type === SecurityPlaybookActionType.BlockAddress ||
    type === SecurityPlaybookActionType.LiftAddressBlock
  );
}

/*
 * Whether a new step of this action starts needing approval: a containment
 * step, and a step that runs commands or speaks to customers.
 */
export function doesActionNeedApprovalByDefault(
  definition: SecurityPlaybookActionDefinition | undefined,
): boolean {
  return Boolean(
    definition?.isDisruptive || definition?.needsApprovalByDefault,
  );
}

/*
 * The action that undoes a containment action - Unsuspend for Suspend - or
 * undefined for one nothing undoes (a session that was ended stays ended).
 */
export function getSecurityPlaybookUndoAction(
  type: SecurityPlaybookActionType | string | undefined | null,
): SecurityPlaybookActionDefinition | undefined {
  if (!type) {
    return undefined;
  }

  return SECURITY_PLAYBOOK_ACTIONS.find(
    (action: SecurityPlaybookActionDefinition): boolean => {
      return action.undoes === type;
    },
  );
}

/*
 * The categories whose steps only read and write the case inside OneUptime:
 * nobody is told, paged or escalated to, and nothing outside is changed. A
 * step that stops the run does neither.
 */
export const SECURITY_PLAYBOOK_INSIDE_CATEGORIES: ReadonlyArray<SecurityPlaybookActionCategory> =
  [
    SecurityPlaybookActionCategory.Case,
    SecurityPlaybookActionCategory.Investigate,
    SecurityPlaybookActionCategory.FlowControl,
  ];

/*
 * Whether every step of a playbook's stored steps stays inside OneUptime. A
 * step this cannot read counts as one that does not, so the answer errs on
 * the side of not running.
 */
export function doStepsStayInsideOneUptime(steps: unknown): boolean {
  if (!Array.isArray(steps)) {
    return false;
  }

  return steps.every((step: unknown): boolean => {
    if (!step || typeof step !== "object" || Array.isArray(step)) {
      return false;
    }

    const action: SecurityPlaybookActionDefinition | undefined =
      getSecurityPlaybookAction(
        (step as { action?: unknown }).action as string | undefined,
      );

    return Boolean(
      action && SECURITY_PLAYBOOK_INSIDE_CATEGORIES.includes(action.category),
    );
  });
}

export function isSecurityPlaybookActionType(
  value: unknown,
): value is SecurityPlaybookActionType {
  return (
    typeof value === "string" &&
    (Object.values(SecurityPlaybookActionType) as Array<string>).includes(value)
  );
}
