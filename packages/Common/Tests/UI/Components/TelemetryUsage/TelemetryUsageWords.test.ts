import fs from "fs";
import path from "path";
import ProductType from "../../../../Types/MeteredPlan/ProductType";
import ServiceType from "../../../../Types/Telemetry/ServiceType";
import {
  TELEMETRY_USAGE_EXCEPTIONS_SIGNAL,
  TELEMETRY_USAGE_PRODUCT_TYPES,
  TELEMETRY_USAGE_SIGNALS,
} from "../../../../Types/Telemetry/TelemetryUsage";
import { Translator } from "../../../../Types/Translator";
import {
  formatTelemetryUsageAmount,
  formatTelemetryUsageCost,
  formatTelemetryUsageExceptionsPart,
  formatTelemetryUsageRetention,
  formatTelemetryUsageSize,
  getTelemetryUsageResourceName,
  getTelemetryUsageResourceTypeLabel,
  getTelemetryUsageSignalTitle,
  getTelemetryUsageSignalTooltip,
  TELEMETRY_USAGE_EXCEPTIONS_BILLED_TOOLTIP,
  TELEMETRY_USAGE_RESOURCE_TYPE_LABELS,
  TELEMETRY_USAGE_SIGNAL_COLORS,
  TELEMETRY_USAGE_SIGNAL_TITLES,
  TELEMETRY_USAGE_SIGNAL_TOOLTIPS,
} from "../../../../UI/Components/TelemetryUsage/TelemetryUsageWords";
import { TELEMETRY_ENTITY_TYPES } from "../../../../UI/Utils/Telemetry/TelemetryEntityNames";
import { createTranslator } from "../../../../UI/Utils/TranslateTemplate";
import { describe, expect, test } from "@jest/globals";

const RUST_BILLABLE_FILE: string = path.resolve(
  __dirname,
  "../../../../../../rust/crates/ou-telemetry/src/billable.rs",
);
const EXCLUDED_BLOCK_PATTERN: RegExp =
  /pub const TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES: &\[&str\] = &\[([\s\S]*?)\];/;
const STRING_LITERAL_PATTERN: RegExp = /"([^"]+)"/g;

function readRustBillingExcludedEntityTypes(): Array<string> {
  const source: string = fs.readFileSync(RUST_BILLABLE_FILE, "utf8");
  const blockMatch: RegExpMatchArray | null = source.match(
    EXCLUDED_BLOCK_PATTERN,
  );

  if (!blockMatch || !blockMatch[1]) {
    throw new Error(
      `Could not find TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES in ${RUST_BILLABLE_FILE}`,
    );
  }

  return Array.from(
    blockMatch[1].matchAll(STRING_LITERAL_PATTERN),
    (match: RegExpMatchArray): string => {
      return match[1]!;
    },
  );
}

/*
 * What the usage pages call things (issue #5916): the signals, sizes from
 * kilobytes to gigabytes, costs to the cent, retention, and the resources -
 * in English here, and in the reader's language through the translator they
 * are handed (Tests/Dashboard/TelemetryUsageWordsInEveryLanguage holds the
 * locales to them).
 */

const english: Translator = createTranslator(undefined, "en");

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";

describe("the signals", () => {
  test("each has a title and a colour of its own, the exceptions among them", () => {
    for (const signal of TELEMETRY_USAGE_SIGNALS) {
      expect(TELEMETRY_USAGE_SIGNAL_TITLES[signal]).toBeTruthy();
      expect(TELEMETRY_USAGE_SIGNAL_COLORS[signal]).toBeTruthy();
    }

    for (const productType of TELEMETRY_USAGE_PRODUCT_TYPES) {
      expect(TELEMETRY_USAGE_SIGNAL_TITLES[productType]).toBeTruthy();
    }

    expect(new Set(Object.values(TELEMETRY_USAGE_SIGNAL_COLORS)).size).toBe(
      TELEMETRY_USAGE_SIGNALS.length,
    );
    expect(Object.keys(TELEMETRY_USAGE_SIGNAL_COLORS).sort()).toEqual(
      [...TELEMETRY_USAGE_SIGNALS].sort(),
    );
  });

  test("call the exceptions what the Exceptions pages call them (issue #6356)", () => {
    expect(
      getTelemetryUsageSignalTitle(TELEMETRY_USAGE_EXCEPTIONS_SIGNAL, english),
    ).toBe("Exceptions");
    expect(
      TELEMETRY_USAGE_SIGNAL_COLORS[TELEMETRY_USAGE_EXCEPTIONS_SIGNAL],
    ).toBe("violet");
  });

  test("say that Traces count spans, and exceptions only on the days counted before they were shown apart", () => {
    expect(
      getTelemetryUsageSignalTooltip(ProductType.Traces, {
        isCostIncluded: false,
      }),
    ).toBe(
      "Spans. Days counted before exceptions were shown apart include their exceptions too.",
    );
    // The same words whoever reads them: what Traces count is not billing.
    expect(
      getTelemetryUsageSignalTooltip(ProductType.Traces, {
        isCostIncluded: true,
      }),
    ).toBe(TELEMETRY_USAGE_SIGNAL_TOOLTIPS[ProductType.Traces]);
  });

  test("say where exceptions come from, and how they are billed only to who sees what usage cost", () => {
    expect(
      getTelemetryUsageSignalTooltip(TELEMETRY_USAGE_EXCEPTIONS_SIGNAL, {
        isCostIncluded: false,
      }),
    ).toBe("Exceptions recorded from spans and logs.");
    expect(
      getTelemetryUsageSignalTooltip(TELEMETRY_USAGE_EXCEPTIONS_SIGNAL, {
        isCostIncluded: true,
      }),
    ).toBe(
      "Exceptions recorded from spans and logs. Those found in spans are billed with Traces, and those found in logs with Logs.",
    );
    expect(TELEMETRY_USAGE_EXCEPTIONS_BILLED_TOOLTIP).toContain(
      TELEMETRY_USAGE_SIGNAL_TOOLTIPS[TELEMETRY_USAGE_EXCEPTIONS_SIGNAL]!,
    );
  });

  test("say nothing more for a signal its name says all of", () => {
    for (const productType of [
      ProductType.Logs,
      ProductType.Metrics,
      ProductType.SessionReplay,
      ProductType.SecurityEvents,
    ]) {
      expect(
        getTelemetryUsageSignalTooltip(productType, { isCostIncluded: true }),
      ).toBeUndefined();
    }

    expect(
      getTelemetryUsageSignalTooltip(ProductType.Profiles, {
        isCostIncluded: false,
      }),
    ).toBe("Profiles, and the samples recorded with them.");
  });

  test("are named as the explorers name them", () => {
    expect(getTelemetryUsageSignalTitle(ProductType.Logs, english)).toBe(
      "Logs",
    );
    expect(
      getTelemetryUsageSignalTitle(ProductType.SessionReplay, english),
    ).toBe("Session Replays");
    expect(
      getTelemetryUsageSignalTitle(ProductType.SecurityEvents, english),
    ).toBe("Security Events");
  });
});

describe("a size", () => {
  test.each([
    [0, "0\u00A0GB"],
    [1, "1\u00A0GB"],
    [12.345, "12.35\u00A0GB"],
    [1024, "1,024\u00A0GB"],
    [0.5, "512\u00A0MB"],
    [0.0005, "524.3\u00A0KB"],
    // A row smaller than a tenth of a kilobyte still shows there was one.
    [0.0000000001, "0.1\u00A0KB"],
  ])("of %f GB reads %s", (gigabytes: number, expected: string) => {
    expect(formatTelemetryUsageSize(gigabytes, english)).toBe(expected);
  });

  test("never reads as a negative or broken number", () => {
    expect(formatTelemetryUsageSize(-3, english)).toBe("0\u00A0GB");
    expect(formatTelemetryUsageSize(Number.NaN, english)).toBe("0\u00A0GB");
  });

  test("is written the reader's way", () => {
    const german: Translator = createTranslator(undefined, "de");

    expect(formatTelemetryUsageSize(1234.5, german)).toBe("1.234,5\u00A0GB");
  });
});

describe("a Traces row's exceptions", () => {
  test("read as a size, under the GB the row is billed for", () => {
    expect(formatTelemetryUsageExceptionsPart(0.5, english)).toBe(
      "Exceptions: 512\u00A0MB",
    );
    expect(formatTelemetryUsageExceptionsPart(12.345, english)).toBe(
      "Exceptions: 12.35\u00A0GB",
    );
  });

  test("in the reader's language", () => {
    const words: Record<string, string> = {
      "Exceptions: {{size}}": "Ausnahmen: {{size}}",
    };
    const german: Translator = createTranslator(
      (key: string): string | undefined => {
        return words[key];
      },
      "de",
    );

    expect(formatTelemetryUsageExceptionsPart(1234.5, german)).toBe(
      "Ausnahmen: 1.234,5\u00A0GB",
    );
  });
});

describe("a cost", () => {
  test("is to the cent, in US dollars", () => {
    expect(formatTelemetryUsageCost(4.256, english)).toBe("4.26 USD");
    expect(formatTelemetryUsageCost(0, english)).toBe("0 USD");
  });

  test("sits beside the size only where it is known", () => {
    expect(formatTelemetryUsageAmount({ dataIngestedInGB: 2 }, english)).toBe(
      "2\u00A0GB",
    );
    expect(
      formatTelemetryUsageAmount(
        { dataIngestedInGB: 2, totalCostInUSD: 0.5 },
        english,
      ),
    ).toBe("2\u00A0GB · 0.5 USD");
  });
});

describe("a resource's retention", () => {
  test("is its telemetry's", () => {
    expect(
      formatTelemetryUsageRetention(
        { retentionInDays: 15, sessionReplayRetentionInDays: null },
        english,
      ),
    ).toBe("15 days");
    expect(
      formatTelemetryUsageRetention(
        { retentionInDays: 1, sessionReplayRetentionInDays: null },
        english,
      ),
    ).toBe("1 day");
  });

  test("names its session replays' apart, when it kept any", () => {
    expect(
      formatTelemetryUsageRetention(
        { retentionInDays: 30, sessionReplayRetentionInDays: 7 },
        english,
      ),
    ).toBe("30 days · Session replays: 7 days");
    expect(
      formatTelemetryUsageRetention(
        { retentionInDays: null, sessionReplayRetentionInDays: 7 },
        english,
      ),
    ).toBe("7 days");
  });

  test("is nothing when none was counted", () => {
    expect(
      formatTelemetryUsageRetention(
        { retentionInDays: null, sessionReplayRetentionInDays: null },
        english,
      ),
    ).toBe("");
  });
});

describe("a resource", () => {
  test("is called by its name", () => {
    expect(
      getTelemetryUsageResourceName(
        {
          primaryEntityId: "22222222-2222-4222-8222-222222222222",
          primaryEntityType: ServiceType.OpenTelemetry,
          name: "checkout",
        },
        PROJECT_ID,
        english,
      ),
    ).toBe("checkout");
  });

  test("that named no service is the project's Unknown Service", () => {
    for (const type of [ServiceType.Unknown, ServiceType.OpenTelemetry]) {
      expect(
        getTelemetryUsageResourceName(
          { primaryEntityId: PROJECT_ID, primaryEntityType: type, name: null },
          PROJECT_ID,
          english,
        ),
      ).toBe("Unknown Service");
    }
  });

  test("that is gone is its kind and the start of its id", () => {
    expect(
      getTelemetryUsageResourceName(
        {
          primaryEntityId: "abcdef12-2222-4222-8222-222222222222",
          primaryEntityType: ServiceType.DockerHost,
          name: null,
        },
        PROJECT_ID,
        english,
      ),
    ).toBe("Docker Host abcdef12");
  });

  test("of every kind usage is counted for has the label the explorers give it", () => {
    const excludedEntityTypes: Array<string> =
      readRustBillingExcludedEntityTypes();
    expect(excludedEntityTypes.length).toBeGreaterThan(0);

    for (const type of Object.values(ServiceType) as Array<ServiceType>) {
      if (excludedEntityTypes.includes(type)) {
        continue;
      }

      expect({
        type,
        label: TELEMETRY_USAGE_RESOURCE_TYPE_LABELS[type],
      }).toEqual({ type, label: TELEMETRY_ENTITY_TYPES[type].label });
    }
  });

  test("of no kind is a Service, as legacy rows are", () => {
    expect(getTelemetryUsageResourceTypeLabel(null, english)).toBe("Service");
    expect(getTelemetryUsageResourceTypeLabel("SomethingNew", english)).toBe(
      "Service",
    );
  });
});
