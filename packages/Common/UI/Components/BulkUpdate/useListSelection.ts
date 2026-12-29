import GenericObject from "../../../Types/GenericObject";
import API from "../../Utils/API/API";
import { EveryMatch } from "./BulkSelectAll";
import { BulkActionButtonSchema } from "./BulkUpdateForm";
import {
  PageSelectionState,
  getPageSelectionState,
  isRowSelected,
  keepSelectedOnPage,
  refreshSelectedFromPage,
  setRowSelected,
} from "./ListSelection";
import { MutableRefObject, useEffect, useRef, useState } from "react";

/*
 * THE SELECTION OF A LIST THAT DRAWS ITS OWN ROWS, for its Bulk Actions: a
 * telemetry list (TelemetryViewer), Data Observability's Issues. The list
 * pages, so a selection is the page's rows a person ticked (ListSelection) -
 * or, where the list offers it (selectAllMatching), every row that matches
 * its search. ListBulkHeader and ListRowBox draw it. A model's table keeps a
 * selection of its own (BaseModelTable).
 */

// What a list's Bulk Actions are of, and what they do.
export interface ListBulkActions<T> {
  buttons: Array<BulkActionButtonSchema<T & GenericObject>>;
  // The rows' kind, in English: "Exception", "Exceptions".
  singularLabel: string;
  pluralLabel: string;
  // What makes a row the same row on the next read.
  getItemId: (item: T) => string;
  // How a row is named: its box's label, and the result dialog's lists.
  itemToString: (item: T) => string;
  // Told once an action ran: the list reads its rows again.
  onActionEnd?: (() => void) | undefined;
  /*
   * Every row that matches, not only the page's: once every row on the
   * page is ticked and the list's exact total says more rows match, the
   * header line offers them ("Select all 4,213 exceptions"). Left out, a
   * selection is the page's rows.
   */
  selectAllMatching?: ListSelectAllMatching<T> | undefined;
}

export interface ListSelectAllMatching<T> {
  /*
   * Reads every row that matches the list's search and filters, in the
   * list's order, up to the most one selection holds (BulkSelectAll's
   * readEveryMatch). Asked to stop - answering null - once a newer
   * selection, a cleared one or a changed search supersedes it.
   */
  read: (options: {
    isSuperseded: () => boolean;
  }) => Promise<EveryMatch<T> | null>;
  /*
   * What decides which rows match - the list's search, filters and window,
   * not its page or its order. A selection of every match is let go when it
   * changes.
   */
  matchKey: string;
}

export interface ListSelectionState<T> {
  // The rows selected, each as the page has it now where it shows it.
  selected: Array<T>;
  // How the page's box reads.
  page: PageSelectionState;
  /*
   * A selection of every row that matches: how many match, and whether it
   * stopped at the most it holds. Null while the selection is the page's
   * ticked rows.
   */
  everyMatch: { totalCount: number; isTruncated: boolean } | null;
  isReadingEveryMatch: boolean;
  // Why the last read of every match failed.
  everyMatchError: string;
  // An action runs over the selection, or its result is still on screen.
  isActionRunning: boolean;
  isSelected: (item: T) => boolean;
  setRow: (item: T, isSelected: boolean) => void;
  selectPage: () => void;
  /*
   * "Select all 4,213 exceptions": reads every match, and selects it once
   * the whole of it is read.
   */
  selectEveryMatch: () => Promise<void>;
  // Lets go of every selection, and of any read of every match going on.
  clear: () => void;
  onActionStart: () => void;
  onActionEnd: () => void;
}

const useListSelection: <T>(data: {
  // The page's rows: the same array until they are read again.
  items: Array<T>;
  // Left out by a list that offers no Bulk Actions: nothing is selected.
  bulk: ListBulkActions<T> | undefined;
}) => ListSelectionState<T> = <T>(data: {
  items: Array<T>;
  bulk: ListBulkActions<T> | undefined;
}): ListSelectionState<T> => {
  const { items, bulk } = data;

  /*
   * The rows ticked, kept to the page as it is read again (ListSelection): a
   * row read again carries its new state - so the menu offers what it can
   * take now - and one that left the page leaves the selection, on the read
   * that took it away. While an action runs the selection stands still: the
   * run and its dialog hold the rows it started with, whatever is read
   * meanwhile.
   */
  const [selectedItems, setSelectedItems] = useState<Array<T>>([]);
  const [isActionRunning, setIsActionRunning] = useState<boolean>(false);
  const [everyMatch, setEveryMatch] =
    useState<ListSelectionState<T>["everyMatch"]>(null);
  const [isReadingEveryMatch, setIsReadingEveryMatch] =
    useState<boolean>(false);
  const [everyMatchError, setEveryMatchError] = useState<string>("");

  /*
   * Which read of every match is the current one: a newer read, a cleared
   * selection or a changed search moves it on, and a read it no longer
   * names stops and changes nothing.
   */
  const everyMatchReadRef: MutableRefObject<number> = useRef<number>(0);

  const selected: Array<T> =
    bulk && !isActionRunning
      ? everyMatch
        ? refreshSelectedFromPage(selectedItems, items, bulk.getItemId)
        : keepSelectedOnPage(selectedItems, items, bulk.getItemId)
      : selectedItems;

  useEffect(() => {
    if (!bulk || isActionRunning) {
      return;
    }

    setSelectedItems((before: Array<T>): Array<T> => {
      return everyMatch
        ? refreshSelectedFromPage(before, items, bulk.getItemId)
        : keepSelectedOnPage(before, items, bulk.getItemId);
    });
  }, [items, isActionRunning, everyMatch]);

  /*
   * The search, the filters or the window changed: a selection of every
   * match no longer describes what matches, and a read of it still going
   * on is out of date. What is left is the page's ticked rows, kept to the
   * page as any selection of them is.
   */
  const matchKey: string | undefined = bulk?.selectAllMatching?.matchKey;
  const previousMatchKeyRef: MutableRefObject<string | undefined> = useRef<
    string | undefined
  >(matchKey);

  useEffect(() => {
    if (previousMatchKeyRef.current === matchKey) {
      return;
    }

    previousMatchKeyRef.current = matchKey;
    everyMatchReadRef.current++;
    setIsReadingEveryMatch(false);
    setEveryMatchError("");

    if (!everyMatch) {
      return;
    }

    setEveryMatch(null);

    if (bulk && !isActionRunning) {
      setSelectedItems((before: Array<T>): Array<T> => {
        return keepSelectedOnPage(before, items, bulk.getItemId);
      });
    }
  }, [matchKey]);

  const clear: () => void = (): void => {
    everyMatchReadRef.current++;
    setIsReadingEveryMatch(false);
    setEveryMatchError("");
    setEveryMatch(null);
    setSelectedItems([]);
  };

  /*
   * A read that fails leaves the page's selection as it was and says why,
   * under the line, with the offer there to try again.
   */
  const selectEveryMatch: () => Promise<void> = async (): Promise<void> => {
    const selectAll: ListSelectAllMatching<T> | undefined =
      bulk?.selectAllMatching;

    if (!selectAll) {
      return;
    }

    const read: number = ++everyMatchReadRef.current;
    const isSuperseded: () => boolean = (): boolean => {
      return read !== everyMatchReadRef.current;
    };

    setEveryMatchError("");
    setIsReadingEveryMatch(true);

    try {
      const match: EveryMatch<T> | null = await selectAll.read({
        isSuperseded: isSuperseded,
      });

      if (isSuperseded() || !match) {
        return;
      }

      setSelectedItems(match.items);
      setEveryMatch({
        totalCount: match.totalCount,
        isTruncated: match.isTruncated,
      });
    } catch (err) {
      if (!isSuperseded()) {
        setEveryMatchError(API.getFriendlyMessage(err));
      }
    } finally {
      if (!isSuperseded()) {
        setIsReadingEveryMatch(false);
      }
    }
  };

  const setRow: (item: T, isSelected: boolean) => void = (
    item: T,
    isSelected: boolean,
  ): void => {
    if (!bulk) {
      return;
    }

    /*
     * A row of every match unticked: the selection is the page's ticked rows
     * again, as a mail list does - "all but one", over rows out of sight, is
     * not what the line said it held.
     */
    const isLeavingEveryMatch: boolean = Boolean(everyMatch) && !isSelected;

    if (isLeavingEveryMatch) {
      everyMatchReadRef.current++;
      setEveryMatch(null);
    }

    setSelectedItems((before: Array<T>): Array<T> => {
      const changed: Array<T> = setRowSelected(
        before,
        item,
        isSelected,
        bulk.getItemId,
      );

      return isLeavingEveryMatch
        ? keepSelectedOnPage(changed, items, bulk.getItemId)
        : changed;
    });
  };

  return {
    selected: selected,
    page: bulk
      ? getPageSelectionState(selected, items, bulk.getItemId)
      : PageSelectionState.None,
    everyMatch: everyMatch,
    isReadingEveryMatch: isReadingEveryMatch,
    everyMatchError: everyMatchError,
    isActionRunning: isActionRunning,
    isSelected: (item: T): boolean => {
      return bulk ? isRowSelected(selected, item, bulk.getItemId) : false;
    },
    setRow: setRow,
    selectPage: (): void => {
      setSelectedItems([...items]);
    },
    selectEveryMatch: selectEveryMatch,
    clear: clear,
    onActionStart: (): void => {
      setIsActionRunning(true);
    },
    onActionEnd: (): void => {
      setIsActionRunning(false);
      clear();
      bulk?.onActionEnd?.();
    },
  };
};

export default useListSelection;
