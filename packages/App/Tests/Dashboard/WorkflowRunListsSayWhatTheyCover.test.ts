import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  getProjectWorkflowRunListCopy,
  getWorkflowRunListCopy,
  WorkflowRunListCopy,
} from "../../FeatureSet/Dashboard/src/Pages/Workflow/WorkflowRunListCopy";

/*
 * THE WORKFLOW RUN LISTS SAY WHAT THEY COVER, ON ONEUPTIME CLOUD AND ON A
 * SELF-HOSTED SERVER (#12500).
 *
 * Workflows > Runs and a workflow's Runs tab filter by no date: each shows
 * every run the server keeps. Both said "from the last 30 days" everywhere,
 * which only OneUptime Cloud makes true, as it deletes a run after 30 days.
 * A self-hosted server keeps runs as long as it keeps run logs - 90 days
 * unless its admin chose another length, or forever (#12202) - so there the
 * lists showed older runs under a description that said they covered 30
 * days, and an empty list said nothing ran in the last 30 days. Each list
 * now says the last 30 days only where billing is on, and elsewhere that it
 * covers as long as the server keeps run logs, in every language the
 * Dashboard speaks.
 */

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

const LOCALES: Array<string> = [
  "de",
  "fr",
  "es",
  "it",
  "pt",
  "nl",
  "da",
  "no",
  "sv",
  "ru",
  "ja",
  "ko",
  "zh-CN",
  "zh-TW",
  "hi",
  "fa",
  "ar",
];

const localeFiles: Map<string, Record<string, unknown>> = new Map();

// Each locale file read once: tens of thousands of keys each.
function readLocale(code: string): Record<string, unknown> {
  let locale: Record<string, unknown> | undefined = localeFiles.get(code);

  if (!locale) {
    locale = JSON.parse(
      fs.readFileSync(path.join(DASHBOARD_SRC, "Locales", `${code}.json`), {
        encoding: "utf8",
      }),
    ) as Record<string, unknown>;
    localeFiles.set(code, locale);
  }

  return locale;
}

function readWorkflowPage(file: string): string {
  return fs.readFileSync(path.join(DASHBOARD_SRC, "Pages", "Workflow", file), {
    encoding: "utf8",
  });
}

interface RunList {
  name: string;
  file: string;
  copyOf: (isBillingEnabled: boolean) => WorkflowRunListCopy;
  call: string;
}

const RUN_LISTS: Array<RunList> = [
  {
    name: "Workflows > Runs",
    file: "Logs.tsx",
    copyOf: getProjectWorkflowRunListCopy,
    call: "getProjectWorkflowRunListCopy(BILLING_ENABLED)",
  },
  {
    name: "a workflow's Runs tab",
    file: "View/Logs.tsx",
    copyOf: getWorkflowRunListCopy,
    call: "getWorkflowRunListCopy(BILLING_ENABLED)",
  },
];

describe.each(RUN_LISTS)("$name", (list: RunList) => {
  test("on OneUptime Cloud, where billing is on, covers the last 30 days, as Cloud keeps runs 30 days", () => {
    const cloud: WorkflowRunListCopy = list.copyOf(true);

    expect(cloud.description).toMatch(/, from the last 30 days\.$/);
    expect(cloud.noItemsMessage).toMatch(/ in the last 30 days\.$/);
  });

  test("on a self-hosted server, covers as long as the server keeps run logs, and names no number of days", () => {
    const selfHosted: WorkflowRunListCopy = list.copyOf(false);

    expect(selfHosted.description).toMatch(
      /, for as long as this server keeps run logs\.$/,
    );
    expect(selfHosted.noItemsMessage).toMatch(
      / in the time this server keeps run logs\.$/,
    );

    for (const text of [selfHosted.description, selfHosted.noItemsMessage]) {
      expect(text).not.toMatch(/[0-9]/);
    }
  });

  test("the page picks its words by whether billing is on, and words no range of its own", () => {
    const source: string = readWorkflowPage(list.file);

    expect(source).toContain(list.call);
    expect(source).toContain(
      'import { BILLING_ENABLED } from "Common/UI/Config";',
    );
    expect(source).toContain("description: listCopy.description,");
    expect(source).toContain("noItemsMessage={listCopy.noItemsMessage}");
    expect(source).not.toContain("from the last 30 days.");
    expect(source).not.toContain("in the last 30 days.");
  });

  test("every sentence of both is a key in English and worded in each of the other seventeen languages", () => {
    const english: Record<string, unknown> = readLocale("en");
    const unworded: Array<string> = [];

    for (const isBillingEnabled of [true, false]) {
      const copy: WorkflowRunListCopy = list.copyOf(isBillingEnabled);

      for (const key of [copy.description, copy.noItemsMessage]) {
        expect(english[key]).toBe(key);

        for (const code of LOCALES) {
          const value: unknown = readLocale(code)[key];

          if (typeof value !== "string" || !value.trim() || value === key) {
            unworded.push(`${code}: ${key}`);
          }
        }
      }
    }

    expect(unworded).toEqual([]);
  });
});

// What the check above would see if a list said 30 days on every server again.
test("the self-hosted words are not the Cloud's (negative control)", () => {
  for (const list of RUN_LISTS) {
    expect(list.copyOf(false)).not.toEqual(list.copyOf(true));
    expect(list.copyOf(false).description).not.toMatch(/30 days/);
  }
});
