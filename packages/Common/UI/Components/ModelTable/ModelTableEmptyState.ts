import IconProp from "../../../Types/Icon/IconProp";
import { Translator, translationKey } from "../../Utils/TranslateTemplate";
import { CardButtonSchema } from "../Card/Card";
import {
  EmptyMessageParts,
  TranslateFunction,
  getEmptyTableTitle,
  toHeadline,
} from "../Table/EmptyTableMessage";
import {
  TableEmptyStateAction,
  TableEmptyStateActionStyle,
  TableEmptyStateKind,
  TableEmptyStateProps,
} from "../Table/TableEmptyState";
import {
  CLEAR_FILTERS,
  CLEAR_SEARCH,
  CLEAR_SEARCH_AND_FILTERS,
  EMPTY_TABLE_CLEAR_FILTERS_TEST_ID,
  getFilteredEmptyStateProps,
  getMessageEmptyStateParts,
} from "../Table/TableEmptyStateBuilders";
import EmptyStateOptions from "./EmptyStateOptions";
import { ReactElement } from "react";

/*
 * What an empty model table shows, decided in one place: BaseModelTable
 * gathers what it knows - the card, the create button, the search and
 * filters, the viewer's permission - and draws what this returns.
 */

export {
  CLEAR_FILTERS,
  CLEAR_SEARCH,
  CLEAR_SEARCH_AND_FILTERS,
  EMPTY_TABLE_CLEAR_FILTERS_TEST_ID,
};

export const VIEW_DOCUMENTATION: string = translationKey("View Documentation");

/*
 * Under a create button the viewer may not use. The button's own tooltip
 * names the permissions; a tooltip cannot be read on a phone, and a locked
 * button with no word of why looks broken.
 */
export const CREATE_NOT_ALLOWED_NOTE: string = translationKey(
  "You don't have permission to create these. Ask a Project Admin for access.",
);

export const NO_ACCESS_TITLE: string = translationKey(
  "You don't have access to this list",
);
/*
 * After what would let the viewer read the list - PermissionGate's sentence,
 * as every lock in the product words it ("You need this permission: Read
 * Monitor.") - who to ask.
 */
export const NO_ACCESS_DESCRIPTION: string = translationKey(
  "Ask a Project Admin for access.",
);
export const COPY_ACCESS_REQUEST_TITLE: string = translationKey(
  "Copy Access Request",
);
export const ACCESS_REQUEST_COPIED_TITLE: string = translationKey(
  "Access Request Copied",
);
export const ACCESS_REQUEST_COPY_FAILED_TITLE: string =
  translationKey("Could Not Copy");

export const EMPTY_TABLE_CREATE_BUTTON_TEST_ID: string =
  "empty-table-create-button";
export const EMPTY_TABLE_HELP_LINK_TEST_ID: string = "empty-table-help-link";
export const EMPTY_TABLE_DOCS_LINK_TEST_ID: string = "empty-table-docs-link";
export const EMPTY_TABLE_COPY_ACCESS_REQUEST_TEST_ID: string =
  "empty-table-copy-access-request-button";

export interface ModelTableEmptyStateInput {
  // The table's plural noun, in English: "Incident Measurements".
  pluralLabel: string;
  options?: EmptyStateOptions | undefined;
  // The page's own sentence(s), when it gave noItemsMessage as text.
  noItemsMessage?: string | undefined;
  // The page gave noItemsMessage as an element: it is the empty state.
  hasCustomElement: boolean;
  // The card's description, said in the empty state instead of the header.
  cardDescription?: string | ReactElement | undefined;
  // The model's own icon (@TableMetadata), for the illustration.
  modelIcon?: IconProp | null | undefined;
  // The table's own search box (and its label chips) has something in it.
  isSearchActive: boolean;
  // The table's own filters have something set.
  isFilterActive: boolean;
  // Empties the table's search box and its filters.
  onClearSearchAndFilters: () => void;
  // The card header's create button, which the empty state repeats.
  createButton?: CardButtonSchema | undefined;
  // The viewer may not create this model at all (not just this button).
  isCreateDeniedByPermission: boolean;
  // The table's help (helpContent): its title, and what opens it.
  help?: { title: string; onClick: () => void } | undefined;
  // The table's documentation link.
  onDocumentationClick?: (() => void) | undefined;
  translate: TranslateFunction;
  // The reader's translator, for sentences with the table's noun in them.
  translator?: Translator | undefined;
}

export interface ModelTableEmptyState {
  // Undefined when the page's own element is the empty state.
  emptyStateProps?: TableEmptyStateProps | undefined;
  /*
   * The empty state says what the card's description says: the card leaves
   * its description out while the empty state is on screen.
   */
  usesCardDescription: boolean;
}

interface ClearAction {
  title: string;
  onClear: () => void;
}

type GetClearActionFunction = (
  input: ModelTableEmptyStateInput,
) => ClearAction | undefined;

/*
 * The way out of a search or filter that hides every row, named for what it
 * clears. Filters the page applies itself are cleared too, when it says how.
 */
const getClearAction: GetClearActionFunction = (
  input: ModelTableEmptyStateInput,
): ClearAction | undefined => {
  const isTableFiltered: boolean = input.isSearchActive || input.isFilterActive;
  const pageClear: (() => void) | undefined = input.options?.isFiltered
    ? input.options.onClearFilters
    : undefined;

  if (!isTableFiltered && !pageClear) {
    return undefined;
  }

  let title: string = CLEAR_FILTERS;

  if (input.isSearchActive && !input.isFilterActive && !pageClear) {
    title = CLEAR_SEARCH;
  }

  if (input.isSearchActive && (input.isFilterActive || pageClear)) {
    title = CLEAR_SEARCH_AND_FILTERS;
  }

  return {
    title: title,
    onClear: (): void => {
      if (isTableFiltered) {
        input.onClearSearchAndFilters();
      }

      if (pageClear) {
        pageClear();
      }
    },
  };
};

type GetReadMoreActionFunction = (
  input: ModelTableEmptyStateInput,
) => TableEmptyStateAction | undefined;

// One way to read more: the table's own help, else its documentation.
const getReadMoreAction: GetReadMoreActionFunction = (
  input: ModelTableEmptyStateInput,
): TableEmptyStateAction | undefined => {
  if (input.help) {
    return {
      title: input.help.title,
      icon: IconProp.Help,
      style: TableEmptyStateActionStyle.Link,
      dataTestId: EMPTY_TABLE_HELP_LINK_TEST_ID,
      onClick: input.help.onClick,
    };
  }

  if (input.onDocumentationClick) {
    return {
      title: VIEW_DOCUMENTATION,
      icon: IconProp.Book,
      style: TableEmptyStateActionStyle.Link,
      dataTestId: EMPTY_TABLE_DOCS_LINK_TEST_ID,
      onClick: input.onDocumentationClick,
    };
  }

  return undefined;
};

export const buildModelTableEmptyState: (
  input: ModelTableEmptyStateInput,
) => ModelTableEmptyState = (
  input: ModelTableEmptyStateInput,
): ModelTableEmptyState => {
  const options: EmptyStateOptions = input.options || {};

  /*
   * A search or filter that hides every row. This wins over the page's own
   * wording, which is usually about a list with nothing in it at all - and
   * creating one is the wrong answer to a search that missed.
   */
  if (input.isSearchActive || input.isFilterActive || options.isFiltered) {
    const clearAction: ClearAction | undefined = getClearAction(input);

    return {
      emptyStateProps: getFilteredEmptyStateProps({
        title: getEmptyTableTitle({
          pluralLabel: input.pluralLabel,
          isFiltered: true,
          translate: input.translate,
          translator: input.translator,
        }),
        onClear: clearAction?.onClear,
        clearTitle: clearAction?.title,
      }),
      usesCardDescription: false,
    };
  }

  // The page drew its own empty state.
  if (input.hasCustomElement) {
    return { emptyStateProps: undefined, usesCardDescription: false };
  }

  const messageParts: EmptyMessageParts = getMessageEmptyStateParts({
    pluralLabel: input.pluralLabel,
    noItemsMessage: input.noItemsMessage,
    translate: input.translate,
    translator: input.translator,
  });

  /*
   * A title may be given as the sentence a locale already translates
   * ("Nothing here yet."): it is headed without the full stop all the same.
   */
  const title: string = options.title
    ? toHeadline(input.translate(options.title) || options.title)
    : messageParts.title;

  const ownDescription: string | ReactElement | undefined =
    options.description ||
    (options.title ? undefined : messageParts.description);

  /*
   * With nothing of its own to say, the empty state says what the list is
   * for, in the card's words. Not for "all clear": that is good news, and
   * the list's description stays in the header above it.
   */
  const usesCardDescription: boolean = Boolean(
    !ownDescription && !options.isAllClear && input.cardDescription,
  );

  const description: string | ReactElement | undefined = usesCardDescription
    ? input.cardDescription
    : ownDescription;

  const actions: Array<TableEmptyStateAction> = [];
  let note: string | undefined = undefined;

  const isCreateOffered: boolean = Boolean(
    input.createButton && !options.isAllClear && !options.hideCreateButton,
  );

  if (isCreateOffered && input.createButton) {
    const createButton: CardButtonSchema = input.createButton;

    actions.push({
      title: createButton.title,
      icon: createButton.icon,
      disabled: createButton.disabled,
      tooltip: createButton.tooltip,
      dataTestId: EMPTY_TABLE_CREATE_BUTTON_TEST_ID,
      onClick: (): void => {
        if (createButton.disabled) {
          return;
        }

        createButton.onClick();
      },
    });

    /*
     * A locked create button says why in words. When the viewer lacks the
     * permission that is the sentence everyone can act on; any other reason
     * the page gave the button is said as it gave it.
     */
    if (createButton.disabled) {
      note = input.isCreateDeniedByPermission
        ? CREATE_NOT_ALLOWED_NOTE
        : createButton.tooltip;
    }
  }

  for (const action of options.actions || []) {
    actions.push(action);
  }

  const readMoreAction: TableEmptyStateAction | undefined =
    getReadMoreAction(input);

  if (readMoreAction) {
    actions.push(readMoreAction);
  }

  return {
    emptyStateProps: {
      kind: options.isAllClear
        ? TableEmptyStateKind.AllClear
        : TableEmptyStateKind.Empty,
      icon:
        options.icon ||
        (options.isAllClear ? undefined : input.modelIcon || undefined),
      title: title,
      description: description,
      actions: actions,
      note: note,
    },
    usesCardDescription: usesCardDescription,
  };
};

export interface ListLoadOutcome {
  // The rows the load brought back for the page on screen.
  rowCount: number;
  // How many records match in all (the list's count).
  totalCount: number;
  // An analytics list's "there is more" when it gives no count.
  hasMore?: boolean | undefined;
  // The page the load was for, from 1.
  pageNumber: number;
  // The table's own search box (or its label chips) had something in it.
  isSearchActive: boolean;
  // The table's own filters had something set.
  isFilterActive: boolean;
  // The page's own chips (EmptyStateOptions.isFiltered) narrowed it.
  isPageFiltered: boolean;
}

/*
 * Whether a load found the list empty with nothing narrowing it: no record
 * at all, on its first page, and no search, filter or chip applied. Only
 * then is the list's topContent (its filter chips) left out
 * (EmptyStateOptions.hideTopContentWhileEmpty). Kept for what the last
 * load found, so a refresh of an empty list never draws the chips for the
 * moment it takes, and a search typed into an empty list shows them only
 * once its answer is in.
 */
export const isListEmptyWithNothingApplied: (
  outcome: ListLoadOutcome,
) => boolean = (outcome: ListLoadOutcome): boolean => {
  return (
    outcome.rowCount === 0 &&
    outcome.totalCount === 0 &&
    !outcome.hasMore &&
    outcome.pageNumber <= 1 &&
    !outcome.isSearchActive &&
    !outcome.isFilterActive &&
    !outcome.isPageFiltered
  );
};

export interface NoAccessStateInput {
  /*
   * What would let the viewer read the list, already in the reader's
   * language: PermissionGate.getNeededPermissionsSentence of the table's
   * read permissions of its kind (getReadPermissionsOfItsKind: "You need
   * this permission: Read Monitor.", and Read Probe alone of the 22 that
   * read probes), the words every lock in the product uses. Empty when
   * there is nothing to name.
   */
  neededPermissions: string;
  /*
   * Optional guidance naming the nearest built-in role that grants access
   * (e.g. "Ask a Project Admin for the Monitor Viewer role (needs Read Monitor)."),
   * shown under the actions as small print so blocked users know which role
   * to request.
   */
  suggestedRoleSentence?: string | undefined;
  /*
   * Optional action to copy a ready-to-send access request (with the page,
   * URL, and needed role/permission or blocking team) to the clipboard.
   */
  onCopyAccessRequest?: (() => void) | undefined;
  accessRequestCopyStatus?: "idle" | "copied" | "failed" | undefined;
  translate: TranslateFunction;
}

/*
 * A viewer who may read none of the table's columns: no access, what would
 * give it, and who to ask. It used to name every role that may read the
 * list as well ("Project Owner, Project Admin, Project Member, Incident
 * Admin, Incident Member, Incident Viewer, Viewer, Read Incident").
 */
export const buildNoAccessState: (
  input: NoAccessStateInput,
) => TableEmptyStateProps = (
  input: NoAccessStateInput,
): TableEmptyStateProps => {
  const neededPermissions: string = input.neededPermissions.trim();
  const suggestedRoleSentence: string | undefined =
    input.suggestedRoleSentence?.trim() || undefined;

  let actions: Array<TableEmptyStateAction> | undefined = undefined;

  if (input.onCopyAccessRequest) {
    const copyTitle: string =
      input.accessRequestCopyStatus === "copied"
        ? ACCESS_REQUEST_COPIED_TITLE
        : input.accessRequestCopyStatus === "failed"
          ? ACCESS_REQUEST_COPY_FAILED_TITLE
          : COPY_ACCESS_REQUEST_TITLE;

    const copyIcon: IconProp =
      input.accessRequestCopyStatus === "copied"
        ? IconProp.Check
        : IconProp.Copy;

    actions = [
      {
        title: input.translate(copyTitle) || copyTitle,
        icon: copyIcon,
        style: TableEmptyStateActionStyle.Button,
        dataTestId: EMPTY_TABLE_COPY_ACCESS_REQUEST_TEST_ID,
        onClick: input.onCopyAccessRequest,
      },
    ];
  }

  return {
    kind: TableEmptyStateKind.NoAccess,
    title: input.translate(NO_ACCESS_TITLE) || NO_ACCESS_TITLE,
    description: neededPermissions
      ? `${neededPermissions} ${input.translate(NO_ACCESS_DESCRIPTION) || NO_ACCESS_DESCRIPTION}`
      : undefined,
    ...(actions ? { actions: actions } : {}),
    ...(suggestedRoleSentence ? { note: suggestedRoleSentence } : {}),
  };
};
