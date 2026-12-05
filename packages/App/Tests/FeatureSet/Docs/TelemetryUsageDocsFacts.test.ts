import { readPage, TRANSLATED_LANGUAGES } from "./DocsContentSupport";
import {
  menuSections,
  readCommonSource,
  readDashboardSource,
  sectionByTitle,
  startsCollapsed,
} from "./DocsDashboardMenus";
import { adminDashboardLabel } from "./DocsAdminDashboard";
import { drawnDashboardLabel } from "./DocsDashboardLabels";
import { navTitle, toLatinDigits } from "./DocsTranslationChecks";
import DocsNav from "../../../FeatureSet/Docs/Utils/Nav";
import {
  TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES,
  TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES,
  TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS,
} from "Common/Server/Services/TelemetryUsageBillingService";
import Project from "Common/Models/DatabaseModels/Project";
import TelemetryUsageMetricType from "Common/Types/Telemetry/TelemetryUsageMetricType";
import TelemetryUsageMetricTypeUtil, {
  TELEMETRY_USAGE_METRIC_INTERVAL_MINUTES,
  TELEMETRY_USAGE_METRIC_NAME_PREFIX,
  TELEMETRY_USAGE_METRIC_PROJECT_ID_ATTRIBUTE,
  TELEMETRY_USAGE_METRIC_RESOURCE_ID_ATTRIBUTE,
  TELEMETRY_USAGE_METRIC_RESOURCE_NAME_ATTRIBUTE,
  TELEMETRY_USAGE_METRIC_RESOURCE_TYPE_ATTRIBUTE,
  TELEMETRY_USAGE_METRIC_SIGNAL_ATTRIBUTE,
} from "Common/Utils/Telemetry/TelemetryUsageMetricType";
import {
  LogDataIngestMeteredPlan,
  TracesDataIngestMetredPlan,
} from "Common/Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import {
  TELEMETRY_USAGE_DEFAULT_RANGE_IN_DAYS,
  TELEMETRY_USAGE_DEFAULT_RETENTION_IN_DAYS,
  TELEMETRY_USAGE_EXCEPTIONS_SIGNAL,
  TELEMETRY_USAGE_MAX_RANGE_IN_DAYS,
  TELEMETRY_USAGE_MAX_RETENTION_IN_DAYS,
  TELEMETRY_USAGE_MIN_RETENTION_IN_DAYS,
  TELEMETRY_USAGE_PRODUCT_TYPES,
  TELEMETRY_USAGE_PROJECT_ROUTE,
  TELEMETRY_USAGE_RANGE_OPTIONS_IN_DAYS,
  TELEMETRY_USAGE_SIGNALS,
} from "Common/Types/Telemetry/TelemetryUsage";
import {
  getTelemetryIngestionBudgetSignalSlug,
  TELEMETRY_INGESTION_BUDGET_SIGNALS,
  TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS,
} from "Common/Types/Telemetry/TelemetryIngestionBudget";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import { EVERY_DAY } from "Common/Utils/CronTime";
import Permission from "Common/Types/Permission";
import { PermissionHelper } from "Common/Types/PermissionHelper";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import {
  PROJECT_TELEMETRY_USAGE_READ_PERMISSIONS,
  PROJECT_USAGE_READ_PERMISSIONS,
} from "Common/Utils/Project/ProjectBilling";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE TELEMETRY USAGE PAGE SAYS WHAT THE PRODUCT DOES (issue #5916).
 *
 * docs/telemetry/usage tells a reader where to see telemetry usage on any
 * install - the project's Usage page, the Admin Dashboard, the API - how it
 * is counted, who sees it, and how long it is kept. Each claim is held here
 * to the code that makes it true, so a page and a product that drift apart
 * fail the suite.
 */

const PAGE: string = "telemetry/usage";
const ENGLISH: string = readPage("en", PAGE);

const SETTINGS_MENU: string = readDashboardSource(
  "Pages/Settings/SideMenu.tsx",
);
const OVERVIEW: string = readCommonSource(
  "UI/Components/TelemetryUsage/TelemetryUsageOverview.tsx",
);
const USAGE_PAGE: string = readDashboardSource(
  "Pages/Settings/UsageHistory.tsx",
);
// Usage as metrics (#6355): the switch, and the sweep that writes them.
const USAGE_METRICS_SWITCH: string = readDashboardSource(
  "Components/TelemetryUsage/TelemetryUsageMetricsSwitch.tsx",
);
const USAGE_METRICS_SWEEP: string = readCommonSource(
  "Server/Utils/Telemetry/TelemetryUsageMetrics.ts",
);
// What the usage metrics count: the jobs the telemetry worker attributes.
const PROCESS_TELEMETRY: string = fs.readFileSync(
  path.resolve(
    __dirname,
    "../../../FeatureSet/Telemetry/Jobs/TelemetryIngest/ProcessTelemetry.ts",
  ),
  "utf8",
);

interface NavLink {
  title: string;
  url: string;
}

interface NavGroup {
  title: string;
  links: Array<NavLink>;
}

const titleOf: (permission: Permission) => string = (
  permission: Permission,
): string => {
  return PermissionHelper.getTitle(permission);
};

describe("the page in the docs", () => {
  test("is in the Telemetry group, between Data Retention and Ingestion Budgets", () => {
    const telemetry: NavGroup = (DocsNav as unknown as Array<NavGroup>).find(
      (group: NavGroup): boolean => {
        return group.title === "Telemetry";
      },
    )!;
    const urls: Array<string> = telemetry.links.map((link: NavLink): string => {
      return link.url;
    });
    const index: number = urls.indexOf(`/docs/${PAGE}`);

    expect(index).toBeGreaterThan(0);
    expect(urls[index - 1]).toBe("/docs/telemetry/data-retention");
    expect(urls[index + 1]).toBe("/docs/telemetry/ingestion-budgets");
    expect(telemetry.links[index]!.title).toBe("Telemetry Usage");
  });

  test.each(["en", ...TRANSLATED_LANGUAGES])(
    "is titled by its nav link in %s",
    (language: string) => {
      expect(readPage(language, PAGE).split("\n")[0]).toBe(
        `# ${navTitle(language, "Telemetry Usage")}`,
      );
    },
  );
});

describe("a project's Usage page", () => {
  test("is under Telemetry & APM, which starts folded, as the page says", () => {
    expect(ENGLISH).toContain(
      "Go to **Project Settings → Telemetry & APM → Usage**. **Telemetry & APM** starts collapsed in the side menu: click it to open it.",
    );
    expect(
      sectionByTitle(menuSections(SETTINGS_MENU), "Telemetry & APM").items,
    ).toContain("Usage");
    expect(startsCollapsed(SETTINGS_MENU, "Telemetry & APM")).toBe(true);
  });

  test("opens on the last 30 days, and offers 7 and 90", () => {
    expect(TELEMETRY_USAGE_DEFAULT_RANGE_IN_DAYS).toBe(30);
    expect([...TELEMETRY_USAGE_RANGE_OPTIONS_IN_DAYS]).toEqual([7, 30, 90]);
    expect(ENGLISH).toContain(
      "The page opens on **Last 30 days**. Pick **Last 7 days** or **Last 90 days**",
    );
    expect(OVERVIEW).toContain('one: "Last {{count}} day"');
    expect(OVERVIEW).toContain('other: "Last {{count}} days"');
  });

  test("names the cards and columns as the page draws them", () => {
    expect(OVERVIEW).toContain('title="Telemetry Usage"');
    expect(OVERVIEW).toContain('title="Usage by Resource"');
    expect(USAGE_PAGE).toContain('title: "Telemetry Usage History"');

    for (const column of [
      'title: "Resource"',
      'title: "Total"',
      'title: "Retention"',
    ]) {
      expect(OVERVIEW).toContain(column);
    }

    for (const label of [
      "| **Telemetry Usage** |",
      "| **Usage by Resource** |",
      "| **Telemetry Usage History** |",
      "**Total**",
      "**Resource**",
      "**Retention**",
      "**Product**, **Day** and **Service**",
      "**Unknown Service**",
    ]) {
      expect(ENGLISH).toContain(label);
    }

    expect(USAGE_PAGE).toContain('title: "Product"');
    expect(USAGE_PAGE).toContain('title: "Day"');
    expect(USAGE_PAGE).toContain('title: "Service"');
  });
});

describe("how usage is counted", () => {
  test("once a day, by about 08:00 UTC, when billing's own run counts it", () => {
    expect(EVERY_DAY).toBe("0 8 * * *");
    expect(ENGLISH).toContain("by about 08:00 UTC the next day");
  });

  test("a day that failed is tried again for a week", () => {
    expect(TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS).toBe(7);
    expect(ENGLISH).toContain(
      "A day that could not be counted is tried again for a week.",
    );
  });

  test("leaves out the telemetry OneUptime writes itself", () => {
    for (const type of [
      ServiceType.Monitor,
      ServiceType.Alert,
      ServiceType.Incident,
      ServiceType.ServiceLevelObjective,
      ServiceType.DataStore,
    ]) {
      expect(TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES).toContain(type);
    }

    expect(ENGLISH).toContain(
      "Monitor, alert, incident and SLO readings, Data Observability readings and the session replay budget metrics are written by OneUptime itself.",
    );
  });

  test("never charges for what was counted without billing", () => {
    expect(ENGLISH).toContain(
      "On an installation without billing, usage is counted at no cost, and nothing is charged for it, even if billing is turned on later.",
    );
  });
});

describe("who sees usage", () => {
  const rows: Array<string> = ENGLISH.split("\n").filter((line: string) => {
    return (
      line.startsWith("| ") && line.includes("| How much each resource sent")
    );
  });

  test("everyone who reads the project's telemetry, and the billing roles", () => {
    const named: Array<string> = rows
      .flatMap((row: string): Array<string> => {
        return (row.split("|")[1] || "").split(",");
      })
      .map((name: string): string => {
        return name.trim();
      })
      .sort();

    expect(named).toEqual(
      PROJECT_TELEMETRY_USAGE_READ_PERMISSIONS.map(titleOf).sort(),
    );
  });

  test("what it cost: only the billing readers, on OneUptime Cloud", () => {
    const costRow: string = rows.find((row: string): boolean => {
      return row.includes("what it cost");
    })!;
    const named: Array<string> = (costRow.split("|")[1] || "")
      .split(",")
      .map((name: string): string => {
        return name.trim();
      })
      .sort();

    expect(named).toEqual(PROJECT_USAGE_READ_PERMISSIONS.map(titleOf).sort());
  });
});

describe("every project's usage, and how long it is kept", () => {
  test("the Admin Dashboard's menus name the pages as the docs do", () => {
    // The menu's item, and a project's own page under Projects.
    expect(adminDashboardLabel("en", "Telemetry Usage")).toBe(
      "Telemetry Usage",
    );
    expect(adminDashboardLabel("en", "sideMenu.telemetryUsage")).toBe(
      "Telemetry Usage",
    );
    expect(ENGLISH).toContain(
      "In the Admin Dashboard, open the menu and click **Telemetry Usage**.",
    );
    expect(ENGLISH).toContain(
      "Its **Telemetry Usage** page, under **Projects** in the Admin Dashboard,",
    );
  });

  test("the retention card, button and field are the Admin Dashboard's", () => {
    expect(
      adminDashboardLabel("en", "pages.settings.dataRetention.usageCardTitle"),
    ).toBe("Telemetry Usage Retention");
    expect(
      adminDashboardLabel("en", "pages.settings.dataRetention.usageEditButton"),
    ).toBe("Edit Telemetry Usage Retention");
    expect(adminDashboardLabel("en", "Telemetry Usage Retention (Days)")).toBe(
      "Telemetry Usage Retention (Days)",
    );
    expect(ENGLISH).toContain(
      "On the **Telemetry Usage Retention** card, click **Edit Telemetry Usage Retention**, enter **Telemetry Usage Retention (Days)** from 30 to 1095",
    );
  });

  test("keeps usage 120 days unless changed, from 30 to 1095", () => {
    expect(TELEMETRY_USAGE_DEFAULT_RETENTION_IN_DAYS).toBe(120);
    expect(TELEMETRY_USAGE_MIN_RETENTION_IN_DAYS).toBe(30);
    expect(TELEMETRY_USAGE_MAX_RETENTION_IN_DAYS).toBe(1095);
    expect(ENGLISH).toContain(
      "Usage is kept for 120 days unless you change it, with billing on or off.",
    );
    expect(ENGLISH).toContain(
      "The retention is never shorter than 30 days: a day that is counted is never deleted and counted again.",
    );
  });
});

describe("the API", () => {
  test("is the route the pages read, with the longest range the server takes", () => {
    expect(TELEMETRY_USAGE_PROJECT_ROUTE).toBe("/telemetry-usage/project");
    expect(TELEMETRY_USAGE_MAX_RANGE_IN_DAYS).toBe(1095);
    expect(ENGLISH).toContain(`\`GET /api${TELEMETRY_USAGE_PROJECT_ROUTE}\``);
    expect(ENGLISH).toContain(
      `https://oneuptime.com/api${TELEMETRY_USAGE_PROJECT_ROUTE}?startDay=`,
    );
    expect(ENGLISH).toContain("a range can be up to 1095 days long");
  });
});

describe("every translation", () => {
  // Persian digits as Latin ones, and 1.095 or 1 095 as one number.
  const numbersOf: (text: string) => string = (text: string): string => {
    return toLatinDigits(text).replace(
      /(\d)[.,\s\u00a0\u202f\u066c](?=\d{3}(?!\d))/g,
      "$1",
    );
  };

  test.each(TRANSLATED_LANGUAGES)(
    "%s keeps the numbers the product counts by",
    (language: string) => {
      const text: string = numbersOf(readPage(language, PAGE));

      for (const number of ["120", "30", "1095", "08:00"]) {
        expect({ language, number, kept: text.includes(number) }).toEqual({
          language,
          number,
          kept: true,
        });
      }

      // The command is code: kept exactly as written.
      expect(readPage(language, PAGE)).toContain(
        "curl 'https://oneuptime.com/api/telemetry-usage/project?startDay=2026-10-01&endDay=2026-10-31' \\",
      );
    },
  );

  test.each(TRANSLATED_LANGUAGES)(
    "%s names the Admin Dashboard's menu, card, button and field as its Admin Dashboard does",
    (language: string) => {
      const page: string = readPage(language, PAGE);

      for (const key of [
        "Telemetry Usage",
        "pages.settings.dataRetention.usageCardTitle",
        "pages.settings.dataRetention.usageEditButton",
        "Telemetry Usage Retention (Days)",
      ]) {
        const label: string = adminDashboardLabel(language, key);

        expect({ language, key, named: page.includes(`**${label}**`) }).toEqual(
          { language, key, named: true },
        );
      }
    },
  );
});

/*
 * Issue #6356: exceptions are a signal of their own on the usage pages and
 * in the API, apart from the traces they are billed with. Each thing the
 * page says about them is held to the code that makes it so.
 */
describe("exceptions, apart from traces", () => {
  const BILLING_SERVICE: string = readCommonSource(
    "Server/Services/TelemetryUsageBillingService.ts",
  );
  const READS: string = readCommonSource(
    "Server/Utils/TelemetryUsage/TelemetryUsageReads.ts",
  );
  const WORDS: string = readCommonSource(
    "UI/Components/TelemetryUsage/TelemetryUsageWords.ts",
  );
  const METERED_PLAN: string = readCommonSource(
    "Server/Types/Billing/MeteredPlan/TelemetryMeteredPlan.ts",
  );

  test("are a signal the pages and the API show, after Traces, and never a product of their own", () => {
    expect(TELEMETRY_USAGE_EXCEPTIONS_SIGNAL).toBe("Exceptions");
    expect(
      TELEMETRY_USAGE_SIGNALS.indexOf(TELEMETRY_USAGE_EXCEPTIONS_SIGNAL),
    ).toBe(TELEMETRY_USAGE_SIGNALS.indexOf(ProductType.Traces) + 1);
    expect(TELEMETRY_USAGE_PRODUCT_TYPES).not.toContain(
      TELEMETRY_USAGE_EXCEPTIONS_SIGNAL,
    );
    expect(Object.values(ProductType)).not.toContain(
      TELEMETRY_USAGE_EXCEPTIONS_SIGNAL,
    );

    expect(ENGLISH).toContain(
      "sends: logs, metrics, traces, exceptions, profiles, session replays and security events.",
    );
    expect(ENGLISH).toContain(
      "- **Exceptions are shown on their own.** The exceptions recorded from spans and logs have a total, a column and a part of the chart of their own, **Traces** counts spans and **Logs** counts log records.",
    );
    // The overview draws a tile, a column and a part of the chart per signal.
    expect(OVERVIEW).toContain("TELEMETRY_USAGE_SIGNALS.filter(");
    expect(OVERVIEW).toContain("TELEMETRY_USAGE_EXCEPTIONS_SIGNAL");
  });

  test("come from spans and logs, as the column's (i) says", () => {
    expect(WORDS).toContain('"Exceptions recorded from spans and logs."');
    expect(ENGLISH).toContain("The exceptions recorded from spans and logs");

    /*
     * Both ingests write the exception rows usage counts: the traces' span
     * events, and the exceptions found in logs.
     */
    for (const ingest of [
      "OtelTracesIngestService.ts",
      "OtelLogsIngestService.ts",
    ]) {
      expect({
        ingest,
        writesExceptionRows: fs
          .readFileSync(
            path.resolve(
              __dirname,
              "../../../FeatureSet/Telemetry/Services",
              ingest,
            ),
            "utf8",
          )
          .includes("ExceptionInstanceService"),
      }).toEqual({ ingest, writesExceptionRows: true });
    }

    // What usage counts as exceptions: every row of that one table.
    expect(BILLING_SERVICE).toContain(
      "ExceptionInstanceService.groupTelemetryUsageByService(",
    );
  });

  test("have no row of their own: the traces or logs row says how much of it was exceptions", () => {
    expect(ENGLISH).toContain(
      "They have no row of their own: each traces or logs row says how much of it was exceptions.",
    );
    expect(BILLING_SERVICE).toContain("exceptionDataIngestedInGB:");
    expect(READS).toContain('AS "exceptionDataIngestedInGB"');
  });

  test("are billed with what they were found in, at the same price, from all the row holds (issue #6590)", () => {
    expect(ENGLISH).toContain(
      "- **Exceptions are billed with what they were found in.** On OneUptime Cloud, an exception found in a span is billed with **Traces**, and one found in a log record with **Logs**. Logs and traces cost the same per GB, so each exception is billed once, at the same price, and a project that sends only logs is never billed for traces. A day counted before exceptions found in logs moved to **Logs** keeps them in **Traces**.",
    );

    // The same price per GB, and the same fewest days billed, is what keeps it true.
    expect(LogDataIngestMeteredPlan.unitCostInUSD).toBe(
      TracesDataIngestMetredPlan.unitCostInUSD,
    );
    expect(LogDataIngestMeteredPlan.minimumBillableRetentionInDays).toBe(
      TracesDataIngestMetredPlan.minimumBillableRetentionInDays,
    );

    // Each product reads the exception table by the source it bills.
    expect(BILLING_SERVICE).toContain(
      "attributeFilter: getBilledExceptionsFilter(ProductType.Logs),",
    );
    expect(BILLING_SERVICE).toContain(
      "attributeFilter: getBilledExceptionsFilter(ProductType.Traces),",
    );

    // The cost is the price of everything the row holds; the part is never priced.
    expect(BILLING_SERVICE.replace(/\s+/g, " ")).toContain(
      "serverMeteredPlan.getTotalCostInUSD({ dataIngestedInGB: data.dataIngestedInGB, retentionInDays: data.retentionInDays, })",
    );
    expect(METERED_PLAN).not.toContain("exceptionDataIngestedInGB");
    expect(WORDS).toContain(
      '"Exceptions recorded from spans and logs. Those found in spans are billed with Traces, and those found in logs with Logs."',
    );
  });

  test("days counted before they were shown apart keep them inside Traces", () => {
    expect(ENGLISH).toContain(
      "A day counted before exceptions were shown apart still has them inside **Traces**, as it did.",
    );
    // Such a row has no part: the reads take none out of its Traces.
    expect(READS).toContain(
      `COALESCE(\${alias}"exceptionDataIngestedInGB", 0)`,
    );
    expect(ENGLISH).toContain(
      ":::details Traces went down on the day Exceptions appeared",
    );
  });

  test("have no ingestion budget of their own", () => {
    expect([...TELEMETRY_INGESTION_BUDGET_SIGNALS]).not.toContain(
      TELEMETRY_USAGE_EXCEPTIONS_SIGNAL,
    );
    expect(TELEMETRY_INGESTION_BUDGET_SIGNALS).toContain(ProductType.Traces);
    expect(TELEMETRY_INGESTION_BUDGET_SIGNALS).toContain(ProductType.Logs);
    expect(ENGLISH).toContain(
      "Exceptions have no budget of their own: they count in the budget of the traces or logs they arrive in.",
    );
  });

  test("a Traces or Logs row of the history says how much of it was exceptions, under Data Ingested (in GB)", () => {
    expect(USAGE_PAGE).toContain('title: "Data Ingested (in GB)"');
    expect(USAGE_PAGE).toContain("exceptionDataIngestedInGB: true,");
    expect(USAGE_PAGE).toContain("formatTelemetryUsageExceptionsPart(");
    expect(USAGE_PAGE).toContain(
      'isExceptionBillingProductType(item["productType"])',
    );
    expect(ENGLISH).toContain(
      "A **Traces** row holds its spans and the exceptions found in them, and a **Logs** row its log records and the exceptions found in them, as they are billed. Each says under **Data Ingested (in GB)** how much of it was exceptions.",
    );
  });

  test("say why Logs cost more and Traces less from the day the exceptions found in logs moved (issue #6590)", () => {
    expect(ENGLISH).toContain(
      ":::details Logs cost more and Traces less from one day on",
    );
    expect(ENGLISH).toContain(
      "Exceptions found in log records used to be billed with **Traces**. From the first day counted after the change, they are billed with **Logs**, the product that found them. Logs and traces cost the same per GB, so together the two cost what they did.",
    );
  });

  test("the API answers them under Exceptions, apart from Traces and Logs", () => {
    expect(ENGLISH).toContain(
      "Exceptions are under `Exceptions`, apart from `Traces` and `Logs`, and a day counted before exceptions were shown apart has them inside `Traces`.",
    );
    expect(`\`${ProductType.Logs}\``).toBe("`Logs`");
    expect(`\`${TELEMETRY_USAGE_EXCEPTIONS_SIGNAL}\``).toBe("`Exceptions`");
    expect(`\`${ProductType.Traces}\``).toBe("`Traces`");
  });

  test.each(TRANSLATED_LANGUAGES)(
    "%s names Traces, Exceptions and the history's column as its Dashboard draws them, and keeps the API's keys",
    (language: string) => {
      const page: string = readPage(language, PAGE);

      for (const label of [
        "Traces",
        "Logs",
        "Exceptions",
        "Data Ingested (in GB)",
        "Telemetry Usage History",
        "Product",
      ]) {
        const drawn: string = drawnDashboardLabel(language, label);

        expect({
          language,
          label,
          named: page.includes(`**${drawn}**`),
        }).toEqual({ language, label, named: true });
      }

      // The answer's keys are code, in English in every language.
      expect(page).toContain("`Exceptions`");
      expect(page).toContain("`Traces`");

      // The troubleshooting entry for the day Exceptions appeared, as in English.
      expect(
        page.split("\n").filter((line: string): boolean => {
          return line.startsWith(":::details ");
        }).length,
      ).toBe(
        ENGLISH.split("\n").filter((line: string): boolean => {
          return line.startsWith(":::details ");
        }).length,
      );
    },
  );
});

/*
 * Issue #6355: a project can publish its usage as a metric, written every
 * 5 minutes from the counts ingest already makes. Each thing the page says
 * about it is held to the code that makes it so.
 */
describe("usage as a metric", () => {
  test("is a switch under the Usage page's More settings, off until a Project Owner or Project Admin switches it on", () => {
    const fold: number = USAGE_PAGE.indexOf("<AdvancedPageSection");

    expect(fold).toBeGreaterThan(0);
    expect(USAGE_PAGE.indexOf("<TelemetryUsageMetricsSwitch")).toBeGreaterThan(
      fold,
    );
    expect(USAGE_METRICS_SWITCH).toContain(
      'column="publishTelemetryUsageMetrics"',
    );

    for (const words of ["Usage as Metrics", "Publish usage as metrics"]) {
      expect(USAGE_METRICS_SWITCH).toContain(`"${words}"`);
    }

    const project: Project = new Project();

    expect(
      project.getTableColumnMetadata("publishTelemetryUsageMetrics")
        .defaultValue,
    ).toBe(false);
    expect(
      project.getColumnAccessControlFor("publishTelemetryUsageMetrics")?.update,
    ).toEqual([Permission.ProjectOwner, Permission.ProjectAdmin]);

    expect(ENGLISH).toContain(
      "a Project Owner or Project Admin can publish the project's usage as a metric:",
    );
    expect(ENGLISH).toContain(
      "open **More settings** at the end of the page, and switch on **Publish usage as metrics** on the **Usage as Metrics** card.",
    );
    expect(ENGLISH).toContain("**Off by default.**");
  });

  test("writes one metric every 5 minutes, in bytes, with the attributes the page lists", () => {
    expect(TelemetryUsageMetricTypeUtil.getAll()).toEqual([
      TelemetryUsageMetricType.UsageBytes,
    ]);
    expect(TELEMETRY_USAGE_METRIC_INTERVAL_MINUTES).toBe(5);
    expect(
      TelemetryUsageMetricTypeUtil.getUnit(TelemetryUsageMetricType.UsageBytes),
    ).toBe("By");
    expect(ENGLISH).toContain(
      "Every 5 minutes, OneUptime writes what each service and resource sent of each signal in those 5 minutes as the metric `oneuptime.telemetry.usage.bytes`, in bytes (`By`).",
    );

    for (const attribute of [
      TELEMETRY_USAGE_METRIC_PROJECT_ID_ATTRIBUTE,
      TELEMETRY_USAGE_METRIC_SIGNAL_ATTRIBUTE,
      TELEMETRY_USAGE_METRIC_RESOURCE_TYPE_ATTRIBUTE,
      TELEMETRY_USAGE_METRIC_RESOURCE_ID_ATTRIBUTE,
      TELEMETRY_USAGE_METRIC_RESOURCE_NAME_ATTRIBUTE,
    ]) {
      expect(ENGLISH).toContain(`| \`${attribute}\` |`);
    }

    // The signals ingest counts by resource: the budgets' slugs.
    const slugs: string = TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS.map(
      (
        signal: (typeof TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS)[number],
      ): string => {
        return `\`${getTelemetryIngestionBudgetSignalSlug(signal)}\``;
      },
    ).join(", ");
    expect(ENGLISH).toContain(
      `| \`signal\` | ${slugs.replace(/, ([^,]*)$/, " or $1")}. |`,
    );
    expect(ENGLISH).toContain(
      `\`${ServiceType.OpenTelemetry}\` for a service, \`${ServiceType.Host}\` for a host`,
    );
  });

  test("counts what is sent over OTLP and the logs from Fluent Bit, Fluentd and syslog, and not security events or session replays", () => {
    // The worker's case for each kind of job, up to the next one.
    const caseOf: (type: string) => string = (type: string): string => {
      const at: number = PROCESS_TELEMETRY.indexOf(
        `case TelemetryType.${type}:`,
      );
      const next: number = PROCESS_TELEMETRY.indexOf(
        "case TelemetryType.",
        at + 1,
      );

      expect({ type, found: at > 0 }).toEqual({ type, found: true });

      const block: string = PROCESS_TELEMETRY.slice(at, next);

      /*
       * A syslog or Fluent case hands its batch - staged, or carried in
       * the job by an earlier release (#12279) - to process<Kind>Batch.
       */
      const handedTo: Array<string> = Array.from(
        new Set(
          Array.from(
            block.matchAll(/await (process\w+Batch)\(/g),
            (match: RegExpMatchArray): string => {
              return match[1]!;
            },
          ),
        ),
      );

      return [
        block,
        ...handedTo.map((name: string): string => {
          const start: number = PROCESS_TELEMETRY.indexOf(
            `async function ${name}(`,
          );

          expect({ name, found: start > 0 }).toEqual({ name, found: true });

          return PROCESS_TELEMETRY.slice(
            start,
            PROCESS_TELEMETRY.indexOf("\n}\n", start),
          );
        }),
      ].join("\n");
    };

    for (const [type, attributedBy] of [
      ["Logs", "resolveAttributedOtelRequest"],
      ["Traces", "resolveAttributedOtelRequest"],
      ["Metrics", "resolveAttributedOtelRequest"],
      ["Profiles", "resolveAttributedOtelRequest"],
      // #10102: Fluent Bit's, Fluentd's and syslog's logs too.
      ["Syslog", "resolveAttributedRequestBody"],
      ["FluentLogs", "resolveAttributedRequestBody"],
    ] as Array<[string, string]>) {
      expect({
        type,
        counted: caseOf(type).includes(attributedBy),
      }).toEqual({ type, counted: true });
    }

    for (const type of ["SecurityEvents", "SessionReplay"]) {
      expect({
        type,
        counted: caseOf(type).includes("Attribution"),
      }).toEqual({ type, counted: false });
    }

    // #10716: and the syslog a probe forwards, each device's in its project.
    const probeSyslog: string = fs
      .readFileSync(
        path.resolve(
          __dirname,
          "../../../FeatureSet/Telemetry/Services/ProbeSyslogIngestService.ts",
        ),
        "utf8",
      )
      .replace(/\s+/g, "");

    expect(probeSyslog).toContain(
      "attribution:awaitTelemetryIngestAttribution.forBatch({",
    );
    expect(probeSyslog).toContain("awaitbudget.attribution?.settle();");

    expect(ENGLISH).toContain(
      "- **What is counted.** The logs, traces, metrics and profiles sent over OTLP are counted, and so are the logs from Fluent Bit, Fluentd or syslog, including the syslog network devices send to a probe. Security events and session replays are not.",
    );
  });

  test("costs nothing, is kept as long as monitor metrics, and has its names to itself", () => {
    expect(TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES).toContain(
      TelemetryUsageMetricType.UsageBytes,
    );
    expect(USAGE_METRICS_SWEEP).toContain(
      "const DEFAULT_RETENTION_DAYS: number = 30;",
    );
    expect(USAGE_METRICS_SWEEP).toContain("monitorMetricRetentionInDays: true");
    expect(
      TelemetryUsageMetricTypeUtil.isReservedMetricName(
        "OneUptime.Telemetry.Usage.anything",
      ),
    ).toBe(true);
    expect(ENGLISH).toContain(
      "30 days unless the instance admin changes it. Metric names that start with `" +
        TELEMETRY_USAGE_METRIC_NAME_PREFIX +
        "` are reserved for them",
    );
  });

  test.each(TRANSLATED_LANGUAGES)(
    "%s names the switch and its card as its Dashboard draws them",
    (language: string) => {
      const page: string = readPage(language, PAGE);

      for (const label of [
        "More settings",
        "Publish usage as metrics",
        "Usage as Metrics",
      ]) {
        const drawn: string = drawnDashboardLabel(language, label);

        expect({
          language,
          label,
          named: page.includes(`**${drawn}**`),
        }).toEqual({ language, label, named: true });
      }

      // The metric's name, its unit and its attributes are code.
      for (const code of [
        "`oneuptime.telemetry.usage.bytes`",
        "`By`",
        "`resourceName`",
        "`oneuptime.telemetry.usage.`",
      ]) {
        expect({ language, code, kept: page.includes(code) }).toEqual({
          language,
          code,
          kept: true,
        });
      }
    },
  );
});
