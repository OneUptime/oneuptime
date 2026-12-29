import "@testing-library/jest-dom";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from "@testing-library/react";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import fs from "fs";
import path from "path";
import React from "react";
import Table, { BulkActionProps } from "../../../UI/Components/Table/Table";
import Columns from "../../../UI/Components/Table/Types/Columns";
import FieldType from "../../../UI/Components/Types/FieldType";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import TelemetryViewer, {
  TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID,
  TELEMETRY_VIEWER_SELECT_PAGE_WORDS_TEST_ID,
  TELEMETRY_VIEWER_SELECT_ROW_TEST_ID,
} from "../../../UI/Components/TelemetryViewer/TelemetryViewer";
import { ButtonStyleType } from "../../../UI/Components/Button/Button";
import {
  BULK_ROW_COUNT_TEST_ID,
  BULK_ROW_SELECT_ALL_TEST_ID,
} from "../../../UI/Components/BulkUpdate/BulkUpdateForm";
import { EveryMatch } from "../../../UI/Components/BulkUpdate/BulkSelectAll";
import { ListBulkActions } from "../../../UI/Components/BulkUpdate/useListSelection";
import { withoutIsolateMarks } from "../../Helpers/IsolateMarks";
import IconProp from "../../../Types/Icon/IconProp";
import TimeRange from "../../../Types/Time/TimeRange";

/*
 * A ROW'S BOX, AND A LIST'S BOX FOR ITS PAGE, IN THE READER'S LANGUAGE -
 * from the Dashboard's shipped locale files.
 *
 * A table named each row's box "Select Checkout API" in English whatever
 * the reader's language, and the exceptions list - which had no boxes at
 * all until its Bulk Actions (#5248's follow-up) - says "Select all
 * exceptions on this page" over its rows. Both read in the reader's
 * language now, a record's name kept as written in the sentence.
 *
 * The Dashboard sets i18next up once, globally, with react-i18next; so does
 * this file. Each jest file has its own module registry, so it reaches no
 * other suite.
 */

const LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Locales",
);

function readLocale(locale: string): Record<string, unknown> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${locale}.json`), "utf8"),
  ) as Record<string, unknown>;
}

interface Row {
  _id: string;
  name: string;
}

const ROWS: Array<Row> = [
  { _id: "1", name: "Checkout API" },
  { _id: "2", name: "TypeError: x is undefined" },
];

const columns: Columns<Row> = [
  { title: "Name", type: FieldType.Text, key: "name" },
];

const tableBulkActions: BulkActionProps<Row> = {
  buttons: [
    {
      title: "Archive",
      icon: IconProp.Archive,
      buttonStyleType: ButtonStyleType.NORMAL,
      onClick: (): Promise<void> => {
        return Promise.resolve();
      },
    },
  ],
};

const listBulk: ListBulkActions<Row> = {
  buttons: [],
  singularLabel: "Exception",
  pluralLabel: "Exceptions",
  getItemId: (row: Row): string => {
    return row._id;
  },
  itemToString: (row: Row): string => {
    return row.name;
  },
};

function renderTable(): void {
  render(
    <Table<Row>
      id="row-boxes-table"
      data={ROWS}
      columns={columns}
      currentPageNumber={1}
      totalItemsCount={ROWS.length}
      itemsOnPage={10}
      error=""
      isLoading={false}
      singularLabel="Monitor"
      pluralLabel="Monitors"
      sortOrder={SortOrder.Ascending}
      sortBy={null}
      onSortChanged={() => {}}
      onNavigateToPage={() => {}}
      matchBulkSelectedItemByField="_id"
      bulkActions={tableBulkActions}
      bulkSelectedItems={[]}
      bulkItemToString={(row: Row): string => {
        return row.name;
      }}
    />,
  );
}

function renderList(): void {
  render(
    <TelemetryViewer<Row>
      items={ROWS}
      isLoading={false}
      renderRow={(row: Row): React.ReactElement => {
        return <span>{row.name}</span>;
      }}
      getRowKey={(row: Row): string => {
        return row._id;
      }}
      searchValue=""
      onSearchChange={(): void => {}}
      onSearchSubmit={(): void => {}}
      timeRange={{ range: TimeRange.PAST_ONE_HOUR }}
      onTimeRangeChange={(): void => {}}
      page={1}
      pageSize={50}
      totalCount={ROWS.length}
      onPageChange={(): void => {}}
      onPageSizeChange={(): void => {}}
      itemLabel="exceptions"
      bulk={listBulk}
    />,
  );
}

function rowBoxLabels(): Array<string | null> {
  return screen
    .getAllByTestId(TELEMETRY_VIEWER_SELECT_ROW_TEST_ID)
    .map((box: HTMLElement): string | null => {
      return box.getAttribute("aria-label");
    });
}

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "de",
    fallbackLng: "en",
    resources: {
      de: { translation: readLocale("de") },
      fa: { translation: readLocale("fa") },
      ru: { translation: readLocale("ru") },
      en: { translation: readLocale("en") },
    },
    interpolation: { escapeValue: false },
  });
});

afterEach(async () => {
  cleanup();
  await act(async () => {
    await i18next.changeLanguage("de");
  });
});

afterAll(() => {
  cleanup();
});

describe("a table row's box", () => {
  test("is named in the reader's words, the record's name as written", () => {
    renderTable();

    expect(screen.getByLabelText("Checkout API auswählen")).toBeEnabled();
    expect(screen.queryByLabelText("Select Checkout API")).toBeNull();
  });

  test("reads in Persian on a Persian page", async () => {
    await act(async () => {
      await i18next.changeLanguage("fa");
    });
    renderTable();

    expect(screen.getByLabelText("انتخاب Checkout API")).toBeEnabled();
  });

  test("is still named in English for an English reader", async () => {
    await act(async () => {
      await i18next.changeLanguage("en");
    });
    renderTable();

    expect(screen.getByLabelText("Select Checkout API")).toBeEnabled();
  });
});

describe("a telemetry list's boxes", () => {
  test("say what they select in the reader's words", () => {
    renderList();

    expect(
      screen.getByTestId(TELEMETRY_VIEWER_SELECT_PAGE_WORDS_TEST_ID),
    ).toHaveTextContent("Alle Ausnahmen auf dieser Seite auswählen");
    expect(
      screen.getByTestId(TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID),
    ).toHaveAttribute(
      "aria-label",
      "Alle Ausnahmen auf dieser Seite auswählen",
    );
    expect(rowBoxLabels()).toEqual([
      "Checkout API auswählen",
      "TypeError: x is undefined auswählen",
    ]);
  });

  test("count a selection in the reader's words, and name its × so", () => {
    renderList();

    fireEvent.click(
      screen.getAllByTestId(TELEMETRY_VIEWER_SELECT_ROW_TEST_ID)[0]!,
    );

    expect(screen.getByTestId(BULK_ROW_COUNT_TEST_ID)).toHaveTextContent(
      "1 ausgewählt",
    );
    expect(
      screen.getByRole("button", { name: "Auswahl aufheben" }),
    ).toBeVisible();
    expect(screen.queryByText(/selected/i)).toBeNull();

    fireEvent.click(
      screen.getAllByTestId(TELEMETRY_VIEWER_SELECT_ROW_TEST_ID)[1]!,
    );

    expect(screen.getByTestId(BULK_ROW_COUNT_TEST_ID)).toHaveTextContent(
      "2 ausgewählt",
    );
  });

  test("count a selection in Russian in its one form for every count", async () => {
    await act(async () => {
      await i18next.changeLanguage("ru");
    });
    renderList();

    fireEvent.click(
      screen.getAllByTestId(TELEMETRY_VIEWER_SELECT_ROW_TEST_ID)[0]!,
    );

    expect(screen.getByTestId(BULK_ROW_COUNT_TEST_ID)).toHaveTextContent(
      "Выбрано: 1",
    );

    fireEvent.click(
      screen.getAllByTestId(TELEMETRY_VIEWER_SELECT_ROW_TEST_ID)[1]!,
    );

    expect(screen.getByTestId(BULK_ROW_COUNT_TEST_ID)).toHaveTextContent(
      "Выбрано: 2",
    );
  });

  test("read in Persian on a Persian page", async () => {
    await act(async () => {
      await i18next.changeLanguage("fa");
    });
    renderList();

    expect(
      screen.getByTestId(TELEMETRY_VIEWER_SELECT_PAGE_WORDS_TEST_ID),
    ).toHaveTextContent("انتخاب همهٔ استثناها در این صفحه");
    expect(rowBoxLabels()).toEqual([
      "انتخاب Checkout API",
      "انتخاب TypeError: x is undefined",
    ]);

    fireEvent.click(
      screen.getAllByTestId(TELEMETRY_VIEWER_SELECT_ROW_TEST_ID)[0]!,
    );

    expect(screen.getByTestId(BULK_ROW_COUNT_TEST_ID)).toHaveTextContent(
      // In Persian digits, as the reader's language writes a count.
      "۱ مورد انتخاب شد",
    );
    expect(
      screen.getByRole("button", { name: "پاک کردن انتخاب" }),
    ).toBeVisible();
  });
});

/*
 * Every exception that matches, in the reader's words: the offer, the count
 * once they are all selected, and the question before a quick move over
 * them - from the shipped locale files, numbers in the reader's way.
 */
describe("every exception that matches, in the reader's words", () => {
  const MATCHING: number = 1234;

  const everyMatchRows: Array<Row> = [
    ...ROWS,
    ...Array.from(
      { length: MATCHING - ROWS.length },
      (_value: unknown, index: number): Row => {
        return { _id: String(index + 10), name: `Error ${index + 1}` };
      },
    ),
  ];

  const resolved: Array<string> = [];

  const matchingBulk: ListBulkActions<Row> = {
    ...listBulk,
    buttons: [
      {
        title: "Resolve",
        icon: IconProp.Check,
        buttonStyleType: ButtonStyleType.NORMAL,
        onClick: async (): Promise<void> => {
          resolved.push("ran");
        },
      },
    ],
    selectAllMatching: {
      matchKey: "unresolved",
      read: async (): Promise<EveryMatch<Row>> => {
        return {
          items: everyMatchRows,
          totalCount: MATCHING,
          isTruncated: false,
        };
      },
    },
  };

  function renderMatchingList(): void {
    render(
      <TelemetryViewer<Row>
        items={ROWS}
        isLoading={false}
        renderRow={(row: Row): React.ReactElement => {
          return <span>{row.name}</span>;
        }}
        getRowKey={(row: Row): string => {
          return row._id;
        }}
        searchValue=""
        onSearchChange={(): void => {}}
        onSearchSubmit={(): void => {}}
        timeRange={{ range: TimeRange.PAST_ONE_HOUR }}
        onTimeRangeChange={(): void => {}}
        page={1}
        pageSize={2}
        totalCount={MATCHING}
        onPageChange={(): void => {}}
        onPageSizeChange={(): void => {}}
        itemLabel="exceptions"
        bulk={matchingBulk}
      />,
    );
  }

  async function selectEveryMatch(): Promise<void> {
    fireEvent.click(screen.getByTestId(TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID));
    await act(async () => {
      fireEvent.click(screen.getByTestId(BULK_ROW_SELECT_ALL_TEST_ID));
    });
  }

  function text(testId: string): string {
    return withoutIsolateMarks(screen.getByTestId(testId).textContent || "");
  }

  test("German: the offer, the count and the question", async () => {
    renderMatchingList();

    fireEvent.click(screen.getByTestId(TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID));
    expect(text(BULK_ROW_SELECT_ALL_TEST_ID)).toBe(
      "Alle 1.234 Ausnahmen auswählen",
    );

    await act(async () => {
      fireEvent.click(screen.getByTestId(BULK_ROW_SELECT_ALL_TEST_ID));
    });
    expect(text(BULK_ROW_COUNT_TEST_ID)).toContain("Alle 1.234 ausgewählt");

    fireEvent.click(screen.getByRole("button", { name: "Massenaktionen" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Beheben" }));

    const question: HTMLElement = await screen.findByRole("dialog");

    expect(withoutIsolateMarks(question.textContent || "")).toContain(
      "Dies ändert alle 1.234 ausgewählten Ausnahmen, auch die auf anderen Seiten.",
    );
    expect(resolved).toEqual([]);
  });

  test("Persian: the offer and the count, in Persian digits", async () => {
    await act(async () => {
      await i18next.changeLanguage("fa");
    });
    renderMatchingList();

    fireEvent.click(screen.getByTestId(TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID));
    expect(text(BULK_ROW_SELECT_ALL_TEST_ID)).toBe(
      "انتخاب همهٔ ۱٬۲۳۴ مورد (استثناها)",
    );

    await act(async () => {
      fireEvent.click(screen.getByTestId(BULK_ROW_SELECT_ALL_TEST_ID));
    });
    expect(text(BULK_ROW_COUNT_TEST_ID)).toContain("هر ۱٬۲۳۴ مورد انتخاب شد");
  });

  test("Russian: every match counted in the form any count takes", async () => {
    await act(async () => {
      await i18next.changeLanguage("ru");
    });
    renderMatchingList();

    await selectEveryMatch();

    expect(text(BULK_ROW_COUNT_TEST_ID).replace(/\s+/g, " ")).toContain(
      "Выбраны все: 1 234",
    );
  });

  test("past the most one selection holds, German says it takes the first of them", () => {
    render(
      <TelemetryViewer<Row>
        items={ROWS}
        isLoading={false}
        renderRow={(row: Row): React.ReactElement => {
          return <span>{row.name}</span>;
        }}
        getRowKey={(row: Row): string => {
          return row._id;
        }}
        searchValue=""
        onSearchChange={(): void => {}}
        onSearchSubmit={(): void => {}}
        timeRange={{ range: TimeRange.PAST_ONE_HOUR }}
        onTimeRangeChange={(): void => {}}
        page={1}
        pageSize={2}
        totalCount={12345}
        onPageChange={(): void => {}}
        onPageSizeChange={(): void => {}}
        itemLabel="exceptions"
        bulk={matchingBulk}
      />,
    );

    fireEvent.click(screen.getByTestId(TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID));

    expect(text(BULK_ROW_SELECT_ALL_TEST_ID)).toBe(
      "Die ersten 10.000 von 12.345 Ausnahmen auswählen",
    );
  });

  test("English is unchanged for an English reader", async () => {
    await act(async () => {
      await i18next.changeLanguage("en");
    });
    renderMatchingList();

    fireEvent.click(screen.getByTestId(TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID));
    expect(text(BULK_ROW_SELECT_ALL_TEST_ID)).toBe(
      "Select all 1,234 exceptions",
    );
  });
});

/*
 * The UI review's words for every match, from the shipped locale files:
 * what the offer says while it reads them, the count once the first of them
 * are taken past the ceiling, and the question's title over every match -
 * what the move does, and to how many.
 */
describe("every exception that matches, while it reads and past the ceiling, in the reader's words", () => {
  const MATCHING: number = 12345;

  function renderWith(bulk: ListBulkActions<Row>, total: number): void {
    render(
      <TelemetryViewer<Row>
        items={ROWS}
        isLoading={false}
        renderRow={(row: Row): React.ReactElement => {
          return <span>{row.name}</span>;
        }}
        getRowKey={(row: Row): string => {
          return row._id;
        }}
        searchValue=""
        onSearchChange={(): void => {}}
        onSearchSubmit={(): void => {}}
        timeRange={{ range: TimeRange.PAST_ONE_HOUR }}
        onTimeRangeChange={(): void => {}}
        page={1}
        pageSize={2}
        totalCount={total}
        onPageChange={(): void => {}}
        onPageSizeChange={(): void => {}}
        itemLabel="exceptions"
        bulk={bulk}
      />,
    );
  }

  function wordsOf(testId: string): string {
    return withoutIsolateMarks(screen.getByTestId(testId).textContent || "");
  }

  // The first 10,000 of 12,345: what a read stopped at the ceiling holds.
  const firstOfThem: Array<Row> = [
    ...ROWS,
    ...Array.from(
      { length: 10000 - ROWS.length },
      (_value: unknown, index: number): Row => {
        return { _id: String(index + 100), name: `Error ${index + 1}` };
      },
    ),
  ];

  test("German: while it reads them, the offer says how many it is selecting", async () => {
    renderWith(
      {
        ...listBulk,
        selectAllMatching: {
          matchKey: "unresolved",
          read: (): Promise<EveryMatch<Row> | null> => {
            // Still reading.
            return new Promise<EveryMatch<Row> | null>((): void => {});
          },
        },
      },
      1234,
    );

    fireEvent.click(screen.getByTestId(TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID));
    await act(async () => {
      fireEvent.click(screen.getByTestId(BULK_ROW_SELECT_ALL_TEST_ID));
    });

    expect(wordsOf(BULK_ROW_SELECT_ALL_TEST_ID)).toBe(
      "1.234 Ausnahmen werden ausgewählt…",
    );
  });

  test("Persian: the first of them taken, the count says how many of how many, in Persian digits", async () => {
    await act(async () => {
      await i18next.changeLanguage("fa");
    });
    renderWith(
      {
        ...listBulk,
        selectAllMatching: {
          matchKey: "unresolved",
          read: async (): Promise<EveryMatch<Row>> => {
            return {
              items: firstOfThem,
              totalCount: MATCHING,
              isTruncated: true,
            };
          },
        },
      },
      MATCHING,
    );

    fireEvent.click(screen.getByTestId(TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID));
    await act(async () => {
      fireEvent.click(screen.getByTestId(BULK_ROW_SELECT_ALL_TEST_ID));
    });

    expect(wordsOf(BULK_ROW_COUNT_TEST_ID)).toBe(
      "۱۰٬۰۰۰ مورد از ۱۲٬۳۴۵ مورد انتخاب شد",
    );
    // Taken: nothing more is offered.
    expect(screen.queryByTestId(BULK_ROW_SELECT_ALL_TEST_ID)).toBeNull();
  });

  test("German: over every match, a quick move asks under what it does and to how many", async () => {
    const everyOne: Array<Row> = [
      ...ROWS,
      ...Array.from(
        { length: 1234 - ROWS.length },
        (_value: unknown, index: number): Row => {
          return { _id: String(index + 100), name: `Error ${index + 1}` };
        },
      ),
    ];

    renderWith(
      {
        ...listBulk,
        buttons: [
          {
            title: "Resolve",
            icon: IconProp.Check,
            buttonStyleType: ButtonStyleType.NORMAL,
            // An incidents list's Resolve's words, as the exceptions' share.
            titleWithCount: {
              one: "Resolve {{count}} {{itemName}}",
              other: "Resolve {{count}} {{itemsName}}",
            },
            onClick: async (): Promise<void> => {},
          },
        ],
        selectAllMatching: {
          matchKey: "unresolved",
          read: async (): Promise<EveryMatch<Row>> => {
            return {
              items: everyOne,
              totalCount: everyOne.length,
              isTruncated: false,
            };
          },
        },
      },
      everyOne.length,
    );

    fireEvent.click(screen.getByTestId(TELEMETRY_VIEWER_SELECT_PAGE_TEST_ID));
    await act(async () => {
      fireEvent.click(screen.getByTestId(BULK_ROW_SELECT_ALL_TEST_ID));
    });

    fireEvent.click(screen.getByRole("button", { name: "Massenaktionen" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Beheben" }));

    const question: HTMLElement = await screen.findByRole("dialog");

    expect(
      withoutIsolateMarks(screen.getByTestId("modal-title").textContent || ""),
    ).toBe("1.234 Ausnahmen beheben");
    expect(withoutIsolateMarks(question.textContent || "")).toContain(
      "Dies ändert alle 1.234 ausgewählten Ausnahmen, auch die auf anderen Seiten.",
    );
  });
});
