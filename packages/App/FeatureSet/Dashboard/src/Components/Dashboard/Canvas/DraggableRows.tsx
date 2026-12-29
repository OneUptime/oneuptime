import React, { FunctionComponent, ReactElement, useId } from "react";
/*
 * Type-only: the list loads the library itself as it is drawn
 * (DragAndDropLoader, #12416).
 */
import type {
  DraggableProvided,
  DraggableProvidedDragHandleProps,
  DraggableStateSnapshot,
  DroppableProvided,
  DropResult,
} from "react-beautiful-dnd";
import {
  DragAndDropLibrary,
  useDragAndDrop,
} from "Common/UI/Components/DragAndDrop/DragAndDropLoader";
import DragHandle from "Common/UI/Components/Table/DragHandle";

export interface ComponentProps {
  // A key for each row, its own for as long as the row is there.
  rowKeys: ReadonlyArray<string>;
  // What a row is, for the name of its grip: "Drag to reorder wan1".
  getRowName: (index: number) => string | undefined;
  // The row, with its grip in it; null where there is nothing to reorder.
  renderRow: (index: number, grip: ReactElement | null) => ReactElement;
  onMove: (from: number, to: number) => void;
  className?: string | undefined;
  // The row's own box. Lifted, it keeps it, so that nothing in it moves.
  rowClassName?: string | undefined;
  dataTestId?: string | undefined;
}

// A row that is carried: a card over the others.
const LIFTED_ROW_CLASS_NAME: string =
  "rounded-md bg-white shadow-lg ring-1 ring-gray-200";

/*
 * The rows of a list in a widget's settings that are put in order by their
 * grips: a Data Source table's columns, and what the values of a widget or
 * of a column are shown as. The second stands in a row of the first, so
 * each is a list of its own: a grip moves the rows of the list that drew it.
 *
 * The library is asked for as the list opens, whatever is in it. A row is
 * drawn anew once the library is there, and by the time there are two to put
 * in order somebody types in one of them.
 */
const DraggableRows: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const listId: string = useId();
  const dragAndDrop: DragAndDropLibrary | null = useDragAndDrop(true);
  const isOrdered: boolean = props.rowKeys.length > 1;

  if (props.rowKeys.length === 0) {
    return <></>;
  }

  const renderGrip: (
    index: number,
    dragHandleProps?: DraggableProvidedDragHandleProps | null | undefined,
  ) => ReactElement | null = (
    index: number,
    dragHandleProps?: DraggableProvidedDragHandleProps | null | undefined,
  ): ReactElement | null => {
    return isOrdered ? (
      <DragHandle
        dragHandleProps={dragHandleProps}
        itemLabel={props.getRowName(index)}
      />
    ) : null;
  };

  // Until the library is there: the same rows, not yet wired up to drag.
  if (!dragAndDrop) {
    return (
      <div className={props.className} data-testid={props.dataTestId}>
        {props.rowKeys.map((rowKey: string, index: number): ReactElement => {
          return (
            <div key={rowKey} className={props.rowClassName}>
              {props.renderRow(index, renderGrip(index))}
            </div>
          );
        })}
      </div>
    );
  }

  const DragDropContext: DragAndDropLibrary["DragDropContext"] =
    dragAndDrop.DragDropContext;
  const Droppable: DragAndDropLibrary["Droppable"] = dragAndDrop.Droppable;
  const Draggable: DragAndDropLibrary["Draggable"] = dragAndDrop.Draggable;

  return (
    <DragDropContext
      onDragEnd={(result: DropResult): void => {
        if (
          result.destination &&
          result.destination.index !== result.source.index
        ) {
          props.onMove(result.source.index, result.destination.index);
        }
      }}
    >
      <Droppable droppableId={listId}>
        {(droppableProvided: DroppableProvided): ReactElement => {
          return (
            <div
              ref={droppableProvided.innerRef}
              {...droppableProvided.droppableProps}
              className={props.className}
              data-testid={props.dataTestId}
            >
              {props.rowKeys.map(
                (rowKey: string, index: number): ReactElement => {
                  return (
                    <Draggable
                      key={rowKey}
                      draggableId={`${listId}-${rowKey}`}
                      index={index}
                      isDragDisabled={!isOrdered}
                    >
                      {(
                        provided: DraggableProvided,
                        snapshot: DraggableStateSnapshot,
                      ): ReactElement => {
                        return (
                          <div
                            ref={provided.innerRef}
                            {...provided.draggableProps}
                            className={`${props.rowClassName || ""} ${
                              snapshot.isDragging ? LIFTED_ROW_CLASS_NAME : ""
                            }`}
                          >
                            {props.renderRow(
                              index,
                              renderGrip(index, provided.dragHandleProps),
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

export default DraggableRows;

// A list with one of its rows moved to another place.
export function moveRow<T>(
  rows: ReadonlyArray<T>,
  from: number,
  to: number,
): Array<T> {
  const next: Array<T> = [...rows];
  const moved: Array<T> = next.splice(from, 1);

  next.splice(to, 0, ...moved);

  return next;
}
