import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render } from "@testing-library/react";
import React from "react";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import GenericObject from "../../../../Types/GenericObject";
import Table from "../../../../UI/Components/Table/Table";
import {
  getTableHeaderUnspacedNameClassName,
  TABLE_HEADER_UNSPACED_LONG_NAME_CLASS_NAME,
  TABLE_HEADER_UNSPACED_SHORT_NAME_CLASS_NAME,
} from "../../../../UI/Components/Table/TableLayout";
import Column from "../../../../UI/Components/Table/Types/Column";
import Columns from "../../../../UI/Components/Table/Types/Columns";
import FieldType from "../../../../UI/Components/Types/FieldType";

/*
 * A header's names wrap once the table would otherwise run past its card.
 * Japanese and Chinese put no spaces between words, so a browser breaks them
 * after any character: with two more columns switched on (#22020), the
 * Monitors list on a 1440px laptop wrote "Response Time" over its dashes
 * from top to bottom, eight characters high. Those two fold before that
 * (Column.foldsBeforeNamesBreak), and a table without such a column is as it
 * was. jsdom lays nothing out: the classes are asserted here, and
 * packages/E2E/ModelTables measures the header row in Chromium.
 */

let mockLanguage: string = "ja";

const mockWords: Record<string, Record<string, string>> = {
  ja: {
    Name: "名前",
    "Response Time": "レスポンスタイム",
    Labels: "ラベル",
    "Monitor Type": "モニターの種類",
  },
  "zh-CN": {
    Name: "名称",
    "Response Time": "响应时间",
    Labels: "标签",
    "Monitor Type": "上次检查的时间",
  },
  de: {
    Name: "Name",
    "Response Time": "Antwortzeit",
    Labels: "Beschriftungen",
    "Monitor Type": "Monitortyp",
  },
};

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return mockWords[mockLanguage]?.[key] || options?.defaultValue || key;
        },
        i18n: { language: mockLanguage, resolvedLanguage: mockLanguage },
      };
    },
  };
});

interface Monitor extends GenericObject {
  _id: string;
  name: string;
  responseTime: string;
  labels: string;
  type: string;
  createdBy: string;
}

const COLUMNS: Columns<Monitor> = [
  { key: "name", title: "Name", type: FieldType.Text },
  { key: "responseTime", title: "Response Time", type: FieldType.Text },
  { key: "labels", title: "Labels", type: FieldType.Text },
  { key: "type", title: "Monitor Type", type: FieldType.Text },
];

// Someone switched it on, and it folds under the name where room runs out.
const ADDED_COLUMN: Column<Monitor> = {
  key: "createdBy",
  title: "Created By",
  type: FieldType.Text,
  hideBelowLargeScreen: true,
  foldInto: "name",
  foldsBeforeNamesBreak: true,
};

const drawTable: (language: string, columns?: Columns<Monitor>) => void = (
  language: string,
  columns: Columns<Monitor> = [...COLUMNS, ADDED_COLUMN],
): void => {
  mockLanguage = language;
  render(
    <Table<Monitor>
      id="monitors-table"
      data={[
        {
          _id: "10000000-0000-4000-8000-000000000021",
          name: "Checkout API",
          responseTime: "",
          labels: "",
          type: "API",
          createdBy: "Ada Lovelace",
        },
      ]}
      columns={columns}
      singularLabel="Monitor"
      pluralLabel="Monitors"
      currentPageNumber={1}
      totalItemsCount={1}
      itemsOnPage={10}
      error=""
      isLoading={false}
      onNavigateToPage={(): void => {}}
      sortOrder={SortOrder.Descending}
      sortBy={null}
      onSortChanged={(): void => {}}
    />,
  );
};

// The element a header draws a name in.
const nameOf: (text: string) => HTMLElement = (text: string): HTMLElement => {
  const found: HTMLElement | undefined = Array.from(
    document.querySelectorAll<HTMLElement>(
      "thead th span[lang], thead th span",
    ),
  ).find((span: HTMLElement): boolean => {
    return span.textContent === text;
  });

  if (!found) {
    throw new Error(`No header is named ${text}`);
  }

  return found;
};

afterEach(() => {
  cleanup();
});

describe("a header's name without spaces between its words", () => {
  test.each([
    // Up to six characters: whole, on one line.
    ["名前", TABLE_HEADER_UNSPACED_SHORT_NAME_CLASS_NAME],
    ["ラベル", TABLE_HEADER_UNSPACED_SHORT_NAME_CLASS_NAME],
    ["監測器狀態", TABLE_HEADER_UNSPACED_SHORT_NAME_CLASS_NAME],
    ["最終チェック", TABLE_HEADER_UNSPACED_SHORT_NAME_CLASS_NAME],
    ["上次检查时间", TABLE_HEADER_UNSPACED_SHORT_NAME_CLASS_NAME],
    // A Latin letter is half as wide as one of these.
    ["IP アドレス", TABLE_HEADER_UNSPACED_SHORT_NAME_CLASS_NAME],
    // More: five to a line at least.
    ["モニターの種類", TABLE_HEADER_UNSPACED_LONG_NAME_CLASS_NAME],
    ["レスポンスタイム", TABLE_HEADER_UNSPACED_LONG_NAME_CLASS_NAME],
    ["影響を受けるリソース", TABLE_HEADER_UNSPACED_LONG_NAME_CLASS_NAME],
    ["Kubernetes クラスター", TABLE_HEADER_UNSPACED_LONG_NAME_CLASS_NAME],
  ])("%s", (name: string, className: string) => {
    expect(getTableHeaderUnspacedNameClassName(name)).toBe(className);
  });

  test.each([
    "Response Time",
    "Benachrichtigungsprotokolle",
    // Korean puts spaces between its words, and the page keeps them whole.
    "모니터 상태",
    "وضعیت مانیتور",
    "स्थिति",
    "",
  ])("a name that has them is left alone: %s", (name: string) => {
    expect(getTableHeaderUnspacedNameClassName(name)).toBe("");
  });

  test("five characters to a line, and a little more: a font's own spacing never makes it four", () => {
    expect(TABLE_HEADER_UNSPACED_LONG_NAME_CLASS_NAME).toBe("min-w-[5.25em]");
    expect(TABLE_HEADER_UNSPACED_SHORT_NAME_CLASS_NAME).toBe(
      "whitespace-nowrap",
    );
  });

  test("a table draws its Japanese names so, while a column can fold instead", () => {
    drawTable("ja");

    expect(nameOf("ラベル")).toHaveClass("whitespace-nowrap");
    expect(nameOf("レスポンスタイム")).toHaveClass("min-w-[5.25em]");
    expect(nameOf("モニターの種類")).toHaveClass("min-w-[5.25em]");
  });

  test("and its Chinese ones", () => {
    drawTable("zh-CN");

    expect(nameOf("响应时间")).toHaveClass("whitespace-nowrap");
    expect(nameOf("上次检查的时间")).toHaveClass("min-w-[5.25em]");
  });

  /*
   * It has nothing to fold instead: its names break where they must, before
   * its rows scroll sideways.
   */
  test.each([
    ["one that has no such column", COLUMNS],
    [
      "one whose own column folds",
      [...COLUMNS, { ...ADDED_COLUMN, foldsBeforeNamesBreak: undefined }],
    ],
  ] as Array<[string, Columns<Monitor>]>)(
    "a table draws them as it did: %s",
    (_table: string, columns: Columns<Monitor>) => {
      drawTable("ja", columns);

      for (const name of ["ラベル", "レスポンスタイム", "モニターの種類"]) {
        expect(nameOf(name).className).not.toContain("whitespace-nowrap");
        expect(nameOf(name).className).not.toContain("min-w-");
      }
    },
  );

  test("a German one may break as it did", () => {
    drawTable("de");

    expect(nameOf("Antwortzeit").className).not.toContain("whitespace-nowrap");
    expect(nameOf("Antwortzeit").className).not.toContain("min-w-");
  });
});
