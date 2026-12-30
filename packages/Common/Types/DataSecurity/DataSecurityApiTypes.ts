import { JSONObject } from "../JSON";
import { MetricOutputReaders } from "../Metrics/MetricOutputReaders";
import { TelemetryFieldReaders } from "../Telemetry/TelemetryFieldReaders";
import SecuritySeverity from "../SecuritySeverity";
import ComplianceFramework from "./ComplianceFramework";
import { DataSecurityResponseAction } from "./DataSecurityResponseAction";
import {
  ComplianceFrameworkResult,
  ComplianceRequirementStatus,
} from "./ComplianceRequirementCatalog";
import DataCategory from "./DataCategory";
import { DataSecurityIssueAnalysisView } from "./DataSecurityIssueAnalysis";
import type { DataSecurityIssueGroupJSON } from "./DataSecurityIssueGroup";
import DataSensitivity from "./DataSensitivity";
import { DataStoreResourceKind } from "./DataStoreResource";
import {
  DeclaredStoreReaders,
  DeclaredStoreRetentionBasis,
} from "./DeclaredDataStore";
import {
  TelemetryLeakFixIssue,
  TelemetryLeakFixLeak,
  TelemetryLeakFixOwnerKind,
  TelemetryLeakFixStrategy,
  TelemetryLeakSignal,
} from "./TelemetryLeakFix";
import FixProductionReport from "../AI/FixProductionReport";
import { AuditEvidenceParagraph } from "./AuditEvidence";
import { ComplianceFact, TelemetryRetentionSignal } from "./ComplianceFacts";
import {
  ImpactAssessmentPart,
  ImpactAssessmentTriggerView,
  StoreImpactAssessment,
} from "./ImpactAssessment";
import {
  ExposureAssessmentView,
  ExposureDraftPart,
  StoredExposureAssessment,
} from "./ExposureAssessment";
import { ExposureChecklistAnswer } from "./ExposureChecklist";
import {
  RecordDraftSkip,
  RecordField,
  RecordFieldView,
  RecordRecipient,
  RecordTransfer,
  RecordTransfersUnknownReason,
} from "./RecordOfProcessing";

/*
 * WHAT DATA SECURITY'S OWN API ROUTES ANSWER.
 *
 * The CRUD routes of every model come from BaseAPI; these are the few
 * answers that are worked out rather than stored - the Overview's figures,
 * the compliance scores, the record of processing - and the results of
 * actions such as Scan Now and Scrub It. The server (DataSecurityAPI.ts)
 * builds them and the Dashboard (Components/DataSecurity/DataSecurityApi.ts)
 * reads them, from this one definition.
 */

export const DATA_SECURITY_API_ROUTES: {
  overview: string;
  compliance: string;
  resourceScope: string;
  resourceCompliance: string;
  recordOfProcessing: string;
  declaredStore: (dataStoreId: string) => string;
  scanNow: (dataStoreId: string) => string;
  checkNow: (dataStoreId: string) => string;
  scrubFinding: (findingId: string) => string;
  scrubImpact: (findingId: string) => string;
  dropMetricImpact: (findingId: string) => string;
  dropMetric: (findingId: string) => string;
  findingOccurrences: (findingId: string) => string;
  explainIssue: (issueId: string) => string;
  issueAnalysis: (issueId: string) => string;
  fixIssueWithAi: (issueId: string) => string;
  responseActions: (dataStoreId: string) => string;
  respond: (dataStoreId: string) => string;
  approveAiProposal: (proposalId: string) => string;
  dismissAiProposal: (proposalId: string) => string;
  undoAiProposal: (proposalId: string) => string;
  aiInput: string;
  issueGroups: string;
  issueGroupFixPlan: (groupId: string) => string;
  fixIssueGroup: (groupId: string) => string;
  similarFindings: (findingId: string) => string;
  applyToSimilarFindings: (findingId: string) => string;
  issueContainment: (issueId: string) => string;
  issueFixPlan: (issueId: string) => string;
  issueCodeFix: (issueId: string) => string;
  recordField: (dataStoreId: string) => string;
  draftRecord: (dataStoreId: string) => string;
  impactAssessment: (dataStoreId: string) => string;
  draftImpactAssessment: (dataStoreId: string) => string;
  editImpactAssessment: (dataStoreId: string) => string;
  auditEvidence: string;
  draftAuditEvidence: string;
  editAuditEvidence: string;
  exposureAssessment: (securityCaseId: string) => string;
  assessExposure: (securityCaseId: string) => string;
  draftExposureAssessment: (securityCaseId: string) => string;
  editExposureAssessment: (securityCaseId: string) => string;
  exposurePeoplePlaces: (securityCaseId: string) => string;
  exposureDataHeldFor: (securityCaseId: string) => string;
  readExposureLogs: (securityCaseId: string) => string;
} = {
  overview: "/data-security/overview",
  compliance: "/data-security/compliance",
  // The stores a resource's pages show: { kind, id } (DataStoreResource.ts).
  resourceScope: "/data-security/resource-scope",
  // How a resource's own stores stand against each framework: { kind, id }.
  resourceCompliance: "/data-security/resource-compliance",
  recordOfProcessing: "/data-security/record-of-processing",
  /*
   * What OneUptime declares of one of the stores it keeps for a project's
   * security (#10398): what it holds, why, for how long and who can read
   * it, as the record of processing says them.
   */
  declaredStore: (dataStoreId: string): string => {
    return `/data-store/${dataStoreId}/declared`;
  },
  scanNow: (dataStoreId: string): string => {
    return `/data-store/${dataStoreId}/scan-now`;
  },
  checkNow: (dataStoreId: string): string => {
    return `/data-store/${dataStoreId}/check-now`;
  },
  scrubFinding: (findingId: string): string => {
    return `/data-store-finding/${findingId}/scrub`;
  },
  /*
   * The rule Scrub It would make for a finding, and what it would take away
   * from the monitors, dashboards, saved views, recording rules, SLOs and
   * Security Events that read what it hides (#10433), before it is made.
   */
  scrubImpact: (findingId: string): string => {
    return `/data-store-finding/${findingId}/scrub-impact`;
  },
  /*
   * A metric's name that holds sensitive data (#9757): what dropping the
   * service's metrics named so would drop and stop, before it is asked for.
   */
  dropMetricImpact: (findingId: string): string => {
    return `/data-store-finding/${findingId}/drop-metric-impact`;
  },
  // ...and the drop itself, { confirmDataLoss: true }: a metric pipeline Drop rule.
  dropMetric: (findingId: string): string => {
    return `/data-store-finding/${findingId}/drop-metric`;
  },
  // The newest records a telemetry finding's data was seen in.
  findingOccurrences: (findingId: string): string => {
    return `/data-store-finding/${findingId}/occurrences`;
  },
  /*
   * OneUptime AI's analysis of an issue (#10369), as the caller may read
   * it: the one the issue keeps when nothing it rests on changed, else one
   * written now - { force: true } writes a new one whatever changed
   * (Analyze Again).
   */
  explainIssue: (issueId: string): string => {
    return `/data-security-issue/${issueId}/explain`;
  },
  // ...and the analysis the issue keeps, read with no model call: what its page shows.
  issueAnalysis: (issueId: string): string => {
    return `/data-security-issue/${issueId}/analysis`;
  },
  fixIssueWithAi: (issueId: string): string => {
    return `/data-security-issue/${issueId}/fix-with-ai`;
  },
  // Which response actions a store can take now (DataSecurityResponse).
  responseActions: (dataStoreId: string): string => {
    return `/data-store/${dataStoreId}/response-actions`;
  },
  // Block public access, or revoke sharing: { action, dataSecurityIssueId? }.
  respond: (dataStoreId: string): string => {
    return `/data-store/${dataStoreId}/respond`;
  },
  /*
   * A proposal of OneUptime AI's (#10364): approve it, { expectedPlanFingerprint,
   * expectedApprovalStep } - the plan and step its person was shown; dismiss
   * it, { reason }; or undo a change that was made.
   */
  approveAiProposal: (proposalId: string): string => {
    return `/data-security-ai-proposal/${proposalId}/approve`;
  },
  dismissAiProposal: (proposalId: string): string => {
    return `/data-security-ai-proposal/${proposalId}/dismiss`;
  },
  undoAiProposal: (proposalId: string): string => {
    return `/data-security-ai-proposal/${proposalId}/undo`;
  },
  /*
   * What OneUptime AI sees (#10365): the model each feature runs on, and -
   * with { withExample: true } - the exact input one of the project's issues
   * would send. { withExample?, issueId? }.
   */
  aiInput: "/data-security/ai-input",
  /*
   * Issues one mistake made (#10370): the project's groups, for a reader
   * of its issues across the whole project, { groupIds? }; what a group's
   * fix would do now, for the reader; and the fix itself,
   * { codeRepositoryId?, includeDataStoreIds?, parts?, expectedPlanFingerprint? }.
   */
  issueGroups: "/data-security/issue-groups",
  issueGroupFixPlan: (groupId: string): string => {
    return `/data-security-issue-group/${groupId}/fix-plan`;
  },
  fixIssueGroup: (groupId: string): string => {
    return `/data-security-issue-group/${groupId}/fix`;
  },
  /*
   * One decision settles every finding like it (#10372): the findings like
   * one a person decided, that they may read and nobody decided yet; and
   * the same decision on the ones they keep ticked, { findingIds }, with
   * the reason they gave.
   */
  similarFindings: (findingId: string): string => {
    return `/data-store-finding/${findingId}/similar`;
  },
  applyToSimilarFindings: (findingId: string): string => {
    return `/data-store-finding/${findingId}/apply-to-similar`;
  },
  /*
   * What hides a telemetry issue's data at ingest now, or was kept after
   * its code fix was verified (#10368): each scrub rule, and what it
   * changed of the issue's service lately and since the fix - whether the
   * code still writes the data.
   */
  issueContainment: (issueId: string): string => {
    return `/data-security-issue/${issueId}/containment`;
  },
  /*
   * A telemetry issue's fix in its service's code (#10367): what Fix with
   * AI would do now - the places each of the service's leaks is written,
   * the files OneUptime AI starts from, the issues its one pull request
   * fixes and the repository it goes to - before anything starts. Fix with
   * AI then takes { codeRepositoryId?, expectedPlanFingerprint }.
   */
  issueFixPlan: (issueId: string): string => {
    return `/data-security-issue/${issueId}/fix-plan`;
  },
  /*
   * Where the issue's fix in code stands, for the reader: its task, its
   * pull request's state (open, merged, closed) and what production showed
   * once it shipped - and, for a secret, where it was seen, to rotate it.
   */
  issueCodeFix: (issueId: string): string => {
    return `/data-security-issue/${issueId}/code-fix`;
  },
  /*
   * The paperwork (#10375). A field of a store's record, as a person
   * answers it: { field, action, value?, shownDraftedAt? } - confirm
   * OneUptime AI's draft, write their own, or take or leave a proposed
   * change (RecordFieldAction).
   */
  recordField: (dataStoreId: string): string => {
    return `/data-store/${dataStoreId}/record-field`;
  },
  // ...OneUptime AI's drafts of a store's record, now: { force? } drafts again what no person confirmed.
  draftRecord: (dataStoreId: string): string => {
    return `/data-store/${dataStoreId}/draft-record`;
  },
  // A store's impact assessment, as its readers may read it.
  impactAssessment: (dataStoreId: string): string => {
    return `/data-store/${dataStoreId}/impact-assessment`;
  },
  // ...drafted by OneUptime AI, every part a person edited kept as written.
  draftImpactAssessment: (dataStoreId: string): string => {
    return `/data-store/${dataStoreId}/impact-assessment/draft`;
  },
  // ...one part written by a person: { part, markdown }.
  editImpactAssessment: (dataStoreId: string): string => {
    return `/data-store/${dataStoreId}/impact-assessment/edit`;
  },
  // A framework's audit evidence over a period: { framework, periodInDays }.
  auditEvidence: "/data-security/audit-evidence",
  // ...its paragraphs drafted by OneUptime AI, each one a person edited kept as written.
  draftAuditEvidence: "/data-security/audit-evidence/draft",
  // ...one requirement's paragraph written by a person: { framework, periodInDays, requirement, text }.
  editAuditEvidence: "/data-security/audit-evidence/edit",
  /*
   * A security case's exposure assessment (#10377), for the case's readers
   * who may read the store's findings too: what plain code worked out and
   * OneUptime AI's write-up. Assess starts one, { dataStoreId? } for a case
   * about more than one store; Draft asks OneUptime AI for the parts no
   * person edited; Edit saves a person's words for one part, { part,
   * markdown }; People says where the people live, { places }.
   */
  exposureAssessment: (securityCaseId: string): string => {
    return `/security-case/${securityCaseId}/exposure-assessment`;
  },
  assessExposure: (securityCaseId: string): string => {
    return `/security-case/${securityCaseId}/exposure-assessment/assess`;
  },
  draftExposureAssessment: (securityCaseId: string): string => {
    return `/security-case/${securityCaseId}/exposure-assessment/draft`;
  },
  editExposureAssessment: (securityCaseId: string): string => {
    return `/security-case/${securityCaseId}/exposure-assessment/edit`;
  },
  exposurePeoplePlaces: (securityCaseId: string): string => {
    return `/security-case/${securityCaseId}/exposure-assessment/people`;
  },
  // Whether the organization holds the exposed data for another (#11427).
  exposureDataHeldFor: (securityCaseId: string): string => {
    return `/security-case/${securityCaseId}/exposure-assessment/held-for`;
  },
  // Who read the store in the window, from its access logs (#10951).
  readExposureLogs: (securityCaseId: string): string => {
    return `/security-case/${securityCaseId}/exposure-assessment/read-logs`;
  },
};

/*
 * A finding like one a person decided (#10372): the same data type in a
 * field of the same name, nobody's decision yet, on a store the reader may
 * read.
 */
export interface DataSecuritySimilarFinding {
  findingId: string;
  dataStoreId: string;
  storeName: string;
  storeKind: string;
  location: string;
  locationKind: string;
  dataTypeId: string;
  dataTypeName: string;
  confidence: string;
  // OneUptime AI's verdict on it, when it has one.
  aiVerdict: string;
  // On the same store as the finding decided, at another place.
  isSameStore: boolean;
}

export interface DataSecuritySimilarFindings {
  findingId: string;
  // The decision on the finding: NotSensitive, Confirmed, or "" when none.
  decision: string;
  // The reason given, for a mark of not sensitive: what each one is given.
  reason: string;
  // Whether the finding has a field's name to be alike by: free text has none.
  hasName: boolean;
  findings: Array<DataSecuritySimilarFinding>;
}

export interface DataSecurityApplyToSimilarResult {
  decision: string;
  // Decided now.
  applied: number;
  // Left as they were: decided in between, no longer alike, or refused.
  skipped: number;
}

// The days an issue's containment counts what its rules changed.
export const ISSUE_CONTAINMENT_DAYS: number = 7;

// One scrub rule that hides a telemetry issue's data at ingest (#10368).
export interface DataSecurityIssueContainmentRule {
  id: string;
  // "log", "trace" or "metric": which list it is on.
  signal: string;
  name: string;
  /*
   * The values it changed in the issue's service in the last
   * ISSUE_CONTAINMENT_DAYS days; null where nothing counts them (a metric
   * pipeline rule), or the count could not be read.
   */
  valuesChanged: number | null;
  // ISO-8601: when it last changed one there, and in which version.
  lastChangedAt?: string | undefined;
  lastChangedVersion?: string | undefined;
  /*
   * Kept after the issue's code fix was verified (Fixed in code): what it
   * changed since - none, while the fix holds. Absent for a rule that only
   * contains the issue.
   */
  valuesChangedSinceFix?: number | null | undefined;
  isKept: boolean;
}

export interface DataSecurityIssueContainment {
  days: number;
  // The issue's findings a rule hides at ingest now.
  containedFindingCount: number;
  rules: Array<DataSecurityIssueContainmentRule>;
}

export interface DataSecurityIssueContainmentResult {
  // None for an issue that is not a telemetry issue.
  containment: DataSecurityIssueContainment | null;
}

export interface DataSecurityOverviewIssue {
  issueId: string;
  title: string;
  severity: SecuritySeverity;
  riskScore: number;
  checkId: string;
  dataStoreId: string;
  dataStoreName: string;
}

export interface DataSecurityOverviewTrendDay {
  /*
   * YYYY-MM-DD: a day of the reader's calendar, in the zone the overview
   * was asked for (issue #7925), or a UTC day when it named none.
   */
  day: string;
  opened: number;
  // Every issue resolved that day, however (contained included).
  resolved: number;
  /*
   * Of them, the telemetry leaks only contained at ingest (#10368): a rule
   * hides the data, the code still writes it. Absent from an older
   * server's answer.
   */
  contained?: number | undefined;
}

/*
 * How the issues resolved in the overview's 30 days were resolved
 * (#10368): fixed where the problem starts - in code, in infrastructure
 * code, from here, or its check passing - against only contained at
 * ingest, and the rest (a person, a check turned off, a store gone).
 */
export interface DataSecurityOverviewResolutions {
  fixedAtSource: number;
  // Of them, the fixes OneUptime followed to production and proved.
  verifiedFixes: number;
  contained: number;
  other: number;
}

export interface DataSecurityOverview {
  storeCount: number;
  // Stores whose configuration was read or content scanned.
  evaluatedStoreCount: number;
  contentScannedStoreCount: number;
  storesBySensitivity: Record<DataSensitivity, number>;
  storesByCategory: Array<{ category: DataCategory; storeCount: number }>;
  // Restricted or Confidential stores that are public or shared outside.
  exposedSensitiveStoreCount: number;
  openIssuesBySeverity: Record<SecuritySeverity, number>;
  topIssues: Array<DataSecurityOverviewIssue>;
  // The last 30 days, oldest first.
  issueTrend: Array<DataSecurityOverviewTrendDay>;
  // How those 30 days' resolved issues were resolved; absent from an older server.
  resolutions?: DataSecurityOverviewResolutions | undefined;
  telemetryFindingCount: number;
  unscrubbedTelemetryFindingCount: number;
  // Cloud connections whose role does not allow content reads yet.
  connectionsWithoutContentAccess: number;
  hasCloudConnection: boolean;
}

/*
 * What one resource turned off of a framework, and why (#9629): the whole
 * framework or one of its requirements, with the reason written for it and
 * who turned it off, when. The resource is named as the reader may read it:
 * by its kind alone ("") when they may not.
 */
export interface DataSecurityComplianceTurnedOff {
  // The setting's own id, which its reason is written to.
  id: string;
  resource: DataSecurityResourceRef;
  // The requirement, as the catalog names it; null for the whole framework.
  requirement: string | null;
  // Why it does not apply there, as written; "" when nobody said.
  note: string;
  // When it was last turned off; null when not known.
  turnedOffAt: string | null;
  // Who turned it off, by name or email; null for an API key, or when not known.
  turnedOffBy: string | null;
}

// The most of a framework's turned-off settings an answer lists, the latest first.
export const MAX_COMPLIANCE_TURNED_OFF: number = 200;

export interface DataSecurityComplianceFramework
  extends ComplianceFrameworkResult {
  fullName: string;
  scope: string;
  /*
   * What is turned off of it, the latest first (#9629): on the project's
   * Compliance page every resource's, on a resource's what is turned off
   * where its compliance is set. Absent from an older server's answer.
   */
  turnedOff?: Array<DataSecurityComplianceTurnedOff> | undefined;
}

export interface DataSecurityComplianceResponse {
  frameworks: Array<DataSecurityComplianceFramework>;
}

// A resource, as the resource routes are asked about one.
export interface DataSecurityResourceRef {
  kind: DataStoreResourceKind;
  id: string;
  name: string;
}

/*
 * What a resource's Data Security and Compliance pages read under
 * (DataStoreResource.ts): every store its pages show - its own, or the
 * databases' running on it - and the ones whose compliance is set on it.
 * A database running on a cluster or a container host shows its store,
 * whose compliance is set on that cluster or host (complianceOwner).
 */
export interface DataSecurityResourceScope {
  kind: DataStoreResourceKind;
  id: string;
  name: string;
  dataStoreIds: Array<string>;
  ownedDataStoreIds: Array<string>;
  // Where the compliance of its stores is set, when that is another resource.
  complianceOwner: DataSecurityResourceRef | null;
  // More stores than a scope lists (MAX_RESOURCE_SCOPE_STORES): the first are listed.
  isTruncated: boolean;
}

// The most stores one resource's scope lists.
export const MAX_RESOURCE_SCOPE_STORES: number = 500;

/*
 * One framework on a resource's Compliance page: scored over the resource's
 * stores, with what is turned off of it where the resource's compliance is
 * set (the resource, or the cluster or container host a database runs on).
 */
export interface DataSecurityResourceComplianceFramework
  extends DataSecurityComplianceFramework {
  isTurnedOff: boolean;
  turnedOffRequirements: Array<string>;
}

export interface DataSecurityResourceComplianceResponse {
  kind: DataStoreResourceKind;
  id: string;
  name: string;
  // The stores the resource's pages show, which its frameworks are scored over.
  storeCount: number;
  /*
   * Where its frameworks are turned on and off, when that is another
   * resource: the cluster or container host a database runs on. Null when
   * the resource sets them itself.
   */
  complianceOwner: DataSecurityResourceRef | null;
  frameworks: Array<DataSecurityResourceComplianceFramework>;
}

/*
 * WHAT ONEUPTIME DECLARES OF A STORE IT KEEPS FOR A PROJECT'S SECURITY
 * (#10398, Types/DataSecurity/DeclaredDataStore): its own purpose and
 * retention, worked out when asked so a retention changed since the store
 * was declared is the one said, whether the team changed either, and who
 * can read the store.
 */
export interface DataSecurityDeclaredStore {
  kind: string;
  // OneUptime's purpose, in English (DECLARED_STORE_PURPOSE).
  purpose: string;
  // OneUptime's retention, and what it counts from.
  retentionInDays: number;
  retentionBasis: DeclaredStoreRetentionBasis;
  // OneUptime's retention in English: "15 days".
  retentionText: string;
  // Whether the store's Purpose and Retention are the team's own words.
  isPurposeTheTeams: boolean;
  isRetentionTheTeams: boolean;
  readers: DeclaredStoreReaders;
  // The permissions that read it (Permission values), when people can.
  readPermissions: Array<string>;
  // Those permissions' names, in English, for the exports.
  readerNames: Array<string>;
  // What it holds, by data type name, and the columns that hold them.
  dataTypeNames: Array<string>;
  fields: Array<string>;
}

export interface DataSecurityRecordOfProcessingRow {
  dataStoreId: string;
  name: string;
  kind: string;
  provider: string;
  region: string;
  environment: string;
  sensitivity: DataSensitivity;
  dataCategories: Array<DataCategory>;
  dataTypeNames: Array<string>;
  owners: Array<string>;
  /*
   * The team's words, or what plain code fills in: for a declared store
   * OneUptime's until they change it, for a telemetry store the retention
   * set for its records. A draft is never here: it is in fields until a
   * person confirms it.
   */
  purpose: string;
  retention: string;
  frameworks: Array<ComplianceFramework>;
  // Set on the stores OneUptime declares, and only on them.
  declared?: DataSecurityDeclaredStore | undefined;
  /*
   * The rest of Article 30 (#10375): the legal basis and the people it is
   * about as the record says them, a person's or filled in by OneUptime;
   * where each field stands, with OneUptime AI's draft or proposed change
   * while one waits; and its recipients and transfers, worked out from
   * its flows and regions. Absent from an older server's answer.
   */
  legalBasis?: string | undefined;
  dataSubjects?: Array<string> | undefined;
  fields?: Array<RecordFieldView> | undefined;
  recipients?: Array<RecordRecipient> | undefined;
  transfers?: Array<RecordTransfer> | undefined;
  transfersUnknownBecause?: RecordTransfersUnknownReason | null | undefined;
  // How long OneUptime keeps a telemetry store's records.
  telemetryRetention?: DataSecurityTelemetryRetention | undefined;
  state?: RecordRowState | undefined;
  impactAssessment?: DataSecurityRecordImpactAssessment | undefined;
  // For one store's row (asked by dataStoreId): the facts its drafts rest on.
  facts?: Array<ComplianceFact> | undefined;
}

export interface DataSecurityTelemetryRetention {
  signal: TelemetryRetentionSignal;
  days: number;
  maxDays?: number | undefined;
}

/*
 * Where a store's row of the record stands as a whole: a draft or a change
 * waits for a person, every field is answered, or some field is empty. A
 * store OneUptime declares is filled in by OneUptime and counts as none.
 */
export enum RecordRowState {
  ToReview = "ToReview",
  Complete = "Complete",
  Incomplete = "Incomplete",
  Declared = "Declared",
}

// Whether a store needs an impact assessment, and how far its assessment is.
export enum ImpactAssessmentStatus {
  NotNeeded = "NotNeeded",
  // It needs one, and none is drafted yet.
  Needed = "Needed",
  // OneUptime AI drafted it, and no person edited it yet.
  Drafted = "Drafted",
  // A person edited at least one part.
  Edited = "Edited",
}

export interface DataSecurityRecordImpactAssessment {
  status: ImpactAssessmentStatus;
  triggers: Array<ImpactAssessmentTriggerView>;
}

export interface DataSecurityRecordCounts {
  toReview: number;
  complete: number;
  incomplete: number;
}

export interface DataSecurityRecordOfProcessingResponse {
  rows: Array<DataSecurityRecordOfProcessingRow>;
  // The rows by where they stand, the declared stores left out (#10375).
  counts?: DataSecurityRecordCounts | undefined;
  /*
   * What the reader may do with the drafts: whether the project's AI is on
   * and drafts on its own, whether they may change a store's record, and
   * whether they may ask OneUptime AI for drafts now.
   */
  isAiEnabled?: boolean | undefined;
  isAutomaticAiOn?: boolean | undefined;
  canEdit?: boolean | undefined;
  canDraft?: boolean | undefined;
}

// What a field's press answers: the store's row, as it reads now.
export interface DataSecurityRecordFieldResult {
  row: DataSecurityRecordOfProcessingRow;
}

// What OneUptime AI's drafts of a store answer: the row, and what it drafted.
export interface DataSecurityRecordDraftResult {
  row: DataSecurityRecordOfProcessingRow;
  draftedFields: Array<RecordField>;
  proposedFields: Array<RecordField>;
  // Why nothing was drafted, when nothing was: the Dashboard says it in the reader's words.
  nothingDraftedBecause?: RecordDraftSkip | undefined;
}

// A store's impact assessment, as one reader may read it (#10375).
export interface DataSecurityImpactAssessmentResponse {
  dataStoreId: string;
  storeName: string;
  storeKind: string;
  region: string;
  status: ImpactAssessmentStatus;
  triggers: Array<ImpactAssessmentTriggerView>;
  assessment: StoreImpactAssessment | null;
  // The facts as they are now, and the parts written over facts that changed since.
  facts: Array<ComplianceFact>;
  staleParts: Array<ImpactAssessmentPart>;
  // Who edited each part, by name as the project knows them: userId -> name.
  editors: Record<string, string>;
  isAiEnabled: boolean;
  canEdit: boolean;
  canDraft: boolean;
}

// A store a security case is about, as the reader may read it.
export interface DataSecurityExposureCaseStore {
  dataStoreId: string;
  name: string;
  kind: string;
  sensitivity: string;
}

/*
 * A security case's exposure assessment (#10377): the stores the case is
 * about; once it is assessed, what plain code works out now (view) and what
 * the case keeps of OneUptime AI's write-up and a person's answers; the
 * facts as they are now and the parts written over facts that changed
 * since; the playbook's checklist matched to the case's tasks; and what the
 * reader may do.
 */
export interface DataSecurityExposureAssessmentResponse {
  securityCaseId: string;
  stores: Array<DataSecurityExposureCaseStore>;
  // The store it is about, once assessed.
  dataStoreId?: string | undefined;
  assessment: StoredExposureAssessment | null;
  view: ExposureAssessmentView | null;
  facts: Array<ComplianceFact>;
  staleParts: Array<ExposureDraftPart>;
  // Who edited a part, or said where the people live, by name as the project knows them.
  editors: Record<string, string>;
  checklist: Array<ExposureChecklistAnswer>;
  isAiEnabled: boolean;
  // Start an assessment, edit a part, say where the people live.
  canChange: boolean;
  // Ask OneUptime AI for the parts no person edited.
  canDraft: boolean;
}

// One requirement's audit evidence (#10375): its facts, and its paragraph for the period.
export interface DataSecurityAuditEvidenceRequirement {
  requirement: string;
  title: string;
  status: ComplianceRequirementStatus;
  facts: Array<ComplianceFact>;
  paragraph: AuditEvidenceParagraph | null;
  // Whether its paragraph was written over facts that say something else now.
  isParagraphStale: boolean;
  // Its facts in plain English, for a requirement with no paragraph.
  summary: string;
}

// One issue of the history an export cites.
export interface DataSecurityEvidenceIssue {
  issueId: string;
  title: string;
  storeName: string;
  checkId: string;
  severity: string;
  status: string;
  openedAt: string;
  resolvedAt?: string | undefined;
  hoursToFix?: number | undefined;
}

export interface DataSecurityAuditEvidenceResponse {
  framework: ComplianceFramework;
  fullName: string;
  scope: string;
  score: number | null;
  storesInScope: number;
  periodInDays: number;
  requirements: Array<DataSecurityAuditEvidenceRequirement>;
  // The record of processing of the stores in scope, which the evidence cites.
  record: Array<DataSecurityRecordOfProcessingRow>;
  // The issues of the framework's checks on those stores, opened or fixed in the period.
  issueHistory: Array<DataSecurityEvidenceIssue>;
  // When its paragraphs were last drafted, and in which language.
  draftedAt?: string | undefined;
  language?: string | undefined;
  editors: Record<string, string>;
  isAiEnabled: boolean;
  canEdit: boolean;
  canDraft: boolean;
}

// A declared store's page: what the record says of it.
export interface DataSecurityDeclaredStoreResponse {
  declared: DataSecurityDeclaredStore;
  // The store's Purpose and Retention as the record says them.
  purpose: string;
  retention: string;
}

/*
 * Which kind of rule Scrub It made: a log or a trace scrub rule, or - for
 * a metric's attribute - a metric pipeline rule that redacts it.
 */
export type DataSecurityScrubSignal = "log" | "trace" | "metric";

export interface DataSecurityScrubResult {
  signal: DataSecurityScrubSignal;
  scrubRuleId: string;
  scrubRuleName: string;
}

/*
 * SCRUB IT, SAID BEFORE IT IS DONE (#10433).
 *
 * The rule Scrub It would make for a finding - what it does with what it
 * finds (redact, mask, hash), in which parts of the records, and whose: the
 * service the finding's telemetry was sent under, or every service and app
 * of the project for a RUM application's replays - and what that rule
 * would take away from the project's monitors, dashboards, saved views,
 * recording rules, SLOs and Security Events (TelemetryFieldReaders). The
 * dialog says all of it, in the reader's words, before the rule is made.
 */
export interface DataSecurityScrubRulePlan {
  signal: DataSecurityScrubSignal;
  // The name the rule will be given.
  name: string;
  // What it leaves of a match: a LogScrubAction (a metric's rule redacts).
  scrubAction: string;
  // A LogScrubPatternType for a log or trace rule; "" for a metric's.
  patternType: string;
  // The parts of the records it scrubs (LogScrubField, TraceScrubField); "" for a metric's.
  fieldsToScrub: string;
  // The data type as the rule calls it.
  dataTypeName: string;
  // The service the rule is for; none for every service and app of the project.
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  /*
   * An IP Address rule that hashes rather than redacts, because Security
   * Events reads the addresses there (#10396): the dialog says what that
   * keeps, in one line.
   */
  hashesForSecurityEvents?: boolean | undefined;
  /*
   * The attributes it names (#10366): a Named Attributes rule's, or the
   * only ones a pattern reads.
   */
  attributeKeys?: Array<string> | undefined;
  // How it was proven on the finding's own records: counts, never a value (#10366).
  proof?: DataSecurityScrubProofSummary | undefined;
}

/*
 * A rule's proof as a page says it (#10366): how many records it was run
 * on - the finding's own among them - in how many values it hid the data,
 * and how many of the place's other values it changed. Counts only.
 */
export interface DataSecurityScrubProofSummary {
  recordsRead: number;
  findingRecordsRead: number;
  valuesWithData: number;
  valuesStillWithData: number;
  otherValues: number;
  otherValuesChanged: number;
}

export function toScrubProofSummary(proof: {
  recordsRead: number;
  findingRecordsRead: number;
  valuesWithData: number;
  valuesStillWithData: number;
  otherValues: number;
  otherValuesChanged: number;
}): DataSecurityScrubProofSummary {
  return {
    recordsRead: proof.recordsRead,
    findingRecordsRead: proof.findingRecordsRead,
    valuesWithData: proof.valuesWithData,
    valuesStillWithData: proof.valuesStillWithData,
    otherValues: proof.otherValues,
    otherValuesChanged: proof.otherValuesChanged,
  };
}

export interface DataSecurityScrubImpact {
  isAvailable: boolean;
  // Why no rule can be made, in the server's words: what Scrub It would answer.
  unavailableReason?: string | undefined;
  // The enabled rule that already hides the finding's data, when one does.
  existingRule?:
    | { id: string; name: string; signal: DataSecurityScrubSignal }
    | undefined;
  rule?: DataSecurityScrubRulePlan | undefined;
  // What reads what the rule would hide: a log or trace rule's.
  readers?: TelemetryFieldReaders | undefined;
}

/*
 * DROPPING THE METRICS WHOSE NAMES HOLD A FINDING'S DATA (issue #9757).
 *
 * No rule can take the data out of a metric's name: a pipeline rule only
 * renames a metric whole. What one can do, until the code is fixed, is drop
 * the new data points of every metric of the service whose name has the data
 * type's shape - a metric pipeline Drop rule. That loses them for good, so it
 * is an action of its own, asked for deliberately, after the page has said
 * what it drops and which monitors, dashboards, SLOs and recording rules
 * that leaves without data (#9946).
 */

// Why the metrics named with a finding's data cannot be dropped by a rule.
export enum DataSecurityDropMetricUnavailableReason {
  // The finding is not in a metric's name.
  NotAMetricName = "NotAMetricName",
  /*
   * Its data type has no pattern a rule could find it in a name by: found by
   * field names, or only by the words around it, or one of the project's own.
   */
  NoPattern = "NoPattern",
  // The service the metrics were sent under is gone.
  NoService = "NoService",
}

// A dashboard's widget that reads a metric the drop would empty.
export interface DataSecurityMetricUserWidget {
  // The id the board draws it under: a link opens the dashboard at it (#10084).
  id: string;
  // Its title, or "" when it has none.
  title: string;
  // Its componentType ("chart"), which names it when it has no title.
  type: string;
}

/*
 * A monitor, a dashboard, an SLO or a metric recording rule that reads a
 * metric the drop would empty.
 */
export interface DataSecurityMetricUser {
  id: string;
  name: string;
  // A dashboard's: the widgets on it that read those metrics.
  widgets?: Array<DataSecurityMetricUserWidget> | undefined;
  // A recording rule's: the metric it writes, which finds it in its list.
  outputMetricName?: string | undefined;
  /*
   * A recording rule's: what reads the metric it writes, which no longer
   * includes those metrics either - and on down the chain (#10085). None
   * when nothing does.
   */
  outputReaders?: MetricOutputReaders | undefined;
}

export interface DataSecurityDropMetricImpact {
  isAvailable: boolean;
  unavailableReason?: DataSecurityDropMetricUnavailableReason | undefined;
  // The enabled rule that already drops them, when one does.
  existingRule?: { id: string; name: string } | undefined;
  // The name the rule would be given.
  ruleName?: string | undefined;
  /*
   * How many of the service's metrics written in the last day have a name
   * the rule drops - their names never leave the server - and whether there
   * were more than were counted. metricsCounted is false when they could not
   * be read just now: metricsMatched is then no count at all.
   */
  metricsMatched: number;
  isMetricsMatchedCapped: boolean;
  metricsCounted: boolean;
  /*
   * What reads a metric whose name the rule drops, of that service (or of
   * every service), and so gets no new data from it (#9946): monitors,
   * dashboards (with the widgets on them that read it), Metric SLOs of that
   * service, and metric recording rules. Named only where the reader may
   * read them; the rest are counted in ...Hidden, never named. Checked is
   * false when they could not be read just now: nothing is known of them.
   */
  monitors: Array<DataSecurityMetricUser>;
  dashboards: Array<DataSecurityMetricUser>;
  slos: Array<DataSecurityMetricUser>;
  recordingRules: Array<DataSecurityMetricUser>;
  monitorsChecked: boolean;
  dashboardsChecked: boolean;
  slosChecked: boolean;
  recordingRulesChecked: boolean;
  monitorsHidden: number;
  dashboardsHidden: number;
  slosHidden: number;
  recordingRulesHidden: number;
  /*
   * What reads the output metrics of the recording rules the reader may
   * not read (#10085): named where they may read it, never which rules
   * those are. None when nothing does.
   */
  recordingRulesHiddenOutputReaders?: MetricOutputReaders | undefined;
}

export interface DataSecurityDropMetricResult {
  ruleId: string;
  ruleName: string;
}

// What kind of record a telemetry finding's data was seen in.
export enum DataSecurityOccurrenceRecordKind {
  Log = "Log",
  Span = "Span",
  Exception = "Exception",
  AiCall = "AI call",
  Session = "Session",
  // A metric's data point: one series of the metric, at one moment.
  Metric = "Metric",
}

// Why a telemetry finding's records are not shown.
export enum DataSecurityOccurrencesUnavailableReason {
  // The reader may not read the store's telemetry themselves.
  NoTelemetryAccess = "NoTelemetryAccess",
  // It was found in recorded sessions, which the project's plan does not open.
  SessionReplayNotInPlan = "SessionReplayNotInPlan",
  // Records cannot be looked up at the finding's location.
  UnreadableLocation = "UnreadableLocation",
  // The service or RUM application the telemetry was sent under is gone.
  NoOwner = "NoOwner",
  /*
   * The names-and-addresses model found it, and cannot run on this server
   * just now: only it can tell its data in a record (#10926).
   */
  ModelUnavailable = "ModelUnavailable",
}

// What a part of a record's excerpt is.
export enum DataSecurityOccurrenceExcerptPartKind {
  // The record's own text, as it reads.
  Text = "Text",
  // The finding's data, masked: what the excerpt is about.
  Match = "Match",
  // Other sensitive data beside it, masked too.
  Masked = "Masked",
}

export interface DataSecurityOccurrenceExcerptPart {
  kind: DataSecurityOccurrenceExcerptPartKind;
  text: string;
}

/*
 * What a record holds at a finding's location, around the finding's data:
 * a log line, an exception's message, an attribute's value, a prompt - cut
 * to the part that matters, with every sensitive value in it masked as a
 * finding's samples are, and the finding's own data marked. Shown only to
 * someone who may read that telemetry; the record itself shows it whole.
 */
export interface DataSecurityOccurrenceExcerpt {
  // The attribute the value is under, as the record names it: user.email.
  field?: string | undefined;
  // For a span event's attribute: the event's name.
  event?: string | undefined;
  parts: Array<DataSecurityOccurrenceExcerptPart>;
  // The value goes on before the first part, or after the last.
  isCutAtStart: boolean;
  isCutAtEnd: boolean;
}

// Which records a finding's records were read from.
export enum DataSecurityOccurrencesSource {
  // The very records the last scan found it in (DataStoreFinding.sampleRecords).
  SampledRecords = "SampledRecords",
  // The records written in the hour the last scan read, before scans kept them.
  SampleWindow = "SampleWindow",
  // The newest records of the last days: when no scan has seen it.
  Recent = "Recent",
}

/*
 * One record a telemetry finding's data was seen in: enough to open it -
 * the trace, the log line, the exception, the session - and the data,
 * masked as a finding's samples are, in its place in the record (excerpt).
 */
export interface DataSecurityFindingOccurrence {
  // When the record was written (ISO 8601).
  time: string;
  recordKind: DataSecurityOccurrenceRecordKind;
  // The service whose telemetry it is.
  serviceId?: string | undefined;
  // For a session replay store: the RUM application.
  rumApplicationId?: string | undefined;
  traceId?: string | undefined;
  spanId?: string | undefined;
  /*
   * A span's or an AI call's name, an exception's type, a metric's name -
   * a metric's with every sensitive value in it masked, as an excerpt's.
   */
  name?: string | undefined;
  /*
   * A metric's data point: its metric's name as the table keys it, to open
   * it in the metrics explorer - only when no sensitive data is in the
   * name, so no value ever goes into an address.
   */
  metricName?: string | undefined;
  /*
   * A log line's own id (the Log row's _id): the logs explorer opens that
   * very line by it, with its time (#9793). Absent from a server of the
   * release before, whose links open the line's request or second instead.
   */
  logId?: string | undefined;
  // A log line's severity.
  severity?: string | undefined;
  // An exception's group.
  fingerprint?: string | undefined;
  sessionId?: string | undefined;
  maskedValue: string;
  excerpt?: DataSecurityOccurrenceExcerpt | undefined;
}

export interface DataSecurityFindingOccurrences {
  // The newest first.
  occurrences: Array<DataSecurityFindingOccurrence>;
  // The window read (ISO 8601).
  since: string;
  until: string;
  // How many records with a value at the finding's location were read.
  recordsRead: number;
  // Every such record in the window was read.
  isComplete: boolean;
  unavailableReason?: DataSecurityOccurrencesUnavailableReason | undefined;
  // Which records were read; Recent when absent (a server of the release before).
  source?: DataSecurityOccurrencesSource | undefined;
  // When a scan last saw the finding (ISO 8601): the records it was found in are from then.
  lastSeenAt?: string | undefined;
  /*
   * For a finding the names-and-addresses model made: how many of the
   * values read the model had no time to read (#10926). A record that held
   * the data among them is not listed. Absent when it read them all.
   */
  modelValuesNotRead?: number | undefined;
}

/*
 * What Explain with AI answers (#10369): the issue's analysis as Markdown,
 * as the API and the MCP have always read it, and as data - each only what
 * the caller may read - and whether it was written now.
 */
export interface DataSecurityExplainResult {
  markdown: string;
  analysis?: DataSecurityIssueAnalysisView | null | undefined;
  // A model call was made for it now: there was none, its input changed, or it was asked for again.
  isNew?: boolean | undefined;
  /*
   * The group of issues one mistake made that the issue is one of (#10370),
   * for a reader of issues across the whole project: its cause is fixed
   * once, for all of them.
   */
  group?: DataSecurityIssueGroupJSON | null | undefined;
}

/*
 * The analysis an issue keeps, as the caller may read it, or null: none,
 * or the project's AI is off.
 */
export interface DataSecurityIssueAnalysisResult {
  analysis: DataSecurityIssueAnalysisView | null;
  // The issue's group (#10370), as DataSecurityExplainResult says it.
  group?: DataSecurityIssueGroupJSON | null | undefined;
}

// A repository the person may ask OneUptime AI to work in (#10362).
export interface DataSecurityFixRepository {
  id: string;
  name: string;
}

export interface DataSecurityFixResult {
  // What happened, for the toast: a run started, or why it could not.
  message: string;
  aiRunId?: string | undefined;
  /*
   * When the person must choose the repository: those of the project's
   * they may ask OneUptime AI to work in, and only those.
   */
  repositories?: Array<DataSecurityFixRepository> | undefined;
  /*
   * A telemetry fix's plan that changed since it was shown (#10367):
   * nothing started, and the plan as it is now is here to show again.
   */
  plan?: DataSecurityTelemetryFixPlanJSON | undefined;
}

/*
 * How the repository a telemetry fix goes to was chosen (#10367): from the
 * files its leaks' records name (StackTraceRepoResolver), by the name of
 * the service, as the project's only repository, as the repository the
 * service's other leaks are in - or by the person, when nothing decides.
 */
export enum DataSecurityTelemetryFixRepositoryChoice {
  StackTrace = "stack-trace",
  NameMatch = "name-match",
  OnlyRepository = "only-repository",
  ServiceLeaks = "service-leaks",
  Picked = "picked",
  // A RUM application's: the files its newest release's source maps name are there (#10933).
  SourceMaps = "source-maps",
}

export interface DataSecurityTelemetryFixRepository {
  id: string;
  name: string;
  choice: DataSecurityTelemetryFixRepositoryChoice;
}

/*
 * What a telemetry issue's Fix with AI would do now (#10367): one pull
 * request, in one repository, for every open telemetry leak of the issue's
 * service written there - each leak's places as its records name them,
 * how each is fixed, the files OneUptime AI starts from and the issues it
 * fixes. Places, keys, data types and masked templates only: never a value
 * or a record.
 */
export interface DataSecurityTelemetryFixPlanJSON {
  /*
   * Whose code it changes: a service's, or a RUM application's front end
   * (#10933) - left out, a service's. serviceId and serviceName are the
   * owner's either way.
   */
  ownerKind?: TelemetryLeakFixOwnerKind | undefined;
  serviceId: string;
  serviceName: string;
  strategy: TelemetryLeakFixStrategy;
  placeCount: number;
  leaks: Array<TelemetryLeakFixLeak>;
  issues: Array<TelemetryLeakFixIssue>;
  redactionKeys: Array<string>;
  redactionDataTypes: Array<string>;
  startFiles: Array<string>;
  // The service's folder in the repository, when it is one of several (a monorepo).
  folder?: string | undefined;
  hasSecrets: boolean;
  // Where it goes; none when nothing decides and the person picks.
  repository?: DataSecurityTelemetryFixRepository | undefined;
  // What the person picks among, when nothing decides: those they may ask in.
  repositories?: Array<DataSecurityFixRepository> | undefined;
  // The plan the person was shown: Fix with AI sends it back.
  fingerprint: string;
  // A fix of these leaks already on its way: the plan is not asked twice.
  existing?: DataSecurityIssueCodeFixJSON | undefined;
}

export interface DataSecurityTelemetryFixPlanResult {
  plan: DataSecurityTelemetryFixPlanJSON | null;
  // Why there is no plan, in words a person reads.
  message?: string | undefined;
}

/*
 * Where an issue's fix in code stands (#10367): its Code task - Fix with
 * AI's, a service's telemetry fix, a group's cause - as the reader may read
 * it: being written, open as a pull request, waiting for them, ended
 * without one or failed (DeclaredCodeChangeState); the pull request's own
 * state, open, merged or closed; and, once merged, what production showed
 * (#10368, FixProductionReport). The pull request's link goes only to a
 * reader of its repository.
 */
export interface DataSecurityIssueCodeFixPullRequestJSON {
  number?: number | undefined;
  url?: string | undefined;
  title?: string | undefined;
  // PullRequestState: "open", "closed" or "merged".
  state: string;
  production?: FixProductionReport | undefined;
}

export interface DataSecurityIssueCodeFixJSON {
  taskId: string;
  // The task's recipe (CodeFixTaskType).
  recipe: string;
  // DeclaredCodeChangeState's words: writing, opened, waiting, ended, failed, hidden.
  state: string;
  repositoryName?: string | undefined;
  // How many issues its pull request fixes, this one among them.
  issueCount: number;
  serviceName?: string | undefined;
  pullRequest?: DataSecurityIssueCodeFixPullRequestJSON | undefined;
}

// Where a secret was seen (#10367): what a person rotating it checks.
export interface DataSecuritySecretSighting {
  dataTypeName: string;
  location: string;
  storeName: string;
  signal?: TelemetryLeakSignal | undefined;
  firstSeenAt?: string | undefined;
  lastSeenAt?: string | undefined;
}

export interface DataSecurityIssueCodeFixResult {
  fix: DataSecurityIssueCodeFixJSON | null;
  // For a secret's issue: where it was seen. A code fix stops new copies only.
  secretSightings?: Array<DataSecuritySecretSighting> | undefined;
}

// Why a store cannot take a response action now.
export enum DataSecurityResponseUnavailableReason {
  // The store was not found through a cloud connection.
  NotThroughACloud = "NotThroughACloud",
  // Its cloud connection is gone, or turned off.
  ConnectionGone = "ConnectionGone",
  // Its connection's "Data security response" setting is off.
  ResponseOff = "ResponseOff",
  // The store is marked public by design: its public access stays.
  PublicByDesign = "PublicByDesign",
}

export interface DataSecurityResponseActionAvailability {
  action: DataSecurityResponseAction;
  isAvailable: boolean;
  unavailableReason?: DataSecurityResponseUnavailableReason | undefined;
}

export interface DataSecurityResponseAvailability {
  // The actions a store of its kind takes; none for the others.
  actions: Array<DataSecurityResponseActionAvailability>;
  // The connection to turn the response on for, when that is what is missing.
  cloudConnectionId?: string | undefined;
}

export interface DataSecurityResponseResult {
  // Whether anything changed: false when the store was already closed.
  changed: boolean;
  summary: string;
}

/*
 * WHAT ONEUPTIME AI SEES, AS DATA SECURITY > SETTINGS > ONEUPTIME AI SHOWS IT
 * (#10365): the model each feature runs on, and the exact input one real
 * issue of the project would send. What each feature sends and keeps is
 * the catalog's (DataSecurityAiFeatures); this is what only the server
 * knows.
 */

// A model a feature runs on, as Settings names it: never its key or address.
export interface DataSecurityAiModelSummary {
  name: string;
  llmType: string;
  modelName: string;
  // One of the project's own providers, or the server's, which every project shares.
  isProjectProvider: boolean;
  // Run where its owner runs it: Ollama, vLLM or any OpenAI-compatible endpoint.
  isSelfHosted: boolean;
}

// Why Settings shows no example.
export enum DataSecurityAiExampleUnavailableReason {
  // The project has no open issue to show one for.
  NoIssue = "NoIssue",
  // The reader may not read the project's issues.
  NoPermission = "NoPermission",
}

/*
 * Explain with AI's input for one issue, exactly as it would be sent - but
 * the project's AI context, which goes first in its system message, is
 * said by its length: it is the project's settings to read.
 */
export interface DataSecurityAiInputExample {
  dataSecurityIssueId: string;
  issueTitle: string;
  // The system message, without the AI context.
  system: string;
  // The user message: one JSON value of data.
  data: JSONObject;
  // What Fix with AI would ask the coding agent for the same issue.
  fixRequest: string;
  // The AI context's length in characters; 0 when the project has none.
  aiContextCharacterCount: number;
}

export interface DataSecurityAiInputResponse {
  // The project's Enable AI: with it off, nothing is sent at all.
  isAiEnabled: boolean;
  /*
   * Whether the reader may read the project's LLM providers: the models
   * below are named only to who may (LlmProvider's readers).
   */
  canReadModels: boolean;
  // What Explain and the field suggestions run on when no AI rule picks one.
  projectModel: DataSecurityAiModelSummary | null;
  // What Fix with AI's coding agent runs on.
  codeAgentModel: DataSecurityAiModelSummary | null;
  // Only when asked for (withExample): null otherwise.
  example: DataSecurityAiInputExample | null;
  exampleUnavailableReason?: DataSecurityAiExampleUnavailableReason | undefined;
}
