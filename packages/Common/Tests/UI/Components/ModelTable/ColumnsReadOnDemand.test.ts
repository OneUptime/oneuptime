/*
 * THE COLUMNS A LIST READS ONLY WHILE IT SHOWS THEM (#22020): which of them
 * a read asks for, and which rows still lack them.
 */
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import ModelTableColumn from "../../../../UI/Components/ModelTable/Column";
import { getColumnIds } from "../../../../UI/Components/ModelTable/ColumnPreference";
import Columns from "../../../../UI/Components/ModelTable/Columns";
import ColumnsReadOnDemand, {
  getShownColumnsReadOnDemand,
} from "../../../../UI/Components/ModelTable/ColumnsReadOnDemand";
import FieldType from "../../../../UI/Components/Types/FieldType";
import { describe, expect, test } from "@jest/globals";

const NAME: ModelTableColumn<Monitor> = {
  field: { name: true },
  title: "Name",
  type: FieldType.Text,
};
const CREATED_BY: ModelTableColumn<Monitor> = {
  field: { createdByUser: { name: true } },
  title: "Created By",
  type: FieldType.Element,
  isHiddenByDefault: true,
  isReadOnDemand: true,
};
const CREATED: ModelTableColumn<Monitor> = {
  field: { createdAt: true },
  title: "Created",
  type: FieldType.DateTime,
  isHiddenByDefault: true,
  isReadOnDemand: true,
};
// Hidden until someone shows it, and read all the same, as every column was.
const DESCRIPTION: ModelTableColumn<Monitor> = {
  field: { description: true },
  title: "Description",
  type: FieldType.Text,
  isHiddenByDefault: true,
};

const COLUMNS: Columns<Monitor> = [NAME, DESCRIPTION, CREATED_BY, CREATED];
const [NAME_ID, DESCRIPTION_ID, CREATED_BY_ID, CREATED_ID] =
  getColumnIds<Monitor>(COLUMNS) as [string, string, string, string];

const readAll: () => boolean = (): boolean => {
  return true;
};

const titles: (columns: Columns<Monitor>) => Array<string> = (
  columns: Columns<Monitor>,
): Array<string> => {
  return columns.map((column: ModelTableColumn<Monitor>): string => {
    return column.title;
  });
};

describe("the columns a read asks for because they are shown", () => {
  test("none, while nobody has switched one on", () => {
    expect(
      getShownColumnsReadOnDemand<Monitor>({
        columns: COLUMNS,
        preference: null,
        isReadable: readAll,
      }),
    ).toEqual([]);
  });

  test("the ones a layout shows, and never one that is read anyway", () => {
    expect(
      titles(
        getShownColumnsReadOnDemand<Monitor>({
          columns: COLUMNS,
          preference: {
            order: [CREATED_ID, NAME_ID, DESCRIPTION_ID, CREATED_BY_ID],
            hidden: [CREATED_BY_ID],
          },
          isReadable: readAll,
        }),
      ),
    ).toEqual(["Created"]);
  });

  test("all of them where a layout hides everything, which shows everything", () => {
    expect(
      titles(
        getShownColumnsReadOnDemand<Monitor>({
          columns: COLUMNS,
          preference: {
            order: [NAME_ID, DESCRIPTION_ID, CREATED_BY_ID, CREATED_ID],
            hidden: [NAME_ID, DESCRIPTION_ID, CREATED_BY_ID, CREATED_ID],
          },
          isReadable: readAll,
        }),
      ),
    ).toEqual(["Created By", "Created"]);
  });

  test("never one the reader may not read, though a layout made for everyone shows it", () => {
    expect(
      titles(
        getShownColumnsReadOnDemand<Monitor>({
          columns: COLUMNS,
          preference: {
            order: [NAME_ID, DESCRIPTION_ID, CREATED_BY_ID, CREATED_ID],
            hidden: [DESCRIPTION_ID],
          },
          isReadable: (column: ModelTableColumn<Monitor>): boolean => {
            return column !== CREATED_BY;
          },
        }),
      ),
    ).toEqual(["Created"]);
  });

  test("a list without such a column is not weighed at all", () => {
    let asked: number = 0;

    expect(
      getShownColumnsReadOnDemand<Monitor>({
        columns: [NAME, DESCRIPTION],
        preference: null,
        isReadable: (): boolean => {
          asked++;
          return true;
        },
      }),
    ).toEqual([]);
    expect(asked).toBe(0);
  });
});

describe("the rows that lack such a column's values", () => {
  type Row = { id: string };

  test("are the ones read before it was shown", () => {
    const reads: ColumnsReadOnDemand<Row> = new ColumnsReadOnDemand<Row>();
    const first: Row = { id: "1" };
    const second: Row = { id: "2" };

    reads.onRowsRead([first], []);
    reads.onRowsRead([second], [CREATED_BY_ID]);

    expect(reads.getRowsWithout([first, second], [CREATED_BY_ID])).toEqual([
      first,
    ]);
    // A second column switched on: neither row has it.
    expect(
      reads.getRowsWithout([first, second], [CREATED_BY_ID, CREATED_ID]),
    ).toEqual([first, second]);
  });

  test("are none while no such column is shown", () => {
    const reads: ColumnsReadOnDemand<Row> = new ColumnsReadOnDemand<Row>();

    expect(reads.getRowsWithout([{ id: "1" }], [])).toEqual([]);
  });

  test("a row read again is another object, and is weighed as it was read", () => {
    const reads: ColumnsReadOnDemand<Row> = new ColumnsReadOnDemand<Row>();
    const before: Row = { id: "1" };
    const after: Row = { id: "1" };

    reads.onRowsRead([after], [CREATED_BY_ID, CREATED_ID]);

    expect(
      reads.getRowsWithout([before, after], [CREATED_BY_ID, CREATED_ID]),
    ).toEqual([before]);
  });
});
