import { BUTTON_DISABLED_CLASS_NAME } from "../Button/ButtonStates";
import Dropdown, { DropdownOption, DropdownValue } from "../Dropdown/Dropdown";
import {
  findDropdownOption,
  getNamedDropdownOption,
  readPickedDropdownValue,
} from "../Dropdown/DropdownChoices";
import Icon from "../Icon/Icon";
import IconProp from "../../../Types/Icon/IconProp";
import Modal from "../Modal/Modal";
import useTranslateValue from "../../Utils/Translation";
import { translateTemplate } from "../../Utils/TranslateTemplate";
import PaginationCopy from "./PaginationCopy";
import { getPaginationSummary } from "./PaginationSummary";
import PaginationUtil, {
  DefaultItemsOnPageOptions,
  ListPage,
  PageWindowItem,
} from "./PaginationUtil";
import React, {
  FunctionComponent,
  KeyboardEvent,
  MouseEvent,
  ReactElement,
  useEffect,
  useId,
  useState,
} from "react";
import { getReaderNumberLocale } from "../../../Types/DateLanguage";

export interface ComponentProps {
  currentPageNumber: number;
  totalItemsCount: number;
  itemsOnPage: number;
  onNavigateToPage: (pageNumber: number, itemsOnPage: number) => void;
  isLoading: boolean;
  isError: boolean;
  singularLabel: string;
  pluralLabel: string;
  dataTestId?: string;
  /*
   * Optional. Set by analytics list endpoints that skip COUNT(*) for
   * performance: whether more rows follow this page. `totalItemsCount` is
   * then only a lower bound, so no "of N" is printed, and the page numbers
   * end in a gap rather than in a last page nobody counted.
   */
  hasMore?: boolean | undefined;
  /*
   * Optional. The list counted up to a cap and more rows match:
   * `totalItemsCount` is the cap, printed "of 10,000+" (ListCount.ts). The
   * page numbers end in a gap, as `hasMore`'s do.
   */
  isCountCapped?: boolean | undefined;
  /*
   * Optional. The list is read one page after another: a page is found from
   * the one before it (a cursor), or nothing says which page is the last when
   * one past the end is asked for. The page numbers are still the way back;
   * none is asked for by typing it.
   */
  isSequential?: boolean | undefined;
  /*
   * Optional. Rows this page actually rendered. The analytics list
   * endpoints over-fetch one probe row to derive `hasMore` and count it
   * in `totalItemsCount`, even though it was dropped from the payload —
   * so the printed range is clamped to rows the page can really show.
   */
  itemsOnCurrentPage?: number | undefined;
  // Optional. Page sizes offered in the "rows per page" dropdown.
  itemsOnPageOptions?: Array<number> | undefined;
  /*
   * Optional. Smaller controls and less padding, for footers that sit under a
   * compact data view (logs, traces) rather than under a full table.
   */
  isCompact?: boolean | undefined;
  // Optional. Appended to the container, for the caller's background/border.
  className?: string | undefined;
  /*
   * Optional. Freezes every control without claiming the view is loading or
   * broken — for callers that gate paging on something of their own.
   */
  isDisabled?: boolean | undefined;
}

/*
 * The control's two sizes. The footer is chrome, not content, so both are a
 * single row of small, quiet controls in the table's caption type: borderless
 * arrows and page numbers that only take a background on hover, and a tinted
 * chip for the page the reader is on. Compact is a notch denser again, for
 * the logs and traces views, whose own rows are denser than a table's.
 */
export interface PaginationSize {
  /*
   * The bar's padding. The default lines its text up with a table's cells
   * and its card's text: 20px in on a phone, 24px from md up, as a card's
   * padding is (the table's footer reaches the card's edges).
   */
  barClassName: string;
  // How tall every control on the bar is.
  heightClassName: string;
  // An arrow: a square of that height.
  squareClassName: string;
  /*
   * A page number or a gap. A minimum width rather than padding alone, so a
   * row of single-digit pages does not read as a row of narrower buttons than
   * the two- and three-digit ones beside it.
   */
  pageClassName: string;
  // The box around the rows-per-page picker: wide enough for "1000".
  selectClassName: string;
}

/*
 * Under a finger (pointer: coarse) every control on the bar is 44px tall and
 * at least as wide, WCAG 2.2's comfortable target, whichever size the bar
 * is: at 28px (24px compact) a thumb on a phone hit the page beside the one
 * it meant (#9136). A mouse keeps the compact bar.
 */
export const TOUCH_HEIGHT_CLASS_NAME: string = "[@media(pointer:coarse)]:h-11";
export const TOUCH_SQUARE_CLASS_NAME: string = `${TOUCH_HEIGHT_CLASS_NAME} [@media(pointer:coarse)]:w-11`;
export const TOUCH_PAGE_CLASS_NAME: string = `${TOUCH_HEIGHT_CLASS_NAME} [@media(pointer:coarse)]:min-w-11`;

export const DefaultPaginationSize: PaginationSize = {
  barClassName: "px-5 py-2.5 md:px-6",
  heightClassName: `h-7 ${TOUCH_HEIGHT_CLASS_NAME}`,
  squareClassName: `h-7 w-7 ${TOUCH_SQUARE_CLASS_NAME}`,
  pageClassName: `h-7 min-w-7 px-1.5 ${TOUCH_PAGE_CLASS_NAME}`,
  selectClassName: "w-20",
};

export const CompactPaginationSize: PaginationSize = {
  barClassName: "px-4 py-2",
  heightClassName: `h-6 ${TOUCH_HEIGHT_CLASS_NAME}`,
  squareClassName: `h-6 w-6 ${TOUCH_SQUARE_CLASS_NAME}`,
  pageClassName: `h-6 min-w-6 px-1 ${TOUCH_PAGE_CLASS_NAME}`,
  selectClassName: "w-20",
};

/*
 * What every arrow, page number, gap and indicator shares. The focus ring is
 * inset so a footer that clips its overflow cannot cut it off, and the hover
 * colours fade in over a short transition that is dropped for a reader who
 * asks for less motion.
 */
export const CONTROL_CLASS_NAME: string =
  "inline-flex shrink-0 items-center justify-center rounded-md text-xs transition focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500 motion-reduce:transition-none";

/*
 * The page the reader is on: a tinted chip, the only coloured thing on the
 * bar. Every colour here, and below, is one the dark theme remaps
 * (Common/UI/Styles/Theme.css).
 */
const CURRENT_PAGE_CHIP_CLASS_NAME: string =
  "bg-indigo-50 font-semibold text-indigo-700 ring-1 ring-inset ring-indigo-200";

export const CURRENT_PAGE_CLASS_NAME: string = `cursor-default ${CURRENT_PAGE_CHIP_CLASS_NAME}`;

// The same chip, when it also opens the jump dialog.
export const JUMPABLE_CURRENT_PAGE_CLASS_NAME: string = `cursor-pointer ${CURRENT_PAGE_CHIP_CLASS_NAME} hover:bg-indigo-100`;

// Any other page: quiet until it is hovered.
export const PAGE_CLASS_NAME: string =
  "cursor-pointer font-medium text-gray-600 hover:bg-gray-100 hover:text-gray-900";

export const ARROW_CLASS_NAME: string =
  "cursor-pointer text-gray-500 hover:bg-gray-100 hover:text-gray-900";

export const GAP_CLASS_NAME: string =
  "cursor-pointer font-medium text-gray-400 hover:bg-gray-100 hover:text-gray-700";

// A gap that opens nothing: the pages it stands for, and no more.
export const PLAIN_GAP_CLASS_NAME: string =
  "cursor-default font-medium text-gray-400";

// "Page 12 of 24": plain text between the arrows.
export const INDICATOR_CLASS_NAME: string =
  "whitespace-nowrap px-2 text-xs font-medium text-gray-700";

// The same words, when they also open the jump dialog.
export const JUMPABLE_INDICATOR_CLASS_NAME: string =
  "cursor-pointer font-medium text-gray-700 hover:bg-gray-100 hover:text-gray-900";

/*
 * A control that cannot be used right now keeps its colour and fades, rather
 * than turning a paler grey: the dark theme maps text-gray-300 to a light
 * slate, so a dead arrow drawn that way was brighter than a live one. Its
 * hover classes are left off, not overridden - the dark theme's hover rules
 * are !important and would light a disabled control up anyway. It fades as
 * every locked button does (BUTTON_DISABLED_CLASS_NAME).
 */
export const DISABLED_CONTROL_CLASS_NAME: string = BUTTON_DISABLED_CLASS_NAME;

// The same control, dead: its resting colour, faded, with no hover.
const disabledClassName: (enabledClassName: string) => string = (
  enabledClassName: string,
): string => {
  const restingClassNames: Array<string> = enabledClassName
    .split(" ")
    .filter((className: string): boolean => {
      return (
        className.length > 0 &&
        !className.includes(":") &&
        !className.startsWith("cursor-")
      );
    });

  return [...restingClassNames, DISABLED_CONTROL_CLASS_NAME].join(" ");
};

const Pagination: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();

  type TranslateFunction = (text: string) => string;

  const translate: TranslateFunction = (text: string): string => {
    return translateString(text) || text;
  };

  const size: PaginationSize = props.isCompact
    ? CompactPaginationSize
    : DefaultPaginationSize;

  const uniqueId: string = useId();
  const itemsOnPageSelectId: string = `pagination-items-on-page-${uniqueId}`;
  const goToPageInputId: string = `pagination-go-to-page-${uniqueId}`;
  const goToPageHintId: string = `pagination-go-to-page-hint-${uniqueId}`;

  const currentPageNumber: number = Math.max(
    Math.floor(props.currentPageNumber) || 1,
    1,
  );

  const list: ListPage = {
    currentPageNumber: currentPageNumber,
    itemsOnPage: props.itemsOnPage,
    totalItemsCount: props.totalItemsCount,
    itemsOnCurrentPage: props.itemsOnCurrentPage,
    hasMore: props.hasMore,
    isCountCapped: props.isCountCapped,
  };

  // Undefined for a list nobody has counted to its end.
  const pageCount: number | undefined = PaginationUtil.getPageCount(list);

  /*
   * A page that failed to load freezes nothing: the other pages may well
   * load, and the bar is the way to them.
   */
  const isDisabled: boolean = props.isLoading || Boolean(props.isDisabled);

  const isPreviousDisabled: boolean = currentPageNumber <= 1 || isDisabled;
  /*
   * An empty list is one page long, so the last-page check already covers
   * it - there is nowhere forward to go from page 1 of 1.
   */
  const isNextDisabled: boolean =
    isDisabled ||
    (pageCount === undefined
      ? !props.hasMore && !props.isCountCapped
      : currentPageNumber >= pageCount);

  const pageWindow: Array<PageWindowItem> =
    pageCount === undefined
      ? PaginationUtil.getOpenEndedPageWindow(list)
      : PaginationUtil.getPageWindow(currentPageNumber, pageCount);

  /*
   * The page the reader is on and the collapsed gaps are the jump
   * affordance: the number says where they are, so that is where asking for
   * another one belongs, and a gap is drawn exactly where pages they might
   * want are not on the bar. Nothing is spent on the toolbar until they ask.
   */
  const canGoToPage: boolean = !props.isSequential && pageCount !== 1;
  const [isGoToPageModalVisible, setIsGoToPageModalVisible] =
    useState<boolean>(false);
  const [goToPageValue, setGoToPageValue] = useState<string>("");

  // A page change from anywhere (prev/next, a number, the URL) closes the box.
  useEffect(() => {
    setIsGoToPageModalVisible(false);
    setGoToPageValue("");
  }, [currentPageNumber]);

  const itemsOnPageOptions: Array<number> =
    PaginationUtil.getItemsOnPageOptions(
      props.itemsOnPage,
      props.itemsOnPageOptions || DefaultItemsOnPageOptions,
    );

  // A page size, in the same digits as the counts beside it (#22216).
  const itemsOnPageDropdownOptions: Array<DropdownOption> =
    itemsOnPageOptions.map((option: number): DropdownOption => {
      return getNamedDropdownOption(
        option,
        option.toLocaleString(getReaderNumberLocale()),
      );
    });

  type NavigateToPageFunction = (pageNumber: number) => void;

  const navigateToPage: NavigateToPageFunction = (pageNumber: number): void => {
    if (isDisabled) {
      return;
    }

    props.onNavigateToPage(pageNumber, props.itemsOnPage);
  };

  type OpenGoToPageModalFunction = () => void;

  const openGoToPageModal: OpenGoToPageModalFunction = (): void => {
    if (!isDisabled) {
      setIsGoToPageModalVisible(true);
    }
  };

  type SubmitGoToPageFunction = () => void;

  const submitGoToPage: SubmitGoToPageFunction = (): void => {
    const requestedPageNumber: number = Number(goToPageValue);

    if (!requestedPageNumber) {
      return;
    }

    setIsGoToPageModalVisible(false);
    navigateToPage(
      PaginationUtil.clampPageNumber(
        requestedPageNumber,
        pageCount ?? PaginationUtil.getMaxPageNumber(props.itemsOnPage),
      ),
    );
  };

  /*
   * What the jump dialog says of the pages there are to choose from: how
   * many, that there are more than were counted, or nothing.
   */
  const getGoToPageDescription: () => string = (): string => {
    if (pageCount !== undefined) {
      return translateTemplate(PaginationCopy.goToPageDescription, {
        count: pageCount.toLocaleString(getReaderNumberLocale()),
      });
    }

    if (props.isCountCapped) {
      return translateTemplate(PaginationCopy.goToPageDescriptionMoreThan, {
        count: PaginationUtil.getCountedPageCount(list).toLocaleString(
          getReaderNumberLocale(),
        ),
      });
    }

    return translate(PaginationCopy.goToPageDescriptionUncounted);
  };

  /*
   * The line beside the controls. A page that failed to load drew no rows, so
   * neither "Showing 41-50" nor "No monitors" would be true of it.
   */
  const getSummary: () => string = (): string => {
    if (props.isLoading) {
      return translate(PaginationCopy.loading);
    }

    if (props.isError) {
      return "";
    }

    return getPaginationSummary({
      itemRange: PaginationUtil.getItemRange(list),
      totalItemsCount: props.totalItemsCount,
      singularLabel: props.singularLabel,
      pluralLabel: props.pluralLabel,
      hasMore: props.hasMore,
      isCountCapped: props.isCountCapped,
    });
  };

  type GetArrowClassNameFunction = (isButtonDisabled: boolean) => string;

  const getArrowClassName: GetArrowClassNameFunction = (
    isButtonDisabled: boolean,
  ): string => {
    return `${CONTROL_CLASS_NAME} ${size.squareClassName} ${
      isButtonDisabled ? disabledClassName(ARROW_CLASS_NAME) : ARROW_CLASS_NAME
    }`;
  };

  type GetPageNumberButtonFunction = (pageNumber: number) => ReactElement;

  const getPageNumberButton: GetPageNumberButtonFunction = (
    pageNumber: number,
  ): ReactElement => {
    const isCurrentPage: boolean = pageNumber === currentPageNumber;
    const opensGoToPage: boolean = isCurrentPage && canGoToPage;

    /*
     * The current page keeps its chip while the bar is frozen, so the reader
     * can still see where they are.
     */
    let stateClassName: string = PAGE_CLASS_NAME;

    if (isCurrentPage) {
      stateClassName =
        opensGoToPage && !isDisabled
          ? JUMPABLE_CURRENT_PAGE_CLASS_NAME
          : CURRENT_PAGE_CLASS_NAME;
    } else if (isDisabled) {
      stateClassName = disabledClassName(PAGE_CLASS_NAME);
    }

    return (
      <li className="max-sm:hidden sm:flex" key={`page-${pageNumber}`}>
        <button
          type="button"
          data-testid={`pagination-page-${pageNumber}`}
          aria-label={translateTemplate(
            isCurrentPage ? PaginationCopy.page : PaginationCopy.goToPageNumber,
            { page: pageNumber.toLocaleString(getReaderNumberLocale()) },
          )}
          aria-current={isCurrentPage ? "page" : undefined}
          aria-haspopup={opensGoToPage ? "dialog" : undefined}
          title={opensGoToPage ? translate(PaginationCopy.goToPage) : undefined}
          disabled={isDisabled}
          onClick={(event: MouseEvent<HTMLButtonElement>) => {
            if (!isCurrentPage) {
              navigateToPage(pageNumber);
              return;
            }

            /*
             * A double click on a page number goes there with its first click,
             * and its second lands on the page it went to: that asks for
             * nothing.
             */
            if (opensGoToPage && event.detail <= 1) {
              openGoToPageModal();
            }
          }}
          className={`${CONTROL_CLASS_NAME} ${size.pageClassName} tabular-nums ${stateClassName}`}
        >
          {pageNumber.toLocaleString(getReaderNumberLocale())}
        </button>
      </li>
    );
  };

  type GetEllipsisFunction = (
    key: "ellipsis-start" | "ellipsis-end",
  ) => ReactElement;

  const getEllipsis: GetEllipsisFunction = (
    key: "ellipsis-start" | "ellipsis-end",
  ): ReactElement => {
    if (!canGoToPage) {
      return (
        <li className="max-sm:hidden sm:flex" key={key} aria-hidden="true">
          <span
            data-testid={`pagination-${key}`}
            className={`${CONTROL_CLASS_NAME} ${size.pageClassName} ${PLAIN_GAP_CLASS_NAME}`}
          >
            &hellip;
          </span>
        </li>
      );
    }

    // With no last page after it, the gap stands for whatever follows.
    const endsPageList: boolean =
      key === "ellipsis-end" && pageCount === undefined;

    return (
      <li className="max-sm:hidden sm:flex" key={key}>
        <button
          type="button"
          data-testid={`pagination-${key}`}
          aria-label={translate(
            endsPageList
              ? PaginationCopy.laterPages
              : PaginationCopy.pagesInBetween,
          )}
          aria-haspopup="dialog"
          title={translate(PaginationCopy.goToPage)}
          disabled={isDisabled}
          onClick={openGoToPageModal}
          className={`${CONTROL_CLASS_NAME} ${size.pageClassName} ${
            isDisabled ? disabledClassName(GAP_CLASS_NAME) : GAP_CLASS_NAME
          }`}
        >
          &hellip;
        </button>
      </li>
    );
  };

  type GetCurrentPageIndicatorFunction = () => ReactElement;

  /*
   * Where the reader is, on a screen too narrow for the page list: "Page 12
   * of 24" (or just "Page 12" when the total is unknown). It opens the jump
   * dialog, as the current page's number does on a wider screen.
   */
  const getCurrentPageIndicator: GetCurrentPageIndicatorFunction =
    (): ReactElement => {
      const text: string =
        pageCount === undefined
          ? translateTemplate(PaginationCopy.page, {
              page: currentPageNumber.toLocaleString(getReaderNumberLocale()),
            })
          : translateTemplate(PaginationCopy.pageOfPages, {
              page: currentPageNumber.toLocaleString(getReaderNumberLocale()),
              total: pageCount.toLocaleString(getReaderNumberLocale()),
            });

      if (!canGoToPage) {
        return (
          <span
            data-testid="pagination-current-page-indicator"
            className={INDICATOR_CLASS_NAME}
          >
            {text}
          </span>
        );
      }

      return (
        <button
          type="button"
          data-testid="pagination-current-page-indicator"
          aria-haspopup="dialog"
          title={translate(PaginationCopy.goToPage)}
          disabled={isDisabled}
          onClick={openGoToPageModal}
          className={`${CONTROL_CLASS_NAME} ${
            size.heightClassName
          } whitespace-nowrap px-2 ${
            isDisabled
              ? disabledClassName(JUMPABLE_INDICATOR_CLASS_NAME)
              : JUMPABLE_INDICATOR_CLASS_NAME
          }`}
        >
          {text}
        </button>
      );
    };

  return (
    <>
      <nav
        className={`flex flex-wrap items-center justify-between gap-x-6 gap-y-2 border-t border-gray-200 bg-white text-left ${
          size.barClassName
        } ${props.className || ""}`}
        data-testid={props.dataTestId}
        aria-label={translateTemplate(PaginationCopy.regionLabel, {
          items: props.pluralLabel,
        })}
      >
        <p
          className="min-w-0 text-xs text-gray-500"
          data-testid="pagination-summary"
          aria-live="polite"
        >
          {getSummary()}
        </p>

        <div
          className="flex flex-wrap items-center gap-x-5 gap-y-2"
          data-testid="pagination-controls"
        >
          <div className="flex items-center gap-2">
            <label
              htmlFor={itemsOnPageSelectId}
              className="whitespace-nowrap text-xs text-gray-500"
            >
              {translate(PaginationCopy.rowsPerPage)}
            </label>
            <div
              className={`${size.selectClassName} relative`}
              data-testid="pagination-items-on-page-select"
            >
              <Dropdown
                inputId={itemsOnPageSelectId}
                className="relative w-full overflow-visible"
                isCompact={true}
                options={itemsOnPageDropdownOptions}
                value={findDropdownOption(
                  itemsOnPageDropdownOptions,
                  props.itemsOnPage,
                )}
                disabled={isDisabled}
                // A list always shows some number of rows a page.
                isClearable={false}
                onChange={(
                  next: DropdownValue | Array<DropdownValue> | null,
                ): void => {
                  const newItemsOnPage: number = Number(
                    readPickedDropdownValue(next),
                  );

                  if (!newItemsOnPage || newItemsOnPage === props.itemsOnPage) {
                    return;
                  }

                  /*
                   * Row 400 of the old page size is not row 400 of the new one,
                   * so resizing the page returns to the top of the list rather
                   * than to an offset that may no longer exist.
                   */
                  props.onNavigateToPage(1, newItemsOnPage);
                }}
              />
            </div>
          </div>

          <ul className="flex items-center gap-1" role="list">
            <li className="flex">
              <button
                type="button"
                data-testid="pagination-previous-button"
                disabled={isPreviousDisabled}
                aria-label={translate(PaginationCopy.previousPage)}
                onClick={() => {
                  if (!isPreviousDisabled) {
                    navigateToPage(currentPageNumber - 1);
                  }
                }}
                className={getArrowClassName(isPreviousDisabled)}
              >
                <Icon icon={IconProp.ChevronLeft} className="h-4 w-4" />
              </button>
            </li>

            {/*
             * The numbered list is desktop-only; narrow screens get this
             * single indicator instead so the control never wraps into a
             * second row of buttons.
             */}
            <li className="flex sm:hidden">{getCurrentPageIndicator()}</li>

            {pageWindow.map((item: PageWindowItem) => {
              if (typeof item === "number") {
                return getPageNumberButton(item);
              }

              return getEllipsis(item);
            })}

            <li className="flex">
              <button
                type="button"
                data-testid="pagination-next-button"
                disabled={isNextDisabled}
                aria-label={translate(PaginationCopy.nextPage)}
                onClick={() => {
                  if (!isNextDisabled) {
                    navigateToPage(currentPageNumber + 1);
                  }
                }}
                className={getArrowClassName(isNextDisabled)}
              >
                <Icon icon={IconProp.ChevronRight} className="h-4 w-4" />
              </button>
            </li>
          </ul>
        </div>
      </nav>

      {isGoToPageModalVisible && (
        <Modal
          title={PaginationCopy.goToPage}
          description={getGoToPageDescription()}
          submitButtonText={PaginationCopy.goToPage}
          closeButtonText="Cancel"
          disableSubmitButton={goToPageValue === ""}
          onSubmit={submitGoToPage}
          onClose={() => {
            setIsGoToPageModalVisible(false);
            setGoToPageValue("");
          }}
        >
          <div>
            <label
              htmlFor={goToPageInputId}
              className="block text-sm font-medium text-gray-700"
            >
              {translate(PaginationCopy.pageNumber)}
            </label>
            <input
              data-unsaved-changes-ignore
              id={goToPageInputId}
              data-testid="pagination-go-to-page-input"
              type="number"
              inputMode="numeric"
              autoFocus={true}
              min={1}
              max={pageCount}
              value={goToPageValue}
              placeholder={
                pageCount === undefined ? undefined : `1-${pageCount}`
              }
              aria-describedby={
                pageCount === undefined ? goToPageHintId : undefined
              }
              onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                setGoToPageValue(event.target.value);
              }}
              /*
               * The modal's footer button is not a form submit, so Enter is
               * wired up by hand - typing a number and pressing Enter is how
               * anyone who reached for this box expects it to end.
               */
              onKeyDown={(event: KeyboardEvent<HTMLInputElement>) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  submitGoToPage();
                }
              }}
              className="mt-2 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900 shadow-sm placeholder:text-gray-400 focus:border-indigo-500 focus:outline-none focus:ring-1 focus:ring-indigo-500"
            />
            {pageCount === undefined && (
              <p
                id={goToPageHintId}
                className="mt-2 text-sm text-gray-500"
                data-testid="pagination-go-to-last-page-hint"
              >
                {translate(PaginationCopy.goToLastPageHint)}
              </p>
            )}
          </div>
        </Modal>
      )}
    </>
  );
};

export default Pagination;
