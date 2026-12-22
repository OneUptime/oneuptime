import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import IconProp from "../../../Types/Icon/IconProp";
import StatusPageResourceExplorerUtil from "../../../Utils/StatusPage/ResourceExplorer";
import Button, { ButtonSize, ButtonStyleType } from "../Button/Button";
import CheckboxElement from "../Checkbox/Checkbox";
import Icon from "../Icon/Icon";
import MoreMenu from "../MoreMenu/MoreMenu";
import MoreMenuItem from "../MoreMenu/MoreMenuItem";
import IsolatedLine from "../IsolatedText/IsolatedLine";
import { RESOURCE_BARE_NAME_CLASS_NAME } from "./ResourceNameClassNames";
import React, { FunctionComponent, ReactElement } from "react";
import { Translator } from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
/*
 * Type-only: a list whose rows can be reordered loads the library itself
 * (DragAndDropLoader, #12416), so the status page pages that show it do not
 * download it before they draw.
 */
import type {
  DraggableProvided,
  DraggableProvidedDragHandleProps,
  DraggableStateSnapshot,
  DropResult,
  DroppableProvided,
} from "react-beautiful-dnd";
import {
  DragAndDropLibrary,
  useDragAndDrop,
} from "../DragAndDrop/DragAndDropLoader";

export interface ComponentProps {
  statusPageResources: Array<StatusPageResource>;
  /*
   * Distinguishes this list's drag scope from any other on the page. Two
   * droppables sharing an id would let a row be dropped into the wrong one.
   */
  listKey: string;

  /*
   * How a resource's monitor is drawn. The monitor element lives in the
   * dashboard - it links through to the monitor and knows about project
   * routing - and this component is in Common, so the caller hands it in.
   */
  getResourceElement: (statusPageResource: StatusPageResource) => ReactElement;

  isEditable: boolean;
  isDeleteable: boolean;
  /*
   * False while a filter is on. The order a drag writes is "take the place of
   * the row you were dropped on", and in a filtered list the row above is not
   * the row above - so the reorder is offered only over the whole list.
   */
  isReorderable: boolean;

  /*
   * Whether the rows carry checkboxes at all.
   *
   * Off for anybody who cannot remove a resource. Removing is the only thing a
   * selection is for here, so without it the column would be a row of controls
   * that lead nowhere - and it would cost every row 28px of the width its
   * monitor's name is drawn in.
   */
  isSelectable: boolean;
  /* Held by the caller: a selection outlives this list's re-renders. */
  selectedResourceIds: Set<string>;
  /*
   * The state of the box at the top of the list, computed by the caller over
   * everything this list was handed - which is the whole point of it being
   * computed there. A filtered list's "select all" means the rows the search
   * matched, and rows held back behind "Show more" are matched rows too.
   */
  isAllSelected: boolean;
  isSelectionIndeterminate: boolean;
  onToggleResourceSelected: (statusPageResource: StatusPageResource) => void;
  onToggleAllSelected: (isSelected: boolean) => void;

  onEdit: (statusPageResource: StatusPageResource) => void;
  onDelete: (statusPageResource: StatusPageResource) => void;
  onShowId: (statusPageResource: StatusPageResource) => void;
  /*
   * From and to are positions in the list as drawn. The caller turns them into
   * the one write the server understands.
   */
  onReorder: (fromIndex: number, toIndex: number) => void;

  /* The row whose write is in flight; its actions are disabled while it is. */
  busyResourceId?: string | null | undefined;

  /* Rows past this are held back behind "Show more". */
  visibleCount: number;
  onShowMore: () => void;

  emptyState: ReactElement;
}

/*
 * The resources of one status page group, as the list they are.
 *
 * This used to be a ModelTable, mounted inside a row of a tree of other groups:
 * a card with its own title, description, create button and overflow menu, a
 * checkbox column, a sortable header and a pagination footer, all to show two
 * columns of at most a few dozen rows. Everything about that chrome was a
 * second, competing frame around content that was already inside one, and the
 * deeper the group sat the more it read as a page inside a page.
 *
 * What is actually being edited here is a short ordered list, and the order is
 * the point - it is the order visitors see. So it is drawn as an ordered list
 * with a grip on each row, and everything else (creating, filtering, the group
 * this belongs to) lives once, in the pane header above it.
 *
 * It is drawn in columns rather than as free floating rows. A dashboard pane is
 * as wide as the window, and a row holding one short name on the left and two
 * icons on the right leaves a metre of empty white between the thing and the
 * buttons that act on it - which is both ugly and a long way for the eye to
 * travel. So the row carries what an operator actually wants to compare down
 * the column: the position visitors see it in, the monitor, and the name it is
 * published under.
 */

/*
 * One set of column widths, used by the header and by every row, so the two
 * cannot drift apart. The published-name column takes the whole row on a phone
 * (basis-full) and shares the width from sm up, which keeps it a single element
 * rather than one copy per breakpoint.
 */
const GRIP_COLUMN_CLASS_NAME: string = "w-5 flex-shrink-0";
/*
 * Wider than the 16px box it holds: the checkbox draws an empty label beside
 * itself with a 12px gutter, and a narrower column would push the grip out from
 * under the header's own box.
 */
const SELECT_COLUMN_CLASS_NAME: string = "flex w-7 flex-shrink-0 items-center";
/*
 * Held back on a phone, where 24px of number costs a fifth of what is left for
 * the monitor's name and the rows are already in the order it describes.
 */
const POSITION_COLUMN_CLASS_NAME: string =
  "max-sm:hidden w-6 flex-shrink-0 text-right text-xs tabular-nums sm:block";
const MONITOR_COLUMN_CLASS_NAME: string = "min-w-0 flex-[2_1_0%]";
/*
 * The monitor's (or monitor group's) name, on one line that ends in "...".
 * The record's link draws its name alone inside a flex span, and
 * text-overflow does not reach the anonymous item a flex container makes
 * of its text - so a long name was clipped mid-letter with no ellipsis.
 * Laying that span out as a block puts the name back in an inline
 * formatting context, where truncation means what it says
 * (RESOURCE_BARE_NAME_CLASS_NAME). The Dashboard draws that bare name on a
 * line of its own that reads the way it is written (StatusPageResourceName),
 * so on an Arabic or Persian page an English name ends in "..." at its own
 * end, not at its start.
 *
 * Only that bare flex span: with monitor groups on, each name is drawn
 * beside its kind's icon, in a row whose name is a line of its own that
 * cuts itself short (the Dashboard's RecordLinkName). Laid out as a block
 * too, that row put its icon on a line of its own above the name, and
 * every row of the list was two lines tall.
 */
export const RESOURCE_ROW_NAME_CLASS_NAME: string = `truncate text-sm font-medium text-gray-900 ${RESOURCE_BARE_NAME_CLASS_NAME}`;
/*
 * Its own line on a phone, indented to sit under the monitor it renames rather
 * than out beneath the grip; beside the monitor from sm up.
 *
 * order-last is what keeps the row's buttons up on the first line with the
 * monitor: a full width column wraps everything after it, and the buttons are
 * after it in the markup because that is the order they are read in.
 */
const PUBLISHED_NAME_COLUMN_CLASS_NAME: string =
  "order-last min-w-0 flex-[3_1_100%] pl-8 sm:order-none sm:flex-[3_1_0%] sm:pl-0";
const ACTIONS_COLUMN_CLASS_NAME: string =
  "flex w-[3.75rem] flex-shrink-0 items-center justify-end gap-0.5";

const ROW_CLASS_NAME: string =
  "group flex flex-wrap items-center gap-x-3 gap-y-1 px-4 py-3 transition-colors";
const ResourceList: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  /*
   * The drag-and-drop library, loaded for a list whose rows can be
   * reordered: null while it loads, when the rows are drawn as they will
   * look, grips included, and drag once it is there.
   */
  const dragAndDrop: DragAndDropLibrary | null = useDragAndDrop(
    props.isReorderable,
  );
  const visibleResources: Array<StatusPageResource> =
    props.statusPageResources.slice(0, props.visibleCount);

  const hiddenCount: number =
    props.statusPageResources.length - visibleResources.length;

  type RenderActionsFunction = (
    statusPageResource: StatusPageResource,
    index: number,
  ) => ReactElement;

  const renderActions: RenderActionsFunction = (
    statusPageResource: StatusPageResource,
    index: number,
  ): ReactElement => {
    const resourceId: string = statusPageResource._id?.toString() || "";
    const isBusy: boolean = props.busyResourceId === resourceId;
    const name: string =
      StatusPageResourceExplorerUtil.getResourceName(statusPageResource);

    const menuItems: Array<ReactElement> = [];

    if (props.isReorderable) {
      /*
       * The same move a drag makes, reachable from the keyboard and from a
       * touch screen - neither of which has anywhere to drag to.
       */
      menuItems.push(
        <MoreMenuItem
          key="move-up"
          text="Move up"
          icon={IconProp.ArrowUp}
          isDisabled={isBusy || index === 0}
          onClick={() => {
            props.onReorder(index, index - 1);
          }}
        />,
      );

      menuItems.push(
        <MoreMenuItem
          key="move-down"
          text="Move down"
          icon={IconProp.ArrowDown}
          isDisabled={isBusy || index === props.statusPageResources.length - 1}
          onClick={() => {
            props.onReorder(index, index + 1);
          }}
        />,
      );
    }

    menuItems.push(
      <MoreMenuItem
        key="show-id"
        text="Show ID"
        icon={IconProp.Identification}
        onClick={() => {
          props.onShowId(statusPageResource);
        }}
      />,
    );

    if (props.isDeleteable) {
      menuItems.push(
        <MoreMenuItem
          key="delete"
          text="Remove from status page"
          icon={IconProp.Trash}
          className="text-red-600 enabled:hover:bg-red-50 enabled:hover:text-red-700"
          iconClassName="text-red-400 group-hover:text-red-500"
          isDisabled={isBusy}
          onClick={() => {
            props.onDelete(statusPageResource);
          }}
        />,
      );
    }

    return (
      <div
        className={ACTIONS_COLUMN_CLASS_NAME}
        data-testid="status-page-resource-row-actions"
      >
        {props.isEditable ? (
          <Button
            buttonSize={ButtonSize.Small}
            buttonStyle={ButtonStyleType.ICON}
            icon={IconProp.Edit}
            title=""
            tooltip="Edit this resource"
            ariaLabel={translator.translateTemplate("Edit {{name}}", {
              name: name,
            })}
            isAriaLabelTranslated={true}
            dataTestId="status-page-resource-row-edit"
            disabled={isBusy}
            className="text-gray-400 hover:bg-gray-200 hover:text-gray-700"
            onClick={() => {
              props.onEdit(statusPageResource);
            }}
          />
        ) : (
          <></>
        )}

        <MoreMenu
          text={translator.translateTemplate("More actions for {{name}}", {
            name: name,
          })}
          menuIcon={IconProp.EllipsisHorizontal}
          isDisabled={isBusy}
          elementToBeShownInsteadOfButton={
            <button
              type="button"
              aria-label={translator.translateTemplate(
                "More actions for {{name}}",
                {
                  name: name,
                },
              )}
              data-testid="status-page-resource-row-more"
              className="flex h-7 w-7 items-center justify-center rounded-md text-gray-400 transition-colors hover:bg-gray-200 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400"
            >
              <Icon icon={IconProp.EllipsisHorizontal} className="h-5 w-5" />
            </button>
          }
        >
          {menuItems}
        </MoreMenu>
      </div>
    );
  };

  type RenderSelectFunction = (
    statusPageResource: StatusPageResource,
  ) => ReactElement;

  /*
   * One row's checkbox. Nothing is drawn at all when selection is off, rather
   * than an empty column: unlike the grip - which is held open so that typing
   * into the search box does not shift every row sideways - the checkbox column
   * appears and disappears with the operator's permissions, which do not change
   * while they are looking at the list.
   */
  const renderSelect: RenderSelectFunction = (
    statusPageResource: StatusPageResource,
  ): ReactElement => {
    if (!props.isSelectable) {
      return <></>;
    }

    const resourceId: string | null =
      StatusPageResourceExplorerUtil.getResourceId(statusPageResource);
    const name: string =
      StatusPageResourceExplorerUtil.getResourceName(statusPageResource);

    return (
      <span
        className={SELECT_COLUMN_CLASS_NAME}
        data-testid="status-page-resource-row-select"
      >
        <CheckboxElement
          value={Boolean(
            resourceId && props.selectedResourceIds.has(resourceId),
          )}
          disabled={!resourceId}
          ariaLabel={translator.translateTemplate("Select {{name}}", {
            name: name,
          })}
          isAriaLabelTranslated={true}
          hoverText={translator.translateTemplate("Select {{name}}", {
            name: name,
          })}
          onChange={() => {
            props.onToggleResourceSelected(statusPageResource);
          }}
        />
      </span>
    );
  };

  type RenderRowBodyFunction = (
    statusPageResource: StatusPageResource,
    index: number,
    dragHandle: ReactElement,
  ) => ReactElement;

  const renderRowBody: RenderRowBodyFunction = (
    statusPageResource: StatusPageResource,
    index: number,
    dragHandle: ReactElement,
  ): ReactElement => {
    const monitorName: string =
      StatusPageResourceExplorerUtil.getResourceName(statusPageResource);
    const displayName: string = statusPageResource.displayName || "";

    return (
      <>
        {renderSelect(statusPageResource)}

        {dragHandle}

        {/*
         * The position visitors see this resource in. The order is the whole
         * point of this list, and until it was numbered the only way to read it
         * was to count rows.
         */}
        <span
          className={`${POSITION_COLUMN_CLASS_NAME} text-gray-400`}
          aria-hidden="true"
          data-testid="status-page-resource-row-position"
        >
          {index + 1}
        </span>

        <div className={MONITOR_COLUMN_CLASS_NAME}>
          <div
            className={RESOURCE_ROW_NAME_CLASS_NAME}
            title={StatusPageResourceExplorerUtil.getKnownResourceName(
              statusPageResource,
            )}
            data-testid="status-page-resource-row-name"
          >
            {props.getResourceElement(statusPageResource)}
          </div>
        </div>

        {/*
         * The display name is what visitors actually read, so it gets a column
         * of its own rather than a second line under the monitor - but only a
         * value when it is not simply the monitor's own name repeated back.
         */}
        <div className={PUBLISHED_NAME_COLUMN_CLASS_NAME}>
          {displayName && displayName !== monitorName ? (
            /*
             * The name reads the way most of its letters do (IsolatedLine):
             * cut short on an Arabic page, an English name keeps its start
             * in view and ends in "..." at its own end, and a short one
             * still starts where the page's lines do, as the column's
             * "Same as the monitor name" does.
             */
            <IsolatedLine
              as="p"
              text={displayName}
              className="truncate text-sm text-gray-500"
              title={displayName}
              dataTestId="status-page-resource-row-display-name"
            />
          ) : (
            <p
              className="truncate text-sm text-gray-500"
              data-testid="status-page-resource-row-same-name"
            >
              {/*
               * A row that shows a monitor group repeats the group's name,
               * not a monitor's (issue #6540). A row that still names both
               * shows its monitor, as getResourceName does.
               */}
              {!statusPageResource.monitor && statusPageResource.monitorGroup
                ? translator.translateText("Same as the monitor group name")
                : translator.translateText("Same as the monitor name")}
            </p>
          )}
        </div>

        {renderActions(statusPageResource, index)}
      </>
    );
  };

  type RenderDragHandleFunction = (
    dragHandleProps: DraggableProvidedDragHandleProps | null | undefined,
    statusPageResource: StatusPageResource,
  ) => ReactElement;

  /*
   * A reorderable row's grip, drawn as it will look before the library is
   * there to wire it up (dragHandleProps).
   */
  const renderDragHandle: RenderDragHandleFunction = (
    dragHandleProps: DraggableProvidedDragHandleProps | null | undefined,
    statusPageResource: StatusPageResource,
  ): ReactElement => {
    if (!props.isReorderable) {
      /*
       * The column stays so that a filtered list does not shift sideways the
       * moment a filter is typed.
       */
      return (
        <span className={`${GRIP_COLUMN_CLASS_NAME} h-5`} aria-hidden="true" />
      );
    }

    return (
      <span
        {...(dragHandleProps || {})}
        className={`${GRIP_COLUMN_CLASS_NAME} flex h-6 cursor-grab items-center justify-center rounded text-gray-300 transition-colors hover:bg-gray-200 hover:text-gray-600 group-hover:text-gray-500 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-400 active:cursor-grabbing`}
        data-testid="status-page-resource-row-drag-handle"
        aria-label={translator.translateTemplate("Reorder {{name}}", {
          name: StatusPageResourceExplorerUtil.getResourceName(
            statusPageResource,
          ),
        })}
      >
        <Icon icon={IconProp.Drag} className="h-4 w-4" />
      </span>
    );
  };

  type GetRowClassNameFunction = (data: {
    isDragging: boolean;
    isBusy: boolean;
    isLastRow: boolean;
    isSelected: boolean;
  }) => string;

  const getRowClassName: GetRowClassNameFunction = (data: {
    isDragging: boolean;
    isBusy: boolean;
    isLastRow: boolean;
    isSelected: boolean;
  }): string => {
    /*
     * A selected row is filled, so that a selection made near the top of a long
     * list is still visible from the bottom of it - the count in the bulk bar
     * says how many, and this says which.
     *
     * Un-suffixed colour tokens throughout, for the same reason the dragged row
     * uses them: the dark theme remaps those and not the transparent ones, so
     * an opacity modifier leaves a light row in a dark list.
     */
    const restingClassName: string = data.isSelected
      ? "bg-indigo-50 hover:bg-indigo-100"
      : "bg-white hover:bg-gray-50";

    return `${ROW_CLASS_NAME} ${
      data.isDragging
        ? /*
           * A lifted row is rounded on all four corners because it is off the
           * list while it is being dragged; a settled one only rounds where the
           * container does, so its hover fill cannot square off the card's own
           * bottom corners.
           */
          "rounded-xl bg-indigo-50 shadow-md ring-1 ring-indigo-200"
        : `${restingClassName} ${data.isLastRow ? "rounded-b-xl" : ""}`
    } ${data.isBusy ? "opacity-60" : ""}`;
  };

  type IsResourceSelectedFunction = (
    statusPageResource: StatusPageResource,
  ) => boolean;

  const isResourceSelected: IsResourceSelectedFunction = (
    statusPageResource: StatusPageResource,
  ): boolean => {
    if (!props.isSelectable) {
      return false;
    }

    const resourceId: string | null =
      StatusPageResourceExplorerUtil.getResourceId(statusPageResource);

    return Boolean(resourceId && props.selectedResourceIds.has(resourceId));
  };

  type IsLastRowFunction = (index: number) => boolean;

  /*
   * Only the bottom row of the whole card rounds its corners, and a card that
   * ends in a "show more" footer has no such row.
   */
  const isLastRow: IsLastRowFunction = (index: number): boolean => {
    return hiddenCount === 0 && index === visibleResources.length - 1;
  };

  type RenderHeaderFunction = () => ReactElement;

  /*
   * Column headings, from sm up, and the box that selects the whole list.
   *
   * The headings are what makes the second column read as "the name visitors
   * see" rather than as a stray subtitle, and they are the only place the
   * position column can be explained at all. Below sm the published name wraps
   * under the monitor instead of sitting beside it, so they would be labelling
   * columns that are not there - and the row is hidden.
   *
   * The select-all box is not a heading, though, and a phone is exactly where
   * removing twenty seven monitors one at a time hurts most. So when there is a
   * checkbox column the row is drawn at every width, with the headings held
   * back below sm and the box given a visible label of its own instead.
   *
   * aria-hidden sits on the individual headings rather than on the row, because
   * the row now contains a control: hiding a focusable checkbox from the
   * accessibility tree while leaving it in the tab order is worse than not
   * offering it.
   */
  const renderHeader: RenderHeaderFunction = (): ReactElement => {
    return (
      <div
        className={`${
          props.isSelectable ? "flex" : "max-sm:hidden sm:flex"
        } items-center gap-x-3 rounded-t-xl border-b border-gray-200 bg-gray-50 px-4 py-2 text-[11px] font-semibold uppercase tracking-wide text-gray-500 sm:flex`}
        data-testid="status-page-resource-list-header"
      >
        {props.isSelectable ? (
          <span className={SELECT_COLUMN_CLASS_NAME}>
            <CheckboxElement
              value={props.isAllSelected}
              isIndeterminate={props.isSelectionIndeterminate}
              ariaLabel="Select all resources"
              hoverText="Select all resources"
              dataTestId="status-page-resource-list-select-all"
              onChange={(value: boolean) => {
                props.onToggleAllSelected(value);
              }}
            />
          </span>
        ) : (
          <></>
        )}

        {props.isSelectable ? (
          <span className="sm:hidden">
            {translator.translateText("Select all")}
          </span>
        ) : (
          <></>
        )}

        <span
          className={`${GRIP_COLUMN_CLASS_NAME} max-sm:hidden sm:block`}
          aria-hidden="true"
        />
        <span
          className={POSITION_COLUMN_CLASS_NAME}
          title={translator.translateText("Position on the status page")}
          aria-hidden="true"
        >
          #
        </span>
        <span
          className={`${MONITOR_COLUMN_CLASS_NAME} max-sm:hidden sm:block`}
          aria-hidden="true"
        >
          {translator.translateText("Monitor")}
        </span>
        <span
          className={`${PUBLISHED_NAME_COLUMN_CLASS_NAME} max-sm:hidden sm:block`}
          aria-hidden="true"
        >
          {translator.translateText("Shown on the status page as")}
        </span>
        <span
          className={`${ACTIONS_COLUMN_CLASS_NAME} max-sm:hidden sm:flex`}
          aria-hidden="true"
        />
      </div>
    );
  };

  type RenderRowsFunction = () => ReactElement;

  const renderRows: RenderRowsFunction = (): ReactElement => {
    // Until the library is there, a reorderable list's rows wait for it here.
    if (!props.isReorderable || !dragAndDrop) {
      return (
        <div
          className="divide-y divide-gray-100"
          data-testid="status-page-resource-rows"
        >
          {visibleResources.map(
            (statusPageResource: StatusPageResource, index: number) => {
              const resourceId: string =
                statusPageResource._id?.toString() || `${index}`;

              return (
                <div
                  key={resourceId}
                  data-testid="status-page-resource-row"
                  data-resource-id={resourceId}
                  data-selected={isResourceSelected(statusPageResource)}
                  className={getRowClassName({
                    isDragging: false,
                    isBusy: props.busyResourceId === resourceId,
                    isLastRow: isLastRow(index),
                    isSelected: isResourceSelected(statusPageResource),
                  })}
                >
                  {renderRowBody(
                    statusPageResource,
                    index,
                    renderDragHandle(null, statusPageResource),
                  )}
                </div>
              );
            },
          )}
        </div>
      );
    }

    const DragDropContext: DragAndDropLibrary["DragDropContext"] =
      dragAndDrop.DragDropContext;
    const Droppable: DragAndDropLibrary["Droppable"] = dragAndDrop.Droppable;
    const Draggable: DragAndDropLibrary["Draggable"] = dragAndDrop.Draggable;

    return (
      <DragDropContext
        onDragEnd={(result: DropResult) => {
          if (!result.destination) {
            return;
          }

          props.onReorder(result.source.index, result.destination.index);
        }}
      >
        <Droppable droppableId={`status-page-resources-${props.listKey}`}>
          {(droppableProvided: DroppableProvided) => {
            return (
              <div
                ref={droppableProvided.innerRef}
                {...droppableProvided.droppableProps}
                className="divide-y divide-gray-100"
                data-testid="status-page-resource-rows"
              >
                {visibleResources.map(
                  (statusPageResource: StatusPageResource, index: number) => {
                    const resourceId: string =
                      statusPageResource._id?.toString() || `${index}`;

                    return (
                      <Draggable
                        key={resourceId}
                        draggableId={resourceId}
                        index={index}
                        isDragDisabled={props.busyResourceId === resourceId}
                      >
                        {(
                          draggableProvided: DraggableProvided,
                          snapshot: DraggableStateSnapshot,
                        ) => {
                          return (
                            <div
                              ref={draggableProvided.innerRef}
                              {...draggableProvided.draggableProps}
                              data-testid="status-page-resource-row"
                              data-resource-id={resourceId}
                              data-selected={isResourceSelected(
                                statusPageResource,
                              )}
                              className={getRowClassName({
                                isDragging: snapshot.isDragging,
                                isBusy: props.busyResourceId === resourceId,
                                isLastRow: isLastRow(index),
                                isSelected:
                                  isResourceSelected(statusPageResource),
                              })}
                            >
                              {renderRowBody(
                                statusPageResource,
                                index,
                                renderDragHandle(
                                  draggableProvided.dragHandleProps,
                                  statusPageResource,
                                ),
                              )}
                            </div>
                          );
                        }}
                      </Draggable>
                    );
                  },
                )}
                {droppableProvided.placeholder}
              </div>
            );
          }}
        </Droppable>
      </DragDropContext>
    );
  };

  if (props.statusPageResources.length === 0) {
    return props.emptyState;
  }

  return (
    <div
      /*
       * One bordered card around the whole list rather than a border per row.
       * No overflow-hidden: a dragged row is moved with a transform, and a
       * clipping ancestor would cut it off the moment it left the list.
       */
      className="rounded-xl border border-gray-200 bg-white"
      data-testid="status-page-resource-list"
    >
      {renderHeader()}
      {renderRows()}

      {hiddenCount > 0 ? (
        <div
          className="rounded-b-xl border-t border-gray-100 bg-gray-50 px-4 py-2.5 text-center"
          data-testid="status-page-resource-list-show-more"
        >
          <Button
            title={translator.translateTemplate(
              "Show {{shown}} more of {{total}}",
              {
                shown: translator.formatNumber(
                  Math.min(
                    hiddenCount,
                    StatusPageResourceExplorerUtil.ResourceRowsPerPage,
                  ),
                ),
                total: translator.formatNumber(hiddenCount),
              },
            )}
            isTitleTranslated={true}
            icon={IconProp.ChevronDown}
            buttonSize={ButtonSize.Small}
            buttonStyle={ButtonStyleType.NORMAL}
            onClick={props.onShowMore}
          />
        </div>
      ) : (
        <></>
      )}
    </div>
  );
};

export default ResourceList;
