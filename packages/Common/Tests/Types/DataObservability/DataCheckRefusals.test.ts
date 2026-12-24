import {
  CHECK_NOT_WRITTEN_REFUSAL,
  CustomSqlRefusal,
  DATA_CHECK_REFUSALS_WITH_VALUES,
  DataBiToolRefusal,
  DataCheckAlertRefusal,
  DataCheckFromSentenceRefusal,
  DataMonitorLeftRefusal,
  DataProductRefusal,
  DataReconciliationRefusal,
  MongoPipelineRefusal,
  RULE_NOT_A_CHECK_REFUSAL,
} from "../../../Types/DataObservability/DataCheckRefusals";
import {
  getRefusalText,
  readRefusalValues,
} from "../../../Types/Exception/RefusalWithValues";
import { isErrorSentence } from "../../../Types/Exception/ErrorMessageRule";
import {
  DASHBOARD_LANGUAGES,
  isWordedInDashboardLocale,
  placeholdersOf,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";
import { describe, expect, test } from "@jest/globals";

/*
 * WHY A DATA CHECK OR A RECONCILIATION WAS NOT WRITTEN, ADDED OR SET UP
 * (#7530).
 *
 * The server's refusals read English on every page of Write a Check from a
 * Sentence, Suggested Checks and the Reconciliations page. Each is a key of
 * the Dashboard's locales now. These pin that the English the server sends
 * - which an API client, the CLI and Terraform read as it is - did not
 * change, that every Dashboard language words each one, and that the two
 * with a value in them are read back out of the English.
 */

const FIXED_REFUSALS: Array<string> = [
  ...Object.values(DataCheckFromSentenceRefusal),
  ...Object.values(CustomSqlRefusal),
  ...Object.values(MongoPipelineRefusal),
  ...Object.values(DataReconciliationRefusal),
  ...Object.values(DataMonitorLeftRefusal),
  ...Object.values(DataCheckAlertRefusal),
  ...Object.values(DataProductRefusal),
  ...Object.values(DataBiToolRefusal),
];

const ALL_KEYS: Array<string> = [
  ...FIXED_REFUSALS,
  ...DATA_CHECK_REFUSALS_WITH_VALUES.map((refusal: { template: string }) => {
    return refusal.template;
  }),
];

describe("the English the server sends is what it always sent", () => {
  test("word for word", () => {
    expect(FIXED_REFUSALS).toEqual([
      "Say the rule the check should hold to.",
      "The table was not found.",
      "Data Observability does not run checks on this table's database.",
      "The AI's answer was not a check. Say the rule another way, or write the check yourself.",
      "The AI's query does not name its number value. Say the rule another way, or write the check yourself.",
      "The AI's pipeline does not name its number value. Say the rule another way, or write the check yourself.",
      "Custom SQL needs a query.",
      "Custom SQL is too long.",
      "Custom SQL must be a single query.",
      "Custom SQL must start with SELECT or WITH.",
      "Custom SQL may only read.",
      "Dataverse's SQL has no WITH: write the query as one SELECT, with a subquery where it needs one.",
      "Custom SQL has unbalanced parentheses.",
      "Take the zero character (NUL) out of the query: databases read it in two ways.",
      "Write a quote inside a text twice (''), not with a backslash before it: databases read a backslash in two ways.",
      "Take out the comment that begins with /*! or /*M!: some databases run what is in it.",
      "Take out the comment inside a comment: databases read it in two ways.",
      "Begin a comment with -- and a blank: without the blank, or with # or //, databases read it in two ways.",
      "Begin a comment after a currency sign ($) or an unfinished number (5e) on a new line: databases read -- there in two ways.",
      "End each line with a line feed (LF or CR LF): databases read a carriage return (CR) alone in two ways.",
      "Write a text between single quotes ('), not between dollar signs ($$).",
      "Close every square bracket, and leave quotes and comments out of them: databases read those in two ways.",
      "The query holds a quote, a square bracket or a comment that does not end.",
      "A custom check needs an aggregation pipeline.",
      "The aggregation pipeline is too long.",
      'A MongoDB custom check is an aggregation pipeline as JSON: [{ "$match": ... }, { "$count": "value" }].',
      "The aggregation pipeline may only read: no $out, $merge, $function, $accumulator or $where.",
      "Reconciliation not found.",
      "The reconciliation's source needs a table.",
      "The reconciliation's target needs a table.",
      "This project is missing an operational or offline monitor status, or an incident or alert severity. Add them in Settings, then save the reconciliation again.",
      "Somebody changed its monitor, and what this check says is not found there any more. The monitor was left as it is. Change it on its own page, or delete it and save the check again to get a new one.",
      "Somebody changed its monitor, and what this reconciliation says is not found there any more. The monitor was left as it is. Change it on its own page, or delete it and save the reconciliation again to get a new one.",
      "Somebody changed its monitor, and what this data product says is not found there any more. The monitor was left as it is. Change it on its own page, or delete it and save the data product again to get a new one.",
      "Somebody changed its monitor, and what this BI tool says is not found there any more. The monitor was left as it is. Change it on its own page, or delete it and save the BI tool again to get a new one.",
      "You do not have permission to change its monitor. The monitor was left as it is.",
      "You do not have permission to delete its monitor. The monitor was left as it is.",
      "Data check not found.",
      "This project is missing an operational or offline monitor status, or an incident or alert severity. Add them in Settings, then save the check again.",
      "Data product not found.",
      "This project is missing an operational or degraded monitor status, or an incident or alert severity. Add them in Settings, then save the data product again.",
      "No such BI tool in this project.",
      "This project is missing an operational or offline monitor status, or an incident or alert severity. Add them in Settings, then save the BI tool again.",
    ]);
  });

  test("the two with a value, filled", () => {
    expect(
      getRefusalText(RULE_NOT_A_CHECK_REFUSAL, { reason: "no such column" }),
    ).toBe("The rule could not be made a check: no such column");
    expect(
      getRefusalText(CHECK_NOT_WRITTEN_REFUSAL, {
        reason: "Custom SQL may only read.",
      }),
    ).toBe(
      "OneUptime AI could not write a check OneUptime can run for that rule (Custom SQL may only read.) Say it another way, or write the check yourself.",
    );
  });

  test("each fixed refusal is a sentence", () => {
    for (const refusal of FIXED_REFUSALS) {
      expect({ refusal, isSentence: isErrorSentence(refusal) }).toEqual({
        refusal,
        isSentence: true,
      });
    }
  });
});

describe("the Dashboard can say each in the reader's language", () => {
  test("each is a key of en.json, mapped to itself", () => {
    const english: Record<string, string> = readDashboardLocale("en");

    for (const key of ALL_KEYS) {
      expect({ key, value: english[key] }).toEqual({ key, value: key });
    }
  });

  test.each(DASHBOARD_LANGUAGES)("%s words every one", (language: string) => {
    const notWorded: Array<string> = ALL_KEYS.filter((key: string) => {
      return !isWordedInDashboardLocale(key, language);
    });

    expect(notWorded).toEqual([]);
  });

  test.each(DASHBOARD_LANGUAGES)(
    "%s keeps each sentence's {{reason}}, once",
    (language: string) => {
      const words: Record<string, string> = readDashboardLocale(language);

      for (const refusal of DATA_CHECK_REFUSALS_WITH_VALUES) {
        const said: string = words[refusal.template] || "";

        expect(placeholdersOf(said)).toEqual(["{{reason}}"]);
        expect(said.split("{{reason}}")).toHaveLength(2);
      }
    },
  );

  test.each(DASHBOARD_LANGUAGES)(
    "%s keeps the words a person types as they are written",
    (language: string) => {
      const words: Record<string, string> = readDashboardLocale(language);

      expect(words[CustomSqlRefusal.notARead]).toContain("SELECT");
      expect(words[CustomSqlRefusal.notARead]).toContain("WITH");
      expect(words[CustomSqlRefusal.dataverseNoWith]).toContain("SELECT");
      expect(words[CustomSqlRefusal.backslash]).toContain("''");
      expect(words[CustomSqlRefusal.commentThatRuns]).toContain("/*!");
      expect(words[CustomSqlRefusal.commentThatRuns]).toContain("/*M!");
      expect(words[CustomSqlRefusal.commentStart]).toContain("--");
      expect(words[CustomSqlRefusal.commentAfterSign]).toContain("5e");
      expect(words[CustomSqlRefusal.lineEnd]).toContain("CR LF");
      expect(words[CustomSqlRefusal.dollarQuote]).toContain("$$");
      expect(words[MongoPipelineRefusal.notJson]).toContain(
        '[{ "$match": ... }, { "$count": "value" }]',
      );

      for (const stage of [
        "$out",
        "$merge",
        "$function",
        "$accumulator",
        "$where",
      ]) {
        expect(words[MongoPipelineRefusal.writes]).toContain(stage);
      }

      for (const key of [
        DataCheckFromSentenceRefusal.queryNamesNoValue,
        DataCheckFromSentenceRefusal.pipelineNamesNoValue,
      ]) {
        expect(words[key]).toContain("value");
      }
    },
  );
});

describe("the two with a value are read back out of the English", () => {
  test.each([
    "no such column",
    "the table has no column for when an order was refunded",
    "این جدول ستونی برای بازپرداخت ندارد.",
    "テーブルに返金日の列がありません。",
    "a why (with brackets) of its own.",
  ])("%j", (reason: string) => {
    for (const refusal of DATA_CHECK_REFUSALS_WITH_VALUES) {
      const values: Record<string, unknown> | null = readRefusalValues(
        refusal,
        getRefusalText(refusal, { reason }),
      );

      expect(values).not.toBeNull();
      expect(JSON.stringify(values)).toContain(JSON.stringify(reason));
    }
  });

  test("a fixed refusal, or another message, is not one of them", () => {
    for (const refusal of DATA_CHECK_REFUSALS_WITH_VALUES) {
      for (const message of [
        ...FIXED_REFUSALS,
        "The rule could not be made a check:",
        "OneUptime AI could not write a check",
        "",
      ]) {
        expect(readRefusalValues(refusal, message)).toBeNull();
      }
    }
  });
});
