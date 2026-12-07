import {
  ADMIN_DASHBOARD_LABELS,
  DATA_RETENTION,
  DROP_FILTERS_AND_SCRUB_RULES,
  INGESTION_KEYS,
  KEPT_AS_WRITTEN,
  TELEMETRY_ADMIN_PAGES,
  TOPOLOGY,
  TOPOLOGY_READ_ROLES,
  TelemetryAdminDocsPageEntry,
} from "./TelemetryAdminDocsPages";
import { readPage } from "./DocsContentSupport";
import { withoutProductLevels } from "./DocsProductLevels";
import ProductKey from "Common/Types/Product/ProductKey";
import {
  MenuSection,
  PACKAGES_DIR,
  menuSections,
  readCommonSource,
  readDashboardSource,
  sectionByTitle,
  startsCollapsed,
} from "./DocsDashboardMenus";
import { adminDashboardLabel } from "./DocsAdminDashboard";
import { escapeRegExp, navTitle } from "./DocsTranslationChecks";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import LogFilterConfig from "../../../FeatureSet/Dashboard/src/Components/FilterQueryBuilder/LogFilterConfig";
import TraceFilterConfig from "../../../FeatureSet/Dashboard/src/Components/FilterQueryBuilder/TraceFilterConfig";
import { buildFilterQuery } from "../../../FeatureSet/Dashboard/src/Components/FilterQueryBuilder/FilterQueryParser";
import { FilterFieldDefinition } from "../../../FeatureSet/Dashboard/src/Components/FilterQueryBuilder/Types";
import {
  SERVICE_STATUS_LABELS,
  ServiceMapEntry,
  ServiceMapModel,
  ServiceMapStatus,
  buildServiceMapModel,
} from "../../../FeatureSet/Dashboard/src/Components/Topology/ServiceMapViewModel";
import {
  TopologyEntity,
  TopologyRelationship,
} from "../../../FeatureSet/Dashboard/src/Components/Topology/TopologyData";
import {
  SERVICE_MAP_TOLERATED_ERROR_RATE,
  healthForErrorRate,
} from "../../../FeatureSet/Dashboard/src/Components/Topology/TopologyMeta";
import {
  compileFilter,
  evaluateCompiledFilter,
} from "../../../FeatureSet/Telemetry/Utils/LogFilterEvaluator";
import LogDropFilterService, {
  LoadedLogDropFilter,
} from "../../../FeatureSet/Telemetry/Services/LogDropFilterService";
import LogScrubRuleService from "../../../FeatureSet/Telemetry/Services/LogScrubRuleService";
import ExceptionUtil, {
  ExceptionGroupingContent,
  OccurrenceFingerprints,
} from "../../../FeatureSet/Telemetry/Utils/Exception";
import TraceScrubRuleService from "../../../FeatureSet/Telemetry/Services/TraceScrubRuleService";
import SessionReplayScrubService from "../../../FeatureSet/Telemetry/Services/SessionReplayScrubService";
import { SessionReplayFormFieldNames } from "../../../FeatureSet/Telemetry/Utils/SessionReplayFormFields";
import { compileScrubRule } from "Common/Server/Utils/Telemetry/ScrubEngine/CompiledScrubRule";
import TelemetryIngest, {
  getEffectiveRequestsPerMinuteLimit,
} from "Common/Server/Middleware/TelemetryIngest";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import CacheGenerations from "Common/Server/Infrastructure/CacheGenerations";
import {
  TELEMETRY_CONFIG_TABLES,
  TelemetryConfigKind,
} from "Common/Server/Utils/Telemetry/TelemetryConfigVersions";
import Response from "Common/Server/Utils/Response";
import TelemetryIngestionKeyRateLimiter, {
  TelemetryIngestionKeyLimitOutcome,
} from "Common/Server/Utils/Telemetry/TelemetryIngestionKeyRateLimiter";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE } from "Common/Server/Services/PayAsYouGoBillingService";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import LogDropFilter from "Common/Models/DatabaseModels/LogDropFilter";
import LogScrubRule from "Common/Models/DatabaseModels/LogScrubRule";
import Project from "Common/Models/DatabaseModels/Project";
import TelemetryIngestionKey from "Common/Models/DatabaseModels/TelemetryIngestionKey";
import TraceDropFilter from "Common/Models/DatabaseModels/TraceDropFilter";
import TraceScrubRule from "Common/Models/DatabaseModels/TraceScrubRule";
import {
  TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS,
  TELEMETRY_PRICE_RETENTION_IN_DAYS,
} from "Common/Types/Billing/PayAsYouGoPricing";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import Exception from "Common/Types/Exception/Exception";
import ExceptionCode from "Common/Types/Exception/ExceptionCode";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import LogDropFilterAction from "Common/Types/Log/LogDropFilterAction";
import LogScrubAction from "Common/Types/Log/LogScrubAction";
import LogScrubField from "Common/Types/Log/LogScrubField";
import LogScrubPatternType from "Common/Types/Log/LogScrubPatternType";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import { PermissionHelper } from "Common/Types/PermissionHelper";
import { DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS } from "Common/Types/Rum/SessionReplay";
import EntityRelationshipType from "Common/Types/Telemetry/EntityRelationshipType";
import EntitySource from "Common/Types/Telemetry/EntitySource";
import EntityType from "Common/Types/Telemetry/EntityType";
import {
  MAX_SAMPLE_PERCENTAGE,
  MIN_SAMPLE_PERCENTAGE,
  shouldDropBySampling,
} from "Common/Types/Telemetry/DropFilterSampling";
import {
  checkScrubRuleCustomRegex,
  LOG_SCRUB_RULE_DEFAULTS,
  SCRUB_RULE_REGEX_FLAGS,
  ScrubRegExp,
  TRACE_SCRUB_RULE_DEFAULTS,
} from "Common/Types/Telemetry/ScrubRule";
import { isScrubHashToken } from "Common/Types/Telemetry/ScrubHashTokenFormat";
import { getScrubRuleFingerprint } from "Common/Types/Telemetry/ScrubRuleProof";
import { buildScrubPatternForDataType } from "Common/Server/Utils/DataSecurity/Telemetry/TelemetryScrubCoverage";
import TelemetryIngestionKeyPolicy, {
  DEFAULT_BROWSER_KEY_REQUESTS_PER_MINUTE,
  DEFAULT_MOBILE_KEY_REQUESTS_PER_MINUTE,
} from "Common/Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestionKeyType from "Common/Types/Telemetry/TelemetryIngestionKeyType";
import { TELEMETRY_USAGE_DEFAULT_RETENTION_IN_DAYS } from "Common/Types/Telemetry/TelemetryUsage";
import {
  AI_HISTORY_RETENTION,
  CLOUD_AI_HISTORY_RETENTION_IN_DAYS,
  NOTIFICATION_LOG_RETENTION,
  RUN_LOG_RETENTION,
} from "Common/Types/Retention/LogRetention";
import {
  CLOUD_FULL_CHECK_RETENTION_IN_DAYS,
  FULL_CHECK_RETENTION,
} from "Common/Types/Retention/StoredCheckRetention";
import {
  LONGEST_SLO_WINDOW_IN_DAYS,
  MONITOR_STATUS_HISTORY_RETENTION,
} from "Common/Types/Retention/MonitorStatusHistoryRetention";
import { KEPT_STATUS_HISTORY_DAYS } from "Common/Types/StateTimeline/RowsKeptOnDelete";
import { LLM_LOG_CLOUD_RETENTION_IN_DAYS } from "Common/Server/Services/LlmLogService";
import TelemetryIngestSurface, {
  BROWSER_ALLOWED_INGEST_SURFACES,
  IDENTITY_REGISTRATION_SURFACES,
  MOBILE_ALLOWED_INGEST_SURFACES,
} from "Common/Types/Telemetry/TelemetryIngestSurface";
import TelemetryRetentionConfig, {
  HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS,
  resolveTelemetryRetentionInDays,
} from "Common/Types/Telemetry/TelemetryRetentionConfig";
import { SpanStatus } from "Common/Models/AnalyticsModels/Span";
import LogSeverity from "Common/Types/Log/LogSeverity";
import TimeRange from "Common/Types/Time/TimeRange";
import TraceScrubField from "Common/Types/Trace/TraceScrubField";
import TraceScrubPatternType from "Common/Types/Trace/TraceScrubPatternType";
import OriginAllowList from "Common/Utils/Telemetry/OriginAllowList";
import {
  SCRUB_MAX_NESTED_VALUES_PER_RECORD,
  SCRUB_MAX_VALUE_DEPTH,
} from "Common/Utils/Telemetry/ScrubNestedValues";
import { MAX_JSON_TEXTS_INSIDE_STRINGS } from "Common/Utils/Telemetry/ScrubJsonText";
import SyslogAttribute from "Common/Types/Syslog/SyslogAttribute";
import {
  ParsedSyslogMessage,
  parseSyslogMessage,
  syslogStructuredDataAttributeKey,
} from "Common/Utils/Syslog/SyslogMessageParser";
import SyslogRawCopies from "Common/Utils/Syslog/SyslogRawCopies";
import TelemetryUtil from "Common/Server/Utils/Telemetry/Telemetry";
/*
 * `jest` deliberately NOT imported from @jest/globals: the `jest.Mock`
 * type below must resolve to the same @types/jest global namespace as the
 * jest.fn()/jest.mock() calls (the StatusPageCertsJobs pattern).
 */
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import crypto from "crypto";
import fs from "fs";
import path from "path";

/*
 * Docs overhaul task 38 added four pages the docs never had: Ingestion Keys,
 * Topology, Drop Filters & Scrub Rules and Data Retention. Between them they
 * name a great deal of the product - how a request's key is checked and what
 * each refusal says, what a Browser key may do, every menu, card, button and
 * default of the key, filter, rule and retention pages, the order telemetry
 * goes through as it arrives, what the service map's statuses mean, and
 * which setting decides how long a record is kept.
 *
 * Markdown is not compiled, so nothing else notices when the product moves
 * on. These hold the English pages to the source: the ingest guard is run
 * (its key resolver, responder and rate limiter mocked) on the requests the
 * Troubleshooting table names, the filter evaluator, the drop and scrub
 * engines, the retention resolver and the service map's model are run on
 * the pages' own examples, Common's models and types are imported, and the
 * Dashboard's pages and the ingest services are read as text (an App test
 * must not import the Dashboard's React components). A renamed label, a
 * changed default or a new rule fails here until the English pages follow -
 * and TelemetryAdminDocsTranslations then carries the change into every
 * language.
 *
 * The retention override cards are drawn by the Enterprise Edition (ee/):
 * that half runs where ee/ is checked out, which is the Enterprise Edition
 * Test workflow (.github/workflows/test.ee.yaml).
 */

/*
 * The ingest guard's three collaborators, mocked at the module boundary so
 * a key of any shape can be put in front of the real guard without a
 * database or Redis. The limiter keeps its real outcome enum: the guard
 * compares against it by value.
 */
jest.mock("Common/Server/Services/TelemetryIngestionKeyService", () => {
  return {
    __esModule: true,
    default: {
      getPolicyFromSecretKey: jest.fn(),
      getProjectIdFromSecretKey: jest.fn(),
      markUsed: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendErrorResponse: jest.fn(),
    },
  };
});

jest.mock(
  "Common/Server/Utils/Telemetry/TelemetryIngestionKeyRateLimiter",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "Common/Server/Utils/Telemetry/TelemetryIngestionKeyRateLimiter",
    ) as Record<string, unknown>;

    return {
      __esModule: true,
      ...actual,
      default: {
        consume: jest.fn(),
      },
    };
  },
);

type MockFn = jest.Mock;

const REPO_DIR: string = path.resolve(PACKAGES_DIR, "..");
const EE_DIR: string = path.join(REPO_DIR, "ee");

const HEADING_LEVEL: RegExp = /^(#+) /;
const BOLD: RegExp = /\*\*([^*\n]+?)\*\*/g;
const INLINE_CODE: RegExp = /`([^`\n]+)`/g;
const TITLE_PROPERTY: RegExp = /title: "([^"]+)"/g;
const LABEL_PROPERTY: RegExp = /label: "([^"]+)"/g;
const NAVBAR_CATEGORY: RegExp = /category: (\w+)Category/;
const RESOURCE_NAME_PROP: RegExp = /resourceName="([^"]+)"/;
const FENCED_TEXT: RegExp = /```text\n([\s\S]*?)\n```/g;
const QUOTED: RegExp = /"([^"]+)"/g;
// A resource's own Topology page, as ResourceTopologyLinks names it.
const RESOURCE_TOPOLOGY_PAGE: RegExp = /page: PageMap\.([A-Z_]+_TOPOLOGY),/g;
// The button on the master map that leads back to a resource's own map.
const RESOURCE_TOPOLOGY_LINK_TEXT: RegExp =
  /linkText: translationKey\("([^"]+)"\)/g;

function english(page: string): string {
  return readPage("en", page);
}

// A file of any package, as text.
function readPackageFile(relative: string): string {
  return fs.readFileSync(path.join(PACKAGES_DIR, relative), "utf8");
}

/*
 * The text of the section under `heading` ("## X"), up to the next heading of
 * its level or above. A heading the page lacks fails, naming it.
 */
function section(markdown: string, heading: string): string {
  const start: number = markdown.indexOf(`\n${heading}\n`);

  expect({ heading: heading, found: start >= 0 }).toEqual({
    heading: heading,
    found: true,
  });

  const level: number = (heading.match(HEADING_LEVEL)?.[1] || "#").length;
  const rest: string = markdown.slice(start + heading.length + 2);
  const end: number = rest.search(new RegExp(`\\n#{1,${level}} `));

  return end === -1 ? rest : rest.slice(0, end);
}

// The cells of a markdown table row, trimmed, without the empty outer ones.
function tableCells(row: string): Array<string> {
  return row
    .split("|")
    .slice(1, -1)
    .map((cell: string): string => {
      return cell.trim();
    });
}

/*
 * The body rows of the first table in a piece of markdown whose header row
 * starts with `firstHeader` ("" for a table whose first header cell is
 * empty), as cells.
 */
function tableRows(
  markdown: string,
  firstHeader: string,
): Array<Array<string>> {
  const lines: Array<string> = markdown.split("\n");
  const headerStart: string = firstHeader ? `| ${firstHeader} |` : "| |";
  const start: number = lines.findIndex((line: string): boolean => {
    return line.startsWith(headerStart);
  });

  expect({ firstHeader, found: start >= 0 }).toEqual({
    firstHeader,
    found: true,
  });

  const rows: Array<Array<string>> = [];

  for (const line of lines.slice(start + 2)) {
    if (!line.startsWith("|")) {
      break;
    }

    rows.push(tableCells(line));
  }

  return rows;
}

function unbold(text: string): string {
  return text.split("**").join("");
}

// Every **bold** name in a piece of text, in order.
function boldNames(text: string): Array<string> {
  return Array.from(text.matchAll(BOLD)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

// Every `inline code` span in a piece of text, in order.
function inlineCodes(text: string): Array<string> {
  return Array.from(text.matchAll(INLINE_CODE)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

// The list item a page writes under a bold lead, which must be there.
function listItemOf(markdown: string, lead: string): string {
  const item: string | undefined = markdown
    .split("\n")
    .find((line: string): boolean => {
      return line.startsWith(`- **${lead}**`);
    });

  expect({ lead, found: item !== undefined }).toEqual({ lead, found: true });

  return item as string;
}

// Every capture of a pattern in a piece of source, in order.
function allMatches(source: string, pattern: RegExp): Array<string> {
  return Array.from(source.matchAll(pattern)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

// The source between two markers, both of which must be there.
function between(source: string, from: string, to: string): string {
  const start: number = source.indexOf(from);

  expect({ from, found: start >= 0 }).toEqual({ from, found: true });

  const end: number = source.indexOf(to, start + from.length);

  expect({ to, found: end >= 0 }).toEqual({ to, found: true });

  return source.slice(start, end);
}

// The number a `const NAME: number = <expression>;` declaration holds.
function numberConstant(source: string, name: string): number {
  const match: RegExpExecArray | null = new RegExp(
    `const ${escapeRegExp(name)}: number =\\s*([\\d_ *]+);`,
  ).exec(source);

  expect({ name, declared: match !== null }).toEqual({
    name,
    declared: true,
  });

  return (match?.[1] || "")
    .split("*")
    .map((factor: string): number => {
      return Number(factor.split("_").join("").trim());
    })
    .reduce((product: number, factor: number): number => {
      return product * factor;
    }, 1);
}

// The distinct titles of a set of permissions, in the order first granted.
function permissionTitles(permissions: Array<Permission>): Array<string> {
  const titles: Array<string> = [];

  for (const permission of permissions) {
    const title: string = PermissionHelper.getTitle(permission);

    if (!titles.includes(title)) {
      titles.push(title);
    }
  }

  return titles;
}

// A list as a page writes it in prose: "A, B or C".
function writtenList(
  items: ReadonlyArray<string>,
  conjunction: string,
): string {
  if (items.length < 2) {
    return items.join("");
  }

  return `${items.slice(0, -1).join(", ")} ${conjunction} ${items[items.length - 1]}`;
}

// The Dashboard's English locale, flat keys and the nested navbar.
const DASHBOARD_ENGLISH: Record<string, unknown> = JSON.parse(
  readDashboardSource("Locales/en.json"),
) as Record<string, unknown>;

function navbarValue(group: string, key: string): string {
  const navbar: Record<string, Record<string, string>> = DASHBOARD_ENGLISH[
    "navbar"
  ] as Record<string, Record<string, string>>;

  return navbar[group]?.[key] || "";
}

// The Products menu category a navbar item is listed under.
function productsMenuCategory(itemKey: string): string {
  const items: string = readDashboardSource("Utils/NavigationItems.tsx");
  const start: number = items.indexOf(`t("navbar.items.${itemKey}"`);

  expect({ itemKey, listed: start >= 0 }).toEqual({ itemKey, listed: true });

  const entry: string = items.slice(start, items.indexOf("},", start));
  const category: RegExpExecArray | null = NAVBAR_CATEGORY.exec(entry);

  return category?.[1] || "";
}

const SETTINGS_MENU: string = readDashboardSource(
  "Pages/Settings/SideMenu.tsx",
);

/*
 * ---------------------------------------------------------------------
 * The ingest guard, run for real on a key of any shape
 * ---------------------------------------------------------------------
 */

const PROJECT_ID: string = "5d3b0f1a-0000-4000-8000-000000000001";
const INGESTION_KEY_ID: string = "5d3b0f1a-0000-4000-8000-000000000002";
const SECRET: string = "documented-secret-ingestion-key";
const ALLOWED_ORIGIN: string = "https://app.example.com";

function policy(
  overrides: Partial<TelemetryIngestionKeyPolicy>,
): TelemetryIngestionKeyPolicy {
  return {
    ingestionKeyId: new ObjectID(INGESTION_KEY_ID),
    projectId: new ObjectID(PROJECT_ID),
    keyType: TelemetryIngestionKeyType.Server,
    allowedOrigins: [],
    pinnedServiceName: null,
    isEnabled: true,
    expiresAt: null,
    requestsPerMinuteLimit: null,
    ...overrides,
  };
}

function browserPolicy(
  overrides: Partial<TelemetryIngestionKeyPolicy>,
): TelemetryIngestionKeyPolicy {
  return policy({
    keyType: TelemetryIngestionKeyType.Browser,
    allowedOrigins: [ALLOWED_ORIGIN],
    ...overrides,
  });
}

// A Mobile key (#6457): pinned, as a Mobile key always is.
function mobilePolicy(
  overrides: Partial<TelemetryIngestionKeyPolicy>,
): TelemetryIngestionKeyPolicy {
  return policy({
    keyType: TelemetryIngestionKeyType.Mobile,
    pinnedServiceName: "storefront-ios",
    ...overrides,
  });
}

interface GuardAnswer {
  // The status the refusal is sent with, or 200 when the request went on.
  status: number;
  message: string;
  retryAfter: string | null;
}

/*
 * What the guard answers a request: the refusal it hands the responder (its
 * exception is the status), or 200 when it calls next().
 */
async function guardAnswer(data: {
  surface: TelemetryIngestSurface;
  headers: Record<string, string>;
  resolvesTo: TelemetryIngestionKeyPolicy | null;
  limited?: boolean;
}): Promise<GuardAnswer> {
  (
    TelemetryIngestionKeyService.getPolicyFromSecretKey as unknown as MockFn
  ).mockResolvedValue(data.resolvesTo as never);
  (
    TelemetryIngestionKeyService.markUsed as unknown as MockFn
  ).mockResolvedValue(undefined as never);
  (
    TelemetryIngestionKeyRateLimiter.consume as unknown as MockFn
  ).mockResolvedValue(
    (data.limited
      ? {
          outcome: TelemetryIngestionKeyLimitOutcome.RateLimited,
          retryAfterSeconds: 7,
          isFirstRejectionInWindow: true,
        }
      : { outcome: TelemetryIngestionKeyLimitOutcome.Allowed }) as never,
  );

  const headers: Record<string, string> = {};
  const setHeader: MockFn = jest.fn(
    (name: unknown, value: unknown): unknown => {
      headers[String(name)] = String(value);
      return undefined;
    },
  );
  const next: MockFn = jest.fn();
  const req: ExpressRequest = {
    headers: data.headers,
    id: "docs-request",
  } as unknown as ExpressRequest;
  const res: ExpressResponse = { setHeader } as unknown as ExpressResponse;

  await TelemetryIngest.forSurface(data.surface)(
    req,
    res,
    next as unknown as NextFunction,
  );

  const sent: MockFn = Response.sendErrorResponse as unknown as MockFn;

  if (sent.mock.calls.length === 0) {
    expect(next).toHaveBeenCalled();
    return { status: 200, message: "", retryAfter: null };
  }

  const refusal: Exception = sent.mock.calls[0]?.[2] as Exception;

  return {
    status: refusal.code,
    message: refusal.message,
    retryAfter: headers["Retry-After"] || null,
  };
}

const WITH_KEY: Record<string, string> = { "x-oneuptime-token": SECRET };

/*
 * The page for other tools' protocols, and its Sentry SDKs section: a
 * Browser key carries a browser app's DSN, and the Sends row links there.
 */
const COMPATIBLE_ENDPOINTS: string = "telemetry/compatible-endpoints";
const SENTRY_SDKS_LINK: string = `/docs/${COMPATIBLE_ENDPOINTS}#sentry-sdks`;

describe("Ingestion Keys (telemetry/ingestion-keys)", () => {
  const page: string = english(INGESTION_KEYS);
  const listPage: string = readDashboardSource(
    "Pages/Settings/TelemetryIngestionKeys.tsx",
  );
  const keyPage: string = readDashboardSource(
    "Pages/Settings/TelemetryIngestionKeyView.tsx",
  );
  const createForm: string = readDashboardSource(
    "Components/Telemetry/IngestionKeyForm.ts",
  );
  const keyService: string = readCommonSource(
    "Server/Services/TelemetryIngestionKeyService.ts",
  );
  const ingestGuard: string = readCommonSource(
    "Server/Middleware/TelemetryIngest.ts",
  );

  beforeEach(() => {
    jest.clearAllMocks();
  });

  afterEach(() => {
    jest.clearAllMocks();
  });

  it("opens from Project Settings → Telemetry & APM, a section that starts collapsed", () => {
    const telemetry: MenuSection = sectionByTitle(
      menuSections(SETTINGS_MENU),
      "Telemetry & APM",
    );

    expect(telemetry.items).toEqual([
      "Ingestion Keys",
      "Data Retention",
      "Privacy & Scrubbing",
      "Usage",
    ]);
    expect(startsCollapsed(SETTINGS_MENU, "Telemetry & APM")).toBe(true);
    expect(page).toContain(
      "Go to **Project Settings → Telemetry & APM → Ingestion Keys**. **Telemetry & APM** starts collapsed in the side menu: click it to open it.",
    );
  });

  it("lists keys with the columns the page names, and creates them with Create Ingestion Key", () => {
    const columns: string = between(listPage, "columns={[", "]}\n");

    expect(allMatches(columns, TITLE_PROPERTY)).toEqual([
      "Name",
      "Type",
      "Last Used",
      "Description",
    ]);
    expect(listPage).toContain('singularName="Ingestion Key"');
    expect(listPage).toContain('noValueMessage: "Never",');
    expect(page).toContain(
      "The list shows each key's **Name**, **Type**, **Last Used** and **Description**.",
    );
    expect(page).toContain("Click **Create Ingestion Key**.");
  });

  it("starts a new key as a Server key named after its type, with the steps the page walks", () => {
    expect(createForm).toContain(
      'SERVER_INGESTION_KEY_NAME: string = translationKey("Server key");',
    );
    expect(between(createForm, 'title: "Key Type",', "onChange")).toContain(
      "defaultValue: TelemetryIngestionKeyType.Server,",
    );
    expect(createForm).toContain('{ id: "key", title: "Key" }');
    expect(createForm).toContain('title: "Browser Settings",');
    expect(createForm).toContain('{ id: "billing", title: "Billing" }');

    // The description is folded under Advanced on the first step.
    expect(between(createForm, 'title: "Description",', "},")).toContain(
      "collapsibleSection: advanced,",
    );
    // A Browser key's origins on Browser Settings, its pinned name under Advanced.
    expect(
      between(
        createForm,
        'getAllowedOriginsField({\n            stepId: "browser-settings"',
        "})",
      ),
    ).toContain("showIf: isBrowserIngestionKey");
    expect(
      between(
        createForm,
        'getPinnedServiceNameField({\n            stepId: "browser-settings"',
        "})",
      ),
    ).toContain("collapsibleSection: advanced");

    expect(page).toContain(
      "The dialog starts with the name **Server key** and the **Server** type.",
    );
    expect(page).toContain(
      "A **Browser** key asks for its **Allowed Origins** on the next step, **Browser Settings**, with its **Pinned Service Name** under **Advanced**.",
    );
    expect(page).toContain(
      "The create dialog then ends on a **Billing** step with the pricing.",
    );
  });

  it("opens a new key on its own page, where its secret is", () => {
    expect(listPage).toContain(
      "Navigation.navigate(getIngestionKeyRoute(item));",
    );
    expect(between(keyPage, "secretKey: true,", "isCopyable")).toContain(
      "fieldType: FieldType.HiddenText,",
    );
    expect(
      readCommonSource("UI/Components/HiddenText/HiddenText.tsx"),
    ).toContain('translator.translateText("Click to reveal")');
    expect(page).toContain(
      "The key's own page opens: copy its **Secret Key** and give it to your senders.",
    );
  });

  it("starts every setup guide with Choose an ingestion key", () => {
    const card: string = readDashboardSource(
      "Components/SetupGuide/SetupGuideCard.tsx",
    );
    expect(card).toContain(
      'SETUP_GUIDE_KEY_STEP_TITLE: string = translationKey(\n  "Choose an ingestion key",\n);',
    );
    // Step 1 of every guide, in the reader's language.
    expect(card).toContain("title: translate(SETUP_GUIDE_KEY_STEP_TITLE),");
    expect(page).toContain(
      "Every product's **Setup Guide** starts with **Choose an ingestion key**",
    );
  });

  it("names the roles that manage keys as the model grants them, and none of the Telemetry roles", () => {
    const key: TelemetryIngestionKey = new TelemetryIngestionKey();
    const create: string = PermissionHelper.getTitle(
      Permission.CreateTelemetryIngestionKey,
    );

    expect(permissionTitles(key.createRecordPermissions)).toEqual([
      "Project Owner",
      "Project Admin",
      create,
    ]);

    for (const role of [
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
    ]) {
      expect({
        role,
        reads: key.readRecordPermissions.includes(role),
        creates: key.createRecordPermissions.includes(role),
      }).toEqual({ role, reads: false, creates: false });
    }

    expect(page).toContain(
      `**A role that manages ingestion keys.** Project Owner or Project Admin, or a custom role with the ${create} permission. The Telemetry roles do not include ingestion keys.`,
    );
  });

  it("asks a project on the Free plan of OneUptime Cloud for a payment method before it creates a key", () => {
    expect(between(keyService, "onBeforeCreate(", "onBeforeDelete(")).toContain(
      "await PayAsYouGoBillingService.requirePayAsYouGo(projectId);",
    );
    expect(ExceptionCode.PaymentRequiredException).toBe(402);
    expect(
      PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.startsWith("Add a payment method"),
    ).toBe(true);
    expect(page).toContain(
      "| `402` with `Add a payment method` | On OneUptime Cloud, the project is on the Free plan and has no payment method yet. |",
    );
  });

  it("reads the key from x-oneuptime-token first, then the two older headers, over HTTP and gRPC alike", () => {
    const grpcServer: string = readPackageFile(
      "App/FeatureSet/Telemetry/GrpcServer.ts",
    );

    for (const source of [ingestGuard, grpcServer]) {
      const token: number = source.indexOf('"x-oneuptime-token"');
      const service: number = source.indexOf('"x-oneuptime-service-token"');
      const ingestion: number = source.indexOf('"x-oneuptime-ingestion-key"');

      expect(token).toBeGreaterThan(-1);
      expect(service).toBeGreaterThan(token);
      expect(ingestion).toBeGreaterThan(service);
    }

    expect(page).toContain(
      "OneUptime also reads the key from an `x-oneuptime-ingestion-key` or `x-oneuptime-service-token` header, which some older setups send.",
    );
    expect(page).toContain("x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY");
  });

  it("accepts a Browser key only for traces, logs, metrics, session replays and Sentry events", () => {
    expect(Array.from(BROWSER_ALLOWED_INGEST_SURFACES).sort()).toEqual(
      [
        TelemetryIngestSurface.OtelTraces,
        TelemetryIngestSurface.OtelLogs,
        TelemetryIngestSurface.OtelMetrics,
        TelemetryIngestSurface.SessionReplay,
        // A browser app's Sentry DSN, which is public by design (#7742).
        TelemetryIngestSurface.Sentry,
      ].sort(),
    );

    // Every endpoint the page names as refusing a Browser key does.
    for (const surface of [
      TelemetryIngestSurface.Grpc,
      TelemetryIngestSurface.Mqtt,
      TelemetryIngestSurface.OtelProfiles,
      TelemetryIngestSurface.Pyroscope,
      TelemetryIngestSurface.Syslog,
      TelemetryIngestSurface.Fluent,
      TelemetryIngestSurface.SourceMap,
    ]) {
      expect({
        surface,
        browser: BROWSER_ALLOWED_INGEST_SURFACES.has(surface),
      }).toEqual({ surface, browser: false });
    }

    const rows: Array<Array<string>> = tableRows(
      section(page, "## Server, Browser or Mobile"),
      "",
    );

    expect(
      rows.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual(["For", "Sends", "A secret", "Origins", "Requests per minute"]);
    expect(rows[1]).toEqual([
      "Sends",
      "Every kind of telemetry, to every endpoint",
      `Traces, logs, metrics, session replays and [Sentry events](${SENTRY_SDKS_LINK})`,
      "That app's traces, logs and metrics, over OTLP/HTTP, and its session replays",
    ]);

    /*
     * A Mobile key sends what the Sends row says, and nothing else (#6457):
     * its app's OTLP signals, and that app's session replays (#10540).
     */
    expect([...MOBILE_ALLOWED_INGEST_SURFACES].sort()).toEqual(
      [
        TelemetryIngestSurface.OtelTraces,
        TelemetryIngestSurface.OtelLogs,
        TelemetryIngestSurface.OtelMetrics,
        TelemetryIngestSurface.SessionReplay,
      ].sort(),
    );
    expect(rows[3]).toEqual([
      "Origins",
      "Not checked",
      "Only the listed origins are accepted",
      "A request from a web page is refused",
    ]);
    // The link opens the section that gives a browser app's DSN a Browser key.
    expect(section(english(COMPATIBLE_ENDPOINTS), "## Sentry SDKs")).toContain(
      "A browser app's DSN is public, so use a **Browser** ingestion key there, with your site's origins on it.",
    );
    expect(page).toContain(
      "OneUptime refuses a Browser key everywhere else, such as over gRPC and MQTT, for profiles, syslog, Fluent Bit and Fluentd, and for source map uploads, and a Mobile key anywhere but OTLP traces, logs and metrics over HTTP and its app's session replays.",
    );
  });

  /*
   * What a copy of a Mobile key can and cannot do (#6457), as the guard
   * and the worker hold it: one app, its OTLP signals over HTTP, the
   * Browser key's limit, the kill switch - and, said plainly, made-up data
   * for that app.
   */
  it("says what a Mobile key limits, and what it cannot stop", () => {
    const limits: string = section(page, "## What a Mobile key limits");

    expect(limits).toContain(
      "- **It writes only as one app.** Everything it sends is filed under its **Pinned Service Name** as a mobile RUM application, whatever service or host the sender names.",
    );
    expect(limits).toContain(
      "- **It sends only that app's telemetry.** OTLP traces, logs and metrics over HTTP, and the app's session replays from its React Native recorder, with the key's **Pinned Service Name** as their `appIdentifier`. It is refused over gRPC and MQTT, for another app's session replays, profiles and source maps, on every other endpoint, and from any web page.",
    );
    // Its own app's session replays, and no other app's (#10540).
    expect(
      MOBILE_ALLOWED_INGEST_SURFACES.has(TelemetryIngestSurface.SessionReplay),
    ).toBe(true);
    for (const surface of [
      TelemetryIngestSurface.Grpc,
      TelemetryIngestSurface.Mqtt,
      TelemetryIngestSurface.OtelProfiles,
      TelemetryIngestSurface.SourceMap,
      TelemetryIngestSurface.Sentry,
    ]) {
      expect({
        surface,
        mobile: MOBILE_ALLOWED_INGEST_SURFACES.has(surface),
      }).toEqual({ surface, mobile: false });
    }

    expect(DEFAULT_MOBILE_KEY_REQUESTS_PER_MINUTE).toBe(6000);
    expect(
      getEffectiveRequestsPerMinuteLimit(
        mobilePolicy({}),
        TelemetryIngestSurface.OtelTraces,
      ),
    ).toBe(DEFAULT_MOBILE_KEY_REQUESTS_PER_MINUTE);
    expect(limits).toContain(
      `- **It is rate limited.** ${DEFAULT_MOBILE_KEY_REQUESTS_PER_MINUTE.toLocaleString(
        "en-US",
      )} requests per minute for all copies together, unless you set its **Requests Per Minute Limit**.`,
    );
    expect(limits).toContain(
      "What it cannot stop: someone who has your app can still send made-up traces, logs, metrics and session replays for that one app, up to the key's limit, until you turn the key off or it expires.",
    );
  });

  it("gives a Browser key 6,000 requests a minute by default and a Server key no limit", () => {
    expect(DEFAULT_BROWSER_KEY_REQUESTS_PER_MINUTE).toBe(6000);
    expect(
      getEffectiveRequestsPerMinuteLimit(
        policy({}),
        TelemetryIngestSurface.OtelTraces,
      ),
    ).toBeNull();
    expect(
      getEffectiveRequestsPerMinuteLimit(
        browserPolicy({}),
        TelemetryIngestSurface.OtelTraces,
      ),
    ).toBe(DEFAULT_BROWSER_KEY_REQUESTS_PER_MINUTE);
    // A limit set on a key wins, for a Server key too.
    expect(
      getEffectiveRequestsPerMinuteLimit(
        policy({ requestsPerMinuteLimit: 120 }),
        TelemetryIngestSurface.OtelTraces,
      ),
    ).toBe(120);

    const limit: string =
      DEFAULT_BROWSER_KEY_REQUESTS_PER_MINUTE.toLocaleString("en-US");

    expect(page).toContain(
      `| Requests per minute | No limit, unless you set one | ${limit}, unless you set another limit | ${DEFAULT_MOBILE_KEY_REQUESTS_PER_MINUTE.toLocaleString(
        "en-US",
      )}, unless you set another limit |`,
    );
    expect(page).toContain(
      `A Browser key gets ${limit} when you leave it empty.`,
    );
  });

  it("never changes a key's type once it is created", () => {
    expect(
      new TelemetryIngestionKey().getColumnAccessControlFor("keyType")?.update,
    ).toEqual([]);
    expect(keyService).toContain(
      "The key type cannot be changed after the key is created. Create a new ingestion key instead.",
    );
    expect(page).toContain(
      "The type cannot be changed after the key is created.",
    );
  });

  it("holds an origin to its scheme, host and port, with one leading wildcard and exact app identities", () => {
    // The page's own list is one the form and the server accept.
    const example: Array<string> = JSON.parse(
      between(page, "```json\n", "```").slice("```json\n".length),
    ) as Array<string>;

    expect(example).toEqual([
      "https://app.example.com",
      "https://*.example.com",
      "app://com.example.mobile",
    ]);

    for (const origin of example) {
      expect({
        origin,
        problem: OriginAllowList.validateOriginPattern(origin),
      }).toEqual({ origin, problem: null });
    }

    expect(
      OriginAllowList.matches("https://app.example.com:8443", [
        "https://app.example.com",
      ]),
    ).toBe(false);
    expect(
      OriginAllowList.matches("https://shop.example.com", [
        "https://*.example.com",
      ]),
    ).toBe(true);
    expect(
      OriginAllowList.matches("https://example.com", ["https://*.example.com"]),
    ).toBe(false);
    expect(
      OriginAllowList.validateOriginPattern("app://*.example.com"),
    ).not.toBeNull();
    expect(
      OriginAllowList.matches("http://localhost:3000", [
        "https://app.example.com",
      ]),
    ).toBe(false);

    expect(page).toContain(
      "An origin is a scheme, a host and an optional port: `https://app.example.com` does not cover `https://app.example.com:8443`. One leading `*.` covers every subdomain, but not the bare domain itself.",
    );
  });

  it("keeps at least one origin on a Browser key, and checks it on every request", async () => {
    expect(keyService).toContain(
      "A Browser ingestion key must keep at least one allowed origin.",
    );

    const allowed: GuardAnswer = await guardAnswer({
      surface: TelemetryIngestSurface.OtelTraces,
      headers: { ...WITH_KEY, origin: ALLOWED_ORIGIN },
      resolvesTo: browserPolicy({}),
    });

    expect(allowed.status).toBe(200);
  });

  it("files OTLP/HTTP data under a key's Pinned Service Name, and keeps pinned keys away from agent registration", () => {
    const queue: string = readPackageFile(
      "App/FeatureSet/Telemetry/Services/Queue/TelemetryQueueService.ts",
    );

    expect(queue).toContain("ingestionKeyPolicy?.pinnedServiceName");
    expect(queue).toContain("if (isOtelType && pinnedServiceName) {");
    expect(Array.from(IDENTITY_REGISTRATION_SURFACES).sort()).toEqual(
      [
        TelemetryIngestSurface.KubernetesAgentRunner,
        TelemetryIngestSurface.KubernetesAiAgent,
        TelemetryIngestSurface.ResourceAiAgent,
      ].sort(),
    );
    expect(page).toContain(
      "| **Pinned Service Name** | Files everything the key sends over OTLP/HTTP under this one application, whatever `service.name` the sender set.",
    );
    expect(page).toContain(
      "The Kubernetes agent's Runner and AI agent, and the infrastructure AI agents, do not register with a pinned key: give them an unpinned Server key.",
    );
  });

  it("turns a key off on Access & Limits, resets its secret, and deletes it from its page", () => {
    expect(keyPage).toContain(
      '{ title: "Access & Limits", id: "access-and-limits" }',
    );
    expect(between(keyPage, 'title: "Enabled",', "description:")).toContain(
      'stepId: "access-and-limits",',
    );
    expect(keyPage).toContain('text="Disabled — telemetry refused"');
    expect(keyPage).toContain('title={"Reset Secret Key"}');
    expect(keyPage).toContain("<ModelDelete");
    // The card's edit button and the delete card are drawn with the model's name.
    expect(new TelemetryIngestionKey().singularName).toBe("Ingestion Key");
    expect(
      readCommonSource("UI/Components/ModelDetail/CardModelDetail.tsx"),
    ).toContain('template: "Edit {{itemName}}",');
    expect(
      readCommonSource("UI/Components/ModelDelete/ModelDelete.tsx"),
    ).toContain('template: "Delete {{itemName}}",');

    const rows: Array<Array<string>> = tableRows(
      section(page, "## Rotate, turn off or delete a key"),
      "To",
    );

    expect(
      rows.map((row: Array<string>): string => {
        return row[2] as string;
      }),
    ).toEqual([
      "`422` until you turn it back on",
      "`401` until they send the new secret",
      "`401`",
    ]);
    expect(rows[0]?.[1]).toContain(
      "Click **Edit Ingestion Key**, open **Access & Limits** and turn **Enabled** off.",
    );
  });

  /*
   * Issue #8370: the lookup by secret - the HTTP and gRPC ingest paths - is
   * kept under each key's generation, which an update or a delete renews
   * through Redis, so a change reaches every server within
   * CacheGenerations.SHARED_READ_TTL_MS (a second). While a server cannot
   * reach Redis, its entries are kept for POSITIVE_TTL_MS, a minute.
   */
  it("reaches every server within seconds, a minute while a server cannot reach the cache, and records Last Used At every few minutes", () => {
    expect(CacheGenerations.SHARED_READ_TTL_MS).toBe(1000);
    expect(numberConstant(keyService, "POSITIVE_TTL_MS")).toBe(60 * 1000);
    expect(
      between(
        keyService,
        "public async getPolicyFromSecretKey(",
        "private async readPolicyBySecret(",
      ),
    ).toContain("=== cached.generation");
    expect(
      between(keyService, "protected override async onUpdateSuccess(", "\n  }"),
    ).toContain("await this.forgetKeys(updatedItemIds);");
    expect(
      between(keyService, "protected override async onDeleteSuccess(", "\n  }"),
    ).toContain("await this.forgetKeys(itemIdsBeforeDelete);");
    expect(numberConstant(keyService, "LAST_USED_THROTTLE_MS")).toBe(
      5 * 60 * 1000,
    );
    expect(page).toContain(
      "**Changes reach every server within seconds.** Turning a key off, resetting its secret, or changing its origins, expiry or limit takes effect on every server within a few seconds.",
    );
    expect(page).toContain(
      ":::details Data still arrives after I turned the key off\nEach OneUptime server checks for a change to a key at least once a second, so a change reaches all of them within a few seconds, and requests after that are refused. While a server cannot reach OneUptime's cache, it may go by what it knew of the key for up to a minute.",
    );
    expect(page).not.toContain("within about a minute");
    expect(page).toContain(
      "**Last Used At** is updated every few minutes, not on every request.",
    );
  });

  it("refuses an expiry in the past, so a key cannot be saved already dead", () => {
    expect(keyService).toContain("The expiry date must be in the future.");
    expect(
      between(keyPage, 'title: "Expires At",', "},\n          {"),
    ).toContain("dateShouldBeInTheFuture: true,");
  });

  describe("answers each request the Troubleshooting table names with that status and sentence", () => {
    const rows: Array<Array<string>> = tableRows(
      section(page, "## Troubleshooting"),
      "Answer",
    );

    function row(fragment: string): Array<string> {
      const found: Array<string> | undefined = rows.find(
        (candidate: Array<string>): boolean => {
          return (candidate[0] || "").includes(`\`${fragment}\``);
        },
      );

      expect({ fragment, found: Boolean(found) }).toEqual({
        fragment,
        found: true,
      });

      return found as Array<string>;
    }

    // "`401` with `Missing ingestion token`" to [401, "Missing ingestion token"].
    function statusAndFragment(cells: Array<string>): [number, string] {
      const codes: Array<string> = inlineCodes(cells[0] || "");

      return [Number(codes[0]), codes[1] as string];
    }

    it("lists every refusal the guard and the billing check send, and nothing else", () => {
      expect(rows.map(statusAndFragment)).toEqual([
        [401, "Missing ingestion token"],
        [401, "Invalid ingestion token"],
        [401, "This telemetry ingestion key expired."],
        [402, "Add a payment method"],
        [422, "This telemetry ingestion key has been disabled."],
        [422, "A browser ingestion key cannot be used for"],
        [422, "did not send an Origin header"],
        [422, "A mobile ingestion key cannot be used for"],
        [422, "A mobile ingestion key can send session replays only"],
        [422, "A mobile ingestion key cannot be used from a web page"],
        [422, "is not allowed for this browser ingestion key"],
        [422, "is pinned to a single service"],
        [429, "Too many telemetry requests for this ingestion key"],
      ]);
    });

    it.each([
      {
        fragment: "Missing ingestion token",
        request: {
          surface: TelemetryIngestSurface.OtelTraces,
          headers: {},
          resolvesTo: null,
        },
      },
      {
        fragment: "Invalid ingestion token",
        request: {
          surface: TelemetryIngestSurface.OtelTraces,
          headers: WITH_KEY,
          resolvesTo: null,
        },
      },
      {
        fragment: "This telemetry ingestion key expired.",
        request: {
          surface: TelemetryIngestSurface.OtelTraces,
          headers: WITH_KEY,
          resolvesTo: policy({ expiresAt: new Date(Date.now() - 60 * 1000) }),
        },
      },
      {
        fragment: "This telemetry ingestion key has been disabled.",
        request: {
          surface: TelemetryIngestSurface.OtelTraces,
          headers: WITH_KEY,
          resolvesTo: policy({ isEnabled: false }),
        },
      },
      {
        fragment: "A browser ingestion key cannot be used for",
        request: {
          surface: TelemetryIngestSurface.Syslog,
          headers: { ...WITH_KEY, origin: ALLOWED_ORIGIN },
          resolvesTo: browserPolicy({}),
        },
      },
      {
        fragment: "did not send an Origin header",
        request: {
          surface: TelemetryIngestSurface.OtelLogs,
          headers: WITH_KEY,
          resolvesTo: browserPolicy({}),
        },
      },
      {
        fragment: "A mobile ingestion key cannot be used for",
        request: {
          surface: TelemetryIngestSurface.OtelProfiles,
          headers: WITH_KEY,
          resolvesTo: mobilePolicy({}),
        },
      },
      // A page's recording, sent with a Mobile key (#10540).
      {
        fragment: "A mobile ingestion key can send session replays only",
        request: {
          surface: TelemetryIngestSurface.SessionReplay,
          headers: WITH_KEY,
          resolvesTo: mobilePolicy({}),
        },
      },
      {
        fragment: "A mobile ingestion key cannot be used from a web page",
        request: {
          surface: TelemetryIngestSurface.OtelTraces,
          headers: { ...WITH_KEY, origin: ALLOWED_ORIGIN },
          resolvesTo: mobilePolicy({}),
        },
      },
      {
        fragment: "is not allowed for this browser ingestion key",
        request: {
          surface: TelemetryIngestSurface.OtelMetrics,
          headers: { ...WITH_KEY, origin: "https://elsewhere.example.org" },
          resolvesTo: browserPolicy({}),
        },
      },
      {
        fragment: "is pinned to a single service",
        request: {
          surface: TelemetryIngestSurface.KubernetesAgentRunner,
          headers: WITH_KEY,
          resolvesTo: policy({ pinnedServiceName: "checkout" }),
        },
      },
      {
        fragment: "Too many telemetry requests for this ingestion key",
        request: {
          surface: TelemetryIngestSurface.OtelTraces,
          headers: WITH_KEY,
          resolvesTo: policy({ requestsPerMinuteLimit: 1 }),
          limited: true,
        },
      },
    ])(
      "$fragment",
      async (scenario: {
        fragment: string;
        request: {
          surface: TelemetryIngestSurface;
          headers: Record<string, string>;
          resolvesTo: TelemetryIngestionKeyPolicy | null;
          limited?: boolean;
        };
      }) => {
        const [status] = statusAndFragment(row(scenario.fragment));
        const answer: GuardAnswer = await guardAnswer(scenario.request);

        expect({
          status: answer.status,
          says: answer.message.includes(scenario.fragment),
        }).toEqual({ status, says: true });

        if (status === 429) {
          // Exporters wait as long as the answer says before retrying.
          expect(answer.retryAfter).toBe("7");
        }
      },
    );

    it("names the statuses by the exceptions the guard sends", () => {
      expect(ExceptionCode.NotAuthenticatedException).toBe(401);
      expect(ExceptionCode.NotAuthorizedException).toBe(422);
      expect(ExceptionCode.TooManyRequestsException).toBe(429);
    });
  });
});

describe("Data Retention (telemetry/data-retention)", () => {
  const page: string = english(DATA_RETENTION);
  const settings: string = readDashboardSource(
    "Pages/Settings/TelemetrySettings.tsx",
  );
  const ingest: string = readCommonSource(
    "Server/Services/OpenTelemetryIngestService.ts",
  );

  it("opens from Project Settings → Telemetry & APM → Data Retention", () => {
    expect(
      sectionByTitle(menuSections(SETTINGS_MENU), "Telemetry & APM").items,
    ).toContain("Data Retention");
    expect(page).toContain(
      "Go to **Project Settings → Telemetry & APM → Data Retention**. **Telemetry & APM** starts collapsed in the side menu: click it to open it.",
    );
  });

  it("keeps everything for 15 days until the project's default is changed, on a card of every edition", () => {
    expect(HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS).toBe(15);
    expect(
      new Project().getTableColumnMetadata("defaultTelemetryRetentionInDays")
        .title,
    ).toBe("Default Telemetry Data Retention (Days)");
    expect(
      between(
        readCommonSource("Models/DatabaseModels/Project.ts"),
        'title: "Default Telemetry Data Retention (Days)",',
        "public defaultTelemetryRetentionInDays",
      ),
    ).toContain("default: 15,");

    expect(settings).toContain('title: "Telemetry Data Retention",');
    expect(settings).toContain('editButtonText="Edit Retention Settings"');
    expect(settings).toContain('title: "Default Retention (Days)",');
    expect(
      between(
        settings,
        'title: "Default Retention (Days)",',
        "},\n          },",
      ),
    ).toContain("minValue: 1,");
    expect(
      readCommonSource("UI/Components/ModelDetail/CardModelDetail.tsx"),
    ).toContain("submitButtonText={`Save Changes`}");

    expect(page).toContain("then deletes them: 15 days unless you change it.");
    expect(page).toContain(
      "Click **Edit Retention Settings**, enter the number of days, at least 1, and click **Save Changes**.",
    );
  });

  it("lets the Project Owner and Project Admin change the project's retention", () => {
    const editors: Array<Permission> = new Project().getColumnAccessControlFor(
      "defaultTelemetryRetentionInDays",
    )?.update as Array<Permission>;

    expect(permissionTitles(editors)).toEqual([
      "Project Owner",
      "Project Admin",
    ]);
    expect(page).toContain(
      "**A role that changes the project.** Project Owner or Project Admin change the project's retention.",
    );
  });

  it("reads the six settings in the order the table lists them, the first one set deciding", () => {
    const rows: Array<Array<string>> = tableRows(page, "Order");

    expect(
      rows.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual(["1", "2", "3", "4", "5", "6"]);

    // Every setting set, each to its own number of days: 1 decides first.
    const serviceConfig: TelemetryRetentionConfig = {
      logs: { default: 2, bySeverity: { [LogSeverity.Error]: 1 } },
    };
    const projectConfig: TelemetryRetentionConfig = {
      logs: { default: 5, bySeverity: { [LogSeverity.Error]: 4 } },
    };
    const everything: Parameters<typeof resolveTelemetryRetentionInDays>[0] = {
      pillar: "logs",
      bucketKey: LogSeverity.Error,
      serviceConfig,
      serviceRetentionInDays: 3,
      projectConfig,
      projectRetentionInDays: 6,
    };

    expect(resolveTelemetryRetentionInDays(everything)).toBe(1);

    // Take each one away in turn, and the next one in the table decides.
    expect(
      resolveTelemetryRetentionInDays({
        ...everything,
        serviceConfig: { logs: { default: 2 } },
      }),
    ).toBe(2);
    expect(
      resolveTelemetryRetentionInDays({ ...everything, serviceConfig: null }),
    ).toBe(3);
    expect(
      resolveTelemetryRetentionInDays({
        ...everything,
        serviceConfig: null,
        serviceRetentionInDays: null,
      }),
    ).toBe(4);
    expect(
      resolveTelemetryRetentionInDays({
        ...everything,
        serviceConfig: null,
        serviceRetentionInDays: null,
        projectConfig: { logs: { default: 5 } },
      }),
    ).toBe(5);
    expect(
      resolveTelemetryRetentionInDays({
        ...everything,
        serviceConfig: null,
        serviceRetentionInDays: null,
        projectConfig: null,
      }),
    ).toBe(6);
    // A span status is a bucket of the traces type, as a log severity is of logs.
    expect(
      resolveTelemetryRetentionInDays({
        pillar: "traces",
        bucketKey: SpanStatus.Error,
        projectConfig: { traces: { byStatus: { [SpanStatus.Error]: 90 } } },
        projectRetentionInDays: 15,
      }),
    ).toBe(90);
  });

  it("applies the overrides only where the Enterprise Edition is active, and sells them with the Scale plan", () => {
    expect(
      between(
        ingest,
        "public static applyRetentionOverrideEdition(",
        "public static",
      ),
    ).toContain("EnterpriseFeature.TelemetryRetention");
    expect(
      readDashboardSource("Enterprise/EnterpriseEligibility.ts"),
    ).toContain(
      "TELEMETRY_RETENTION_REQUIRED_PLAN: EnterpriseRequiredPlan =\n  PlanType.Scale;",
    );
    expect(
      new Project().getColumnBillingAccessControl("telemetryRetentionConfig")
        ?.update,
    ).toBe(PlanType.Scale);
    expect(page).toContain(
      "**Settings 1 to 5 are retention overrides.** They are part of the [Enterprise Edition](/docs/self-hosted/enterprise), and of the Scale plan on OneUptime Cloud. Without them, every record is kept for the project's default.",
    );
  });

  it("stamps a record's retention as it arrives, and picks up a change within five minutes", () => {
    expect(numberConstant(ingest, "PROJECT_RETENTION_CACHE_TTL_SECONDS")).toBe(
      5 * 60,
    );
    expect(numberConstant(ingest, "SERVICE_RESOLUTION_CACHE_TTL_SECONDS")).toBe(
      5 * 60,
    );

    const logs: string = readPackageFile(
      "App/FeatureSet/Telemetry/Services/OtelLogsIngestService.ts",
    );

    expect(logs).toContain("retentionDate: retentionDateDb,");
    expect(page).toContain(
      "**A change applies to new telemetry.** A record keeps the date it was stamped with: a shorter retention does not delete it sooner, and a longer one does not keep it longer. New records follow a change within about five minutes.",
    );
  });

  it("keeps an exception as long as the span or log it came from", () => {
    const traces: string = readPackageFile(
      "App/FeatureSet/Telemetry/Services/OtelTracesIngestService.ts",
    );
    const logs: string = readPackageFile(
      "App/FeatureSet/Telemetry/Services/OtelLogsIngestService.ts",
    );

    // A span's exception resolves its retention as the span does.
    const spanRetention: string = between(
      traces,
      "private static finalizeSpanRow(",
      "private static buildExceptionRow(",
    );
    const exceptionRetention: string = between(
      traces,
      "private static buildExceptionRow(",
      "const attributes: JSONObject",
    );

    for (const part of [spanRetention, exceptionRetention]) {
      expect(part).toContain('pillar: "traces",');
    }

    // A log's exception takes the log's own expiry date.
    expect(logs).toContain("retentionDate: data.retentionDateDb,");
    expect(page).toContain(
      "**Exceptions follow what they were found in.** An exception is kept as long as the span or log it came from.",
    );
  });

  /*
   * #10432: security events are kept by the same settings, and what reads
   * them back - detection rules, Run on Past Events, hunts - reads only as
   * far as they go, as the card that sets the default says.
   */
  it("keeps security events the same way, and says what reads them back is held to it", () => {
    const ingest: string = readPackageFile(
      "App/FeatureSet/Telemetry/Services/SecurityEventsIngestService.ts",
    );

    expect(ingest).toContain('pillar: "securityEvents",');
    expect(settings).toContain(
      "How long telemetry is kept when no override applies, security events included: Security Events' rules, Run on Past Events and hunts read back only this far.",
    );
    expect(page).toContain(
      "**Security events are kept the same way.** Detection rules, Run on Past Events and hunts read back only as far as security events are kept, and say so where they would need more: see [Security Events](/docs/telemetry/security-events).",
    );
  });

  it("names the resources whose Settings page has the two retention cards", () => {
    const pages: Array<string> = [
      "Service",
      "Host",
      "Kubernetes",
      "Docker",
      "Podman",
      "DockerSwarm",
      "Proxmox",
      "Ceph",
      "StorageArray",
      "VMware",
      "Database",
      "Serverless",
      // A cloud environment's, in App Platforms: a resource in Cloud has none.
      "AppPlatforms",
      "Rum",
      "IoT",
    ];
    /*
     * Each page draws the cards folded under its More settings: through the
     * shared fold (TelemetryResourceMoreSettings), or - a RUM application -
     * the shell inside a fold of its own.
     */
    const names: Array<string> = pages.map((folder: string): string => {
      const settingsPage: string = readDashboardSource(
        `Pages/${folder}/View/Settings.tsx`,
      );
      const drawnBy: string = settingsPage.includes(
        "<TelemetryResourceMoreSettings",
      )
        ? "<TelemetryResourceMoreSettings"
        : "<TelemetryResourceRetentionSettings";

      expect(settingsPage).toContain(drawnBy);

      return (
        RESOURCE_NAME_PROP.exec(between(settingsPage, drawnBy, "/>"))?.[1] || ""
      );
    });

    expect(names).toEqual([
      "service",
      "host",
      "Kubernetes cluster",
      "Docker host",
      "Podman host",
      "Docker Swarm cluster",
      "Proxmox cluster",
      "Ceph cluster",
      "storage array",
      "vCenter",
      "database",
      "serverless function",
      "cloud environment",
      "RUM application",
      "IoT fleet",
    ]);
    expect(page).toContain(
      "Services, hosts, Kubernetes clusters, Docker and Podman hosts, Docker Swarm, Proxmox and Ceph clusters, storage arrays, vCenters, databases, serverless functions, cloud environments, RUM applications and IoT fleets all have these cards.",
    );
    // And says where they wait: folded under the page's More settings.
    expect(page).toContain(
      "Open the service's or resource's **Settings** page, then **More settings**.",
    );
  });

  it("names the Enterprise Edition's override cards and fields as it draws them, where ee/ is checked out", () => {
    // Core CI runs without ee/: the page is held to it wherever ee/ is present.
    if (!fs.existsSync(EE_DIR)) {
      return;
    }

    const read: (relative: string) => string = (relative: string): string => {
      return fs.readFileSync(
        path.join(EE_DIR, "Dashboard/TelemetryRetention", relative),
        "utf8",
      );
    };
    const projectCard: string = read("ProjectTelemetryRetentionByType.tsx");
    const resourceCards: string = read(
      "TelemetryResourceRetentionSettings.tsx",
    );
    const form: string = read("TelemetryRetentionConfigForm.tsx");
    const notice: string = read("TelemetryRetentionLicenseNotice.tsx");

    expect(projectCard).toContain('title: "Retention by Telemetry Type",');
    expect(projectCard).toContain('editButtonText="Edit Overrides"');
    expect(resourceCards).toContain('title: "Telemetry Data Retention",');
    expect(resourceCards).toContain(
      'title: "Retain Telemetry Data For (Days)",',
    );
    expect(resourceCards).toContain('title: "Retention by Telemetry Type",');

    for (const field of [
      "Logs default (days)",
      "Traces default (days)",
      "Metrics default (days)",
      "Profiles default (days)",
    ]) {
      expect({ field, drawn: form.includes(`"${field}"`) }).toEqual({
        field,
        drawn: true,
      });
      expect(page).toContain(`**${field}**`);
    }

    // One field for each log severity, and one for each of the three span statuses.
    expect(form).toContain("LOG_SEVERITIES.map(");
    expect(
      allMatches(between(form, "SPAN_STATUSES", "];"), LABEL_PROPERTY),
    ).toEqual(["Error", "Ok", "Unset"]);
    expect(page).toContain(
      "| Traces | **Traces default (days)**, and one field for each span status: Error, Ok and Unset |",
    );

    expect(notice).toContain(
      "new telemetry is kept for the project's default retention",
    );
    expect(notice).toContain("Nothing configured here is deleted");
  });

  it("lets a Cloud project below the Scale plan remove an override a trial left set", () => {
    const leftover: string = readDashboardSource(
      "Components/TelemetryResource/RetentionOverrideLeftoverCopy.ts",
    );

    expect(leftover).toContain(
      'removeButton: translationKey("Remove Override"),',
    );
    expect(page).toContain(
      "Its page shows it under the upgrade card, with a **Remove Override** button that works on every plan.",
    );
  });

  it("names the other data's own retention: replays, monitor logs and monitor metrics", () => {
    expect(DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS).toBe(7);

    const admin: string = readPackageFile(
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/Index.tsx",
    );

    expect(admin).toContain("Leave empty for 1 day.");
    expect(admin).toContain("Leave empty for 30 days.");
    expect(admin).toContain(
      `Leave empty for ${TELEMETRY_USAGE_DEFAULT_RETENTION_IN_DAYS} days.`,
    );

    // The limit on resolved incidents and alerts, a card of its own (#6941).
    const limits: string = readPackageFile(
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/ResolvedRecordRetentionLimitsCopy.ts",
    );
    // How long the server keeps its notification and run logs (#12202).
    const logs: string = readPackageFile(
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/LogRetentionCopy.ts",
    );
    // How long the server keeps the check behind a change whole (#12203).
    const fullChecks: string = readPackageFile(
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/FullCheckRetentionCopy.ts",
    );
    // How long the server keeps OneUptime AI's history (#12205).
    const aiHistory: string = readPackageFile(
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/AIHistoryRetentionCopy.ts",
    );
    // How long the server keeps its monitors' status history (#12211).
    const monitorStatusHistory: string = readPackageFile(
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/MonitorStatusHistoryRetentionCopy.ts",
    );

    for (const label of ADMIN_DASHBOARD_LABELS[DATA_RETENTION] || []) {
      expect({
        label,
        isDrawn:
          admin.includes(`title: "${label}",`) ||
          limits.includes(`translationKey("${label}")`) ||
          logs.includes(`translationKey("${label}")`) ||
          fullChecks.includes(`translationKey("${label}")`) ||
          aiHistory.includes(`translationKey("${label}")`) ||
          monitorStatusHistory.includes(`translationKey("${label}")`),
      }).toEqual({ label, isDrawn: true });
      expect(adminDashboardLabel("en", label)).toBe(label);
    }

    // Named as the Dashboard's page, so the page's labels leave it out.
    expect(logs).toContain('translationKey("Notification Logs")');
    expect(page).toContain(
      "On a self-hosted installation, **Notification Logs** in the Admin Dashboard",
    );

    /*
     * The log lengths a server starts at (#12202), and OneUptime Cloud's own
     * windows, which the table states beside them: 3 days for notification
     * logs, 30 for run logs, 90 for data pipeline runs.
     */
    expect(NOTIFICATION_LOG_RETENTION.defaultInDays).toBe(30);
    expect(RUN_LOG_RETENTION.defaultInDays).toBe(90);
    expect(LLM_LOG_CLOUD_RETENTION_IN_DAYS).toBe(30);

    for (const [service, days] of [
      ["EmailLogService", 3],
      ["SmsLogService", 3],
      ["WorkflowLogService", 30],
      ["OnCallDutyPolicyExecutionLogService", 30],
      ["DataPipelineRunService", 90],
    ] as Array<[string, number]>) {
      expect({
        service,
        window: readCommonSource(`Server/Services/${service}.ts`).includes(
          `this.hardDeleteItemsOlderThanInDays("createdAt", ${days});`,
        ),
      }).toEqual({ service, window: true });
    }

    const rows: Array<Array<string>> = tableRows(page, "Data");

    expect(
      rows.map((row: Array<string>): string => {
        return row[1] as string;
      }),
    ).toEqual([
      `${DEFAULT_SESSION_REPLAY_RETENTION_IN_DAYS} days unless changed`,
      "1 day unless changed",
      "30 days unless changed",
      `${TELEMETRY_USAGE_DEFAULT_RETENTION_IN_DAYS} days unless changed`,
      // Every project starts at Never (Types/Retention/ResolvedRecordRetention).
      "Until the project picks a length",
      `${NOTIFICATION_LOG_RETENTION.defaultInDays} days unless changed; 3 days on OneUptime Cloud`,
      `${RUN_LOG_RETENTION.defaultInDays} days unless changed; on OneUptime Cloud, ${LLM_LOG_CLOUD_RETENTION_IN_DAYS} days, and 90 for data pipeline runs`,
      `In full for ${FULL_CHECK_RETENTION.defaultInDays} days unless changed, ${CLOUD_FULL_CHECK_RETENTION_IN_DAYS} days on OneUptime Cloud; then only its summary: status code, response time and the criteria it matched`,
      `${AI_HISTORY_RETENTION.defaultInDays} days unless changed, ${CLOUD_AI_HISTORY_RETENTION_IN_DAYS} days on OneUptime Cloud, counted from the last message of a task or chat; what is still going is kept, and so is a task whose pull request is open or whose merged fix is still being checked in production`,
      // Every one until a length is picked (#12211).
      "Every one unless changed; on OneUptime Cloud, feed items for 3 years",
    ]);
  });

  /*
   * Each monitor's status changes and feed (#12211): kept in full until a
   * server's admin picks a length, on every installation, OneUptime Cloud
   * included. The row says where; the section under the table says what
   * a length deletes, what always stays, and what it changes for uptime
   * and SLOs - each figure the code's.
   */
  it("says how long monitor status history is kept, what always stays, and what a shorter length changes", () => {
    const row: Array<string> | undefined = tableRows(page, "Data").find(
      (cells: Array<string>): boolean => {
        return (cells[0] || "").startsWith("Each monitor's status changes");
      },
    );
    const copy: string = readPackageFile(
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/MonitorStatusHistoryRetentionCopy.ts",
    );
    const card: string = readPackageFile(
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/MonitorStatusHistoryRetentionCard.tsx",
    );
    const feed: string = readCommonSource(
      "Server/Services/MonitorFeedService.ts",
    );
    const timeline: string = readCommonSource(
      "Server/Services/MonitorStatusTimelineService.ts",
    );
    const slos: string = readCommonSource(
      "Server/Services/ServiceLevelObjectiveService.ts",
    );

    expect(row).toEqual([
      "Each monitor's status changes, with the check behind each, and its feed",
      "Every one unless changed; on OneUptime Cloud, feed items for 3 years",
      "On a self-hosted installation, **Status Changes** in the Admin Dashboard",
    ]);

    // Every one: no server starts with a length.
    expect(MONITOR_STATUS_HISTORY_RETENTION.defaultInDays).toBe(0);
    // OneUptime Cloud's own window on the feed: three years.
    expect(feed).toContain(
      'this.hardDeleteItemsOlderThanInDays("createdAt", 3 * 365); // 3 years',
    );

    // The lengths, as the Data Retention page words them.
    expect(MONITOR_STATUS_HISTORY_RETENTION.choicesInDays).toEqual([
      400, 730, 1095, 1825,
    ]);
    expect(page).toContain(
      "until an admin picks a length under **Monitor Status History** in the Admin Dashboard: 400 days, or 2, 3 or 5 years. Then, every day:",
    );

    // Deleted by when a change ended, and the feed by when it was created.
    expect(timeline).toMatch(
      /kind: LogRetentionKind\.MonitorStatusHistory,\s*columnName: "endsAt",/,
    );
    expect(feed).toMatch(
      /kind: LogRetentionKind\.MonitorStatusHistory,\s*columnName: "createdAt",/,
    );
    expect(page).toContain(
      "- Each status change that ended longer ago than that is deleted, with the check behind it, and so is each item of a monitor's feed older than that.",
    );

    // What always stays: the rows every delete by query keeps.
    expect(KEPT_STATUS_HISTORY_DAYS).toBe(90);
    expect(timeline).toContain(
      'StateTimelineRowsKept.forTable("MonitorStatusTimeline")',
    );
    expect(page).toContain(
      `- A monitor's current status, and every change that covers part of the last ${KEPT_STATUS_HISTORY_DAYS} days, always stay, so status pages, monitor overviews and monitor groups never lose a day they show.`,
    );

    // Every length is longer than any SLO looks back.
    expect(LONGEST_SLO_WINDOW_IN_DAYS).toBe(366);
    expect(slos).toContain(`windowDays > ${LONGEST_SLO_WINDOW_IN_DAYS}`);
    expect(
      Math.min(...MONITOR_STATUS_HISTORY_RETENTION.choicesInDays),
    ).toBeGreaterThan(LONGEST_SLO_WINDOW_IN_DAYS);
    expect(page).toContain(
      `- Every length is longer than the ${LONGEST_SLO_WINDOW_IN_DAYS} days an SLO can look back, so an SLO measures the same.`,
    );
    expect(page).toContain(
      "- Uptime over a range that starts before the oldest change kept counts only the time the kept changes cover, and a monitor's status timeline starts at that change.",
    );

    // The labels the page names, on a card OneUptime Cloud draws too.
    expect(copy).toContain('title: translationKey("Monitor Status History"),');
    expect(copy).toContain(
      'statusChangesTitle: translationKey("Status Changes"),',
    );
    expect(card).not.toContain("BILLING_ENABLED");
    expect(card).toContain(
      "MonitorStatusHistoryRetentionCopy.statusChangesTitle",
    );
  });

  /*
   * OneUptime AI's Code tasks, investigations and chats (#12205): deleted
   * by the daily purge by age once older than the server keeps them, with
   * every step AI took. The row says what the server does and what it
   * keeps.
   */
  it("says how long OneUptime AI's history is kept, what stays, and where a self-hosted server changes it", () => {
    const row: Array<string> | undefined = tableRows(page, "Data").find(
      (cells: Array<string>): boolean => {
        return (cells[0] || "").startsWith("OneUptime AI's Code tasks");
      },
    );
    const copy: string = readPackageFile(
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/AIHistoryRetentionCopy.ts",
    );
    const card: string = readPackageFile(
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/AIHistoryRetentionCard.tsx",
    );
    const keeps: string = readCommonSource(
      "Server/Utils/Retention/AIHistoryRetention.ts",
    );

    expect(row).toEqual([
      "OneUptime AI's Code tasks, incident and alert investigations and chats, with every step AI took",
      `${AI_HISTORY_RETENTION.defaultInDays} days unless changed, ${CLOUD_AI_HISTORY_RETENTION_IN_DAYS} days on OneUptime Cloud, counted from the last message of a task or chat; what is still going is kept, and so is a task whose pull request is open or whose merged fix is still being checked in production`,
      "On a self-hosted installation, **Tasks, Investigations and Chats** in the Admin Dashboard",
    ]);

    // 90 days unless changed, on a server and on OneUptime Cloud alike.
    expect(AI_HISTORY_RETENTION.defaultInDays).toBe(90);
    expect(CLOUD_AI_HISTORY_RETENTION_IN_DAYS).toBe(90);

    // OneUptime Cloud's window, on the runs and on the chats.
    const cloudWindow: RegExp =
      /this\.hardDeleteItemsOlderThanInDays\(\s*"createdAt",\s*CLOUD_AI_HISTORY_RETENTION_IN_DAYS,?\s*\);/;

    for (const service of ["AIRunService", "AIConversationService"]) {
      expect({
        service,
        window: cloudWindow.test(
          readCommonSource(`Server/Services/${service}.ts`),
        ),
      }).toEqual({ service, window: true });
    }

    // What stays: a run still going, an open pull request, a fix checked in production.
    expect(keeps).toContain("AIRunStatusHelper.terminalStatuses()");
    expect(keeps).toContain(
      `"pullRequest"."pullRequestState" = '\${PullRequestState.Open}'`,
    );
    expect(keeps).toContain('"pullRequest"."productionStatus" IN');
    // Counted from a chat's last message, which moves its updatedAt.
    expect(keeps).toContain('"chat"."updatedAt" < :');
    // And from a task's last turn, by when each was last written.
    expect(keeps).toContain('"turn"."updatedAt" >= :');

    // The field the row names, on a card OneUptime Cloud does not draw.
    expect(copy).toContain(
      'aiHistoryTitle: translationKey("Tasks, Investigations and Chats"),',
    );
    expect(card).toContain("if (BILLING_ENABLED) {");
    expect(card).toContain("AIHistoryRetentionCopy.aiHistoryTitle");
  });

  /*
   * The check behind each incident, alert and monitor status change (#12203):
   * kept whole for a length, then as its summary, by the hourly
   * Monitor:TrimAgedStoredChecks. The row says what the server does.
   */
  it("says how long the check behind a change is kept whole, and where a self-hosted server changes it", () => {
    const row: Array<string> | undefined = tableRows(page, "Data").find(
      (cells: Array<string>): boolean => {
        return (cells[0] || "").includes("monitor status change");
      },
    );
    const copy: string = readPackageFile(
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/FullCheckRetentionCopy.ts",
    );
    const card: string = readPackageFile(
      "App/FeatureSet/AdminDashboard/src/Pages/Settings/DataRetention/FullCheckRetentionCard.tsx",
    );

    expect(row).toEqual([
      "The check behind each incident, alert and monitor status change, as **View Logs** shows it",
      `In full for ${FULL_CHECK_RETENTION.defaultInDays} days unless changed, ${CLOUD_FULL_CHECK_RETENTION_IN_DAYS} days on OneUptime Cloud; then only its summary: status code, response time and the criteria it matched`,
      "On a self-hosted installation, **Full Checks** in the Admin Dashboard",
    ]);

    // 90 days unless changed, on a server and on OneUptime Cloud alike.
    expect(FULL_CHECK_RETENTION.defaultInDays).toBe(90);
    expect(CLOUD_FULL_CHECK_RETENTION_IN_DAYS).toBe(90);

    // The field the row names, on a card OneUptime Cloud does not draw.
    expect(copy).toContain('fullChecksTitle: translationKey("Full Checks"),');
    expect(copy).toContain(
      "Then it keeps its status code, response time and matched criteria, not its response body.",
    );
    expect(card).toContain("if (BILLING_ENABLED) {");
    expect(card).toContain("FullCheckRetentionCopy.fullChecksTitle");

    // What View Logs shows of a check kept as its summary (TrimmedLogNote).
    expect(
      readCommonSource("UI/Components/SimpleLogViewer/TrimmedLogNote.tsx"),
    ).toContain(
      "Only this check's summary is kept, as checks are kept in full for a limited time.",
    );
  });

  it("bills telemetry on OneUptime Cloud by the GB and the days it is kept, 15 days included", () => {
    expect(TELEMETRY_PRICE_RETENTION_IN_DAYS).toBe(15);
    expect(
      readCommonSource(
        "Server/Types/Billing/MeteredPlan/TelemetryMeteredPlan.ts",
      ),
    ).toContain(
      "this.getBillableRetentionInDays(data.retentionInDays) *\n      this.unitCostInUSD",
    );
    // The telemetry plans are made where their class is (#11566).
    expect(
      readCommonSource(
        "Server/Types/Billing/MeteredPlan/TelemetryMeteredPlan.ts",
      ),
    ).toContain(
      "TELEMETRY_PRICE_IN_USD_PER_GB / TELEMETRY_PRICE_RETENTION_IN_DAYS;",
    );

    const usage: string = readDashboardSource(
      "Pages/Settings/UsageHistory.tsx",
    );

    expect(usage).toContain('title: "Telemetry Usage History",');
    expect(usage).toContain('title: "Data Retention (in Days)",');
    // The Usage page is a telemetry setting, on every install (issue #5916).
    expect(
      sectionByTitle(menuSections(SETTINGS_MENU), "Telemetry & APM").items,
    ).toContain("Usage");
    expect(page).toContain(
      "telemetry is billed per GB ingested, and the per-GB price includes 15 days of retention. Longer retention costs proportionally more: 30 days costs twice as much per GB as 15. Shorter retention costs proportionally less, but retention under 7 days is billed as 7 days. **Project Settings → Telemetry & APM → Usage**",
    );
  });

  it("bills logs, traces, metrics and profiles for at least 7 days, and keeps them for the days set", () => {
    expect(TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS).toBe(7);

    const meteredPlan: string = readCommonSource(
      "Server/Types/Billing/MeteredPlan/TelemetryMeteredPlan.ts",
    );

    expect(meteredPlan).toContain(
      "return Math.max(retentionInDays, this.minimumBillableRetentionInDays);",
    );
    // The row keeps the days the telemetry is kept: the Usage page shows them.
    expect(
      readCommonSource("Server/Services/TelemetryUsageBillingService.ts"),
    ).toContain("retainTelemetryDataForDays: data.retentionInDays,");

    // The telemetry plans, made where their class is (#11566).
    const plans: string = readCommonSource(
      "Server/Types/Billing/MeteredPlan/TelemetryMeteredPlan.ts",
    );

    for (const productType of [
      "Logs",
      "Metrics",
      "Traces",
      "Profiles",
      "SecurityEvents",
    ]) {
      expect({
        productType,
        // Read as one line: the formatter may wrap the value.
        floored: between(
          plans,
          `productType: ProductType.${productType},`,
          "});",
        )
          .replace(/\s+/g, " ")
          .includes(
            "minimumBillableRetentionInDays: TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS,",
          ),
      }).toEqual({ productType, floored: true });
    }

    // Session replays have a retention of their own, and no minimum.
    expect(
      between(plans, "productType: ProductType.SessionReplay,", "});"),
    ).not.toContain("minimumBillableRetentionInDays");

    // Retention is still set in whole days from 1: only what it costs changes.
    expect(page).toContain(
      "Click **Edit Retention Settings**, enter the number of days, at least 1, and click **Save Changes**.",
    );
    expect(page).toContain(
      `retention under ${TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS} days is billed as ${TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS} days.`,
    );
  });

  it("hides an expired record at once, and frees its disk at the next midnight", () => {
    expect(
      readCommonSource("Server/Services/AnalyticsDatabaseService.ts"),
    ).toContain('return " AND retentionDate >= now()";');

    const ttl: string = readCommonSource(
      "Types/AnalyticsDatabase/RetentionTtl.ts",
    );

    expect(ttl).toContain("toStartOfDay(retentionDate");
    expect(ttl).toContain("+ INTERVAL 1 DAY DELETE");

    // Logs, metrics, exceptions and profile samples are partitioned on `time`...
    for (const model of [
      "Log",
      "Metric",
      "ExceptionInstance",
      "ProfileSample",
    ]) {
      expect(readCommonSource(`Models/AnalyticsModels/${model}.ts`)).toContain(
        "ttlExpression: RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY,",
      );
    }

    // ...spans and profiles on `startTime` (#12219).
    for (const model of ["Span", "Profile"]) {
      expect(readCommonSource(`Models/AnalyticsModels/${model}.ts`)).toContain(
        'ttlExpression: retentionTtlRoundedUpToEventDay("startTime"),',
      );
    }

    expect(page).toContain(
      "Expired records stop showing in searches, charts and lists as soon as they expire. On disk, logs, metrics, traces, exceptions and profiles are deleted at the first midnight after that, so their space comes back up to a day later.",
    );
  });
});

describe("Drop Filters & Scrub Rules (telemetry/drop-filters-and-scrub-rules)", () => {
  const page: string = english(DROP_FILTERS_AND_SCRUB_RULES);
  const dropForm: string = readDashboardSource(
    "Components/Telemetry/DropFilterForm.tsx",
  );
  const scrubForm: string = readDashboardSource(
    "Components/Telemetry/ScrubRuleForm.ts",
  );
  const logsIngest: string = readPackageFile(
    "App/FeatureSet/Telemetry/Services/OtelLogsIngestService.ts",
  );
  const tracesIngest: string = readPackageFile(
    "App/FeatureSet/Telemetry/Services/OtelTracesIngestService.ts",
  );

  type GetRegex = (
    patternType: string,
    customRegex?: string,
  ) => ScrubRegExp | null;

  const getRegexForPattern: GetRegex = (
    LogScrubRuleService as unknown as { getRegexForPattern: GetRegex }
  ).getRegexForPattern.bind(LogScrubRuleService);

  // A compiled log scrub rule, as ingest loads one.
  function scrubRule(
    patternType: string,
    action: string,
    fields: string = LogScrubField.Both,
  ): { rule: LogScrubRule; regex: ScrubRegExp } {
    const rule: LogScrubRule = new LogScrubRule();
    rule.patternType = patternType;
    rule.scrubAction = action;
    rule.fieldsToScrub = fields;

    return { rule, regex: getRegexForPattern(patternType) as ScrubRegExp };
  }

  function scrubbedBody(
    body: string,
    rules: Array<{ rule: LogScrubRule; regex: ScrubRegExp }>,
  ): string {
    return LogScrubRuleService.scrubLog(
      { body, attributes: {} },
      rules as never,
    )["body"] as string;
  }

  // A log's attributes after one rule of the pattern type, which redacts.
  function scrubbedAttributes(
    attributes: JSONObject,
    patternType: string,
  ): JSONObject {
    return LogScrubRuleService.scrubLog({ body: "", attributes }, [
      scrubRule(patternType, LogScrubAction.Redact),
    ] as never)["attributes"] as JSONObject;
  }

  const getTraceRegex: GetRegex = (
    TraceScrubRuleService as unknown as { getRegexForPattern: GetRegex }
  ).getRegexForPattern.bind(TraceScrubRuleService);

  // A compiled trace scrub rule that redacts, as ingest loads one.
  function traceScrubRule(
    patternType: string,
    fields: string,
  ): { rule: TraceScrubRule; regex: ScrubRegExp } {
    const rule: TraceScrubRule = new TraceScrubRule();
    rule.patternType = patternType;
    rule.scrubAction = LogScrubAction.Redact;
    rule.fieldsToScrub = fields;

    return { rule, regex: getTraceRegex(patternType) as ScrubRegExp };
  }

  // A value inside `lists` lists, as OTLP arrayValues that deep are read.
  function nested(value: unknown, lists: number): unknown {
    let wrapped: unknown = value;

    for (let level: number = 0; level < lists; level++) {
      wrapped = [wrapped];
    }

    return wrapped;
  }

  it("lives under Logs → Settings and Traces → Settings, with Pipelines and Recording Rules", () => {
    for (const [folder, title] of [
      ["Logs", "Log Settings"],
      ["Traces", "Trace Settings"],
    ] as Array<[string, string]>) {
      const menu: string = readDashboardSource(
        `Pages/${folder}/Settings/SideMenu.tsx`,
      );

      expect(sectionByTitle(menuSections(menu), title).items).toEqual([
        "Pipelines",
        "Drop Filters",
        "Scrub Rules",
        "Recording Rules",
      ]);
    }

    expect(page).toContain(
      "Go to **Logs → Settings → Drop Filters**, or **Traces → Settings → Drop Filters** for spans.",
    );
    expect(page).toContain(
      "Go to **Logs → Settings → Scrub Rules**, or **Traces → Settings → Scrub Rules** for spans.",
    );
  });

  it("drops first, then scrubs, then runs pipelines, for logs and spans alike", () => {
    const logOrder: Array<number> = [
      logsIngest.indexOf("LogDropFilterService.shouldDropLog("),
      logsIngest.indexOf("LogScrubRuleService.scrubLog("),
      logsIngest.indexOf("LogPipelineService.processLog("),
    ];
    const spanOrder: Array<number> = [
      tracesIngest.indexOf("TraceDropFilterService.shouldDropSpan("),
      tracesIngest.indexOf("TraceScrubRuleService.scrubSpan("),
      tracesIngest.indexOf("TracePipelineService.processSpan("),
    ];

    for (const order of [logOrder, spanOrder]) {
      expect(order[0]).toBeGreaterThan(-1);
      expect(order).toEqual(
        [...order].sort((a: number, b: number) => {
          return a - b;
        }),
      );
    }

    // Syslog, Fluent Bit and Fluentd logs go through the same three.
    for (const service of ["SyslogIngestService", "FluentLogsIngestService"]) {
      const source: string = readPackageFile(
        `App/FeatureSet/Telemetry/Services/${service}.ts`,
      );

      for (const engine of [
        "LogDropFilterService.loadDropFilters",
        "LogScrubRuleService.loadScrubRules",
        "LogPipelineService.loadPipelines",
      ]) {
        expect({ service, engine, runs: source.includes(engine) }).toEqual({
          service,
          engine,
          runs: true,
        });
      }
    }

    expect(page).toContain(
      "Log drop filters and scrub rules apply to logs from OpenTelemetry, syslog, Fluent Bit and Fluentd alike.",
    );
  });

  it("applies a new or changed rule within a few seconds, and never to what is stored", () => {
    for (const [service, table, kind] of [
      ["LogDropFilterService", "LogDropFilter", "LogDropFilters"],
      ["TraceDropFilterService", "TraceDropFilter", "TraceDropFilters"],
      ["LogScrubRuleService", "LogScrubRule", "LogScrubRules"],
      ["TraceScrubRuleService", "TraceScrubRule", "TraceScrubRules"],
    ] as Array<[string, string, keyof typeof TelemetryConfigKind]>) {
      const source: string = readPackageFile(
        `App/FeatureSet/Telemetry/Services/${service}.ts`,
      );

      /*
       * Kept until a write of them says they changed, which every server is
       * told of within seconds (#12534) - a minute while it cannot be told.
       */
      expect({
        service,
        ttl: numberConstant(source, "CACHE_TTL_MS"),
        isToldOfWrites: source.includes(`TelemetryConfigKind.${kind}`),
        table: TELEMETRY_CONFIG_TABLES[table],
      }).toEqual({
        service,
        ttl: 60 * 1000,
        isToldOfWrites: true,
        table: TelemetryConfigKind[kind],
      });
    }
    expect(CacheGenerations.SHARED_READ_TTL_MS).toBe(1000);

    expect(dropForm).toContain(
      'translationKey(\n  "The filter applies to new logs within a minute of being created.",\n)',
    );
    expect(page).toContain(
      "**They act on new records only.** A rule you create or change applies to records that arrive a few seconds later. Records already stored are not changed.",
    );
    expect(page).toContain(
      "The filter starts dropping within a few seconds. To save it without dropping anything yet, turn **Enabled** off under **Advanced** before you create it.",
    );
  });

  it("stores nothing of a dropped record: no exception, no bill, nothing for a monitor to read", () => {
    expect(logsIngest).toContain("A drop-filtered log already `continue`d");
    expect(tracesIngest).toContain(
      "Exception rows are only built for spans that survived",
    );

    // Usage is counted from the stored rows, and monitors read stored logs.
    const billing: string = readCommonSource(
      "Server/Services/TelemetryUsageBillingService.ts",
    );

    expect(billing).toContain("SpanService.groupTelemetryUsageByService(");
    expect(billing).toContain("LogService.groupTelemetryUsageByService(");
    expect(
      readPackageFile(
        "App/FeatureSet/Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor.ts",
      ),
    ).toContain("LogService.");
    expect(page).toContain(
      "**A dropped record is gone.** No search, chart, monitor or recording rule ever sees it, and no exception is made from it. On OneUptime Cloud, it is not billed either.",
    );
  });

  /*
   * #10434: an exception is grouped by what it said before the rules ran,
   * so a rule added later never makes an exception a new one; and a new one
   * whose grouped text a rule hid is grouped under a fingerprint keyed to
   * the project, as a Hash token is.
   */
  it("groups an exception by what it said before scrubbing, keyed to the project where a rule hid what groups it", () => {
    const projectId: ObjectID = ObjectID.generate();
    const primaryEntityId: ObjectID = ObjectID.generate();
    const arrived: ExceptionGroupingContent = {
      exceptionType: "CartNotFoundError",
      message: "No cart for ada@example.com",
      stackTrace: "",
    };
    const stored: ExceptionGroupingContent = {
      ...arrived,
      message: scrubbedBody(arrived.message, [
        scrubRule(LogScrubPatternType.Email, LogScrubAction.Redact),
      ]),
    };
    const asItArrived: {
      projectId: ObjectID;
      primaryEntityId: ObjectID;
    } & ExceptionGroupingContent = { projectId, primaryEntityId, ...arrived };

    expect(stored.message).toBe("No cart for [REDACTED]");

    const fingerprints: OccurrenceFingerprints =
      ExceptionUtil.getOccurrenceFingerprints({
        projectId,
        primaryEntityId,
        arrived,
        stored,
        findsGroupsOfStoredText: true,
      });

    // The exception from before the rule is found by what it said as it arrived.
    expect(fingerprints.fingerprintCandidates).toContain(
      ExceptionUtil.getFingerprint(asItArrived),
    );
    expect(fingerprints.fingerprintCandidates).toContain(
      ExceptionUtil.getFingerprintV2(asItArrived),
    );
    /*
     * An address is folded before it is hashed (<EMAIL>), so it reaches no
     * fingerprint: a new exception is made under grouping v4's (#10898) as
     * it would be without the rule, and nothing is moved.
     */
    expect(fingerprints.fingerprintV2).toBe(
      ExceptionUtil.getFingerprintV4(asItArrived),
    );
    expect(fingerprints.fingerprintRekeys).toBeUndefined();

    // A value nothing folds reaches it: a name, which the keyed one hides.
    const named: ExceptionGroupingContent = {
      exceptionType: "AccountError",
      message: "No account for Ada Lovelace",
      stackTrace: "",
    };
    const namedFingerprints: OccurrenceFingerprints =
      ExceptionUtil.getOccurrenceFingerprints({
        projectId,
        primaryEntityId,
        arrived: named,
        stored: { ...named, message: "No account for [REDACTED]" },
      });
    const namedAsItArrived: {
      projectId: ObjectID;
      primaryEntityId: ObjectID;
    } & ExceptionGroupingContent = { projectId, primaryEntityId, ...named };

    expect(namedFingerprints.fingerprintV2).not.toBe(
      ExceptionUtil.getFingerprintV4(namedAsItArrived),
    );
    // An exception made before the rule under an unkeyed one moves (#10619).
    expect(
      namedFingerprints.fingerprintRekeys?.[
        ExceptionUtil.getFingerprintV4(namedAsItArrived)
      ],
    ).toBe(namedFingerprints.fingerprintV2);
    // And one made under v3's moves to v3's keyed one, as before.
    expect(
      namedFingerprints.fingerprintRekeys?.[
        ExceptionUtil.getFingerprintV3(namedAsItArrived)
      ],
    ).toBeDefined();
    expect(
      namedFingerprints.fingerprintRekeys?.[
        ExceptionUtil.getFingerprintV3(namedAsItArrived)
      ],
    ).not.toBe(namedFingerprints.fingerprintV2);

    // The keyed one is keyed per project from the installation's secret.
    const keyed: string = readCommonSource(
      "Server/Utils/Telemetry/KeyedExceptionFingerprint.ts",
    );
    expect(keyed).toContain(
      '.createHmac("sha256", EncryptionSecret.toString())',
    );
    expect(keyed).toContain("`${PROJECT_KEY_DERIVATION_LABEL}:${id}`");

    // Both ingests group an exception so, the logs ingest off the record as it arrived.
    for (const ingest of [logsIngest, tracesIngest]) {
      expect(ingest).toContain("ExceptionUtil.getOccurrenceFingerprints({");
    }
    expect(logsIngest).toContain(
      "LogPipelineService.processLog(data.arrivedRow, data.pipelines)",
    );

    expect(page).toContain(
      "Each exception is still grouped by what it said before scrubbing, so adding a rule never turns an exception you already have into a new one, or sets off **New Exception** for it again.",
    );
    expect(page).toContain(
      "When a rule hides part of what a new exception is grouped by, its fingerprint is keyed to your project, as a Hash token is, so no one can work it back to what was hidden. An exception made before the rule moves to such a fingerprint on its next occurrence the rule changes; its occurrences recorded before keep the old one until their retention ends.",
    );
  });

  it("creates a filter on Match then Action, Drop picked, with the description and Enabled under Advanced", () => {
    expect(dropForm).toContain('{ title: "Match", id: "match" },');
    expect(dropForm).toContain('{ title: "Action", id: "action" },');
    // Action is two plain choices, Drop first, each with its line.
    expect(
      allMatches(
        between(dropForm, "radioButtonOptions: [", "],"),
        TITLE_PROPERTY,
      ),
    ).toEqual(["Drop", "Sample"]);
    expect(
      readDashboardSource("Pages/Logs/Settings/DropFilters.tsx"),
    ).toContain("action: LogDropFilterAction.Drop,");
    expect(MIN_SAMPLE_PERCENTAGE).toBe(1);
    expect(MAX_SAMPLE_PERCENTAGE).toBe(99);

    for (const field of ['title: "Description",', 'title: "Enabled",']) {
      expect(between(dropForm, field, "},")).toContain(
        "collapsibleSection: advanced,",
      );
    }

    // The create button names the table's model, as a table's always does.
    expect(new LogDropFilter().singularName).toBe("Log Drop Filter");
    expect(new TraceDropFilter().singularName).toBe("Trace Drop Filter");
    expect(new LogScrubRule().singularName).toBe("Log Scrub Rule");
    expect(new TraceScrubRule().singularName).toBe("Trace Scrub Rule");

    expect(page).toContain(
      "On **Action**, keep **Drop** to discard every matching record, or pick **Sample** and enter the **Sample Percentage** to keep, from 1 to 99.",
    );
    expect(page).toContain(
      "To save it without dropping anything yet, turn **Enabled** off under **Advanced** before you create it.",
    );
  });

  it("names the fields a filter tests, for logs and for spans, as the builder lists them", () => {
    const labels: (fields: Array<FilterFieldDefinition>) => string = (
      fields: Array<FilterFieldDefinition>,
    ): string => {
      return fields
        .map((field: FilterFieldDefinition): string => {
          return `**${field.label}**`;
        })
        .join(", ");
    };

    expect(page).toContain(`| Logs | ${labels(LogFilterConfig.fields)} |`);
    expect(page).toContain(`| Spans | ${labels(TraceFilterConfig.fields)} |`);
    expect(LogFilterConfig.customAttributeLabel).toBe("Custom Attribute...");
    expect(page).toContain("and any attribute with **Custom Attribute...**:");
  });

  it("names the operators as the builder draws them, and matches the way the page says", () => {
    const condition: string = readDashboardSource(
      "Components/FilterQueryBuilder/FilterCondition.tsx",
    );

    expect(
      allMatches(
        between(condition, "const operatorOptions", "];"),
        LABEL_PROPERTY,
      ),
    ).toEqual(["equals", "does not equal", "contains", "is one of"]);
    expect(
      tableRows(page, "Operator").map((row: Array<string>): string => {
        return unbold(row[0] as string);
      }),
    ).toEqual(["equals", "does not equal", "contains", "is one of"]);

    const matches: (query: string, row: JSONObject) => boolean = (
      query: string,
      row: JSONObject,
    ): boolean => {
      return evaluateCompiledFilter(row, compileFilter(query));
    };

    // equals keeps its case; contains does not, and takes % as a wildcard.
    expect(matches("severityText = 'Debug'", { severityText: "Debug" })).toBe(
      true,
    );
    expect(matches("severityText = 'Debug'", { severityText: "DEBUG" })).toBe(
      false,
    );
    expect(matches("severityText != 'Debug'", { severityText: "Error" })).toBe(
      true,
    );
    expect(
      matches("body LIKE 'healthcheck'", { body: "GET /HealthCheck 200" }),
    ).toBe(true);
    expect(matches("body LIKE 'GET%200'", { body: "GET /health 200" })).toBe(
      true,
    );
    expect(
      matches("severityText IN ('Debug', 'Trace')", { severityText: "Trace" }),
    ).toBe(true);
  });

  it("previews the example's conditions as the query the page shows, which drops a health check's debug lines", () => {
    const query: string = buildFilterQuery(
      [
        { field: "severityText", operator: "=", value: "Debug" },
        { field: "body", operator: "LIKE", value: "healthcheck" },
      ],
      "AND",
      LogFilterConfig,
    );

    expect(query).toBe("severityText = 'Debug' AND body LIKE 'healthcheck'");
    expect(page).toContain(`\`\`\`text\n${query}\n\`\`\``);

    const compiled: ReturnType<typeof compileFilter> = compileFilter(query, {
      emptyQueryMatches: false,
    });

    expect(
      evaluateCompiledFilter(
        { severityText: "Debug", body: "healthcheck ok" },
        compiled,
      ),
    ).toBe(true);
    expect(
      evaluateCompiledFilter(
        { severityText: "Information", body: "healthcheck ok" },
        compiled,
      ),
    ).toBe(false);
  });

  it("samples record by record, and lets a record a sample keeps go on to the next filter", () => {
    // At 10, a record whose draw falls in the first tenth is kept.
    expect(
      shouldDropBySampling(10, () => {
        return 0.05;
      }),
    ).toBe(false);
    expect(
      shouldDropBySampling(10, () => {
        return 0.5;
      }),
    ).toBe(true);

    const filter: (
      action: string,
      percentage?: number,
    ) => LoadedLogDropFilter = (
      action: string,
      percentage?: number,
    ): LoadedLogDropFilter => {
      const dropFilter: LogDropFilter = new LogDropFilter();
      dropFilter.action = action;

      if (percentage !== undefined) {
        dropFilter.samplePercentage = percentage;
      }

      return {
        filter: dropFilter,
        compiledFilter: compileFilter("severityText = 'Debug'", {
          emptyQueryMatches: false,
        }),
        projectId: new ObjectID(PROJECT_ID),
      };
    };

    const random: { mockRestore: () => void } = jest
      .spyOn(Math, "random")
      .mockReturnValue(0);

    try {
      const debugLine: JSONObject = { severityText: "Debug", body: "x" };

      // The sample keeps it, and the drop filter after it drops it.
      expect(
        LogDropFilterService.shouldDropLog(debugLine, [
          filter(LogDropFilterAction.Sample, 50),
          filter(LogDropFilterAction.Drop),
        ]),
      ).toBe(true);
      // The sample alone keeps it.
      expect(
        LogDropFilterService.shouldDropLog(debugLine, [
          filter(LogDropFilterAction.Sample, 50),
        ]),
      ).toBe(false);
    } finally {
      random.mockRestore();
    }

    expect(page).toContain(
      "Filters run in the order of the list, and the first one that drops a record decides; a record a sample keeps goes on to the next filter.",
    );
  });

  it("counts what a filter dropped on the list and on the filter's own page", () => {
    const list: string = readDashboardSource(
      "Pages/Logs/Settings/DropFilters.tsx",
    );
    const view: string = readDashboardSource(
      "Pages/Logs/Settings/DropFilterView.tsx",
    );

    expect(list).toContain('title: "Dropped",');
    expect(list).toContain('title: "Last Dropped",');
    expect(list).toContain('translator.translateText("Nothing dropped yet")');
    expect(view).toContain('title: "Activity",');
    expect(view).toContain(
      "Updated by the ingest pipeline within a minute of a drop.",
    );
    expect(view).toContain('title="Filter Conditions"');
    expect(page).toContain(
      "The **Drop Filters** list shows each filter's **Dropped** count and when it **Last Dropped**. **Nothing dropped yet** means it has never matched. A filter's own page has the same under **Activity**, updated within a minute of a drop.",
    );
  });

  it("lets the Telemetry roles read filters and rules, and only Project Owner, Project Admin or a custom permission change them", () => {
    for (const model of [
      new LogDropFilter(),
      new TraceDropFilter(),
      new LogScrubRule(),
      new TraceScrubRule(),
    ]) {
      for (const role of [
        Permission.TelemetryAdmin,
        Permission.TelemetryMember,
        Permission.TelemetryViewer,
      ]) {
        expect({
          model: model.tableName,
          role,
          reads: model.readRecordPermissions.includes(role),
          creates: model.createRecordPermissions.includes(role),
        }).toEqual({
          model: model.tableName,
          role,
          reads: true,
          creates: false,
        });
      }

      expect(
        permissionTitles(model.createRecordPermissions).slice(0, 2),
      ).toEqual(["Project Owner", "Project Admin"]);
    }

    expect(
      PermissionHelper.getTitle(Permission.CreateProjectLogDropFilter),
    ).toBe("Create Log Drop Filter");
    expect(
      PermissionHelper.getTitle(Permission.CreateProjectTraceScrubRule),
    ).toBe("Create Trace Scrub Rule");
    expect(page).toContain(
      "Project Owner or Project Admin, or a custom role with the permission for what you change, such as Create Log Drop Filter or Create Trace Scrub Rule. The Telemetry roles can see filters and rules, but not change them.",
    );
  });

  it("names the pattern types in the form's order, each finding its example", () => {
    expect(
      allMatches(
        between(scrubForm, 'title: "Pattern Type",', "onChange"),
        LABEL_PROPERTY,
      ),
    ).toEqual(
      tableRows(page, "Pattern Type").map((row: Array<string>): string => {
        return unbold(row[0] as string);
      }),
    );

    const examples: Record<string, Array<string>> = {
      // In another script too (#10960), and typed in fullwidth (#11385).
      [LogScrubPatternType.Email]: [
        "jane@example.com",
        "张伟@example.com",
        "ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ",
      ],
      // In another script's digits too (#10960), typed wholly in fullwidth (#11115), and apart by another dash (#11385).
      [LogScrubPatternType.CreditCard]: [
        "4111 1111 1111 1111",
        "４１１１ １１１１ １１１１ １１１１",
        "４１１１－１１１１－１１１１－１１１１",
        "4111–1111–1111–1111",
      ],
      // In another script's digits too (#11030).
      [LogScrubPatternType.SSN]: ["123-45-6789", "１２３-４５-６７８９"],
      // An international one too (#11025), and one typed wholly in fullwidth (#11115).
      [LogScrubPatternType.PhoneNumber]: [
        "555-123-4567",
        "+44 20 7946 0958",
        "＋８１ ３－１２３４－５６７８",
      ],
      /*
       * Public ones: a private address is no one's, and is kept (#10393). One
       * group each side of "::" is an address too (#10466).
       */
      [LogScrubPatternType.IPAddress]: [
        "203.0.113.7",
        "2001:db8::1",
        "2001::1",
      ],
      // UK and Canadian postcodes by their own shapes (#11502).
      [LogScrubPatternType.PostalCode]: ["SW1A 2AA", "K1A 0B1"],
      // A pair of coordinates by its own shape (#11502).
      [LogScrubPatternType.Coordinates]: ["51.50722, -0.12750"],
    };
    /*
     * A row's key that names its type (#11383): a value alone under it is
     * one - each key is held to the value its row says it names. A US ZIP
     * code and one coordinate are found only so, or beside a word (#11502).
     */
    const keys: Record<string, [string, string]> = {
      [LogScrubPatternType.SSN]: ["customer.ssn", "536221234"],
      [LogScrubPatternType.PhoneNumber]: ["user.phone", "02012345678"],
      [LogScrubPatternType.PostalCode]: ["address.zip", "94107"],
      [LogScrubPatternType.Coordinates]: ["location.lat", "37.77493"],
    };
    const rows: Array<Array<string>> = tableRows(page, "Pattern Type");

    Object.keys(examples).forEach(
      (patternType: string, index: number): void => {
        const codes: Array<string> = inlineCodes(rows[index]?.[1] || "");
        const key: [string, string] | undefined = keys[patternType];
        const written: Array<string> = key
          ? codes.filter((code: string): boolean => {
              return code !== key[0];
            })
          : codes;

        expect({ patternType, written }).toEqual({
          patternType,
          written: examples[patternType],
        });

        if (key) {
          expect(codes).toContain(key[0]);
          expect(
            scrubbedAttributes({ [key[0]]: key[1] }, patternType)[key[0]],
          ).toBe("[REDACTED]");
          // Under a key that names nothing, the same value is kept.
          expect(
            scrubbedAttributes({ "order.id": key[1] }, patternType)["order.id"],
          ).toBe(key[1]);
        }

        for (const example of written) {
          const regex: ScrubRegExp = getRegexForPattern(
            patternType,
          ) as ScrubRegExp;

          expect({
            patternType,
            example,
            whole: regex.replace(example, (): string => {
              return "";
            }),
          }).toEqual({ patternType, example, whole: "" });
        }
      },
    );

    // The keys a sensitive-keys rule catches, whatever their values.
    const keyRegex: ScrubRegExp = getRegexForPattern(
      LogScrubPatternType.SensitiveKeys,
    ) as ScrubRegExp;

    const keysRow: Array<string> | undefined = rows.find(
      (row: Array<string>): boolean => {
        return unbold(row[0] as string) === "Sensitive Attribute Keys";
      },
    );

    expect(inlineCodes(keysRow?.[1] || "").length).toBeGreaterThan(0);

    for (const key of inlineCodes(keysRow?.[1] || "")) {
      expect({ key, caught: keyRegex.test(key) }).toEqual({
        key,
        caught: true,
      });
    }

    // A custom pattern is matched with its case, and only with the g flag.
    expect(SCRUB_RULE_REGEX_FLAGS).toBe("g");
  });

  /*
   * #11025, #11030: what the SSN and Phone Number rows say beside their
   * examples - each written the other ways the row names, and what the
   * Phone Number rule leaves.
   */
  it("hides a Social Security number and a phone number the ways their rows say, and leaves what is no phone number", () => {
    const rows: Array<Array<string>> = tableRows(page, "Pattern Type");
    const rowOf: (label: string) => string = (label: string): string => {
      return rows.find((row: Array<string>): boolean => {
        return unbold(row[0] as string) === label;
      })![1] as string;
    };
    const leftOf: (patternType: string, value: string) => string = (
      patternType: string,
      value: string,
    ): string => {
      return (getRegexForPattern(patternType) as ScrubRegExp).replace(
        value,
        (): string => {
          return "";
        },
      );
    };

    expect(rowOf("SSN (Social Security Number)")).toContain(
      "also set apart by dots, spaces or another dash, in a URL, in another script's digits, such as `１２３-４５-６７８９`, and typed wholly in fullwidth, and nine digits in a row beside a word that names them or alone under a key that names them, such as `customer.ssn`",
    );
    for (const value of [
      "536.22.8731",
      "536 22 8731",
      "٥٣٦-٢٢-٨٧٣١",
      // In a URL, with %20 or a form's "+" between its groups (#11199).
      "536%2022%208731",
      "536+22+8731",
      // Typed wholly in fullwidth (#11115).
      "５３６－２２－８７３１",
      "５３６　２２　８７３１",
      // Set apart by another dash (#11385).
      "536\u201322\u20138731",
      "536\u221222\u22128731",
      "５３６ー２２ー８７３１",
    ]) {
      expect({ value, left: leftOf(LogScrubPatternType.SSN, value) }).toEqual({
        value,
        left: "",
      });
    }
    // Nine digits in a row beside a word that names them, and not beside none (#11114).
    expect(leftOf(LogScrubPatternType.SSN, "SSN 536221234")).toBe("SSN ");
    expect(leftOf(LogScrubPatternType.SSN, "ref 536221234")).toBe(
      "ref 536221234",
    );

    expect(rowOf("Phone Number")).toContain(
      "international ones in the groups people write them in, also set apart by another dash, in a percent-encoded URL, as a form writes one, in another script's digits and typed wholly in fullwidth, such as `＋８１ ３－１２３４－５６７８`, and a national number beside a word that names it or alone under a key that names it, such as `user.phone`, but not a decimal, a time zone's offset or a version",
    );
    for (const value of [
      "+49 30 123456",
      "+44 (0)20 7946 0958",
      "%2B44%2020%207946%200958",
      // As a form writes one, a "+" for each space (#11199).
      "%2B44+20+7946+0958",
      "+٤٤ ٢٠ ٧٩٤٦ ٠٩٥٨",
      // Typed wholly in fullwidth, an ideographic space too (#11115).
      "＋８１　３－１２３４－５６７８",
      "（４１５）３２１－８７３１",
      // Set apart by another dash (#11385).
      "＋８１ ３ー１２３４ー５６７８",
      "+44 20 7123\u20114567",
      "(415) 321\u20138731",
    ]) {
      expect({
        value,
        left: leftOf(LogScrubPatternType.PhoneNumber, value),
      }).toEqual({ value, left: "" });
    }
    for (const value of [
      "+51.507217",
      "UTC +1 2026-11-24",
      "v1.2.3+build.5",
      "＋５１．５０７２１７",
    ]) {
      expect({
        value,
        left: leftOf(LogScrubPatternType.PhoneNumber, value),
      }).toEqual({ value, left: value });
    }
    // A national number beside a word that names it, and not beside none (#11114).
    expect(leftOf(LogScrubPatternType.PhoneNumber, "tel 02012345678")).toBe(
      "tel ",
    );
    expect(leftOf(LogScrubPatternType.PhoneNumber, "order 02012345678")).toBe(
      "order 02012345678",
    );
    expect(rowOf("Custom Regex")).toContain(
      "in another script's digits and typed wholly in fullwidth, letters too",
    );
    // Typed in fullwidth: an email address, its letters too (#11385).
    expect(rowOf("Email Address")).toContain(
      "and typed in fullwidth, such as `ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ`",
    );
    expect(
      leftOf(LogScrubPatternType.Email, "ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ"),
    ).toBe("");
    // Under a key that names it, as Data Security reads a field (#11383).
    for (const [patternType, key, value] of [
      [LogScrubPatternType.SSN, "customer.ssn", "536221234"],
      [LogScrubPatternType.PhoneNumber, "user.phone", "02012345678"],
    ] as Array<[string, string, string]>) {
      expect(
        (
          LogScrubRuleService.scrubLog(
            { body: "", attributes: { [key]: value } },
            [scrubRule(patternType, LogScrubAction.Redact)] as never,
          )["attributes"] as JSONObject
        )[key],
      ).toBe("[REDACTED]");
    }
  });

  it("redacts, masks or hashes the example as the page shows, and redacts unless told otherwise", () => {
    expect(LOG_SCRUB_RULE_DEFAULTS.scrubAction).toBe(LogScrubAction.Redact);
    expect(LOG_SCRUB_RULE_DEFAULTS.fieldsToScrub).toBe(LogScrubField.Both);
    expect(TRACE_SCRUB_RULE_DEFAULTS.scrubAction).toBe(LogScrubAction.Redact);
    expect(TRACE_SCRUB_RULE_DEFAULTS.fieldsToScrub).toBe(TraceScrubField.All);
    expect(scrubForm).toContain(
      '[LogScrubPatternType.Email]: translationKey("Scrub email addresses")',
    );

    const blocks: Array<string> = allMatches(page, FENCED_TEXT);
    const before: string = blocks.find((block: string): boolean => {
      return block.startsWith("Payment failed");
    }) as string;
    const after: string = blocks.find((block: string): boolean => {
      return block.startsWith("Redact:");
    }) as string;
    const shown: Record<string, string> = {};

    for (const line of after.split("\n")) {
      const colon: number = line.indexOf(":");

      shown[line.slice(0, colon)] = line.slice(colon + 1).trim();
    }

    expect(before).toBe("Payment failed for jane@example.com");

    for (const [label, action] of [
      ["Redact", LogScrubAction.Redact],
      ["Mask", LogScrubAction.Mask],
    ] as Array<[string, string]>) {
      expect({
        label,
        stored: scrubbedBody(before, [
          scrubRule(LogScrubPatternType.Email, action),
        ]),
      }).toEqual({ label, stored: shown[label] });
    }

    /*
     * A token is the project's own (#10394), so the page shows one token's
     * shape: "[HASHED:" and 16 hex characters, as a rule of any project
     * stores it - not the unkeyed hash it used to show.
     */
    const token: RegExp = /^Payment failed for \[HASHED:[0-9a-f]{16}\]$/;
    const hashRule: { rule: LogScrubRule; regex: ScrubRegExp } = scrubRule(
      LogScrubPatternType.Email,
      LogScrubAction.Hash,
    );

    hashRule.rule.projectId = ObjectID.generate();

    expect(shown["Hash"]).toMatch(token);
    expect(scrubbedBody(before, [hashRule])).toMatch(token);
    expect(shown["Hash"]).not.toContain(
      crypto
        .createHash("sha256")
        .update("jane@example.com")
        .digest("hex")
        .slice(0, 8),
    );
  });

  it("hides and keeps the addresses the IP Address list item names, and its custom pattern hides the rest (#10393)", () => {
    const item: string = listItemOf(
      page,
      "An IP Address rule hides the addresses that are personal data.",
    );
    const redact: Array<{ rule: LogScrubRule; regex: ScrubRegExp }> = [
      scrubRule(LogScrubPatternType.IPAddress, LogScrubAction.Redact),
    ];
    const codes: Array<string> = inlineCodes(item);

    expect(codes).toEqual([
      "2001:db8::1",
      "::",
      "2001::1",
      "[2001:db8::1]:443",
      "2001:db8::2%eth0",
      "::ffff:203.0.113.7",
      "peer ip:2001:db8::1",
      "remote:2001:db8::1",
      "::",
      "10::30",
      "ab::cd",
      "2001%3Adb8%3A%3A1",
      "/geo?ip=2001%3Adb8%3A%3A1",
      "10.0.0.12",
      "127.0.0.1",
      "fe80::1",
      "169.254.169.254",
      "\\b(?:\\d{1,3}\\.){3}\\d{1,3}\\b",
    ]);

    // Hidden: shortened, whole when IPv4 written as IPv6; a port and a zone kept.
    expect(scrubbedBody("2001:db8::1", redact)).toBe("[REDACTED]");
    // Right after a key's colon, the key whole (#10936).
    expect(scrubbedBody("peer ip:2001:db8::1", redact)).toBe(
      "peer ip:[REDACTED]",
    );
    expect(scrubbedBody("remote:2001:db8::1", redact)).toBe(
      "remote:[REDACTED]",
    );
    // One group each side of "::", in the range public addresses are in (#10466).
    expect(scrubbedBody("2001::1", redact)).toBe("[REDACTED]");
    expect(scrubbedBody("2a00::1", redact)).toBe("[REDACTED]");

    for (const kept of ["10::30", "ab::cd"]) {
      expect(scrubbedBody(kept, redact)).toBe(kept);
    }

    // Percent-encoded in a URL: read decoded, hidden as written, the rest kept (#10467).
    expect(scrubbedBody("/geo?ip=2001%3Adb8%3A%3A1", redact)).toBe(
      "/geo?ip=[REDACTED]",
    );
    expect(scrubbedBody("[2001:db8::1]:443", redact)).toBe("[[REDACTED]]:443");
    expect(scrubbedBody("2001:db8::2%eth0", redact)).toBe("[REDACTED]%eth0");
    expect(scrubbedBody("::ffff:203.0.113.7", redact)).toBe("[REDACTED]");

    // Kept: private, loopback, link-local, and the cloud metadata address.
    for (const kept of ["10.0.0.12", "127.0.0.1", "fe80::1"]) {
      expect(scrubbedBody(kept, redact)).toBe(kept);
    }

    expect(
      scrubbedBody(
        "GET /fetch?target=http://169.254.169.254/latest/meta-data/",
        redact,
      ),
    ).toBe("GET /fetch?target=http://169.254.169.254/latest/meta-data/");

    // The custom pattern it suggests saves, and hides every IPv4 address.
    const pattern: string = codes[codes.length - 1]!;
    const custom: { rule: LogScrubRule; regex: ScrubRegExp } = {
      rule: scrubRule(LogScrubPatternType.Custom, LogScrubAction.Redact).rule,
      regex: getRegexForPattern(
        LogScrubPatternType.Custom,
        pattern,
      ) as ScrubRegExp,
    };

    custom.rule.customRegex = pattern;

    expect(checkScrubRuleCustomRegex(pattern)).toBeNull();
    expect(scrubbedBody("from 10.0.0.12 via 127.0.0.1", [custom])).toBe(
      "from [REDACTED] via [REDACTED]",
    );
    expect(item).toContain(
      "[Security Events](/docs/telemetry/security-events)",
    );
  });

  it("says a Hash token is the project's, one per address however written, and 16 characters where older ones are 8 (#10394)", () => {
    const item: string = listItemOf(
      page,
      "A Hash token is your project's own.",
    );
    const projectId: ObjectID = ObjectID.generate();
    const hashRule: () => { rule: LogScrubRule; regex: ScrubRegExp } = (): {
      rule: LogScrubRule;
      regex: ScrubRegExp;
    } => {
      const rule: { rule: LogScrubRule; regex: ScrubRegExp } = scrubRule(
        LogScrubPatternType.IPAddress,
        LogScrubAction.Hash,
      );

      rule.rule.projectId = projectId;

      return rule;
    };

    expect(inlineCodes(item)).toEqual([
      "ENCRYPTION_SECRET",
      "::ffff:203.0.113.7",
      "203.0.113.7",
      "2001%3Adb8%3A%3A1",
      "2001:db8::1",
      "jane%40example.com",
      "jane@example.com",
      "jos%C3%A9%40example.com",
      "josé@example.com",
      "4111+1111+1111+1111",
      "4111 1111 1111 1111",
      "＋８１ ３－１２３４－５６７８",
      "+81 3-1234-5678",
      "536–22–8731",
      "536-22-8731",
      "ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ",
      "jane@example.com",
      "[HASHED:8c87b489]",
      "ENCRYPTION_SECRET",
    ]);

    // A number set apart by another dash, and an address typed in fullwidth, share the plain one's (#11385).
    for (const [patternType, written, plain] of [
      [LogScrubPatternType.SSN, "536–22–8731", "536-22-8731"],
      [
        LogScrubPatternType.Email,
        "ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ",
        "jane@example.com",
      ],
    ] as Array<[string, string, string]>) {
      const hash: { rule: LogScrubRule; regex: ScrubRegExp } = scrubRule(
        patternType,
        LogScrubAction.Hash,
      );

      hash.rule.projectId = projectId;
      expect(scrubbedBody(written, [hash])).toBe(scrubbedBody(plain, [hash]));
      expect(scrubbedBody(plain, [hash])).toMatch(/^\[HASHED:[0-9a-f]{16}\]$/);
    }

    // A number typed wholly in fullwidth and in ASCII share one (#11115).
    const phoneHash: { rule: LogScrubRule; regex: ScrubRegExp } = scrubRule(
      LogScrubPatternType.PhoneNumber,
      LogScrubAction.Hash,
    );

    phoneHash.rule.projectId = projectId;
    expect(scrubbedBody("＋８１ ３－１２３４－５６７８", [phoneHash])).toBe(
      scrubbedBody("+81 3-1234-5678", [phoneHash]),
    );
    expect(scrubbedBody("+81 3-1234-5678", [phoneHash])).toMatch(
      /^\[HASHED:[0-9a-f]{16}\]$/,
    );

    // An email address percent-encoded, and a card in another script's digits, have the plain value's token (#10935, #10960).
    const emailHash: { rule: LogScrubRule; regex: ScrubRegExp } = scrubRule(
      LogScrubPatternType.Email,
      LogScrubAction.Hash,
    );
    const cardHash: { rule: LogScrubRule; regex: ScrubRegExp } = scrubRule(
      LogScrubPatternType.CreditCard,
      LogScrubAction.Hash,
    );

    emailHash.rule.projectId = projectId;
    cardHash.rule.projectId = projectId;

    expect(scrubbedBody("jane%40example.com", [emailHash])).toBe(
      scrubbedBody("jane@example.com", [emailHash]),
    );
    // Its letters' UTF-8 bytes percent-encoded too (#11032).
    expect(scrubbedBody("jos%C3%A9%40example.com", [emailHash])).toBe(
      scrubbedBody("josé@example.com", [emailHash]),
    );

    // What a Custom Regex rule finds, by what it reads (#11031, #11033).
    const customHash: { rule: LogScrubRule; regex: ScrubRegExp } = {
      rule: scrubRule(LogScrubPatternType.Custom, LogScrubAction.Hash).rule,
      regex: getRegexForPattern(
        LogScrubPatternType.Custom,
        "\\+44 \\d{2} \\d{4} \\d{4}",
      ) as ScrubRegExp,
    };

    customHash.rule.customRegex = "\\+44 \\d{2} \\d{4} \\d{4}";
    customHash.rule.projectId = projectId;

    for (const written of ["%2B44%2020%207946%200958", "+٤٤ ٢٠ ٧٩٤٦ ٠٩٥٨"]) {
      expect(scrubbedBody(written, [customHash])).toBe(
        scrubbedBody("+44 20 7946 0958", [customHash]),
      );
    }
    expect(item).toContain(
      "what a **Custom Regex** rule finds, by what it reads",
    );
    expect(
      scrubbedBody("４１１１ １１１１ １１１１ １１１１", [cardHash]),
    ).toBe(scrubbedBody("4111 1111 1111 1111", [cardHash]));
    // A card written in a URL and written plainly share one (#11199).
    for (const written of [
      "4111+1111+1111+1111",
      "4111%201111%201111%201111",
    ]) {
      expect(scrubbedBody(written, [cardHash])).toBe(
        scrubbedBody("4111 1111 1111 1111", [cardHash]),
      );
    }
    expect(scrubbedBody("::ffff:203.0.113.7", [hashRule()])).toBe(
      scrubbedBody("203.0.113.7", [hashRule()]),
    );
    // Percent-encoded, one token with the address as it reads (#10467).
    expect(scrubbedBody("2001%3Adb8%3A%3A1", [hashRule()])).toBe(
      scrubbedBody("2001:db8::1", [hashRule()]),
    );
    expect(scrubbedBody("203.0.113.7", [hashRule()])).toMatch(
      /^\[HASHED:[0-9a-f]{16}\]$/,
    );
    expect(isScrubHashToken("[HASHED:8c87b489]")).toBe(true);
    expect(item).toContain("8-character");
    expect(item).toContain("16-character");
  });

  it("hides the addresses the Email Address list item names, encoded or in any script, and masks an encoded one as the address it is (#10935, #10960)", () => {
    const item: string = listItemOf(
      page,
      "An Email Address rule hides what Data Security calls an email address.",
    );
    const redact: Array<{ rule: LogScrubRule; regex: ScrubRegExp }> = [
      scrubRule(LogScrubPatternType.Email, LogScrubAction.Redact),
    ];

    expect(inlineCodes(item)).toEqual([
      "张伟@example.com",
      "josé@example.com",
      "user@例え.jp",
      "jane%40example.com",
      "/signup?email=jane%40example.com",
      "jos%C3%A9%40example.com",
      "ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ",
      "＠",
    ]);
    expect(item).toContain(
      "**Mask** reads such an address decoded and in ASCII, so it keeps its first letter and the end of its domain",
    );
    // Typed in fullwidth, or with only its at sign so (#11385): hidden, masked as it reads.
    for (const address of [
      "ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ",
      "jane＠example.com",
    ]) {
      expect(scrubbedBody(`mail ${address}`, redact)).toBe("mail [REDACTED]");
      expect(
        scrubbedBody(address, [
          scrubRule(LogScrubPatternType.Email, LogScrubAction.Mask),
        ]),
      ).toBe("j***@***.com");
    }

    for (const address of [
      "张伟@example.com",
      "josé@example.com",
      "user@例え.jp",
      "jane%40example.com",
      // Its letters' UTF-8 bytes percent-encoded too (#11032).
      "jos%C3%A9%40example.com",
    ]) {
      expect({ address, stored: scrubbedBody(address, redact) }).toEqual({
        address,
        stored: "[REDACTED]",
      });
    }

    expect(scrubbedBody("/signup?email=jane%40example.com", redact)).toBe(
      "/signup?email=[REDACTED]",
    );
    expect(
      scrubbedBody("jane%40example.com", [
        scrubRule(LogScrubPatternType.Email, LogScrubAction.Mask),
      ]),
    ).toBe("j***@***.com");
  });

  it("hides the cards the Credit Card Number list item names, in any script's digits, and masks one's last four as ASCII digits (#10960)", () => {
    const item: string = listItemOf(
      page,
      "A Credit Card Number rule hides what Data Security calls a card number.",
    );
    const redact: Array<{ rule: LogScrubRule; regex: ScrubRegExp }> = [
      scrubRule(LogScrubPatternType.CreditCard, LogScrubAction.Redact),
    ];

    expect(inlineCodes(item)).toEqual([
      "４１１１ １１１１ １１１１ １１１１",
      "4111%201111%201111%201111",
      "4111+1111+1111+1111",
      "/pay?card=4111+1111+1111+1111",
      "next=%2Fpay%3Fcard%3D4111%2B1111%2B1111%2B1111",
      "４１１１－１１１１－１１１１－１１１１",
      "ー",
      "4111–1111–1111–1111",
      '{"payment": {"ref": 4111111111111111}}',
    ]);
    // Apart by another dash, read as a hyphen between two digits (#11385).
    expect(item).toContain(
      "or apart by another dash, read as a hyphen between two digits",
    );
    for (const card of [
      "4111\u20131111\u20131111\u20131111",
      "4111\u20121111\u20121111\u20121111",
      "4111\u22121111\u22121111\u22121111",
      "４１１１ー１１１１ー１１１１ー１１１１",
    ]) {
      expect({ card, left: scrubbedBody(card, redact) }).toEqual({
        card,
        left: "[REDACTED]",
      });
    }
    expect(scrubbedBody("４１１１ １１１１ １１１１ １１１１", redact)).toBe(
      "[REDACTED]",
    );
    // Typed wholly in fullwidth, its groups apart by fullwidth hyphens or ideographic spaces (#11115).
    expect(scrubbedBody("４１１１－１１１１－１１１１－１１１１", redact)).toBe(
      "[REDACTED]",
    );
    expect(scrubbedBody("４１１１　１１１１　１１１１　１１１１", redact)).toBe(
      "[REDACTED]",
    );
    expect(item).toContain(
      "a card typed wholly in fullwidth, its groups apart by fullwidth hyphens or ideographic spaces",
    );
    // In a URL, its groups apart by an escaped space or a form's "+", the rest of the URL kept (#11199).
    expect(scrubbedBody("4111%201111%201111%201111", redact)).toBe(
      "[REDACTED]",
    );
    expect(scrubbedBody("/pay?card=4111+1111+1111+1111", redact)).toBe(
      "/pay?card=[REDACTED]",
    );
    // In a query string written inside another's, its plus signs escaped (#11341).
    expect(scrubbedBody(`/login?${inlineCodes(item)[4]}`, redact)).toBe(
      "/login?next=%2Fpay%3Fcard%3D[REDACTED]",
    );
    // Sent as a number, as JSON writes one, under a key that names nothing (#11565).
    expect(
      LogScrubRuleService.scrubLog(
        { body: "", attributes: JSON.parse(inlineCodes(item)[8]!) },
        redact as never,
      )["attributes"],
    ).toEqual({ payment: { ref: "[REDACTED]" } });
    expect(item).toContain(
      "while a number that is no card, such as a timestamp or an id that fails a card's check digit, is kept",
    );
    expect(
      LogScrubRuleService.scrubLog(
        {
          body: "",
          attributes: { payment: { at: 1795000000000, ref: 4111111111111112 } },
        },
        redact as never,
      )["attributes"],
    ).toEqual({ payment: { at: 1795000000000, ref: 4111111111111112 } });
    expect(
      scrubbedBody("4111+1111+1111+1111", [
        scrubRule(LogScrubPatternType.CreditCard, LogScrubAction.Mask),
      ]),
    ).toBe("****-****-****-1111");
    // An American Express number, in groups of four, six and five.
    expect(scrubbedBody("card 3782 822463 10005", redact)).toBe(
      "card [REDACTED]",
    );
    // Arabic-Indic and Persian digits, and a card typed in two scripts.
    expect(scrubbedBody("٤١١١١١١١١١١١١١١١", redact)).toBe("[REDACTED]");
    expect(scrubbedBody("۴۱۱۱-۱۱۱۱-۱۱۱۱-۱۱۱۱", redact)).toBe("[REDACTED]");
    expect(scrubbedBody("４１１１ 1111 1111 1111", redact)).toBe("[REDACTED]");
    expect(
      scrubbedBody("４１１１ １１１１ １１１１ １１１１", [
        scrubRule(LogScrubPatternType.CreditCard, LogScrubAction.Mask),
      ]),
    ).toBe("****-****-****-1111");
  });

  it("hides what the Custom Regex list item says a custom pattern finds, encoded or in another script's digits, and masks it as it reads (#11031, #11033)", () => {
    const item: string = listItemOf(
      page,
      "A Custom Regex rule reads a value as Data Security reads it.",
    );
    const codes: Array<string> = inlineCodes(item);

    expect(codes).toEqual([
      "\\+44 \\d{2} \\d{4} \\d{4}",
      "%2B44%2020%207946%200958",
      "%2B44+20+7946+0958",
      "+٤٤ ٢٠ ٧٩٤٦ ٠٩٥٨",
      // Typed wholly in fullwidth (#11115).
      "＋４４ ２０ ７９４６ ０９５８",
      "DE44+5001+0517+5407+3249+31",
      // Typed in fullwidth letters (#11385).
      "ＤＥ４４　５００１　０５１７　５４０７　３２４９　３１",
      // A map read as its JSON text, its keys never changed (#11502).
      "123",
      '{"cvv": "123"}',
    ]);
    expect(item).toContain(
      "then with a number's fullwidth plus sign, hyphens, parentheses, full stops, slashes and ideographic spaces, and the other dashes between two digits, read as ASCII ones, then with every fullwidth letter, digit and sign read as its ASCII character",
    );

    const pattern: string = codes[0]!;
    const customOf: (action: string) => {
      rule: LogScrubRule;
      regex: ScrubRegExp;
    } = (action: string): { rule: LogScrubRule; regex: ScrubRegExp } => {
      const custom: { rule: LogScrubRule; regex: ScrubRegExp } = {
        rule: scrubRule(LogScrubPatternType.Custom, action).rule,
        regex: getRegexForPattern(
          LogScrubPatternType.Custom,
          pattern,
        ) as ScrubRegExp,
      };

      custom.rule.customRegex = pattern;

      return custom;
    };

    expect(checkScrubRuleCustomRegex(pattern)).toBeNull();

    for (const written of codes.slice(1, 5)) {
      expect({
        written,
        stored: scrubbedBody(`GET /callback?to=${written}&step=2`, [
          customOf(LogScrubAction.Redact),
        ]),
      }).toEqual({
        written,
        stored: "GET /callback?to=[REDACTED]&step=2",
      });
      // Masked as it reads: its first and last characters, in ASCII digits.
      expect(scrubbedBody(written, [customOf(LogScrubAction.Mask)])).toBe(
        scrubbedBody("+44 20 7946 0958", [customOf(LogScrubAction.Mask)]),
      );
    }

    expect(item).toContain(
      "The **Custom Regex** rules **Scrub It** makes for other data types, such as a GitHub token or an IBAN, read a value the same ways, so an IBAN typed into a form, such as `DE44+5001+0517+5407+3249+31`, or typed in fullwidth letters, such as `ＤＥ４４　５００１　０５１７　５４０７　３２４９　３１`, is hidden whole.",
    );

    /*
     * Scrub It's rule for a data type hides a number of that type sent as a
     * number, under any key, where Data Security finds the type in it; a
     * pattern a person wrote keeps the number (#11565).
     */
    expect(item).toContain(
      "Such a rule also hides a number of its data type sent as a number, under any key, where Data Security finds the type in it, such as a PESEL or a CPF",
    );
    expect(item).toContain(
      "A **Custom Regex** rule you wrote keeps a number sent as a number.",
    );

    const peselRule: ReturnType<typeof compileScrubRule> = compileScrubRule({
      _id: "0192f1a0-0000-7000-8000-000000115652",
      projectId: new ObjectID("0192f1a0-0000-7000-8000-000000115650"),
      patternType: LogScrubPatternType.Custom,
      customRegex: buildScrubPatternForDataType("pl-pesel")!,
      scrubAction: LogScrubAction.Redact,
      fieldsToScrub: LogScrubField.Both,
    } as never);
    const ownRule: ReturnType<typeof compileScrubRule> = compileScrubRule({
      _id: "0192f1a0-0000-7000-8000-000000115653",
      projectId: new ObjectID("0192f1a0-0000-7000-8000-000000115650"),
      patternType: LogScrubPatternType.Custom,
      customRegex: "\\b\\d{11}\\b",
      scrubAction: LogScrubAction.Redact,
      fieldsToScrub: LogScrubField.Both,
    } as never);
    // A PESEL of 1990-07-12 with its check digit, sent as a number.
    const pesel: number = 90071234561;

    expect(
      LogScrubRuleService.scrubLog(
        { body: "", attributes: { "payment.ref": pesel } },
        [peselRule] as never,
      )["attributes"],
    ).toEqual({ "payment.ref": "[REDACTED]" });
    expect(
      LogScrubRuleService.scrubLog(
        { body: "", attributes: { "payment.ref": pesel } },
        [ownRule] as never,
      )["attributes"],
    ).toEqual({ "payment.ref": pesel });

    // Scrub It's IBAN rule hides the IBAN a form wrote whole, the rest of the URL kept (#11199).
    const ibanPattern: string = buildScrubPatternForDataType("iban")!;
    const iban: { rule: LogScrubRule; regex: ScrubRegExp } = {
      rule: scrubRule(LogScrubPatternType.Custom, LogScrubAction.Redact).rule,
      regex: getRegexForPattern(
        LogScrubPatternType.Custom,
        ibanPattern,
      ) as ScrubRegExp,
    };

    iban.rule.customRegex = ibanPattern;
    expect(scrubbedBody(`GET /payout?iban=${codes[5]}&step=2`, [iban])).toBe(
      "GET /payout?iban=[REDACTED]&step=2",
    );

    /*
     * A list or a map read as the JSON text it is stored as (#11502): Scrub
     * It's card security code pattern finds the code beside the key that
     * names it there, and hides it in the value, never the key.
     */
    const cvvPattern: string = buildScrubPatternForDataType(
      "card-verification-code",
    )!;
    const cvv: { rule: LogScrubRule; regex: ScrubRegExp } = {
      rule: scrubRule(LogScrubPatternType.Custom, LogScrubAction.Redact).rule,
      regex: getRegexForPattern(
        LogScrubPatternType.Custom,
        cvvPattern,
      ) as ScrubRegExp,
    };

    cvv.rule.customRegex = cvvPattern;
    expect(item).toContain(
      "A list or a map is read as the JSON text it is stored as too, as Data Security reads it, and what the pattern finds there is hidden in the value's texts and numbers, never its keys",
    );
    expect(
      LogScrubRuleService.scrubLog(
        {
          body: "",
          attributes: { payment: JSON.parse(codes[8]!), note: codes[7]! },
        },
        [cvv] as never,
      )["attributes"],
    ).toEqual({ payment: { cvv: "[REDACTED]" }, note: "123" });
  });

  /*
   * #11115, #11114: what the Phone Number and SSN list item says those
   * rules hide - a number typed wholly in fullwidth, a national number or
   * nine digits beside the word that names them - and what it says they
   * keep, through the log rule ingest runs.
   */
  it("hides the phone and Social Security numbers its list item names, typed in fullwidth or beside their words, and keeps those it says it keeps", () => {
    const item: string = listItemOf(
      page,
      "A Phone Number or SSN rule hides what Data Security calls one.",
    );
    const phone: Array<{ rule: LogScrubRule; regex: ScrubRegExp }> = [
      scrubRule(LogScrubPatternType.PhoneNumber, LogScrubAction.Redact),
    ];
    const ssn: Array<{ rule: LogScrubRule; regex: ScrubRegExp }> = [
      scrubRule(LogScrubPatternType.SSN, LogScrubAction.Redact),
    ];

    expect(inlineCodes(item)).toEqual([
      "＋８１ ３－１２３４－５６７８",
      "５３６－２２－８７３１",
      "tel 02012345678",
      "tel 03-1234-5678",
      "SSN 536221234",
      "order 02012345678",
      "ref 536221234",
      "call 02031234567",
      "cell 104857600 bytes",
      "user.phone",
      "customer.ssn",
      "020 1234 5678",
      '[{"system": "phone", "value": "02012345678"}]',
      '[{"system": "phone", "value": 2012345678}]',
      "order.id",
      "＋８１ ３ー１２３４ー５６７８",
      "536–22–8731",
      "ＴＥＬ",
    ]);
    // In the groups its country writes it in, beside its word (#11493).
    expect(scrubbedBody("tel 03-1234-5678", phone)).toBe("tel [REDACTED]");
    // Call, cell and contact name a number only in a phrase or before its trunk prefix (#11496).
    expect(scrubbedBody("call 02031234567", phone)).toBe("call [REDACTED]");
    expect(scrubbedBody("cell 104857600 bytes", phone)).toBe(
      "cell 104857600 bytes",
    );
    expect(scrubbedBody("call me on 612345678 later", phone)).toBe(
      "call me on [REDACTED] later",
    );
    expect(item).toContain(
      "Call, cell and contact name a number only in a phrase such as call me on, cell number or contact number, or before a number with its trunk prefix",
    );

    // Typed wholly in fullwidth: hidden whole.
    expect(scrubbedBody("＋８１ ３－１２３４－５６７８", phone)).toBe(
      "[REDACTED]",
    );
    expect(scrubbedBody("５３６－２２－８７３１", ssn)).toBe("[REDACTED]");
    // Beside the word that names it: the number hidden, the word kept.
    expect(scrubbedBody("tel 02012345678", phone)).toBe("tel [REDACTED]");
    expect(scrubbedBody("SSN 536221234", ssn)).toBe("SSN [REDACTED]");
    // Beside no such word: kept.
    expect(scrubbedBody("order 02012345678", phone)).toBe("order 02012345678");
    expect(scrubbedBody("ref 536221234", ssn)).toBe("ref 536221234");
    // Under a key whose name names it, as Data Security reads a field (#11383).
    const attributesAfter: (
      attributes: JSONObject,
      rules: Array<{ rule: LogScrubRule; regex: ScrubRegExp }>,
    ) => JSONObject = (
      attributes: JSONObject,
      rules: Array<{ rule: LogScrubRule; regex: ScrubRegExp }>,
    ): JSONObject => {
      return LogScrubRuleService.scrubLog(
        { body: "sms sent", attributes },
        rules as never,
      )["attributes"] as JSONObject;
    };

    expect(attributesAfter({ "user.phone": "02012345678" }, phone)).toEqual({
      "user.phone": "[REDACTED]",
    });
    expect(
      attributesAfter(
        { "customer.ssn": "536221234", "applicant.ssn": 536221234 },
        ssn,
      ),
    ).toEqual({ "customer.ssn": "[REDACTED]", "applicant.ssn": "[REDACTED]" });
    // A whole value of a phone's shape under such a key.
    expect(attributesAfter({ "user.phone": "020 1234 5678" }, phone)).toEqual({
      "user.phone": "[REDACTED]",
    });
    // A list read as its JSON text: the number beside a word another value writes.
    expect(
      attributesAfter(
        {
          "patient.telecom": JSON.parse(
            '[{"system": "phone", "value": "02012345678"}]',
          ),
        },
        phone,
      ),
    ).toEqual({
      "patient.telecom": [{ system: "phone", value: "[REDACTED]" }],
    });
    // One sent as a number inside it, written as the rule's text (#11500).
    expect(
      attributesAfter(
        {
          "patient.telecom": JSON.parse(
            '[{"system": "phone", "value": 2012345678}]',
          ),
        },
        phone,
      ),
    ).toEqual({
      "patient.telecom": [{ system: "phone", value: "[REDACTED]" }],
    });
    expect(item).toContain("written as the rule's text");
    // Under a key that names nothing: kept, unless the own pattern finds it, as any ten digits.
    expect(attributesAfter({ "order.id": "02012345678" }, phone)).toEqual({
      "order.id": "02012345678",
    });
    expect(attributesAfter({ "order.id": "0201234567" }, phone)).toEqual({
      "order.id": "[REDACTED]",
    });
    expect(item).toContain("as it finds any ten digits");
    // Set apart by another dash, and beside a word typed in fullwidth (#11385).
    expect(scrubbedBody("＋８１ ３ー１２３４ー５６７８", phone)).toBe(
      "[REDACTED]",
    );
    expect(scrubbedBody("536–22–8731", ssn)).toBe("[REDACTED]");
    expect(scrubbedBody("ＴＥＬ　０３１２３４５６７８", phone)).toBe(
      "ＴＥＬ　[REDACTED]",
    );
    // Masked to its last four digits, in ASCII.
    expect(
      scrubbedBody("tel ０２０１２３４５６７８", [
        scrubRule(LogScrubPatternType.PhoneNumber, LogScrubAction.Mask),
      ]),
    ).toBe("tel ***-***-5678");
    expect(item).toContain(
      "**Mask** keeps the last four digits, written as ASCII digits.",
    );
  });

  /*
   * #11502: what the Postal Code and Coordinates list item says those
   * rules hide - a US ZIP code and one coordinate beside their words or
   * alone under their keys, as text or as a number, in a list or a map,
   * and a postcode typed into a form or in fullwidth - and what it says
   * they keep, through the log rule ingest runs.
   */
  it("hides the postal codes and coordinates its list item names, beside their words, under their keys and in lists and maps, and keeps those it says it keeps", () => {
    const item: string = listItemOf(
      page,
      "A Postal Code or Coordinates rule hides what Data Security calls one.",
    );
    const postal: Array<{ rule: LogScrubRule; regex: ScrubRegExp }> = [
      scrubRule(LogScrubPatternType.PostalCode, LogScrubAction.Redact),
    ];
    const coordinates: Array<{ rule: LogScrubRule; regex: ScrubRegExp }> = [
      scrubRule(LogScrubPatternType.Coordinates, LogScrubAction.Redact),
    ];
    const attributesAfter: (
      attributes: JSONObject,
      rules: Array<{ rule: LogScrubRule; regex: ScrubRegExp }>,
    ) => JSONObject = (
      attributes: JSONObject,
      rules: Array<{ rule: LogScrubRule; regex: ScrubRegExp }>,
    ): JSONObject => {
      return LogScrubRuleService.scrubLog(
        { body: "shipped", attributes },
        rules as never,
      )["attributes"] as JSONObject;
    };

    expect(inlineCodes(item)).toEqual([
      "zip 94107",
      "address.zip",
      "lat 37.77493",
      "location.lat",
      '{"zip": 94107}',
      "[51.50722, -0.12750]",
      "order 94107",
      "price.total",
      "postcode=SW1A+2AA",
      "ＳＷ１Ａ ２ＡＡ",
    ]);

    // Their own shapes, as a rule of the type's patterns hid them.
    expect(scrubbedBody("ship to SW1A 2AA", postal)).toBe("ship to [REDACTED]");
    expect(scrubbedBody("mail K1A 0B1 today", postal)).toBe(
      "mail [REDACTED] today",
    );
    expect(scrubbedBody("at 51.50722, -0.12750 now", coordinates)).toBe(
      "at [REDACTED] now",
    );
    // Beside the word that names it: hidden, the word kept, a ZIP+4 whole.
    expect(scrubbedBody("zip 94107", postal)).toBe("zip [REDACTED]");
    expect(scrubbedBody("zip code: 94107-1234", postal)).toBe(
      "zip code: [REDACTED]",
    );
    expect(scrubbedBody("lat 37.77493", coordinates)).toBe("lat [REDACTED]");
    expect(scrubbedBody("longitude -122.41942", coordinates)).toBe(
      "longitude [REDACTED]",
    );
    // Alone under a key that names it, sent as text or as a number.
    expect(
      attributesAfter(
        { "address.zip": "94107", "shipping.zip": 94107 },
        postal,
      ),
    ).toEqual({ "address.zip": "[REDACTED]", "shipping.zip": "[REDACTED]" });
    expect(
      attributesAfter(
        { "location.lat": 37.77493, "location.lng": "-122.41942" },
        coordinates,
      ),
    ).toEqual({ "location.lat": "[REDACTED]", "location.lng": "[REDACTED]" });
    // A list or a map read as its JSON text: a ZIP code under its key, a pair as two numbers.
    expect(
      attributesAfter({ shipping: JSON.parse('{"zip": 94107}') }, postal),
    ).toEqual({ shipping: { zip: "[REDACTED]" } });
    expect(
      attributesAfter(
        { route: JSON.parse("[51.50722, -0.12750]") },
        coordinates,
      ),
    ).toEqual({ route: ["[REDACTED]", "[REDACTED]"] });
    // Beside no such word, under a key that names nothing: kept.
    expect(scrubbedBody("order 94107", postal)).toBe("order 94107");
    expect(attributesAfter({ "order.id": "94107" }, postal)).toEqual({
      "order.id": "94107",
    });
    expect(attributesAfter({ "price.total": 37.77493 }, coordinates)).toEqual({
      "price.total": 37.77493,
    });
    // Typed into a form, or in fullwidth: hidden as written.
    expect(scrubbedBody("GET /x?postcode=SW1A+2AA&step=2", postal)).toBe(
      "GET /x?postcode=[REDACTED]&step=2",
    );
    expect(scrubbedBody("ＳＷ１Ａ ２ＡＡ", postal)).toBe("[REDACTED]");
  });

  it("says every pattern rule but the two that read keys reads only the attributes it lists under More fields, as the form draws it (#10751)", () => {
    const item: string = listItemOf(
      page,
      "A rule can name the attributes it reads.",
    );
    const field: string = between(
      scrubForm,
      'title: "Only in These Attributes",',
      "customValidation",
    );

    expect(item).toContain("**Only in These Attributes**, one a line");
    expect(item).toContain("**More fields**");
    expect(field).toContain("showIf: isPatternReadingValues");
    // Folded under More fields, as the help says: one a line, empty for every attribute.
    expect(field).toContain("getFoldedValue: getOnlyInAttributesFoldedValue");
    // Not Named Attributes, whose Attributes to Hide holds them, nor Sensitive Attribute Keys.
    expect(between(scrubForm, "const isPatternReadingValues", "};")).toContain(
      "!isNamedKeysPattern(values) &&\n    !isSensitiveKeysPattern(values)",
    );
    expect(
      between(scrubForm, "LOG_SCRUB_RULE_ONLY_IN_ATTRIBUTES_HELP", ");"),
    ).toContain(
      "Reads only these attributes, one key a line, or every attribute when empty.",
    );
    expect(inlineCodes(item)).toEqual(["db.password_old"]);
  });

  it("says Proven goes away when the rule changes what was proven, and stays for the same attributes in another order or case (#10751)", () => {
    const item: string = listItemOf(
      page,
      "A rule Data Security proved says so.",
    );
    const rule: Parameters<typeof getScrubRuleFingerprint>[0] = {
      signal: "log",
      patternType: LogScrubPatternType.Custom,
      customRegex: "ghp_[A-Za-z0-9]{36}",
      attributeKeys: ["db.password", "db.password_old"],
      scrubAction: LogScrubAction.Redact,
      fieldsToScrub: LogScrubField.Attributes,
      serviceId: ObjectID.generate().toString(),
    };
    const proven: string = getScrubRuleFingerprint(rule);

    expect(item).toContain(
      "Change what it finds, the attributes it reads, how it scrubs, what it scrubs or its service, and **Proven** goes away. The same attributes in another order or case keep it.",
    );

    // What it finds, the attributes it reads, how and what it scrubs, its service.
    for (const changed of [
      { customRegex: "ghp_[A-Za-z0-9]{40}" },
      { attributeKeys: ["db.password"] },
      { scrubAction: LogScrubAction.Hash },
      { fieldsToScrub: LogScrubField.Both },
      { serviceId: ObjectID.generate().toString() },
    ]) {
      expect(getScrubRuleFingerprint({ ...rule, ...changed })).not.toBe(proven);
    }

    expect(
      getScrubRuleFingerprint({
        ...rule,
        attributeKeys: ["DB.Password_Old", "db.password"],
      }),
    ).toBe(proven);
  });

  it("masks each kind of value the way the Mask row says", () => {
    const mask: (patternType: string, value: string) => string = (
      patternType: string,
      value: string,
    ): string => {
      return scrubbedBody(value, [scrubRule(patternType, LogScrubAction.Mask)]);
    };

    expect(mask(LogScrubPatternType.CreditCard, "4111 1111 1111 1234")).toBe(
      "****-****-****-1234",
    );
    expect(mask(LogScrubPatternType.SSN, "123-45-6789")).toBe("***-**-6789");
    expect(mask(LogScrubPatternType.PhoneNumber, "555-123-4567")).toBe(
      "***-***-4567",
    );
    // An IP address is hidden completely: its shape, and none of its digits.
    expect(mask(LogScrubPatternType.IPAddress, "203.0.113.7")).toBe(
      "***.***.***.***",
    );
    expect(mask(LogScrubPatternType.IPAddress, "2001:db8::1")).toBe(
      "****:****:****:****:****:****:****:****",
    );
    // A postal code and a coordinate keep their first and last characters (#11502).
    expect(mask(LogScrubPatternType.PostalCode, "SW1A 2AA")).toBe("S******A");
    expect(mask(LogScrubPatternType.PostalCode, "zip 94107")).toBe("zip 9***7");
    expect(mask(LogScrubPatternType.Coordinates, "lat 37.77493")).toBe(
      "lat 3******3",
    );
    expect(
      between(page, "| **Mask** |", "|\n").includes(
        "a custom match, a postal code, a coordinate or a secret value its first and last characters",
      ),
    ).toBe(true);

    // A sensitive value keeps its first and last characters.
    const secret: JSONObject = LogScrubRuleService.scrubLog(
      { body: "", attributes: { api_key: "abcdef" } },
      [
        scrubRule(LogScrubPatternType.SensitiveKeys, LogScrubAction.Mask),
      ] as never,
    );

    expect((secret["attributes"] as JSONObject)["api_key"]).toBe("a****f");
  });

  it("names the fields a rule scrubs, the default first, as the form draws them", () => {
    expect(
      allMatches(
        between(scrubForm, "LOG_SCRUB_RULE_FORM_OPTIONS", "fieldsToScrubHelp"),
        LABEL_PROPERTY,
      ),
    ).toEqual(["Both (Body & Attributes)", "Body Only", "Attributes Only"]);
    expect(
      allMatches(
        between(
          scrubForm,
          "TRACE_SCRUB_RULE_FORM_OPTIONS",
          "fieldsToScrubHelp",
        ),
        LABEL_PROPERTY,
      ),
    ).toEqual([
      "All (Name, Attributes & Events)",
      "Span Name Only",
      "Attributes Only",
      "Event Attributes Only",
    ]);
    expect(page).toContain(
      "**Fields to Scrub** is **Both (Body & Attributes)** for a log rule unless you pick **Body Only** or **Attributes Only**, and **All (Name, Attributes & Events)** for a span rule unless you pick **Span Name Only**, **Attributes Only** or **Event Attributes Only**.",
    );
  });

  it("scrubs a span's link attributes with the span's own attributes, never with its name or events alone", () => {
    const span: () => JSONObject = (): JSONObject => {
      return {
        name: "GET /cart",
        attributes: {},
        events: [],
        links: [
          {
            traceId: "0af7651916cd43dd8448eb211c80319c",
            spanId: "b7ad6b7169203331",
            attributes: { "peer.user": "jane@example.com" },
          },
        ],
      };
    };
    const linkAfter: (fields: string) => unknown = (
      fields: string,
    ): unknown => {
      const scrubbed: JSONObject = TraceScrubRuleService.scrubSpan(span(), [
        traceScrubRule(TraceScrubPatternType.Email, fields),
      ] as never);

      return ((scrubbed["links"] as JSONArray)[0]!["attributes"] as JSONObject)[
        "peer.user"
      ];
    };

    expect({
      all: linkAfter(TraceScrubField.All),
      attributes: linkAfter(TraceScrubField.Attributes),
      name: linkAfter(TraceScrubField.Name),
      events: linkAfter(TraceScrubField.Events),
    }).toEqual({
      all: "[REDACTED]",
      attributes: "[REDACTED]",
      name: "jane@example.com",
      events: "jane@example.com",
    });
    expect(page).toContain(
      "or **Event Attributes Only**. The attributes of a span's links are scrubbed with the span's own attributes, and **All (Name, Attributes & Events)** also scrubs a span's status message and its events' names.",
    );
  });

  // Issue #6513: the texts no rule read before.
  it("scrubs a span's status message and its events' names under All, and under no other choice", () => {
    const after: (fields: string) => JSONObject = (
      fields: string,
    ): JSONObject => {
      return TraceScrubRuleService.scrubSpan(
        {
          name: "GET /cart",
          statusMessage: "card declined for jane@example.com",
          attributes: {},
          events: [{ name: "retry for jane@example.com", attributes: {} }],
          links: [],
        },
        [traceScrubRule(TraceScrubPatternType.Email, fields)] as never,
      );
    };
    const read: (row: JSONObject) => Array<unknown> = (
      row: JSONObject,
    ): Array<unknown> => {
      return [row["statusMessage"], (row["events"] as JSONArray)[0]!["name"]];
    };

    expect({
      all: read(after(TraceScrubField.All)),
      name: read(after(TraceScrubField.Name)),
      attributes: read(after(TraceScrubField.Attributes)),
      events: read(after(TraceScrubField.Events)),
    }).toEqual({
      all: ["card declined for [REDACTED]", "retry for [REDACTED]"],
      name: [
        "card declined for jane@example.com",
        "retry for jane@example.com",
      ],
      attributes: [
        "card declined for jane@example.com",
        "retry for jane@example.com",
      ],
      events: [
        "card declined for jane@example.com",
        "retry for jane@example.com",
      ],
    });
  });

  it("a Sensitive Attribute Keys rule reads keys, whatever its fields say: in attributes, and in a log's JSON body", () => {
    const body: string = JSON.stringify({ user: "jane", password: "hunter2" });
    const row: JSONObject = LogScrubRuleService.scrubLog(
      { body: body, attributes: { api_key: "abc" } },
      [
        scrubRule(
          LogScrubPatternType.SensitiveKeys,
          LogScrubAction.Redact,
          LogScrubField.Body,
        ),
      ] as never,
    );

    expect((row["attributes"] as JSONObject)["api_key"]).toBe("[REDACTED]");
    expect(row["body"]).toBe(
      JSON.stringify({ user: "jane", password: "[REDACTED]" }),
    );
    expect(page).toContain(
      "A **Sensitive Attribute Keys** rule reads keys, so it always scrubs the values under them: in attributes, and in a log's JSON body.",
    );
  });

  it("reads every text inside a list, a list of lists and a key-value list, keeping the value's shape", () => {
    // Attributes as ingest reads them from OTLP, a fresh copy for each rule.
    const attributes: () => JSONObject = (): JSONObject => {
      return TelemetryUtil.getAttributes({
        prefixKeysWithString: "",
        items: [
          {
            key: "http.request.header.x-user",
            value: {
              arrayValue: {
                values: [
                  { stringValue: "jane@example.com" },
                  { stringValue: "web" },
                ],
              },
            },
          },
          {
            key: "matrix",
            value: {
              arrayValue: {
                values: [
                  {
                    arrayValue: {
                      values: [{ stringValue: "jane@example.com" }],
                    },
                  },
                  {
                    arrayValue: {
                      values: [{ doubleValue: 1.5 }, { boolValue: true }],
                    },
                  },
                ],
              },
            },
          },
          {
            key: "contacts",
            value: {
              arrayValue: {
                values: [
                  {
                    kvlistValue: {
                      values: [
                        {
                          key: "email",
                          value: { stringValue: "jane@example.com" },
                        },
                        { key: "password", value: { stringValue: "hunter2" } },
                      ],
                    },
                  },
                ],
              },
            },
          },
        ] as JSONArray,
      }) as JSONObject;
    };

    expect(scrubbedAttributes(attributes(), LogScrubPatternType.Email)).toEqual(
      {
        "http.request.header.x-user": ["[REDACTED]", "web"],
        matrix: [["[REDACTED]"], [1.5, true]],
        contacts: [
          { "contacts.email": "[REDACTED]", "contacts.password": "hunter2" },
        ],
      },
    );
    // A Sensitive Attribute Keys rule reads the keys inside the value too.
    expect(
      scrubbedAttributes(attributes(), LogScrubPatternType.SensitiveKeys)[
        "contacts"
      ],
    ).toEqual([
      {
        "contacts.email": "jane@example.com",
        "contacts.password": "[REDACTED]",
      },
    ]);
    // The span engine reads them the same way.
    expect(
      TraceScrubRuleService.scrubSpan(
        { name: "", attributes: attributes(), events: [], links: [] },
        [
          traceScrubRule(
            TraceScrubPatternType.Email,
            TraceScrubField.Attributes,
          ),
        ] as never,
      )["attributes"],
    ).toEqual(scrubbedAttributes(attributes(), LogScrubPatternType.Email));
    expect(page).toContain(
      "- **Lists and nested values are read too.** A rule reads every text inside a list, a list of lists or a key-value list, such as the values of an HTTP header, and keeps the value's shape: numbers and true or false stay as they are, but for a number a pattern rule finds its data type in, such as a phone number sent as a number beside the key that names it, which is written as the rule's text. A **Sensitive Attribute Keys** rule also reads the keys inside a value, so the `password` inside a key-value list is hidden too, and hides a number under such a key where Data Security finds data in it, such as a card or an SSN sent as a number, `{\"card_number\": 4111111111111111}`, while a count, a time or an AI call's token counts under one stay numbers.",
    );

    // A number under a key that looks secret, hidden where Data Security finds data in it (#11565).
    expect(
      LogScrubRuleService.scrubLog(
        {
          body: "",
          attributes: {
            ...(JSON.parse('{"card_number": 4111111111111111}') as JSONObject),
            ssn: 536221234,
            "gen_ai.usage.input_tokens": 1234,
          },
        },
        [
          scrubRule(LogScrubPatternType.SensitiveKeys, LogScrubAction.Redact),
        ] as never,
      )["attributes"],
    ).toEqual({
      card_number: "[REDACTED]",
      ssn: "[REDACTED]",
      "gen_ai.usage.input_tokens": 1234,
    });

    // A number the rule finds its type in is written as its text; one it finds nothing in stays a number (#11500).
    expect(
      LogScrubRuleService.scrubLog(
        {
          body: "",
          attributes: {
            contacts: [{ system: "phone", value: 2012345678 }],
            sizes: [104857600, true],
          },
        },
        [
          scrubRule(LogScrubPatternType.PhoneNumber, LogScrubAction.Redact),
        ] as never,
      )["attributes"],
    ).toEqual({
      contacts: [{ system: "phone", value: "[REDACTED]" }],
      sizes: [104857600, true],
    });
  });

  it("stores a log body sent as a map or a list as its JSON text, which a pattern rule scrubs and a keys rule reads", () => {
    const body: string = JSON.stringify({
      kvlistValue: {
        values: [
          { key: "user", value: { stringValue: "jane@example.com" } },
          { key: "password", value: { stringValue: "hunter2" } },
        ],
      },
    });

    expect(logsIngest).toContain('body = JSON.stringify(log["body"] || "");');
    expect(
      scrubbedBody(body, [
        scrubRule(LogScrubPatternType.Email, LogScrubAction.Redact),
      ]),
    ).toBe(body.replace("jane@example.com", "[REDACTED]"));
    // Issue #6513: the keys inside it, and those of a body written as JSON.
    expect(
      scrubbedBody(body, [
        scrubRule(LogScrubPatternType.SensitiveKeys, LogScrubAction.Redact),
      ]),
    ).toBe(body.replace('"hunter2"', '"[REDACTED]"'));
    expect(
      scrubbedBody('{"user":"jane","password":"hunter2"}', [
        scrubRule(LogScrubPatternType.SensitiveKeys, LogScrubAction.Redact),
      ]),
    ).toBe('{"user":"jane","password":"[REDACTED]"}');
    expect(page).toContain(
      "A log body sent as a map or a list is stored as its JSON text, and a **Sensitive Attribute Keys** rule reads the keys inside it, as it does in a body written as JSON.",
    );

    /*
     * Issue #8923: the body stays JSON. An address right after a line
     * break - written `\n` in the JSON text - is found after it, not with
     * the escape's letter; a card number at the start of a line is found
     * at all; and a number a rule matches becomes a string.
     */
    const lines: string = JSON.stringify({
      message: "line one\njane@example.com",
      paid: "with\n4111 1111 1111 1111",
      phone: 5551234567,
    });

    expect(
      JSON.parse(
        scrubbedBody(lines, [
          scrubRule(LogScrubPatternType.Email, LogScrubAction.Redact),
          scrubRule(LogScrubPatternType.CreditCard, LogScrubAction.Redact),
          scrubRule(LogScrubPatternType.PhoneNumber, LogScrubAction.Redact),
        ]),
      ),
    ).toEqual({
      message: "line one\n[REDACTED]",
      paid: "with\n[REDACTED]",
      phone: "[REDACTED]",
    });

    // So does an attribute written as JSON.
    const messages: string = JSON.stringify([
      { role: "user", content: "mail me\njane@example.com" },
    ]);

    expect(
      JSON.parse(
        scrubbedAttributes(
          { "gen_ai.input.messages": messages } as JSONObject,
          LogScrubPatternType.Email,
        )["gen_ai.input.messages"] as string,
      ),
    ).toEqual([{ role: "user", content: "mail me\n[REDACTED]" }]);
    expect(page).toContain(
      "A pattern rule keeps such a body JSON, and an attribute written as JSON too, such as an AI call's messages: it reads the text as your application wrote it, an escape such as `\\n` read as the line break it stands for, and replaces what it finds only inside its texts and numbers.",
    );
  });

  // Issue #8924: a record's own session id, which its column keeps.
  it("keeps the session.id that holds a record's session, and hides a login session", () => {
    const row: JSONObject = LogScrubRuleService.scrubLog(
      {
        body: "",
        sessionId: "5f2c9e1a7b3d4c6e8f0a1b2c3d4e5f60",
        attributes: {
          "resource.session.id": "5f2c9e1a7b3d4c6e8f0a1b2c3d4e5f60",
          session_id: "login-1",
          sessionid: "login-2",
          "http.request.header.cookie": "theme=dark",
        },
      },
      [
        scrubRule(LogScrubPatternType.SensitiveKeys, LogScrubAction.Redact),
      ] as never,
    );

    expect(row["attributes"]).toEqual({
      "resource.session.id": "5f2c9e1a7b3d4c6e8f0a1b2c3d4e5f60",
      session_id: "[REDACTED]",
      sessionid: "[REDACTED]",
      "http.request.header.cookie": "[REDACTED]",
    });

    // An AI call's conversation id the same way.
    const span: JSONObject = TraceScrubRuleService.scrubSpan(
      {
        name: "chat",
        llmConversationId: "chat-1",
        attributes: { "langfuse.session.id": "chat-1" },
        events: [],
        links: [],
      },
      [
        traceScrubRule(
          TraceScrubPatternType.SensitiveKeys,
          TraceScrubField.All,
        ),
      ] as never,
    );

    expect((span["attributes"] as JSONObject)["langfuse.session.id"]).toBe(
      "chat-1",
    );
    expect(page).toContain(
      "- **A record's session id is kept.** A **Sensitive Attribute Keys** rule hides a login session, such as a `session_id`, a `sessionid` or a cookie, but keeps `session.id` when it holds the session the log or span belongs to: the random id [Session Replay](/docs/telemetry/session-replay) files the record under, which the record keeps as its session either way. An AI call's conversation id is kept the same way. Don't send a login session's secret as `session.id`.",
    );
  });

  it("reads a value too deep or too large as its JSON text, at the bounds the page names", () => {
    const deepest: unknown = nested("jane@example.com", SCRUB_MAX_VALUE_DEPTH);
    const tooDeep: unknown = nested(
      "jane@example.com",
      SCRUB_MAX_VALUE_DEPTH + 1,
    );
    const tooLarge: Array<string> = new Array<string>(
      SCRUB_MAX_NESTED_VALUES_PER_RECORD + 1,
    ).fill("jane@example.com");
    const redact: (value: unknown) => unknown = (value: unknown): unknown => {
      return JSON.parse(
        JSON.stringify(value).split("jane@example.com").join("[REDACTED]"),
      );
    };

    // Each value alone in its record.
    expect(
      scrubbedAttributes(
        { value: deepest } as JSONObject,
        LogScrubPatternType.Email,
      )["value"],
    ).toEqual(redact(deepest));
    expect(
      scrubbedAttributes(
        { value: tooDeep } as JSONObject,
        LogScrubPatternType.Email,
      )["value"],
    ).toBe(JSON.stringify(redact(tooDeep)));
    expect(
      scrubbedAttributes(
        { value: tooLarge } as JSONObject,
        LogScrubPatternType.Email,
      )["value"],
    ).toBe(JSON.stringify(redact(tooLarge)));

    // Held as text, a value is hidden whole when it names a secret.
    expect(
      scrubbedAttributes(
        {
          notes: nested("the token is abc", SCRUB_MAX_VALUE_DEPTH + 1),
          plain: nested("nothing to hide", SCRUB_MAX_VALUE_DEPTH + 1),
        } as JSONObject,
        LogScrubPatternType.SensitiveKeys,
      ),
    ).toEqual({
      notes: "[REDACTED]",
      plain: JSON.stringify(
        nested("nothing to hide", SCRUB_MAX_VALUE_DEPTH + 1),
      ),
    });

    expect(page).toContain(
      `A value nested more than ${SCRUB_MAX_VALUE_DEPTH} levels deep, or one that would take a record past ${SCRUB_MAX_NESTED_VALUES_PER_RECORD.toLocaleString("en-US")} values inside its lists and maps, is read and stored as its JSON text. A pattern rule scrubs what it finds in that text, and a **Sensitive Attribute Keys** rule hides the whole value when a word such as \`password\` or \`token\` appears in it.`,
    );

    // Issue #6513: in a log body, only the part past the bounds is text.
    const body: string = JSON.stringify({
      user: { password: "hunter2" },
      deep: nested({ token: "t-1" }, SCRUB_MAX_VALUE_DEPTH + 1),
      notes: nested("nothing to hide", SCRUB_MAX_VALUE_DEPTH + 1),
    });

    expect(
      JSON.parse(
        scrubbedBody(body, [
          scrubRule(LogScrubPatternType.SensitiveKeys, LogScrubAction.Redact),
        ]),
      ),
    ).toEqual({
      user: { password: "[REDACTED]" },
      deep: nested("[REDACTED]", SCRUB_MAX_VALUE_DEPTH - 1),
      notes: nested("nothing to hide", SCRUB_MAX_VALUE_DEPTH + 1),
    });
    // Issue #8993: so in JSON held in a string, an attribute's.
    expect(
      JSON.parse(
        scrubbedAttributes(
          { "request.body": body } as JSONObject,
          LogScrubPatternType.SensitiveKeys,
        )["request.body"] as string,
      ),
    ).toEqual({
      user: { password: "[REDACTED]" },
      deep: nested("[REDACTED]", SCRUB_MAX_VALUE_DEPTH - 1),
      notes: nested("nothing to hide", SCRUB_MAX_VALUE_DEPTH + 1),
    });
    expect(page).toContain(
      "In a log body, and in JSON held in a string, only the part past these bounds is read as text: the rest is still read key by key.",
    );
  });

  // Issue #8993: the keys of a JSON text held in a string.
  it("reads JSON held in a string, as deep as the page says, and changes nothing but the hidden values", () => {
    const requestBody: string =
      '{ "user": "jane", "password": "hunter2", "id": 12345678901234567890 }';

    expect(
      scrubbedAttributes(
        { "http.request.body": requestBody } as JSONObject,
        LogScrubPatternType.SensitiveKeys,
      )["http.request.body"],
    ).toBe(requestBody.replace('"hunter2"', '"[REDACTED]"'));

    // A Fluentd record's log line inside a log body.
    const record: string = JSON.stringify({
      log: '{"level":"info","password":"hunter2"}',
      stream: "stdout",
    });

    expect(
      scrubbedBody(record, [
        scrubRule(LogScrubPatternType.SensitiveKeys, LogScrubAction.Redact),
      ]),
    ).toBe(record.replace('\\"hunter2\\"', '\\"[REDACTED]\\"'));

    // As deep as the page says, and deeper read as text.
    let chain: string = '{"password":"hunter2","user":"jane"}';

    for (
      let level: number = 0;
      level < MAX_JSON_TEXTS_INSIDE_STRINGS;
      level++
    ) {
      chain = JSON.stringify({ payload: chain });
    }

    let read: unknown = JSON.parse(
      scrubbedAttributes(
        { chain: chain } as JSONObject,
        LogScrubPatternType.SensitiveKeys,
      )["chain"] as string,
    );

    for (
      let level: number = 0;
      level < MAX_JSON_TEXTS_INSIDE_STRINGS;
      level++
    ) {
      read = JSON.parse((read as Record<string, string>)["payload"]!);
    }

    expect(read).toEqual({ password: "[REDACTED]", user: "jane" });

    const deeper: string = JSON.stringify({ payload: chain });

    expect(
      scrubbedAttributes(
        { chain: deeper } as JSONObject,
        LogScrubPatternType.SensitiveKeys,
      )["chain"],
    ).not.toContain("hunter2");

    // A text that only looks like JSON is left as it is.
    expect(
      scrubbedAttributes(
        { note: "{token}" } as JSONObject,
        LogScrubPatternType.SensitiveKeys,
      ),
    ).toEqual({ note: "{token}" });

    expect(page).toContain(
      `- **JSON held in a string is read too.** A text that is JSON of its own, such as an attribute \`http.request.body\` holding \`{"password":"hunter2"}\`, or a Fluentd record's \`log\` line inside a log body, is read as JSON, up to ${MAX_JSON_TEXTS_INSIDE_STRINGS} levels of JSON one inside another, and deeper as text. A **Sensitive Attribute Keys** rule hides the values under the keys in it that look secret, and nothing else: its numbers, spaces and other texts stay as your application wrote them. A text that only looks like JSON, such as \`{token}\`, is left as it is.`,
    );
  });

  it("scrubs exceptions with their records, and session replays with the log rules", () => {
    expect(logsIngest).toContain("so scrubbed secrets never reach the");
    expect(
      readPackageFile(
        "App/FeatureSet/Telemetry/Services/TraceScrubRuleService.ts",
      ),
    ).toContain("public static scrubExceptionContent(");
    expect(
      readPackageFile(
        "App/FeatureSet/Telemetry/Services/SessionReplayScrubService.ts",
      ),
    ).toContain(
      "return getScrubRulesOfRecord(\n      await LogScrubRuleService.loadScrubRules(projectId),\n      rumApplicationId,\n    );",
    );
    // A replay belongs to a RUM application, never a service (#10433).
    expect(page).toContain(
      "**Session replays are scrubbed too.** Log scrub rules for every service also run over session replay recordings, behind the masking the recorder does in the browser.",
    );
  });

  /*
   * #11501, #11500: a session replay's form field is read under what names
   * it - its name, id, autocomplete and type - in the field, in what was
   * typed into it and in a mutation of it, and a number a custom event
   * sends under a key that names its type is hidden, as the list item says.
   */
  it("reads a recording's form fields under their names, and a custom event's number under its key, as the list item says", async () => {
    const item: string = listItemOf(page, "Session replays are scrubbed too.");

    expect(inlineCodes(item)).toEqual([
      '<input name="phone">',
      '{"phone": 2012345678}',
    ]);
    expect(item).toContain(
      "A form field's value, and what is typed into it, is read under the field's name, id, autocomplete and type, as a log's value is under its key",
    );

    const events: Array<JSONObject> = [
      {
        type: 2,
        data: {
          node: {
            type: 0,
            id: 1,
            childNodes: [
              {
                type: 2,
                tagName: "input",
                id: 10,
                attributes: { name: "phone", value: "020 3123 4567" },
                childNodes: [],
              },
              {
                type: 2,
                tagName: "input",
                id: 11,
                attributes: { type: "password", value: "hunter2!" },
                childNodes: [],
              },
              {
                type: 2,
                tagName: "input",
                id: 12,
                attributes: { name: "search", value: "020 3123 4567" },
                childNodes: [],
              },
            ],
          },
        },
      },
      { type: 3, data: { source: 5, id: 10, text: "020 3123 4567" } },
      { type: 3, data: { source: 5, id: 11, text: "hunter2!" } },
      {
        type: 5,
        data: { tag: "checkout", payload: JSON.parse(inlineCodes(item)[1]!) },
      },
    ];

    await SessionReplayScrubService.scrubEvents(events, [
      scrubRule(LogScrubPatternType.PhoneNumber, LogScrubAction.Redact),
      scrubRule(LogScrubPatternType.SensitiveKeys, LogScrubAction.Redact),
    ] as never);

    const fields: Array<JSONObject> = (
      (events[0]!["data"] as JSONObject)["node"] as JSONObject
    )["childNodes"] as Array<JSONObject>;

    expect(
      fields.map((field: JSONObject): unknown => {
        return (field["attributes"] as JSONObject)["value"];
      }),
    ).toEqual(["[REDACTED]", "[REDACTED]", "020 3123 4567"]);
    expect((events[1]!["data"] as JSONObject)["text"]).toBe("[REDACTED]");
    expect((events[2]!["data"] as JSONObject)["text"]).toBe("[REDACTED]");
    expect((events[3]!["data"] as JSONObject)["payload"]).toEqual({
      phone: "[REDACTED]",
    });
  });

  /*
   * #11563: a recording reaches OneUptime in parts, cut by the recorder's
   * timer, and a field's names are remembered for the session: what is
   * typed into a field one part serialized is read under them in a later
   * part. #11565: a card a custom event sends as a number, under any key.
   */
  it("reads what is typed into a field one part of a recording showed under its names in every part after it, as the list item says", async () => {
    const item: string = listItemOf(page, "Session replays are scrubbed too.");

    expect(item).toContain(
      "A recording reaches OneUptime in parts, and a field's names are remembered for the session, so what is typed into a field that one part showed is read under them in every part after it.",
    );
    expect(item).toContain("and so is a card sent as a number under any key");

    const rules: unknown = [
      scrubRule(LogScrubPatternType.PhoneNumber, LogScrubAction.Redact),
      scrubRule(LogScrubPatternType.SensitiveKeys, LogScrubAction.Redact),
      scrubRule(LogScrubPatternType.CreditCard, LogScrubAction.Redact),
    ];
    const firstPart: Array<JSONObject> = [
      {
        type: 2,
        data: {
          node: {
            type: 0,
            id: 1,
            childNodes: [
              {
                type: 2,
                tagName: "input",
                id: 10,
                attributes: { name: "phone" },
                childNodes: [],
              },
              {
                type: 2,
                tagName: "input",
                id: 11,
                attributes: { type: "password" },
                childNodes: [],
              },
            ],
          },
        },
      },
    ];
    const laterPart: () => Array<JSONObject> = (): Array<JSONObject> => {
      return [
        { type: 3, data: { source: 5, id: 10, text: "020 3123 4567" } },
        { type: 3, data: { source: 5, id: 11, text: "hunter2!" } },
        {
          type: 5,
          data: { tag: "checkout", payload: { ref: 4111111111111111 } },
        },
      ];
    };
    const textsOf: (events: Array<JSONObject>) => Array<unknown> = (
      events: Array<JSONObject>,
    ): Array<unknown> => {
      return [
        (events[0]!["data"] as JSONObject)["text"],
        (events[1]!["data"] as JSONObject)["text"],
        ((events[2]!["data"] as JSONObject)["payload"] as JSONObject)["ref"],
      ];
    };

    // The session's fields, as ingest carries them from one part to the next.
    const session: SessionReplayFormFieldNames =
      new SessionReplayFormFieldNames();
    const later: Array<JSONObject> = laterPart();

    await SessionReplayScrubService.scrubEvents(
      firstPart,
      rules as never,
      session,
    );
    await SessionReplayScrubService.scrubEvents(later, rules as never, session);

    expect(textsOf(later)).toEqual(["[REDACTED]", "[REDACTED]", "[REDACTED]"]);

    // A part read with no session's fields knows no field's names: what was typed in it stays.
    const alone: Array<JSONObject> = laterPart();

    await SessionReplayScrubService.scrubEvents(alone, rules as never);

    expect(textsOf(alone)).toEqual(["020 3123 4567", "hunter2!", "[REDACTED]"]);
  });

  // Issue #10433: a rule for one service, and what a rule would break.
  it("says a rule can be for one service, and that the form says what it would break", () => {
    expect(scrubForm).toContain('title: "Only for one service"');
    expect(scrubForm).toContain("service: true,");
    // The service is in the form's folded section, which is titled More fields.
    expect(scrubForm).toContain("getAdvancedFormSection<LogScrubRule>({");
    expect(page).toContain(
      "- **A rule can be for one service.** Under **More fields**, pick the service in **Only for one service**: the rule scrubs that service's records, and other services' records stay as they are.",
    );
    expect(page).toContain(
      "- **The form says what a rule would change for others.** Before you create a rule, and when you turn one on,",
    );

    for (const rulesPage of [
      "Pages/Logs/Settings/ScrubRules.tsx",
      "Pages/Traces/Settings/ScrubRules.tsx",
    ]) {
      const code: string = readDashboardSource(rulesPage);

      expect(code).toContain('title: "Scope"');
      expect(code).toContain("<ScrubRuleReadersPreview");
      expect(code).toContain("getRowConfirmation:");
    }
  });

  // Issue #9039: a syslog line's raw copies.
  it("puts a syslog line's raw copies together again from what the rules left of its parts", () => {
    const httpIngest: string = readPackageFile(
      "App/FeatureSet/Telemetry/Services/SyslogIngestService.ts",
    );
    const probeIngest: string = readPackageFile(
      "App/FeatureSet/Telemetry/Services/ProbeSyslogIngestService.ts",
    );

    // Both ways keep the structured data; syslog posted over HTTP, the line.
    expect(httpIngest).toContain("[SyslogAttribute.Raw]: parsed.raw,");
    expect(httpIngest).toContain(
      "attributes[SyslogAttribute.StructuredRaw] = parsed.structuredDataRaw;",
    );
    expect(probeIngest).toContain(
      "attributes[SyslogAttribute.StructuredRaw] = read.structuredDataRaw;",
    );
    expect(probeIngest).not.toContain("SyslogAttribute.Raw]");

    // Both scrub through SyslogRawCopies, before a pipeline reads the copies.
    for (const source of [httpIngest, probeIngest]) {
      const scrubbed: number = source.indexOf("SyslogRawCopies.scrubLog(");

      expect(scrubbed).toBeGreaterThan(-1);
      expect(scrubbed).toBeLessThan(
        source.indexOf("LogPipelineService.processLog("),
      );
    }

    // A line's row as syslog posted over HTTP builds it, after the rules.
    const scrubbedRow: (
      line: string,
      rules: Array<{ rule: LogScrubRule; regex: ScrubRegExp }>,
    ) => JSONObject = (
      line: string,
      rules: Array<{ rule: LogScrubRule; regex: ScrubRegExp }>,
    ): JSONObject => {
      const parsed: ParsedSyslogMessage = parseSyslogMessage(
        line,
      ) as ParsedSyslogMessage;
      const attributes: JSONObject = {
        [SyslogAttribute.Raw]: parsed.raw,
        [SyslogAttribute.Hostname]: parsed.hostname!,
        [SyslogAttribute.AppName]: parsed.appName!,
        [SyslogAttribute.StructuredRaw]: parsed.structuredDataRaw!,
      };

      for (const [sdId, params] of Object.entries(
        parsed.structuredData || {},
      )) {
        for (const [name, value] of Object.entries(params)) {
          attributes[syslogStructuredDataAttributeKey(sdId, name)] = value;
        }
      }

      return SyslogRawCopies.scrubLog({
        logRow: { body: parsed.message, attributes: attributes },
        line: parsed,
        scrub: (row: JSONObject): JSONObject => {
          return LogScrubRuleService.scrubLog(row, rules as never);
        },
      });
    };
    const header: string =
      "<165>1 2026-11-16T10:11:12.003Z web-01 checkout - -";
    const rules: Array<{ rule: LogScrubRule; regex: ScrubRegExp }> = [
      scrubRule(LogScrubPatternType.SensitiveKeys, LogScrubAction.Redact),
      scrubRule(
        LogScrubPatternType.Email,
        LogScrubAction.Redact,
        LogScrubField.Body,
      ),
    ];

    // What the keys rule hid in a parameter, and the Body Only rule in the message.
    const secret: JSONObject = scrubbedRow(
      `${header} [auth@1 password="hunter2"] mail from jane@example.com`,
      rules,
    );
    const secretAttributes: JSONObject = secret["attributes"] as JSONObject;

    expect(secretAttributes["syslog.structured.auth_1.password"]).toBe(
      "[REDACTED]",
    );
    expect(secretAttributes[SyslogAttribute.StructuredRaw]).toBe(
      '[auth@1 password="[REDACTED\\]"]',
    );
    expect(secretAttributes[SyslogAttribute.Raw]).toBe(
      `${header} [auth@1 password="[REDACTED\\]"] mail from [REDACTED]`,
    );

    // Then read as the attributes they are: an Attributes Only rule's address.
    const read: JSONObject = scrubbedRow(
      `${header} [auth@1 password="hunter2"] mail from jane@example.com`,
      [
        scrubRule(LogScrubPatternType.SensitiveKeys, LogScrubAction.Redact),
        scrubRule(
          LogScrubPatternType.Email,
          LogScrubAction.Redact,
          LogScrubField.Attributes,
        ),
      ],
    );

    expect(read["body"]).toBe("mail from jane@example.com");
    expect((read["attributes"] as JSONObject)[SyslogAttribute.Raw]).toBe(
      `${header} [auth@1 password="[REDACTED\\]"] mail from [REDACTED]`,
    );

    // Nothing for the rules to change: the copies as the line arrived.
    const quiet: string = `${header} [meta seq="9" note="a \\"b\\" \\] c"] all quiet`;
    const quietAttributes: JSONObject = scrubbedRow(quiet, rules)[
      "attributes"
    ] as JSONObject;

    expect(quietAttributes[SyslogAttribute.Raw]).toBe(quiet);
    expect(quietAttributes[SyslogAttribute.StructuredRaw]).toBe(
      '[meta seq="9" note="a \\"b\\" \\] c"]',
    );

    expect(page).toContain(
      "- **A syslog line's raw copies hide what the rules hid in its parts.** Syslog keeps an RFC 5424 line's structured data as it arrived in `syslog.structured.raw`, and syslog sent over HTTP keeps the whole line in `syslog.raw`. Each copy is put together again from what the rules left of the header's fields, each structured-data parameter and the message, and the rules then read it as they read any attribute. So a password a **Sensitive Attribute Keys** rule hides in `syslog.structured.auth_1.password`, or an address a **Body Only** rule hides in the message, is hidden in the copies too, written as RFC 5424 writes a value: `password=\"[REDACTED\\]\"`. A line the rules change nothing in keeps its copies as it arrived.",
    );
  });

  it("flags a custom rule that scrubs nothing", () => {
    expect(
      readDashboardSource("Components/Telemetry/ScrubRulePatternPill.tsx"),
    ).toContain('text="Scrubs nothing"');
    expect(page).toContain(
      ":::details A custom scrub rule says Scrubs nothing",
    );
  });
});

describe("Topology (telemetry/topology)", () => {
  const page: string = english(TOPOLOGY);
  const topologyPage: string = readDashboardSource(
    "Pages/Topology/TopologyPage.tsx",
  );
  const serviceMap: string = readDashboardSource(
    "Components/Topology/ServiceMapGraph.tsx",
  );

  const NOW: Date = new Date();

  function entity(key: string, type: string): TopologyEntity {
    return {
      entityKey: key,
      displayName: key,
      entityType: type,
      source: EntitySource.Discovered,
      lastSeenAt: NOW,
    };
  }

  function calls(
    from: string,
    to: string,
    callCount: number,
    errorCount: number,
  ): TopologyRelationship {
    return {
      fromEntityKey: from,
      toEntityKey: to,
      relationshipType: EntityRelationshipType.DependsOn,
      callCount,
      errorCount,
      avgDurationMs: 5,
    };
  }

  it("opens from Products → Observability → Topology, and from Inventory → Topology", () => {
    expect(navbarValue("items", "topologyTitle")).toBe("Topology");
    expect(productsMenuCategory("topologyTitle")).toBe("observability");
    expect(
      between(
        readDashboardSource("Pages/Inventory/SideMenu.tsx"),
        'title: "Topology",',
        "},",
      ),
    ).toContain("RouteMap[PageMap.TOPOLOGY]");
    expect(page).toContain(
      "Go to **Products → Observability → Topology**. **Inventory → Topology** opens the same page.",
    );
  });

  it("names every resource that has a Topology page of its own, and each page is in its side menu", () => {
    expect(page).toContain(
      "A vCenter, an XCP-ng pool, a Kubernetes cluster, a host, a Docker or Podman host, a Docker Swarm, Proxmox or Ceph cluster, an OpenStack cloud and a storage array each have a **Topology** page of their own.",
    );

    // Each of the eleven is a page of the resource, under Topology in its side menu.
    for (const [menu, key] of [
      ["VMware", "VMWARE_VCENTER_VIEW_TOPOLOGY"],
      ["XcpNg", "XCP_NG_POOL_VIEW_TOPOLOGY"],
      ["Kubernetes", "KUBERNETES_CLUSTER_VIEW_TOPOLOGY"],
      ["Host", "HOST_VIEW_TOPOLOGY"],
      ["Docker", "DOCKER_HOST_VIEW_TOPOLOGY"],
      ["Podman", "PODMAN_HOST_VIEW_TOPOLOGY"],
      ["DockerSwarm", "DOCKER_SWARM_CLUSTER_VIEW_TOPOLOGY"],
      ["Proxmox", "PROXMOX_CLUSTER_VIEW_TOPOLOGY"],
      ["Ceph", "CEPH_CLUSTER_VIEW_TOPOLOGY"],
      ["OpenStack", "OPENSTACK_CLOUD_VIEW_TOPOLOGY"],
      ["StorageArray", "STORAGE_ARRAY_VIEW_TOPOLOGY"],
    ] as Array<[string, string]>) {
      const sideMenu: string = readDashboardSource(
        `Pages/${menu}/View/SideMenu.tsx`,
      );

      expect({ menu, linked: sideMenu.includes(`PageMap.${key}`) }).toEqual({
        menu,
        linked: true,
      });
      expect(between(sideMenu, `PageMap.${key}`, "/>").length).toBeGreaterThan(
        0,
      );
    }

    // The eleven are the ones the master map links into, and no others.
    const links: string = readDashboardSource(
      "Components/ResourceTopology/ResourceTopologyLinks.ts",
    );

    expect(allMatches(links, RESOURCE_TOPOLOGY_PAGE).sort()).toEqual(
      [
        "CEPH_CLUSTER_VIEW_TOPOLOGY",
        "DOCKER_HOST_VIEW_TOPOLOGY",
        "DOCKER_SWARM_CLUSTER_VIEW_TOPOLOGY",
        "HOST_VIEW_TOPOLOGY",
        "KUBERNETES_CLUSTER_VIEW_TOPOLOGY",
        "OPENSTACK_CLOUD_VIEW_TOPOLOGY",
        "PODMAN_HOST_VIEW_TOPOLOGY",
        "PROXMOX_CLUSTER_VIEW_TOPOLOGY",
        "STORAGE_ARRAY_VIEW_TOPOLOGY",
        "VMWARE_VCENTER_VIEW_TOPOLOGY",
        "XCP_NG_POOL_VIEW_TOPOLOGY",
      ].sort(),
    );
  });

  it("says how to read a resource's map as the map draws it: a tree, lines coloured by trouble, the way to it open", () => {
    const layout: string = readDashboardSource(
      "Components/ResourceTopology/ResourceTopologyLayout.ts",
    );
    const look: string = readDashboardSource(
      "Components/ResourceTopology/ResourceTopologyLook.ts",
    );
    const view: string = readDashboardSource(
      "Components/ResourceTopology/ResourceTopologyView.ts",
    );
    const nodes: string = readDashboardSource(
      "Components/ResourceTopology/ResourceTopologyNodes.tsx",
    );
    const canvas: string = readDashboardSource(
      "Components/ResourceTopology/ResourceTopologyCanvas.tsx",
    );

    expect(page).toContain(
      "- **Read it as a tree.** The resource is at the top, and each part's parts are drawn to its right, joined to it by a line that turns red or amber where something needs attention. Parts with trouble inside open by themselves, the round button on a part opens or closes it, and the arrow keys move through the map.",
    );
    // The resource at the top; a part's parts in the column to its right.
    expect(layout).toContain("export function getTopologyColumnX(");
    expect(layout).toContain("rootIndent");
    // Lines red or amber where trouble lies: the health colours.
    expect(between(look, "RESOURCE_TOPOLOGY_BRANCH_COLORS", "};")).toContain(
      "RESOURCE_TOPOLOGY_HEALTH_COLORS.critical",
    );
    expect(between(look, "RESOURCE_TOPOLOGY_BRANCH_COLORS", "};")).toContain(
      "RESOURCE_TOPOLOGY_HEALTH_COLORS.warning",
    );
    // Parts with trouble inside open by themselves.
    expect(between(view, "export function opensByItself(", "\n}")).toContain(
      "node.attentionBelow > 0",
    );
    // The round button opens and closes; the arrow keys move through it.
    expect(nodes).toContain('borderRadius: "50%"');
    expect(nodes).toContain("aria-expanded={props.isOpen}");
    expect(canvas).toContain("getTopologyKeyMove(");
  });

  it("names the buttons that narrow a resource's map and lead between the two maps, as the Dashboard draws them", () => {
    const map: string = readDashboardSource(
      "Components/ResourceTopology/ResourceTopologyMap.tsx",
    );
    const panel: string = readDashboardSource(
      "Components/ResourceTopology/ResourceTopologyDetailPanel.tsx",
    );
    const resourcePage: string = readDashboardSource(
      "Components/ResourceTopology/ResourceTopologyPage.tsx",
    );
    const links: string = readDashboardSource(
      "Components/ResourceTopology/ResourceTopologyLinks.ts",
    );

    expect(map).toContain('tx("Needs attention", translator)');
    expect(panel).toContain('tx("Focus on this", translator)');
    expect(resourcePage).toContain('tx("Open in Topology", translator)');
    // The way back: one button per kind of resource, beside View details.
    const backLinks: Array<string> = allMatches(
      links,
      RESOURCE_TOPOLOGY_LINK_TEXT,
    );

    expect(Array.from(new Set<string>(backLinks)).sort()).toEqual(
      [
        "Open cloud topology",
        "Open cluster topology",
        "Open host topology",
        "Open pool topology",
        "Open storage array topology",
        "Open vCenter topology",
      ].sort(),
    );
    expect(page).toContain(
      "**Open in Topology** opens the resource on **Infrastructure**, and its **Open vCenter topology**, **Open pool topology**, **Open cluster topology**, **Open host topology** or **Open storage array topology** button leads back.",
    );
    expect(
      readDashboardSource("Components/Topology/InfrastructureExplorer.tsx"),
    ).toContain("useResourceTopologyLink(scope?.entity || null)");
  });

  it("names the three views, the question each answers, and opens on the Service Map for the past day", () => {
    expect(
      allMatches(between(topologyPage, "const TAB_NAMES", "];"), QUOTED),
    ).toEqual(["Service Map", "Infrastructure", "Network"]);

    const rows: Array<Array<string>> = tableRows(page, "View");

    for (const [view, question] of rows.map(
      (row: Array<string>): [string, string] => {
        return [unbold(row[0] as string), row[1] as string];
      },
    )) {
      expect({
        view,
        drawn: between(
          topologyPage,
          "viewDescriptions",
          "const selectTab",
        ).includes(`description: "${question}"`),
      }).toEqual({ view, drawn: true });
    }

    expect(
      rows.map((row: Array<string>): string => {
        return unbold(row[0] as string);
      }),
    ).toEqual(["Service Map", "Infrastructure", "Network"]);
    expect(topologyPage).toContain(
      "return readTimeRangeFromUrlParams(params, TimeRange.PAST_ONE_DAY).timeRange;",
    );
    expect(topologyPage).toContain(
      "useState<RangeStartAndEndDateTime>(readInitialTimeRange);",
    );
    expect(TimeRange.PAST_ONE_DAY).toBe("Past 1 Day");
    expect(page).toContain(
      "It opens on the **Service Map**, for the **Past 1 Day**.",
    );
  });

  it("draws only what reported in the range unless Show inactive is on, and keeps the network view live", () => {
    expect(topologyPage).toContain('translateString("Show inactive")');
    expect(topologyPage).toContain(
      'inactive: event.target.checked ? "show" : null,',
    );
    expect(topologyPage).toContain(
      "The network map is live. Device connections refresh automatically.",
    );
    // The time picker is not drawn on the Network view.
    expect(
      between(topologyPage, "{!isNetworkTab && (", "</div>\n        )}"),
    ).toContain("<TelemetryTimeRangePicker");
    expect(topologyPage).toContain(
      'translateString("What is shown · About this data")',
    );
    expect(page).toContain(
      "**Only what was active is drawn.** A view shows the services and resources that reported in the time range, and the connections seen in it. Turn on **Show inactive** to draw the silent ones too.",
    );
  });

  it("finds calls between services every 10 minutes, and counts them over the latest 15", () => {
    const worker: string = readPackageFile(
      "App/FeatureSet/Workers/Jobs/TelemetryEntity/ComputeServiceDependencies.ts",
    );

    expect(worker).toContain(
      'const EVERY_TEN_MINUTES: string = "*/10 * * * *";',
    );
    expect(numberConstant(worker, "WINDOW_MINUTES")).toBe(15);
    expect(numberConstant(topologyPage, "METRICS_WINDOW_SECONDS")).toBe(
      15 * 60,
    );
    expect(page).toContain(
      "OneUptime looks for calls between services every 10 minutes, and the traffic figures cover the latest 15 minutes, not the whole time range.",
    );
  });

  it("gives each service the status the table names, from the share of its calls that failed", () => {
    expect(SERVICE_MAP_TOLERATED_ERROR_RATE).toBe(0.01);
    expect(healthForErrorRate(100, 1, SERVICE_MAP_TOLERATED_ERROR_RATE)).toBe(
      "healthy",
    );
    expect(healthForErrorRate(100, 2, SERVICE_MAP_TOLERATED_ERROR_RATE)).toBe(
      "degraded",
    );
    expect(healthForErrorRate(100, 5, SERVICE_MAP_TOLERATED_ERROR_RATE)).toBe(
      "critical",
    );

    const model: ServiceMapModel = buildServiceMapModel(
      [
        entity("web", EntityType.Service),
        entity("cart", EntityType.Service),
        entity("pay", EntityType.Service),
        entity("auth", EntityType.Service),
        entity("cron", EntityType.Service),
        entity("idle", EntityType.Service),
      ],
      [
        calls("web", "cart", 100, 1),
        calls("web", "pay", 100, 3),
        calls("web", "auth", 100, 5),
        calls("cron", "cart", 0, 0),
      ],
      {},
    );
    const status: (key: string) => ServiceMapStatus = (
      key: string,
    ): ServiceMapStatus => {
      return (model.entryByKey.get(key) as ServiceMapEntry).status;
    };

    expect(status("cart")).toBe("healthy");
    expect(status("pay")).toBe("degraded");
    expect(status("auth")).toBe("critical");
    expect(status("web")).toBe("entry");
    expect(status("idle")).toBe("isolated");
    expect(
      (model.entryByKey.get("pay") as ServiceMapEntry).needsAttention,
    ).toBe(true);

    expect(
      tableRows(page, "Status").map((row: Array<string>): string => {
        return unbold(row[0] as string);
      }),
    ).toEqual([
      SERVICE_STATUS_LABELS.healthy,
      SERVICE_STATUS_LABELS.degraded,
      SERVICE_STATUS_LABELS.critical,
      SERVICE_STATUS_LABELS.entry,
      SERVICE_STATUS_LABELS.isolated,
    ]);
    expect(page).toContain(
      "| **Healthy** | At most 1% of the calls it received failed. |",
    );
    expect(page).toContain(
      "| **Some errors** | More than 1% and less than 5% failed. |",
    );
    expect(page).toContain("| **High error rate** | 5% or more failed. |");
  });

  it("names the service map's controls, panels and table as they are drawn", () => {
    const entityPanel: string = readDashboardSource(
      "Components/Topology/EntityDetailPanel.tsx",
    );
    const edgePanel: string = readDashboardSource(
      "Components/Topology/EdgeDetailPanel.tsx",
    );

    for (const label of [
      "Traces for this service",
      "Inventory details",
      "Active incidents",
      "Active alerts",
    ]) {
      expect({ label, drawn: entityPanel.includes(`t("${label}")`) }).toEqual({
        label,
        drawn: true,
      });
    }

    expect(edgePanel).toContain('translateString("History")');
    expect(edgePanel).toContain(
      "History is available for calls between two instrumented services.",
    );

    for (const label of [
      "Needs attention",
      "Connection labels",
      "On hover",
      "Request rate",
      "Error rate",
      "Average latency",
      "Requests",
      "Avg latency",
      "Connections",
      "Show on map",
    ]) {
      expect({ label, drawn: serviceMap.includes(`t("${label}")`) }).toEqual({
        label,
        drawn: true,
      });
    }

    expect(serviceMap).toContain('t(option === "map" ? "Map" : "Table")');
    expect(page).toContain(
      "**Table** lists the same services with their **Requests**, **Error rate**, **Avg latency** and **Connections**, and **Show on map** draws one of them.",
    );
  });

  it("tells a reader the three ways calls between services are found", () => {
    expect(serviceMap).toContain("(the traceparent header)");
    expect(serviceMap).toContain(
      "Services report client spans for the databases and APIs they call",
    );
    expect(serviceMap).toContain(
      "The OneUptime Kubernetes agent runs with eBPF enabled.",
    );
    expect(page).toContain(
      "It sees one when a request carries trace context, the `traceparent` header, from one instrumented service to the next,",
    );
  });

  it("names the infrastructure and network views' controls as they are drawn", () => {
    const infrastructure: string = readDashboardSource(
      "Components/Topology/InfrastructureExplorer.tsx",
    );
    const network: string = readDashboardSource(
      "Components/Topology/NetworkTopologyExplorer.tsx",
    );
    const toolbar: string = readDashboardSource(
      "Components/Topology/NetworkTopologyToolbar.tsx",
    );

    // Each view's name is a key the toggle looks up (#7725).
    expect(infrastructure).toMatch(
      /id: "list",\s+label: translationKey\("List"\),\s+icon: IconProp\.TableCells,/,
    );
    expect(infrastructure).toMatch(
      /id: "map",\s+label: translationKey\("Map"\),\s+icon: IconProp\.FlowDiagram,/,
    );
    expect(infrastructure).toContain('t("View details")');
    expect(infrastructure).toContain(
      "Where your services run. Replicas of one workload are grouped; open anything to look inside.",
    );
    expect(network).toContain('devices: translationKey("All devices")');
    expect(toolbar).toContain('translateString("Map options")');
    expect(
      readDashboardSource("Components/Topology/NetworkTopologyLiveView.tsx"),
    ).toContain("Export PDF");
    expect(page).toContain(
      "**Map options** arranges the map and picks what it includes, and **Export PDF** saves the map you see.",
    );
  });

  it("names the roles that read the map as the inventory grants them, which the Topology API checks", () => {
    const api: string = readPackageFile(
      "App/FeatureSet/BaseAPI/API/Topology.ts",
    );

    expect(api).toContain(
      "await ModelPermission.checkReadQueryPermission<InventoryItem>(",
    );

    const permission: string = PermissionHelper.getTitle(
      Permission.ReadTelemetryService,
    );

    /*
     * The Inventory product's levels (#10289) read it too, Inventory Admin
     * as Project Admin and Inventory Viewer as Viewer: the permissions page
     * describes them once for every product, as the other pages leave them
     * to it.
     */
    const readers: Array<Permission> = new InventoryItem()
      .readRecordPermissions;

    expect(readers).toEqual(
      expect.arrayContaining([
        Permission.InventoryAdmin,
        Permission.InventoryViewer,
      ]),
    );
    expect(
      permissionTitles(
        withoutProductLevels({
          permissions: readers,
          product: ProductKey.Inventory,
        }),
      ),
    ).toEqual([...TOPOLOGY_READ_ROLES, permission]);
    expect(page).toContain(
      `**A role that reads telemetry.** ${writtenList(TOPOLOGY_READ_ROLES, "or")}, or a custom role with the ${permission} permission.`,
    );
  });
});

describe("the four pages together", () => {
  it.each(TELEMETRY_ADMIN_PAGES)(
    "$page has a nav title in every docs locale",
    (entry: TelemetryAdminDocsPageEntry) => {
      expect(navTitle("en", entry.navTitle)).toBe(entry.navTitle);

      for (const language of SUPPORTED_DOCS_LANGUAGE_CODES) {
        const title: unknown = navTitle(language, entry.navTitle);

        expect({
          language,
          titled: typeof title === "string" && title.trim().length > 0,
        }).toEqual({ language, titled: true });
      }
    },
  );

  it("keep in English only the labels no Dashboard locale has, where the Dashboard draws them so", () => {
    for (const word of Object.values(KEPT_AS_WRITTEN).flat()) {
      expect({ word, isKey: word in DASHBOARD_ENGLISH }).toEqual({
        word,
        isKey: false,
      });
    }

    /*
     * The service map's legend looks every status up in the locale. Entry
     * point and No calls observed were English in every language, and the
     * pages kept them so, until #8260 made them keys too: each language now
     * names all five as its Dashboard draws them.
     */
    expect(
      readDashboardSource("Components/Topology/ServiceMapGraph.tsx"),
    ).toContain("{t(SERVICE_STATUS_LABELS[status])}");
    expect(KEPT_AS_WRITTEN[TOPOLOGY]).toBeUndefined();

    for (const word of Object.values(SERVICE_STATUS_LABELS)) {
      expect({ word, isKey: word in DASHBOARD_ENGLISH }).toEqual({
        word,
        isKey: true,
      });
    }

    // The retention-by-type form's fields, keys since #8461.
    expect(KEPT_AS_WRITTEN[DATA_RETENTION]).toBeUndefined();

    for (const word of [
      "Edit Overrides",
      "Logs default (days)",
      "Traces default (days)",
      "Metrics default (days)",
      "Profiles default (days)",
    ]) {
      expect({ word, isKey: word in DASHBOARD_ENGLISH }).toEqual({
        word,
        isKey: true,
      });
    }
  });

  it("name the menus they open from in bold, as one path", () => {
    const paths: Record<string, Array<string>> = {
      [INGESTION_KEYS]: ["Project Settings → Telemetry & APM → Ingestion Keys"],
      [DATA_RETENTION]: [
        "Project Settings → Telemetry & APM → Data Retention",
        "Project Settings → Telemetry & APM → Usage",
      ],
      [DROP_FILTERS_AND_SCRUB_RULES]: [
        "Logs → Settings → Drop Filters",
        "Traces → Settings → Drop Filters",
        "Logs → Settings → Scrub Rules",
        "Traces → Settings → Scrub Rules",
      ],
      [TOPOLOGY]: [
        "Products → Observability → Topology",
        "Inventory → Topology",
      ],
    };

    for (const entry of TELEMETRY_ADMIN_PAGES) {
      const named: Array<string> = boldNames(english(entry.page));

      for (const menuPath of paths[entry.page] || []) {
        expect({
          page: entry.page,
          menuPath,
          named: named.includes(menuPath),
        }).toEqual({
          page: entry.page,
          menuPath,
          named: true,
        });
      }
    }
  });
});
