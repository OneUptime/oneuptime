import Column from "./Types/Column";
import Columns from "./Types/Columns";
import GenericObject from "../../../Types/GenericObject";
import FieldType from "../Types/FieldType";
import {
  TABLE_NARROW_BELOW_WIDTH_IN_PX,
  TABLE_NARROW_WINDOW_BELOW_WIDTH_IN_PX,
  TableFitStep,
} from "./TableFit";

/*
 * A table folds its columns marked hideBelowLargeScreen (Column) - leaves
 * them out, their values shown in another column's cell instead
 * (useAreTableColumnsFolded) - when its own box is narrower than 48rem, and
 * in any box its rows do not fit (TableFit). Beside a side menu a card is
 * 430 to 758px wide up to a window of about 1100px: the Rule Library's four
 * columns needed 566px, a Kubernetes cluster's Events 680px, and both ran
 * under their sticky last column at 768px - and from 1024 to 1100px, where
 * they used to unfold because the window was wide, their main column stood
 * five lines tall in a 682-758px card.
 */
export const TABLE_FOLDED_COLUMNS_BELOW_BOX_WIDTH_IN_PX: number =
  TABLE_NARROW_BELOW_WIDTH_IN_PX;

// Where the table's box is not measured yet, a window below lg folds them.
export const TABLE_FOLDED_COLUMNS_BELOW_WIDTH_IN_PX: number =
  TABLE_NARROW_WINDOW_BELOW_WIDTH_IN_PX;

export interface DrawnTableColumns<T extends GenericObject> {
  // The columns the table draws, in their order.
  columns: Columns<T>;
  /*
   * Whether every foldable column was left out, so the page's own cells show
   * in their own place what the table does not (foldedColumns).
   */
  areColumnsFolded: boolean;
  /*
   * The columns left out whose values the table shows itself, under another
   * column's value (Column.foldInto).
   */
  foldedColumns: Columns<T>;
}

/*
 * Whether a column folds before the table's others do (Column.foldsFirst).
 * Only one the table folds itself, under another's value (foldInto): the
 * page's own cells show what they fold once every foldable column has
 * (areColumnsFolded), so a value left to them would be nowhere until then.
 */
const isFoldingFirst: <T extends GenericObject>(
  column: Column<T>,
) => boolean = <T extends GenericObject>(column: Column<T>): boolean => {
  return Boolean(
    column.hideBelowLargeScreen && column.foldInto && column.foldsFirst,
  );
};

/*
 * The columns that fold in the step of their own a table has for them
 * (TableFitStep.FirstFolded). None where every foldable column folds first:
 * that step would draw the folded table twice.
 */
export const getColumnsFoldingFirst: <T extends GenericObject>(
  columns: Columns<T>,
) => Columns<T> = <T extends GenericObject>(
  columns: Columns<T>,
): Columns<T> => {
  const foldingFirst: Columns<T> = columns.filter(
    (column: Column<T>): boolean => {
      return isFoldingFirst<T>(column);
    },
  );
  const foldable: Columns<T> = columns.filter((column: Column<T>): boolean => {
    return Boolean(column.hideBelowLargeScreen);
  });

  return foldingFirst.length < foldable.length ? foldingFirst : [];
};

/*
 * Whether a table drawn at a step leaves a column out: first the columns
 * that fold first, then every one marked hideBelowLargeScreen. As cards (a
 * phone's, or a box too narrow for the rows), a column the table folds
 * under another's value (foldInto) is a field of the card again - a card
 * has the room down the page that a row has not - while one the page's own
 * cells show stays folded.
 */
const isColumnFoldedAt: <T extends GenericObject>(
  column: Column<T>,
  step: TableFitStep,
) => boolean = <T extends GenericObject>(
  column: Column<T>,
  step: TableFitStep,
): boolean => {
  if (!column.hideBelowLargeScreen || step === TableFitStep.Rows) {
    return false;
  }

  if (step === TableFitStep.FirstFolded) {
    return isFoldingFirst<T>(column);
  }

  return step === TableFitStep.Folded || !column.foldInto;
};

// The columns a table draws at a step (isColumnFoldedAt), and what it folds.
export const getDrawnTableColumns: <T extends GenericObject>(
  columns: Columns<T>,
  step: TableFitStep,
) => DrawnTableColumns<T> = <T extends GenericObject>(
  columns: Columns<T>,
  step: TableFitStep,
): DrawnTableColumns<T> => {
  const drawn: Columns<T> = columns.filter((column: Column<T>): boolean => {
    return !isColumnFoldedAt<T>(column, step);
  });

  // The same array when nothing is left out: nothing new to lay out.
  if (drawn.length === columns.length) {
    return { columns: columns, areColumnsFolded: false, foldedColumns: [] };
  }

  const folded: Columns<T> = columns.filter((column: Column<T>): boolean => {
    return Boolean(column.foldInto) && isColumnFoldedAt<T>(column, step);
  });

  return {
    columns: drawn,
    areColumnsFolded: step !== TableFitStep.FirstFolded,
    /*
     * One that folded first stays right under the value it folded into when
     * the others join it: who acknowledged an alert is under its state, not
     * under the severity that is folded there too.
     */
    foldedColumns: [
      ...folded.filter((column: Column<T>): boolean => {
        return isFoldingFirst<T>(column);
      }),
      ...folded.filter((column: Column<T>): boolean => {
        return !isFoldingFirst<T>(column);
      }),
    ],
  };
};

/*
 * The folded columns whose values a drawn column's cell shows under its
 * own (Column.foldInto): those that name it, by its id or its field - or,
 * when the column one names is not drawn (folded too, or switched off),
 * the row's first column, its name, so a value folded away is never
 * lost.
 */
export const getColumnsFoldedInto: <T extends GenericObject>(data: {
  column: Column<T>;
  drawnColumns: Columns<T>;
  foldedColumns: Columns<T>;
}) => Columns<T> = <T extends GenericObject>(data: {
  column: Column<T>;
  drawnColumns: Columns<T>;
  foldedColumns: Columns<T>;
}): Columns<T> => {
  if (data.foldedColumns.length === 0) {
    return [];
  }

  const canHold: (column: Column<T>) => boolean = (
    column: Column<T>,
  ): boolean => {
    return column.type !== FieldType.Actions;
  };

  const firstColumn: Column<T> | undefined = data.drawnColumns.find(canHold);

  return data.foldedColumns.filter((folded: Column<T>): boolean => {
    const target: Column<T> | undefined =
      data.drawnColumns.find((drawn: Column<T>): boolean => {
        return (
          canHold(drawn) &&
          (drawn.id === folded.foldInto ||
            (drawn.key !== undefined &&
              drawn.key !== null &&
              String(drawn.key) === folded.foldInto))
        );
      }) || firstColumn;

    return target === data.column;
  });
};
