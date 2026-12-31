import AlignItem from "../../../Types/AlignItem";
import FieldType from "../../Types/FieldType";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import GenericObject from "../../../../Types/GenericObject";
import { ReactElement } from "react";

export default interface Column<T extends GenericObject> {
  title: string;
  // Stable identity carried over from the ModelTable column, if it had one.
  id?: string | undefined;
  description?: string | undefined;
  /*
   * What the column's values mean, in an (i) tooltip beside the header - for
   * a metric column whose title is jargon ("p95", "Restarts"). Separate from
   * `description`, which ModelTable fills from the database column for other
   * purposes and which is never shown in the header.
   */
  headerTooltip?: string | undefined;
  disableSort?: boolean | undefined;
  /*
   * The way the list runs when this column's header is first clicked, or
   * the column is picked in the cards' Sort menu: descending for a
   * severity, a state or a status, which puts the worst on top (ModelTable's
   * ColumnSort). Unset, a first click turns the list's current direction
   * round, and a pick keeps it. A second click on the sorted column always
   * turns it round.
   */
  firstSortOrder?: SortOrder | undefined;
  tooltipText?: ((item: T) => string) | undefined;
  type: FieldType;
  colSpan?: number | undefined;
  noValueMessage?: string | undefined;
  contentClassName?: string | undefined;
  /*
   * Let this cell's content wrap onto more than one line.
   *
   * Body cells are `whitespace-nowrap` by default, and `white-space` is an
   * INHERITED property - so the nowrap declared on the <td> reaches every
   * element `getElement` returns, whatever classes that element carries. A
   * cell holding a free-text sentence (a status message, a probe error, an
   * operator note) therefore renders as one long line that paints straight
   * over the columns to its right, and a `max-w-*` on the inner element makes
   * that WORSE rather than better: it caps the box the line overflows out of,
   * so the text overlaps its neighbours instead of merely widening the table
   * (OneUptime issue #3585). Never pair a max-width with a nowrap cell - that
   * pairing is what this option exists to make unspellable.
   *
   * Set it on any column whose cell can hold server- or operator-authored
   * prose. The cell then declares `whitespace-normal break-words` and its
   * content is capped at `wrapMaxWidthClassName`, so long text wraps inside
   * the column's own width. Leave it unset - the default, and no change for
   * every column that has one today - for dates, counts, badges, ids and
   * anything else that must stay on a single line.
   *
   * Desktop only, by construction: the mobile card layout declares no nowrap
   * and already wraps, and it reads neither this nor `contentClassName`.
   */
  wrapContent?: boolean | undefined;
  /*
   * Width cap for a wrapping cell, e.g. "max-w-3xl". Read ONLY when
   * `wrapContent` is set; defaults to "max-w-md" (28rem).
   *
   * It belongs here rather than in `contentClassName` for two reasons. Two
   * `max-w-*` utilities on one element are resolved by Tailwind's stylesheet
   * order, not by the order they were written, so the narrower one silently
   * loses; and a width that is only emitted alongside a wrapping mode can
   * never be the overlap generator described above.
   */
  wrapMaxWidthClassName?: string | undefined;
  alignItem?: AlignItem | undefined;
  key?: keyof T | null; //can be null because actions column does not have a key.
  hideOnMobile?: boolean | undefined; // Hide column on mobile devices
  /*
   * Foldable: not drawn as a column of its own while the table's own box is
   * narrower than 48rem, nor while its rows do not fit the box with
   * everything given way (TableFit) - nor on a phone's card. Beside a side
   * menu a card is 430 to 758px wide up to a window of about 1100px, and a
   * table of four columns ran past it - the Rule Library's Add, a
   * Kubernetes event's Last seen, under the sticky last column at 768px;
   * the incidents list at 1280px ran 560px past its card. Another column's
   * cell shows its value instead: the table does, under the column
   * foldInto names, or the page's own cells, where
   * useAreTableColumnsFolded says to (TableCellContext) - a rule's severity
   * under its name, an event's count and when it was last seen beside its
   * reason. Its header, and sorting by it, come back where there is room.
   */
  hideBelowLargeScreen?: boolean | undefined;
  /*
   * With hideBelowLargeScreen: where the table itself shows this column's
   * value while it is folded - under the value of the column with this id
   * (or field), on a line of its own: an incident's labels and owners under
   * its title, its severity under its state, how long it lasted under when
   * it was declared. Left out, the page's own cells show it, where
   * useAreTableColumnsFolded says to. A column the person switched off
   * (Columns) is shown nowhere.
   */
  foldInto?: string | undefined;
  /*
   * With hideBelowLargeScreen and foldInto: this column folds before the
   * table's others do, by itself, and they only where the table still does
   * not fit (TableFit). For a column given to a list that filled its card:
   * who acknowledged an incident has a column of its own on a wide screen,
   * and is under its state where there is no room for one more - rather
   * than fold its severity, duration, labels and owners, which stood side
   * by side there. Folded, its value is as wide as the column it is under
   * and never widens it (TableFoldedValue.isWidthTheColumns).
   */
  foldsFirst?: boolean | undefined;
  /*
   * With hideBelowLargeScreen and foldInto: this column folds rather than
   * have the header's names broken after any character to make room for it,
   * as Japanese and Chinese ones may be: they have no spaces to break at
   * (TableLayout's getTableHeaderUnspacedNameClassName). For a column
   * someone adds to a list, whose other columns keep looking as they did.
   */
  foldsBeforeNamesBreak?: boolean | undefined;
  /*
   * Folded under another column's value, this one's says its column's name
   * before it - for a value that does not say what it is by itself, as a
   * time among times does not ("Last match 2 hours ago"). Asked of each row
   * where the value above it may say it: under "Acknowledged" a name is who
   * acknowledged it, and under "Resolved" it is not who resolved it.
   */
  showTitleWhenFolded?: boolean | ((item: T) => boolean) | undefined;
  /*
   * Folded under another column's value, this one says what it is in its
   * own words, as a sentence does ("Created Oct 14 by Ada Lovelace"): its
   * column's name is neither shown nor heard before it.
   */
  isTitleInFoldedValue?: boolean | undefined;
  /*
   * A phone's card draws this column's value without its name above it.
   * For the one field a card is about, which says what it is by itself -
   * a Kubernetes event's reason and message, its other columns folded
   * into it - where the same name over every card is noise. Screen
   * readers still hear the name: the card keeps its <dt>, visually hidden,
   * with no (i) in it to land on.
   */
  hideTitleOnMobile?: boolean | undefined;
  /*
   * Its header has no edge to drag: the table keeps this column as wide as
   * it draws it. Every other column but the row's actions a person may make
   * wider or narrower (ColumnResize). For a column whose width a page's
   * layout depends on.
   */
  disableResize?: boolean | undefined;
  /*
   * List view only (ModelTable's ShowAs.List, where each item is a card of
   * its columns): draw this column's row only when this says so. A table
   * keeps every column for every row and does not read it.
   */
  showInListIf?: ((item: T) => boolean) | undefined;
  /*
   * Every field that backs this cell, in declaration order. A ModelTable
   * column may declare more than one - e.g. the alert "Affected Resources"
   * cell spans hosts / kubernetesClusters / dockerHosts / podmanHosts /
   * services - while `key` only ever holds the first one, because that is the
   * one used for sorting and for the default renderer. CSV export reads all
   * of them so it does not silently drop the rest. Defaults to [key].
   */
  exportKeys?: Array<string> | undefined;
  /*
   * Exact text for this column's CSV cell, overriding the value read off the
   * row. Use it when the rendered cell is built from something the row does
   * not carry under the column's own field (data fetched alongside the table,
   * a computed summary, several fields combined into one phrase).
   */
  getExportValue?: ((item: T) => string) | undefined;
  // Leave this column out of the CSV export entirely.
  disableCsvExport?: boolean | undefined;
  getElement?:
    | ((item: T, onBeforeFetchData?: T | undefined) => ReactElement)
    | undefined;
  /*
   * The words an element column draws on its line - a monitor's name drawn
   * as a link - so the cell reads their way when that is not the page's
   * (TableRow's LineDirection): an English name on an Arabic page is cut
   * short at its own end, not at its start.
   *
   * Left out, a column on a record's `name` or `title` reads that field's
   * value (ColumnLineText), and any other element column keeps the page's
   * way, since what an element draws is its own. Set it when the element
   * shows other words than the field (a computed or translated name), and
   * to drawsItsOwnLines when it lays out its own lines - a mark or a badge
   * beside the name, the page's words under it - which one way for the
   * whole cell would turn round.
   */
  getLineText?: ((item: T) => string | undefined) | undefined;
}
