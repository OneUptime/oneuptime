import GenericObject from "../../../Types/GenericObject";
import { Translator, translatableTerm } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import CheckboxElement from "../Checkbox/Checkbox";
import { askBeforeActingAcrossPages } from "./BulkSelectAll";
import BulkUpdateForm, {
  BulkActionButtonSchema,
  BulkUpdateBarLayout,
} from "./BulkUpdateForm";
import { PageSelectionState } from "./ListSelection";
import { ListBulkActions, ListSelectionState } from "./useListSelection";
import React, { ReactElement } from "react";

/*
 * BULK ACTIONS OVER A LIST THAT DRAWS ITS OWN ROWS (useListSelection): one
 * line over the rows. The page's box at its start, level with the rows'
 * boxes (ListRowBox), and its words; once rows are ticked, the rest of the
 * line says how many, with a × to let go of them, and offers Bulk Actions
 * at its end (BulkUpdateForm's Row) - the same menu, progress and result as
 * a table's bar. The page's box selects the page; once it is all ticked and
 * the list's exact total says more rows match, the line offers every one of
 * them (ListBulkActions' selectAllMatching).
 *
 * The progress and the result of a run are drawn here too: a list keeps the
 * line while one goes on (ListSelectionState's isActionRunning), whatever it
 * reads meanwhile.
 */

/*
 * Where the page's box sits on the line: level with its first line, the
 * 30px Bulk Actions takes - when the rest of the line wraps (a phone's
 * "Select all 4,213 exceptions" takes a line of its own) the box stays
 * beside the count, not halfway down the two lines.
 */
export const LIST_PAGE_BOX_SLOT_CLASS_NAME: string =
  "flex min-h-[1.875rem] min-w-0 items-center self-start";

export interface ComponentProps<T> {
  bulk: ListBulkActions<T>;
  selection: ListSelectionState<T>;
  // How many rows match in all, when the list knows exactly.
  matchingCount: number | undefined;
  /*
   * The line's own look: its rule, its padding, and one height with and
   * without rows ticked, so ticking the first one moves nothing.
   */
  className: string;
  testIds: {
    line: string;
    pageBox: string;
    pageBoxWords: string;
  };
}

const ListBulkHeader: <T>(props: ComponentProps<T>) => ReactElement = <T,>(
  props: ComponentProps<T>,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { bulk, selection } = props;
  const hasSelection: boolean = selection.selected.length > 0;

  // The page's box: "Select all exceptions on this page".
  const pageBoxWords: string = translator.translateTemplate(
    "Select all {{itemsName}} on this page",
    { itemsName: translatableTerm(bulk.pluralLabel, { inSentence: true }) },
  );

  /*
   * What Bulk Actions offers. Over every match - rows the page does not
   * show - an action that asks nothing first, as a row's quick moves do,
   * asks before it changes them, naming how many.
   */
  const buttons: Array<BulkActionButtonSchema<T & GenericObject>> =
    selection.everyMatch
      ? bulk.buttons.map(
          (
            button: BulkActionButtonSchema<T & GenericObject>,
          ): BulkActionButtonSchema<T & GenericObject> => {
            return askBeforeActingAcrossPages(button, {
              translator: translator,
              singularLabel: bulk.singularLabel,
              pluralLabel: bulk.pluralLabel,
            });
          },
        )
      : bulk.buttons;

  return (
    <div className={props.className} data-testid={props.testIds.line}>
      {/*
       * The box's words are its label, in the quiet type of the list's own
       * small print: a press on them ticks it too. Once rows are ticked the
       * count takes their place, and the box keeps its name for a screen
       * reader.
       */}
      <div className={LIST_PAGE_BOX_SLOT_CLASS_NAME}>
        <CheckboxElement
          dataTestId={props.testIds.pageBox}
          value={selection.page === PageSelectionState.All}
          isIndeterminate={selection.page === PageSelectionState.Some}
          ariaLabel={pageBoxWords}
          isAriaLabelTranslated={true}
          title={
            hasSelection ? undefined : (
              <span
                className="cursor-pointer select-none text-xs font-normal text-gray-500"
                data-testid={props.testIds.pageBoxWords}
              >
                {pageBoxWords}
              </span>
            )
          }
          outerDivClassName={
            hasSelection ? "[&>div:last-child]:ml-0" : undefined
          }
          onChange={(value: boolean) => {
            if (value) {
              selection.selectPage();
              return;
            }

            // Every row the selection holds, on this page or not.
            selection.clear();
          }}
        />
      </div>
      <BulkUpdateForm<T & GenericObject>
        layout={BulkUpdateBarLayout.Row}
        buttons={buttons}
        selectedItems={selection.selected as Array<T & GenericObject>}
        isAllItemsSelected={Boolean(selection.everyMatch)}
        onSelectAllClick={() => {
          void selection.selectEveryMatch();
        }}
        selectAllMatching={
          bulk.selectAllMatching && props.matchingCount !== undefined
            ? {
                isPageSelected: selection.page === PageSelectionState.All,
                matchingCount: props.matchingCount,
              }
            : undefined
        }
        isSelectingAllItems={selection.isReadingEveryMatch}
        isSelectionTruncated={selection.everyMatch?.isTruncated}
        totalMatchingItemsCount={selection.everyMatch?.totalCount}
        errorMessage={selection.everyMatchError || undefined}
        singularLabel={bulk.singularLabel}
        pluralLabel={bulk.pluralLabel}
        onClearSelectionClick={selection.clear}
        onActionStart={selection.onActionStart}
        onActionEnd={selection.onActionEnd}
        itemToString={(item: T & GenericObject): string => {
          return bulk.itemToString(item);
        }}
      />
    </div>
  );
};

export interface ListRowBoxProps<T> {
  item: T;
  bulk: ListBulkActions<T>;
  selection: ListSelectionState<T>;
  dataTestId: string;
}

// A row's box, named by the row: "Select TypeError: x is undefined".
export const ListRowBox: <T>(props: ListRowBoxProps<T>) => ReactElement = <T,>(
  props: ListRowBoxProps<T>,
): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <CheckboxElement
      dataTestId={props.dataTestId}
      value={props.selection.isSelected(props.item)}
      ariaLabel={translator.translateTemplate("Select {{name}}", {
        name: props.bulk.itemToString(props.item),
      })}
      isAriaLabelTranslated={true}
      outerDivClassName="[&>div:last-child]:ml-0"
      onChange={(value: boolean) => {
        props.selection.setRow(props.item, value);
      }}
    />
  );
};

export default ListBulkHeader;
