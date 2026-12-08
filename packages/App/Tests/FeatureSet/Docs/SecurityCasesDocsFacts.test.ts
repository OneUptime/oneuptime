import { DocsHeading, readPage, scanMarkdown } from "./DocsContentSupport";
import { tables } from "./DocsPageShape";
import {
  SECURITY_CASE_QUEUE_VIEWS,
  SecurityCaseQueueView,
  getSecurityCaseQueueQuery,
} from "../../../FeatureSet/Dashboard/src/Components/SecurityCase/SecurityCaseQueueViews";
import {
  ASSIGN_TO_ME,
  ASSIGN_TO_SOMEONE_ELSE,
  CHANGE_PRIORITY,
  CHANGE_STATUS,
  doesStatusCloseSecurityCase,
  getSecurityCaseAssignWrite,
  isAssignToMeOffered,
  isAssignToSomeoneElseOffered,
} from "../../../FeatureSet/Dashboard/src/Components/SecurityCase/SecurityCaseChanges";
import { SECURITY_PLAYBOOK_RUN_VIEWS } from "../../../FeatureSet/Dashboard/src/Components/SecurityPlaybook/SecurityPlaybookRunViews";
import { UNDO_BUTTON_TITLES } from "../../../FeatureSet/Dashboard/src/Components/SecurityPlaybook/SecurityPlaybookRunStepRows";
import { NOT_ENFORCED_ANYWHERE_ERROR } from "Common/Server/Utils/SecurityPlaybook/SecurityPlaybookAddressBlocks";
import { CREATE_FROM_TEMPLATE } from "../../../FeatureSet/Dashboard/src/Components/SecurityPlaybook/SecurityPlaybookTemplateModel";
import {
  ATTACK_COVERAGE_VIEW_LABELS,
  AttackCoverageView,
  TACTIC_LIBRARY_COUNT,
  readAttackCoverageView,
} from "../../../FeatureSet/Dashboard/src/Components/SecurityEvents/AttackCoverageCopy";
import {
  ENTITY_LOOKUP_HOURS,
  ENTITY_LOOKUP_TITLE,
  ENTITY_RISK_TABLE_TITLE,
  OPEN_IN_CORRELATE,
  RISKIEST_ENTITIES_TITLE,
} from "../../../FeatureSet/Dashboard/src/Components/SecurityEvents/EntityRisk/EntityRiskCopy";
import { SECURITY_OVERVIEW_RISKIEST_ENTITY_LIMIT } from "Common/Types/SecurityCase/SecurityEntityRisk";
import { SecurityEntityType } from "Common/Types/SecurityCase/SecurityEntity";
import { ARCHIVABLE_VALUE_COPY } from "../../../FeatureSet/Dashboard/src/Components/ArchivableValue/ArchivableValueCopy";
import {
  STATE_SETTINGS_COPY,
  StateSettingsPageCopy,
} from "../../../FeatureSet/Dashboard/src/Components/StateSettings/StateSettingsCopy";
import { getNotificationRuleDestinationDescription } from "../../../FeatureSet/Dashboard/src/Components/Workspace/NotificationRuleForm/NotificationRuleCopy";
import { canRuleCreateChannel } from "../../../FeatureSet/Dashboard/src/Components/Workspace/NotificationRuleForm/NotificationRuleOwnChannel";
import {
  CHOOSE_UPDATES_TITLE,
  KEY_UPDATES_TITLE,
  UPDATES_COPY,
  UpdateKindCopy,
} from "../../../FeatureSet/Dashboard/src/Components/Workspace/NotificationRuleForm/NotificationRuleUpdatesCopy";
import NotificationRuleUpdates, {
  NotificationRuleUpdateKind,
} from "Common/Types/Workspace/NotificationRules/NotificationRuleUpdates";
import {
  SECURITY_EVENTS_MENU,
  SECURITY_EVENTS_WORKSPACE_PAGES,
  SecurityEventsMenuItem,
  SecurityEventsMenuSection,
} from "../../../FeatureSet/Dashboard/src/Utils/SecurityEventsNavigation";
import {
  SECURITY_CASE_MENU,
  SecurityCaseMenuItem,
  SecurityCaseMenuSection,
} from "../../../FeatureSet/Dashboard/src/Utils/SecurityCaseNavigation";
import PageMap from "../../../FeatureSet/Dashboard/src/Utils/PageMap";
import SecurityCase from "Common/Models/DatabaseModels/SecurityCase";
import SecurityCaseCustomField from "Common/Models/DatabaseModels/SecurityCaseCustomField";
import SecurityCaseNote from "Common/Models/DatabaseModels/SecurityCaseNote";
import SecurityCaseNoteTemplate from "Common/Models/DatabaseModels/SecurityCaseNoteTemplate";
import Project from "Common/Models/DatabaseModels/Project";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import {
  SECURITY_CASE_NUMBER_PREFIX,
  formatSecurityCaseNumber,
} from "Common/Types/SecurityCase/SecurityCaseNumber";
import { SECURITY_CASE_NEXT_NUMBERS } from "../../../FeatureSet/Dashboard/src/Components/NextNumber/NextNumberSettings";
import { SECURITY_CASE_NUMBER_PREFIXES } from "../../../FeatureSet/Dashboard/src/Components/NumberPrefix/NumberPrefixSettings";
import SecurityCaseEvidence from "Common/Models/DatabaseModels/SecurityCaseEvidence";
import SecurityCaseTask from "Common/Models/DatabaseModels/SecurityCaseTask";
import SecurityCasePriority from "Common/Models/DatabaseModels/SecurityCasePriority";
import SecurityCaseStatus from "Common/Models/DatabaseModels/SecurityCaseStatus";
import SecurityPlaybook from "Common/Models/DatabaseModels/SecurityPlaybook";
import SecurityPlaybookRun from "Common/Models/DatabaseModels/SecurityPlaybookRun";
import SecurityProtectedEntity from "Common/Models/DatabaseModels/SecurityProtectedEntity";
import SecurityBlock from "Common/Models/DatabaseModels/SecurityBlock";
import { SECURITY_BLOCK_ADMIN_PERMISSIONS } from "Common/Server/Services/SecurityBlockService";
import {
  SECURITY_BLOCK_DEFAULT_DURATION,
  SECURITY_BLOCK_EXPIRING_DURATIONS,
  SECURITY_BLOCK_LARGEST_IPV4_PREFIX,
  SECURITY_BLOCK_LARGEST_IPV6_PREFIX,
  SECURITY_BLOCK_WIDEST_IPV4_PREFIX,
  SECURITY_BLOCK_WIDEST_IPV6_PREFIX,
  SecurityBlockDuration,
} from "Common/Types/SecurityBlocklist/SecurityBlock";
import { SecurityProtectedAddressSource } from "Common/Types/SecurityBlocklist/SecurityProtectedAddress";
import { GOOGLE_LOAD_BALANCER_SOURCE_RANGES } from "Common/Utils/SecurityEvent/OwnLoadBalancers";
import {
  BLOCK_DOMAIN_TITLE,
  BLOCK_FILE_TITLE,
  ENFORCED_AT_COLUMN_TITLE,
  EVERY_MACHINE_FIELD_TITLE,
  EXTEND_ACTION,
  LIFT_ACTION,
  LIFT_SELECTED_TITLE,
  NOTHING_ENFORCES_TITLE,
  QUARANTINE_FIELD_TITLE,
} from "../../../FeatureSet/Dashboard/src/Components/SecurityEvents/Blocklist/BlocklistCopy";
import {
  BLOCKLIST_KINDS,
  BLOCKLIST_KIND_DEFAULT_DURATIONS,
  BLOCKLIST_KIND_WORDS,
  BlocklistKind,
} from "../../../FeatureSet/Dashboard/src/Components/SecurityEvents/Blocklist/BlocklistKinds";
import { AUTOMATIC_PROTECTIONS_TITLE } from "../../../FeatureSet/Dashboard/src/Components/SecurityEvents/ProtectedEntities/AutomaticProtectionsCopy";
import SecurityLogSource from "Common/Models/DatabaseModels/SecurityLogSource";
import {
  RESPONSE_TARGETS_COPY,
  RESPONSE_TARGET_DURATION_COPY,
} from "../../../FeatureSet/Dashboard/src/Components/SecurityCase/ResponseTargets/ResponseTargetsCopy";
import { SECURITY_CASE_TASKS_COPY } from "../../../FeatureSet/Dashboard/src/Components/SecurityCase/Tasks/SecurityCaseTasksCopy";
import {
  EVENT_LINK_EXCEPTION,
  EVENT_LINK_LOGS,
  EVENT_LINK_TRACE,
  KEEP_ON_CASE,
  LOOK_NEXT_HEADING,
  OTHER_DETECTIONS_HEADING,
  WHAT_MATCHED_HEADING,
  WHY_OPENED_TITLE,
} from "../../../FeatureSet/Dashboard/src/Components/SecurityCase/Matches/SecurityCaseMatchesCopy";
import { RESPONSE_STEPS_TITLE } from "../../../FeatureSet/Dashboard/src/Components/SecurityEvents/ResponseSteps/DetectionRuleResponseStepsCopy";
import { WAS_IT_A_BREACH } from "../../../FeatureSet/Dashboard/src/Components/SecurityCase/Exposure/ExposureAssessmentCopy";
import {
  SECURITY_DETECTION_MATCHED_EVENTS_FIRING_MAX,
  SECURITY_DETECTION_MATCHED_EVENTS_MAX,
  getSecurityDetectionMatchedEventsShare,
} from "Common/Types/SecurityCase/SecurityDetectionMatchedEvents";
import { DETECTION_MAX_GROUPS_PER_EVALUATION } from "Common/Types/SecurityEvent/DetectionFindingConstants";
import { THREAT_INTEL_MAX_INDICATORS_PER_EVALUATION } from "Common/Types/SecurityEvent/ThreatIntelConstants";
import {
  ACTION_ADD_EXCEPTION,
  ACTION_ASSIGN_TO_ME,
  ACTION_BLOCK_FOR_A_DAY,
  ACTION_CLOSE_CASE,
  ACTION_DECLARE_INCIDENT,
  ACTION_MARK_CONTAINED,
  ACTION_RUN_PLAYBOOK,
  BLOCK_CHALLENGE_INSTEAD,
  BLOCK_FOR_SEVEN_DAYS,
  BLOCK_FROM_CASE_MENU_ITEM,
  BLOCK_HELP_SHOW,
  BLOCK_UNTIL_LIFTED,
  LINK_PULL_REQUEST,
  RESPONSE_BY_HAND,
  RESPONSE_PHASE_TITLES,
  RESPONSE_TITLE,
} from "../../../FeatureSet/Dashboard/src/Components/SecurityCase/Response/SecurityCaseResponseCopy";
import { RESPONSE_PHASES } from "../../../FeatureSet/Dashboard/src/Components/SecurityCase/Response/SecurityCaseResponseTypes";
import { SECURITY_CASE_EVIDENCE_COPY } from "../../../FeatureSet/Dashboard/src/Components/SecurityCase/Evidence/SecurityCaseEvidenceCopy";
import {
  MAX_SECURITY_CASE_TARGET_IN_MINUTES,
  SECURITY_CASE_TARGET_AT_RISK_FRACTION,
  describeTargetDuration,
} from "Common/Utils/SecurityCase/SecurityCaseTargets";
import {
  SECURITY_OVERVIEW_CASE_WINDOW_IN_DAYS,
  SECURITY_OVERVIEW_DETECTION_WINDOW_IN_DAYS,
} from "Common/Server/API/SecurityCaseAPI";
import {
  SECURITY_PLAYBOOK_STALE_QUEUED_MS,
  SECURITY_PLAYBOOK_STALE_RUNNING_MS,
} from "Common/Server/Utils/SecurityPlaybook/SecurityPlaybookEngine";
import { CONTAINMENT_ENTITY_LIMIT } from "Common/Server/Utils/SecurityPlaybook/SecurityPlaybookContainment";
import { MAX_EVIDENCE_DETECTIONS } from "Common/Server/Utils/SecurityPlaybook/SecurityCaseEvidence";
import {
  GOOGLE_WORKSPACE_DIRECTORY_GROUP_MEMBER_SCOPE,
  GOOGLE_WORKSPACE_DIRECTORY_SECURITY_SCOPE,
  GOOGLE_WORKSPACE_DIRECTORY_USER_SCOPE,
} from "Common/Server/Utils/SecurityEvent/Response/GoogleWorkspaceResponseClient";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import {
  CloudConnectionField,
  SECURITY_CASE_CHECKS_FIELD_KEY,
  getCloudConnectionDefinition,
} from "Common/Types/CloudConnection/CloudConnectionCatalog";
import {
  AWS_READ_ONLY_ACTIONS,
  AWS_SECURITY_CASE_CHECKS_ACTIONS,
  AWS_SECURITY_CASE_CHECKS_GROUP_NAME,
  AWS_SECURITY_CASE_CHECKS_POLICY_NAME,
  getAwsAccessKeySetupCommand,
  getAwsRoleSetupCommand,
  getAwsSecurityCaseChecksPolicyDocument,
} from "Common/Types/CloudConnection/CloudConnectionSetupCommands";
import { SECURITY_CASE_EVENT_SNAPSHOT_ATTRIBUTE_VALUE_MAX_LENGTH } from "Common/Types/SecurityCase/SecurityCaseEventEvidence";
import { SHOW_ALL_CONNECTIONS } from "../../../FeatureSet/Dashboard/src/Components/Connections/LinkedConnectionCopy";
import {
  SECURITY_PLAYBOOK_MAX_CONDITIONS_PER_STEP,
  SecurityPlaybookConditionMatch,
  SecurityPlaybookStepOutcome,
  describeSecurityPlaybookStepOutcome,
  getSecurityPlaybookStepOutcomes,
} from "Common/Types/SecurityPlaybook/SecurityPlaybookStepCondition";
import {
  RUN_WHEN_ALL_LABEL,
  RUN_WHEN_ANY_LABEL,
} from "../../../FeatureSet/Dashboard/src/Components/SecurityPlaybook/SecurityPlaybookStepForm";
import { SECURITY_PLAYBOOK_TEMPLATE_DEFINITIONS } from "Common/Types/SecurityPlaybook/SecurityPlaybookTemplates";
import { MAX_NOTIFIED_DATA_STORES } from "Common/Server/Utils/SecurityPlaybook/SecurityPlaybookDataStoreOwners";
import Permission from "Common/Types/Permission";
import OcsfSeverity from "Common/Types/SecurityEvent/OcsfSeverity";
import SecurityCasePriorityLevel, {
  SECURITY_CASE_PRIORITY_LEVEL_FLAGS,
  securityCasePriorityLevelFromSeverity,
} from "Common/Types/SecurityCase/SecurityCasePriorityLevel";
import SecurityCaseStage, {
  SECURITY_CASE_STAGE_FLAGS,
} from "Common/Types/SecurityCase/SecurityCaseStage";
import {
  ARCHIVABLE_VALUES,
  ArchivableValueProtection,
  ArchivableValueType,
} from "Common/Utils/ArchivableValues";
import SecurityCasePriorities, {
  DEFAULT_SECURITY_CASE_PRIORITIES,
  DefaultSecurityCasePriority,
} from "Common/Utils/SecurityCase/SecurityCasePriorities";
import {
  DEFAULT_SECURITY_CASE_STATUSES,
  DefaultSecurityCaseStatus,
} from "Common/Utils/SecurityCase/SecurityCaseStatuses";
import { STATE_LISTS, StateListType } from "Common/Utils/StateOrder";
import {
  buildDefaultTestPriorities,
  buildDefaultTestStatuses,
  testStatusId,
} from "Common/Tests/Helpers/SecurityCaseValues";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import ObjectID from "Common/Types/ObjectID";
import {
  SECURITY_CASE_VERDICTS,
  SecurityCaseVerdictDescription,
} from "Common/Types/SecurityCase/SecurityCaseVerdict";
import {
  SECURITY_PLAYBOOK_ACTIONS,
  SecurityPlaybookActionCategory,
  SecurityPlaybookActionDefinition,
  SecurityPlaybookActionType,
  actsThroughBlocklist,
  getSecurityPlaybookAction,
  getSecurityPlaybookUndoAction,
} from "Common/Types/SecurityPlaybook/SecurityPlaybookAction";
import SecurityPlaybookRunStatus from "Common/Types/SecurityPlaybook/SecurityPlaybookRunStatus";
import {
  SECURITY_PLAYBOOK_MAX_STEPS,
  SecurityPlaybookStep,
  TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS,
  assertSecurityPlaybookStepConditions,
  parseSecurityPlaybookSteps,
} from "Common/Types/SecurityPlaybook/SecurityPlaybookStep";
import {
  PROTECTED_ENTITY_TYPES,
  findProtectingRule,
  matchesProtectedEntityPattern,
} from "Common/Types/SecurityPlaybook/SecurityProtectedEntity";
import { SECURITY_PLAYBOOK_TRIGGERS } from "Common/Types/SecurityPlaybook/SecurityPlaybookTrigger";
import { SECURITY_CASE_TEMPLATE_PLACEHOLDERS } from "Common/Utils/SecurityCase/SecurityCaseMarkdown";
import { SECURITY_CASE_NOTIFICATION_EVENT_TYPES } from "Common/Server/Services/UserNotificationSettingService";
import { STEP_CHECK_DOCS_PATH } from "Common/Server/Utils/SecurityCase/StepChecks/StepCheck";
import {
  FIX_ROUTE_MIN_PROOF,
  FIX_ROUTE_PROOF_CONFIDENCE,
  FIX_ROUTE_WATCH_DAYS,
} from "Common/Server/Utils/SecurityCase/StepChecks/FixRouteStepCheck";
import { getStepCheck } from "Common/Server/Utils/SecurityCase/StepChecks/StepCheckRegistry";
import {
  ENTRA_ID_AUTHENTICATION_METHODS_PERMISSION,
  ENTRA_ID_DIRECTORY_READ_PERMISSION,
} from "Common/Server/Utils/SecurityEvent/Response/MicrosoftEntraIdResponseClient";
import { slugifyMarkdownHeading } from "Common/Server/Types/MarkdownSlugify";
import SecurityCaseStepCheckState, {
  SECURITY_CASE_STEP_CHECK_STATES,
} from "Common/Types/SecurityCase/SecurityCaseStepCheckState";
import {
  AWS_IAM_INLINE_POLICY_CALLS,
  AWS_IAM_ROLE_CHANGES,
} from "Common/Utils/SecurityCase/AttackAccountChanges";
import {
  AWS_SHARED_IDENTITY_PROVIDERS,
  AwsIdentityProviderReach,
  getAwsTrustedIdentityProviders,
  isAwsIdentityProviderOpen,
} from "Common/Utils/SecurityCase/AwsTrustPolicy";
import {
  CHECK_ACCOUNT_CHANGES_FACT_AWS_NOT_GRANTED,
  CHECK_ACCOUNT_CHANGES_FACT_AWS_NO_CONNECTION,
  CHECK_ACCOUNT_CHANGES_FACT_AWS_RUN_AGAIN,
  CHECK_ACCOUNT_CHANGES_FACT_GOOGLE_GROUPS,
  CHECK_ACCOUNT_CHANGES_FACT_GOOGLE_GROUPS_SCOPE,
  CHECK_ACCOUNT_CHANGE_PROVIDER_HELD,
  STEP_CHECK_CONFIRM,
  STEP_CHECK_DOCS_LINK,
  STEP_CHECK_HOW_WE_KNOW,
  STEP_CHECK_STATE_LABELS,
} from "Common/Utils/SecurityCase/ResponsePlan/StepCheckWords";
import NotificationSettingEventType from "Common/Types/NotificationSetting/NotificationSettingEventType";
import {
  SECURITY_CASE_NOTIFICATION_CHOICE_TEMPLATES,
  SecurityCaseNotificationPriorityChoice,
  describeSecurityCaseNotificationChoice,
  getDefaultSecurityCaseNotificationMinimum,
  getSecurityCaseNotificationPriorityChoices,
} from "Common/Utils/SecurityCase/SecurityCaseNotificationPriority";
import NotificationRuleEventType from "Common/Types/Workspace/NotificationRules/EventType";
import { NotificationRuleConditionUtil } from "Common/Types/Workspace/NotificationRules/NotificationRuleCondition";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import { JSONObject } from "Common/Types/JSON";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The Security Cases and Playbooks page, held to the product it describes:
 * the statuses, verdicts, triggers, steps and placeholders it lists are the
 * code's own, in the code's order; the numbers it gives - the step limit, the
 * containment limit, the overview's windows, the recovery times - are the
 * code's constants; and what it says each role may do is what the models
 * allow. A change to any of them fails here until the page says so too.
 *
 * A case's priorities and statuses are the project's own (Security Events >
 * Settings): the page lists a new project's, as DEFAULT_SECURITY_CASE_
 * PRIORITIES and DEFAULT_SECURITY_CASE_STATUSES name them, and says what the
 * built-in ones do as the settings pages and the archive rules say it.
 */

const PAGE: string = "telemetry/security-cases";

const REPO_DIR: string = path.resolve(__dirname, "..", "..", "..", "..");
const DASHBOARD: string = "App/FeatureSet/Dashboard/src";

const LINE_BREAK: RegExp = /\n/;
const BOLD: RegExp = /\*\*([^*\n]+?)\*\*/g;
const INLINE_CODE: RegExp = /`([^`]+)`/g;
const MINUTE_IN_MS: number = 60 * 1000;

function englishPage(): string {
  return readPage("en", PAGE);
}

// The AWS connection's Security case checks setting, as its form asks it (#10900).
function securityCaseChecksField(): CloudConnectionField {
  const field: CloudConnectionField | undefined = getCloudConnectionDefinition(
    CloudProvider.AWS,
  )?.configFields.find((candidate: CloudConnectionField): boolean => {
    return candidate.key === SECURITY_CASE_CHECKS_FIELD_KEY;
  });

  expect(field).toBeDefined();

  return field as CloudConnectionField;
}

function source(relative: string): string {
  return fs.readFileSync(path.join(REPO_DIR, relative), "utf8");
}

function flat(text: string): string {
  return text.replace(/\s+/g, " ");
}

function section(markdown: string, heading: string): string {
  const headings: Array<DocsHeading> = scanMarkdown(markdown).headings;
  const index: number = headings.findIndex((entry: DocsHeading): boolean => {
    return entry.text === heading;
  });

  expect({ heading, found: index >= 0 }).toEqual({ heading, found: true });

  const start: DocsHeading = headings[index] as DocsHeading;
  const next: DocsHeading | undefined = headings
    .slice(index + 1)
    .find((entry: DocsHeading): boolean => {
      return entry.level <= start.level;
    });
  const lines: Array<string> = markdown.split(LINE_BREAK);

  return lines
    .slice(start.line, next ? next.line - 1 : lines.length)
    .join("\n");
}

function rowsOf(heading: string, which: number = 0): Array<Array<string>> {
  const found: Array<Array<Array<string>>> = tables(
    section(englishPage(), heading),
  );

  expect(found.length).toBeGreaterThan(which);

  return (found[which] as Array<Array<string>>).slice(1);
}

function column(rows: Array<Array<string>>, index: number): Array<string> {
  return rows.map((row: Array<string>): string => {
    return row[index] as string;
  });
}

function boldSpans(text: string): Array<string> {
  return Array.from(text.matchAll(BOLD)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

function codeSpans(text: string): Array<string> {
  return Array.from(text.matchAll(INLINE_CODE)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

// "Critical, High, Medium, Low and Informational", as a sentence lists them.
function sentenceList(items: Array<string>): string {
  return items.length < 2
    ? items.join("")
    : `${items.slice(0, -1).join(", ")} and ${items[items.length - 1]}`;
}

// A new project's priority of a level, by its name.
function priorityNameOf(level: SecurityCasePriorityLevel): string {
  return DEFAULT_SECURITY_CASE_PRIORITIES.find(
    (priority: DefaultSecurityCasePriority): boolean => {
      return priority.level === level;
    },
  )!.name;
}

describe("Security Cases and Playbooks docs", () => {
  const page: string = englishPage();

  it("opens the queue where the menu puts it, with the queue's other pages beside it", () => {
    expect(page).toContain(
      "Open **Products → Security Events → Security Cases → Open Cases** for the queue. **Assigned to Me**, **Unassigned**, **Closed Cases** and **All Cases** are pages of their own beside it, each listing the cases its name says.",
    );
    expect(
      SECURITY_CASE_QUEUE_VIEWS.map((view: { title: string }): string => {
        return view.title;
      }),
    ).toEqual([
      "Open Cases",
      "Assigned to Me",
      "Unassigned",
      "Closed Cases",
      "All Cases",
    ]);
    expect(source(`${DASHBOARD}/Utils/SecurityEventsNavigation.ts`)).toContain(
      'title: "Security Cases",',
    );
    expect(page).not.toContain("are the other views");
  });

  it("names the runs held for a decision as the page that lists them, and every run", () => {
    expect(
      SECURITY_PLAYBOOK_RUN_VIEWS.map((view: { title: string }): string => {
        return view.title;
      }),
    ).toEqual(["Approvals", "Playbook Runs"]);
    expect(page).toContain(
      "**Approvals**, under **Playbooks** in the menu, lists the runs held for a decision and counts them; **Playbook Runs** lists every run.",
    );
    expect(page).toContain(
      "under **Products → Security Events → Playbooks → Playbook Runs**, step by step:",
    );
  });

  it("says each of the overview's counts opens the page that lists them", () => {
    expect(section(page, "The overview")).toContain(
      "- The open cases assigned to you, the open cases nobody has picked up, and the playbook steps waiting for approval, each opening the page that lists them.",
    );
  });

  it("says what each Security role may do with cases and playbooks, as the models allow", () => {
    const roleRows: Array<Array<string>> = rowsOf("Before you begin");
    const memberCan: (permissions: Array<Permission>) => boolean = (
      permissions: Array<Permission>,
    ): boolean => {
      return permissions.includes(Permission.SecurityMember);
    };

    expect(column(roleRows, 0)).toEqual([
      "Security Admin",
      "Security Member",
      "Security Viewer",
    ]);

    // Members work cases, notes and runs - and approve steps - but neither set up playbooks nor delete cases.
    expect(memberCan(new SecurityCase().getCreatePermissions())).toBe(true);
    expect(memberCan(new SecurityCase().getUpdatePermissions())).toBe(true);
    expect(memberCan(new SecurityCase().getDeletePermissions())).toBe(false);
    expect(memberCan(new SecurityCaseNote().getCreatePermissions())).toBe(true);
    expect(memberCan(new SecurityPlaybookRun().getCreatePermissions())).toBe(
      true,
    );
    expect(memberCan(new SecurityPlaybookRun().getUpdatePermissions())).toBe(
      true,
    );
    expect(memberCan(new SecurityPlaybook().getCreatePermissions())).toBe(
      false,
    );
    // Members work tasks and add evidence; removing evidence is the Admin's.
    expect(memberCan(new SecurityCaseTask().getCreatePermissions())).toBe(true);
    expect(memberCan(new SecurityCaseTask().getUpdatePermissions())).toBe(true);
    expect(memberCan(new SecurityCaseEvidence().getCreatePermissions())).toBe(
      true,
    );
    expect(memberCan(new SecurityCaseEvidence().getDeletePermissions())).toBe(
      false,
    );
    expect(new SecurityCaseEvidence().getDeletePermissions()).toContain(
      Permission.SecurityAdmin,
    );
    for (const model of [new SecurityCaseTask(), new SecurityCaseEvidence()]) {
      expect(model.getReadPermissions()).toContain(Permission.SecurityViewer);
    }
    expect(flat(section(page, "Before you begin"))).toContain(
      "| Security Member | Open, assign, change and close cases, write notes, work tasks, add evidence, run playbooks and approve or reject their steps |",
    );
    expect(new SecurityCase().getDeletePermissions()).toContain(
      Permission.SecurityAdmin,
    );
    expect(new SecurityCase().getReadPermissions()).toContain(
      Permission.SecurityViewer,
    );
    expect(new SecurityPlaybookRun().getCreatePermissions()).toContain(
      Permission.CreateSecurityPlaybookRun,
    );
    expect(new SecurityPlaybookRun().getUpdatePermissions()).toContain(
      Permission.EditSecurityPlaybookRun,
    );
  });

  it("names the switches that open cases as the forms title them", () => {
    const sourceRows: Array<Array<string>> = rowsOf("Where cases come from");

    expect(column(sourceRows, 0)).toEqual([
      "Detection rules",
      "Threat intelligence",
      "Connected products",
      "Security products in your logs",
      "Entity risk",
      "People",
    ]);

    const rowNamed: (name: string) => Array<string> = (
      name: string,
    ): Array<string> => {
      const row: Array<string> | undefined = sourceRows.find(
        (candidate: Array<string>): boolean => {
          return candidate[0] === name;
        },
      );

      expect({ name, found: Boolean(row) }).toEqual({ name, found: true });

      return row as Array<string>;
    };

    const rules: string = flat(
      source(`${DASHBOARD}/Pages/SecurityEvents/DetectionRules.tsx`),
    );
    const feeds: string = flat(
      source(`${DASHBOARD}/Pages/SecurityEvents/ThreatIntel.tsx`),
    );
    const connections: string = flat(
      source(
        `${DASHBOARD}/Components/SecurityEvents/SecurityEventConnectionFormModal.tsx`,
      ),
    );

    /*
     * Both draw the shared On Match step (SecurityMatchActionFields), whose
     * first switch opens cases.
     */
    const onMatch: string = flat(
      source(
        `${DASHBOARD}/Components/SecurityEvents/SecurityMatchActionFields.ts`,
      ),
    );

    expect(onMatch).toContain(
      'title: "Open a Case on Match", stepId: "on-match",',
    );

    for (const form of [rules, feeds]) {
      expect(form).toContain('{ title: "On Match", id: "on-match" }');
      expect(form).toContain("...getSecurityMatchActionFields<");
    }

    for (const row of sourceRows.slice(0, 2)) {
      expect(row[2]).toMatch(
        /^\*\*Open a Case on Match\*\*, on the (rule|feed)'s \*\*On Match\*\* step$/,
      );
    }

    // Entity risk opens cases from Settings > Risk Scoring's one switch.
    const riskCopy: string = flat(
      source(
        `${DASHBOARD}/Components/SecurityEvents/EntityRisk/EntityRiskCopy.ts`,
      ),
    );

    expect(riskCopy).toContain(
      'export const RISK_CASES_CARD_TITLE: string = translationKey("Risk Cases");',
    );
    expect(rowNamed("Entity risk")[2]).toBe(
      "**Risk Cases**, under **Settings → Risk Scoring**",
    );

    expect(connections).toContain('title: "Open Cases From",');
    expect(connections).toContain(
      'initialValues["caseMinimumSeverity"] = "High";',
    );
    expect(connections).toContain('High: translationKey("High and above"),');
    expect(page).toContain(
      "A connection opens cases for **High and above** unless you choose another level",
    );

    /*
     * Your logs opens cases from the threats security products write in the
     * logs, with a dropdown of its own on the Your logs card: from High
     * unless someone picks another, and Never is the empty value.
     */
    const yourLogs: string = flat(
      source(
        `${DASHBOARD}/Components/SecurityEvents/SecurityLogsCaseSeverity.tsx`,
      ),
    );
    const yourLogsCard: string = flat(
      source(
        `${DASHBOARD}/Components/SecurityEvents/SecurityLogsSourceCard.tsx`,
      ),
    );

    expect(rowNamed("Security products in your logs")[2]).toBe(
      "**Open cases from** set to **Never**, on **Your logs**",
    );
    expect(yourLogs).toContain('{translator.translateText("Open cases from")}');
    expect(yourLogs).toContain('High: translationKey("High and above"),');
    expect(yourLogs).toContain(
      '[CASE_SEVERITY_NEVER]: translationKey("Never - events only"),',
    );
    expect(yourLogsCard).toContain("<SecurityLogsCaseSeverity");
    expect(
      new SecurityLogSource().getTableColumnMetadata("caseMinimumSeverity")
        .defaultValue,
    ).toBe("High");
    expect(page).toContain(
      "**Your logs** does the same for the threats in your logs.",
    );
  });

  it("maps severity to priority as a detection opening a case does", () => {
    for (const row of rowsOf("How detections are grouped")) {
      const severities: Array<string> = (row[0] as string)
        .split(/, | or /)
        .map((part: string): string => {
          return part.trim();
        });

      // The built-in priority of the severity's level, as a new project names it.
      for (const severity of severities) {
        expect([
          severity,
          priorityNameOf(securityCasePriorityLevelFromSeverity(severity)),
        ]).toEqual([severity, row[1]]);
      }
    }

    expect(page).toContain(
      "A case's priority comes from the detection's severity, at the project's built-in priority for that level, whatever you have named it:",
    );

    // Every OCSF severity is on the table.
    const listed: string = column(rowsOf("How detections are grouped"), 0).join(
      " ",
    );

    for (const severity of Object.values(OcsfSeverity)) {
      expect(listed).toContain(severity);
    }
  });

  it("lists a new project's case statuses, and the verdicts, as the case knows them", () => {
    const statusRows: Array<Array<string>> = rowsOf("Work a case");

    expect(column(statusRows, 0)).toEqual(
      DEFAULT_SECURITY_CASE_STATUSES.map(
        (status: DefaultSecurityCaseStatus): string => {
          return status.name;
        },
      ),
    );

    statusRows.forEach((row: Array<string>, index: number): void => {
      // The status's own description, without its full stop.
      expect(`${row[1]}.`).toBe(
        DEFAULT_SECURITY_CASE_STATUSES[index]!.description,
      );
    });

    expect(section(page, "Work a case")).toContain(
      "A new project's cases move through four statuses, which you can rename and add to (see [Case priorities and statuses](#case-priorities-and-statuses)).",
    );

    const verdictRows: Array<Array<string>> = rowsOf("Close a case");

    expect(column(verdictRows, 0)).toEqual(
      SECURITY_CASE_VERDICTS.map(
        (item: SecurityCaseVerdictDescription): string => {
          return item.verdict;
        },
      ),
    );

    verdictRows.forEach((row: Array<string>, index: number): void => {
      // The dialog's own description, without its full stop.
      expect(`${row[1]}.`).toBe(SECURITY_CASE_VERDICTS[index]!.description);
    });
  });

  it("lists a case's pages as its side menu has them, in its order, Advanced folded", () => {
    const sectionState: string = source(
      "Common/UI/Components/SideMenu/SideMenuSectionState.ts",
    );
    const foldedTitlesStart: number = sectionState.indexOf(
      "export const SECTION_TITLES_COLLAPSED_BY_DEFAULT",
    );
    const foldedTitles: string = sectionState.slice(
      foldedTitlesStart,
      sectionState.indexOf("];", foldedTitlesStart),
    );

    expect(foldedTitlesStart).toBeGreaterThan(0);
    expect(section(page, "Work a case")).toContain(
      "A case has a side menu of its own, as an incident has, and each part of the case is a page of its own:",
    );
    expect(page).toContain("| Side menu section | Pages |");
    expect(rowsOf("Work a case", 1)).toEqual(
      SECURITY_CASE_MENU.map(
        (menuSection: SecurityCaseMenuSection): Array<string> => {
          const pages: string = menuSection.items
            .map((item: SecurityCaseMenuItem): string => {
              return `**${item.title}**`;
            })
            .join(", ");

          // A section titled to fold (SideMenuSectionState) starts folded.
          return [
            `**${menuSection.title}**`,
            foldedTitles.includes(`"${menuSection.title}",`)
              ? `${pages}, folded until you click **${menuSection.title}**`
              : pages,
          ];
        },
      ),
    );

    // Each page is described, in the menu's order.
    const described: Array<string> = flat(section(page, "Work a case"))
      .split(" - **")
      .slice(1)
      .map((item: string): string => {
        return item.slice(0, item.indexOf("**"));
      })
      // The Overview's own cards, described beside it: not pages of the menu.
      .filter((title: string): boolean => {
        return (
          title !== "OneUptime AI" &&
          title !== "Impact" &&
          title !== "MITRE ATT&CK" &&
          title !== WHY_OPENED_TITLE &&
          title !== WAS_IT_A_BREACH &&
          title !== RESPONSE_TITLE
        );
      });

    expect(described).toEqual(
      SECURITY_CASE_MENU.flatMap(
        (menuSection: SecurityCaseMenuSection): Array<string> => {
          return menuSection.items.map((item: SecurityCaseMenuItem): string => {
            return item.title;
          });
        },
      ),
    );
  });

  /*
   * Why a case was opened and what to do about it (#9556, #9557): the
   * Overview's two cards, in the words they draw.
   */
  it("says what the Overview's Why This Case Was Opened card shows, in its own words", () => {
    const work: string = flat(section(page, "Work a case"));

    for (const words of [
      `**${WHY_OPENED_TITLE}**, on the **Overview**`,
      `**${WHAT_MATCHED_HEADING}**`,
      `**${EVENT_LINK_TRACE}**`,
      `**${EVENT_LINK_LOGS}**`,
      `**${EVENT_LINK_EXCEPTION}**`,
      `**${LOOK_NEXT_HEADING}**`,
      `**${OTHER_DETECTIONS_HEADING}**`,
    ]) {
      expect({ words, said: work.includes(words) }).toEqual({
        words,
        said: true,
      });
    }
  });

  /*
   * What a detection keeps when it fires (#9619), the log line an event
   * came from (#9620), and keeping an event on the case from the card
   * (#9622): said as the card and the server do them.
   */
  it("says a detection keeps the events it matched, up to the number it keeps, and how to keep one on the case", () => {
    const work: string = flat(section(page, "Work a case"));

    expect(work).toContain(
      `A detection keeps up to ${SECURITY_DETECTION_MATCHED_EVENTS_MAX} of the events it matched when it fires, and lists those, even once they are past their retention`,
    );
    /*
     * One firing's budget, shared by every group it fires for (#9795): the
     * most groups a run or a feed's check opens each keep their share.
     */
    const fewest: number = Math.min(
      getSecurityDetectionMatchedEventsShare(
        DETECTION_MAX_GROUPS_PER_EVALUATION,
      ).maxEvents,
      getSecurityDetectionMatchedEventsShare(
        THREAT_INTEL_MAX_INDICATORS_PER_EVALUATION,
      ).maxEvents,
    );

    expect(SECURITY_DETECTION_MATCHED_EVENTS_FIRING_MAX).toBe(1000);
    expect(work).toContain(
      `A rule that fires for many groups at once, a correlation rule too, keeps events for every one of them: at most 1,000 in all, so each keeps at least ${fewest}, and up to ${SECURITY_DETECTION_MATCHED_EVENTS_MAX} as it fires again.`,
    );
    expect(work).toContain(
      "the log line it came from opens in the Logs explorer at that line",
    );
    expect(work).toContain(
      `**${KEEP_ON_CASE}**, on its row or in its panel, keeps the event on the case's **${SECURITY_CASE_EVIDENCE_COPY.title}**, naming the detection that matched it`,
    );
    // The Evidence page names the way in too.
    expect(work).toContain(
      `or with **${KEEP_ON_CASE}** on an event a detection matched`,
    );
  });

  it("says a rule's own response steps lead the plan, and the library's rules come with theirs", () => {
    const work: string = flat(section(page, "Work a case"));

    expect(work).toContain(
      `The steps a detection rule carries of its own, written under **${RESPONSE_STEPS_TITLE}** on its form, come first in the part of the plan they go under, and the rule library's rules come with steps of their own.`,
    );
  });

  it("says what the Overview's Response Plan does, its sections in their order and its buttons by their words", () => {
    const work: string = flat(section(page, "Work a case"));

    expect(work).toContain(`**${RESPONSE_TITLE}**, on the **Overview**`);

    const phases: Array<string> = RESPONSE_PHASES.map(
      (phase: (typeof RESPONSE_PHASES)[number]): string => {
        return `**${RESPONSE_PHASE_TITLES[phase]}**`;
      },
    );
    const at: Array<number> = phases.map((words: string): number => {
      return work.indexOf(words);
    });

    expect(
      at.every((index: number): boolean => {
        return index > -1;
      }),
    ).toBe(true);
    expect(
      [...at].sort((a: number, b: number): number => {
        return a - b;
      }),
    ).toEqual(at);

    for (const words of [
      ACTION_ASSIGN_TO_ME,
      ACTION_ADD_EXCEPTION,
      ACTION_RUN_PLAYBOOK,
      ACTION_DECLARE_INCIDENT,
      ACTION_MARK_CONTAINED,
      ACTION_CLOSE_CASE,
      RESPONSE_BY_HAND,
      SECURITY_CASE_TASKS_COPY.title,
    ]) {
      expect({ words, said: work.includes(`**${words}**`) }).toEqual({
        words,
        said: true,
      });
    }
  });

  it("says how OneUptime checks a step: each state as the plan's chip names it, its buttons by their words, and where its docs link lands", () => {
    const heading: string = "How OneUptime checks a step";
    const checks: string = flat(section(page, heading));
    const states: Array<Array<string>> = rowsOf(heading);

    // Every state a check can be in, in the order the model lists them, as its chip draws it.
    expect(
      column(states, 0).map((cell: string): string => {
        return cell.replace(/\*\*/g, "");
      }),
    ).toEqual(
      SECURITY_CASE_STEP_CHECK_STATES.map((state: string): string => {
        return STEP_CHECK_STATE_LABELS[
          state as keyof typeof STEP_CHECK_STATE_LABELS
        ];
      }),
    );

    for (const words of [
      STEP_CHECK_CONFIRM,
      STEP_CHECK_DOCS_LINK,
      STEP_CHECK_HOW_WE_KNOW,
    ]) {
      expect({ words, said: checks.includes(`**${words}**`) }).toEqual({
        words,
        said: true,
      });
    }

    // A step OneUptime cannot tell about links here, to this section.
    expect(STEP_CHECK_DOCS_PATH).toBe(
      `/${PAGE}#${slugifyMarkdownHeading(heading)}`,
    );

    // The Response Plan points to it.
    expect(flat(section(page, "Work a case"))).toContain(
      `[${heading}](#${slugifyMarkdownHeading(heading)})`,
    );
  });

  it("says what OneUptime reads to check the Fix steps, and how much evidence proves a fix, as the checks hold it (#10347)", () => {
    const checks: string = flat(section(page, "How OneUptime checks a step"));
    const steps: Array<Array<string>> = rowsOf(
      "How OneUptime checks a step",
      1,
    );
    const fixWithAi: string =
      SECURITY_PLAYBOOK_ACTIONS.find(
        (definition: SecurityPlaybookActionDefinition): boolean => {
          return definition.type === SecurityPlaybookActionType.FixWithAi;
        },
      )?.title || "";

    // A row for each Fix step a check reads, as the registry holds them.
    for (const kind of [
      "fix:public-app",
      "fix:credentials",
      "fix:brute-force",
      // What the attack changed on accounts is read back too (#10603).
      "fix:account-changes",
    ]) {
      expect(getStepCheck(kind)?.kind).toBe(kind);
    }
    // A Fix step no check reads stays a person's, and has no row.
    expect(getStepCheck("fix:persistence")).toBeNull();
    expect(column(steps, 0)).toEqual(
      expect.arrayContaining([
        "Fix the route the attack went to",
        "Reset the password",
        "Make sure the accounts use MFA",
        "Undo what changed on the account",
      ]),
    );

    // How much evidence counts as proof, and how long the route is watched.
    expect(FIX_ROUTE_PROOF_CONFIDENCE).toBe(0.95);
    expect(FIX_ROUTE_MIN_PROOF).toBe(3);
    expect(FIX_ROUTE_WATCH_DAYS).toBe(7);
    expect(checks).toContain(
      `at least one would almost surely (${FIX_ROUTE_PROOF_CONFIDENCE * 100}%) have got through had nothing changed, and never fewer than ${FIX_ROUTE_MIN_PROOF}.`,
    );
    expect(checks).toContain(
      `watches the route for ${FIX_ROUTE_WATCH_DAYS} days after the fix ships`,
    );
    expect(checks).toContain("a deploy alone is not a fix");
    expect(checks).toContain(
      `the step stays **${STEP_CHECK_STATE_LABELS[SecurityCaseStepCheckState.LooksDone]}** for you to confirm`,
    );

    // The playbook step whose pull request is kept on the case, by its title.
    expect(fixWithAi).toBe("Fix the code with AI");
    expect(checks).toContain(
      `A pull request **${fixWithAi}** opened is kept on the case`,
    );
    expect(flat(section(page, "Responding through OneUptime"))).toContain(
      `Each pull request is kept on the case, and the Response Plan's Fix step reads whether it shipped and turned the attack away: see [How OneUptime checks a step](#how-oneuptime-checks-a-step).`,
    );

    // A pull request of a person's own, linked on the route's Fix step (#10604), by the button's words.
    expect(LINK_PULL_REQUEST).toBe("Link Pull Request");
    expect(checks).toContain(
      `one you linked with **${LINK_PULL_REQUEST}**, or any deploy`,
    );
    expect(checks).toContain(
      `**${LINK_PULL_REQUEST}**, on the route's Fix step, takes its address.`,
    );
    expect(checks).toContain(
      "Its repository must be connected under Code (GitHub, GitLab, Forgejo or Gitea)",
    );

    // What the account changes' check says, in the states the card draws (#10603).
    expect(checks).toContain(
      `the step looks done, never checked: a change made another way may not be in the case's events`,
    );
    for (const state of [
      SecurityCaseStepCheckState.NotDone,
      SecurityCaseStepCheckState.Regressed,
    ]) {
      expect(checks).toContain(`**${STEP_CHECK_STATE_LABELS[state]}**`);
    }
    expect(checks).toContain(
      `the ${ENTRA_ID_DIRECTORY_READ_PERMISSION} and ${ENTRA_ID_AUTHENTICATION_METHODS_PERMISSION} application permissions`,
    );

    // The permission the Entra ID MFA read asks for, as its client names it.
    expect(ENTRA_ID_AUTHENTICATION_METHODS_PERMISSION).toBe(
      "UserAuthenticationMethod.Read.All",
    );
    expect(checks).toContain(
      `takes the ${ENTRA_ID_AUTHENTICATION_METHODS_PERMISSION} application permission`,
    );
  });

  it("says the account changes' check reads a Google Workspace group with one more scope, and AWS IAM through the account's cloud connection with Security case checks on, as the readers ask for them (#10900, #10901)", () => {
    const checks: string = flat(section(page, "How OneUptime checks a step"));
    const undo: Array<string> | undefined = rowsOf(
      "How OneUptime checks a step",
      1,
    ).find((row: Array<string>): boolean => {
      return row[0] === "Undo what changed on the account";
    });
    const setting: string = securityCaseChecksField().title;
    const settingAnchor: string = slugifyMarkdownHeading(setting);

    // The row: every product it reads back in, and that what it cannot read comes with what to grant.
    expect(undo).toBeDefined();
    expect(undo![1]).toContain(
      "each read back in Okta, Microsoft Entra ID, Google Workspace or AWS IAM",
    );
    expect(undo![1]).toContain(
      "the step names one by one for you to confirm, with what to grant so it can",
    );
    expect(undo![1]).not.toContain("such as anything in AWS IAM");

    // Google Workspace's group: the one more scope its client asks for.
    expect(GOOGLE_WORKSPACE_DIRECTORY_GROUP_MEMBER_SCOPE).toBe(
      "https://www.googleapis.com/auth/admin.directory.group.member.readonly",
    );
    expect(checks).toContain(
      `in Google Workspace, the scopes [Containment](#containment) lists, and \`${GOOGLE_WORKSPACE_DIRECTORY_GROUP_MEMBER_SCOPE}\` for a group;`,
    );

    // AWS: the account's connection, the setting by the form's title, and the section that grants it.
    expect(setting).toBe("Security case checks");
    expect(checks).toContain(
      `in AWS, the account's [cloud connection](/docs/telemetry/cloud-accounts#${settingAnchor}) with **${setting}** on.`,
    );
    expect(
      scanMarkdown(readPage("en", "telemetry/cloud-accounts")).headings.some(
        (heading: DocsHeading): boolean => {
          return heading.level === 2 && heading.text === setting;
        },
      ),
    ).toBe(true);
    expect(checks).toContain(
      "Each change in AWS is read only through a cloud connection that reaches the account it was made in: the one whose **Cloud audit logs** read its CloudTrail event, a role in that account, your organization's, or an access key of that account.",
    );
    expect(checks).toContain(
      `A connection with **${setting}** off is asked nothing, so no refused call shows in your CloudTrail`,
    );
    // Where the link opens: the form to change it, else the list on it, named (#11553).
    expect(checks).toContain(
      `each change is marked undone, still there or yours to confirm, beside how to let OneUptime read the rest, which links to the connection under Cloud → Connect, or to Cloud → Connect to connect the account, if you can see it: to the connection's form if you may change it, and otherwise to the list of connections opened on that one, named, until you choose **${SHOW_ALL_CONNECTIONS}**.`,
    );
    expect(SHOW_ALL_CONNECTIONS).toBe("Show all connections");

    // The step's own lines name the setting, and the scope, as the docs do.
    expect(CHECK_ACCOUNT_CHANGES_FACT_AWS_NO_CONNECTION).toContain(
      `with ${setting} on.`,
    );
    expect(CHECK_ACCOUNT_CHANGES_FACT_AWS_NOT_GRANTED).toContain(
      `turn on ${setting}, and run the command it shows.`,
    );
    expect(CHECK_ACCOUNT_CHANGES_FACT_GOOGLE_GROUPS).toContain(
      "add the scope {{scope}} to the connection's domain-wide delegation",
    );
    // The line a check writes now says where the connection is, and links to it (#11376).
    expect(CHECK_ACCOUNT_CHANGES_FACT_GOOGLE_GROUPS_SCOPE).toContain(
      "add the scope {{scope}} to the domain-wide delegation of the Google Workspace connection under Security Events → Connections",
    );
    // The same way: its form, or the list on it for a reader who may only see it (#11553).
    expect(checks).toContain(
      "The line that says which scope a Google Workspace connection lacks links to that connection under Security Events → Connections the same way.",
    );

    // The Google Workspace page says where the scope is added, and why.
    const google: string = flat(
      readPage("en", "integrations/google-workspace"),
    );

    expect(google).toContain(
      `4. To let a [security case](/docs/telemetry/security-cases#${slugifyMarkdownHeading("How OneUptime checks a step")}) check that an account an attack added to a group was taken out of it, add \`${GOOGLE_WORKSPACE_DIRECTORY_GROUP_MEMBER_SCOPE}\` the same way.`,
    );
    expect(google).toContain(
      "Without it, the case names each such change for you to confirm, and says which scope to add, with a link to this connection's form under **Security Events → Connections** for someone who may change it.",
    );
  });

  it("says the account changes' check reads an attack's IAM role changes as the reader does, and that OneUptime never changes a role (#11038)", () => {
    const checks: string = flat(section(page, "How OneUptime checks a step"));
    const undo: Array<string> | undefined = rowsOf(
      "How OneUptime checks a step",
      1,
    ).find((row: Array<string>): boolean => {
      return row[0] === "Undo what changed on the account";
    });

    // Each of the role calls the step reads, named for what it does to a role.
    expect(Object.keys(AWS_IAM_ROLE_CHANGES)).toEqual([
      "CreateRole",
      "UpdateAssumeRolePolicy",
      "AttachRolePolicy",
      "PutRolePolicy",
    ]);
    expect(undo![1]).toContain(
      "and, in AWS, the roles it made, gave a policy or made trust someone else, each read back in Okta, Microsoft Entra ID, Google Workspace or AWS IAM.",
    );
    // The trust policy, held to the ones the attack set, as readIamTrust holds it - identity providers counted (#11378).
    expect(checks).toContain(
      "the role's trust policy now is held to the ones the attack set: undone once the role lets in none of the outside accounts or identity providers they let in, still there while it is the last one the attack set, and yours to confirm otherwise. OneUptime never deletes or edits a role.",
    );
    // The line the step says what to run again in is the one its words say.
    expect(CHECK_ACCOUNT_CHANGES_FACT_AWS_RUN_AGAIN).toContain(
      "run the command it shows again.",
    );
  });

  it("says whom a role lets in through an identity provider, and which way in it marks as open to anyone, as the trust policy reader holds them (#11378)", () => {
    const checks: string = flat(section(page, "How OneUptime checks a step"));

    expect(checks).toContain(
      "Under a role, the step names whom it lets in: the outside accounts its trust policy trusts, and each identity provider it lets in, such as GitHub Actions' OIDC provider, Google, Amazon Cognito or a SAML provider, with the claim its conditions hold the token to,",
    );

    // The example the docs quote is the line the step writes for such a trust.
    const example: string =
      "Tokens from token.actions.githubusercontent.com may assume the role Deploy when their sub matches repo:octo-org/app:*";

    expect(checks).toContain(`as in "${example}"`);
    expect(
      CHECK_ACCOUNT_CHANGE_PROVIDER_HELD.split("{{provider}}")
        .join("token.actions.githubusercontent.com")
        .split("{{account}}")
        .join("Deploy")
        .split("{{claim}}")
        .join("sub")
        .split("{{value}}")
        .join("repo:octo-org/app:*"),
    ).toBe(`${example}.`);

    const held: Array<string> = getAwsTrustedIdentityProviders({
      Version: "2012-10-17",
      Statement: {
        Effect: "Allow",
        Principal: {
          Federated:
            "arn:aws:iam::123456789012:oidc-provider/token.actions.githubusercontent.com",
        },
        Action: "sts:AssumeRoleWithWebIdentity",
        Condition: {
          StringLike: {
            "token.actions.githubusercontent.com:sub": "repo:octo-org/app:*",
          },
        },
      },
    }).map((provider: { reach: AwsIdentityProviderReach }): string => {
      return provider.reach;
    });

    expect(held).toEqual([AwsIdentityProviderReach.Limited]);

    // What is marked, by the claims the docs name for each provider.
    expect(checks).toContain(
      "A way in open to anyone is marked: a trust policy that trusts every AWS account, one that lets in GitHub Actions or another provider every organization shares without limiting the claim that tells organizations apart (`sub` for GitHub Actions, `aud` for Amazon Cognito and Google), even with a wildcard where the organization goes, and one that lets in a provider of your own without limiting `sub` or `aud`.",
    );

    // A provider of your own: `sub` or `aud` holds it, AWS STS's own audience does not.
    const ownProvider: (condition: JSONObject) => string = (
      condition: JSONObject,
    ): string => {
      return getAwsTrustedIdentityProviders({
        Version: "2012-10-17",
        Statement: {
          Effect: "Allow",
          Principal: {
            Federated:
              "arn:aws:iam::123456789012:oidc-provider/oidc.example.com",
          },
          Action: "sts:AssumeRoleWithWebIdentity",
          Condition: condition,
        },
      })[0]!.reach;
    };

    expect(
      ownProvider({ StringEquals: { "oidc.example.com:sub": "deploy" } }),
    ).toBe(AwsIdentityProviderReach.Limited);
    expect(
      ownProvider({ StringEquals: { "oidc.example.com:aud": "my-app" } }),
    ).toBe(AwsIdentityProviderReach.Limited);
    expect(
      ownProvider({
        StringEquals: { "oidc.example.com:aud": "sts.amazonaws.com" },
      }),
    ).toBe(AwsIdentityProviderReach.Anyone);
    expect(
      AWS_SHARED_IDENTITY_PROVIDERS["token.actions.githubusercontent.com"]![0],
    ).toBe("sub");
    expect(
      AWS_SHARED_IDENTITY_PROVIDERS["cognito-identity.amazonaws.com"],
    ).toEqual(["aud"]);
    expect(AWS_SHARED_IDENTITY_PROVIDERS["accounts.google.com"]).toEqual([
      "aud",
    ]);
    expect(
      isAwsIdentityProviderOpen({
        reach: AwsIdentityProviderReach.AnyOrganization,
      }),
    ).toBe(true);
  });

  it("says an inline policy the attack wrote is read by its document, as the reader reads it (#11377)", () => {
    const checks: string = flat(section(page, "How OneUptime checks a step"));

    expect([...AWS_IAM_INLINE_POLICY_CALLS]).toEqual([
      "PutUserPolicy",
      "PutRolePolicy",
    ]);
    expect(checks).toContain(
      "An inline policy the attack wrote, to a user or a role, is read by its document, since writing one replaces the document of a policy of that name: still there while its document is the one the attack wrote, and undone once the policy is deleted or its document is another, such as the old one put back.",
    );
    /*
     * A longer one is read whole again from the account's event history
     * (#11551), with the read of what changed every connection has.
     */
    expect(SECURITY_CASE_EVENT_SNAPSHOT_ATTRIBUTE_VALUE_MAX_LENGTH).toBe(1000);
    expect(checks).toContain(
      "OneUptime keeps the first 1,000 characters of each value of a CloudTrail event, so it reads a longer document, or a longer trust policy, whole again from the account's CloudTrail event history, which keeps 90 days.",
    );
    expect(checks).toContain(
      "You confirm it when OneUptime cannot tell: AWS refused to read the document, the event history no longer has the attack's, or the policy is back to one the case's events show written earlier, which may be the old one or the attack's first.",
    );
    expect(AWS_READ_ONLY_ACTIONS).toContain("cloudtrail:LookupEvents");
    expect(AWS_SECURITY_CASE_CHECKS_ACTIONS).not.toContain(
      "cloudtrail:LookupEvents",
    );
    expect(flat(readPage("en", "telemetry/cloud-accounts"))).toContain(
      "A document the attack wrote that is longer than the 1,000 characters OneUptime keeps of a CloudTrail event is read whole again from the account's CloudTrail event history, with the `cloudtrail:LookupEvents` every connection has to read what changed.",
    );
  });

  it("names the switch that marks a case Contained once its containment is verified as the Case Statuses page titles it, and who may turn it off", () => {
    const checks: string = flat(section(page, "How OneUptime checks a step"));
    const statusesPage: string = source(
      `${DASHBOARD}/Pages/SecurityEvents/Settings/CaseStatuses.tsx`,
    );

    expect(statusesPage).toContain('"Mark Cases Contained When Verified"');
    expect(checks).toContain(
      "**Mark Cases Contained When Verified**, under **Products → Security Events → Settings → Case Statuses**",
    );

    // On in every project; only a Project Owner or Project Admin changes it.
    expect(checks).toContain("The setting is on in every project");
    expect(checks).toContain(
      "a Project Owner or Project Admin can turn it off",
    );
    expect(
      new Project().getColumnAccessControlFor(
        "markSecurityCaseContainedWhenVerified",
      )?.update,
    ).toEqual([Permission.ProjectOwner, Permission.ProjectAdmin]);
  });

  it("says what the case's header keeps on every page, and where a link to the case lands", () => {
    const header: string = flat(
      source(`${DASHBOARD}/Components/SecurityCase/SecurityCaseHeader.tsx`),
    );

    for (const action of [
      "Assign to Me",
      "Run Playbook",
      "Declare Incident",
      "Close Case",
    ]) {
      expect(header).toContain(`title: "${action}",`);
    }
    expect(header).toContain(
      '<MoreMenuSection key="priority" title="Set priority">',
    );
    // The ⋯'s items, in the menu's order after its priority section.
    const more: Array<string> = [
      'text="Assign to Someone Else"',
      'text="Change Status"',
      'text="Edit Case"',
      'text="Delete Case"',
    ];

    for (const item of more) {
      expect(header).toContain(item);
    }
    expect(
      more.map((item: string): number => {
        return header.indexOf(item);
      }),
    ).toEqual(
      [...more]
        .map((item: string): number => {
          return header.indexOf(item);
        })
        .sort((a: number, b: number): number => {
          return a - b;
        }),
    );
    expect(flat(section(page, "Work a case"))).toContain(
      "Every page keeps the case's header on top: its number, priority, status and title, **Assign to Me**, **Run Playbook**, **Declare Incident** and **Close Case**, and in the ⋯ menu beside them **Set priority**, **Assign to Someone Else**, **Change Status**, **Edit Case** and **Delete Case**. So the case can be worked from any of its pages, and a link to the case still opens its **Overview**.",
    );

    // The case's own address is its Overview, the first entry of its menu.
    expect(SECURITY_CASE_MENU[0]?.items[0]).toEqual(
      expect.objectContaining({
        page: PageMap.SECURITY_CASE_VIEW,
        title: "Overview",
      }),
    );
    expect(source(`${DASHBOARD}/Utils/RouteMap.ts`)).toContain(
      "[PageMap.SECURITY_CASE_VIEW]: `cases/${RouteParams.ModelID}`,",
    );
  });

  it("says how a case is worked from the queue's lists, as their rows and Bulk Actions offer it", () => {
    const queue: string = flat(section(page, "Work cases from the queue"));
    const statuses: ReturnType<typeof buildDefaultTestStatuses> =
      buildDefaultTestStatuses();
    const openCase: SecurityCase = new SecurityCase();
    openCase.securityCaseStatusId = testStatusId(SecurityCaseStage.New);
    const closedCase: SecurityCase = new SecurityCase();
    closedCase.securityCaseStatusId = testStatusId(SecurityCaseStage.Closed);
    const someone: string = "80000000-0000-4000-8000-000000000001";
    const team: string = "81000000-0000-4000-8000-000000000001";

    // The row's ⋯ moves, by the names the Dashboard draws, in its order.
    expect(queue).toContain(
      `the ⋯ menu on a case's row has **${ASSIGN_TO_ME}**, **${ASSIGN_TO_SOMEONE_ELSE}**, **${CHANGE_STATUS}** and **${CHANGE_PRIORITY}**.`,
    );
    // The bulk bar's own button.
    expect(
      source("Common/UI/Components/BulkUpdate/BulkUpdateForm.tsx"),
    ).toContain('tx("Bulk Actions")');
    expect(queue).toContain(
      "select them and use the same actions under **Bulk Actions**: it says which cases it changed, and which it left as they were, and why.",
    );

    // A person, or a team whose case waits under Unassigned.
    expect(queue).toContain(
      `use **${ASSIGN_TO_SOMEONE_ELSE}** and pick one person, or a team. A team's case waits under **Unassigned** until someone on the team takes it.`,
    );
    expect(getSecurityCaseAssignWrite({ teamId: team })).toEqual({
      assignedToTeamId: team,
      assignedToUserId: null,
    });
    const unassigned: SecurityCaseQueueView | undefined =
      SECURITY_CASE_QUEUE_VIEWS.find((view: SecurityCaseQueueView): boolean => {
        return view.key === "unassigned";
      });
    expect(unassigned?.title).toBe("Unassigned");
    expect(
      getSecurityCaseQueueQuery("unassigned", new ObjectID(someone), statuses)[
        "assignedToUserId"
      ],
    ).toBeInstanceOf(IsNull);

    // Closing asks what Close Case asks.
    expect(queue).toContain(
      "A status that closes a case asks for a verdict and a closing note, as **Close Case** does.",
    );
    expect(
      doesStatusCloseSecurityCase({
        securityCase: openCase,
        statusId: testStatusId(SecurityCaseStage.Closed).toString(),
        statuses: statuses,
      }),
    ).toBe(true);

    // Nobody takes a closed case: it is reopened first.
    expect(queue).toContain(
      `A closed case is not assigned to anyone. To work it again, reopen it with **${CHANGE_STATUS}**.`,
    );
    expect(
      isAssignToMeOffered({
        securityCase: closedCase,
        statuses: statuses,
        myUserId: someone,
      }),
    ).toBe(false);
    expect(
      isAssignToSomeoneElseOffered({
        securityCase: closedCase,
        statuses: statuses,
      }),
    ).toBe(false);
    expect(
      SECURITY_CASE_QUEUE_VIEWS.find((view: SecurityCaseQueueView): boolean => {
        return view.key === "closed";
      })?.canAssignToSomeoneElse,
    ).toBe(false);
  });

  it("says the menu counts the runs waiting for an approval, and what deleting a case takes with it", () => {
    const playbookRuns: SecurityCaseMenuItem | undefined =
      SECURITY_CASE_MENU.flatMap(
        (menuSection: SecurityCaseMenuSection): Array<SecurityCaseMenuItem> => {
          return menuSection.items;
        },
      ).find((item: SecurityCaseMenuItem): boolean => {
        return item.title === "Playbooks";
      });

    expect(playbookRuns?.badge).toBe("runsWaitingForApproval");
    expect(
      flat(
        source(
          `${DASHBOARD}/Components/SecurityCase/SecurityCaseMenuBadgeCount.ts`,
        ),
      ),
    ).toContain('getSecurityPlaybookRunView("waiting").query');
    expect(page).toContain(
      "While runs wait, the menu shows how many beside **Playbooks**.",
    );

    expect(
      flat(source(`${DASHBOARD}/Pages/SecurityEvents/CaseView/Delete.tsx`)),
    ).toContain(
      "{{case}} and its detections, notes, timeline and playbook runs are deleted for good. To keep the record, close it with a verdict instead.",
    );
    expect(page).toContain(
      "- **Delete Case**: deletes the case and its detections, notes, timeline and playbook runs for good. To keep the record, close it with a verdict instead.",
    );
  });

  it("opens the case priorities and statuses where the menu puts them, folded under Settings", () => {
    const settings: SecurityEventsMenuSection | undefined =
      SECURITY_EVENTS_MENU.find((menu: SecurityEventsMenuSection): boolean => {
        return menu.title === "Settings";
      });

    expect(
      settings?.items.map((item: SecurityEventsMenuItem): string => {
        return item.title;
      }),
    ).toEqual([
      STATE_SETTINGS_COPY[StateListType.SecurityCasePriority].title,
      // How fast a case at each priority must be worked, beside the priorities.
      RESPONSE_TARGETS_COPY.title,
      STATE_SETTINGS_COPY[StateListType.SecurityCaseStatus].title,
      // The project's own case fields, note templates and case numbers.
      "Custom Fields",
      "Note Templates",
      "Numbering",
      // When an entity's risk opens a case (Entity Risk's docs page).
      "Risk Scoring",
      // A person erased on request (Security Events' Erase a person, #10908).
      "Erasure Requests",
    ]);
    expect(settings?.startsCollapsed).toBe(true);
    expect(flat(section(page, "Case priorities and statuses"))).toContain(
      "Each project keeps its own case priorities and statuses, under **Products → Security Events → Settings → Case Priorities** and **Case Statuses**.",
    );
  });

  it("describes the case custom fields, note templates and numbering where the menu puts them, in its order", () => {
    const setup: string = flat(
      section(page, "Custom fields, note templates and numbering"),
    );
    const settings: SecurityEventsMenuSection | undefined =
      SECURITY_EVENTS_MENU.find((menu: SecurityEventsMenuSection): boolean => {
        return menu.title === "Settings";
      });
    const titles: Array<string> = (settings?.items || []).map(
      (item: SecurityEventsMenuItem): string => {
        return item.title;
      },
    );

    expect(setup).toContain(
      "Three more settings make cases your project's own, under **Products → Security Events → Settings**:",
    );
    // One item each, in the menu's order, by the menu's own titles.
    const described: Array<string> = setup
      .split(" - **")
      .slice(1)
      .map((item: string): string => {
        return item.slice(0, item.indexOf("**"));
      });
    expect(described).toEqual(["Custom Fields", "Note Templates", "Numbering"]);
    expect(
      titles.slice(
        titles.indexOf("Custom Fields"),
        titles.indexOf("Numbering") + 1,
      ),
    ).toEqual(described);
  });

  it("says where a case's own fields are filled in and shown, as the pages draw them", () => {
    const setup: string = flat(
      section(page, "Custom fields, note templates and numbering"),
    );
    const advanced: SecurityCaseMenuSection | undefined =
      SECURITY_CASE_MENU.find((menuSection: SecurityCaseMenuSection) => {
        return menuSection.title === "Advanced";
      });

    // The case's page, under Advanced, and its button (CustomFieldsDetail).
    expect(
      advanced?.items.map((item: SecurityCaseMenuItem): string => {
        return item.title;
      }),
    ).toContain("Custom Fields");
    expect(setup).toContain(
      "A case's **Custom Fields** page, under **Advanced**, lists every field with the case's value, and **Edit Fields** changes them.",
    );
    expect(
      source("Common/UI/Components/CustomFields/CustomFieldsDetail.tsx"),
    ).toContain('title: "Edit Fields",');
    // The Overview's last card, while the project has a field.
    const overview: string = source(
      `${DASHBOARD}/Pages/SecurityEvents/CaseView/Index.tsx`,
    );
    expect(overview).toContain("customFieldType={SecurityCaseCustomField}");
    expect(flat(section(page, "Work a case"))).toContain(
      "Once the project has a field, the **Overview** shows them too, in its last card.",
    );
    // A column of the queue's, picked in Columns.
    expect(
      source(`${DASHBOARD}/Components/SecurityCase/SecurityCasesTable.tsx`),
    ).toContain("customFieldsModelType={SecurityCaseCustomField}");
    expect(
      source("Common/UI/Components/Table/TableHeaderControls.tsx"),
    ).toContain('translationKey("Columns")');
    expect(setup).toContain(
      "In the queue's lists, each field is a column you can turn on in **Columns**.",
    );
  });

  it("says where note templates are picked, as the composer offers them", () => {
    const setup: string = flat(
      section(page, "Custom fields, note templates and numbering"),
    );
    const menu: string = source(
      `${DASHBOARD}/Components/EventNotes/NoteTemplateMenu.tsx`,
    );
    const kind: string = flat(
      source(`${DASHBOARD}/Components/SecurityCase/SecurityCaseNoteKind.ts`),
    );

    expect(menu).toContain('tx("Templates")');
    expect(menu).toContain('tx("Manage templates")');
    // The case's composer offers the case templates, and links to their list.
    expect(kind).toContain("modelType: SecurityCaseNoteTemplate,");
    expect(kind).toContain("PageMap.SECURITY_EVENTS_SETTINGS_NOTE_TEMPLATES");
    expect(setup).toContain(
      "On a case's **Private Notes**, the composer's **Templates** menu puts one in the note, to edit before it is posted, and **Manage templates** opens the list.",
    );
  });

  it("gives the case numbers' prefix and next number as the Numbering page sets them", () => {
    const setup: string = flat(
      section(page, "Custom fields, note templates and numbering"),
    );
    const prefixColumn: string = SECURITY_CASE_NUMBER_PREFIXES.rows[0]!.column;

    // CASE- in CASE-42, the prefix every project starts with.
    expect(SECURITY_CASE_NUMBER_PREFIX).toBe("CASE-");
    expect(formatSecurityCaseNumber(42)).toBe("CASE-42");
    expect(prefixColumn).toBe("securityCaseNumberPrefix");
    expect(
      new Project().getTableColumnMetadata("securityCaseNumberPrefix")
        .defaultValue,
    ).toBe(SECURITY_CASE_NUMBER_PREFIX);
    expect(setup).toContain(
      "the text in front of case numbers, `CASE-` in `CASE-42` unless you set your own, and the number the next case gets.",
    );
    // What the cards say: only new cases take a change; a start counts on from the highest.
    expect(SECURITY_CASE_NUMBER_PREFIXES.editDescription).toBe(
      "Only new cases use the new prefix. Existing cases keep their numbers.",
    );
    expect(SECURITY_CASE_NEXT_NUMBERS.cardDescription).toContain(
      "Moving from another tool? Start after its last number, so a number never means two cases.",
    );
    expect(setup).toContain(
      "Moving from another tool? Start after its last case number, so a number never means two cases. A new prefix or start applies to new cases only, and a start must be higher than the highest number used so far.",
    );
  });

  it("says who manages the case setup, and on which plan, as the models allow", () => {
    const setup: string = flat(
      section(page, "Custom fields, note templates and numbering"),
    );
    const fields: SecurityCaseCustomField = new SecurityCaseCustomField();
    const templates: SecurityCaseNoteTemplate = new SecurityCaseNoteTemplate();
    const caseFieldsColumn: Array<Permission> =
      new SecurityCase().getColumnAccessControlFor("customFields")?.update ||
      [];
    const prefixColumn: Array<Permission> =
      new Project().getColumnAccessControlFor("securityCaseNumberPrefix")
        ?.update || [];

    for (const model of [fields, templates]) {
      expect(model.getCreatePermissions()).toContain(Permission.SecurityAdmin);
      expect(model.getCreatePermissions()).not.toContain(
        Permission.SecurityMember,
      );
      expect(model.getReadPermissions()).toContain(Permission.SecurityMember);
      expect(model.getCreateBillingPlan()).toBe(PlanType.Growth);
    }
    // A Security Member fills in a case's fields; numbering is the project's.
    expect(caseFieldsColumn).toContain(Permission.SecurityMember);
    expect(prefixColumn).toEqual(
      expect.arrayContaining([
        Permission.ProjectOwner,
        Permission.ProjectAdmin,
      ]),
    );
    expect(prefixColumn).not.toContain(Permission.SecurityAdmin);
    expect(setup).toContain(
      "A Security Admin manages the custom fields and note templates, and a Security Member fills in a case's fields; on OneUptime Cloud they take the Growth plan or above. Numbering is set by a Project Owner or Project Admin, as it is for incidents and alerts.",
    );
  });

  it("gives a new project's response targets as its priorities start with them, and where they are set", () => {
    const targets: string = flat(section(page, "Response targets"));
    const rows: Array<Array<string>> = rowsOf("Response targets");

    expect(targets).toContain(
      `A response target is how fast a case must be worked: **${RESPONSE_TARGETS_COPY.acknowledgeColumn}**, how long a new case may wait for someone to take it on, and **${RESPONSE_TARGETS_COPY.containColumn}**, how long it may take to be contained or closed.`,
    );
    // Where the menu puts the page, under the title it draws.
    expect(targets).toContain(
      `Each case priority has its own, under **Products → Security Events → Settings → ${RESPONSE_TARGETS_COPY.title}**`,
    );
    // The duration field's units, and the longest target it keeps: a year.
    expect(
      [
        RESPONSE_TARGET_DURATION_COPY.minutes,
        RESPONSE_TARGET_DURATION_COPY.hours,
        RESPONSE_TARGET_DURATION_COPY.days,
      ].map((unit: string): string => {
        return unit.toLowerCase();
      }),
    ).toEqual(["minutes", "hours", "days"]);
    expect(targets).toContain("in minutes, hours or days, up to a year");
    expect(MAX_SECURITY_CASE_TARGET_IN_MINUTES).toBe(365 * 24 * 60);

    // A new project's priorities, with the targets they start with.
    expect(rows).toEqual(
      DEFAULT_SECURITY_CASE_PRIORITIES.map(
        (priority: DefaultSecurityCasePriority): Array<string> => {
          return [
            priority.name,
            priority.acknowledgeWithinInMinutes === null
              ? RESPONSE_TARGETS_COPY.noTarget
              : describeTargetDuration(priority.acknowledgeWithinInMinutes),
            priority.containWithinInMinutes === null
              ? RESPONSE_TARGETS_COPY.noTarget
              : describeTargetDuration(priority.containWithinInMinutes),
          ];
        },
      ),
    );

    // At risk in the last fifth of a target.
    expect(SECURITY_CASE_TARGET_AT_RISK_FRACTION).toBe(0.2);
    expect(targets).toContain(
      "In the last fifth of a target, the case is about to miss it",
    );
    // The lists' column, by its title.
    expect(targets).toContain(
      `a **${RESPONSE_TARGETS_COPY.dueColumn}** column you can turn on and sort by`,
    );
  });

  it("names the Evidence and Tasks pages' buttons as they draw them, and what the menu counts", () => {
    const work: string = flat(section(page, "Work a case"));

    expect(SECURITY_CASE_EVIDENCE_COPY.title).toBe("Evidence");
    expect(work).toContain(
      `**${SECURITY_CASE_EVIDENCE_COPY.addFile}** uploads a file of up to 10 MB`,
    );
    expect(work).toContain(
      `**${SECURITY_CASE_EVIDENCE_COPY.addLink}** points to evidence kept somewhere else`,
    );
    expect(SECURITY_CASE_TASKS_COPY.title).toBe("Tasks");
    expect(
      SECURITY_CASE_MENU.flatMap(
        (menuSection: SecurityCaseMenuSection): Array<SecurityCaseMenuItem> => {
          return menuSection.items;
        },
      ).find((item: SecurityCaseMenuItem): boolean => {
        return item.title === SECURITY_CASE_TASKS_COPY.title;
      })?.badge,
    ).toBe("openTasks");
    expect(work).toContain(
      "the menu shows how many tasks are open beside **Tasks**.",
    );
    expect(flat(section(page, "Close a case"))).toContain(
      "While tasks on the case are still open, **Close Case** says how many.",
    );
  });

  it("says what each built-in status and priority does, and that they keep their order", () => {
    const builtInRows: Array<Array<string>> = rowsOf(
      "Case priorities and statuses",
    );
    const statuses: Record<string, string> = {
      "The new status": SECURITY_CASE_STAGE_FLAGS.New,
      "The acknowledged status": SECURITY_CASE_STAGE_FLAGS.Acknowledged,
      "The contained status": SECURITY_CASE_STAGE_FLAGS.Contained,
      "The closed status": SECURITY_CASE_STAGE_FLAGS.Closed,
    };
    const priorityRow: string = `The ${sentenceList(
      DEFAULT_SECURITY_CASE_PRIORITIES.map(
        (priority: DefaultSecurityCasePriority): string => {
          return priority.name;
        },
      ),
    )} priorities`;

    expect(column(builtInRows, 0)).toEqual([
      ...Object.keys(statuses),
      priorityRow,
    ]);

    // Every built-in flag is one the lists keep in order, and the archive refuses.
    for (const [type, listType, flags] of [
      [
        ArchivableValueType.SecurityCaseStatus,
        StateListType.SecurityCaseStatus,
        Object.values(statuses),
      ],
      [
        ArchivableValueType.SecurityCasePriority,
        StateListType.SecurityCasePriority,
        Object.values(SECURITY_CASE_PRIORITY_LEVEL_FLAGS),
      ],
    ] as Array<[ArchivableValueType, StateListType, Array<string>]>) {
      expect(STATE_LISTS[listType].keepsBuiltInOrder).toBe(true);
      expect(
        ARCHIVABLE_VALUES[type].protections
          .map((protection: ArchivableValueProtection): string => {
            return protection.column;
          })
          .sort(),
      ).toEqual([...flags].sort());
    }

    // A case someone opens starts at the medium priority.
    expect(
      (
        SecurityCasePriorities.getDefaultPriority(
          buildDefaultTestPriorities(),
        ) as SecurityCasePriority
      ).name,
    ).toBe(priorityNameOf(SecurityCasePriorityLevel.Medium));
    expect(builtInRows[4]![1]).toContain(
      `a case someone opens starts at ${priorityNameOf(SecurityCasePriorityLevel.Medium)}`,
    );
    expect(page).toContain(
      "They can be renamed and recolored, but not deleted or archived, and they keep their order:",
    );
  });

  it("says where a value you add goes, and names the settings pages' columns and archive as they draw them", () => {
    const text: string = flat(section(page, "Case priorities and statuses"));
    const statusCopy: StateSettingsPageCopy =
      STATE_SETTINGS_COPY[StateListType.SecurityCaseStatus];
    const priorityCopy: StateSettingsPageCopy =
      STATE_SETTINGS_COPY[StateListType.SecurityCasePriority];

    // A status goes just above the closed one; a priority to the end.
    expect(STATE_LISTS[StateListType.SecurityCaseStatus].insertAboveFlag).toBe(
      SECURITY_CASE_STAGE_FLAGS.Closed,
    );
    expect(
      STATE_LISTS[StateListType.SecurityCasePriority].insertAboveFlag,
    ).toBeUndefined();
    expect(text).toContain(
      "A status you add goes just above the closed status",
    );
    expect(text).toContain("A priority you add goes to the end");

    expect(statusCopy.countsAs?.title).toBe("Counts as");
    expect(text).toContain("as the **Counts as** column shows");
    expect(priorityCopy.builtInColumn?.title).toBe("Detection severity");
    expect(text).toContain(
      "the **Detection severity** column shows which detections",
    );

    expect(
      ARCHIVABLE_VALUE_COPY[ArchivableValueType.SecurityCaseStatus]
        .archivedTitle,
    ).toBe("Archived Case Statuses");
    expect(
      ARCHIVABLE_VALUE_COPY[ArchivableValueType.SecurityCasePriority]
        .archivedTitle,
    ).toBe("Archived Case Priorities");
    expect(text).toContain(
      "Archived values are listed in the folded **Archived Case Statuses** or **Archived Case Priorities** section under the table, where **Unarchive** puts one back.",
    );
    expect(text).toContain(
      "**Delete** is refused while cases have the value or a playbook runs from the priority.",
    );
  });

  it("says how far back a case's entities' activity goes", () => {
    // Read as text: the pages are React, and hold the numbers as constants.
    expect(
      flat(
        source(
          `${DASHBOARD}/Components/SecurityCase/SecurityCaseEntitiesCard.tsx`,
        ),
      ),
    ).toContain("export const ENTITY_ACTIVITY_HOURS: number = 24 * 7;");
    expect(page).toContain(
      "with their activity across all your security events in the last 7 days",
    );
    // A lookup reads 30 days, and the page says so.
    expect(
      flat(
        source(
          `${DASHBOARD}/Components/SecurityEvents/EntityRisk/EntityRiskCopy.ts`,
        ),
      ),
    ).toContain("export const ENTITY_LOOKUP_HOURS: number = 30 * 24;");
    expect(page).toContain("looks any value up across 30 days of events");
    // No ranking over a day, a week or a month is left to describe.
    expect(page).not.toContain("over the last day, week or month");
  });

  it("lists the triggers a playbook runs on, under the name the form gives them", () => {
    expect(column(rowsOf("When a playbook runs"), 0)).toEqual([
      ...SECURITY_PLAYBOOK_TRIGGERS,
    ]);
    expect(page).toContain("| Trigger | When it runs |");
    expect(page).toContain("that its **Trigger** fits");
    expect(
      flat(source(`${DASHBOARD}/Pages/SecurityEvents/Playbooks.tsx`)),
    ).toContain('field: { trigger: true }, stepId: "when", title: "Trigger",');
  });

  it("lists every step a playbook can take, by category and title, in the picker's order", () => {
    const stepRows: Array<Array<string>> = rowsOf("Steps");

    expect(
      stepRows.map((row: Array<string>): [string, string] => {
        return [row[0] as string, row[1] as string];
      }),
    ).toEqual(
      SECURITY_PLAYBOOK_ACTIONS.map(
        (action: SecurityPlaybookActionDefinition): [string, string] => {
          return [action.category, action.title];
        },
      ),
    );
  });

  it("gives the step limit, and the steps that wait for approval by default", () => {
    expect(page).toContain(
      `A playbook has at most ${SECURITY_PLAYBOOK_MAX_STEPS} steps.`,
    );

    const disruptive: Array<SecurityPlaybookActionDefinition> =
      SECURITY_PLAYBOOK_ACTIONS.filter(
        (action: SecurityPlaybookActionDefinition): boolean => {
          return action.isDisruptive;
        },
      );

    /*
     * Okta (2), CrowdStrike, Defender, NeuVector (#11883), Microsoft Entra ID
     * (2), Google Workspace (2), and blocking an address (#10342).
     */
    expect(disruptive).toHaveLength(10);
    expect(
      disruptive.every((action: SecurityPlaybookActionDefinition): boolean => {
        return action.category === SecurityPlaybookActionCategory.Contain;
      }),
    ).toBe(true);
    expect(page).toContain(
      "The ten steps that cut someone off always do, unless a Security Admin turns it off.",
    );
    expect(flat(section(page, "Approval"))).toContain(
      "The ten steps that cut someone off wait for approval.",
    );
  });

  /*
   * #10342: a case's address is blocked from its Response Plan in one
   * click, through the playbook engine, with the words its card draws.
   */
  it("says how an address is blocked from a case, in the words the step and its menu draw", () => {
    const text: string = flat(section(page, "Block an address from a case"));

    expect(ACTION_BLOCK_FOR_A_DAY).toBe("Block for 24 Hours");
    expect(BLOCK_CHALLENGE_INSTEAD).toBe("Challenge Instead");
    expect(BLOCK_FOR_SEVEN_DAYS).toBe("Block for 7 Days");
    expect(BLOCK_UNTIL_LIFTED).toBe("Block Until Lifted");
    expect(BLOCK_HELP_SHOW).toBe("How to Block It");
    expect(BLOCK_FROM_CASE_MENU_ITEM).toBe("Block…");

    for (const words of [
      `**${ACTION_BLOCK_FOR_A_DAY}**`,
      `**${BLOCK_CHALLENGE_INSTEAD}**`,
      `**${BLOCK_FOR_SEVEN_DAYS}**`,
      `**${BLOCK_UNTIL_LIFTED}**`,
      `**${BLOCK_HELP_SHOW}**`,
      `**${BLOCK_FROM_CASE_MENU_ITEM}**`,
      "**Lift**",
    ]) {
      expect(text).toContain(words);
    }

    // The approval rule is a playbook's: someone else's, unless the person may turn it off.
    expect(text).toContain(
      "It waits for someone else's approval, unless you are a Security Admin, a Project Admin or a Project Owner.",
    );
    // A block nothing enforces fails a playbook's step, in the step's own words.
    expect(flat(section(page, "Containment"))).toContain(
      `"${NOT_ENFORCED_ANYWHERE_ERROR}"`,
    );
  });

  it("says when a step runs and whether it carries on wait under More fields, as the step's dialog folds them", () => {
    const dialog: string = flat(
      source(
        `${DASHBOARD}/Components/SecurityPlaybook/SecurityPlaybookStepDialog.tsx`,
      ),
    );
    const steps: string = flat(section(page, "Steps"));

    // Both fold into the dialog's More fields (getAdvancedFormSection).
    expect(dialog).toContain(
      "const howItRuns: FormFieldCollapsibleSection<JSONObject> = getAdvancedFormSection<JSONObject>();",
    );

    for (const title of ["Run This Step", "Carry On If It Fails"]) {
      const field: string = dialog.slice(dialog.indexOf(`title: "${title}",`));

      expect(field.slice(0, field.indexOf("}, {"))).toContain(
        "collapsibleSection: howItRuns,",
      );
    }

    expect(steps).toContain(
      "- **Run This Step**: **Always**, or only after results of steps before it, such as **Check entities against threat intel** finding a known-bad entity;",
    );
    expect(steps).toContain(
      "Off, a failed step stops the run. It waits under **More fields**, with **Run This Step**.",
    );
    // The old switch is gone from the dialog, and from the page.
    expect(dialog).not.toContain('title: "Only If Threat Intel Matched"');
    expect(page).not.toContain("**Only If Threat Intel Matched**");
  });

  it("lists the results each step before offers to wait on, as Run This Step words them", () => {
    const rows: Array<Array<string>> = rowsOf("Branch on a step's result");
    const titleOf: (type: SecurityPlaybookActionType) => string = (
      type: SecurityPlaybookActionType,
    ): string => {
      return SECURITY_PLAYBOOK_ACTIONS.find(
        (action: SecurityPlaybookActionDefinition): boolean => {
          return action.type === type;
        },
      )!.title;
    };
    const resultsOf: (type: SecurityPlaybookActionType) => string = (
      type: SecurityPlaybookActionType,
    ): string => {
      const phrases: Array<string> = getSecurityPlaybookStepOutcomes({
        action: type,
        continueOnFailure: false,
      }).map((outcome: SecurityPlaybookStepOutcome): string => {
        return describeSecurityPlaybookStepOutcome(type, outcome);
      });

      return phrases
        .map((phrase: string, index: number): string => {
          return index === 0
            ? phrase.charAt(0).toUpperCase() + phrase.slice(1)
            : phrase;
        })
        .join(", or ");
    };

    expect(rows).toEqual([
      [
        titleOf(SecurityPlaybookActionType.CheckThreatIntel),
        resultsOf(SecurityPlaybookActionType.CheckThreatIntel),
      ],
      [
        titleOf(SecurityPlaybookActionType.LookUpEntityActivity),
        resultsOf(SecurityPlaybookActionType.LookUpEntityActivity),
      ],
      [
        "Any other step",
        "Succeeded, and failed when it has **Carry On If It Fails** on",
      ],
    ]);

    // Any other step succeeds; it can be waited on to fail only when it carries on.
    expect(
      getSecurityPlaybookStepOutcomes({
        action: SecurityPlaybookActionType.AddCaseNote,
        continueOnFailure: false,
      }),
    ).toEqual([SecurityPlaybookStepOutcome.Succeeded]);
    expect(
      getSecurityPlaybookStepOutcomes({
        action: SecurityPlaybookActionType.AddCaseNote,
        continueOnFailure: true,
      }),
    ).toEqual([
      SecurityPlaybookStepOutcome.Succeeded,
      SecurityPlaybookStepOutcome.Failed,
    ]);
    expect(
      describeSecurityPlaybookStepOutcome(
        SecurityPlaybookActionType.AddCaseNote,
        SecurityPlaybookStepOutcome.Failed,
      ),
    ).toBe("failed");
  });

  it("says the Escalate Known-Bad Indicators template branches on threat intel, and where a skipped step says why", () => {
    const branch: string = flat(section(page, "Branch on a step's result"));
    const template: { title: string; steps: Array<SecurityPlaybookStep> } = ((
      found: (typeof SECURITY_PLAYBOOK_TEMPLATE_DEFINITIONS)[number],
    ): { title: string; steps: Array<SecurityPlaybookStep> } => {
      return {
        title: found.title,
        steps: found.getSteps({
          priorityId: (): string => {
            return "priority";
          },
          statusId: (): string => {
            return "status";
          },
        }),
      };
    })(
      SECURITY_PLAYBOOK_TEMPLATE_DEFINITIONS.find(
        (
          candidate: (typeof SECURITY_PLAYBOOK_TEMPLATE_DEFINITIONS)[number],
        ) => {
          return candidate.key === "known-bad";
        },
      )!,
    );
    const [check, ...rest] = template.steps;

    expect(check!.action).toBe(SecurityPlaybookActionType.CheckThreatIntel);
    expect(rest.length).toBeGreaterThan(0);

    for (const later of rest) {
      expect(later.runIf).toEqual({
        stepId: check!.id,
        outcome: SecurityPlaybookStepOutcome.Found,
      });
    }

    expect(branch).toContain(
      `The **${template.title}** template raises a case's priority and status only when threat intel matched`,
    );
    expect(branch).toContain(
      "When the step waited on ends another way, the step that waits is skipped, and the run says why under it",
    );
    // The skipped step's reason, as the engine writes it: each result it waited on.
    const condition: string = flat(
      source("Common/Types/SecurityPlaybook/SecurityPlaybookStepCondition.ts"),
    );

    expect(condition).toContain(
      "reason: `Skipped: it runs only if ${joinClauses(",
    );
    expect(condition).toContain(
      "`step ${waitedOn + 1} (${definition?.title || waitedOnStep.action}) ${describeSecurityPlaybookStepOutcome(waitedOnStep.action, condition.outcome)}`",
    );
  });

  it("says a step waits on up to five results, read as Run When's two choices say, and that all of two results of one step is refused", () => {
    const branch: string = flat(section(page, "Branch on a step's result"));
    const dialog: string = flat(
      source(
        `${DASHBOARD}/Components/SecurityPlaybook/SecurityPlaybookStepDialog.tsx`,
      ),
    );

    expect(SECURITY_PLAYBOOK_MAX_CONDITIONS_PER_STEP).toBe(5);
    expect(branch).toContain(
      `A step can wait on up to five results: pick each in **Run This Step**, and **Run When** asks how they are read, **${RUN_WHEN_ALL_LABEL}** or **${RUN_WHEN_ANY_LABEL}**.`,
    );
    // The dialog's field, its two choices, and that it asks only for two results or more.
    expect(dialog).toContain('title: "Run When",');
    expect(dialog).toContain(
      "return waitsOnSeveralResults(values as JSONObject);",
    );
    expect(Object.values(SecurityPlaybookConditionMatch)).toEqual([
      "All",
      "Any",
    ]);

    // Found and found nothing of one check, both waited on: refused, as the page says.
    expect(branch).toContain(
      "A step that waits on all of its results can't wait on two results of one step, such as found and found nothing, since no run has both.",
    );
    expect(() => {
      assertSecurityPlaybookStepConditions(
        parseSecurityPlaybookSteps([
          {
            id: "check",
            action: SecurityPlaybookActionType.CheckThreatIntel,
            config: {},
          },
          {
            id: "note",
            action: SecurityPlaybookActionType.AddCaseNote,
            config: { note: "n" },
            runIf: {
              match: SecurityPlaybookConditionMatch.All,
              conditions: [
                { stepId: "check", outcome: "Found" },
                { stepId: "check", outcome: "Found Nothing" },
              ],
            },
          },
        ]),
      );
    }).toThrow("which one run never has together");
  });

  it("says what a Stop step does, as the engine, the dialog and the branching rule do it", () => {
    const stop: string = flat(section(page, "Stop the run"));
    const definition: SecurityPlaybookActionDefinition =
      SECURITY_PLAYBOOK_ACTIONS.find(
        (action: SecurityPlaybookActionDefinition): boolean => {
          return action.type === SecurityPlaybookActionType.StopRun;
        },
      )!;
    const dialog: string = flat(
      source(
        `${DASHBOARD}/Components/SecurityPlaybook/SecurityPlaybookStepDialog.tsx`,
      ),
    );
    const engine: string = flat(
      source("Common/Server/Utils/SecurityPlaybook/SecurityPlaybookEngine.ts"),
    );

    expect(stop).toContain(
      `**${definition.title}**, under **${definition.category}**, ends the run where it is, as done: the steps after it are skipped, each saying where the run stopped, and the run succeeds.`,
    );
    expect(definition.category).toBe(
      SecurityPlaybookActionCategory.FlowControl,
    );
    // The engine: the steps after it skipped, saying where, and the run Succeeded.
    expect(engine).toContain(
      "message: `Skipped: the run stopped at step ${stepNumber}.`,",
    );
    expect(engine).toContain("status: SecurityPlaybookRunStatus.Succeeded,");

    // Why It Stops, said on the case's timeline.
    expect(dialog).toContain('title: "Why It Stops",');
    expect(dialog).toContain(
      'description: "Said on the case\'s timeline when the run stops here.",',
    );
    expect(stop).toContain(
      "What you write in **Why It Stops** is said on the case's timeline when the run stops there.",
    );

    // Nothing to approve, never failing, never waited on, and last when it always runs.
    expect(stop).toContain(
      "so it has neither **Needs Approval** nor **Carry On If It Fails**, and no step can wait on it. One that always runs ends every run, so it can only be the last step.",
    );
    expect(
      parseSecurityPlaybookSteps([
        {
          id: "stop",
          action: SecurityPlaybookActionType.StopRun,
          config: {},
          requiresApproval: true,
          continueOnFailure: true,
        },
      ])[0],
    ).toMatchObject({ requiresApproval: false, continueOnFailure: false });
    expect(() => {
      assertSecurityPlaybookStepConditions(
        parseSecurityPlaybookSteps([
          {
            id: "stop",
            action: SecurityPlaybookActionType.StopRun,
            config: {},
          },
          {
            id: "note",
            action: SecurityPlaybookActionType.AddCaseNote,
            config: { note: "n" },
          },
        ]),
      );
    }).toThrow(
      "it always stops the run, so the steps after it would never run",
    );

    // A run it ended counts as Succeeded, as the runs table says.
    const succeeded: Array<string> | undefined = rowsOf(
      "Runs and approvals",
    ).find((row: Array<string>): boolean => {
      return row[0] === SecurityPlaybookRunStatus.Succeeded;
    });

    expect(succeeded?.[1]).toBe(
      `Every step ran or was skipped, or a **${definition.title}** step ended it`,
    );
    expect(page).toContain(":::details A run ended before its last steps");
  });

  it("says Add tasks leaves out the tasks a case has, and Preserve the evidence keeps the events behind its detections", () => {
    const actions: string = flat(
      source("Common/Server/Utils/SecurityPlaybook/SecurityPlaybookActions.ts"),
    );

    expect(page).toContain(
      "A playbook's **Add tasks** step adds tasks too, and leaves out any the case has already.",
    );
    expect(actions).toContain(
      "return skipped(mdText`The case has these tasks already.`);",
    );
    expect(MAX_EVIDENCE_DETECTIONS).toBe(100);
    expect(flat(section(page, "Responding through OneUptime"))).toContain(
      `- **Preserve the evidence** keeps the latest event of each of the case's detections, up to ${MAX_EVIDENCE_DETECTIONS}, on its **Evidence** page as it is now,`,
    );
  });

  it("names the permissions and scopes Microsoft Entra ID and Google Workspace containment needs, as the clients ask for them", () => {
    const containment: string = flat(section(page, "Containment"));
    const entra: string = flat(
      source(
        "Common/Server/Utils/SecurityEvent/Response/MicrosoftEntraIdResponseClient.ts",
      ),
    );

    for (const permission of [
      "User.Read.All",
      "User.EnableDisableAccount.All",
      "User.RevokeSessions.All",
    ]) {
      expect(entra).toContain(permission);
    }

    expect(containment).toContain(
      "| Microsoft Entra ID | An app with the User.Read.All, User.EnableDisableAccount.All and User.RevokeSessions.All application permissions |",
    );
    expect(GOOGLE_WORKSPACE_DIRECTORY_USER_SCOPE).toBe(
      "https://www.googleapis.com/auth/admin.directory.user",
    );
    expect(GOOGLE_WORKSPACE_DIRECTORY_SECURITY_SCOPE).toBe(
      "https://www.googleapis.com/auth/admin.directory.user.security",
    );
    expect(containment).toContain(
      "| Google Workspace | Domain-wide delegation with the admin.directory.user and admin.directory.user.security scopes, for an administrator who manages the user |",
    );
    expect(containment).toContain(
      "changes an administrator's account only for an app that also holds the Privileged Authentication Administrator role",
    );
    expect(entra).toContain("Privileged Authentication Administrator role");
  });

  it("names the connection each Contain step acts through, and how many entities it acts on", () => {
    const containRows: Array<Array<string>> = rowsOf("Containment");
    const containTitles: Array<string> = SECURITY_PLAYBOOK_ACTIONS.filter(
      (action: SecurityPlaybookActionDefinition): boolean => {
        return (
          action.category === SecurityPlaybookActionCategory.Contain &&
          !actsThroughBlocklist(action.type)
        );
      },
    ).map((action: SecurityPlaybookActionDefinition): string => {
      return action.title;
    });

    expect(column(containRows, 0).join(", ").split(", ").sort()).toEqual(
      [...containTitles].sort(),
    );
    // The blocklist's steps need no connection of their own (#10342): said beside the table.
    expect(flat(section(page, "Containment"))).toContain(
      `**${getSecurityPlaybookAction(SecurityPlaybookActionType.BlockAddress)!.title}** and **${getSecurityPlaybookAction(SecurityPlaybookActionType.LiftAddressBlock)!.title}** act through your [Blocklist](#blocklist), which its destinations enforce, so they need no connection of their own.`,
    );
    expect(page).toContain(
      `A step acts on at most ${CONTAINMENT_ENTITY_LIMIT} users or hosts.`,
    );
  });

  it("says a Contain step acts only on what the case is about: grouped on, or known to threat intel", () => {
    const containment: string = flat(section(page, "Containment"));

    expect(containment).toContain(
      "A user or host step acts only on the users or hosts the case is about, never on every one it names:",
    );
    expect(containment).toContain(
      "- The value a detection of the case is grouped on,",
    );
    expect(containment).toContain(
      "- A user or host of the case that your threat intelligence knows as an indicator.",
    );
    expect(containment).toContain(
      "says on the run what it did with each one: done, already done, not found, refused, or protected.",
    );
  });

  it("says the data store steps act through the store's cloud connection, on the case's stores, never on one public by design", () => {
    const containment: string = flat(section(page, "Containment"));
    const steps: string = flat(section(page, "Steps"));

    expect(
      [
        SecurityPlaybookActionType.BlockDataStorePublicAccess,
        SecurityPlaybookActionType.RevokeDataStoreSharing,
      ].map((action: SecurityPlaybookActionType): string | undefined => {
        return SECURITY_PLAYBOOK_ACTIONS.find(
          (definition: SecurityPlaybookActionDefinition): boolean => {
            return definition.type === action;
          },
        )?.title;
      }),
    ).toEqual([
      "Block public access to data stores",
      "Revoke data store sharing",
    ]);
    expect(MAX_NOTIFIED_DATA_STORES).toBe(10);
    expect(containment).toContain(
      "| Block public access to data stores, Revoke data store sharing | The store's cloud connection | **Data security response** turned on, and its setup command run again |",
    );
    expect(containment).toContain(
      "The two data store steps act on the data stores the case is about, at most 10:",
    );
    expect(containment).toContain(
      "They leave a store marked **Public By Design** alone",
    );
    expect(steps).toContain(
      "**Run a runbook**, **Post a status page announcement** and the two data store steps start with it on",
    );

    for (const action of [
      SecurityPlaybookActionType.BlockDataStorePublicAccess,
      SecurityPlaybookActionType.RevokeDataStoreSharing,
    ]) {
      const definition: SecurityPlaybookActionDefinition | undefined =
        SECURITY_PLAYBOOK_ACTIONS.find(
          (candidate: SecurityPlaybookActionDefinition): boolean => {
            return candidate.type === action;
          },
        );

      expect(definition?.needsApprovalByDefault).toBe(true);
      expect(definition?.isDisruptive).toBe(false);
    }
  });

  it("names the protected entities page where the menu puts it, and matches values as the page says", () => {
    const playbooks: SecurityEventsMenuSection | undefined =
      SECURITY_EVENTS_MENU.find((menu: SecurityEventsMenuSection): boolean => {
        return menu.title === "Playbooks";
      });

    expect(
      playbooks?.items.map((item: SecurityEventsMenuItem): string => {
        return item.title;
      }),
    ).toContain("Protected Entities");
    expect(page).toContain(
      "**Protected Entities**, under **Playbooks** in the menu, lists the users, hosts, containers, IP addresses, domains and files no playbook contains and the blocklist never blocks",
    );
    expect(PROTECTED_ENTITY_TYPES).toEqual([
      SecurityEntityType.User,
      SecurityEntityType.Host,
      SecurityEntityType.Container,
      SecurityEntityType.IpAddress,
      SecurityEntityType.Domain,
      SecurityEntityType.FileHash,
    ]);

    // A domain protects itself and refuses the domains above it; `*.` protects every name under it (#10346).
    expect(page).toContain(
      "A domain entry, such as `status.acme.com`, is never blocked, nor is a domain above it, whose block would block it too; write `*.` before a domain, such as `*.acme.com`, to protect every name under it as well.",
    );
    const statusDomain: Array<{ type: SecurityEntityType; value: string }> = [
      { type: SecurityEntityType.Domain, value: "status.acme.com" },
    ];
    expect(
      findProtectingRule({
        type: SecurityEntityType.Domain,
        value: "acme.com",
        rules: statusDomain,
      }),
    ).toBeDefined();
    expect(
      findProtectingRule({
        type: SecurityEntityType.Domain,
        value: "evil.acme.com",
        rules: statusDomain,
      }),
    ).toBeUndefined();
    expect(
      findProtectingRule({
        type: SecurityEntityType.Domain,
        value: "evil.acme.com",
        rules: [{ type: SecurityEntityType.Domain, value: "*.acme.com" }],
      }),
    ).toBeDefined();
    expect(page).toContain(
      "A file hash entry, MD5, SHA-1 or SHA-256, protects that file: list the hashes of the software you ship.",
    );
    expect(page).toContain(
      "An address entry is an address or a range, such as `203.0.113.0/24`, which protects every address in it.",
    );
    expect(
      findProtectingRule({
        type: SecurityEntityType.IpAddress,
        value: "203.0.113.77",
        rules: [
          { type: SecurityEntityType.IpAddress, value: "203.0.113.0/24" },
        ],
      }),
    ).toBeDefined();
    expect(page).toContain(
      "A value matches whatever its case, and `*` stands for any run of characters: `svc-*` protects every service account.",
    );
    expect(matchesProtectedEntityPattern("svc-*", "SVC-Backup")).toBe(true);
    expect(page).toContain("Security Admins keep the list.");
    expect(new SecurityProtectedEntity().getCreatePermissions()).toContain(
      Permission.SecurityAdmin,
    );
    expect(new SecurityProtectedEntity().getCreatePermissions()).not.toContain(
      Permission.SecurityMember,
    );
  });

  it("says what the blocklist blocks, for how long, and who may keep a block or block a wide range", () => {
    const blocklist: string = flat(section(page, "Blocklist"));
    const playbooks: SecurityEventsMenuSection | undefined =
      SECURITY_EVENTS_MENU.find((menu: SecurityEventsMenuSection): boolean => {
        return menu.title === "Playbooks";
      });

    expect(
      playbooks?.items.map((item: SecurityEventsMenuItem): string => {
        return item.title;
      }),
    ).toContain("Blocklist");
    expect(blocklist).toContain(
      "**Blocklist**, under **Playbooks** in the menu, lists what your project blocks, on a tab of each kind, **Addresses**, **Domains and URLs** and **Files**",
    );
    expect(
      BLOCKLIST_KINDS.map((kind: BlocklistKind): string => {
        return BLOCKLIST_KIND_WORDS[kind].plural;
      }),
    ).toEqual(["Addresses", "Domains and URLs", "Files"]);

    // Domains, URLs and files, on every machine, for as long as each tab says (#10346).
    expect([
      BLOCK_DOMAIN_TITLE,
      BLOCK_FILE_TITLE,
      QUARANTINE_FIELD_TITLE,
    ]).toEqual(["Block Domain or URL", "Block File", "Quarantine It"]);
    expect(blocklist).toContain(
      "**Block Domain or URL** and **Block File** block on every machine, through a [Microsoft Defender](/docs/integrations/microsoft-defender-xdr) or [CrowdStrike Falcon](/docs/integrations/crowdstrike-falcon) connection with blocking turned on",
    );
    expect(BLOCKLIST_KIND_DEFAULT_DURATIONS).toEqual({
      [BlocklistKind.Addresses]: SecurityBlockDuration.OneDay,
      [BlocklistKind.DomainsAndUrls]: SecurityBlockDuration.SevenDays,
      [BlocklistKind.Files]: SecurityBlockDuration.ThirtyDays,
    });
    expect(blocklist).toContain(
      "A domain or a URL is blocked for 7 days and a file for 30 unless you choose otherwise.",
    );
    expect(EVERY_MACHINE_FIELD_TITLE).toBe("Block on Every Machine Too");
    expect(blocklist).toContain(
      "**Block on Every Machine Too**, on **Block Address**, blocks an address on every machine as well as at the edge",
    );

    // Every block expires: a day unless chosen otherwise.
    expect(SECURITY_BLOCK_DEFAULT_DURATION).toBe(SecurityBlockDuration.OneDay);
    expect(SECURITY_BLOCK_EXPIRING_DURATIONS).toEqual([
      SecurityBlockDuration.OneHour,
      SecurityBlockDuration.OneDay,
      SecurityBlockDuration.SevenDays,
      SecurityBlockDuration.ThirtyDays,
    ]);
    expect(blocklist).toContain(
      "**Block Address** blocks an address or a range for 24 hours unless you choose 1 hour, 7 days or 30 days.",
    );

    // Who may keep one until it is lifted, or block a wide range, and how wide nobody goes.
    expect([...SECURITY_BLOCK_ADMIN_PERMISSIONS].sort()).toEqual(
      [
        Permission.ProjectOwner,
        Permission.ProjectAdmin,
        Permission.SecurityAdmin,
      ].sort(),
    );
    expect(SECURITY_BLOCK_LARGEST_IPV4_PREFIX).toBe(24);
    expect(SECURITY_BLOCK_LARGEST_IPV6_PREFIX).toBe(48);
    expect(SECURITY_BLOCK_WIDEST_IPV4_PREFIX).toBe(8);
    expect(SECURITY_BLOCK_WIDEST_IPV6_PREFIX).toBe(16);
    expect(blocklist).toContain(
      "Only a Security Admin, a Project Admin or a Project Owner can keep a block until someone lifts it, or block a range wider than a /24 (a /48 for IPv6), and no one blocks a range wider than a /8 (a /16 for IPv6).",
    );

    // The row actions, and the bulk lift.
    expect([LIFT_ACTION, EXTEND_ACTION]).toEqual(["Lift", "Extend"]);
    expect(LIFT_SELECTED_TITLE).toBe("Lift Blocks");
    expect(blocklist).toContain(
      "**Lift** ends a block, on one row or several at once, and **Extend** moves its end.",
    );

    // What protects an address, each a source the check reads; and a domain or a file (#10346).
    expect(Object.values(SecurityProtectedAddressSource).sort()).toEqual(
      [
        SecurityProtectedAddressSource.ProtectedEntity,
        SecurityProtectedAddressSource.LocalRange,
        SecurityProtectedAddressSource.Host,
        SecurityProtectedAddressSource.KubernetesNode,
        SecurityProtectedAddressSource.CloudResource,
        SecurityProtectedAddressSource.NetworkDevice,
        SecurityProtectedAddressSource.NetworkEndpoint,
        SecurityProtectedAddressSource.AddressName,
        SecurityProtectedAddressSource.Probe,
        SecurityProtectedAddressSource.GlobalProbe,
        SecurityProtectedAddressSource.OneUptimeCloud,
        SecurityProtectedAddressSource.Edge,
        SecurityProtectedAddressSource.GoogleFrontEnd,
        SecurityProtectedAddressSource.TrustedProxy,
        SecurityProtectedAddressSource.OneUptime,
        SecurityProtectedAddressSource.EndpointProduct,
        SecurityProtectedAddressSource.Monitor,
        SecurityProtectedAddressSource.StatusPage,
        SecurityProtectedAddressSource.ProjectDomain,
        SecurityProtectedAddressSource.EmptyFile,
      ].sort(),
    );
    expect(blocklist).toContain(
      "Nor are its own domains blocked: OneUptime's, Microsoft Defender's and CrowdStrike Falcon's, the hosts your monitors check, your status pages' and verified domains, and your cloud resources' DNS names and zones, nor the hash of an empty file.",
    );
    expect(blocklist).toContain(
      "Your project's own addresses are never blocked: the entries of **Protected Entities**, your hosts, Kubernetes nodes, cloud resources, network devices and endpoints, your address names and probes, OneUptime Cloud's probes, the ranges that are not on the internet, and the edge in front of your app.",
    );
    // #11388: Google Cloud's front ends and health checks, in every project, each range as the code holds it.
    expect(blocklist).toContain(
      "Nor are Google Cloud's front ends and health checks, such as `35.191.0.0/16` and `130.211.0.0/22`, which nobody but Google connects from: a block of one would cut off the visitors of a Google Cloud load balancer in front of your app and fail its health checks, whether or not you connected its Google Cloud project.",
    );
    for (const range of ["35.191.0.0/16", "130.211.0.0/22"]) {
      expect(GOOGLE_LOAD_BALANCER_SOURCE_RANGES).toContain(range);
    }
    // #11158: the project's Trusted Proxies, at every destination.
    expect(blocklist).toContain(
      "Nor are your **Trusted Proxies**, which OneUptime trusts as your own: a block of one would cut off everyone it forwards.",
    );
    expect(AUTOMATIC_PROTECTIONS_TITLE).toBe("Protected Automatically");
    expect(blocklist).toContain(
      "**Protected Entities** lists them under **Protected Automatically**.",
    );

    // Where each block is enforced, and the page while nothing enforces it.
    expect(ENFORCED_AT_COLUMN_TITLE).toBe("Enforced At");
    expect(NOTHING_ENFORCES_TITLE).toBe("Nothing enforces these blocks yet.");
    expect(blocklist).toContain(
      "While nothing enforces the blocklist, the page says so, and a block is recorded but blocks nothing.",
    );
  });

  it("says who may turn approval off, what the approver picks, and that whoever started a run cannot approve it", () => {
    const approval: string = flat(section(page, "Approval"));
    const runCard: string = flat(
      source(
        `${DASHBOARD}/Components/SecurityPlaybook/SecurityPlaybookRunCard.tsx`,
      ),
    );

    expect([...TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS]).toContain(
      Permission.SecurityAdmin,
    );
    expect([...TURN_OFF_CONTAINMENT_APPROVAL_PERMISSIONS]).not.toContain(
      Permission.SecurityMember,
    );
    expect(approval).toContain(
      "Only a Security Admin can turn **Needs Approval** off for one, and OneUptime records who did.",
    );
    expect(approval).toContain(
      "under **Act On**, every one ticked: untick any it should leave alone.",
    );
    expect(runCard).toContain('title: "Act On",');
    expect(approval).toContain(
      "Whoever started a run cannot approve its steps: someone else does, though they can still reject it.",
    );
  });

  it("names the undo buttons as the run draws them, one for each step that can be undone", () => {
    const undoable: Array<string> = SECURITY_PLAYBOOK_ACTIONS.filter(
      (action: SecurityPlaybookActionDefinition): boolean => {
        return Boolean(getSecurityPlaybookUndoAction(action.type));
      },
    ).map((action: SecurityPlaybookActionDefinition): string => {
      return UNDO_BUTTON_TITLES[
        getSecurityPlaybookUndoAction(action.type)!.type
      ]!;
    });

    /*
     * Okta's and Google Workspace's undo are both Unsuspend; Defender's and
     * NeuVector's are both Release (#11883); a block's is Lift (#10342).
     */
    expect(undoable).toEqual([
      "Unsuspend",
      "Lift Containment",
      "Release",
      "Release",
      "Enable",
      "Unsuspend",
      "Lift",
    ]);
    expect(flat(section(page, "Undo"))).toContain(
      "a contained user, host or container also has a button of its own on its step: **Unsuspend**, **Lift Containment**, **Release**, **Enable** or **Lift**. A sign-out cannot be undone.",
    );
  });

  it("lists the message placeholders as the templates fill them", () => {
    const placeholderRows: Array<Array<string>> = rowsOf("Messages");

    expect(
      placeholderRows.map((row: Array<string>): string => {
        return codeSpans(row[0] as string)[0] as string;
      }),
    ).toEqual(
      SECURITY_CASE_TEMPLATE_PLACEHOLDERS.map(
        (item: { placeholder: string }): string => {
          return item.placeholder;
        },
      ),
    );
    expect(column(placeholderRows, 1)).toEqual(
      SECURITY_CASE_TEMPLATE_PLACEHOLDERS.map(
        (item: { description: string }): string => {
          return item.description;
        },
      ),
    );
  });

  it("lists a run's statuses, and the times after which a stalled run is picked up", () => {
    expect(column(rowsOf("Runs and approvals"), 0)).toEqual(
      Object.values(SecurityPlaybookRunStatus),
    );
    expect(SECURITY_PLAYBOOK_STALE_QUEUED_MS).toBe(2 * MINUTE_IN_MS);
    expect(SECURITY_PLAYBOOK_STALE_RUNNING_MS).toBe(30 * MINUTE_IN_MS);
    expect(page).toContain(
      "a queued run is queued again after 2 minutes, and a run that has said nothing for 30 minutes is failed.",
    );
  });

  it("gives the overview's windows as the overview counts them", () => {
    expect(SECURITY_OVERVIEW_CASE_WINDOW_IN_DAYS).toBe(30);
    expect(SECURITY_OVERVIEW_DETECTION_WINDOW_IN_DAYS).toBe(14);

    const overview: string = section(page, "The overview");

    expect(overview).toContain("over the cases opened in the last 30 days");
    expect(overview).toContain(
      "The cases opened each day for 30 days, by priority, and the detections raised each day for 14 days, by source.",
    );
    expect(boldSpans(overview)).toContain("Mean Time to Acknowledge");
  });

  /*
   * The Overview draws its ranked lists the most urgent first, in rows of
   * cards of a size (Pages/SecurityEvents/Overview.tsx): what is open now
   * and who it touches, then what raised detections, the attacker goals and
   * how the month's closed cases turned out. The page lists them in that
   * order too.
   */
  it("lists the overview's ranked lists in the order the Overview draws them", () => {
    const overviewPage: string = source(
      `${DASHBOARD}/Pages/SecurityEvents/Overview.tsx`,
    );
    const phrases: Array<[string, string]> = [
      // The card's title on the page, the docs' words for it.
      ["Open Cases", "The open cases by priority and by status"],
      // Entity Risk's scores, the top of its list: never a count of findings.
      ["Riskiest Entities", "the riskiest entities by their risk score"],
      ["Top Detections", "the detections that fired most"],
      ["MITRE ATT&CK Tactics", "the ATT&CK tactics behind the cases"],
      ["Verdicts", "the verdicts of the last 30 days"],
    ];
    const positionsIn: (
      text: string,
      needles: Array<string>,
    ) => Array<number> = (
      text: string,
      needles: Array<string>,
    ): Array<number> => {
      return needles.map((needle: string): number => {
        return text.indexOf(needle);
      });
    };
    const ascending: (positions: Array<number>) => boolean = (
      positions: Array<number>,
    ): boolean => {
      return positions.every((position: number, index: number): boolean => {
        return (
          position >= 0 && (index === 0 || position > positions[index - 1]!)
        );
      });
    };

    const titles: Array<number> = positionsIn(
      overviewPage,
      phrases.map(([title]: [string, string]): string => {
        return `title="${title}"`;
      }),
    );
    const words: Array<number> = positionsIn(
      section(page, "The overview"),
      phrases.map(([, words]: [string, string]): string => {
        return words;
      }),
    );

    expect({ titles: ascending(titles), words: ascending(words) }).toEqual({
      titles: true,
      words: true,
    });
    expect(section(page, "The overview")).toContain(
      "- The open cases by priority and by status, the riskiest entities by their risk score, the detections that fired most, the ATT&CK tactics behind the cases, and the verdicts of the last 30 days.",
    );
  });

  it("names the seven notifications as Notification Settings lists them, on by email and push", () => {
    const settingsPage: string = source(
      `${DASHBOARD}/Pages/UserSettings/NotificationSettings.tsx`,
    );
    const settingService: string = source(
      "Common/Server/Services/UserNotificationSettingService.ts",
    );
    const notificationRows: Array<Array<string>> = rowsOf("Notifications");

    expect(column(notificationRows, 0)).toEqual([
      "New security case",
      "Security case assigned to me",
      "Playbook step waiting for my approval",
      "Security case response target",
      "Security case task assigned to me",
      "Security case step stopped holding",
      "OneUptime AI handed a security case to people",
    ]);
    expect(flat(section(page, "Notifications"))).toContain(
      "OneUptime tells people about seven things on a case.",
    );

    for (const label of column(notificationRows, 0)) {
      expect(settingsPage).toContain(`label: "${label}",`);
    }

    // Each is added for every member with email and push on.
    for (const eventType of SECURITY_CASE_NOTIFICATION_EVENT_TYPES) {
      const member: string = Object.entries(NotificationSettingEventType).find(
        ([, value]: [string, string]): boolean => {
          return value === eventType;
        },
      )![0];

      expect(settingService).toContain(
        `NotificationSettingEventType.${member},\n      { alertByPush: true },`,
      );
    }

    expect(column(notificationRows, 2)).toEqual([
      "Email and push, for High and Critical cases",
      "Email and push",
      "Email and push",
      "Email and push",
      "Email and push",
      "Email and push",
      "Email and push",
    ]);
    // Nobody has to choose: the default is the project's high priority, and above.
    expect(
      (
        getDefaultSecurityCaseNotificationMinimum(
          buildDefaultTestPriorities(),
        ) as SecurityCasePriority
      ).name,
    ).toBe(priorityNameOf(SecurityCasePriorityLevel.High));
  });

  it("says a push opens the case in the On-Call app, where a waiting step is approved or rejected and the case taken on and closed", () => {
    const handlers: string = flat(
      source("MobileApp/src/notifications/handlers.ts"),
    );
    const caseScreen: string = source(
      "MobileApp/src/screens/SecurityCaseDetailScreen.tsx",
    );
    const approval: string = source(
      "MobileApp/src/components/security/PlaybookApproval.tsx",
    );

    // The push names its case and project, and carries the case's link.
    expect(flat(source("Common/Server/Utils/PushNotificationUtil.ts"))).toMatch(
      /public static createSecurityCaseNotification\(.{0,900}?clickAction: params\.caseViewLink,.{0,400}?entityType: "security-case", entityId: params\.securityCaseId, projectId: params\.projectId,/,
    );
    // The app opens the case's own screen from them.
    expect(handlers).toMatch(
      /case "security-case": \/\*.{0,800}?\*\/ navigationRef\.navigate\( "Inbox", buildInboxDetailNavigation\(\{ name: "SecurityCaseDetail", params: \{ caseId: entityId, projectId, /,
    );
    /*
     * An approval's push names its run: the screen opens on that approval,
     * with its evidence, or says what became of it (#10341).
     */
    expect(
      flat(source("Common/Server/Utils/PushNotificationUtil.ts")),
    ).toContain("...(params.runId ? { runId: params.runId } : {}),");
    expect(handlers).toContain(
      '...(typeof data.runId === "string" && isUuid(data.runId) ? { runId: data.runId } : {}),',
    );
    expect(caseScreen).toContain(
      "<PlaybookApprovalDecidedNotice readout={decidedApproval} />",
    );
    expect(approval).toContain('testID="playbook-approval-evidence"');
    expect(englishPage()).toContain(
      "A push about a step waiting for your approval opens on that approval, with its evidence; when somebody decided it since, the case says who, when and how the step went.",
    );
    // Where the waiting step is decided, the case taken on and closed.
    expect(approval).toContain('label="Approve"');
    expect(approval).toContain('label="Reject"');
    expect(caseScreen).toContain('label: "Assign to me",');
    expect(caseScreen).toContain('label: "Close case",');

    /*
     * 1.7.0 is the store release the case screen ships in: 1.6.0 and
     * earlier open on their last screen.
     */
    expect(englishPage()).toContain(
      "WhatsApp messages are not sent for security cases. A push notification opens the case in the OneUptime On-Call app (1.7.0 or later), where you can approve or reject a waiting playbook step, take the case on and close it. Its link opens the case in the browser.",
    );
  });

  it("lists a new project's priority choices as the setting offers them, the default marked", () => {
    const choiceRows: Array<Array<string>> = rowsOf("Choose what you are told");
    const priorities: Array<SecurityCasePriority> =
      buildDefaultTestPriorities();
    const choices: Array<SecurityCaseNotificationPriorityChoice> =
      getSecurityCaseNotificationPriorityChoices({ priorities: priorities });
    const defaultId: string = (
      getDefaultSecurityCaseNotificationMinimum(
        priorities,
      ) as SecurityCasePriority
    ).id!.toString();
    const defaultChoice: string = describeSecurityCaseNotificationChoice(
      choices.find(
        (choice: SecurityCaseNotificationPriorityChoice): boolean => {
          return choice.priorityId === defaultId;
        },
      )!,
    );

    // One choice for each of the project's priorities, most urgent first.
    expect(column(choiceRows, 0)).toEqual(
      choices.map(describeSecurityCaseNotificationChoice),
    );
    expect(defaultChoice).toBe("High and above");
    expect(
      choiceRows.find((row: Array<string>): boolean => {
        return row[0] === defaultChoice;
      })![1],
    ).toContain("(the default)");
    expect(page).toContain(
      "The choices follow the project's case priorities, under their own names: these are a new project's.",
    );
    expect(page).toContain(
      `so a Medium case notifies nobody who kept the default, **${defaultChoice}**.`,
    );

    // The setting's own picker words them with the same templates.
    const settingsPage: string = flat(
      source(`${DASHBOARD}/Pages/UserSettings/NotificationSettings.tsx`),
    );

    for (const template of Object.values(
      SECURITY_CASE_NOTIFICATION_CHOICE_TEMPLATES,
    )) {
      expect(settingsPage).toContain(`"${template}"`);
    }
  });

  it("lists the conditions a Security Case rule offers in Slack, Microsoft Teams, Mattermost and Matrix", () => {
    const conditionRows: Array<Array<string>> = rowsOf(
      "Post to Slack, Microsoft Teams, Mattermost and Matrix channels",
    );
    const offered: Array<string> =
      NotificationRuleConditionUtil.getCheckOnByEventType(
        NotificationRuleEventType.SecurityCase,
      );

    expect(
      column(conditionRows, 0)
        .flatMap((cell: string): Array<string> => {
          return cell.split(", ");
        })
        .sort(),
    ).toEqual([...offered].sort());
    expect(page).toContain(
      "the notification choices and the Slack, Microsoft Teams, Mattermost and Matrix rules read this order.",
    );
    expect(page).toContain(
      "in Slack, Microsoft Teams, Mattermost and Matrix, and in playbook messages.",
    );
  });

  it("sends people to each workspace's rules, and with none connected to the entry that connects one", () => {
    // Each workspace the section can list, then the page that connects one.
    expect(Object.keys(SECURITY_EVENTS_WORKSPACE_PAGES)).toEqual([
      "slack",
      "microsoftTeams",
      "mattermost",
      "matrix",
      "connect",
    ]);
    expect(page).toContain(
      "**Products → Security Events → Workspace → Slack** (or **Microsoft Teams**, or **Mattermost**, or **Matrix**). With none connected, the section's one entry is **Connect a workspace**.",
    );
  });

  it("says a rule posts to channels, and to chats in Microsoft Teams alone, as each workspace's rule form asks", () => {
    const destinations: Array<[WorkspaceType, string]> = [
      [WorkspaceType.Slack, "The channels the rule posts in."],
      [
        WorkspaceType.MicrosoftTeams,
        "The channels and chats the rule posts in.",
      ],
      [WorkspaceType.Mattermost, "The channels the rule posts in."],
      // Matrix names its rooms, which the page calls channels with the others.
      [WorkspaceType.Matrix, "The rooms the rule posts in."],
    ];

    for (const [workspaceType, destination] of destinations) {
      expect(
        getNotificationRuleDestinationDescription({
          eventType: NotificationRuleEventType.SecurityCase,
          workspaceType: workspaceType,
        }),
      ).toBe(destination);
    }

    expect(canRuleCreateChannel(NotificationRuleEventType.SecurityCase)).toBe(
      false,
    );

    const rules: string = section(
      page,
      "Post to Slack, Microsoft Teams, Mattermost and Matrix channels",
    );

    expect(rules).toContain(
      "A rule names the channels to post to (and, in Microsoft Teams, the chats)",
    );
    expect(rules).toContain("A security case never gets a channel of its own.");
  });

  /*
   * A channel meant for approvals got every assignment too (#7936): a rule's
   * Updates step picks the notices it posts, each box as the step names it.
   */
  it("says a rule's Updates step picks its notices, each as the step names it, and Key updates only leaves the assignments out", () => {
    const rules: string = section(
      page,
      "Post to Slack, Microsoft Teams, Mattermost and Matrix channels",
    );
    const notices: Array<NotificationRuleUpdateKind> =
      NotificationRuleUpdates.getChoosableKinds(
        NotificationRuleEventType.SecurityCase,
      );
    const titles: Array<string> = notices.map(
      (kind: NotificationRuleUpdateKind): string => {
        return (
          UPDATES_COPY[NotificationRuleEventType.SecurityCase].kinds[
            kind
          ] as UpdateKindCopy
        ).title;
      },
    );

    expect(titles).toEqual([
      "New and raised cases",
      "Assignments",
      "Approvals needed",
      "Response targets",
      "Handed to people by OneUptime AI",
    ]);
    expect(rules).toContain(
      `A rule's **Updates** step picks which of these notices it posts: ${titles
        .slice(0, -1)
        .map((title: string): string => {
          return `**${title}**`;
        })
        .join(
          ", ",
        )} and **${titles[titles.length - 1]}**, one box each under **${CHOOSE_UPDATES_TITLE}**.`,
    );

    // Key updates only: every notice but the assignments.
    expect(
      NotificationRuleUpdates.getKeyKinds(
        NotificationRuleEventType.SecurityCase,
      ),
    ).toEqual(
      notices.filter((kind: NotificationRuleUpdateKind): boolean => {
        return kind !== NotificationRuleUpdateKind.Assigned;
      }),
    );
    expect(rules).toContain(
      `**${KEY_UPDATES_TITLE}** posts every one but the assignments`,
    );

    // A rule saved before the step, and a new one, posts every notice.
    expect(
      NotificationRuleUpdates.getNewRuleUpdatesToPost(
        NotificationRuleEventType.SecurityCase,
      ),
    ).toBeUndefined();
    expect(rules).toContain(
      "A rule saved before the step, and a new rule, posts every notice.",
    );
  });

  it("names the API's routes as the models serve them", () => {
    for (const [model, route] of [
      [new SecurityCase(), "/security-case"],
      [new SecurityCaseNote(), "/security-case-note"],
      [new SecurityPlaybook(), "/security-playbook"],
      [new SecurityPlaybookRun(), "/security-playbook-run"],
      [new SecurityProtectedEntity(), "/security-protected-entity"],
      [new SecurityBlock(), "/security-block"],
      [new SecurityCasePriority(), "/security-case-priority"],
      [new SecurityCaseStatus(), "/security-case-status"],
      [new SecurityCaseTask(), "/security-case-task"],
      [new SecurityCaseEvidence(), "/security-case-evidence"],
    ] as Array<[SecurityCase, string]>) {
      expect(model.getCrudApiPath()?.toString()).toBe(route);
      expect(codeSpans(section(page, "Automate"))).toContain(route);
    }

    // And the Terraform resources a project's priorities and statuses are kept as.
    expect(codeSpans(section(page, "Automate"))).toEqual(
      expect.arrayContaining([
        "oneuptime_security_case_priority",
        "oneuptime_security_case_status",
      ]),
    );
  });

  it("says the templates are a new project's empty list, and Create from Template's once it has playbooks", () => {
    expect(CREATE_FROM_TEMPLATE).toBe("Create from Template");
    expect(page).toContain(
      "A project with no playbooks sees the templates in place of an empty list; once there are playbooks, **Create from Template** on the list opens them, with **Added** on the ones the project already has.",
    );

    const playbooks: string = flat(
      source(`${DASHBOARD}/Pages/SecurityEvents/Playbooks.tsx`),
    );

    // The empty list is the picker; the card's button opens it in a dialog.
    expect(playbooks).toContain(
      "noItemsMessage={ <SecurityPlaybookTemplatePicker showIntro={true}",
    );
    expect(playbooks).toContain("title: CREATE_FROM_TEMPLATE,");
    expect(
      source(
        `${DASHBOARD}/Components/SecurityPlaybook/SecurityPlaybookTemplatePicker.tsx`,
      ),
    ).toContain('translator.translateText("Added")');
  });

  it("says every list of runs draws each run as a line, Show steps opening it, and a run waiting for approval or a case's newest open", () => {
    expect(page).toContain(
      "On **Playbook Runs**, on a playbook's page and on a case's **Playbooks**, each run is a line that says how far it got, or the step where it stopped; **Show steps** opens its steps. A run waiting for approval opens by itself, and so does the newest run on a case.",
    );

    for (const file of ["PlaybookRuns.tsx", "PlaybookView.tsx"]) {
      expect({
        file,
        folds: source(`${DASHBOARD}/Pages/SecurityEvents/${file}`).includes(
          "isCollapsible={true}",
        ),
      }).toEqual({ file, folds: true });
    }

    // A case's own runs fold too, its newest open: the page's Playbooks.
    const caseRuns: string = flat(
      source(
        `${DASHBOARD}/Components/SecurityPlaybook/SecurityCasePlaybookRuns.tsx`,
      ),
    );
    expect(caseRuns).toContain("isCollapsible={true}");
    expect(caseRuns).toContain("isExpandedAtFirst={index === 0}");
    expect(
      SECURITY_CASE_MENU.flatMap(
        (menu: SecurityCaseMenuSection): Array<SecurityCaseMenuItem> => {
          return menu.items;
        },
      ).find((item: SecurityCaseMenuItem): boolean => {
        return item.page === PageMap.SECURITY_CASE_VIEW_PLAYBOOK_RUNS;
      })?.title,
    ).toBe("Playbooks");

    const card: string = flat(
      source(
        `${DASHBOARD}/Components/SecurityPlaybook/SecurityPlaybookRunCard.tsx`,
      ),
    );
    expect(card).toContain('isExpanded ? "Hide steps" : "Show steps"');
    expect(card).toContain(
      "!props.isCollapsible || isWaiting || Boolean(props.isExpandedAtFirst)",
    );
  });

  /*
   * One riskiest list: Entity Risk ranks by risk score, and the Overview's
   * Riskiest Entities is its top. The Entities page, which ranked values by
   * how many findings named them, folded into Entity Risk with its lookup.
   */
  it("says Entity Risk ranks the riskiest by risk score, the Overview shows its top, and the lookup under it opens a value in Correlate", () => {
    const findThreats: string = section(page, "Find threats");

    expect(findThreats).toContain(
      "- **Entity Risk** ranks the users, hosts and addresses by their risk score, the riskiest first, and the Overview's **Riskiest Entities** shows the top of the same list. Select an entity to see why it is risky. Under the list, **Look Up an Entity** looks any value up across 30 days of events, a domain or a file hash too, and opens it in **Correlate**.",
    );
    expect(findThreats).not.toContain("**Entities**");
    expect(page).not.toContain("findings name most");
    expect(page).not.toContain("named by the most findings");

    // The words are the product's.
    expect(ENTITY_RISK_TABLE_TITLE).toBe("Entity Risk");
    expect(RISKIEST_ENTITIES_TITLE).toBe("Riskiest Entities");
    expect(ENTITY_LOOKUP_TITLE).toBe("Look Up an Entity");
    expect(OPEN_IN_CORRELATE).toBe("Open in Correlate");
    expect(ENTITY_LOOKUP_HOURS).toBe(30 * 24);
    expect(SECURITY_OVERVIEW_RISKIEST_ENTITY_LIMIT).toBe(8);

    // Entity Risk and Correlate are in the menu; Entities is not.
    const titles: Array<string> = SECURITY_EVENTS_MENU.flatMap(
      (menu: SecurityEventsMenuSection): Array<string> => {
        return menu.items.map((item: SecurityEventsMenuItem): string => {
          return item.title;
        });
      },
    );
    expect(titles).toContain("Entity Risk");
    expect(titles).toContain("Correlate");
    expect(titles).not.toContain("Entities");

    /*
     * The lookup is under Entity Risk's list, and opens a value in Correlate
     * - over the 30 days it read, so Correlate shows what it counted.
     */
    const entityRisk: string = flat(
      source(`${DASHBOARD}/Pages/SecurityEvents/EntityRisk.tsx`),
    );
    expect(entityRisk.indexOf("<EntityLookupCard />")).toBeGreaterThan(
      entityRisk.indexOf("<ModelTable<SecurityEntityRisk>"),
    );
    expect(
      flat(
        source(
          `${DASHBOARD}/Components/SecurityEvents/EntityRisk/EntityLookupCard.tsx`,
        ),
      ),
    ).toContain(
      "Navigation.navigate( getCorrelateRouteForEntity( lookup.value, ENTITY_LOOKUP_HOURS, ), );",
    );

    // The Overview's card is the overview's own answer: Entity Risk's rows.
    const overviewPage: string = flat(
      source(`${DASHBOARD}/Pages/SecurityEvents/Overview.tsx`),
    );
    expect(overviewPage).toContain("riskiest={overview.riskiestEntities}");
  });

  it("says ATT&CK Coverage opens on the tactics, the Rule Library's count beside each, and the matrix a switch away", () => {
    expect(section(page, "Find threats")).toContain(
      "- **ATT&CK Coverage** lists the MITRE ATT&CK tactics, each with how many of its techniques your enabled rules cover, and how many more the **Rule Library** has rules for. Open a tactic for its techniques, or switch to **ATT&CK matrix** for the whole matrix.",
    );
    expect(readAttackCoverageView(null)).toBe(AttackCoverageView.Tactics);
    expect(ATTACK_COVERAGE_VIEW_LABELS[AttackCoverageView.Matrix]).toBe(
      "ATT&CK matrix",
    );
    expect(TACTIC_LIBRARY_COUNT).toBe("+{{count}} in the Rule Library");
  });
});

/*
 * FIX THE CODE WITH AI ON A DATA SECURITY CASE (#10740): an issue in no
 * group gets its own pull request, a few at most - the page's number is the
 * step's - and the step never changes a store through its cloud connection.
 */
describe("Fix the code with AI on a Data Security case (#10740)", () => {
  test("asks for each issue in no group, up to the step's own cap - a telemetry leak's service once - and changes no store through its cloud", () => {
    const capped: RegExpMatchArray | null = source(
      "Common/Server/Utils/SecurityPlaybook/SecurityPlaybookIssueGroupFix.ts",
    ).match(/\bMAX_CASE_ISSUES_FIXED: number = (\d+);/);
    const words: Record<string, string> = { "5": "five" };

    expect(capped?.[1]).toBe("5");

    const step: string = flat(englishPage());

    expect(step).toContain(
      `and for each other issue, up to ${words[capped?.[1] || ""]}, a pull request of its own in the repository the code that declares its store is in`,
    );
    // A leak in a service's telemetry: the service's one pull request (#10367).
    expect(step).toContain(
      "or, for a leak in a service's telemetry, the service's one pull request for its leaks, in the repository they are written in.",
    );
    expect(step).toContain(
      "It never changes a store through its cloud connection (see [Issues with one cause](/docs/data-security/checks-and-issues#issues-with-one-cause)).",
    );
  });
});

/*
 * Connect a Cloud Account's Security case checks section (#10900): what a
 * security case reads of an IAM user, the policy that grants it and the
 * commands that put it there, as the setup commands write them.
 */
describe("Connect a Cloud Account's Security case checks section", () => {
  const cloudAccounts: string = readPage("en", "telemetry/cloud-accounts");
  const field: CloudConnectionField = securityCaseChecksField();
  const checks: string = section(cloudAccounts, field.title);
  const blocks: Array<string> = scanMarkdown(checks)
    .fences.filter((fence: { lang: string }): boolean => {
      return fence.lang === "bash";
    })
    .map((fence: { code: string }): string => {
      return fence.code;
    });

  it("names the setting as the form asks it: folded, off until turned on, and the command changing with it", () => {
    expect(field.isAdvanced).toBe(true);
    expect(field.defaultValue).toBe("off");
    expect(field.changesSetupCommand).toBe(true);
    expect(flat(checks)).toContain(
      `Under **More fields**, **${field.title}** is **Off** until you turn it on, and the command the form shows changes with it.`,
    );
    expect(flat(checks)).toContain(
      "Each action only reads, and none reads a secret: an access key's ID and whether it is active, never the key, and that a console password is set, never the password.",
    );
    expect(checks).toContain(
      `](/docs/telemetry/security-cases#${slugifyMarkdownHeading("How OneUptime checks a step")})`,
    );
  });

  it("lists every action the policy grants, in its order, each once", () => {
    const table: Array<Array<string>> = tables(checks)[0] as Array<
      Array<string>
    >;

    expect(table[0]).toEqual([
      "What the case reads of each user and role its CloudTrail events name",
      "Actions",
    ]);
    expect(
      table.slice(1).flatMap((row: Array<string>): Array<string> => {
        return codeSpans(row[1] as string);
      }),
    ).toEqual([...AWS_SECURITY_CASE_CHECKS_ACTIONS]);
    // A role's (#11038): the role and whom it trusts, then its two lists, and an inline policy's document (#11377).
    expect(table.slice(-2)).toEqual([
      [
        "The role, whom its trust policy trusts, or that it is gone",
        "`iam:GetRole`",
      ],
      [
        "The role's managed policies, its inline policies' names, and the document of one the attack wrote",
        "`iam:ListAttachedRolePolicies`, `iam:ListRolePolicies`, `iam:GetRolePolicy`",
      ],
    ]);
    expect(table[4]).toEqual([
      "Its managed policies, its inline policies' names, and the document of one the attack wrote",
      "`iam:ListAttachedUserPolicies`, `iam:ListUserPolicies`, `iam:GetUserPolicy`",
    ]);
  });

  it("says what a role's change reads, and that a command run before the role reads grants a user's alone (#11038)", () => {
    expect(flat(checks)).toContain(
      "check that what an attack changed on an IAM user or role was undone",
    );
    expect(flat(checks)).toContain(
      "the user or role it made, and the trust policy it set on a role.",
    );
    expect(flat(checks)).toContain(
      "A command run before the setting read roles grants a user's reads alone, and one run before it read inline policies' documents grants no document: run the connection's command again, and until you do, a case names those changes for you to confirm and says to run it.",
    );
    // An inline policy's document says what it grants: never a secret, and only the attack's is read (#11377).
    expect(flat(checks)).toContain(
      "An inline policy's document, which says what the policy grants, is read only for a policy the attack wrote, to tell its document from one a person put back.",
    );
  });

  it("shows the role's line and the access key's command word for word, as the form shows them", () => {
    expect(blocks).toEqual([
      `aws iam put-role-policy --role-name "$ROLE" --policy-name ${AWS_SECURITY_CASE_CHECKS_POLICY_NAME} --policy-document '${getAwsSecurityCaseChecksPolicyDocument("on")}'`,
      getAwsAccessKeySetupCommand({ securityCaseChecks: "on" }),
    ]);
    // The role's own command is the project's: the page shows only the line it adds.
    expect(
      getAwsRoleSetupCommand({
        trustedPrincipalArn: "arn:aws:iam::123456789012:root",
        externalId: "oneuptime-0123456789abcdef0123456789abcdef",
        securityCaseChecks: "on",
      }).split("\n"),
    ).toContain(blocks[0] as string);
    expect(checks).toContain(
      `With an **Access key**, the policy goes on a group of the same name, \`${AWS_SECURITY_CASE_CHECKS_GROUP_NAME}\`, that the user joins:`,
    );
  });

  it("says a case asks IAM nothing through a connection with it off, and that Off leaves the policy in place", () => {
    expect(flat(checks)).toContain(
      `asks IAM nothing through a connection whose **${field.title}** is **Off**`,
    );
    expect(flat(checks)).toContain(
      "**Off** adds nothing, so it leaves what an earlier command granted in place until you delete it",
    );
    expect(checks).toContain(
      `\`aws iam delete-role-policy --role-name <your role> --policy-name ${AWS_SECURITY_CASE_CHECKS_POLICY_NAME}\``,
    );
  });
});
