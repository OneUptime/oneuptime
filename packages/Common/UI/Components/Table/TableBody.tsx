import ActionButtonSchema from "../ActionButton/ActionButtonSchema";
import RowActionsStore from "../ActionButton/RowActionsStore";
import { DetailValueContext } from "../Detail/DetailValueContext";
import {
  TableCardContext,
  TableCellContext,
  TableColumnsInView,
  TableColumnsInViewContext,
  TableFoldedColumnsContext,
} from "./TableCellContext";
import TableRow from "./TableRow";
import {
  TABLE_CARDS_CLASS_NAME,
  TABLE_ROWS_DRAWN_CLASS_NAME,
} from "./TableLayout";
import Column from "./Types/Column";
import Columns from "./Types/Columns";
import GenericObject from "../../../Types/GenericObject";
import { getRecordIdText } from "../ObjectID/RecordIdText";
import useTranslator from "../../Utils/UseTranslator";
import { Translator } from "../../Utils/TranslateTemplate";
import React, { ReactElement } from "react";
import type { DroppableProvided } from "react-beautiful-dnd";
import { DragAndDropLibrary } from "../DragAndDrop/DragAndDropLoader";

export interface ComponentProps<T extends GenericObject> {
  data: Array<T>;
  getRowProps?: ((item: T) => React.HTMLAttributes<HTMLElement>) | undefined;
  // A line about a row across its whole width, or null (Table's getRowNote).
  getRowNote?: ((item: T) => ReactElement | null) | undefined;
  id: string;
  columns: Columns<T>;
  actionButtons?: undefined | Array<ActionButtonSchema<T>> | undefined;
  enableDragAndDrop?: undefined | boolean;
  /*
   * The drag-and-drop library, once Table has loaded it (DragAndDropLoader).
   * Until then the rows are drawn as they will look, grips included, and
   * do not drag.
   */
  dragAndDrop?: DragAndDropLibrary | null | undefined;
  dragAndDropScope?: string | undefined;
  dragDropIdField?: keyof T | undefined;
  dragDropIndexField?: keyof T | undefined;
  isDragDisabled?: boolean | undefined;
  dragDisabledReason?: string | undefined;
  // The header's cell widths while a row is dragged (see Table).
  dragColumnWidths?: Array<number> | null | undefined;

  // bulk actions
  isBulkActionsEnabled?: undefined | boolean;
  onItemSelected?:
    | undefined
    | ((
        item: T,
        options?: {
          shiftKey?: boolean | undefined;
          rowIndex?: number | undefined;
        },
      ) => void);
  onItemDeselected?:
    | undefined
    | ((
        item: T,
        options?: {
          shiftKey?: boolean | undefined;
          rowIndex?: number | undefined;
        },
      ) => void);
  selectedItems: Array<T>;
  activeRowIndex?: number | null | undefined;
  matchBulkSelectedItemByField: keyof T | undefined; // which field to use to match selected items. For exmaple this could be '_id'
  /*
   * Which rows may be ticked at all. Absent means every row, so a table that
   * does not care is unaffected. See TableRow.isItemSelectable.
   */
  isItemSelectable?: ((item: T) => boolean) | undefined;
  /** The accessible name for a row's checkbox: "Select {this}". */
  bulkItemToString?: ((item: T) => string) | undefined;
  /** Why a locked row is locked, in the caller's own words. */
  itemNotSelectableReason?: ((item: T) => string) | undefined;

  /*
   * Cells pass under the Actions cell stuck at the right edge: it is ruled
   * off from them (TableLayout).
   */
  isStickyEndStuck?: boolean | undefined;
  // The rows scroll sideways: the edge is drawn, transparent at their end.
  isOverflowing?: boolean | undefined;
  // A cell after the columns in each row, as the header draws one.
  hasEndFiller?: boolean | undefined;

  // responsive: each row drawn as a card (TableFit)
  isMobile?: boolean;
  /*
   * A phone's window (below md): the cards leave out the columns marked
   * hideOnMobile. A tablet's cards - in a box too narrow for the rows -
   * keep them: nothing a wider screen shows is lost there.
   */
  isPhone?: boolean | undefined;
  /*
   * A column is left out here whose value the cells show in their own
   * place (Column.hideBelowLargeScreen, useAreTableColumnsFolded).
   */
  areColumnsFolded?: boolean | undefined;
  /*
   * Which columns are drawn as columns of their own, and which are folded,
   * by id: what a cell asks (useIsTableColumnDrawn, useIsTableColumnFolded).
   */
  columnsInView?: TableColumnsInView | undefined;
  /*
   * The columns folded away whose values the rows show under another
   * column's value (Column.foldInto).
   */
  foldedColumns?: Columns<T> | undefined;
  /*
   * Each column's id (Table's getTableColumnIds): what keeps a cell its
   * column's as the table folds (TableRow).
   */
  getColumnId?: ((column: Column<T>) => string | undefined) | undefined;
  /*
   * Where the table keeps what each row's actions have open - a question,
   * an error, the ⋯ menu - by the row's key (RowActionsStore): this body
   * draws its rows again as a card or as a row whenever the table changes
   * how it fits, and they stay open.
   */
  rowActionsStore?: RowActionsStore<T> | undefined;
}

type TableBodyFunction = <T extends GenericObject>(
  props: ComponentProps<T>,
) => ReactElement;

/*
 * The ids of the rows on the page, in order - the keys that keep each row
 * its own (see getRowKey below). Null where the table names no id field, or
 * a row has no id, or two rows share one: keyed by position then.
 */
export const getUniqueRowIds: <T extends GenericObject>(
  data: Array<T>,
  idField: keyof T | undefined,
) => Array<string> | null = <T extends GenericObject>(
  data: Array<T>,
  idField: keyof T | undefined,
): Array<string> | null => {
  if (idField === undefined) {
    return null;
  }

  const ids: Array<string> = [];
  const seen: Set<string> = new Set();

  for (const item of data) {
    const id: string = getRecordIdText(item?.[idField]);

    if (!id || seen.has(id)) {
      return null;
    }

    seen.add(id);
    ids.push(id);
  }

  return ids;
};

const TableBody: TableBodyFunction = <T extends GenericObject>(
  props: ComponentProps<T>,
): ReactElement => {
  const translator: Translator = useTranslator();

  type GetBodyFunction = (provided?: DroppableProvided) => ReactElement;

  /*
   * A row's React key: its record's id. Rows that move must keep their
   * identity - keyed by position, React would hand a moved row's state (an
   * open menu, a focused grip, a focused View button, labels opened) to
   * whichever row lands in its old place. Rows move when they are dragged,
   * and also when a list that keeps itself current (ModelTable/UseLiveRows)
   * reads a new incident in above them: keyed by position, the View the
   * keyboard was on became the next incident's, and Enter opened that one.
   *
   * Keyed by position still where the rows have no ids, or share one: React
   * needs each key once.
   */
  const rowIds: Array<string> | null = getUniqueRowIds(
    props.data,
    props.dragDropIdField,
  );

  const getRowKey: (item: T, index: number) => string | number = (
    item: T,
    index: number,
  ): string | number => {
    if (props.enableDragAndDrop && props.dragDropIdField) {
      const id: string | undefined = item[props.dragDropIdField]?.toString();

      if (id) {
        return id;
      }
    }

    return rowIds?.[index] ?? index;
  };

  const getDragProps: (index: number) => {
    dragIndex: number;
    isDragDisabled: boolean | undefined;
    dragDisabledReason: string | undefined;
    dragColumnWidths: Array<number> | null | undefined;
  } = (index: number) => {
    return {
      dragIndex: index,
      isDragDisabled: props.isDragDisabled,
      dragDisabledReason: props.dragDisabledReason,
      dragColumnWidths: props.dragColumnWidths,
    };
  };

  /*
   * Everything about ONE row's checkbox, computed once and spread into both the
   * desktop and the mobile TableRow. The selected-ness test used to be written
   * out twice, identically, a hundred lines apart; adding three more selection
   * props to both copies is how that kind of duplication turns into a row that
   * is locked at one breakpoint and not the other.
   */
  type SelectionPropsFunction = (item: T) => {
    isItemSelected: boolean;
    isItemSelectable: boolean;
    itemSelectLabel: string | undefined;
    itemNotSelectableReason: string | undefined;
    itemLabel: string | undefined;
  };

  const getSelectionProps: SelectionPropsFunction = (item: T) => {
    const matchBy: keyof T | undefined = props.matchBulkSelectedItemByField;

    const isItemSelected: boolean = Boolean(
      matchBy !== undefined &&
        props.selectedItems?.some((selectedItem: T) => {
          return (
            selectedItem[matchBy]?.toString() === item[matchBy]?.toString()
          );
        }),
    );

    const itemLabel: string | undefined = props.bulkItemToString
      ? props.bulkItemToString(item)
      : undefined;

    /*
     * "Select Checkout API", in the reader's words: the same sentence a
     * telemetry list's row box and a status page's resource box say.
     */
    const label: string | undefined = itemLabel
      ? translator.translateTemplate("Select {{name}}", { name: itemLabel })
      : undefined;

    return {
      isItemSelected: isItemSelected,
      isItemSelectable: props.isItemSelectable
        ? props.isItemSelectable(item)
        : true,
      itemSelectLabel: label,
      itemNotSelectableReason: props.itemNotSelectableReason
        ? props.itemNotSelectableReason(item)
        : undefined,
      itemLabel: itemLabel,
    };
  };

  const getBody: GetBodyFunction = (
    provided?: DroppableProvided,
  ): ReactElement => {
    // Cards: each row a card of its column names over their values.
    if (props.isMobile) {
      return (
        <div
          id={props.id}
          ref={provided?.innerRef}
          {...provided?.droppableProps}
          className={TABLE_CARDS_CLASS_NAME}
        >
          {props.data &&
            props.data.map((item: T, i: number) => {
              const rowKey: string | number = getRowKey(item, i);

              return (
                <TableRow
                  isBulkActionsEnabled={props.isBulkActionsEnabled}
                  onItemSelected={props.onItemSelected}
                  onItemDeselected={props.onItemDeselected}
                  {...getSelectionProps(item)}
                  isActiveRow={props.activeRowIndex === i}
                  rowIndex={i}
                  dragAndDropScope={props.dragAndDropScope}
                  enableDragAndDrop={props.enableDragAndDrop}
                  dragAndDrop={props.dragAndDrop}
                  key={rowKey}
                  rowKey={String(rowKey)}
                  rowActionsStore={props.rowActionsStore}
                  {...getDragProps(i)}
                  item={item}
                  rowProps={props.getRowProps?.(item)}
                  rowNote={props.getRowNote?.(item) || null}
                  columns={props.columns}
                  actionButtons={props.actionButtons}
                  dragDropIdField={props.dragDropIdField}
                  dragDropIndexField={props.dragDropIndexField}
                  isMobile={true}
                  isPhone={props.isPhone ?? true}
                  foldedColumns={props.foldedColumns}
                  getColumnId={props.getColumnId}
                />
              );
            })}
          {provided?.placeholder}
        </div>
      );
    }

    /*
     * Desktop view: render as table. The rows say so of themselves, for the
     * table's measuring (TableLayout's TABLE_ROWS_DRAWN_CLASS_NAME).
     */
    return (
      <tbody
        id={props.id}
        ref={provided?.innerRef}
        className={TABLE_ROWS_DRAWN_CLASS_NAME}
        {...provided?.droppableProps}
      >
        {props.data &&
          props.data.map((item: T, i: number) => {
            const rowKey: string | number = getRowKey(item, i);

            return (
              <TableRow
                isLastRow={i === props.data.length - 1}
                isStickyEndStuck={props.isStickyEndStuck}
                isOverflowing={props.isOverflowing}
                hasEndFiller={props.hasEndFiller}
                isBulkActionsEnabled={props.isBulkActionsEnabled}
                onItemSelected={props.onItemSelected}
                onItemDeselected={props.onItemDeselected}
                {...getSelectionProps(item)}
                isActiveRow={props.activeRowIndex === i}
                rowIndex={i}
                dragAndDropScope={props.dragAndDropScope}
                enableDragAndDrop={props.enableDragAndDrop}
                dragAndDrop={props.dragAndDrop}
                key={rowKey}
                rowKey={String(rowKey)}
                rowActionsStore={props.rowActionsStore}
                {...getDragProps(i)}
                item={item}
                rowProps={props.getRowProps?.(item)}
                rowNote={props.getRowNote?.(item) || null}
                columns={props.columns}
                actionButtons={props.actionButtons}
                dragDropIdField={props.dragDropIdField}
                dragDropIndexField={props.dragDropIndexField}
                isMobile={false}
                isPhone={false}
                foldedColumns={props.foldedColumns}
                getColumnId={props.getColumnId}
              />
            );
          })}
        {provided?.placeholder}
      </tbody>
    );
  };

  // The list rows are dragged within, once the library is there.
  const Droppable: DragAndDropLibrary["Droppable"] | undefined =
    props.enableDragAndDrop ? props.dragAndDrop?.Droppable : undefined;

  /*
   * A table's rows draw their cells as a table does - a record's labels on
   * the row's one line, the first two and "+N"; nothing to list as a quiet
   * dash (TableCellContext) - even where the table itself is drawn inside a
   * detail card's value (DetailValueContext). On a phone each row is a card
   * (TableCardContext), where a list's long names run onto the next line
   * instead of ending in "...".
   */
  return (
    <DetailValueContext.Provider value={false}>
      <TableCellContext.Provider value={true}>
        <TableCardContext.Provider value={Boolean(props.isMobile)}>
          <TableFoldedColumnsContext.Provider
            value={Boolean(props.areColumnsFolded)}
          >
            <TableColumnsInViewContext.Provider
              value={props.columnsInView || null}
            >
              {Droppable ? (
                <Droppable droppableId={props.dragAndDropScope || ""}>
                  {(provided: DroppableProvided) => {
                    return getBody(provided);
                  }}
                </Droppable>
              ) : (
                getBody()
              )}
            </TableColumnsInViewContext.Provider>
          </TableFoldedColumnsContext.Provider>
        </TableCardContext.Provider>
      </TableCellContext.Provider>
    </DetailValueContext.Provider>
  );
};

export default TableBody;
