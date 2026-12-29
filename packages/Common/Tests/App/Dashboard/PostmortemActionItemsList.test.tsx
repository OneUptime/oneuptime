import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen, within } from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";

/*
 * Incidents > Action Items (#6801): every postmortem's action items across
 * the project. The page's own columns, filters and cells, with the table
 * that reads them replaced by a recorder: what a row shows of how much an
 * item matters and where its work is tracked (#16786), and how the list
 * sorts and filters by it.
 */

const mockTableProps: Array<Record<string, unknown>> = [];
const mockRows: Array<unknown> = [];

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

// The table: its props recorded, each row drawn with the page's own cells.
jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: Record<string, unknown>): ReactElement => {
      mockTableProps.push(props);

      const columns: Array<{
        title: string;
        getElement: (item: unknown) => ReactElement;
      }> = props["columns"] as Array<{
        title: string;
        getElement: (item: unknown) => ReactElement;
      }>;

      return (
        <>
          {mockRows.map((row: unknown, index: number) => {
            return (
              <div key={index} data-testid="table-row">
                {columns.map(
                  (column: {
                    title: string;
                    getElement: (item: unknown) => ReactElement;
                  }) => {
                    return (
                      <div key={column.title} data-testid={column.title}>
                        {column.getElement(row)}
                      </div>
                    );
                  },
                )}
              </div>
            );
          })}
        </>
      );
    },
  };
});

import PostmortemActionItemsTable from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/ActionItems/PostmortemActionItemsTable";
import { POSTMORTEM_ACTION_ITEMS_TEST_IDS } from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/ActionItems/PostmortemActionItemsCopy";
import IncidentPostmortemActionItem from "../../../Models/DatabaseModels/IncidentPostmortemActionItem";
import URL from "../../../Types/API/URL";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import PostmortemActionItemPriority from "../../../Types/Incident/PostmortemActionItemPriority";
import PostmortemActionItemStatus from "../../../Types/Incident/PostmortemActionItemStatus";
import ObjectID from "../../../Types/ObjectID";
import { DropdownOption } from "../../../UI/Components/Dropdown/Dropdown";
import { TABLE_EMPTY_VALUE_TEST_ID } from "../../../UI/Components/Table/TableEmptyValue";
import ProjectUtil from "../../../UI/Utils/Project";

const INCIDENT_ID: string = "22222222-2222-4222-8222-222222222222";
const TICKET: string = "https://tracker.example.com/browse/OPS-1234";

interface DrawnColumn {
  title: string;
  field: Record<string, unknown>;
  firstSortOrder?: SortOrder;
  hideOnMobile?: boolean;
  hideBelowLargeScreen?: boolean;
  foldInto?: string;
}

function item(
  overrides: Partial<IncidentPostmortemActionItem>,
): IncidentPostmortemActionItem {
  return Object.assign(new IncidentPostmortemActionItem(), {
    title: "Alert on pool usage",
    status: PostmortemActionItemStatus.Open,
    incidentId: new ObjectID(INCIDENT_ID),
    ...overrides,
  });
}

function draw(...items: Array<IncidentPostmortemActionItem>): {
  props: Record<string, unknown>;
  rows: Array<HTMLElement>;
} {
  mockRows.push(...items);
  render(
    <MemoryRouter>
      <PostmortemActionItemsTable />
    </MemoryRouter>,
  );

  return {
    props: mockTableProps[mockTableProps.length - 1]!,
    rows: screen.queryAllByTestId("table-row"),
  };
}

beforeEach(() => {
  mockTableProps.length = 0;
  mockRows.length = 0;
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID("11111111-1111-4111-8111-111111111111"));
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the project's action items", () => {
  test("are listed the soonest due first, and by priority the most pressing first", () => {
    const { props } = draw();
    const columns: Array<DrawnColumn> = props["columns"] as Array<DrawnColumn>;

    expect(props["sortBy"]).toBe("dueDate");
    expect(props["sortOrder"]).toBe(SortOrder.Ascending);
    expect(
      columns.map((column: DrawnColumn): string => {
        return column.title;
      }),
    ).toEqual([
      "Action Item",
      "Incident",
      "Owner",
      "Priority",
      "Due Date",
      "Status",
    ]);

    const priority: DrawnColumn = columns[3]!;
    expect(priority.field).toEqual({ priority: true });
    expect(priority.firstSortOrder).toBe(SortOrder.Descending);
    // A phone's card has it too.
    expect(priority.hideOnMobile).toBeUndefined();
  });

  test("have the incident under the item where they do not fit their card, and keep the column they sort by", () => {
    const { props } = draw();

    expect(
      (props["columns"] as Array<DrawnColumn>)
        .filter((column: DrawnColumn): boolean => {
          return Boolean(column.hideBelowLargeScreen);
        })
        .map((column: DrawnColumn): Array<string | undefined> => {
          return [column.title, column.foldInto];
        }),
    ).toEqual([["Incident", "title"]]);
  });

  test("are filtered by priority, among the other filters", () => {
    const { props } = draw();
    const filters: Array<{
      title: string;
      field: Record<string, unknown>;
      filterDropdownOptions?: Array<DropdownOption>;
    }> = props["filters"] as Array<{
      title: string;
      field: Record<string, unknown>;
      filterDropdownOptions?: Array<DropdownOption>;
    }>;
    const priority: (typeof filters)[number] | undefined = filters.find(
      (filter: (typeof filters)[number]): boolean => {
        return filter.title === "Priority";
      },
    );

    expect(priority?.field).toEqual({ priority: true });
    expect(
      priority?.filterDropdownOptions?.map((option: DropdownOption) => {
        return option.value;
      }),
    ).toEqual(["High", "Medium", "Low"]);
  });

  test("say how much each matters under its column, and leave the quiet dash where nobody said", () => {
    const { rows } = draw(
      item({ priority: PostmortemActionItemPriority.High }),
      item({}),
    );

    expect(within(rows[0]!).getByTestId("Priority")).toHaveTextContent(
      /^High$/,
    );
    for (const column of ["Priority", "Due Date"]) {
      expect(
        within(within(rows[1]!).getByTestId(column)).getByTestId(
          TABLE_EMPTY_VALUE_TEST_ID,
        ),
      ).toBeInTheDocument();
    }
  });

  test("open their ticket in a tab of its own, under their title", () => {
    const { props, rows } = draw(
      item({ link: URL.fromString(TICKET) }),
      item({}),
    );

    expect(props["selectMoreFields"]).toMatchObject({ link: true });

    const cell: HTMLElement = within(rows[0]!).getByTestId("Action Item");
    const [title, ticket] = within(cell).getAllByRole("link");
    expect(title).toHaveTextContent("Alert on pool usage");
    expect(title).toHaveAttribute(
      "href",
      expect.stringContaining(`/incidents/${INCIDENT_ID}`) as never,
    );
    expect(ticket).toHaveAttribute("href", TICKET);
    expect(ticket).toHaveAttribute("target", "_blank");
    expect(ticket).toHaveTextContent("tracker.example.com/browse/OPS-1234");

    expect(
      within(rows[1]!).queryByTestId(POSTMORTEM_ACTION_ITEMS_TEST_IDS.link),
    ).toBeNull();
  });
});
