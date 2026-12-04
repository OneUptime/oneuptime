import DocsNav, { NavGroup, NavLink } from "../../../FeatureSet/Docs/Utils/Nav";
import {
  DocsHeading,
  NAV_PAGES,
  TRANSLATED_LANGUAGES,
  hasPage,
  readPage,
  scanMarkdown,
} from "./DocsContentSupport";
import { tables } from "./DocsPageShape";
import {
  ASSESS_EXPOSURE,
  READS_NOT_LOGGED,
} from "../../../FeatureSet/Dashboard/src/Components/SecurityCase/Exposure/ExposureAssessmentCopy";
import {
  BREACH_LAW_RULES,
  BREACH_PLACE_CHOICES,
  BreachLawFamily,
  BreachLawRule,
  BreachPlace,
  COVERED_US_STATES,
  UNCOVERED_US_STATES,
  isUsStateRule,
} from "Common/Types/DataSecurity/BreachLaws";
import {
  ASSESSED_ON_ITS_OWN_SENSITIVITIES,
  EXPOSING_CHANGE_LOOKBACK_IN_DAYS,
} from "Common/Types/DataSecurity/ExposureAssessment";
import {
  buildMetricScrubFilters,
  buildScrubPatternForDataType,
  CoveringScrubRule,
  findCoveringScrubRule,
  getMetricDropUnavailableReason,
  METRIC_PATTERN_TYPE_OF_DATA_TYPE,
  nameScrubItRule,
  TelemetryFindingReference,
} from "Common/Server/Utils/DataSecurity/Telemetry/TelemetryScrubCoverage";
import {
  ModelBudget,
  ModelStoreBudget,
} from "Common/Server/Utils/DataSecurity/Model/ModelBudget";
import {
  isTestPersonName,
  isTestStreetAddress,
  UNSURE_SCORE,
} from "Common/Utils/DataSecurity/Model/RecognizedEntity";
import { isFreeTextFieldName } from "Common/Utils/DataSecurity/FreeTextFieldNames";
import DataConfidence from "Common/Types/DataSecurity/DataConfidence";
import { readableForModel } from "Common/Utils/DataSecurity/Model/ModelTextReading";
import {
  alignTelemetryLeakTemplates,
  maskUnprovenWords,
} from "Common/Utils/DataSecurity/TelemetryLeakTemplate";
import BUILT_IN_DETECTORS, {
  getBuiltInDetectorsOf,
} from "Common/Utils/DataSecurity/Detectors/Index";
import { readScanWarning } from "Common/Types/DataSecurity/ScanWarnings";
import ObjectID from "Common/Types/ObjectID";
import {
  CARD_LINE,
  cardLines,
  cardTargets,
  comparableFence,
  escapeRegExp,
  inlineCode,
  listItemCount,
  strayMarkers,
  tableShape,
} from "./DocsTranslationChecks";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import {
  CloudConnectionAuthMethod,
  CloudConnectionDefinition,
  CloudConnectionField,
  DATA_SECURITY_FIELD_KEY,
  DATA_SECURITY_RESPONSE_FIELD_KEY,
  getCloudConnectionDefinition,
} from "Common/Types/CloudConnection/CloudConnectionCatalog";
import {
  AWS_DATA_SECURITY_CONFIGURATION_ACTION_GROUPS,
  AWS_DATA_SECURITY_CONTENT_ACTIONS,
  AWS_DATA_SECURITY_CONTENT_RESOURCES,
  AWS_DATA_SECURITY_GROUP_NAME,
  AWS_DATA_SECURITY_KMS_CONDITION,
  AWS_DATA_SECURITY_POLICY_NAME,
  AWS_DATA_SECURITY_RESPONSE_ACTIONS,
  AWS_DATA_SECURITY_RESPONSE_POLICY_NAME,
  AZURE_DATA_SECURITY_CONTENT_ROLE,
  AZURE_DATA_SECURITY_RESPONSE_ACTIONS,
  AZURE_DATA_SECURITY_RESPONSE_ROLE,
  AZURE_READ_ONLY_ROLE,
  AwsReadOnlyActionGroup,
  CloudConnectionSetupScope,
  GCP_DATA_SECURITY_CONTENT_ROLES,
  GCP_DATA_SECURITY_CONTENT_SERVICES,
  GCP_DATA_SECURITY_RESPONSE_PERMISSIONS,
  GCP_DATA_SECURITY_RESPONSE_ROLE_ID,
  getAwsAccessKeySetupCommand,
  getAwsDataSecurityPolicy,
  getAwsDataSecurityPolicyDocument,
  getAwsRoleSetupCommand,
  getAzureSetupCommand,
  getCloudConnectionCommandSettings,
  getCloudConnectionSetupCommand,
  getGcpSetupCommand,
} from "Common/Types/CloudConnection/CloudConnectionSetupCommands";
import ComplianceFramework, {
  ALL_COMPLIANCE_FRAMEWORKS,
  COMPLIANCE_FRAMEWORK_INFO,
} from "Common/Types/DataSecurity/ComplianceFramework";
import {
  COMPLIANCE_REQUIREMENTS,
  ComplianceRequirementInfo,
  getChecksForRequirement,
} from "Common/Types/DataSecurity/ComplianceRequirementCatalog";
import DataCategory, {
  ALL_DATA_CATEGORIES,
  DATA_CATEGORY_DESCRIPTION,
  isPersonalDataCategory,
} from "Common/Types/DataSecurity/DataCategory";
import {
  ALL_DATA_SECURITY_CHECK_GROUPS,
  DATA_SECURITY_CHECKS,
  DataSecurityCheckGroup,
  DataSecurityCheckInfo,
  DataSecurityCheckStatus,
  checkAppliesToKind,
  getDataSecurityCheck,
} from "Common/Types/DataSecurity/DataSecurityCheckCatalog";
import {
  DECLARED_DATA_STORES,
  DECLARED_STORE_PURPOSE,
  DeclaredDataStoreInfo,
  DeclaredStoreReaders,
  DeclaredStoreRetentionBasis,
  SECURITY_EVENTS_SCANS_ONLY_TEXT,
  getDeclaredRetentionText,
} from "Common/Types/DataSecurity/DeclaredDataStore";
import { NETWORK_FLOW_RETENTION_IN_DAYS } from "Common/Types/NetFlow/NetworkFlowRetention";
import { SECURITY_ADDRESS_VAULT_RETENTION_IN_DAYS } from "Common/Types/SecurityEvent/SecurityAddressVaultRetention";
import { SECURITY_USER_VAULT_RETENTION_IN_DAYS } from "Common/Types/SecurityEvent/SecurityUserVaultRetention";
import { NO_BREAK_SPACE } from "Common/Types/NoBreakSpaces";
import NetworkFlow from "Common/Models/AnalyticsModels/NetworkFlow";
import SecurityEvent from "Common/Models/AnalyticsModels/SecurityEvent";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import Permission, { PermissionProps } from "Common/Types/Permission";
import { PermissionHelper } from "Common/Types/PermissionHelper";
import {
  DATA_SECURITY_API_ROUTES,
  DataSecurityDropMetricUnavailableReason,
} from "Common/Types/DataSecurity/DataSecurityApiTypes";
import {
  DATA_SECURITY_AI_VERDICT_TITLES,
  DATA_SECURITY_AI_VERDICTS,
} from "Common/Types/DataSecurity/DataSecurityIssueAnalysis";
import {
  DATA_SECURITY_AI_ALWAYS_ASKS,
  DATA_SECURITY_AI_DEFAULT_ANALYZED_SEVERITIES,
  DataSecurityAiChangeSafety,
} from "Common/Types/DataSecurity/DataSecurityAi";
import { MIN_STORES_FOR_DATA_STORE_OWNER_RULE } from "Common/Types/DataSecurity/DataStoreOwnerProposal";
import {
  DATA_STORE_FINDING_VERDICT_LIMITS,
  DATA_STORE_FINDING_VERDICT_TITLES,
  DATA_STORE_FINDING_VERDICTS,
  FindingWrongMatchSign,
} from "Common/Types/DataSecurity/DataStoreFindingVerdict";
import { SCAN_TUNING_LIMITS } from "Common/Types/DataSecurity/DataSecurityScanTuning";
import {
  getFindingNameKey,
  getWrongMatchSigns,
} from "Common/Utils/DataSecurity/FindingJudgement";
import {
  ALL_DATA_SECURITY_RESPONSE_ACTIONS,
  BLOCKABLE_DATA_STORE_KINDS,
  DATA_SECURITY_RESPONSE_ACTION_CHECKS,
  DATA_SECURITY_RESPONSE_ACTION_KINDS,
  DataSecurityResponseAction,
  SHAREABLE_DATA_STORE_KINDS,
} from "Common/Types/DataSecurity/DataSecurityResponseAction";
import {
  SECURITY_PLAYBOOK_ACTIONS,
  SecurityPlaybookActionCategory,
  SecurityPlaybookActionDefinition,
  SecurityPlaybookActionType,
} from "Common/Types/SecurityPlaybook/SecurityPlaybookAction";
import { regionMatches } from "Common/Types/DataSecurity/DataSecurityResidency";
import {
  RISK_BASE_BY_SEVERITY,
  getRiskScore,
  volumeWeight,
} from "Common/Types/DataSecurity/DataSecurityRisk";
import DataSensitivity, {
  ALL_DATA_SENSITIVITIES,
  DATA_SENSITIVITY_DESCRIPTION,
} from "Common/Types/DataSecurity/DataSensitivity";
import {
  IDENTITY_BREADTH_POINTS,
  IDENTITY_CHANGE_POINTS,
  IDENTITY_EXTERNAL_POINTS,
  IDENTITY_PUBLIC_POINTS,
  IDENTITY_SENSITIVITY_POINTS,
  IDENTITY_UNUSED_POINTS,
  getIdentityRiskScore,
} from "Common/Types/DataSecurity/DataSecurityIdentity";
import {
  MAX_UNPLACED_FIELDS_PER_SCAN,
  MIN_UNPLACED_VALUES,
  valueShape,
} from "Common/Utils/DataSecurity/UnplacedFields";
import {
  MIN_CANDIDATE_FIELDS,
  MIN_CANDIDATE_STORES,
} from "Common/Utils/DataSecurity/DataTypeCandidates";
import {
  DROPPED_DATA_TYPE_COOLDOWN_DAYS,
  MAX_SCATTERED_MATCH_SHARE,
  MIN_GROUP_MATCH_SHARE,
  PROVING_HOURS,
} from "Common/Utils/DataSecurity/DataTypeProposal";
import {
  DataStoreAccessLevel,
  DataStorePrincipalType,
} from "Common/Types/DataSecurity/DataStoreAccess";
import DataStoreEnvironment from "Common/Types/DataSecurity/DataStoreEnvironment";
import {
  DATA_STORE_KINDS,
  DataStoreFamily,
  DataStoreKind,
  DataStoreKindInfo,
  DataStoreProvider,
  PROBE_SCANNABLE_DATA_STORE_KINDS,
  WORKER_CLAIMED_DATA_STORE_KINDS,
} from "Common/Types/DataSecurity/DataStoreKind";
import {
  ALL_DATA_STORE_EXPOSURES,
  DATA_STORE_EXPOSURE_DESCRIPTION,
  DATA_STORE_EXPOSURE_WEIGHT,
  DataStoreExposure,
} from "Common/Types/DataSecurity/DataStorePosture";
import {
  DATA_TYPE_CATALOG,
  DataTypeInfo,
} from "Common/Types/DataSecurity/DataTypeCatalog";
import SecuritySeverity from "Common/Types/SecuritySeverity";
import SecurityDetectionSource from "Common/Types/SecurityCase/SecurityDetectionSource";
import { SecurityEntityType } from "Common/Types/SecurityCase/SecurityEntity";
import { ALL_CUSTOM_DATA_TYPE_VALIDATORS } from "Common/Utils/DataSecurity/CustomDataTypeDetector";
import {
  CONTEXT_AFTER,
  CONTEXT_BEFORE,
  DataTypeDetector,
} from "Common/Utils/DataSecurity/Detector";
import {
  classifyField,
  FieldClassification,
  MAX_FIELD_VALUES,
  MAX_FIELD_VALUE_LENGTH,
} from "Common/Utils/DataSecurity/FieldClassifier";
import { MAX_MASKED_SAMPLES } from "Common/Utils/DataSecurity/FindingTally";
import {
  maskCardNumber,
  maskEmail,
  maskModelFoundValue,
  maskValue,
} from "Common/Utils/DataSecurity/Masking";
import {
  findSensitiveValues,
  MAX_SCANNED_TEXT_LENGTH,
  TextMatch,
  WINDOW_OVERLAP,
  WINDOW_SIZE,
} from "Common/Utils/DataSecurity/TextScanner";
import {
  FINGERPRINT_BITS,
  FINGERPRINT_SLOTS,
} from "Common/Server/Utils/DataSecurity/Fingerprint";
import { DATA_STORE_CONTENT_SCAN_OVERDUE_AFTER_IN_MS } from "Common/Utils/DataSecurity/DataStoreContentScanSchedule";
import { MAX_OUTPUT_METRIC_DEPTH } from "Common/Types/Metrics/MetricOutputReaders";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";
import { drawnDashboardLabel } from "./DocsDashboardLabels";

/*
 * The Data Security docs (Content/en/data-security), held to the product they
 * describe, so a table can never drift from the catalog it copies:
 *
 *   - every built-in data type, with its id, line, sensitivity and country
 *     (Types/DataSecurity/DataTypeCatalog), and how values are found
 *     (Utils/DataSecurity: the context window, the windows text is read in,
 *     the field thresholds);
 *   - every check, by group, with what it runs on, what it checks and its
 *     severity for each sensitivity (DataSecurityCheckCatalog), the risk
 *     score's factors (DataSecurityRisk) and an accepted risk's longest life;
 *   - the three levels of a cloud connection and exactly what each grants
 *     (CloudConnectionCatalog, CloudConnectionSetupCommands), the project's
 *     settings and their defaults (DataSecuritySetting and its service), and
 *     what a finding keeps (Masking, FindingTally, Fingerprint);
 *   - telemetry scans' limits (TelemetryDataScanner) and Scrub It's rules
 *     (TelemetryScrubCoverage), flows (DataSecurityFlows), exposure and
 *     residency, the frameworks and their requirements
 *     (ComplianceFramework, ComplianceRequirementCatalog), and the
 *     integrations, API routes and MCP records.
 *
 * Server modules that reach a database, a cloud or ClickHouse are read as
 * text, as the other docs facts suites read them. The translations are held
 * to the English pages here too: the same tables row for row, the same ids
 * in the same rows, the same code, cards and list items, and no marker left
 * on the drawn page.
 */

const REPO: string = path.resolve(__dirname, "../../../../..");

const INDEX: string = "data-security/index";
const SETUP: string = "data-security/setup";
const DATA_TYPES: string = "data-security/data-types";
const CHECKS: string = "data-security/checks-and-issues";
const TELEMETRY: string = "data-security/telemetry";
const FLOWS: string = "data-security/flows-access-residency";
const COMPLIANCE: string = "data-security/compliance";
const INTEGRATIONS: string = "data-security/integrations";
// OneUptime AI in Data Security (#10365): its own facts, DataSecurityAiDocsFacts.
const AI: string = "data-security/ai";

const PAGES: ReadonlyArray<string> = [
  INDEX,
  SETUP,
  DATA_TYPES,
  CHECKS,
  TELEMETRY,
  FLOWS,
  COMPLIANCE,
  INTEGRATIONS,
  AI,
];

const LINE_BREAK: RegExp = /\n/;
const THOUSANDS: RegExp = /,/g;
const INLINE_ID: RegExp = /`([a-z0-9-]+)`/;

function source(file: string): string {
  return fs.readFileSync(path.join(REPO, "packages", file), "utf8");
}

const SERVER: string = "Common/Server/Utils/DataSecurity";

// The settings' severity id columns, and the picker each is on the page.
const SEVERITY_ID_TITLES: Readonly<Record<string, string>> = {
  "Alert Severity ID": "Alert Severity",
  "Incident Severity ID": "Incident Severity",
};

function english(page: string): string {
  return readPage("en", page);
}

// The lines under a heading, to the next heading of its level or above.
function section(markdown: string, heading: string): string {
  const headings: Array<DocsHeading> = scanMarkdown(markdown).headings;
  const level: number = (heading.match(/^#+/)?.[0] || "").length;
  const text: string = heading.replace(/^#+\s+/, "");
  const index: number = headings.findIndex((entry: DocsHeading): boolean => {
    return entry.level === level && entry.text === text;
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

// A table's body rows, without its header.
function rows(table: Array<Array<string>> | undefined): Array<Array<string>> {
  expect(table).toBeDefined();
  return (table as Array<Array<string>>).slice(1);
}

function only<T>(items: Array<T>): T {
  expect(items).toHaveLength(1);
  return items[0] as T;
}

// "2,000" as a number.
function count(text: string): number {
  return Number(text.replace(THOUSANDS, ""));
}

function withoutTicks(text: string): string {
  return text.split("`").join("").trim();
}

function list(cell: string): Array<string> {
  return cell.split(",").map(withoutTicks);
}

// A number constant of a source file, by its name.
function constant(file: string, name: string): number {
  const match: RegExpMatchArray | null = source(file).match(
    new RegExp(`\\b${name}: number =\\s*([0-9_* ]+);`),
  );

  expect({ file, name, found: Boolean(match) }).toEqual({
    file,
    name,
    found: true,
  });

  return (match?.[1] || "")
    .replace(/_/g, "")
    .split("*")
    .map((part: string): number => {
      return Number(part.trim());
    })
    .reduce((product: number, factor: number): number => {
      return product * factor;
    }, 1);
}

// How a check's table row names what it runs on.
function runsOn(check: DataSecurityCheckInfo): string {
  if (check.kinds) {
    return check.kinds.join(", ");
  }

  if (!check.families) {
    return "Every store";
  }

  // No check applies to the stores OneUptime declares, whatever its families (#10398).
  const storing: Array<string> = Object.values(DataStoreFamily).filter(
    (family: string): boolean => {
      return (
        family !== DataStoreFamily.Telemetry &&
        family !== DataStoreFamily.SecurityRecords
      );
    },
  );

  if (
    check.families.length === storing.length &&
    storing.every((family: string): boolean => {
      return (check.families as ReadonlyArray<string>).includes(family);
    })
  ) {
    return "Every store but telemetry";
  }

  return check.families.join(", ");
}

// A check's severity for Restricted, Confidential, Internal and Public data.
function severities(check: DataSecurityCheckInfo): string {
  return ALL_DATA_SENSITIVITIES.map((sensitivity: DataSensitivity): string => {
    return check.severityBySensitivity[sensitivity] || "—";
  }).join(" / ");
}

function categoriesInCatalogOrder(): Array<DataCategory> {
  const categories: Array<DataCategory> = [];

  for (const info of DATA_TYPE_CATALOG) {
    if (!categories.includes(info.category)) {
      categories.push(info.category);
    }
  }

  return categories;
}

// A setting's title and default, as the model declares them.
function settingDefault(title: string): string | null {
  const model: string = source(
    "Common/Models/DatabaseModels/DataSecuritySetting.ts",
  );
  const at: number = model.indexOf(`title: "${title}"`);

  expect({ title, found: at >= 0 }).toEqual({ title, found: true });

  const columnEnd: number = model.indexOf("public ", at);
  const declaration: string = model.slice(at, columnEnd);
  const value: RegExpMatchArray | null = declaration.match(
    /\n\s+default: ([^,\n]+),/,
  );

  return value ? (value[1] as string).trim() : null;
}

describe("Data Security in the docs' navigation", () => {
  it("is a group of its own beside Security, opening on its overview", () => {
    const groups: Array<string> = DocsNav.map((group: NavGroup): string => {
      return group.title;
    });
    const group: NavGroup = DocsNav.find((candidate: NavGroup): boolean => {
      return candidate.title === "Data Security";
    }) as NavGroup;

    expect(group).toBeDefined();
    expect(group.section).toBe("Observability");
    expect(groups.indexOf("Data Security")).toBe(
      groups.indexOf("Security") + 1,
    );
    expect(
      group.links.map((link: NavLink): string => {
        return link.url;
      }),
    ).toEqual(
      PAGES.map((page: string): string => {
        return `/docs/${page}`;
      }),
    );

    for (const page of PAGES) {
      expect(NAV_PAGES).toContain(page);
    }
  });

  it("is where the Dashboard's Data Security guide sends people", () => {
    expect(
      source(
        "App/FeatureSet/Dashboard/src/Pages/DataSecurity/Documentation.tsx",
      ),
    ).toContain("/data-security/index`");
  });
});

describe("Data Security overview", () => {
  const page: string = english(INDEX);

  it("counts the data types, checks and frameworks there are", () => {
    expect(page).toContain(`${DATA_TYPE_CATALOG.length} data types`);
    expect(page).toContain(
      `${DATA_SECURITY_CHECKS.length} checks of each store`,
    );
    expect(ALL_COMPLIANCE_FRAMEWORKS).toHaveLength(9);
    expect(page).toContain("nine frameworks");
  });

  it("lists every kind of store, by where it lives, and which have content samples", () => {
    const providers: Array<[string, DataStoreProvider]> = [
      ["AWS", DataStoreProvider.Aws],
      ["Azure", DataStoreProvider.Azure],
      ["Google Cloud", DataStoreProvider.Gcp],
      ["Stores you run", DataStoreProvider.SelfManaged],
      ["OneUptime", DataStoreProvider.OneUptime],
    ];

    expect(
      rows(tables(section(page, "## What counts as a data store"))[0]),
    ).toEqual(
      providers.map(([where, provider]: [string, DataStoreProvider]) => {
        const kinds: Array<DataStoreKindInfo> = DATA_STORE_KINDS.filter(
          (info: DataStoreKindInfo): boolean => {
            return info.provider === provider;
          },
        );

        return [
          where,
          kinds
            .map((info: DataStoreKindInfo): string => {
              return info.kind;
            })
            .join(", "),
          kinds
            .filter((info: DataStoreKindInfo): boolean => {
              return info.contentScannable;
            })
            .map((info: DataStoreKindInfo): string => {
              return info.kind;
            })
            .join(", "),
        ];
      }),
    );
    expect(
      new Set(
        DATA_STORE_KINDS.map((info: DataStoreKindInfo): string => {
          return info.provider;
        }),
      ).size,
    ).toBe(providers.length);
  });

  it("says an archived store's open issues are resolved, as discovery does, and open again when it comes back", () => {
    const discovery: string = source(`${SERVER}/DataSecurityDiscovery.ts`);
    const reconciler: string = source(
      `${SERVER}/DataSecurityIssueReconciler.ts`,
    );
    const lifecycle: string = section(
      english(CHECKS),
      "## What happens to an issue",
    );

    expect(discovery).toContain("resolveIssuesOfArchivedStore");
    expect(discovery).toContain(
      "DataSecurityIssueAlerts.resolveForClosedIssues",
    );
    // Only the open ones: an accepted risk and a person's verdict stay.
    expect(reconciler).toContain(
      "status: new Includes([DataSecurityIssueStatus.Open]),",
    );
    expect(page).toContain(
      "once its source no longer lists it, and its open issues are resolved",
    );
    expect(page).toContain("and an issue whose check still fails opens again.");
    expect(lifecycle).toContain("or its store was archived.");
  });

  it("gives the schedule the Workers run", () => {
    const jobs: string = source(
      "App/FeatureSet/Workers/Jobs/DataSecurity/DataSecurityJobs.ts",
    );
    const schedule: string = section(page, "## How often it runs");

    for (const [job, cron] of [
      ["DataSecurity:Discover", "EVERY_FIFTEEN_MINUTE"],
      ["DataSecurity:ReadDueConnections", "EVERY_HOUR"],
      ["DataSecurity:ScanTelemetry", "EVERY_HOUR"],
      ["DataSecurity:EvaluateAll", "EVERY_DAY"],
    ] as Array<[string, string]>) {
      const at: number = jobs.indexOf(`"${job}"`);

      expect({ job, found: at >= 0 }).toEqual({ job, found: true });
      expect(jobs.slice(at, at + 200)).toContain(`schedule: ${cron},`);
    }

    expect(schedule).toContain("| Find new stores | Every 15 minutes |");
    expect(schedule).toContain(
      "| Sample each service's telemetry | Every hour, the last hour of it |",
    );
    expect(schedule).toContain("and once a day |");
    expect(
      constant(
        `${SERVER}/DataSecurityRunner.ts`,
        "CONFIGURATION_READ_INTERVAL_IN_HOURS",
      ),
    ).toBe(24);
    // A change makes a read due once the last one is this old (#12357).
    expect(
      constant(
        `${SERVER}/DataSecurityRunner.ts`,
        "POSTURE_CHANGE_READ_INTERVAL_IN_HOURS",
      ),
    ).toBe(3);
    /*
     * Each account waits on its own last read, and in an AWS organization a
     * change's read covers only the accounts with one (#12625).
     */
    expect(schedule).toContain(
      "| Read a cloud connection's configuration | Once a day, and within the hour after CloudTrail records a change to the access, encryption, backups or sharing of a store in one of its AWS accounts, but at least 3 hours after that account's last read. In an AWS organization, that read covers only the accounts with such a change |",
    );
    expect(source(`${SERVER}/DataSecurityRunner.ts`)).toContain(
      "accountIds: accountIds.sort()",
    );
    expect(source(`${SERVER}/Cloud/Aws/AwsDataSecurityReader.ts`)).toContain(
      "scope.includes(account.id.trim())",
    );
    expect(settingDefault("Scan Every (Hours)")).toBe("24");
    expect(schedule).toContain("| Sample a store's content | Every 24 hours,");
    expect(source("Common/Server/API/DataSecurityAPI.ts")).toContain(
      ".slice(0, 5)",
    );
    expect(page).toContain("the **Overview** shows the five riskiest");
  });

  it("names who may set it up and read it, as the models allow", () => {
    const setting: string = source(
      "Common/Models/DatabaseModels/DataSecuritySetting.ts",
    );
    const store: string = source("Common/Models/DatabaseModels/DataStore.ts");
    const updates: string = setting.slice(
      setting.indexOf("const updatePermissions"),
      setting.indexOf("const deletePermissions"),
    );
    const reads: string = store.slice(
      store.indexOf("const readPermissions"),
      store.indexOf("const createPermissions"),
    );

    expect(updates).toContain("Permission.SecurityAdmin");
    expect(updates).not.toContain("Permission.SecurityMember");
    expect(reads).toContain("Permission.SecurityViewer");
    expect(reads).not.toContain("Permission.ProjectMember");
  });
});

describe("Set Up Data Security", () => {
  const page: string = english(SETUP);

  it("names the levels as the connection form offers them, off by default", () => {
    for (const provider of [
      CloudProvider.AWS,
      CloudProvider.Azure,
      CloudProvider.GCP,
    ]) {
      const field: CloudConnectionField | undefined = (
        getCloudConnectionDefinition(provider) as CloudConnectionDefinition
      ).configFields.find((candidate: CloudConnectionField): boolean => {
        return candidate.key === DATA_SECURITY_FIELD_KEY;
      });

      expect(field?.title).toBe("Data security");
      expect(field?.defaultValue).toBe("off");
      expect(
        (field?.options || []).map((option: { label: string }): string => {
          return option.label;
        }),
      ).toEqual([
        "Off",
        "Configuration only",
        "Configuration and content samples",
      ]);
    }

    expect(
      rows(
        tables(section(page, "## Choose a level for each connection"))[0],
      ).map((row: Array<string>): string => {
        return row[1] as string;
      }),
    ).toEqual([
      "**Off**",
      "**Configuration only**",
      "**Configuration and content samples**",
    ]);
    expect(page).toContain("Under **More fields**, set **Data security**");
  });

  /*
   * "The command the form shows changes with the level", and with Data
   * security response "then grants these narrow writes" - true since the
   * form writes its command from the settings it saves and asks both with
   * it (#10336); before, the command never took them.
   */
  it("says the command the form shows grants the level and the response's writes, as the form writes it from them", () => {
    const response: string = section(
      page,
      "## Let Data Security close an exposure",
    );

    expect(page).toContain(
      "The command the form shows changes with the level.",
    );
    expect(response).toContain(
      "and the command the form shows then grants these narrow writes",
    );

    for (const provider of [
      CloudProvider.AWS,
      CloudProvider.Azure,
      CloudProvider.GCP,
    ]) {
      for (const key of [
        DATA_SECURITY_FIELD_KEY,
        DATA_SECURITY_RESPONSE_FIELD_KEY,
      ]) {
        const field: CloudConnectionField | undefined = (
          getCloudConnectionDefinition(provider) as CloudConnectionDefinition
        ).configFields.find((candidate: CloudConnectionField): boolean => {
          return candidate.key === key;
        });

        // Asked with the command, folded under More fields there.
        expect({
          provider,
          key,
          changesSetupCommand: field?.changesSetupCommand,
          isAdvanced: field?.isAdvanced,
        }).toEqual({
          provider,
          key,
          changesSetupCommand: true,
          isAdvanced: true,
        });
      }
    }

    // What a connection saves is what its command grants.
    const command: string | undefined = getCloudConnectionSetupCommand(
      CloudProvider.AWS,
      CloudConnectionAuthMethod.AwsAccessKey,
      getCloudConnectionCommandSettings({
        [DATA_SECURITY_FIELD_KEY]: "configuration",
        [DATA_SECURITY_RESPONSE_FIELD_KEY]: "block",
      }),
    );

    expect(command).toBe(
      getAwsAccessKeySetupCommand({
        dataSecurity: "configuration",
        dataSecurityResponse: "block",
      }),
    );
    expect(command).toContain(
      `--policy-name ${AWS_DATA_SECURITY_RESPONSE_POLICY_NAME} `,
    );
  });

  it("lists every AWS action of the configuration level, by what it is for", () => {
    const aws: string = section(page, "### Amazon Web Services");

    expect(aws).toContain(`\`${AWS_DATA_SECURITY_POLICY_NAME}\``);
    expect(
      rows(tables(aws)[0]).map((row: Array<string>): Array<unknown> => {
        return [row[0], list(row[1] as string).sort()];
      }),
    ).toEqual(
      AWS_DATA_SECURITY_CONFIGURATION_ACTION_GROUPS.map(
        (group: AwsReadOnlyActionGroup): Array<unknown> => {
          return [group.purpose, [...group.actions].sort()];
        },
      ),
    );
  });

  it("lists what the content level adds, each on its own resources", () => {
    const aws: string = section(page, "### Amazon Web Services");
    const content: Array<Array<string>> = rows(tables(aws)[1]);

    expect(
      content.map((row: Array<string>): string => {
        return withoutTicks(row[0] as string);
      }),
    ).toEqual(AWS_DATA_SECURITY_CONTENT_ACTIONS);

    for (const row of content) {
      const action: string = withoutTicks(row[0] as string);

      expect(row[1]).toContain(
        `\`${AWS_DATA_SECURITY_CONTENT_RESOURCES[action] as string}\``,
      );
    }

    expect(content[2]?.[1]).toContain(
      `\`${AWS_DATA_SECURITY_KMS_CONDITION["StringLike"]?.["kms:ViaService"] as string}\``,
    );
    expect(aws).toContain(
      `the policy goes on a group, \`${AWS_DATA_SECURITY_GROUP_NAME}\``,
    );
  });

  it("shows the content level's whole policy as the command writes it", () => {
    const json: string = only(
      scanMarkdown(section(page, "### Amazon Web Services")).fences.filter(
        (fence: { lang: string }): boolean => {
          return fence.lang === "json";
        },
      ),
    ).code;

    expect(JSON.parse(json)).toEqual(getAwsDataSecurityPolicy("content"));
    expect(json).toBe(
      JSON.stringify(getAwsDataSecurityPolicy("content"), null, 2),
    );
    expect(getAwsDataSecurityPolicy("off")).toBeNull();
  });

  it("names the Azure and Google Cloud roles the content level adds", () => {
    expect(section(page, "### Microsoft Azure")).toContain(
      `**${AZURE_READ_ONLY_ROLE}**`,
    );
    expect(section(page, "### Microsoft Azure")).toContain(
      `**${AZURE_DATA_SECURITY_CONTENT_ROLE}**`,
    );

    const google: string = section(page, "### Google Cloud");

    for (const role of GCP_DATA_SECURITY_CONTENT_ROLES) {
      expect(google).toContain(`\`${role}\``);
    }

    for (const service of GCP_DATA_SECURITY_CONTENT_SERVICES) {
      expect(google).toContain(`\`${service}\``);
    }
  });

  it("gives a content scan's limits as the runner and the sampler hold them", () => {
    const reads: string = section(page, "## What a content scan reads");
    const sampler: string = `${SERVER}/Content/ObjectStoreSampler.ts`;

    expect(
      constant(
        `${SERVER}/DataSecurityRunner.ts`,
        "DATA_SECURITY_TURN_TIME_LIMIT_IN_MS",
      ),
    ).toBe(8 * 60 * 1000);
    expect(reads).toContain("stops after 8 minutes");
    expect(constant(sampler, "REREAD_AFTER_DAYS")).toBe(7);
    expect(reads).toContain("unless that was 7 or more days ago");
    expect(constant(sampler, "LISTING_FACTOR")).toBe(10);
    expect(constant(sampler, "MAX_LISTED_OBJECTS")).toBe(200000);
    expect(reads).toContain(
      "at most ten times as many as the scan may read and never more than 200,000",
    );
    expect(constant(sampler, "SAMPLES_PER_PATTERN")).toBe(5);
    expect(reads).toContain("at most 5 of one pattern");
    expect(
      constant(`${SERVER}/DataSecurityRunner.ts`, "MAX_CONTAINERS_PER_ACCOUNT"),
    ).toBe(10);
    expect(reads).toContain(
      "at most 10 containers of an Azure storage account",
    );
    expect(source(`${SERVER}/DataSecurityFindingWriter.ts`)).toContain(
      'PartlySucceeded = "Partly succeeded"',
    );
  });

  it("says which stores you run are sampled, and how", () => {
    const service: string = source(
      "Common/Server/Services/DataStoreService.ts",
    );
    const scannable: Array<string> = DATA_STORE_KINDS.filter(
      (info: DataStoreKindInfo): boolean => {
        return (
          info.provider === DataStoreProvider.SelfManaged &&
          info.contentScannable
        );
      },
    ).map((info: DataStoreKindInfo): string => {
      return info.kind;
    });

    // From OneUptime's workers and from a probe alike (#8322, and the search clusters #11140).
    expect(scannable).toEqual([
      DataStoreKind.PostgreSql,
      DataStoreKind.MySql,
      DataStoreKind.SqlServer,
      DataStoreKind.Elasticsearch,
      DataStoreKind.OpenSearch,
    ]);
    expect([...WORKER_CLAIMED_DATA_STORE_KINDS]).toEqual(
      expect.arrayContaining(scannable),
    );
    expect([...PROBE_SCANNABLE_DATA_STORE_KINDS].sort()).toEqual(
      [...scannable].sort(),
    );
    expect(section(page, "## Scan a store you run")).toContain(
      "Data Security samples PostgreSQL, MySQL and SQL Server databases, and Elasticsearch and OpenSearch clusters",
    );
    // Each kind's own scheme, and a search cluster's address read as one.
    for (const scheme of [
      "/^(postgres|postgresql):\\/\\//i",
      "/^(mysql|mariadb):\\/\\//i",
      "/^(mssql|sqlserver):\\/\\//i",
    ]) {
      expect(service).toContain(scheme);
    }
    expect(service).toContain("readSearchConnection(trimmed)");

    const store: string = source("Common/Models/DatabaseModels/DataStore.ts");

    for (const title of [
      "Connection String",
      "Scan From Probe",
      "Probe Connection Variable",
    ]) {
      expect(store).toContain(`title: "${title}"`);
      expect(page).toContain(`**${title}**`);
    }
  });

  it("says what a finding keeps, with samples masked as the scanner masks them", () => {
    const keeps: string = section(page, "## What OneUptime keeps");

    expect(MAX_MASKED_SAMPLES).toBe(3);
    expect(keeps).toContain("at most three masked samples");
    expect(keeps).toContain(`\`${maskEmail("jane@example.com")}\``);
    expect(keeps).toContain(`\`${maskCardNumber("4242424242424242")}\``);
    expect(keeps).toContain(`\`${maskValue("us-ssn", "123-45-6789")}\``);
    expect(maskValue("person-name", "Alice")).toBe("A****");
    expect(maskValue("confidential-document", "Confidential")).toBe(
      "Confidential",
    );
    expect(FINGERPRINT_SLOTS).toBe(128);
    expect(FINGERPRINT_BITS).toBe(16);
    expect(keeps).toContain("128 numbers of 16 bits for each data type");

    const writer: string = `${SERVER}/DataSecurityFindingWriter.ts`;

    // The check catalog's, which the writer, the evaluator and the issue page read.
    expect(
      constant(
        "Common/Types/DataSecurity/DataSecurityCheckCatalog.ts",
        "FINDING_FRESHNESS_IN_DAYS",
      ),
    ).toBe(30);
    expect(constant(writer, "FINDING_RETENTION_IN_DAYS")).toBe(90);
    expect(constant(writer, "MAX_FINDINGS_PER_STORE")).toBe(2000);
    expect(keeps).toContain(
      "A finding counts toward its store for 30 days after a scan last saw it",
    );
    expect(keeps).toContain(
      "One unseen for 90 days is deleted. A store keeps at most 2,000 findings.",
    );
  });

  it("lists every setting with its default and range, as the model and its service hold them", () => {
    const service: string = source(
      "Common/Server/Services/DataSecuritySettingService.ts",
    );
    const settings: Array<Array<string>> = rows(
      tables(section(page, "## Settings"))[0],
    );
    const model: string = source(
      "Common/Models/DatabaseModels/DataSecuritySetting.ts",
    );
    // A column the server writes for itself - the audit evidence it keeps (#10375) - is no setting.
    const computed: Set<string> = new Set(
      Array.from(
        model.matchAll(/@TableColumn\(\{[^@]*?computed: true[^@]*?\}\)/g),
        (match: RegExpMatchArray): string => {
          return (match[0].match(/title: "([^"]+)"/) || [])[1] || "";
        },
      ),
    );
    const titles: Array<string> = Array.from(
      model.matchAll(
        // A long description is written on the line below its key.
        /\n\s+title: "([^"]+)",\n\s+description:\s+"(?!Relation|ID of)/g,
      ),
      (match: RegExpMatchArray): string => {
        // A severity's id column is the severity the form shows.
        return SEVERITY_ID_TITLES[match[1] as string] || (match[1] as string);
      },
    ).filter((title: string): boolean => {
      return !computed.has(title);
    });

    expect(computed).toEqual(new Set(["Audit Evidence"]));

    expect(
      settings.map((row: Array<string>): string => {
        return withoutTicks((row[0] as string).split("**").join(""));
      }),
    ).toEqual(titles);

    for (const row of settings) {
      const title: string = (row[0] as string).split("**").join("");
      const declared: string | null = settingDefault(title);
      const shown: string = (row[1] as string).split(" (")[0] as string;

      if (declared === "true" || declared === "false") {
        expect({ title, shown }).toEqual({
          title,
          shown: declared === "true" ? "On" : "Off",
        });
      } else if (declared === null) {
        expect({ title, shown }).toEqual({ title, shown: "Empty" });
      } else {
        expect({ title, shown: count(shown) }).toEqual({
          title,
          shown: Number(declared),
        });
      }
    }

    // Each limit's range, as the service holds a setting to it.
    for (const match of service.matchAll(
      /(\w+): \{\s*min: (\d+),\s*max: (\d+),\s*label: "([^"]+)",?\s*\}/g,
    )) {
      const label: string = (match[4] as string).toLowerCase();
      const row: Array<string> | undefined = settings.find(
        (candidate: Array<string>): boolean => {
          return (
            (candidate[0] as string).split("**").join("").toLowerCase() ===
            label
          );
        },
      );

      expect({ label, found: Boolean(row) }).toEqual({ label, found: true });
      expect(row?.[2]).toContain(
        `from ${Number(match[2]).toLocaleString("en-US")} to ${Number(match[3]).toLocaleString("en-US")}.`,
      );
    }
  });

  it("gives a search cluster's connection string as the connection reader reads it", () => {
    const reader: string = source(
      "Common/Server/Utils/DataSecurity/Content/SearchStoreConnection.ts",
    );
    const connection: string = section(
      page,
      "### A search cluster's connection string",
    );

    expect(reader).toContain('const API_KEY_PARAMETER: string = "api_key";');
    expect(reader).toContain(
      'const VERIFY_CERTIFICATE_PARAMETER: string = "verify_certificate";',
    );
    expect(connection).toContain("?api_key=");
    expect(connection).toContain("?verify_certificate=false");

    // The JSON form's keys, every one the reader takes and no other.
    for (const key of [
      "url",
      "username",
      "password",
      "apiKey",
      "caCertificate",
      "verifyCertificate",
    ]) {
      expect(reader).toContain(`"${key}",`);
      expect(connection).toContain(`${key}`);
    }

    // The example the form shows under the field is the page's.
    expect(reader).toContain('"https://reader:password@search.internal:9200";');
    expect(connection).toContain(
      "https://reader:password@search.internal:9200",
    );
    // The roles the live clusters were scanned with (SearchStoreSamplerClusters).
    expect(connection).toContain(
      '"privileges":["read","view_index_metadata","monitor"]',
    );
    expect(connection).toContain(
      '"allowed_actions":["read","indices_monitor","indices:admin/mappings/get","indices:admin/data_stream/get"]',
    );
  });

  it("says what is asked of a store you run, as the endpoint check asks it, and that nothing is written", () => {
    const check: string = source(
      "Common/Server/Utils/DataSecurity/Content/SearchEndpointCheck.ts",
    );
    const asked: string = section(
      page,
      "### What OneUptime checks on a store you run",
    );

    expect(check).toContain('elasticsearch: "/_security/_authenticate",');
    expect(check).toContain('opensearch: "/_plugins/_security/authinfo",');
    expect(asked).toContain("`/_security/_authenticate` on Elasticsearch");
    expect(asked).toContain("`/_plugins/_security/authinfo` on OpenSearch");
    expect(check).toContain('"/_search?size=0&track_total_hits=1"');
    expect(asked).toContain(
      "A search that returns no documents, only whether there are any",
    );
    expect(asked).toContain("Nothing is written to it");
    // Every request the sampler sends is a GET.
    expect(
      source("Common/Server/Utils/DataSecurity/Content/SearchStoreSampler.ts"),
    ).toContain('method: "GET";');
    // A probe or a OneUptime someone hosts asks from inside a network.
    expect(
      source("Common/Server/Utils/DataSecurity/Content/SearchStoreHttp.ts"),
    ).toContain(
      "return isBillingEnabled\n    ? DataStorePostureReadFrom.Internet\n    : DataStorePostureReadFrom.Network;",
    );
    expect(asked).toContain(
      "whether the internet reaches the cluster can't be known from there",
    );
    // The three exposures that say OneUptime does not know, told apart.
    for (const exposure of [
      DataStoreExposure.Unknown,
      DataStoreExposure.NotChecked,
      DataStoreExposure.CannotBeChecked,
    ]) {
      expect(asked).toContain(`**${exposure}**`);
    }
  });

  it("quotes the reason a store's content was not scanned as the scan gives it", () => {
    const quoted: string =
      "Content scanning needs the connection's content permission, or a connection string for a store you run.";

    expect(source(`${SERVER}/DataSecurityRunner.ts`)).toContain(`"${quoted}"`);
    expect(page).toContain(`"${quoted}"`);
  });
});

/*
 * A STORE'S NEXT CONTENT SCAN (#8331): what the store's Overview says about
 * when its content is scanned next, by the words the Dashboard draws
 * (StoreNextContentScan) and the hour its overdue waits
 * (DATA_STORE_CONTENT_SCAN_OVERDUE_AFTER_IN_MS), in every docs language.
 */
describe("A store's Next Content Scan", () => {
  const LABELS: ReadonlyArray<string> = [
    "Overview",
    "Next Content Scan",
    "Due now",
    "Overdue",
    "Off",
    "Scan Content",
    "Not scanned",
    "Waiting",
    "Every hour",
    "Scan Now",
  ];

  // The paragraph of a page that names the store's Next Content Scan.
  function nextScanParagraph(lang: string): string {
    const paragraph: string | undefined = readPage(lang, SETUP)
      .split("\n\n")
      .find((block: string): boolean => {
        return block.includes(
          `**${drawnDashboardLabel(lang, "Next Content Scan")}**`,
        );
      });

    expect({ lang, found: paragraph !== undefined }).toEqual({
      lang,
      found: true,
    });

    return paragraph as string;
  }

  it("quotes the words the store's Overview draws", () => {
    const words: string = source(
      "App/FeatureSet/Dashboard/src/Components/DataSecurity/StoreNextContentScan.tsx",
    );
    const overview: string = source(
      "App/FeatureSet/Dashboard/src/Pages/DataSecurity/StoreView/Overview.tsx",
    );

    for (const key of ["Off", "Not scanned", "Waiting"]) {
      expect(words).toContain(`translationKey("${key}")`);
    }

    for (const text of ["Due now", "Overdue", "Every hour"]) {
      expect(words).toContain(`translateText("${text}")`);
    }

    expect(overview).toContain('title: "Next Content Scan"');
    expect(overview).toContain('title: "Scan Now"');
  });

  it("says a store is overdue after the hour the page waits", () => {
    expect(DATA_STORE_CONTENT_SCAN_OVERDUE_AFTER_IN_MS).toBe(60 * 60 * 1000);
    expect(nextScanParagraph("en")).toContain(
      "**Overdue** once it has been due for an hour",
    );
  });

  it("says a scan under way keeps nothing once scanning is turned off, as each path asks again before it writes", () => {
    expect(nextScanParagraph("en")).toContain(
      "A scan under way when content scanning is turned off, or when the project is suspended, keeps nothing it found.",
    );

    // The probe's result route, the workers' scan and the telemetry scan.
    expect(
      source("App/FeatureSet/Telemetry/API/ProbeIngest/DataSecurity.ts"),
    ).toContain("isDataStoreContentScannableByProbe(");
    expect(
      source(`${SERVER}/DataSecurityRunner.ts`).split(
        "isDataStoreContentScannableByWorkers({",
      ).length - 1,
    ).toBe(2);
  });

  it.each(["en", ...TRANSLATED_LANGUAGES])(
    "%s: names each of them as its Dashboard draws them",
    (lang: string) => {
      const paragraph: string = nextScanParagraph(lang);

      for (const label of LABELS) {
        expect({
          lang,
          label,
          named: paragraph.includes(`**${drawnDashboardLabel(lang, label)}**`),
        }).toEqual({ lang, label, named: true });
      }
    },
  );
});

describe("Connect a Cloud Account's Data security section", () => {
  const cloudAccounts: string = readPage("en", "telemetry/cloud-accounts");
  const dataSecurity: string = section(cloudAccounts, "## Data security");
  const blocks: Array<string> = scanMarkdown(dataSecurity)
    .fences.filter((fence: { lang: string }): boolean => {
      return fence.lang === "bash";
    })
    .map((fence: { code: string }): string => {
      return fence.code;
    });

  it("names the levels as the form offers them", () => {
    expect(
      rows(tables(dataSecurity)[0]).map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual([
      "**Off**",
      "**Configuration only**",
      "**Configuration and content samples**",
    ]);
    expect(dataSecurity).toContain(
      "Under **More fields**, **Data security** is **Off** until you choose otherwise",
    );
    // True since the form asks it with the command and writes the command from it (#10336).
    expect(dataSecurity).toContain(
      "and the command the form shows changes with it",
    );
  });

  it("shows each cloud's content-level command word for word, as the form shows it", () => {
    expect(blocks).toEqual([
      `aws iam put-role-policy --role-name "$ROLE" --policy-name ${AWS_DATA_SECURITY_POLICY_NAME} --policy-document '${getAwsDataSecurityPolicyDocument("content")}'`,
      getAwsAccessKeySetupCommand({ dataSecurity: "content" }),
      getAzureSetupCommand(CloudConnectionSetupScope.Account, "content"),
      getGcpSetupCommand(CloudConnectionSetupScope.Account, "content"),
    ]);
    // The role's own command is the project's: the page shows only the line it adds.
    expect(
      getAwsRoleSetupCommand({
        trustedPrincipalArn: "arn:aws:iam::123456789012:root",
        externalId: "oneuptime-0123456789abcdef0123456789abcdef",
        dataSecurity: "content",
      }),
    ).toContain(blocks[0] as string);
    // The configuration level adds nothing on Azure and Google Cloud.
    expect(
      getAzureSetupCommand(CloudConnectionSetupScope.Account, "configuration"),
    ).toBe(getAzureSetupCommand());
    expect(
      getGcpSetupCommand(CloudConnectionSetupScope.Account, "configuration"),
    ).toBe(getGcpSetupCommand());
  });

  it("says why an access key's policy is a group's, and that Off leaves the policy in place", () => {
    expect(
      source("Common/Types/CloudConnection/CloudConnectionSetupCommands.ts"),
    ).toContain(
      "IAM holds a user's inline policies to 2,048 characters in all",
    );
    expect(dataSecurity).toContain(
      "IAM holds a user's own inline policies to 2,048 characters in all",
    );
    expect(dataSecurity).toContain(
      "**Off** adds nothing, so it leaves what an earlier command granted in place until you delete it",
    );
    expect(dataSecurity).toContain(
      `\`aws iam delete-role-policy --role-name <your role> --policy-name ${AWS_DATA_SECURITY_POLICY_NAME}\``,
    );
    expect(dataSecurity).toContain("](/docs/data-security/setup)");
  });
});

describe("Sensitive Data Types", () => {
  const page: string = english(DATA_TYPES);

  /*
   * The names-and-addresses model (#10373): what it reads, finds and keeps,
   * the model and its licence and size, the scores a test holds, its
   * budgets and its warnings - each as the code and the measured baseline
   * hold them.
   */
  describe("Names and street addresses in free text", () => {
    const model: string = section(
      page,
      "## Names and street addresses in free text",
    );
    const MODEL_DIRECTORY: string = "Common/Server/Utils/DataSecurity/Model";
    const manifest: {
      name: string;
      revision: string;
      licence: string;
      files: Array<{ name: string; bytes: number }>;
    } = JSON.parse(source(`${MODEL_DIRECTORY}/NameAddressModel.json`));
    const baseline: {
      written: {
        falseFindingsPerThousandNegatives: number;
        languages: Record<string, Record<string, Record<string, number>>>;
      };
      benchmark: {
        languages: Record<string, Record<string, Record<string, number>>>;
      };
    } = JSON.parse(
      source(
        "Common/Tests/Server/Utils/DataSecurity/Model/NamesAndAddressesBaseline.json",
      ),
    );
    const LANGUAGE_NAMES: Record<string, string> = {
      en: "English",
      es: "Spanish",
      de: "German",
      fr: "French",
      it: "Italian",
      pt: "Portuguese",
      nl: "Dutch",
      sv: "Swedish",
      all: "All seven",
    };

    // A score table's rows, as the baseline's figures to two places.
    function scoreRows(
      languages: Record<string, Record<string, Record<string, number>>>,
    ): Array<Array<string>> {
      return Object.keys(LANGUAGE_NAMES)
        .filter((language: string): boolean => {
          return Boolean(languages[language]);
        })
        .map((language: string): Array<string> => {
          const scores: Record<string, Record<string, number>> = languages[
            language
          ] as Record<string, Record<string, number>>;

          return [
            LANGUAGE_NAMES[language] as string,
            (scores["person-name"]?.["precision"] as number).toFixed(2),
            (scores["person-name"]?.["recall"] as number).toFixed(2),
            (scores["postal-address"]?.["precision"] as number).toFixed(2),
            (scores["postal-address"]?.["recall"] as number).toFixed(2),
          ];
        });
    }

    it("names the model, its licence, its size and its pinned revision", () => {
      const bytes: number = manifest.files.reduce(
        (total: number, file: { bytes: number }): number => {
          return total + file.bytes;
        },
        0,
      );
      const table: Array<Array<string>> = rows(tables(model)[0]);

      expect(manifest.licence).toBe("Apache-2.0");
      expect(table[0]?.[0]).toContain(
        `[${manifest.name}](https://huggingface.co/${manifest.name})`,
      );
      expect(table[0]?.[1]).toBe("Apache 2.0");
      expect(table[0]?.[2]).toBe(`${Math.round(bytes / 1_000_000)} MB`);
      expect(table[0]?.[3]).toBe(`\`${manifest.revision.slice(0, 7)}\``);
    });

    it("gives the scores a test holds, per language, on the written set and the benchmark", () => {
      const [, written, benchmark] = tables(model);

      expect(rows(written)).toEqual(scoreRows(baseline.written.languages));
      expect(rows(benchmark)).toEqual(scoreRows(baseline.benchmark.languages));
      expect(model).toContain(
        `it makes ${baseline.written.falseFindingsPerThousandNegatives} false findings per 1,000`,
      );
    });

    it("counts the written test set as it is", () => {
      const cases: Array<{ language: string; text: string }> = JSON.parse(
        source(
          "Common/Tests/Utils/DataSecurity/Model/NamesAndAddressesTestSet.json",
        ),
      ).cases;
      const negatives: number = cases.filter(
        (item: { text: string }): boolean => {
          return !item.text.includes("[[");
        },
      ).length;
      const languages: number = new Set(
        cases.map((item: { language: string }): string => {
          return item.language;
        }),
      ).size;

      expect(model).toContain(
        `${cases.length} made-up sentences in seven languages`,
      );
      expect(languages).toBe(7);
      expect(model).toContain(`of which ${negatives} hold neither`);
    });

    it("says what it reads, how sure it is and what it keeps, as the scanner holds it", () => {
      const classifier: string = "Common/Utils/DataSecurity/FieldClassifier.ts";

      expect(constant(classifier, "FREE_TEXT_AVERAGE_LENGTH")).toBe(80);
      expect(constant(classifier, "MODEL_MAX_VALUES_PER_FIELD")).toBe(100);
      expect(constant(classifier, "MODEL_MAX_CHARACTERS_PER_FIELD")).toBe(
        32 * 1024,
      );
      expect(
        constant(
          `${MODEL_DIRECTORY}/NameAddressRecognizer.ts`,
          "MODEL_MAX_TEXT_LENGTH",
        ),
      ).toBe(16 * 1024);
      expect(model).toContain(
        "A field whose values average more than 80 characters",
      );
      expect(model).toContain(
        "It reads up to 100 different values of a field, 32 KB of text in all, and up to 16 KB of one value.",
      );

      expect(UNSURE_SCORE).toBe(0.6);
      expect(model).toContain("with a score under 0.6");

      for (const name of ["Jane Doe", "John Smith", "Max Mustermann"]) {
        expect(isTestPersonName(name)).toBe(true);
        expect(model).toContain(`\`${name}\``);
      }

      expect(isTestStreetAddress("123 Main Street")).toBe(true);
      expect(model).toContain("`123 Main Street`");
      expect(maskModelFoundValue("Maria Gonzalez")).toBe("M****");
      expect(model).toContain("`M****`");

      // The label the store's What's Inside page draws.
      expect(
        source(
          "App/FeatureSet/Dashboard/src/Pages/DataSecurity/StoreView/Inside.tsx",
        ),
      ).toContain('"Found in free text by the scanner\'s model"');
      expect(model).toContain("**Found in free text by the scanner's model**");
    });

    it("gives its budgets, its memory, and the warnings a scan writes, word for word", () => {
      const budget: string = `${MODEL_DIRECTORY}/ModelBudget.ts`;

      expect(constant(budget, "CONTENT_SCAN_MODEL_TIME_IN_MS")).toBe(120_000);
      expect(constant(budget, "TELEMETRY_SCAN_MODEL_TIME_IN_MS")).toBe(60_000);
      expect(constant(budget, "TELEMETRY_STORE_MODEL_TIME_IN_MS")).toBe(6_000);
      expect(model).toContain(
        "A content scan of a store gives it up to 2 minutes. The hourly telemetry scan gives it up to 1 minute in all and 6 seconds a store",
      );
      expect(
        constant(
          `${MODEL_DIRECTORY}/NameAddressRecognizer.ts`,
          "IDLE_RELEASE_IN_MS",
        ),
      ).toBe(10 * 60 * 1000);
      expect(model).toContain("given back after 10 minutes without a scan");

      const store: ModelStoreBudget = new ModelBudget({
        scanLimitInMs: 120_000,
        storeLimitInMs: 6_000,
      }).forStore("logs");

      store.charge(6_000);
      store.canSpend();
      store.noteValues({ toRead: 500, read: 120 });

      const missing: ModelStoreBudget = new ModelBudget({
        scanLimitInMs: 1,
        storeLimitInMs: 1,
      }).forStore("probe");

      missing.noteUnavailable(
        "the model's model_quantized.onnx is not installed on this probe",
        1,
      );

      const fence: string = only(
        scanMarkdown(model).fences.filter((item: { lang: string }) => {
          return item.lang === "text";
        }),
      ).code;

      expect(fence.trim().split("\n")).toEqual([
        ...store.getWarnings(),
        ...missing.getWarnings(),
      ]);
    });

    it("names the two settings and where they are, and says Test It does not show its findings", () => {
      expect(model).toContain("**Find Names And Street Addresses** is on");
      expect(model).toContain(
        "**Find Names And Street Addresses In Telemetry**, under it, is off",
      );
      expect(model).toContain(
        "**Data Security → Settings → Scan Settings**, under **What Data Security Reads**",
      );
      expect(
        source(
          "App/FeatureSet/Dashboard/src/Pages/DataSecurity/Settings/Scanning.tsx",
        ),
      ).toContain('title="What Data Security Reads"');
      expect(model).toContain(
        "**Test It** runs in your browser, without the model",
      );
    });

    /*
     * The follow-ups of #10373 (#10926-#10931): a finding's records and
     * proofs, a short field named for free text, the model's turns, the
     * warnings in the reader's language, and why Test It has no model.
     */
    it("lists a finding's records and proves its rules with the model, in up to 20 seconds of its time", () => {
      expect(
        constant(
          `${MODEL_DIRECTORY}/ModelBudget.ts`,
          "REREAD_MODEL_TIME_IN_MS",
        ),
      ).toBe(20_000);
      expect(model).toContain(
        "they are read again with the model, up to 20 seconds of its time each time",
      );
      expect(
        source(
          "App/FeatureSet/Dashboard/src/Components/DataSecurity/FindingOccurrences.tsx",
        ),
      ).toContain("cannot run on this server just now");
    });

    it("reads a short field only when its name says a person wrote free text in it, as measured", () => {
      type ShortRuleScores = {
        catalogValuesRead: number;
        catalogFalseFindings?: number;
        falseFindingsPerThousandNegatives: number;
        languages: Record<string, Record<string, Record<string, number>>>;
      };
      const short: string = section(page, "### Short values");
      const measured: {
        namedForFreeText: ShortRuleScores;
        atLeastFourWords: ShortRuleScores;
      } = JSON.parse(
        source(
          "Common/Tests/Server/Utils/DataSecurity/Model/ShortFreeTextBaseline.json",
        ),
      );
      const set: { fields: Array<{ kind: string; values: Array<string> }> } =
        JSON.parse(
          source(
            "Common/Tests/Utils/DataSecurity/Model/ShortFreeTextTestSet.json",
          ),
        );
      const values: Array<string> = set.fields.flatMap(
        (field: { values: Array<string> }): Array<string> => {
          return field.values;
        },
      );
      const marked: (mark: string) => number = (mark: string): number => {
        return values.reduce((total: number, value: string): number => {
          return total + value.split(mark).length - 1;
        }, 0);
      };
      const ruleRow: (
        label: string,
        scores: ShortRuleScores,
      ) => Array<string> = (
        label: string,
        scores: ShortRuleScores,
      ): Array<string> => {
        const all: Record<string, Record<string, number>> = scores.languages[
          "all"
        ] as Record<string, Record<string, number>>;

        return [
          label,
          String(scores.catalogValuesRead),
          (all["person-name"]?.["precision"] as number).toFixed(2),
          (all["person-name"]?.["recall"] as number).toFixed(2),
          (all["postal-address"]?.["precision"] as number).toFixed(2),
          String(Math.round(scores.falseFindingsPerThousandNegatives)),
        ];
      };
      const [rules, languages] = tables(short);

      expect(short).toContain(
        `on ${set.fields.length} columns of a database in the seven languages, ${values.length} values in all`,
      );
      expect(short).toContain(
        `holding ${marked("[[N:")} names and ${marked("[[A:")} street addresses`,
      );
      expect(short).toContain(
        `read ${measured.atLeastFourWords.catalogValuesRead} of the catalog's values and made ${measured.atLeastFourWords.catalogFalseFindings} false names of them`,
      );
      expect(rows(rules)).toEqual([
        ruleRow(
          "Fields of four or more words (not chosen)",
          measured.atLeastFourWords,
        ),
        ruleRow(
          "Fields named for free text (chosen)",
          measured.namedForFreeText,
        ),
      ]);
      expect(rows(languages)).toEqual(
        scoreRows(measured.namedForFreeText.languages),
      );

      // Its examples: brands and characters in the catalog's values.
      const catalog: Array<string> = set.fields
        .filter((field: { kind: string }): boolean => {
          return field.kind === "catalog";
        })
        .flatMap((field: { values: Array<string> }): Array<string> => {
          return field.values;
        });

      for (const name of ["Ralph Lauren", "Tom Sawyer"]) {
        expect({
          name,
          inCatalog: catalog.some((value: string): boolean => {
            return value.includes(name);
          }),
        }).toEqual({ name, inCatalog: true });
        expect(short).toContain(`\`${name}\``);
      }

      // And the field names it gives, read and not read as it says.
      for (const fieldPath of [
        "delivery_note",
        "comentario",
        "Lieferhinweis",
        "opmerking",
        "orders.delivery_note",
      ]) {
        expect({ fieldPath, read: isFreeTextFieldName(fieldPath) }).toEqual({
          fieldPath,
          read: true,
        });
        expect(model).toContain(`\`${fieldPath}\``);
      }

      for (const fieldPath of ["notes.author", "message_id"]) {
        expect({ fieldPath, read: isFreeTextFieldName(fieldPath) }).toEqual({
          fieldPath,
          read: false,
        });
        expect(short).toContain(`\`${fieldPath}\``);
      }
    });

    it("gives every table and object its turn at the model's time", () => {
      expect(source(`${MODEL_DIRECTORY}/ModelTurns.ts`)).toContain(
        "export function rotateForModel",
      );
      expect(model).toContain(
        "every table and object takes its turn, however much free text the store holds",
      );
    });

    it("shows a scan's warnings, these among them, in the reader's language", () => {
      const fence: string = only(
        scanMarkdown(model).fences.filter((item: { lang: string }) => {
          return item.lang === "text";
        }),
      ).code;

      for (const line of fence.trim().split("\n")) {
        expect({ line, read: readScanWarning(line) !== null }).toEqual({
          line,
          read: true,
        });
      }

      expect(
        source(
          "App/FeatureSet/Dashboard/src/Components/DataSecurity/ScanDetail.tsx",
        ),
      ).toContain("translateScanWarning(");
      expect(model).toContain(
        "every other warning of a content or telemetry scan, in the reader's language",
      );
    });

    it("says why Test It runs without the model, and the box says it too", () => {
      const modelBytes: number = manifest.files.reduce(
        (total: number, file: { bytes: number }): number => {
          return total + file.bytes;
        },
        0,
      );

      // The model's own files, and the runtime's WebAssembly on top.
      expect(Math.round(modelBytes / 1_000_000)).toBeLessThan(113);
      expect(model).toContain(
        "The model would add about 113 MB to download, 67 MB compressed, and about 440 MB to the tab's memory, so it runs only in the scanner.",
      );
      expect(
        source(
          "App/FeatureSet/Dashboard/src/Pages/DataSecurity/Settings/DataTypes.tsx",
        ),
      ).toContain(
        "It runs only in the scanner, so what it finds is not shown here.",
      );
    });
  });

  it("counts the data types and the countries of the national IDs", () => {
    const countries: Set<string> = new Set(
      DATA_TYPE_CATALOG.filter((info: DataTypeInfo): boolean => {
        return (
          info.category === DataCategory.GovernmentId && Boolean(info.country)
        );
      }).map((info: DataTypeInfo): string => {
        return info.country as string;
      }),
    );

    expect(page).toContain(
      `Data Security knows ${DATA_TYPE_CATALOG.length} kinds of sensitive data`,
    );
    expect(page).toContain(`national IDs of ${countries.size} countries`);
    expect(page).toContain(`All ${DATA_TYPE_CATALOG.length}, by category.`);
  });

  it("lists every built-in data type, by category, as the catalog describes it", () => {
    const builtIn: string = section(page, "## Built-in data types");
    const headings: Array<string> = scanMarkdown(builtIn)
      .headings.filter((heading: DocsHeading): boolean => {
        return heading.level === 3;
      })
      .map((heading: DocsHeading): string => {
        return heading.text;
      });
    const categories: Array<DataCategory> = categoriesInCatalogOrder();

    expect(headings).toEqual(categories);
    expect(categories).toHaveLength(ALL_DATA_CATEGORIES.length);

    categories.forEach((category: DataCategory, index: number): void => {
      expect({ category, rows: rows(tables(builtIn)[index]) }).toEqual({
        category,
        rows: DATA_TYPE_CATALOG.filter((info: DataTypeInfo): boolean => {
          return info.category === category;
        }).map((info: DataTypeInfo): Array<string> => {
          return [
            info.name,
            `\`${info.id}\``,
            info.description,
            info.sensitivity,
            info.country || "—",
          ];
        }),
      });
    });
  });

  it("names every type found from field names alone", () => {
    const names: Array<string> = DATA_TYPE_CATALOG.filter(
      (info: DataTypeInfo): boolean => {
        return info.foundBy === "name";
      },
    ).map((info: DataTypeInfo): string => {
      return info.name;
    });
    const written: string = `${names.slice(0, -1).join(", ")} and ${names[names.length - 1] as string}`;

    expect(section(page, "## Fields and columns")).toContain(
      `These are found from the field's name alone, when the field has values: ${written}.`,
    );
  });

  it("says what OneUptime AI is told of a field no detector placed, and what a person does with its answer, as the product does", () => {
    const unplaced: string = section(
      page,
      "### Fields no detector could place",
    );
    const inside: string = source(
      "App/FeatureSet/Dashboard/src/Pages/DataSecurity/StoreView/Inside.tsx",
    );

    expect(unplaced).toContain(
      `at most ${MAX_UNPLACED_FIELDS_PER_SCAN} a scan`,
    );
    expect(unplaced).toContain(
      `at most ${constant(
        "Common/Server/Utils/AI/DataSecurity/FieldSuggestionPrompt.ts",
        "MAX_FIELDS_PER_SUGGESTION_REQUEST",
      )} fields of a store at a time`,
    );
    expect(unplaced).toContain(
      `fields with fewer than ${MIN_UNPLACED_VALUES} values`,
    );
    expect(unplaced).toContain(
      `is not asked about again for ${constant(
        `${SERVER}/FieldSuggestionState.ts`,
        "FIELD_ANSWER_LIFETIME_IN_DAYS",
      )} days`,
    );
    // The shape the page shows is the one the scanner makes.
    expect(valueShape("AB-1234")).toBe("AA-9999");
    expect(unplaced).toContain("so `AB-1234` is `AA-9999`");

    // The labels it names are the store's What's Inside page's.
    expect(inside).toContain('"Suggested by OneUptime AI"');
    expect(unplaced).toContain("**Suggested by OneUptime AI**");
    expect(inside).toContain('title: "Confirm"');
    expect(unplaced).toContain("**Confirm**");
    expect(section(page, "## How a value is found")).toContain(
      "**Confirm** on one that is right makes it High",
    );
  });

  it("says how OneUptime AI finds a data type of your own, proves it on your scans and offers it, as the product does (#10371)", () => {
    const unplaced: string = section(
      page,
      "### Fields no detector could place",
    );
    const finds: string = section(page, "## Data types OneUptime AI finds");
    const own: string = section(page, "## Your own data types");
    const copy: string = source(
      "App/FeatureSet/Dashboard/src/Components/DataSecurity/DataTypesToReviewCopy.ts",
    );

    // A telemetry scan's unplaced attributes, as the scanner bounds them.
    expect(unplaced).toContain(
      `at most ${constant(
        `${SERVER}/Telemetry/TelemetryUnplacedAttributes.ts`,
        "MAX_UNPLACED_ATTRIBUTES_PER_SERVICE",
      )} a service each scan`,
    );

    // A group, a draft and its proof, by the product's own numbers.
    expect([MIN_CANDIDATE_FIELDS, MIN_CANDIDATE_STORES]).toEqual([3, 2]);
    expect(finds).toContain(
      "Three or more fields in two or more stores make a group",
    );
    expect(finds).toContain(
      `at most ${constant(
        "Common/Server/Utils/AI/DataSecurity/DataTypeDiscovery.ts",
        "MAX_DRAFTS_PER_RUN",
      )} at a time`,
    );
    expect(finds).toContain(
      `for up to ${PROVING_HOURS} hours or one scan interval, whichever is longer`,
    );
    expect(finds).toContain(
      `at least ${Math.round(MIN_GROUP_MATCH_SHARE * 100)}% of its fields' values and at most ${Math.round(MAX_SCATTERED_MATCH_SHARE * 100)}% of the other values`,
    );
    expect(finds).toContain(
      `its group is not drafted again for ${DROPPED_DATA_TYPE_COOLDOWN_DAYS} days`,
    );

    // The sentence it quotes is the card's own, and so are its buttons.
    expect(copy).toContain(
      '"Matches {{share}} of the values in these {{count}} fields, and {{elsewhere}} of values elsewhere in the same stores."',
    );
    expect(finds).toContain(
      '"Matches 98% of the values in these 11 fields, and 0.1% of values elsewhere in the same stores."',
    );

    for (const label of [
      "Data Types to Review",
      "Add Data Type",
      "Not a Data Type",
      "Describe It",
      "Fill In the Form",
    ]) {
      expect(copy).toContain(`translationKey("${label}")`);
    }

    for (const label of [
      "Data Types to Review",
      "Add Data Type",
      "Not a Data Type",
    ]) {
      expect(finds).toContain(`**${label}**`);
    }

    expect(own).toContain("**Describe It**");
    expect(own).toContain("**Fill In the Form**");
  });

  /*
   * OneUptime AI's verdicts on findings, Apply to Similar Findings and what
   * the team's decisions say of the scans (#10372), as the product has
   * them: the verdicts and buttons the Dashboard draws, the precedent's
   * limit and the names it matches by, the signs of a wrong match, and the
   * tuning's thresholds.
   */
  it("says what OneUptime AI's verdicts rest on, and what it decides on its own, as the product does", () => {
    const verdicts: string = section(page, "## OneUptime AI's verdicts");
    const copy: string = source(
      "App/FeatureSet/Dashboard/src/Components/DataSecurity/FindingVerdictCopy.ts",
    );
    const aiCopy: string = source(
      "App/FeatureSet/Dashboard/src/Components/DataSecurity/DataSecurityAiCopy.ts",
    );

    for (const verdict of DATA_STORE_FINDING_VERDICTS) {
      expect(verdicts).toContain(
        `**${DATA_STORE_FINDING_VERDICT_TITLES[verdict]}**`,
      );
    }

    expect(copy).toContain('translationKey("Show the decisions")');
    expect(verdicts).toContain("**Show the decisions**");
    expect(copy).toContain(
      '"Your team marked {{field}} not sensitive on {{count}} stores."',
    );
    expect(verdicts).toContain(
      '"Your team marked `order_number` not sensitive on 4 stores"',
    );

    // At most ten decisions, the same name first, however it is written.
    expect(DATA_STORE_FINDING_VERDICT_LIMITS.maxPrecedent).toBe(10);
    expect(verdicts).toContain("at most ten");
    expect(verdicts).toContain(
      "`order_number`, `orderNumber` and `public.orders.order_number` are all",
    );

    const key: string | null = getFindingNameKey({ location: "order_number" });

    expect(key).not.toBeNull();

    for (const location of ["orderNumber", "public.orders.order_number"]) {
      expect({ location, key: getFindingNameKey({ location }) }).toEqual({
        location,
        key,
      });
    }

    expect(getFindingNameKey({ location: "order_ref" })).not.toBe(key);

    // The id fields it names are signs of a wrong match for a card number.
    for (const location of ["order_number", "invoice_no", "ref_id"]) {
      expect(verdicts).toContain(`\`${location}\``);
      expect({
        location,
        signs: getWrongMatchSigns({
          location,
          dataTypeId: "credit-card-number",
          confidence: "High",
        }),
      }).toEqual({
        location,
        signs: [FindingWrongMatchSign.IdFieldWithLuhnNumbers],
      });
    }

    // What it may do on its own is a rule's, in the rule form's words.
    expect(aiCopy).toContain(
      '[DataSecurityAiWork.Judge]: translationKey("Judge")',
    );
    expect(aiCopy).toContain(
      '[DataSecurityAiAutonomy.WithoutAsking]: translationKey("Automatically")',
    );
    expect(verdicts).toContain("whose **Judge** is **Automatically**");
    expect(verdicts).toContain(
      "**It never marks a finding as not sensitive**, under any rule.",
    );
    expect(verdicts).toContain(
      `at most ${
        constant(
          "Common/Server/Utils/AI/DataSecurity/FindingVerdictPrompt.ts",
          "MAX_FINDINGS_PER_VERDICT_REQUEST",
        ) *
        constant(
          "Common/Server/Utils/AI/DataSecurity/FindingVerdictPrompt.ts",
          "MAX_VERDICT_REQUESTS_PER_RUN",
        )
      } of a store's findings after a scan`,
    );
  });

  it("names Apply to Similar Findings and the scans' tuning as the Dashboard and the code have them", () => {
    const similar: string = section(page, "## Similar findings");
    const tuning: string = section(
      page,
      "## What your decisions say of the scans",
    );
    const copy: string = source(
      "App/FeatureSet/Dashboard/src/Components/DataSecurity/FindingVerdictCopy.ts",
    );

    expect(copy).toContain(
      'title: translationKey("Apply to Similar Findings")',
    );
    expect(similar).toContain("**Apply to Similar Findings**");
    expect(copy).toContain('notNow: translationKey("Not Now")');
    expect(similar).toContain("**Not Now**");

    expect(tuning).toContain(
      `at least ${SCAN_TUNING_LIMITS.minFindingsToTurnOff} findings, on at least ${SCAN_TUNING_LIMITS.minStoresToTurnOff} stores`,
    );
    expect(tuning).toContain(
      `at least ${SCAN_TUNING_LIMITS.minFindingsToExclude} of them`,
    );
    expect(tuning).toContain("**Never Sensitive** is never proposed");
  });

  it("gives the scanner's own windows, context and field thresholds", () => {
    const found: string = section(page, "## How a value is found");
    const classifier: string = source(
      "Common/Utils/DataSecurity/FieldClassifier.ts",
    );

    expect(CONTEXT_BEFORE).toBe(64);
    expect(CONTEXT_AFTER).toBe(32);
    expect(found).toContain(
      "by default up to 64 characters before it and 32 after it",
    );
    expect(WINDOW_SIZE).toBe(64 * 1024);
    expect(WINDOW_OVERLAP).toBe(4 * 1024);
    expect(MAX_SCANNED_TEXT_LENGTH).toBe(4 * 1024 * 1024);
    expect(found).toContain(
      "A long value is read in windows of 64 KB that overlap by 4 KB, so a value is found whole wherever it sits, and at most 4 MB of one value is read.",
    );
    expect(classifier).toContain("if (ratio >= 0.6) {");
    expect(classifier).toContain("if (ratio >= 0.25) {");
    expect(classifier).toContain(
      "const FREE_TEXT_AVERAGE_LENGTH: number = 80;",
    );
    expect(MAX_FIELD_VALUES).toBe(1000);
    expect(MAX_FIELD_VALUE_LENGTH).toBe(16384);

    const fields: string = section(page, "## Fields and columns");

    expect(
      rows(tables(fields)[0]).map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual(["60% or more", "25% or more", "Fewer"]);
    expect(fields).toContain(
      "A field whose values average more than 80 characters is free text",
    );
    expect(fields).toContain(
      "Up to 1,000 values of a field are classified, and up to 16 KB of each.",
    );
  });

  it("describes each sensitivity and category in the catalog's own words", () => {
    expect(rows(tables(section(page, "## Sensitivity"))[0])).toEqual(
      ALL_DATA_SENSITIVITIES.map(
        (sensitivity: DataSensitivity): Array<string> => {
          return [
            `**${sensitivity}**`,
            DATA_SENSITIVITY_DESCRIPTION[sensitivity],
          ];
        },
      ),
    );
    expect(rows(tables(section(page, "## Categories"))[0])).toEqual(
      ALL_DATA_CATEGORIES.map((category: DataCategory): Array<string> => {
        return [
          category,
          DATA_CATEGORY_DESCRIPTION[category],
          isPersonalDataCategory(category) ? "Yes" : "No",
        ];
      }),
    );
  });

  it("names the custom data type's checksums and limits as the product holds them", () => {
    const own: string = section(page, "## Your own data types");

    expect([...ALL_CUSTOM_DATA_TYPE_VALIDATORS]).toEqual([
      "None",
      "Luhn",
      "Mod97",
      "Verhoeff",
    ]);

    for (const validator of ALL_CUSTOM_DATA_TYPE_VALIDATORS) {
      expect(own).toContain(`**${validator}**`);
    }

    expect(
      constant(
        "Common/Server/Services/DataSecurityCustomDataTypeService.ts",
        "MAX_CUSTOM_DATA_TYPE_WORDS",
      ),
    ).toBe(50);
    expect(own).toContain(
      "A type takes at most 50 keywords and 50 field names.",
    );

    const form: string = source(
      "App/FeatureSet/Dashboard/src/Pages/DataSecurity/Settings/DataTypes.tsx",
    );

    for (const title of [
      "Your Data Types",
      "Name",
      "Category",
      "Sensitivity",
      "Description",
      "Pattern",
      "Field Names",
      "Keywords",
      "Test It",
      "Ignore Case",
      "Requires A Keyword",
      "Checksum",
    ]) {
      expect(form).toMatch(new RegExp(`title(?:: |=)"${title}"`));
    }

    expect(form).toContain('"Only the first 64 KB of the text is tested."');
    expect(own).toContain("only its first 64 KB is tested");
  });
});

describe("Data Security Checks and Issues", () => {
  const page: string = english(CHECKS);

  it("counts the checks and their groups", () => {
    expect(page).toContain(
      `Data Security runs ${DATA_SECURITY_CHECKS.length} checks on every store, in nine groups.`,
    );
    expect(ALL_DATA_SECURITY_CHECK_GROUPS).toHaveLength(9);
  });

  it("lists every check under its group, with what it runs on, what it checks and its severities", () => {
    const every: string = section(page, "## Every check");

    ALL_DATA_SECURITY_CHECK_GROUPS.forEach(
      (group: DataSecurityCheckGroup, index: number): void => {
        expect(section(every, `### ${group}`)).toBeTruthy();

        const body: Array<Array<string>> = rows(tables(every)[index]);
        const checks: Array<DataSecurityCheckInfo> =
          DATA_SECURITY_CHECKS.filter(
            (check: DataSecurityCheckInfo): boolean => {
              return check.group === group;
            },
          );

        expect({
          group,
          rows: body.map((row: Array<string>): Array<string> => {
            return row.slice(0, 4);
          }),
        }).toEqual({
          group,
          rows: checks.map((check: DataSecurityCheckInfo): Array<string> => {
            return [
              `${check.title} (\`${check.id}\`)`,
              runsOn(check),
              check.description,
              severities(check),
            ];
          }),
        });

        for (const row of body) {
          expect((row[4] || "").length).toBeGreaterThan(10);
        }
      },
    );
  });

  it("says when secrets are Critical, as the check decides", () => {
    const secrets: DataSecurityCheckInfo = getDataSecurityCheck(
      "secrets-stored",
    ) as DataSecurityCheckInfo;

    expect(severities(secrets)).toBe("High / High / High / High");
    expect(page).toContain(
      "**Secrets are stored in it** is High on any store, and Critical on a store that is public or shared with other accounts.",
    );
  });

  it("gives the risk score's factors with the points the score gives them", () => {
    const risk: Array<Array<string>> = rows(
      tables(section(page, "## Risk score"))[0],
    );
    const points: (factor: string) => string = (factor: string): string => {
      return (
        risk.find((row: Array<string>): boolean => {
          return row[0] === factor;
        }) as Array<string>
      )[1] as string;
    };

    expect(points("Severity")).toBe(
      `${RISK_BASE_BY_SEVERITY[SecuritySeverity.Critical]} for Critical, ${RISK_BASE_BY_SEVERITY[SecuritySeverity.High]} for High, ${RISK_BASE_BY_SEVERITY[SecuritySeverity.Medium]} for Medium, ${RISK_BASE_BY_SEVERITY[SecuritySeverity.Low]} for Low`,
    );

    const exposure: (value: DataStoreExposure) => number = (
      value: DataStoreExposure,
    ): number => {
      return Math.round(10 * DATA_STORE_EXPOSURE_WEIGHT[value]);
    };

    // The three it does not know weigh alike (#11140): not checked yet, can't be, or could not tell.
    expect(exposure(DataStoreExposure.NotChecked)).toBe(
      exposure(DataStoreExposure.Unknown),
    );
    expect(exposure(DataStoreExposure.CannotBeChecked)).toBe(
      exposure(DataStoreExposure.Unknown),
    );
    expect(points("Exposure")).toBe(
      `${exposure(DataStoreExposure.Public)} for Public, ${exposure(DataStoreExposure.OtherAccounts)} for Other accounts, ${exposure(DataStoreExposure.InternetReachable)} for Internet reachable, ${exposure(DataStoreExposure.Unknown)} for Unknown, Not checked yet or Can't be checked, ${exposure(DataStoreExposure.Private)} for Private`,
    );

    const volume: (records: number) => number = (records: number): number => {
      return Math.round(6 * volumeWeight(records));
    };

    expect(points("Volume")).toContain(
      `${volume(10)} for 10 records, ${volume(1000)} for 1,000, ${volume(1000000)} for a million, ${volume(10000000)} for ten million or more`,
    );

    const activity: number = getRiskScore({
      severity: SecuritySeverity.Low,
      exposure: DataStoreExposure.Private,
      hasRecentSecurityActivity: true,
    }).score;
    const production: number = getRiskScore({
      severity: SecuritySeverity.Low,
      exposure: DataStoreExposure.Private,
      isProduction: true,
    }).score;

    expect(points("Activity")).toMatch(new RegExp(`^${activity} when`));
    expect(points("Production")).toMatch(new RegExp(`^${production} for`));
    expect(
      exposure(DataStoreExposure.Public) +
        volume(10000000) +
        activity +
        production,
    ).toBe(25);

    const example: number = getRiskScore({
      severity: SecuritySeverity.Critical,
      exposure: DataStoreExposure.Public,
      estimatedRecords: 1000000,
      isProduction: true,
    }).score;

    expect(page).toContain(
      `scores 75 + 10 + 5 + 4 = ${example} for a Critical issue`,
    );
  });

  it("names the environments, and the words a store's name is read by", () => {
    const environments: string = source(
      "Common/Types/DataSecurity/DataStoreEnvironment.ts",
    );

    expect(Object.values(DataStoreEnvironment)).toEqual([
      "Production",
      "Staging",
      "Development",
      "Test",
      "Unknown",
    ]);
    expect(page).toContain("Production, Staging, Development, Test or Unknown");

    for (const word of [
      '"env"',
      '"environment"',
      '"stage"',
      '"tier"',
      '"prod"',
      '"staging"',
      '"dev"',
      '"qa"',
    ]) {
      expect(environments).toContain(word);
    }
  });

  it("gives an accepted risk at most a year, and names the issue's actions as the Dashboard does", () => {
    expect(
      constant(
        "Common/Server/Services/DataSecurityIssueService.ts",
        "MAX_ACCEPTANCE_IN_DAYS",
      ),
    ).toBe(366);
    expect(page).toContain("at most a year away");

    const actions: string = source(
      "App/FeatureSet/Dashboard/src/Components/DataSecurity/IssueChanges.ts",
    );
    const modals: string = source(
      "App/FeatureSet/Dashboard/src/Components/DataSecurity/IssueModals.tsx",
    );

    for (const action of [
      "Accept Risk",
      "Mark Resolved",
      "Not an Issue",
      "Reopen",
      "Assign",
    ]) {
      expect(actions).toContain(`translationKey("${action}"`);
      expect(page).toContain(`**${action}**`);
    }

    expect(modals).toContain('title: "Reason"');
    expect(modals).toContain('title: "Accepted Until"');
  });

  it("says what OneUptime AI's analysis is as the issue's page and the Issues list name it (#10369)", () => {
    const analysis: string = section(page, "## OneUptime AI's analysis");
    const copy: string = source(
      "App/FeatureSet/Dashboard/src/Components/DataSecurity/IssueAiAnalysisCopy.ts",
    );
    const list: string = source(
      "App/FeatureSet/Dashboard/src/Pages/DataSecurity/Issues.tsx",
    );

    /*
     * Its card, its buttons and the action it offers, as the card names
     * them - each a key of its own, however the formatter wraps it.
     */
    const isKey: (name: string) => boolean = (name: string): boolean => {
      return new RegExp(
        `translationKey\\(\\s*"${escapeRegExp(name)}",?\\s*\\)`,
      ).test(copy);
    };

    for (const name of [
      "OneUptime AI Analysis",
      "Analyze Issue",
      "Analyze Again",
      "Public By Design",
      "Nothing changes until you choose.",
    ]) {
      expect({ name, isKey: isKey(name) }).toEqual({ name, isKey: true });
    }

    for (const name of [
      "OneUptime AI Analysis",
      "Analyze Issue",
      "Analyze Again",
      "Public By Design",
    ]) {
      expect(analysis).toContain(`**${name}**`);
    }

    expect(analysis).toContain("Nothing changes until you choose.");
    expect(copy).toContain('other: "Show the {{count}} facts it rests on"');
    expect(analysis).toContain("**Show the 3 facts it rests on**");

    // Every verdict, by the title the card draws.
    for (const verdict of DATA_SECURITY_AI_VERDICTS) {
      expect(analysis).toContain(
        `**${DATA_SECURITY_AI_VERDICT_TITLES[verdict]}**`,
      );
    }

    // The Issues list filters and shows issues by it.
    expect(list).toContain('title: "OneUptime AI Verdict"');
    expect(analysis).toContain("**OneUptime AI Verdict**");

    // Out of the box, the issues it analyzes on its own.
    expect([...DATA_SECURITY_AI_DEFAULT_ANALYZED_SEVERITIES]).toEqual([
      SecuritySeverity.Critical,
      SecuritySeverity.High,
    ]);
    expect(analysis).toContain(
      "each new or reopened Critical or High issue by itself",
    );
  });

  it("says Not an Issue asks why, as its dialog asks, and the issue keeps the reason (#10369)", () => {
    const modals: string = source(
      "App/FeatureSet/Dashboard/src/Components/DataSecurity/IssueModals.tsx",
    );
    const service: string = source(
      "Common/Server/Services/DataSecurityIssueService.ts",
    );

    expect(modals).toContain('title="Not an Issue"');
    expect(modals).toContain('title: "Reason"');
    expect(service).toContain("notAnIssueReason");
    expect(page).toContain(
      "A person chose **Not an Issue** and said why in **Reason**",
    );
  });

  it("puts check settings where the Dashboard has them", () => {
    const checks: string = source(
      "App/FeatureSet/Dashboard/src/Pages/DataSecurity/Settings/Checks.tsx",
    );

    expect(checks).toContain('label: "By sensitivity"');
    expect(section(page, "## Check settings")).toContain(
      "**Data Security → Settings → Checks**",
    );
    expect(section(page, "## Check settings")).toContain("**By sensitivity**");
  });
});

describe("Sensitive Data in Telemetry", () => {
  const page: string = english(TELEMETRY);
  const scanner: string = `${SERVER}/Telemetry/TelemetryDataScanner.ts`;

  // Its own switch did nothing for a service's telemetry (OneUptime issue #8323).
  it("says the project's Scan Telemetry and a store's Scan Content each stop the scan, as the scan's rule reads them", () => {
    const rule: string = source(`${SERVER}/DataSecurityTelemetryScanRule.ts`);

    expect(page).toContain(
      "unless **Scan Telemetry** is off in the project's settings.",
    );
    expect(page).toContain(
      "turn **Scan Content** off in that store's **Settings**: from the next scan, none of it is read.",
    );
    expect(rule).toContain(
      '`COALESCE(s."isTelemetryScanEnabled", true) = true`',
    );
    expect(rule).toContain('`ds."isContentScanEnabled" = true`');
    expect(settingDefault("Scan Telemetry")).toBe("true");
  });

  it("gives a telemetry scan's limits as the scanner holds them", () => {
    const limits: Array<Array<string>> = rows(
      tables(section(page, "## How a scan samples"))[0],
    );
    const value: (limit: string) => string = (limit: string): string => {
      return (
        limits.find((row: Array<string>): boolean => {
          return row[0] === limit;
        }) as Array<string>
      )[1] as string;
    };

    expect(settingDefault("Telemetry Sample Size")).toBe("500");
    expect(value("Records of each service and signal")).toBe(
      `**Telemetry Sample Size**, 500 by default, never more than ${constant(scanner, "TELEMETRY_SCAN_MAX_SAMPLE_PER_OWNER").toLocaleString("en-US")}`,
    );
    expect(value("Services or RUM applications read per signal")).toBe(
      `The ${constant(scanner, "TELEMETRY_SCAN_MAX_OWNERS_PER_SIGNAL")} busiest`,
    );
    expect(value("Records in one read")).toBe(
      `${constant(scanner, "TELEMETRY_SCAN_MAX_RECORDS_PER_READ").toLocaleString("en-US")}, shared between the services; ${constant(scanner, "TELEMETRY_SCAN_MAX_CONVERSATIONS_PER_READ")} for AI calls`,
    );
    expect(
      count(
        value(
          "Characters of a log body, an exception message or a stack trace",
        ),
      ),
    ).toBe(constant(scanner, "TELEMETRY_SCAN_MAX_TEXT_LENGTH"));
    expect(count(value("Characters of an attribute value"))).toBe(
      constant(scanner, "TELEMETRY_SCAN_MAX_ATTRIBUTE_VALUE_LENGTH"),
    );
    expect(count(value("Characters of a value of an AI call"))).toBe(
      constant(scanner, "TELEMETRY_SCAN_MAX_CONVERSATION_VALUE_LENGTH"),
    );
    expect(value("Attributes of one record")).toBe(
      `${constant(scanner, "TELEMETRY_SCAN_MAX_ATTRIBUTES_PER_RECORD")}; ${constant(scanner, "TELEMETRY_SCAN_MAX_CONVERSATION_ATTRIBUTES_PER_RECORD")} for an AI call`,
    );
    expect(value("Events of one span, and attributes of one event")).toBe(
      `${constant(scanner, "TELEMETRY_SCAN_MAX_EVENTS_PER_SPAN")} and ${constant(scanner, "TELEMETRY_SCAN_MAX_ATTRIBUTES_PER_EVENT")}`,
    );
    expect(count(value("Locations of one store"))).toBe(
      constant(scanner, "TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE"),
    );
    // A metric's sample: its series, few metrics a scan (#9604).
    const metrics: string = section(page, "### Metrics");

    // A service's share, and the reads others leave unused given out in turn (#9947).
    const total: number = constant(
      scanner,
      "TELEMETRY_SCAN_MAX_METRICS_PER_READ",
    );
    const share: number = constant(
      scanner,
      "TELEMETRY_SCAN_METRIC_SHARE_PER_OWNER",
    );

    expect(value("Metrics read in one scan")).toBe(
      `${total} shared between the services, at least one of each; ${share} of each service, half its busiest and half its new and other metrics in turn, and the reads a service leaves unused go to the others, in turn`,
    );
    // New metrics first, the rest in turn within a stated time (#9755).
    expect(value("A new metric")).toBe(
      `One whose first point of the last ${constant(scanner, "TELEMETRY_SCAN_NEW_METRIC_LOOKBACK_IN_HOURS")} hours came in the last ${constant(scanner, "TELEMETRY_SCAN_NEW_METRIC_WINDOW_IN_HOURS")} hours`,
    );
    expect(metrics).toContain(
      `Then come the metrics it started writing in the last ${constant(scanner, "TELEMETRY_SCAN_NEW_METRIC_WINDOW_IN_HOURS")} hours`,
    );
    /*
     * The bound, worked out from the share as the planner splits it: its
     * busiest half, the rest in turn, and the reads others leave unused in
     * turn too - three services of 300 metrics share what their three
     * shares leave of the total, one read at a time.
     */
    const busiest: number = Math.floor(share / 2);
    const inTurn: number = share - busiest;
    const spare: number = total - 3 * share;
    const sharedFewest: number = inTurn + Math.floor(spare / 3);
    const sharedMost: number = inTurn + Math.ceil(spare / 3);

    expect(metrics).toContain(
      `A scan gives each service ${share} of its reads, fewer when the project has more than ${total / share} services.`,
    );
    expect(metrics).toContain(
      "The reads a service leaves unused, because it has fewer metrics, go to the services that still have metrics waiting their turn, one at a time, so none is wasted and no service gets less than its share.",
    );
    expect(metrics).toContain(
      `A service's busiest ${busiest} take ${busiest} of its reads, and the rest read its other metrics in turn: a service of M metrics that gets r reads in turn has each of them read at least once every M ÷ r hours, rounded up.`,
    );
    expect(metrics).toContain(
      `That is ${Math.ceil(300 / inTurn)} hours for a service of 300 metrics that gets only its own ${inTurn}, and ${Math.ceil(300 / sharedFewest)} hours when two other services of 300 metrics share its project, as each then gets ${sharedFewest} or ${sharedMost}.`,
    );
    expect(metrics).toContain("it is at most twice that.");
    // One read at a time, round the services still waiting (getMetricReadsByOwner).
    expect(source(scanner)).toContain("reads.set(owner, read + 1);");
    expect(source(scanner)).toContain(
      "const inTurn: number = reads - busiest.length;",
    );
    expect(source(scanner)).toContain(
      "return Math.floor(((hour + 1) * reads) / 2) - Math.floor((hour * reads) / 2);",
    );
    // A point of each series, however often a metric is sent (#9756).
    expect(value("Series of one metric")).toBe(
      `A data point of each, of its newest minute, at most ${constant(scanner, "TELEMETRY_SCAN_MAX_SERIES_PER_METRIC")}`,
    );
    expect(metrics).toContain(
      `one data point of each of up to ${constant(scanner, "TELEMETRY_SCAN_MAX_SERIES_PER_METRIC")} of that minute's series, however often the metric is sent`,
    );
    expect(source(scanner)).toContain(
      "LIMIT 1 BY cityHash64(primaryEntityId, name, attributes)",
    );
    expect(metrics).toContain(
      `more than ${constant(scanner, "TELEMETRY_SCAN_MAX_BATCHED_METRIC_POINTS").toLocaleString("en-US")} points`,
    );
    // The busiest half, and the others in turn, as the planner picks them.
    expect(source(scanner)).toContain(".slice(0, Math.floor(perOwner / 2));");
    expect(source(scanner)).toContain(
      "Math.min(whole(data.perOwner, 1), Math.floor(data.total / byOwner.size)),",
    );
    expect(constant(scanner, "TELEMETRY_SCAN_READ_TIME_LIMIT_IN_SECONDS")).toBe(
      30,
    );
    expect(page).toContain("each read stops after 30 seconds");
  });

  it("names the stores read and the locations a finding points at", () => {
    const what: Array<Array<string>> = rows(
      tables(section(page, "## What is read"))[0],
    );
    // Which rule reaches which location is decided beside the store kinds.
    const scrub: string = source(
      "Common/Types/DataSecurity/TelemetryScrubTarget.ts",
    );

    expect(
      what.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual([
      DataStoreKind.TelemetryLogs,
      DataStoreKind.TelemetryTraces,
      DataStoreKind.TelemetryExceptions,
      DataStoreKind.TelemetryAiConversations,
      DataStoreKind.TelemetrySessionReplays,
      DataStoreKind.TelemetryMetrics,
    ]);
    /*
     * A metric's attribute, its resource's - which ingest stores under
     * "resource." - and its name (#9604), which no rule reaches.
     */
    expect(what[5]?.[2]).toBe(
      "`attributes.<key>`, `attributes.resource.<key>`, `name`",
    );
    expect(
      source("App/FeatureSet/Telemetry/Services/OtelMetricsIngestService.ts"),
    ).toContain('prefixKeysWithString: "resource",');
    expect(scrub).toContain(
      'export const METRIC_NAME_LOCATION: string = "name";',
    );
    expect(scrub).toContain(
      "case DataStoreKind.TelemetryMetrics:\n      // A data point's or its resource's attribute: redacted by its key.\n      return attributeTarget(\n        location,\n        ATTRIBUTES_PREFIX,\n        \"metric\",",
    );

    for (const prefix of [
      '"attributes."',
      '"events."',
      '"logs.attributes."',
      '"spans.attributes."',
      '"sessions."',
    ]) {
      expect(scrub).toContain(prefix);
    }

    for (const location of [
      '"sessions.attributes."',
      '"sessions.identifiedUserTraits."',
      '"sessions.identifiedUserLabel"',
    ]) {
      expect(source(scanner)).toContain(location);
    }

    // A session's tags (#11458): read from their own column, under their own prefix.
    expect(what[4]?.[1]).toContain("the tags `setTags()` and `addTag()` gave");
    expect(what[4]?.[2]).toContain("`sessions.tags.<key>`");
    expect(source("Common/Types/DataSecurity/RumSessionPlaces.ts")).toContain(
      'export const RUM_SESSION_TAGS_PREFIX: string = "sessions.tags.";',
    );
    expect(source(scanner)).toContain('"tags",\n        "readTags",');
    expect(source(scanner)).toContain("base: RUM_SESSION_TAGS_PREFIX,");
    // Scrub It reaches them with log rules, and no rule reaches the session's other details.
    expect(scrub).toContain(
      'attributeTarget(\n          location,\n          RUM_SESSION_TAGS_PREFIX,\n          "log",',
    );
    expect(section(page, "## Scrub It")).toContain(
      "A session's tags (`sessions.tags.*`) can be scrubbed: ingest runs log scrub rules over them, as over a log's attributes.",
    );
    expect(section(page, "## What counts as scrubbed")).toContain(
      "Log rules cover logs, a RUM application's logs and its sessions' tags.",
    );

    expect(source(scanner)).toContain(
      'const ONEUPTIME_ATTRIBUTE_PREFIX: string = "oneuptime.";',
    );
  });

  // #10085 and #10084: the chain the dialog follows, and where a widget's link opens.
  it("says how far down a chain of recording rules the dialog names what reads their output, as the lookup follows it", () => {
    const drop: string = section(page, "## Drop This Metric");

    expect(MAX_OUTPUT_METRIC_DEPTH).toBe(3);
    expect(drop).toContain(
      "Under each recording rule, it also names what reads the rule's output metric, and what reads theirs in turn, up to three output metrics down the chain.",
    );
    expect(drop).toContain(
      "A widget's link opens its dashboard at that widget.",
    );
    // The dialog's own sentence for the step down, as the Dashboard draws it.
    expect(
      source(
        "App/FeatureSet/Dashboard/src/Components/Metrics/Readers/MetricReadersList.tsx",
      ),
    ).toContain('"These read its output metric, {{metric}}:"');
    // Both callers ask the lookup to follow the chain.
    for (const caller of [
      `${SERVER}/Telemetry/MetricNameUsers.ts`,
      "Common/Server/Utils/CloudConnection/CloudAddedMetricReaders.ts",
    ]) {
      expect(source(caller)).toContain("followsOutputMetrics: true");
    }
  });

  it("names the rules Scrub It makes as it names them", () => {
    const scrub: string = source(
      `${SERVER}/Telemetry/TelemetryScrubCoverage.ts`,
    );

    expect(scrub).toContain(
      'export const DATA_SECURITY_SCRUB_RULE_NAME_PREFIX: string = "Data Security: ";',
    );
    /*
     * An email address in a log's attributes, found in checkout's logs: the
     * name says what it hides, in which records and whose (#10433).
     */
    expect(
      nameScrubItRule({
        plan: {
          patternType: "email",
          scrubAction: "redact",
          fieldsToScrub: "attributes",
        },
        signal: "log",
        dataTypeName: "Email address",
        scope: {
          serviceId: new ObjectID("6b6b6b6b-0000-4000-8000-0000000000b2"),
          serviceName: "checkout",
        },
      }),
    ).toBe("Data Security: Email address in log attributes of checkout");
    expect(section(page, "## Scrub It")).toContain(
      '"Data Security: Email address in log attributes of checkout"',
    );
    // Masked, as the first row says: a postal code and a precise location too (#11502).
    expect(scrub).toContain(
      "LogScrubPatternType.CreditCard,\n  LogScrubPatternType.SSN,\n  LogScrubPatternType.PhoneNumber,\n  LogScrubPatternType.PostalCode,\n  LogScrubPatternType.Coordinates,\n]);",
    );
    expect(page).toContain(
      "| Email address, card number, US Social Security number, phone number, IP address, postal code or precise location | The built-in pattern of that type, masked.",
    );
  });
});

describe("Data Flows, Access and Residency", () => {
  const page: string = english(FLOWS);
  const flows: string = `${SERVER}/DataSecurityFlows.ts`;

  it("gives the flows' windows and the copy threshold", () => {
    expect(source(flows)).toContain(
      "export const COPY_OVERLAP_THRESHOLD: number = 0.5;",
    );
    expect(page).toContain("overlap by half or more");
    expect(constant(flows, "FLOW_RETENTION_IN_DAYS")).toBe(30);
    expect(page).toContain("A flow not seen again for 30 days is dropped.");
    expect(constant(flows, "AI_WINDOW_IN_DAYS")).toBe(7);
    expect(page).toContain("traces of the last 7 days");

    for (const kind of [
      'USES: string = "Uses"',
      'AI_PROVIDER: string = "AI Provider"',
      'EXTERNAL_HOST: string = "External Host"',
      'COPY: string = "Copy"',
    ]) {
      expect(source(flows)).toContain(kind);
    }
  });

  it("counts readers as the check counts them", () => {
    const check: DataSecurityCheckInfo = getDataSecurityCheck(
      "many-readers",
    ) as DataSecurityCheckInfo;
    const input: (readerCount: number) => DataSecurityCheckStatus = (
      readerCount: number,
    ): DataSecurityCheckStatus => {
      return check.evaluate({
        kind: DataStoreKind.AwsS3Bucket,
        name: "bucket",
        environment: DataStoreEnvironment.Production,
        sensitivity: DataSensitivity.Restricted,
        dataTypeIds: [],
        dataCategories: [],
        posture: {},
        isPublicByDesign: false,
        hasOwner: true,
        readerCount,
      }).status;
    };

    expect(input(25)).toBe(DataSecurityCheckStatus.Pass);
    expect(input(26)).toBe(DataSecurityCheckStatus.Fail);
    expect(check.title).toBe(
      "More than 25 identities can read Restricted data",
    );
    expect(page).toContain(`[${check.title}]`);
  });

  it("names the principals, access levels and exposures as the product does", () => {
    const access: Array<Array<string>> = rows(
      tables(section(page, "## Who can reach a store"))[0],
    );

    expect(access[1]?.[1]).toBe(
      `${Object.values(DataStorePrincipalType).slice(0, -1).join(", ")} or ${Object.values(DataStorePrincipalType).slice(-1)[0] as string}.`,
    );
    expect(access[2]?.[1]).toBe(
      `${Object.values(DataStoreAccessLevel).slice(0, -1).join(", ")} or ${Object.values(DataStoreAccessLevel).slice(-1)[0] as string}.`,
    );
    expect(rows(tables(section(page, "## Who can reach a store"))[1])).toEqual(
      ALL_DATA_STORE_EXPOSURES.map(
        (exposure: DataStoreExposure): Array<string> => {
          return [`**${exposure}**`, DATA_STORE_EXPOSURE_DESCRIPTION[exposure]];
        },
      ),
    );
  });

  it("gives an identity's risk score part by part with the points the score gives them, and Access's filters as it names them", () => {
    const identities: string = section(
      page,
      "### Every identity, and what it can reach",
    );

    expect(rows(tables(identities)[0])).toEqual([
      [
        "The most sensitive data it reaches",
        `${IDENTITY_SENSITIVITY_POINTS[DataSensitivity.Restricted]} for Restricted, ${IDENTITY_SENSITIVITY_POINTS[DataSensitivity.Confidential]} for Confidential, ${IDENTITY_SENSITIVITY_POINTS[DataSensitivity.Internal]} for Internal`,
      ],
      [
        "It can write to or administer a Confidential or Restricted store",
        `${IDENTITY_CHANGE_POINTS}`,
      ],
      [
        "It is anyone on the internet, or outside your accounts",
        `${IDENTITY_PUBLIC_POINTS} for anyone, ${IDENTITY_EXTERNAL_POINTS} for outside`,
      ],
      [
        "It has not been used in 90 days, and reaches Internal, Confidential or Restricted data",
        `${IDENTITY_UNUSED_POINTS}`,
      ],
      [
        "How many sensitive stores it reaches",
        `1 for each, up to ${IDENTITY_BREADTH_POINTS}`,
      ],
    ]);
    expect(IDENTITY_SENSITIVITY_POINTS[DataSensitivity.Public]).toBe(0);

    // The example, scored by the product.
    expect(
      getIdentityRiskScore({
        highestSensitivity: DataSensitivity.Restricted,
        canChangeSensitiveData: true,
        isPublic: false,
        isExternal: true,
        isUnused: false,
        sensitiveStoreCount: 1,
      }),
    ).toBe(81);
    expect(identities).toContain("scores 50 + 15 + 15 + 1 = 81.");

    const table: string = source(
      "App/FeatureSet/Dashboard/src/Components/DataSecurity/IdentitiesTable.tsx",
    );

    for (const title of [
      "Outside Your Accounts",
      "Not Used in 90 Days",
      "Can Change Sensitive Data",
    ]) {
      expect(table).toContain(`title: "${title}"`);
      expect(identities).toContain(`**${title}**`);
    }

    expect(
      source("App/FeatureSet/Dashboard/src/Utils/DataSecurityNavigation.ts"),
    ).toContain('title: "Access"');
    expect(identities).toContain("**Data Security → Access**");

    // The store's own list marks unused access as the identities do, as its check's fix says.
    expect(
      source(
        "App/FeatureSet/Dashboard/src/Components/DataSecurity/IdentityCells.tsx",
      ),
    ).toContain('"Not used in 90 days"');
    expect(
      source(
        "App/FeatureSet/Dashboard/src/Pages/DataSecurity/StoreView/Access.tsx",
      ),
    ).toContain("<Pill text={NOT_USED_IN_90_DAYS}");
    expect(english(CHECKS)).toContain("marked **Not used in 90 days**");
  });

  it("matches regions as the examples say", () => {
    const examples: Array<Array<string>> = rows(
      tables(section(page, "### Regions and wildcards"))[0],
    );

    expect(examples.length).toBe(3);

    for (const row of examples) {
      const pattern: string = withoutTicks(
        (row[0] as string).split(" (")[0] as string,
      );

      for (const region of list(row[1] as string)) {
        expect({
          pattern,
          region,
          matches: regionMatches(pattern, region),
        }).toEqual({
          pattern,
          region,
          matches: true,
        });
      }

      for (const region of list(row[2] as string)) {
        expect({
          pattern,
          region,
          matches: regionMatches(pattern, region),
        }).toEqual({
          pattern,
          region,
          matches: false,
        });
      }
    }
  });

  it("names a residency rule's fields as the form does", () => {
    const form: string = source(
      "App/FeatureSet/Dashboard/src/Pages/DataSecurity/Settings/Residency.tsx",
    );
    const fields: Array<Array<string>> = rows(
      tables(section(page, "## Residency rules"))[0],
    );

    for (const row of fields) {
      const title: string = (row[0] as string).split("**").join("");

      expect(form).toContain(`title: "${title}"`);
    }

    expect(fields).toHaveLength(6);
  });
});

describe("Data Security Compliance", () => {
  const page: string = english(COMPLIANCE);

  it("lists every framework with its full name and scope", () => {
    expect(rows(tables(section(page, "## The frameworks"))[0])).toEqual(
      ALL_COMPLIANCE_FRAMEWORKS.map(
        (framework: ComplianceFramework): Array<string> => {
          return [
            framework,
            COMPLIANCE_FRAMEWORK_INFO[framework].fullName,
            COMPLIANCE_FRAMEWORK_INFO[framework].scope,
          ];
        },
      ),
    );
  });

  it("lists every requirement of every framework with the checks that are evidence for it", () => {
    const requirements: string = section(
      page,
      "## Requirements and their checks",
    );

    ALL_COMPLIANCE_FRAMEWORKS.forEach(
      (framework: ComplianceFramework, index: number): void => {
        expect(section(requirements, `### ${framework}`)).toBeTruthy();
        expect({ framework, rows: rows(tables(requirements)[index]) }).toEqual({
          framework,
          rows: COMPLIANCE_REQUIREMENTS.filter(
            (info: ComplianceRequirementInfo): boolean => {
              return info.framework === framework;
            },
          ).map((info: ComplianceRequirementInfo): Array<string> => {
            const checks: Array<string> = getChecksForRequirement(
              framework,
              info.requirement,
            ).map((check: DataSecurityCheckInfo): string => {
              return `\`${check.id}\``;
            });

            return [
              info.requirement,
              info.title,
              info.isMetByInventory
                ? "Met by Data Security itself"
                : checks.join(", "),
            ];
          }),
        });
      },
    );

    // Every other requirement has a check behind it.
    for (const info of COMPLIANCE_REQUIREMENTS) {
      expect({
        requirement: `${info.framework} ${info.requirement}`,
        evidence:
          Boolean(info.isMetByInventory) ||
          getChecksForRequirement(info.framework, info.requirement).length > 0,
      }).toEqual({
        requirement: `${info.framework} ${info.requirement}`,
        evidence: true,
      });
    }
  });

  it("names the two requirements Data Security meets itself", () => {
    const inventory: Array<string> = COMPLIANCE_REQUIREMENTS.filter(
      (info: ComplianceRequirementInfo): boolean => {
        return Boolean(info.isMetByInventory);
      },
    ).map((info: ComplianceRequirementInfo): string => {
      return `${info.framework} ${info.requirement}`;
    });

    expect(inventory).toEqual(["GDPR Art. 30", "ISO 27001 A.5.12"]);
    expect(page).toContain(
      "GDPR Article 30, records of processing activities, and ISO 27001 A.5.12, classification of information",
    );
  });

  it("brings PCI DSS in with every card data type", () => {
    const pci: Array<string> = DATA_TYPE_CATALOG.filter(
      (info: DataTypeInfo): boolean => {
        return info.frameworks.includes(ComplianceFramework.PCIDSS);
      },
    ).map((info: DataTypeInfo): string => {
      return info.id;
    });

    expect(pci).toEqual([
      "credit-card-number",
      "card-verification-code",
      "card-expiration-date",
    ]);
    expect(page).toContain(
      "card numbers, card security codes and card expiry dates PCI DSS",
    );
  });

  it("counts only open issues against a requirement, as the score does", () => {
    // The project's scores and a resource's are read by the same code.
    expect(source("Common/Server/API/DataSecurityAPI.ts")).toContain(
      "await ResourceDataSecurity.readProjectCompliance(",
    );
    expect(
      source("Common/Server/Utils/DataSecurity/ResourceDataSecurity.ts"),
    ).toContain("status: DataSecurityIssueStatus.Open,");
    expect(page).toContain("Only open issues count.");
  });

  it("says what a resource's switches change, and whose switches a database follows", () => {
    const onResource: string = section(page, "## On a resource's page");

    expect(
      rows(tables(onResource)[0]).map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual([
      "Kubernetes cluster",
      "Docker or Podman host",
      "Database",
      "Service",
      "Cloud resource",
    ]);
    expect(onResource).toContain("**Applies Here**");
    // A requirement every store of which is turned off reads Turned off, and is not scored.
    expect(
      source("Common/Types/DataSecurity/ComplianceRequirementCatalog.ts"),
    ).toContain('TurnedOff = "Turned off",');
    expect(section(page, "## How a framework is scored")).toContain(
      "one turned off counts neither way",
    );
    // A database on a cluster or container host follows that resource's switches.
    expect(source("Common/Types/DataSecurity/DataStoreResource.ts")).toContain(
      "DATABASE_PLATFORM_KINDS",
    );
    expect(onResource).toContain(
      "A database running on a Kubernetes cluster, or on a Docker or Podman host, follows that cluster's or host's",
    );
  });

  it("says a switch turned off asks why, and where the reason, who and when are read (#9629)", () => {
    const onResource: string = section(page, "## On a resource's page");
    const model: string = source(
      "App/FeatureSet/Dashboard/src/Components/ResourceDataSecurity/ResourceComplianceModel.ts",
    );
    const note: string = source(
      "App/FeatureSet/Dashboard/src/Components/ResourceDataSecurity/ComplianceTurnedOffNote.tsx",
    );
    const projectPage: string = source(
      "App/FeatureSet/Dashboard/src/Pages/DataSecurity/Compliance.tsx",
    );
    const exported: string = source(
      "App/FeatureSet/Dashboard/src/Components/DataSecurity/ComplianceExport.ts",
    );

    // The question, and the buttons that answer it or put it off, as drawn.
    expect(model).toContain('"Why does this not apply here?"');
    expect(onResource).toContain("**Why does this not apply here?**");
    for (const button of [
      "Save Reason",
      "Not Now",
      "Add Reason",
      "Edit Reason",
    ]) {
      expect(note).toContain(`"${button}"`);
      expect(onResource).toContain(`**${button}**`);
    }

    // The reason is the setting's note, which the audit log keeps.
    expect(
      source("Common/Models/DatabaseModels/DataSecurityComplianceSetting.ts"),
    ).toMatch(/@EnableAuditLog\(\{[^)]*update: true/);
    expect(onResource).toContain("the reason is kept in the audit log");

    // The project's page: the whole framework's list, and each requirement's.
    expect(projectPage).toContain('"Turned Off for the Whole Framework"');
    expect(onResource).toContain("**Turned Off for the Whole Framework**");

    // The exports: the CSV's column and the JSON's list, by their names.
    expect(exported).toContain('"Turned Off On",');
    expect(exported).toContain("turnedOff: framework.turnedOff || [],");
    expect(projectPage).toContain('title: "Export CSV",');
    expect(projectPage).toContain('title: "Export JSON",');
    expect(onResource).toContain(
      "Its **Export CSV** has them in a `Turned Off On` column, and **Export JSON** in a `turnedOff` list.",
    );

    // Whoever may read the page reads why; only who may change it writes it.
    expect(onResource).toContain(
      "Security Viewers see what is turned off, and why.",
    );
  });

  it("lists the stores OneUptime keeps for the project's security, with the purpose, retention and readers it declares (#10398)", () => {
    const record: string = section(page, "## Record of processing");
    const declared: string = section(
      page,
      "### Stores OneUptime keeps for your security",
    );
    const dashboard: string = "App/FeatureSet/Dashboard/src";
    const card: string = source(
      `${dashboard}/Components/DataSecurity/RecordOfProcessingCard.tsx`,
    );
    const exported: string = source(
      `${dashboard}/Components/DataSecurity/ComplianceExport.ts`,
    );
    const copy: string = source(
      `${dashboard}/Components/DataSecurity/DeclaredStoreCopy.ts`,
    );
    const declaring: string = source(`${SERVER}/DeclaredDataStores.ts`);
    const flows: string = source(
      "Common/Models/AnalyticsModels/NetworkFlow.ts",
    );

    // The card at the end of Compliance, and its exports.
    expect(card).toContain('title="Record of Processing"');
    expect(card).toContain('title: "Export CSV",');
    expect(card).toContain('title: "Export JSON",');
    expect(source(`${dashboard}/Pages/DataSecurity/Compliance.tsx`)).toContain(
      "<RecordOfProcessingCard />",
    );
    expect(record).toContain(
      "It is the **Record of Processing** card at the end of **Data Security → Compliance**, with **Export CSV** and **Export JSON**.",
    );

    // The columns from Purpose on, in the CSV's order and by its names.
    const header: Array<string> = Array.from(
      (
        exported.match(
          /RECORD_OF_PROCESSING_HEADER: CsvRow = \[([^\]]*)\]/,
        )?.[1] || ""
      ).matchAll(/"([^"]+)"/g),
      (match: RegExpMatchArray): string => {
        return (match[1] as string).toLowerCase();
      },
    );
    const columns: Array<string> = rows(tables(record)[0]).map(
      (row: Array<string>): string => {
        return (row[0] as string).toLowerCase();
      },
    );

    expect(header).toContain("who can read");
    expect(header).toContain("declared by");
    expect(columns.slice(columns.indexOf("purpose"))).toEqual(
      header.slice(header.indexOf("purpose")),
    );

    // The four stores, as the catalog has them: declared, never scanned, never checked.
    const kinds: Array<DataStoreKindInfo> = DATA_STORE_KINDS.filter(
      (info: DataStoreKindInfo): boolean => {
        return info.isDeclared;
      },
    );
    const names: Array<string> = kinds.map(
      (info: DataStoreKindInfo): string => {
        return info.kind;
      },
    );
    const stores: Array<Array<string>> = rows(tables(declared)[0]);

    expect(
      DECLARED_DATA_STORES.map((info: DeclaredDataStoreInfo): string => {
        return info.kind;
      }),
    ).toEqual(names);
    expect(
      stores.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual(names);
    expect(declared).toContain(
      `to protect your network: ${names
        .slice(0, -1)
        .map((name: string): string => {
          return `**${name}**`;
        })
        .join(", ")} and **${names[names.length - 1]}**.`,
    );

    for (const info of kinds) {
      expect({ kind: info.kind, scanned: info.contentScannable }).toEqual({
        kind: info.kind,
        scanned: false,
      });

      for (const check of DATA_SECURITY_CHECKS) {
        expect({
          kind: info.kind,
          check: check.id,
          applies: checkAppliesToKind(check, info.kind),
        }).toEqual({ kind: info.kind, check: check.id, applies: false });
      }
    }

    expect(declared).toContain(
      "Four stores hold IP addresses and user names on purpose, to protect your network:",
    );
    expect(declared).toContain(
      "so no scan reads them, no check applies to them, and holding these addresses and names never raises an issue",
    );

    // What each holds.
    expect(
      DECLARED_DATA_STORES.map((info: DeclaredDataStoreInfo): Array<string> => {
        return [...info.dataTypeIds];
      }),
    ).toEqual([
      ["ip-address", "username", "email-address"],
      ["ip-address"],
      ["ip-address"],
      ["username", "email-address"],
    ]);
    expect(stores[0]?.[1]).toBe(
      "The IP addresses, user names and email addresses of who acted and what it touched",
    );
    expect(stores[1]?.[1]).toBe("The IP addresses of who talked to whom");
    expect(stores[2]?.[1]).toContain(
      "The IP address behind each token an IP Address rule that hashes left in the logs and traces",
    );
    expect(stores[3]?.[1]).toBe(
      "The user behind each token a rule that hashes left where [Security Events](/docs/telemetry/security-events) reads a user in your logs and traces",
    );

    // Why, in GDPR's own terms.
    expect(declared).toContain(
      `Each one's purpose is "${DECLARED_STORE_PURPOSE}".`,
    );

    // How long: the project's retention for security events, read now; the flows' and the vaults' own.
    expect(
      DECLARED_DATA_STORES.map((info: DeclaredDataStoreInfo): string => {
        return info.retentionBasis;
      }),
    ).toEqual([
      DeclaredStoreRetentionBasis.SecurityEvents,
      DeclaredStoreRetentionBasis.NetworkFlows,
      DeclaredStoreRetentionBasis.AddressVault,
      DeclaredStoreRetentionBasis.UserVault,
    ]);
    expect(declaring).toMatch(
      /SecurityEventRetention\.getRetentionInDays\(data\.projectId, \{\s*isFresh: true,/,
    );
    expect(stores[0]?.[2]).toBe(
      "Your project's [telemetry retention](/docs/telemetry/data-retention), read whenever the record is, so a change shows at once",
    );
    /*
     * The flow table's TTL counts those days from when a flow arrived, then
     * deletes it at the first midnight after (#12224).
     */
    expect(new NetworkFlow().ttlExpression).toMatch(
      new RegExp(
        `^toStartOfDay\\(toDateTime\\(ingestedAt\\) \\+ INTERVAL ${NETWORK_FLOW_RETENTION_IN_DAYS} DAY \\+ .*\\) \\+ INTERVAL 1 DAY DELETE$`,
      ),
    );
    expect(stores[1]?.[2]).toBe(
      `${NETWORK_FLOW_RETENTION_IN_DAYS} days after a flow arrives`,
    );
    // The record keeps the figure on its word's line; the table writes a space.
    expect(stores[2]?.[2]).toBe(
      getDeclaredRetentionText({
        basis: DeclaredStoreRetentionBasis.AddressVault,
        retentionInDays: SECURITY_ADDRESS_VAULT_RETENTION_IN_DAYS,
      })
        .split(NO_BREAK_SPACE)
        .join(" "),
    );
    expect(stores[3]?.[2]).toBe(
      getDeclaredRetentionText({
        basis: DeclaredStoreRetentionBasis.UserVault,
        retentionInDays: SECURITY_USER_VAULT_RETENTION_IN_DAYS,
      })
        .split(NO_BREAK_SPACE)
        .join(" "),
    );

    // Who can read: the tables' own readers, or nobody but Security Events' scans.
    const permissions: Array<PermissionProps> =
      PermissionHelper.getAllPermissionProps();
    const eventReaders: Array<PermissionProps> = new SecurityEvent()
      .getReadPermissions()
      .map((permission: Permission): PermissionProps => {
        return permissions.find((props: PermissionProps): boolean => {
          return props.permission === permission;
        }) as PermissionProps;
      });
    const roles: Array<string> = eventReaders
      .filter((props: PermissionProps): boolean => {
        return props.isRolePermission;
      })
      .map((props: PermissionProps): string => {
        return `${props.title}s`;
      });
    const others: Array<string> = eventReaders
      .filter((props: PermissionProps): boolean => {
        return !props.isRolePermission;
      })
      .map((props: PermissionProps): string => {
        return props.title;
      });

    expect(
      DECLARED_DATA_STORES.map((info: DeclaredDataStoreInfo): string => {
        return info.readers;
      }),
    ).toEqual([
      DeclaredStoreReaders.Roles,
      DeclaredStoreReaders.Roles,
      DeclaredStoreReaders.SecurityEventsScansOnly,
      DeclaredStoreReaders.SecurityEventsScansOnly,
    ]);
    expect(declaring).toContain(
      "return [...new SecurityEvent().getReadPermissions()];",
    );
    expect(declaring).toContain(
      "return [...new NetworkFlow().getReadPermissions()];",
    );
    expect(stores[0]?.[3]).toBe(
      `${roles.join(", ")} and anyone with ${others.join(" or ")}`,
    );
    // A flow is read through the device that exported it.
    expect(flows).toContain(
      '@OwnedThrough("networkDeviceId", NetworkDevice, {',
    );
    expect([...new NetworkFlow().getReadPermissions()].sort()).toEqual(
      [...new NetworkDevice().getReadPermissions()].sort(),
    );
    expect(stores[1]?.[3]).toBe("Whoever may read network devices");
    expect(stores[2]?.[3]).toBe(
      `${SECURITY_EVENTS_SCANS_ONLY_TEXT}: no person, page, export, API or AI tool`,
    );
    expect(stores[3]?.[3]).toBe(stores[2]?.[3]);

    // The team's own words are kept; a field left empty keeps OneUptime's.
    expect(declaring).toContain(
      "purpose: data.store.purpose?.trim() || data.declared.purpose,",
    );
    expect(declaring).toContain(
      "retention: data.store.retention?.trim() || data.declared.retentionText,",
    );
    expect(
      source(`${dashboard}/Pages/DataSecurity/StoreView/Settings.tsx`),
    ).toContain('editButtonText="Edit Record"');
    expect(copy).toContain('"Leave it empty to keep what OneUptime fills in."');
    expect(declared).toContain(
      "use **Edit Record** in the store's **Settings**: a field left empty keeps OneUptime's.",
    );

    /*
     * Listed while its data is kept: each vault for its days, and a day for
     * the schedule. The address vault while an IP Address rule hashes, the
     * user vault while a rule of any other pattern does.
     */
    expect(SECURITY_USER_VAULT_RETENTION_IN_DAYS).toBe(
      SECURITY_ADDRESS_VAULT_RETENTION_IN_DAYS,
    );
    expect(declared).toContain(
      `the address vault while an enabled IP Address rule hashes logs or traces Security Events reads, the user vault while an enabled rule of any other pattern does, each for ${
        SECURITY_ADDRESS_VAULT_RETENTION_IN_DAYS +
        constant(
          `${SERVER}/DeclaredDataStores.ts`,
          "ADDRESS_VAULT_STORE_GRACE_IN_DAYS",
        )
      } days after`,
    );
    expect(declaring).toMatch(
      /patternType: LogScrubPatternType\.IPAddress,\s*scrubAction: LogScrubAction\.Hash,/,
    );
    expect(declaring).toMatch(
      /patternType: new NotEqual<LogScrubPatternType>\(\s*LogScrubPatternType\.IPAddress,?\s*\),\s*scrubAction: LogScrubAction\.Hash,/,
    );
    expect(declaring).toContain("data: { isArchived: true } as never,");
    expect(declaring).toContain(
      "// Its data is back: so is the store, with the team's purpose and retention.",
    );
    expect(declared).toContain(
      "Once its data is gone the store is archived, and it comes back with your purpose and retention if the data does.",
    );

    // Marked on the stores list, and left out of the Overview and the scores.
    expect(copy).toContain('"Declared by OneUptime",');
    expect(
      source(`${dashboard}/Components/DataSecurity/StoreNameCell.tsx`),
    ).toContain("kindInfo?.isDeclared");

    for (const file of [
      "Common/Server/API/DataSecurityAPI.ts",
      `${SERVER}/ResourceDataSecurity.ts`,
    ]) {
      expect(source(file)).toContain(
        "return !isDeclaredDataStoreKind(store.kind);",
      );
    }

    expect(declared).toContain(
      "On **Data Stores** they are marked **Declared by OneUptime**, and the **Overview** and the framework scores leave them out.",
    );

    // The API's record says the same, in a declared store's own object.
    expect(
      source("Common/Types/DataSecurity/DataSecurityApiTypes.ts"),
    ).toContain("declared?: DataSecurityDeclaredStore | undefined;");
    expect(english(INTEGRATIONS)).toContain(
      "A store OneUptime keeps for your security has a `declared` object: its own purpose and retention, and who can read it",
    );
  });
});

describe("Closing an exposure", () => {
  const checks: string = english(CHECKS);
  const setup: string = english(SETUP);
  const integrations: string = english(INTEGRATIONS);
  const panel: string = source(
    "App/FeatureSet/Dashboard/src/Components/DataSecurity/IssueResponseAction.tsx",
  );

  function codeSpans(cell: string): Array<string> {
    return cell.split("`").filter((_part: string, index: number): boolean => {
      return index % 2 === 1;
    });
  }

  it("offers on an issue's page the fix of each check a response action fixes, by the button the panel draws", () => {
    const table: Array<Array<string>> = rows(
      tables(section(checks, "## Fix it from here"))[0],
    );
    // However the formatter breaks a call, its text is the same.
    const panelCalls: string = panel
      .replace(/\(\s+"/g, '("')
      .replace(/",?\s+\)/g, '")');

    // A row for each action, in the actions' order: its button, and the stores it takes.
    const expected: Array<{
      action: DataSecurityResponseAction;
      button: string;
      stores: string;
      kinds: Array<DataStoreKind>;
    }> = [
      {
        action: DataSecurityResponseAction.BlockPublicAccess,
        button: "Block Public Access",
        stores:
          "An S3 bucket, an Azure storage account or a Cloud Storage bucket",
        kinds: [
          DataStoreKind.AwsS3Bucket,
          DataStoreKind.AzureStorageAccount,
          DataStoreKind.GcpStorageBucket,
        ],
      },
      {
        action: DataSecurityResponseAction.RevokeSharing,
        button: "Revoke Sharing",
        stores:
          "An RDS snapshot, an RDS database, or an Aurora or DocumentDB cluster",
        kinds: [
          DataStoreKind.AwsRdsSnapshot,
          DataStoreKind.AwsRdsInstance,
          DataStoreKind.AwsRdsCluster,
          DataStoreKind.AwsDocumentDbCluster,
        ],
      },
      {
        action: DataSecurityResponseAction.TurnOnVersioning,
        button: "Turn On Versioning",
        stores: "An S3 bucket or a Cloud Storage bucket",
        kinds: [DataStoreKind.AwsS3Bucket, DataStoreKind.GcpStorageBucket],
      },
      {
        action: DataSecurityResponseAction.TurnOnSoftDelete,
        button: "Turn On Soft Delete",
        stores: "An Azure storage account",
        kinds: [DataStoreKind.AzureStorageAccount],
      },
      {
        action: DataSecurityResponseAction.TurnOffObjectAcls,
        button: "Turn Off Object ACLs",
        stores: "An S3 bucket",
        kinds: [DataStoreKind.AwsS3Bucket],
      },
      {
        action: DataSecurityResponseAction.TurnOnUniformAccess,
        button: "Turn On Uniform Access",
        stores: "A Cloud Storage bucket",
        kinds: [DataStoreKind.GcpStorageBucket],
      },
      {
        action: DataSecurityResponseAction.RequireSecureTransfer,
        button: "Require Secure Transfer",
        stores: "An Azure storage account",
        kinds: [DataStoreKind.AzureStorageAccount],
      },
      {
        action: DataSecurityResponseAction.TurnOnPointInTimeRecovery,
        button: "Turn On Point-in-Time Recovery",
        stores: "A DynamoDB table",
        kinds: [DataStoreKind.AwsDynamoDbTable],
      },
    ];

    expect(
      expected.map((row: { action: DataSecurityResponseAction }) => {
        return row.action;
      }),
    ).toEqual([...ALL_DATA_SECURITY_RESPONSE_ACTIONS]);
    expect(table).toHaveLength(expected.length);
    expect([...BLOCKABLE_DATA_STORE_KINDS]).toEqual(expected[0]!.kinds);
    expect([...SHAREABLE_DATA_STORE_KINDS]).toEqual(expected[1]!.kinds);

    expected.forEach(
      (
        row: {
          action: DataSecurityResponseAction;
          button: string;
          stores: string;
          kinds: Array<DataStoreKind>;
        },
        index: number,
      ): void => {
        const cells: Array<string> = table[index] as Array<string>;

        expect({
          action: row.action,
          checks: codeSpans(cells[0] as string),
          stores: cells[1],
          button: cells[2],
          kinds: [...DATA_SECURITY_RESPONSE_ACTION_KINDS[row.action]],
        }).toEqual({
          action: row.action,
          checks: [...DATA_SECURITY_RESPONSE_ACTION_CHECKS[row.action]],
          stores: row.stores,
          button: `**${row.button}**`,
          kinds: row.kinds,
        });
        expect(panelCalls).toContain(`translationKey("${row.button}")`);
      },
    );

    expect(panelCalls).toContain('translationKey("Fix it from here")');
    expect(section(checks, "## Fix it from here")).toContain(
      "**Fix it from here**",
    );
  });

  it("says what each cloud's response grant may do, word for word as the commands grant it", () => {
    const response: string = section(
      setup,
      "## Let Data Security close an exposure",
    );
    const table: Array<Array<string>> = rows(tables(response)[0]);
    const field: CloudConnectionField | undefined = (
      getCloudConnectionDefinition(
        CloudProvider.AWS,
      ) as CloudConnectionDefinition
    ).configFields.find((candidate: CloudConnectionField): boolean => {
      return candidate.key === DATA_SECURITY_RESPONSE_FIELD_KEY;
    });

    expect(field?.title).toBe("Data security response");
    expect(response).toContain(`**${field?.title}**`);
    expect(
      field?.options?.find((option: { value: string }): boolean => {
        return option.value === "block";
      })?.label,
    ).toBe("Close exposures and fix settings");
    expect(response).toContain("**Close exposures and fix settings**");

    const aws: Array<string> = table[0] as Array<string>;
    const azure: Array<string> = table[1] as Array<string>;
    const gcp: Array<string> = table[2] as Array<string>;

    expect(codeSpans(aws[1] as string)).toEqual([
      AWS_DATA_SECURITY_RESPONSE_POLICY_NAME,
    ]);
    expect(codeSpans(aws[2] as string)).toEqual([
      ...AWS_DATA_SECURITY_RESPONSE_ACTIONS,
    ]);
    expect(codeSpans(azure[1] as string)).toEqual([
      AZURE_DATA_SECURITY_RESPONSE_ROLE,
    ]);
    expect(codeSpans(azure[2] as string)).toEqual([
      ...AZURE_DATA_SECURITY_RESPONSE_ACTIONS,
    ]);
    expect(codeSpans(gcp[1] as string)).toEqual([
      GCP_DATA_SECURITY_RESPONSE_ROLE_ID,
    ]);
    expect(codeSpans(gcp[2] as string)).toEqual([
      ...GCP_DATA_SECURITY_RESPONSE_PERMISSIONS,
    ]);
    expect(response).toContain(
      `--policy-name ${AWS_DATA_SECURITY_RESPONSE_POLICY_NAME}`,
    );
  });

  it("names the playbook steps as the step picker does, and the most stores one acts on", () => {
    const close: string = section(integrations, "## Close an exposure");
    const steps: Array<SecurityPlaybookActionDefinition> =
      SECURITY_PLAYBOOK_ACTIONS.filter(
        (action: SecurityPlaybookActionDefinition): boolean => {
          return (
            action.type ===
              SecurityPlaybookActionType.BlockDataStorePublicAccess ||
            action.type === SecurityPlaybookActionType.RevokeDataStoreSharing
          );
        },
      );

    expect(steps).toHaveLength(2);

    for (const step of steps) {
      expect(step.category).toBe(SecurityPlaybookActionCategory.Contain);
      expect(step.needsApprovalByDefault).toBe(true);
      expect(close).toContain(`**${step.title}**`);
    }

    expect(close).toContain("steps of the **Contain** category");
    expect(close).toContain(
      "at most 10, each a step that starts with **Needs Approval** on",
    );
    expect(
      constant(
        "Common/Server/Utils/SecurityPlaybook/SecurityPlaybookDataStoreOwners.ts",
        "MAX_NOTIFIED_DATA_STORES",
      ),
    ).toBe(10);
  });

  it("lists Ask AI's Data Security tools by the names the toolbox gives them, and says they never read a sample", () => {
    const tools: string = source(
      "Common/Server/Utils/AI/Toolbox/DataSecurityTools.ts",
    );
    const names: Array<string> = Array.from(
      tools.matchAll(/\n {2}name: "(query_[a-z_]+)",/g),
      (match: RegExpMatchArray): string => {
        return match[1] as string;
      },
    );
    const askAi: string = section(integrations, "### Ask AI");

    expect(names).toEqual([
      "query_data_stores",
      "query_data_security_issues",
      "query_data_store_access",
    ]);
    expect(
      rows(tables(askAi)[0]).map((row: Array<string>): string => {
        return withoutTicks(row[0] as string);
      }),
    ).toEqual(names);
    expect(tools).toContain(
      "// Never maskedSamples: a model needs no value to say where data is.",
    );
    expect(tools).not.toContain("maskedSamples: true");
    expect(askAi).toContain("never a finding's samples, masked or not");
  });
});

describe("Data Security Integrations", () => {
  const page: string = english(INTEGRATIONS);

  it("gives the integrations' switches with their defaults", () => {
    for (const row of rows(tables(section(page, "## How it works"))[0])) {
      const title: string = (row[0] as string).split("**").join("");
      const declared: string | null = settingDefault(title);

      expect({ title, shown: row[1] }).toEqual({
        title,
        shown: declared === null ? "Empty" : declared === "true" ? "On" : "Off",
      });
    }
  });

  it("names the Security Operations entity, source and rule as the integration sends them", () => {
    const integrations: string = source(
      `${SERVER}/DataSecurityIntegrations.ts`,
    );
    const operations: string = section(page, "## Security Operations");

    expect(SecurityEntityType.DataStore).toBe("Data Store");
    expect(operations).toContain(
      `of the type **${SecurityEntityType.DataStore}**`,
    );
    expect(SecurityDetectionSource.DataSecurity).toBe("Data Security");
    expect(operations).toContain(
      `its source is **${SecurityDetectionSource.DataSecurity}**`,
    );
    expect(integrations).toContain(
      "ruleName: `Data Security: ${issue.checkId}`,",
    );
    expect(operations).toContain("`Data Security: public-read`");
    expect(integrations).toContain(
      "title: `Data Security: ${issue.title} (${issue.dataStoreName})`",
    );
    expect(
      constant(`${SERVER}/DataSecurityIntegrations.ts`, "MAX_NOTIFIED_OWNERS"),
    ).toBe(50);
    expect(section(page, "## Owners")).toContain("up to 50");
    expect(integrations).toContain(
      "return `Data Security: ${newIssuesPhrase(data.issueCount)} on ${data.dataStoreName}`;",
    );
    expect(integrations).toContain(
      'return count === 1 ? "1 new issue" : `${count} new issues`;',
    );
    expect(section(page, "## Owners")).toContain(
      '"Data Security: 2 new issues on orders-db"',
    );
  });

  it("says an alert ends with its issue, for the reasons the code gives, and an incident never does", () => {
    const alerts: string = section(page, "## Alerts and on-call");
    const incidents: string = section(page, "## Incidents");
    const resolver: string = source(`${SERVER}/DataSecurityIssueAlerts.ts`);
    const reconciler: string = source(
      `${SERVER}/DataSecurityIssueReconciler.ts`,
    );
    const issueService: string = source(
      "Common/Server/Services/DataSecurityIssueService.ts",
    );
    const integrations: string = source(
      `${SERVER}/DataSecurityIntegrations.ts`,
    );

    // The check passing, and each of a person's three ways to close it.
    expect(reconciler).toContain('"its check passes now"');
    expect(issueService).toContain(
      '[DataSecurityIssueStatus.Resolved]: "it was marked resolved"',
    );
    expect(issueService).toContain(
      '[DataSecurityIssueStatus.Accepted]: "its risk was accepted"',
    );
    expect(issueService).toContain(
      '[DataSecurityIssueStatus.NotAnIssue]: "it was marked not an issue"',
    );
    expect(alerts).toContain(
      "once the issue is no longer open - its check passes, or a person marks it resolved, accepts its risk or says it is not an issue - the alert is resolved",
    );
    expect(resolver).toContain("AlertStateTimelineService.create(");
    expect(resolver).not.toContain("IncidentStateTimeline");

    // Incidents: deduplicated per issue like the alerts, never resolved.
    expect(integrations).toContain("await openDedupedIncidents({");
    expect(integrations).toContain(
      "data.setting.declareIncidentsForCriticalIssues",
    );
    expect(incidents).toContain(
      "An issue has at most one open incident at a time.",
    );
    expect(incidents).toContain("Data Security never resolves an incident");
    expect(incidents).toContain(
      "](/docs/telemetry/security-cases#declare-an-incident)",
    );
    expect(settingDefault("Declare Incidents")).toBe("false");
  });

  it("lists every Data Security record's API path", () => {
    const api: string = section(page, "## API, Terraform and MCP");
    const listed: Array<string> = rows(tables(api)[0])
      .flatMap((row: Array<string>): Array<string> => {
        return list(row[1] as string);
      })
      .sort();
    const models: string = path.join(
      REPO,
      "packages/Common/Models/DatabaseModels",
    );
    const routes: Array<string> = fs
      .readdirSync(models)
      .filter((file: string): boolean => {
        return file.startsWith("DataStore") || file.startsWith("DataSecurity");
      })
      .map((file: string): string => {
        const match: RegExpMatchArray | null = fs
          .readFileSync(path.join(models, file), "utf8")
          .match(/@CrudApiEndpoint\(new Route\("([^"]+)"\)\)/);

        return match ? (match[1] as string) : "";
      })
      .filter((route: string): boolean => {
        return route.length > 0;
      })
      .sort();

    expect(listed).toEqual(routes);
    expect(
      rows(tables(api)[1]).map((row: Array<string>): string => {
        return withoutTicks(row[0] as string);
      }),
    ).toEqual([
      DATA_SECURITY_API_ROUTES.overview,
      DATA_SECURITY_API_ROUTES.compliance,
      DATA_SECURITY_API_ROUTES.resourceScope,
      DATA_SECURITY_API_ROUTES.resourceCompliance,
      DATA_SECURITY_API_ROUTES.recordOfProcessing,
      DATA_SECURITY_API_ROUTES.declaredStore("<id>"),
      DATA_SECURITY_API_ROUTES.scanNow("<id>"),
      DATA_SECURITY_API_ROUTES.checkNow("<id>"),
      DATA_SECURITY_API_ROUTES.scrubFinding("<id>"),
      DATA_SECURITY_API_ROUTES.dropMetricImpact("<id>"),
      DATA_SECURITY_API_ROUTES.dropMetric("<id>"),
      DATA_SECURITY_API_ROUTES.explainIssue("<id>"),
      DATA_SECURITY_API_ROUTES.issueAnalysis("<id>"),
      DATA_SECURITY_API_ROUTES.fixIssueWithAi("<id>"),
      DATA_SECURITY_API_ROUTES.responseActions("<id>"),
      DATA_SECURITY_API_ROUTES.respond("<id>"),
      DATA_SECURITY_API_ROUTES.approveAiProposal("<id>"),
      DATA_SECURITY_API_ROUTES.dismissAiProposal("<id>"),
      DATA_SECURITY_API_ROUTES.undoAiProposal("<id>"),
      DATA_SECURITY_API_ROUTES.exposureAssessment("<id>"),
      DATA_SECURITY_API_ROUTES.assessExposure("<id>"),
      DATA_SECURITY_API_ROUTES.draftExposureAssessment("<id>"),
      DATA_SECURITY_API_ROUTES.editExposureAssessment("<id>"),
      DATA_SECURITY_API_ROUTES.exposurePeoplePlaces("<id>"),
      DATA_SECURITY_API_ROUTES.exposureDataHeldFor("<id>"),
    ]);
  });

  /*
   * Was it a breach? (#10377): which exposures are assessed on their own,
   * how far back the window's change is looked for, the line on reads, the
   * laws the table covers, and that nothing is sent and none of it is legal
   * advice - as the code has them.
   */
  it("says how an exposure is assessed, as the assessment works it out", () => {
    const breach: string = section(page, "## Was it a breach?").replace(
      /\s+/g,
      " ",
    );

    // Assessed on its own: Critical exposures of Restricted or Confidential data.
    expect(
      ASSESSED_ON_ITS_OWN_SENSITIVITIES.map((sensitivity: string): string => {
        return `**${sensitivity}**`;
      }),
    ).toEqual(["**Restricted**", "**Confidential**"]);
    expect(breach).toContain(
      "A Critical exposure of a store with **Restricted** or **Confidential** data",
    );
    expect(breach).toContain(`**${ASSESS_EXPOSURE}**`);
    expect(breach).toContain(
      `when one was logged in the ${EXPOSING_CHANGE_LOOKBACK_IN_DAYS} days before it was found`,
    );
    // The reads line, word for word as the card draws it.
    expect(breach).toContain(`"${READS_NOT_LOGGED}"`);

    /*
     * Every family of the table is named, and nothing the table does not
     * hold: each law by its name, and the US states' together, as every
     * state but those the table leaves out (#10952).
     */
    const named: Partial<Record<BreachLawFamily, string>> = {
      [BreachLawFamily.Gdpr]: "GDPR Articles 33 and 34",
      [BreachLawFamily.UkGdpr]: "UK GDPR Articles 33 and 34",
      [BreachLawFamily.Hipaa]: "HIPAA's Breach Notification Rule",
      [BreachLawFamily.PciDss]: "PCI DSS requirement 12.10.1",
      [BreachLawFamily.Visa]: "Visa's",
      [BreachLawFamily.Mastercard]: "Mastercard's",
      [BreachLawFamily.AmericanExpress]: "American Express's",
      [BreachLawFamily.Lgpd]: "Brazil's LGPD",
      [BreachLawFamily.Dpdp]: "India's DPDP Rules",
      [BreachLawFamily.CertIn]: "CERT-In directions",
    };
    const families: Array<string> = [
      ...new Set(
        BREACH_LAW_RULES.map((rule: BreachLawRule): string => {
          return rule.family;
        }),
      ),
    ].sort();
    const stateFamilies: Array<string> = families.filter(
      (family: string): boolean => {
        return BREACH_LAW_RULES.filter((rule: BreachLawRule): boolean => {
          return rule.family === family;
        }).every(isUsStateRule);
      },
    );

    expect([...Object.keys(named), ...stateFamilies].sort()).toEqual(families);

    for (const words of Object.values(named)) {
      expect({ words, said: breach.includes(words) }).toEqual({
        words,
        said: true,
      });
    }

    /*
     * The states the table leaves out, by the names a person picks them by:
     * West Virginia alone, now that Puerto Rico's, Guam's and the US Virgin
     * Islands' laws are rows (#11424, #11426).
     */
    const statesLeftOut: Array<string> = UNCOVERED_US_STATES.map(
      (place: BreachPlace): string => {
        return BREACH_PLACE_CHOICES[place];
      },
    );

    expect(statesLeftOut).toEqual(["West Virginia"]);
    expect(COVERED_US_STATES).toEqual(
      expect.arrayContaining([
        BreachPlace.DistrictOfColumbia,
        BreachPlace.PuertoRico,
        BreachPlace.Guam,
        BreachPlace.UsVirginIslands,
      ]),
    );
    expect(breach).toContain(
      `the breach laws of every US state but ${statesLeftOut.join(" and ")}, and of the District of Columbia, Puerto Rico, Guam and the US Virgin Islands`,
    );
    expect(breach).toContain(
      "West Virginia, whose statute could not be read from an official source",
    );
    expect(breach).not.toContain("Puerto Rico, whose statutes");
    expect(breach).not.toContain("; Guam and the US Virgin Islands;");
    expect(breach).toContain(
      "each US state, the District of Columbia, Puerto Rico, Guam and the US Virgin Islands",
    );
    expect(breach).toContain(
      "its notices to the attorney general or another state office and to the consumer reporting agencies",
    );

    /*
     * The notices to the data's owner (#11427): added only once a person
     * says the organization holds the data for another - each state's, and
     * the processor's and business associate's of GDPR, UK GDPR and HIPAA,
     * as the table has them - and what the table leaves out says so while
     * nobody has.
     */
    expect(
      [
        ...new Set(
          BREACH_LAW_RULES.filter((rule: BreachLawRule): boolean => {
            return rule.forDataHolders === true && !isUsStateRule(rule);
          }).map((rule: BreachLawRule): string => {
            return rule.family;
          }),
        ),
      ].sort(),
    ).toEqual(
      [
        BreachLawFamily.Gdpr,
        BreachLawFamily.Hipaa,
        BreachLawFamily.UkGdpr,
      ].sort(),
    );
    expect(breach).toContain(
      "A person also says whether your organization holds the data for another organization, as its vendor, service provider or processor: only then are the notices the law asks a holder to send the data's owner added.",
    );
    expect(breach).toContain("each state's notice to the data's owner");
    expect(breach).toContain(
      "GDPR's and UK GDPR's notice from a processor to its controller and HIPAA's from a business associate to its covered entity",
    );
    expect(breach).toContain(
      "A notice the law asks for immediately is the notice due first.",
    );
    expect(breach).toContain(
      "the notices to the data's owner, while nobody has said whose data it is",
    );
    expect(breach).toContain(
      "saying where the people live and whose data it is take permission to edit the case",
    );

    /*
     * A law whose text changes on a set day (#11425): the day the exposure
     * was found picks the row - Vermont's, from 1 January 2027.
     */
    const vermont: Array<BreachLawRule> = BREACH_LAW_RULES.filter(
      (rule: BreachLawRule): boolean => {
        return rule.family === BreachLawFamily.Vermont;
      },
    );

    expect([
      ...new Set(
        vermont
          .map((rule: BreachLawRule): string => {
            return rule.inForceFrom || rule.inForceUntil || "";
          })
          .filter(Boolean),
      ),
    ]).toEqual(["2027-01-01"]);
    expect(breach).toContain(
      "the day Data Security found the exposure decides which one applies: Vermont's text from 1 January 2027 applies to an exposure found from that day, and the text before it to one found earlier",
    );

    expect(breach).toContain("Nothing is sent anywhere");
    expect(breach).toContain("not legal advice");
    expect(breach).toContain(
      "](/docs/telemetry/security-cases#was-it-a-breach)",
    );
  });

  it("names the records the MCP server has tools for, and a Terraform resource, by their models' names", () => {
    const models: string = path.join(
      REPO,
      "packages/Common/Models/DatabaseModels",
    );
    const mcp: Array<string> = [];
    let residencyRule: string = "";

    for (const file of fs.readdirSync(models)) {
      if (!file.startsWith("DataStore") && !file.startsWith("DataSecurity")) {
        continue;
      }

      const model: string = fs.readFileSync(path.join(models, file), "utf8");
      const singular: string =
        model.match(/singularName: "([^"]+)"/)?.[1] || "";

      if (model.includes("@EnableMCP()")) {
        mcp.push(singular);
      }

      if (file === "DataSecurityResidencyRule.ts") {
        residencyRule = singular;
      }
    }

    const sentence: string =
      section(page, "## API, Terraform and MCP").match(
        /count tools for these records: ([^.]+)\./,
      )?.[1] || "";

    expect(sentence.replace(" and ", ", ").split(", ").sort()).toEqual(
      mcp.sort(),
    );
    expect(page).toContain(
      `\`oneuptime_${residencyRule.toLowerCase().split(" ").join("_")}\``,
    );
  });

  /*
   * A pull request's production review reads its diff for what Data
   * Security would find once it ships (#10376): what Data Security knows
   * sharpens the points only where it may be read, and AI Results counts
   * what was caught against what the scans found after.
   */
  it("says what a pull request's review reads for Data Security, and where what it knows is said", () => {
    const pullRequests: string = section(page, "## Pull requests");
    const sensitiveData: string = source(
      "Common/Server/Utils/CodeRepository/ProductionReview/ProductionReviewSensitiveData.ts",
    ).replace(/\s+/g, " ");
    const types: string = source(
      "Common/Types/CodeRepository/ProductionReviewSensitiveData.ts",
    );

    expect(pullRequests).toContain(
      "](/docs/ai/ai-agent#production-review-of-pull-requests)",
    );
    // The project's own data types, by their name hints.
    expect(sensitiveData).toContain("DataSecurityCustomDataTypeService");
    expect(pullRequests).toContain(
      "your own data types are read by their name hints, as the scans read them",
    );
    // Held before: the service's telemetry findings of the last 7 days.
    expect(types).toContain("heldBeforeDays: 7,");
    expect(pullRequests).toContain(
      "where the service's telemetry held the same kind of data in the last 7 days",
    );
    // Public By Design: no point for being public.
    expect(sensitiveData).toContain(
      "store.isPublicByDesign === true && PUBLIC_BY_DESIGN_CHECK_IDS.includes(candidate.checkId)",
    );
    expect(pullRequests).toContain(
      "A store marked **Public By Design** makes no point for being public.",
    );
    expect(pullRequests).toContain(
      "A public repository's comment says only what the diff shows.",
    );
    expect(pullRequests).toContain(
      "**Leaks Caught Before Merge**, on **Project Settings → AI → AI Results**",
    );
    // A migration's table (#10779): its store, for a private repository alone.
    expect(sensitiveData).toContain("(await data.isRepositoryPrivate())");
    expect(sensitiveData).toContain("DataAssetUsageService.findBy(");
    expect(pullRequests).toContain(
      "For a migration, in a private repository only, it names the store the table is in, what that store holds",
    );
    // An exception's message is telemetry too (#10778), and so is a recorded session's user (#11395).
    expect(types).toContain('Exception = "Exception",');
    expect(types).toContain('Session = "Session",');
    expect(pullRequests).toContain(
      "in a log, a span, a metric, an exception's message, an error tracker's report or a recorded session's user",
    );
    // A web or mobile app's code: its RUM application's session replays (#11395).
    expect(sensitiveData).toContain(
      "[SensitiveDataSink.Session]: [DataStoreKind.TelemetrySessionReplays],",
    );
    expect(pullRequests).toContain(
      "or, for a web or mobile app's code, its RUM application's session replays",
    );
  });

  it("says what OneUptime AI does on its own as Data Security → AI names it", () => {
    // On OneUptime AI's own page; Integrations points there.
    const onItsOwn: string = section(english(AI), "## On its own");
    expect(section(page, "## OneUptime AI")).toContain(
      "](/docs/data-security/ai)",
    );
    const menu: string = source(
      "App/FeatureSet/Dashboard/src/Utils/DataSecurityNavigation.ts",
    );
    const copy: string = source(
      "App/FeatureSet/Dashboard/src/Components/DataSecurity/DataSecurityAiCopy.ts",
    );
    const switches: string = source(
      "App/FeatureSet/Dashboard/src/Components/AISettings/ProjectAiSettingsCopy.ts",
    );

    // The page, its switch, its lists and their buttons, by the names the Dashboard draws.
    expect(menu).toMatch(/page: PageMap\.DATA_SECURITY_AI,\s+title: "AI"/);
    expect(onItsOwn).toContain("**Data Security → AI**");
    expect(switches).toContain('title: translationKey("Work on new issues")');
    expect(onItsOwn).toContain("**Work on new issues**");

    for (const name of [
      "Waiting for you",
      "Approve",
      "Dismiss proposal",
      "Done by AI",
      "Undo",
      "Why AI did not act",
    ]) {
      expect(copy).toContain(`translationKey("${name}")`);
      expect(onItsOwn).toContain(`**${name}**`);
    }

    // An issue's AI card, above How to Fix, and the Overview's line.
    const issueOverview: string = source(
      "App/FeatureSet/Dashboard/src/Pages/DataSecurity/IssueView/Overview.tsx",
    );
    expect(issueOverview.indexOf("<IssueAiCard")).toBeGreaterThan(-1);
    expect(issueOverview.indexOf("<IssueAiCard")).toBeLessThan(
      issueOverview.indexOf('"How to Fix"'),
    );
    expect(copy).toContain('title: translationKey("OneUptime AI")');
    expect(onItsOwn).toContain(
      "the **OneUptime AI** card above **How to Fix**",
    );
    expect(copy).toContain("OneUptime AI contained {{count}} leaks this week.");
    expect(onItsOwn).toContain(
      "how many leaks OneUptime AI contained this week and how many proposals wait for you",
    );

    // On for new projects, as the server makes them.
    const projectService: string = source(
      "Common/Server/Services/ProjectService.ts",
    );
    const defaults: string = projectService.slice(
      projectService.indexOf("export const NEW_PROJECT_AI_DEFAULT_COLUMNS"),
    );
    expect(defaults.slice(0, defaults.indexOf("];"))).toContain(
      '"enableAutomaticDataSecurityAi"',
    );
    expect(onItsOwn).toContain("as it is for new projects");

    // Out of the box, the issues it works on.
    expect([...DATA_SECURITY_AI_DEFAULT_ANALYZED_SEVERITIES]).toEqual([
      SecuritySeverity.Critical,
      SecuritySeverity.High,
    ]);
    expect(onItsOwn).toContain("each new Critical or High issue");

    // Deleting data and paging people always ask, whatever a rule says.
    expect([...DATA_SECURITY_AI_ALWAYS_ASKS]).toEqual(
      expect.arrayContaining([
        DataSecurityAiChangeSafety.Deletes,
        DataSecurityAiChangeSafety.Pages,
      ]),
    );
    expect(onItsOwn).toContain(
      "it never deletes data or pages anyone without asking",
    );

    // The AI rules, by the names their table and form draw.
    const rules: string = section(english(AI), "### AI rules");

    for (const name of [
      "AI Rules",
      "Analyze",
      "Contain",
      "Fix",
      "Judge",
      "Off",
      "Suggest",
      // The autonomy that runs without approval, as the rules' form draws it (e76f1ced289).
      "Automatically",
    ]) {
      expect(copy).toContain(`translationKey("${name}")`);
      expect(rules).toContain(`**${name}**`);
    }

    /*
     * The retired word is gone from the page, as it is from the Dashboard:
     * from the whole page, since a row of What OneUptime AI sees names a
     * rule's Fix setting too (Fix the cause).
     */
    expect(copy).not.toContain('translationKey("Without asking")');
    expect(english(AI)).not.toContain("**Without asking**");

    // Suggest wins over Automatically, as the engine decides it.
    expect(rules).toContain("**Suggest** wins over **Automatically**");
    expect(source("Common/Types/DataSecurity/DataSecurityAi.ts")).toContain(
      "otherwise the careful answer wins - Suggest when any rule that",
    );

    /*
     * Who changes them, as the model's own access control says: Project
     * Owners and Project Admins, by the roles' own names, and the AI rule
     * permissions - no Security role.
     */
    const ownersAndAdmins: string = [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
    ]
      .map((role: Permission): string => {
        return `${PermissionHelper.getTitle(role)}s`;
      })
      .join(" and ");

    expect(ownersAndAdmins).toBe("Project Owners and Project Admins");
    expect(rules).toContain(
      `${ownersAndAdmins} change them, and so does anyone given the AI rule permissions`,
    );
    const access: string = source(
      "Common/Models/DatabaseModels/AutoRemediationRule.ts",
    )
      .split("@TableAccessControl(")[1]!
      .split("})")[0]!;

    for (const permission of [
      "Permission.ProjectOwner",
      "Permission.ProjectAdmin",
      "Permission.CreateAutoRemediationRule",
      "Permission.EditAutoRemediationRule",
    ]) {
      expect(access).toContain(permission);
    }
    expect(access).not.toContain("Permission.Security");
  });

  it("says what OneUptime AI proposes for stores with no owners, as the product does (#10374)", () => {
    const onItsOwn: string = section(english(AI), "## On its own");
    const owners: string = section(page, "### Owners OneUptime AI proposes");
    const copy: string = source(
      "App/FeatureSet/Dashboard/src/Components/DataSecurity/DataSecurityAiCopy.ts",
    );
    const menu: string = source(
      "App/FeatureSet/Dashboard/src/Utils/DataSecurityNavigation.ts",
    );

    // The list, its buttons and the pages it is on, by the names they draw.
    for (const name of ["Owners to review", "Change and Approve"]) {
      expect(copy).toContain(`translationKey("${name}")`);
      expect(onItsOwn).toContain(`**${name}**`);
    }
    expect(owners).toContain("**Owners to review**");
    expect(menu).toContain('title: "Data Stores"');
    expect(onItsOwn).toContain("on this page and on **Data Stores**");
    expect(owners).toContain("on **Data Stores** or **Data Security → AI**");

    // The check a sensitive store's owners make pass, by its title.
    expect(
      DATA_SECURITY_CHECKS.find((check: DataSecurityCheckInfo): boolean => {
        return check.id === "no-owner";
      })?.title,
    ).toBe("Nobody owns this sensitive store");
    expect(onItsOwn).toContain("**Nobody owns this sensitive store**");

    // An owner changes who is told: it always asks, whatever a rule says.
    expect([...DATA_SECURITY_AI_ALWAYS_ASKS]).toContain(
      DataSecurityAiChangeSafety.ChangesWhoIsTold,
    );
    expect(onItsOwn).toContain(
      "Adding an owner changes who is told, so it always waits for you, whatever an AI rule says.",
    );

    // A rule is proposed for three or more stores that rest on one fact.
    expect(MIN_STORES_FOR_DATA_STORE_OWNER_RULE).toBe(3);
    expect(onItsOwn).toContain("When three or more stores' owners rest on");
    expect(owners).toContain("Where three or more stores' owners rest on");
    expect(owners).toContain("joins **Owner Rules** once approved");
  });

  it("names the AI actions as the API and the Dashboard do", () => {
    const prompt: string = source(
      "Common/Server/Utils/AI/DataSecurity/DataSecurityIssuePrompt.ts",
    );

    expect(prompt).toContain(
      "Fix this data security issue in the infrastructure code (Terraform, CloudFormation, Bicep or similar)",
    );
    /*
     * Fix with AI's button and Ask AI's action build the request in one
     * place (DataSecurityButtons.fixIssueWithAi, #10378).
     */
    expect(
      source("Common/Server/Utils/DataSecurity/DataSecurityButtons.ts"),
    ).toContain("return buildDataSecurityFixRequest(");
    // The request is what the Code task it starts is asked (#10362, #10365).
    expect(
      source("Common/Server/Utils/AI/DataSecurity/DataSecurityCodeTask.ts"),
    ).toContain("message: request.text,");
    expect(section(page, "## OneUptime AI")).toContain(
      "Terraform, CloudFormation, Bicep or the like",
    );
    // A telemetry issue is fixed in the service's code, from where its data sits.
    expect(prompt).toContain(
      "Fix this data security issue in the code of the service that writes this data to its telemetry",
    );
    expect(
      source("Common/Server/Utils/DataSecurity/DataSecurityButtons.ts"),
    ).toContain("await DataSecurityAiReads.readPlaces({");
    expect(section(page, "## OneUptime AI")).toContain(
      "For a telemetry issue it asks for a change to the code of the service that writes the data instead",
    );
    expect(section(page, "## OneUptime AI")).toContain(
      "the data type and the attribute, log body or prompt it sits in, never a sample or a record",
    );
    expect(
      source(
        "App/FeatureSet/Dashboard/src/Components/DataSecurity/IssueModals.tsx",
      ),
    ).toContain('title="Fix with AI"');
    expect(section(page, "## OneUptime AI")).toContain("**Fix with AI**");
  });

  it("puts the owner and label rules where the Dashboard's menu has them", () => {
    const menu: string = source(
      "App/FeatureSet/Dashboard/src/Utils/DataSecurityNavigation.ts",
    );

    for (const title of ["Owner Rules", "Label Rules"]) {
      expect(menu).toContain(`title: "${title}"`);
      expect(page).toContain(`**Data Security → Rules → ${title}**`);
    }

    expect(
      source("Common/Models/DatabaseModels/DataStoreOwnerRule.ts"),
    ).toContain('title: "Cloud Tag Pattern"');
  });
});

/*
 * HOW A VALUE IS READ, AND WHAT A LEAK'S TEMPLATE KEEPS (#11031-#11034,
 * #11098): what the Data types page says a scan reads - a URL's escapes, a
 * character's UTF-8 bytes too, a person's name a URL's query parameter
 * names, a URL as the model reads it - and what the Telemetry page says a
 * template keeps of a line read from one record, held to the code.
 */
describe("What a value is read as, and what a leak's template keeps", () => {
  const lineOf: (page: string, start: string) => string = (
    page: string,
    start: string,
  ): string => {
    const line: string | undefined = english(page)
      .split("\n")
      .find((each: string): boolean => {
        return each.startsWith(start);
      });

    expect({ page, start, found: line !== undefined }).toEqual({
      page,
      start,
      found: true,
    });

    return line || "";
  };

  function foundWhole(value: string, dataTypeId: string): string | null {
    const match: TextMatch | undefined = findSensitiveValues(value).find(
      (each: TextMatch): boolean => {
        return each.dataTypeId === dataTypeId;
      },
    );

    return match ? value.slice(match.start, match.end) : null;
  }

  it("finds each value the paragraph on how people write a value names, whole, as it is written", () => {
    const paragraph: string = lineOf(
      DATA_TYPES,
      "A value is also read as people write it.",
    );

    for (const [value, dataTypeId] of [
      ["jane%40example.com", "email-address"],
      ["jos%C3%A9%40example.com", "email-address"],
      ["４１１１ １１１１ １１１１ １１１１", "credit-card-number"],
      ["张伟@example.com", "email-address"],
      ["почта@пример.рф", "email-address"],
      // #11199: a URL's query string as a form writes it.
      ["4111+1111+1111+1111", "credit-card-number"],
      ["DE44%205001%200517%205407%203249%2031", "iban"],
      ["SW1A+2AA", "postal-code"],
      ["10+Downing+Street", "postal-address"],
      // #11115: a number typed wholly in fullwidth, its signs and separators too.
      ["＋８１ ３－１２３４－５６７８", "phone-number"],
      ["５３６－２２－８７３１", "us-ssn"],
      // #11340: every type found by its value, read every way: a MAC address and coordinates.
      ["00%3A1A%3A2B%3A3C%3A4D%3A5E", "mac-address"],
      ["００：１Ａ：２Ｂ：３Ｃ：４Ｄ：５Ｅ", "mac-address"],
      ["51.50722%2C%20-0.12750", "geolocation"],
    ] as Array<[string, string]>) {
      expect(paragraph).toContain(`\`${value}\``);
      expect({ value, found: foundWhole(value, dataTypeId) }).toEqual({
        value,
        found: value,
      });
    }

    // #11341: a query string written inside another's, its plus signs escaped.
    expect(paragraph).toContain(
      "`next=%2Fpay%3Fcard%3D4111%2B1111%2B1111%2B1111` holds a card number",
    );
    expect(
      foundWhole(
        "next=%2Fpay%3Fcard%3D4111%2B1111%2B1111%2B1111",
        "credit-card-number",
      ),
    ).toBe("4111%2B1111%2B1111%2B1111");
    expect(paragraph).toContain(
      "Every data type Data Security finds by its value is read each of these ways",
    );

    // A date of birth needs its words: the date after them, as it is written.
    expect(paragraph).toContain("`dob=12%2F03%2F1985`");
    expect(foundWhole("dob=12%2F03%2F1985", "date-of-birth")).toBe(
      "12%2F03%2F1985",
    );
  });

  /*
   * #11033, #11200: each type the paragraph says is read in any script's
   * digits is - every one of its detectors reads every script's digits -
   * and each is read in a URL's query string as a form writes it (#11199).
   */
  it("reads every type the paragraph names in any script's digits, and in a URL as a form writes it", () => {
    const paragraph: string = lineOf(
      DATA_TYPES,
      "A value is also read as people write it.",
    );
    const named: Array<[string, string]> = [
      ["a card number", "credit-card-number"],
      ["a card's security code or expiry date", "card-verification-code"],
      ["a card's security code or expiry date", "card-expiration-date"],
      ["a phone number", "phone-number"],
      ["a US Social Security number", "us-ssn"],
      ["an IBAN", "iban"],
      ["a routing number", "us-bank-routing-number"],
      ["a bank account number", "bank-account-number"],
      ["a sort code", "uk-sort-code"],
      ["a BSB", "au-bsb"],
      ["a BIC", "swift-bic"],
      ["an IFSC", "in-ifsc"],
      ["a national ID number", "br-cpf"],
      ["a health ID number such as an NHS number", "uk-nhs-number"],
      ["a postcode", "postal-code"],
      ["a date of birth", "date-of-birth"],
    ];

    for (const [words, dataTypeId] of named) {
      expect(paragraph).toContain(words);

      for (const detector of getBuiltInDetectorsOf(dataTypeId)) {
        expect({
          dataTypeId,
          digits: detector.readsDigitsOfEveryScript,
          url: detector.readsPlusAsSpace && detector.readsPercentEncoded,
          // And typed wholly in fullwidth, its signs and separators too (#11115).
          fullwidth: detector.readsFullwidthForms,
        }).toEqual({ dataTypeId, digits: true, url: true, fullwidth: true });
      }
    }

    expect(paragraph).toContain(
      "Such a number typed wholly in fullwidth, as Japanese and Chinese text writes one, is read with its plus sign, hyphens, parentheses, full stops, slashes and ideographic spaces as ASCII ones too",
    );

    /*
     * #11385: a number set apart by another dash, and a value typed in
     * fullwidth letters - each example the paragraph gives is found as
     * its type - and CJK prose read as it is.
     */
    expect(paragraph).toContain(
      "and so is a number whose groups are set apart by another dash, read as a hyphen between two digits only",
    );
    expect(paragraph).toContain(
      "A value typed in fullwidth letters is read with its letters, digits and signs as ASCII ones",
    );
    expect(paragraph).toContain(
      "Text with no value typed in fullwidth letters, such as Japanese or Chinese prose, is read as it is.",
    );

    for (const [text, dataTypeId] of [
      ["tel ＋８１ ３ー１２３４ー５６７８", "phone-number"],
      ["ssn 536–22–8731", "us-ssn"],
      ["mail ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ", "email-address"],
      ["IBAN ＤＥ８９　３７０４　００４４　０５３２　０１３０　００", "iban"],
      ["postcode ＳＷ１Ａ　２ＡＡ", "postal-code"],
      ["ＴＥＬ　０３１２３４５６７８", "phone-number"],
    ]) {
      expect({
        text,
        found: findSensitiveValues(text!).some((match: TextMatch): boolean => {
          return match.dataTypeId === dataTypeId;
        }),
      }).toEqual({ text, found: true });
    }

    for (const detector of BUILT_IN_DETECTORS) {
      if (detector.readsFullwidthForms) {
        expect({
          dataTypeId: detector.dataTypeId,
          letters: detector.readsFullwidthLetters,
        }).toEqual({ dataTypeId: detector.dataTypeId, letters: true });
      }
    }

    // A street address is words, read in a URL as a form writes them.
    expect(
      getBuiltInDetectorsOf("postal-address").every(
        (detector: DataTypeDetector): boolean => {
          return Boolean(detector.readsPlusAsSpace);
        },
      ),
    ).toBe(true);
  });

  /*
   * #11112: Scrub It's metric rule for a phone or a Social Security number
   * matches the type's Pattern Type, as its rule for the three types before
   * them does, and a rule made with the frozen pattern before is moved to
   * it when OneUptime is upgraded.
   */
  it("says which types Scrub It's metric rule matches by Pattern Type, as the code maps them, and that rules made before are moved", () => {
    const row: string = lineOf(
      TELEMETRY,
      "| Any data type in a metric's attribute |",
    );
    const item: string = lineOf(TELEMETRY, "- **A metric's attribute.**");

    expect(Array.from(METRIC_PATTERN_TYPE_OF_DATA_TYPE.keys()).sort()).toEqual([
      "credit-card-number",
      "email-address",
      "geolocation",
      "ip-address",
      "phone-number",
      "postal-code",
      "us-ssn",
    ]);
    expect(row).toContain(
      "For an IP address, an email address, a card number, a phone number, a US Social Security number, a postal code or a precise location, its filter is **Matches Pattern Type** of that type",
    );
    expect(row).toContain(
      "where no pattern finds the data type, or some of the finding's values were found only beside their words, the rule replaces every value of the attribute",
    );
    expect(item).toContain(
      "A rule **Scrub It** made for an IP address, an email address, a card number, a phone number, a US Social Security number, a postal code or a precise location before its filter was **Matches Pattern Type** is moved to that filter when you upgrade",
    );

    // A type found by its words or its key, beside them: every value under the key (#11502).
    expect(
      buildMetricScrubFilters("us-itin", "tax.ref", {
        isFoundByContext: true,
        isFoundByModel: false,
      }),
    ).toEqual([]);
    expect(
      buildMetricScrubFilters("us-itin", "tax.ref", {
        isFoundByContext: false,
        isFoundByModel: false,
      }),
    ).toHaveLength(1);

    const migrations: string = source(
      "App/FeatureSet/Workers/DataMigrations/Index.ts",
    );

    for (const migration of [
      "MetricScrubRulesMatchTheirPatternType",
      "MetricScrubRulesOfPhoneAndSsnMatchTheirPatternType",
      "ScrubRulesOfPostalCodesAndCoordinatesUseTheirPatternType",
    ]) {
      expect(migrations).toContain(`new ${migration}()`);
    }
  });

  /*
   * #11502: a Custom Regex of a type's patterns is made of its detectors
   * that need no word, so it keeps a value found only beside the words
   * that name its type or under a key that names it: it covers a finding
   * only when those patterns found every value of it, and Scrub It makes
   * the rule that names the attribute where they did not.
   */
  it("says a Custom Regex of a type's patterns covers only a finding they found every value of, and what Scrub It makes instead", () => {
    const row: string = lineOf(
      TELEMETRY,
      "| Any other data type a pattern finds on its own, such as a GitHub token |",
    );
    const item: string = lineOf(
      TELEMETRY,
      "- **Your own custom patterns otherwise never count.**",
    );
    const custom: CoveringScrubRule = {
      id: "11502",
      name: "ITINs",
      signal: "log",
      patternType: "custom",
      customRegex: buildScrubPatternForDataType("us-itin")!,
      fieldsToScrub: "both",
    };
    const covers: (
      foundBy: Pick<
        TelemetryFindingReference,
        "isFoundByContext" | "isFoundByModel"
      >,
      dataTypeId?: string,
    ) => boolean = (
      foundBy: Pick<
        TelemetryFindingReference,
        "isFoundByContext" | "isFoundByModel"
      >,
      dataTypeId: string = "us-itin",
    ): boolean => {
      return (
        findCoveringScrubRule(
          {
            rules: [
              dataTypeId === "us-itin"
                ? custom
                : {
                    ...custom,
                    customRegex: buildScrubPatternForDataType(dataTypeId)!,
                  },
            ],
          },
          {
            kind: DataStoreKind.TelemetryLogs,
            dataTypeId,
            location: "body",
            ...foundBy,
          },
        ) !== null
      );
    };

    expect(row).toContain(
      "Where some of the finding's values were found only beside the words that name its type, or under a key that names it, such as nine digits beside ITIN, those patterns keep them: the rule that names the attribute is made instead",
    );
    expect(item).toContain(
      "and only when that pattern found every value of the finding: one with values found only beside the words that name its type, or under a key that names it, such as nine digits beside ITIN or a `123` under `cvv`, or by the names-and-addresses model, holds values the pattern keeps.",
    );
    // Its patterns found every value: covered.
    expect(covers({ isFoundByContext: false, isFoundByModel: false })).toBe(
      true,
    );
    // Beside its word, or by the model: not.
    expect(covers({ isFoundByContext: true, isFoundByModel: false })).toBe(
      false,
    );
    expect(covers({ isFoundByContext: false, isFoundByModel: true })).toBe(
      false,
    );
    // Found before OneUptime kept how: as found so, where its type can be.
    expect(item).toContain(
      "A finding found before OneUptime kept how it was found counts as found so, where its type can be, until its next scan.",
    );
    expect(covers({ isFoundByContext: null })).toBe(false);
    expect(covers({ isFoundByContext: null }, "iban")).toBe(true);
    // The pattern keeps them: nine digits beside ITIN, and a 123 under cvv.
    expect(
      findSensitiveValues("ITIN 912701234").map((match: TextMatch) => {
        return [match.dataTypeId, match.fromContext === true];
      }),
    ).toEqual([["us-itin", true]]);
    expect(
      classifyField("payment.cvv", ["123", "456"]).find(
        (classification: FieldClassification): boolean => {
          return classification.dataTypeId === "card-verification-code";
        },
      )?.foundByContext,
    ).toBe(true);
    // And a rule Scrub It made for a postal code or a precise location is moved.
    expect(item).toContain(
      "A **Custom Regex** rule **Scrub It** made for a postal code or a precise location is moved to the **Postal Code** or **Coordinates** pattern type when you upgrade",
    );
  });

  /*
   * #11493, #11496: a national phone number counts beside the word that
   * names it, in one run or in its country's groups, and call, cell and
   * contact name one only in a phrase or before its trunk prefix.
   */
  it("finds a national number in its groups beside its word, and no Unix time after call, as the Context step says", () => {
    const paragraph: string = lineOf(DATA_TYPES, "3. **Context.**");
    const phonesIn: (text: string) => Array<string> = (
      text: string,
    ): Array<string> => {
      return findSensitiveValues(text)
        .filter((match: TextMatch): boolean => {
          return match.dataTypeId === "phone-number";
        })
        .map((match: TextMatch): string => {
          return text.slice(match.start, match.end);
        });
    };

    expect(paragraph).toContain(
      "A national phone number does too, in one run or in the groups its country writes, such as `tel 03-1234-5678` or `phone 020 3123 4567`.",
    );
    expect(phonesIn("tel 03-1234-5678")).toEqual(["03-1234-5678"]);
    expect(phonesIn("phone 020 3123 4567")).toEqual(["020 3123 4567"]);
    // Beside no word that names it, the same groups are no phone number.
    expect(phonesIn("order 03-1234-5678")).toEqual([]);
    expect(paragraph).toContain(
      "Call, cell and contact name one only in a phrase such as call me on, cell number or contact number, or before a number with its trunk prefix, so a Unix time after call, such as `call 1732752000`, is not one.",
    );
    expect(phonesIn("call 1732752000")).toEqual([]);
    expect(phonesIn("call me on 612345678")).toEqual(["612345678"]);
    expect(phonesIn("contact number: 612345678")).toEqual(["612345678"]);
    expect(phonesIn("call 02031234567")).toEqual(["02031234567"]);
  });

  /*
   * #11502: Drop This Metric's filter is the type's pattern on the name,
   * which tells no metric apart whose name holds the type only beside its
   * words: such a finding cannot be dropped.
   */
  it("says a finding found only beside its type's words cannot be dropped, as the code refuses it", () => {
    expect(section(english(TELEMETRY), "## Drop This Metric")).toContain(
      "so a type no pattern can find, such as a person's name, or a finding found only beside the words that name its type, cannot be dropped, and the dialog says why.",
    );
    expect(
      getMetricDropUnavailableReason({
        kind: DataStoreKind.TelemetryMetrics,
        location: "name",
        dataTypeId: "us-itin",
        serviceId: ObjectID.generate(),
        isFoundByContext: true,
        isFoundByModel: false,
      }),
    ).toBe(DataSecurityDropMetricUnavailableReason.NoPattern);
    expect(
      getMetricDropUnavailableReason({
        kind: DataStoreKind.TelemetryMetrics,
        location: "name",
        dataTypeId: "us-itin",
        serviceId: ObjectID.generate(),
        isFoundByContext: false,
        isFoundByModel: false,
      }),
    ).toBeNull();
  });

  it("finds a person's name under a URL's query parameter named for one, High, and leaves one named name to the model (#11034)", () => {
    const paragraph: string = lineOf(
      DATA_TYPES,
      "Some data types cannot be told by their values:",
    );
    const url: string = "/contacts?full_name=Jos%C3%A9%20Garc%C3%ADa";
    const [name] = findSensitiveValues(url).filter(
      (match: TextMatch): boolean => {
        return match.dataTypeId === "person-name";
      },
    );

    expect(paragraph).toContain(`\`${url}\``);
    expect(paragraph).toContain(
      "A parameter named only `name` is left to the model.",
    );
    expect(url.slice(name!.start, name!.end)).toBe("Jos%C3%A9%20Garc%C3%ADa");
    expect(name!.normalized).toBe("José García");
    expect(name!.confidence).toBe(DataConfidence.High);
    expect(
      findSensitiveValues("/contacts?name=Jos%C3%A9%20Garc%C3%ADa").filter(
        (match: TextMatch): boolean => {
          return match.dataTypeId === "person-name";
        },
      ),
    ).toEqual([]);
  });

  it("hands the model a URL as a URL reads, its escapes read and a + between letters a space (#11034)", () => {
    const bullet: string = lineOf(DATA_TYPES, "- **What it reads.**");

    expect(bullet).toContain("`/profile?name=Jos%C3%A9%20Garc%C3%ADa`");
    expect(readableForModel("/profile?name=Jos%C3%A9%20Garc%C3%ADa")).toBe(
      "/profile?name=José García",
    );
    expect(readableForModel("full_name=Lars+Eriksson")).toBe(
      "full_name=Lars Eriksson",
    );
  });

  it("masks every word that is not one code writes log lines with, however many records share it, as the page's examples (#11098, #11204)", () => {
    const bullet: string = lineOf(TELEMETRY, "- **A log line**:");

    expect(bullet).toContain(
      "`Payment declined for Maria Gonzalez` is `Payment declined for <value>`",
    );
    expect(maskUnprovenWords("Payment declined for Maria Gonzalez")).toBe(
      "Payment declined for <value>",
    );
    // Read from every record of the line: the records aligned, then masked, as a leak's places are.
    expect(bullet).toContain(
      "`Ticket assigned to jdoe`, read from every record of the line, is `Ticket assigned to <value>`",
    );
    const reads: Array<string> = [
      "Ticket assigned to jdoe",
      "Ticket assigned to jdoe",
      "Ticket assigned to jdoe",
    ];
    const aligned: Map<string, string> = alignTelemetryLeakTemplates(reads);

    for (const read of reads) {
      expect(maskUnprovenWords(aligned.get(read) || read)).toBe(
        "Ticket assigned to <value>",
      );
    }

    // The AI page says the same of what Fix leaks in the code is handed (#11204).
    expect(english(AI)).toContain(
      "each word that isn't one code writes log lines with as `<value>`, however many records share it",
    );
    // Aligned reads of one line, a value they share: masked as one read's would be.
    const differing: Map<string, string> = alignTelemetryLeakTemplates([
      "Ticket assigned to jdoe with priority urgent",
      "Ticket assigned to jdoe with priority low",
    ]);

    expect(
      maskUnprovenWords(
        differing.get("Ticket assigned to jdoe with priority urgent") || "",
      ),
    ).toBe("Ticket assigned to <value> with priority <value>");
    /*
     * A line in another language keeps the code's words of it (#11339):
     * German's, and Japanese's, written together, around the name.
     */
    expect(bullet).toContain(
      "`Zahlung für Maria Gonzalez abgelehnt` is `Zahlung für <value> abgelehnt`",
    );
    expect(maskUnprovenWords("Zahlung für Maria Gonzalez abgelehnt")).toBe(
      "Zahlung für <value> abgelehnt",
    );
    expect(bullet).toContain(
      "`田中さんの注文が失敗しました`, its words written together, is `<value>の注文が失敗しました`",
    );
    expect(maskUnprovenWords("田中さんの注文が失敗しました")).toBe(
      "<value>の注文が失敗しました",
    );
    expect(bullet).toContain(
      "A line written in German, French, Spanish, Portuguese, Italian, Dutch or Japanese keeps the code's words of that language too",
    );
    // A language no vocabulary holds: nothing of it is kept, so there is no template.
    expect(bullet).toContain(
      "A line in another language keeps none of its words",
    );
    expect(maskUnprovenWords("결제 거부: 김민준")).toBe("");

    // The page's other example keeps every word: each is the code's.
    expect(bullet).toContain("`User <Email address> signed up`");
    expect(maskUnprovenWords("User <Email address> signed up")).toBe(
      "User <Email address> signed up",
    );
  });
});

describe.each(TRANSLATED_LANGUAGES)(
  "the %s Data Security pages",
  (lang: string) => {
    describe.each(PAGES)("%s", (page: string) => {
      const englishPage: string = english(page);
      const exists: boolean = hasPage(lang, page);
      const translated: string = exists ? readPage(lang, page) : "";

      it("is translated, with a title of its own", () => {
        expect({ lang, page, exists }).toEqual({ lang, page, exists: true });
        expect(translated).not.toEqual(englishPage);
        expect(translated.split("\n")[0]).toMatch(/^# \S/);
      });

      it("keeps every table, row for row, and every list item", () => {
        expect(tableShape(translated)).toEqual(tableShape(englishPage));
        expect(listItemCount(translated)).toBe(listItemCount(englishPage));
      });

      it("keeps every code sample, and every piece of inline code", () => {
        expect(
          scanMarkdown(translated)
            .fences.filter((fence: { lang: string }): boolean => {
              return fence.lang !== "mermaid";
            })
            .map(comparableFence),
        ).toEqual(
          scanMarkdown(englishPage)
            .fences.filter((fence: { lang: string }): boolean => {
              return fence.lang !== "mermaid";
            })
            .map(comparableFence),
        );
        expect(inlineCode(translated)).toEqual(inlineCode(englishPage));
      });

      it("writes its cards with an ASCII ': ' after the link, to the English cards' pages", () => {
        const cards: Array<string> = cardLines(translated);

        expect(cards.length).toBe(cardLines(englishPage).length);

        for (const line of cards) {
          expect({ line, ascii: CARD_LINE.test(line) }).toEqual({
            line,
            ascii: true,
          });
        }

        expect(cardTargets(cards)).toEqual(cardTargets(cardLines(englishPage)));
      });

      it("draws every bold and italic span, with no asterisks or underscores left on the page", async () => {
        expect(await strayMarkers(translated, lang)).toEqual([]);
      });
    });

    it("keeps every data type and every check in the rows the English gives them", () => {
      for (const page of [DATA_TYPES, CHECKS]) {
        const idsOf: (markdown: string) => Array<Array<string>> = (
          markdown: string,
        ): Array<Array<string>> => {
          return tables(markdown).map((table: Array<Array<string>>) => {
            return table.slice(1).map((row: Array<string>): string => {
              return (
                row
                  .map((cell: string): string => {
                    return cell.match(INLINE_ID)?.[1] || "";
                  })
                  .find((id: string): boolean => {
                    return id.length > 0;
                  }) || ""
              );
            });
          });
        };

        expect({
          page,
          ids: idsOf(hasPage(lang, page) ? readPage(lang, page) : ""),
        }).toEqual({
          page,
          ids: idsOf(english(page)),
        });
      }
    });
  },
);

/*
 * ISSUES WITH ONE CAUSE, AFTER ITS FOLLOW-UPS (#10738-#10742): what the
 * page says of a group's fix, its proof, its timelines and a reader held to
 * labels is what the code does - its numbers read from the code, its
 * resolutions the ones the page's own table names.
 */
describe("Issues with one cause, after #10738-#10742", () => {
  function groups(): string {
    return section(english(CHECKS), "## Issues with one cause");
  }

  test("a group of more than the code's cap of open issues is not told of its proposal (#10741)", () => {
    const most: number = constant(
      "Common/Server/Utils/AI/DataSecurity/DataSecurityIssueGroupTimelines.ts",
      "MAX_TIMELINE_ISSUES",
    );

    expect(most).toBe(200);
    expect(groups()).toContain(
      `a group of more than ${most} open issues stays quiet`,
    );
    expect(groups()).toContain(
      "A newer proposal that replaces one still waiting tells only the issues the earlier one did not",
    );
    expect(english(AI)).toContain(
      "is on the timeline of each open issue it is for when it is proposed, dismissed or expires",
    );
    // A case's playbook asks a telemetry leak's service fix (#10740 after #10367).
    expect(english(AI)).toContain(
      "A security playbook's **Fix the code with AI** step asks for it on a Data Security case about the service's telemetry",
    );
  });

  test("a group's fix is proven by the resolutions the page's own table names (#10738)", () => {
    const named: Array<string> = rows(
      tables(section(english(CHECKS), "### How it was resolved"))[0],
    ).map((row: Array<string>): string => {
      return row[0] || "";
    });

    for (const resolution of [
      "**Fixed in infrastructure code**",
      "**Fixed from here**",
    ]) {
      expect(named).toContain(resolution);
      expect(groups()).toContain(`resolved as ${resolution}`);
    }

    expect(groups()).toContain(
      "[AI Results](/docs/ai/ai-sre#how-well-oneuptime-ai-is-doing) counts a proven fix among the changes that worked",
    );
  });

  test("the one approval lists each kind's own change, as Fix it from here says it (#10742)", () => {
    expect(groups()).toContain(
      "the change [Fix it from here](#fix-it-from-here) makes for its kind of store",
    );
    expect(groups()).toContain(
      "The changes are listed kind by kind, each with what it changes, what stops working and what it costs",
    );
  });

  test("a reader held to labels sees groups cut down to their stores, and asks for no fix (#10739)", () => {
    expect(groups()).not.toContain(
      "Only people who read Data Security issues across the whole project see groups",
    );
    expect(groups()).toContain(
      "sees each group cut down to the stores they may read",
    );
    expect(groups()).toContain(
      "A group of which they may read a single issue is not shown, and that issue stays in their list.",
    );
    expect(groups()).toContain(
      "so it takes a read of Data Security issues across the whole project",
    );
  });
});
