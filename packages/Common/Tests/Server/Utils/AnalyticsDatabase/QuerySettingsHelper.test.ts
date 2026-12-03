import QuerySettingsHelper, {
  getQuerySettings,
  getGuardrailTierLimits,
  getGlobalReadGuardrailSettings,
  DEFAULT_MAX_MEMORY_USAGE_IN_BYTES,
  DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_GROUP_BY_IN_BYTES,
  DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_SORT_IN_BYTES,
  DEFAULT_INTERACTIVE_MAX_BYTES_TO_READ_IN_BYTES,
  DEFAULT_INTERACTIVE_MAX_ROWS_TO_READ,
  DEFAULT_INTERACTIVE_MAX_RESULT_ROWS,
  DEFAULT_SUGGESTION_MAX_BYTES_TO_READ_IN_BYTES,
  DEFAULT_SUGGESTION_MAX_ROWS_TO_READ,
  DEFAULT_SUGGESTION_MAX_RESULT_ROWS,
  DEFAULT_EXPORT_MAX_BYTES_TO_READ_IN_BYTES,
  DEFAULT_EXPORT_MAX_ROWS_TO_READ,
  DEFAULT_EXPORT_MAX_RESULT_ROWS,
  DEFAULT_BACKGROUND_MAX_BYTES_TO_READ_IN_BYTES,
  DEFAULT_BACKGROUND_MAX_ROWS_TO_READ,
  DEFAULT_BACKGROUND_MAX_RESULT_ROWS,
} from "../../../../Server/Utils/AnalyticsDatabase/QuerySettingsHelper";
import AnalyticsDatabaseService from "../../../../Server/Services/AnalyticsDatabaseService";

/*
 * Unit tests for getQuerySettings — the builder for the trailing
 * ` SETTINGS ...` clause appended verbatim to every ClickHouse read query.
 *
 * The clause is NOT parameterized; it is concatenated straight into SQL, so
 * the exact emitted text matters. These tests lock down:
 *   - the always-present per-query memory ceiling and spill thresholds,
 *   - correct quoting (strings single-quoted, numbers bare),
 *   - the conditional execution-time / overflow-mode settings, and
 *   - the ordering of the emitted parts.
 */

describe("getQuerySettings", () => {
  test("always emits the memory ceiling and spill thresholds by default", () => {
    const clause: string = getQuerySettings();

    expect(clause).toBe(
      ` SETTINGS max_memory_usage = ${DEFAULT_MAX_MEMORY_USAGE_IN_BYTES}, ` +
        `max_bytes_before_external_group_by = ${DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_GROUP_BY_IN_BYTES}, ` +
        `max_bytes_before_external_sort = ${DEFAULT_MAX_BYTES_BEFORE_EXTERNAL_SORT_IN_BYTES}`,
    );
  });

  test("produces the same output whether called with no args or undefined", () => {
    expect(getQuerySettings()).toBe(getQuerySettings(undefined));
  });

  test("always starts with the ` SETTINGS ` keyword and a leading space", () => {
    expect(getQuerySettings().startsWith(" SETTINGS ")).toBe(true);
    expect(
      getQuerySettings({ maxExecutionTimeInSeconds: 30 }).startsWith(
        " SETTINGS ",
      ),
    ).toBe(true);
  });

  test("omits execution-time settings when not provided", () => {
    const clause: string = getQuerySettings();

    expect(clause).not.toContain("max_execution_time");
    expect(clause).not.toContain("timeout_overflow_mode");
  });

  test("includes max_execution_time when provided", () => {
    const clause: string = getQuerySettings({ maxExecutionTimeInSeconds: 45 });

    expect(clause).toContain("max_execution_time = 45");
    // Execution time is emitted before the memory settings.
    expect(clause.indexOf("max_execution_time")).toBeLessThan(
      clause.indexOf("max_memory_usage"),
    );
  });

  test("single-quotes the timeout overflow mode", () => {
    expect(getQuerySettings({ timeoutOverflowMode: "break" })).toContain(
      "timeout_overflow_mode = 'break'",
    );
    expect(getQuerySettings({ timeoutOverflowMode: "throw" })).toContain(
      "timeout_overflow_mode = 'throw'",
    );
  });

  test("emits execution time before overflow mode before memory settings", () => {
    const clause: string = getQuerySettings({
      maxExecutionTimeInSeconds: 10,
      timeoutOverflowMode: "break",
    });

    const timePos: number = clause.indexOf("max_execution_time");
    const overflowPos: number = clause.indexOf("timeout_overflow_mode");
    const memoryPos: number = clause.indexOf("max_memory_usage");

    expect(timePos).toBeGreaterThan(-1);
    expect(timePos).toBeLessThan(overflowPos);
    expect(overflowPos).toBeLessThan(memoryPos);
  });

  test("honours overrides for the memory ceiling and spill thresholds", () => {
    const clause: string = getQuerySettings({
      maxMemoryUsageInBytes: 100,
      maxBytesBeforeExternalGroupByInBytes: 50,
      maxBytesBeforeExternalSortInBytes: 25,
    });

    expect(clause).toContain("max_memory_usage = 100");
    expect(clause).toContain("max_bytes_before_external_group_by = 50");
    expect(clause).toContain("max_bytes_before_external_sort = 25");
    // The defaults must not leak through when overridden.
    expect(clause).not.toContain(`${DEFAULT_MAX_MEMORY_USAGE_IN_BYTES}`);
  });

  test("emits numeric additional settings without quotes", () => {
    const clause: string = getQuerySettings({
      additionalSettings: { max_threads: 4 },
    });

    expect(clause).toContain("max_threads = 4");
    expect(clause).not.toContain("max_threads = '4'");
  });

  test("single-quotes string additional settings", () => {
    const clause: string = getQuerySettings({
      additionalSettings: { optimize_aggregation_in_order: "1" },
    });

    expect(clause).toContain("optimize_aggregation_in_order = '1'");
  });

  test("appends additional settings after the memory settings", () => {
    const clause: string = getQuerySettings({
      additionalSettings: { optimize_use_projections: 1 },
    });

    expect(clause.indexOf("max_bytes_before_external_sort")).toBeLessThan(
      clause.indexOf("optimize_use_projections"),
    );
  });

  test("joins every setting with a comma-and-space separator", () => {
    const clause: string = getQuerySettings({
      maxExecutionTimeInSeconds: 5,
      timeoutOverflowMode: "throw",
      additionalSettings: { max_threads: 2 },
    });

    /*
     * The clause after " SETTINGS " is a comma-separated list; splitting it
     * must yield one entry per emitted setting (2 conditional + 3 memory + 1
     * extra).
     */
    const body: string = clause.replace(" SETTINGS ", "");
    expect(body.split(", ").length).toBe(6);
  });

  test("class static method delegates to the standalone function", () => {
    const options: { maxExecutionTimeInSeconds: number } = {
      maxExecutionTimeInSeconds: 12,
    };

    expect(QuerySettingsHelper.getQuerySettings(options)).toBe(
      getQuerySettings(options),
    );
    expect(QuerySettingsHelper.getQuerySettings()).toBe(getQuerySettings());
  });

  describe("byte, row, and result guardrails", () => {
    const withEnv: <T>(
      overrides: Record<string, string | undefined>,
      fn: () => T,
    ) => T = <T>(
      overrides: Record<string, string | undefined>,
      fn: () => T,
    ): T => {
      const previous: Record<string, string | undefined> = {};
      for (const [key, val] of Object.entries(overrides)) {
        previous[key] = process.env[key];
        if (val === undefined) {
          delete process.env[key];
        } else {
          process.env[key] = val;
        }
      }
      try {
        return fn();
      } finally {
        for (const [key, val] of Object.entries(previous)) {
          if (val === undefined) {
            delete process.env[key];
          } else {
            process.env[key] = val;
          }
        }
      }
    };

    test("emits explicit max_bytes_to_read, max_rows_to_read, max_result_rows, and read_overflow_mode", () => {
      const clause: string = getQuerySettings({
        maxBytesToRead: 5_000_000,
        maxRowsToRead: 250_000,
        maxResultRows: 500,
        readOverflowMode: "break",
      });

      expect(clause).toContain("max_bytes_to_read = 5000000");
      expect(clause).toContain("max_rows_to_read = 250000");
      expect(clause).toContain("max_result_rows = 500");
      expect(clause).toContain("read_overflow_mode = 'break'");
    });

    test("emits tiered defaults for interactive, suggestion, export, and background tiers", () => {
      const interactive: string = getQuerySettings({ tier: "interactive" });
      expect(interactive).toContain(
        `max_bytes_to_read = ${DEFAULT_INTERACTIVE_MAX_BYTES_TO_READ_IN_BYTES}`,
      );
      expect(interactive).toContain(
        `max_rows_to_read = ${DEFAULT_INTERACTIVE_MAX_ROWS_TO_READ}`,
      );
      expect(interactive).toContain(
        `max_result_rows = ${DEFAULT_INTERACTIVE_MAX_RESULT_ROWS}`,
      );

      expect(getGuardrailTierLimits("suggestion")).toEqual({
        maxBytesToRead: DEFAULT_SUGGESTION_MAX_BYTES_TO_READ_IN_BYTES,
        maxRowsToRead: DEFAULT_SUGGESTION_MAX_ROWS_TO_READ,
        maxResultRows: DEFAULT_SUGGESTION_MAX_RESULT_ROWS,
      });
      expect(getGuardrailTierLimits("export")).toEqual({
        maxBytesToRead: DEFAULT_EXPORT_MAX_BYTES_TO_READ_IN_BYTES,
        maxRowsToRead: DEFAULT_EXPORT_MAX_ROWS_TO_READ,
        maxResultRows: DEFAULT_EXPORT_MAX_RESULT_ROWS,
      });
      expect(getGuardrailTierLimits("background")).toEqual({
        maxBytesToRead: DEFAULT_BACKGROUND_MAX_BYTES_TO_READ_IN_BYTES,
        maxRowsToRead: DEFAULT_BACKGROUND_MAX_ROWS_TO_READ,
        maxResultRows: DEFAULT_BACKGROUND_MAX_RESULT_ROWS,
      });
    });

    test("explicit per-call values override tier defaults and 0 disables a tier limit", () => {
      const clause: string = getQuerySettings({
        tier: "interactive",
        maxBytesToRead: 1024,
        maxRowsToRead: 0,
        maxResultRows: 42,
      });

      expect(clause).toContain("max_bytes_to_read = 1024");
      expect(clause).not.toContain("max_rows_to_read");
      expect(clause).toContain("max_result_rows = 42");
    });

    test("honours env overrides for tier guardrails and falls back on invalid values", () => {
      withEnv(
        {
          CLICKHOUSE_INTERACTIVE_MAX_BYTES_TO_READ: "123456789",
          CLICKHOUSE_INTERACTIVE_MAX_ROWS_TO_READ: "0",
          CLICKHOUSE_INTERACTIVE_MAX_RESULT_ROWS: "not-a-number",
        },
        () => {
          expect(getGuardrailTierLimits("interactive")).toEqual({
            maxBytesToRead: 123456789,
            maxRowsToRead: DEFAULT_INTERACTIVE_MAX_ROWS_TO_READ,
            maxResultRows: DEFAULT_INTERACTIVE_MAX_RESULT_ROWS,
          });
        },
      );
    });

    test("AnalyticsDatabaseService.getReadSettings attaches global env guardrail ceilings when configured", () => {
      withEnv(
        {
          CLICKHOUSE_READ_MAX_BYTES_TO_READ: "999999",
          CLICKHOUSE_READ_MAX_ROWS_TO_READ: "888888",
          CLICKHOUSE_READ_MAX_RESULT_ROWS: "777",
        },
        () => {
          expect(getGlobalReadGuardrailSettings()).toEqual({
            max_bytes_to_read: "999999",
            max_rows_to_read: "888888",
            max_result_rows: "777",
          });

          expect(
            AnalyticsDatabaseService.getReadSettings({
              hasTimeLimit: true,
              useMigrationConnection: false,
            }),
          ).toEqual({
            max_bytes_to_read: "999999",
            max_rows_to_read: "888888",
            max_result_rows: "777",
            http_wait_end_of_query: 1,
          });

          // Caller overrides win.
          expect(
            AnalyticsDatabaseService.getReadSettings({
              hasTimeLimit: false,
              useMigrationConnection: false,
              clickhouseSettings: { max_rows_to_read: "100" },
            }),
          ).toEqual({
            max_bytes_to_read: "999999",
            max_rows_to_read: "100",
            max_result_rows: "777",
          });

          // Migrations are never restricted by interactive read ceilings.
          expect(
            AnalyticsDatabaseService.getReadSettings({
              hasTimeLimit: true,
              useMigrationConnection: true,
            }),
          ).toBeUndefined();
        },
      );
    });
  });

  /*
   * A read that walks the sort key in order and stops at its LIMIT (issue
   * #12263). ClickHouse checks max_rows_to_read against the rows such a read
   * may reach, the whole window, so the tier's row cap refused a newest-first
   * sample of a busy project that read a few granules. The read keeps the
   * tier's other caps, which ClickHouse checks against what it reads and
   * returns.
   */
  describe("a read that stops at its LIMIT", () => {
    test.each(["interactive", "suggestion", "export", "background"] as const)(
      "leaves the %s tier's row cap out, and keeps its byte and result caps",
      (tier: "interactive" | "suggestion" | "export" | "background") => {
        const clause: string = getQuerySettings({
          tier: tier,
          stopsAtLimit: true,
        });

        expect(clause).not.toContain("max_rows_to_read");
        expect(clause).toContain(
          `max_bytes_to_read = ${getGuardrailTierLimits(tier).maxBytesToRead}`,
        );
        expect(clause).toContain(
          `max_result_rows = ${getGuardrailTierLimits(tier).maxResultRows}`,
        );
      },
    );

    test("is otherwise the clause the tier writes", () => {
      expect(
        getQuerySettings({
          maxExecutionTimeInSeconds: 45,
          timeoutOverflowMode: "throw",
          tier: "interactive",
          boundScanMemory: true,
          stopsAtLimit: true,
        }),
      ).toBe(
        getQuerySettings({
          maxExecutionTimeInSeconds: 45,
          timeoutOverflowMode: "throw",
          tier: "interactive",
          boundScanMemory: true,
        }).replace(
          `, max_rows_to_read = ${DEFAULT_INTERACTIVE_MAX_ROWS_TO_READ}`,
          "",
        ),
      );
    });

    test("an explicit row cap still applies", () => {
      const clause: string = getQuerySettings({
        tier: "interactive",
        stopsAtLimit: true,
        maxRowsToRead: 1_000_000,
      });

      expect(clause).toContain("max_rows_to_read = 1000000");
    });

    test("without a tier it changes nothing", () => {
      expect(getQuerySettings({ stopsAtLimit: true })).toBe(getQuerySettings());
      expect(
        getQuerySettings({ stopsAtLimit: false, tier: "interactive" }),
      ).toBe(getQuerySettings({ tier: "interactive" }));
    });
  });
});
