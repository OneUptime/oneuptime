import Button, { ButtonStyleType } from "../Button/Button";
import Icon, { SizeProp } from "../Icon/Icon";
import IconProp from "../../../Types/Icon/IconProp";
import useTranslateValue from "../../Utils/Translation";
import React, { FunctionComponent, ReactElement } from "react";

export interface AppliedFilterChip {
  key?: string | undefined;
  content: ReactElement;
  onRemove?: (() => void) | undefined;
  removeLabel?: string | undefined;
}

export interface ComponentProps {
  // What the list is narrowed to, already in the reader's language.
  title: string;
  // One chip per applied filter. Plain elements or removable chip descriptors.
  chips: Array<ReactElement | AppliedFilterChip>;
  onEditFilters?: (() => void) | undefined;
  onClearFilters: () => void;
  dataTestId?: string | undefined;
}

/*
 * The box over a filtered list that says what it is filtered by - "Showing
 * monitors that match", a chip per filter, Edit Filters and Clear Filters -
 * so a narrowed list is never mistaken for the whole of it. Every table and
 * list shows it (FilterViewer), and so does a feed with an event type filter
 * (FeedFilterSummary): one box, so they look and work the same.
 */
const AppliedFilters: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const tx: (value: string) => string = (value: string): string => {
    return translateString(value) ?? value;
  };

  return (
    <div
      className="mt-4 mb-4 bg-gray-50 rounded-xl p-4 border border-gray-200"
      data-testid={props.dataTestId}
    >
      <div className="flex items-center justify-between mb-3">
        <div className="flex items-center gap-2 text-sm text-gray-700">
          {/*
           * Sized by its class: Icon applies a size prop only alongside a
           * className, so the funnel this heading always meant to show drew
           * at 0 x 0 while it was given a size alone.
           */}
          <Icon
            icon={IconProp.Filter}
            className="h-4 w-4 shrink-0"
            data-testid="applied-filters-icon"
          />
          <span className="font-semibold">{props.title}</span>
        </div>
      </div>

      <div className="flex flex-wrap gap-2">
        {props.chips.map(
          (chip: ReactElement | AppliedFilterChip, index: number) => {
            const isDescriptor: boolean = !React.isValidElement(chip);
            const chipContent: ReactElement = isDescriptor
              ? (chip as AppliedFilterChip).content
              : (chip as ReactElement);
            const onRemove: (() => void) | undefined = isDescriptor
              ? (chip as AppliedFilterChip).onRemove
              : undefined;
            const removeLabel: string =
              (isDescriptor && (chip as AppliedFilterChip).removeLabel) ||
              tx("Remove this filter");
            const chipKey: string | number =
              (isDescriptor && (chip as AppliedFilterChip).key) || index;

            return (
              <div
                key={chipKey}
                /*
                 * A chip too wide for the box - a long field name and its
                 * value, in German, on a phone - wraps inside itself instead
                 * of running out past the box's edge. A chip that fits stays
                 * on one line: the list moves it to a line of its own first.
                 * Its corners are a pill's on one line and a card's on more
                 * (rounded-2xl): an attribute filter's chips wrap inside it
                 * on a phone, and a rounded-full box of several lines drew
                 * an ellipse around them (#9136).
                 */
                data-testid="applied-filter-chip"
                className="inline-flex min-w-0 max-w-full items-center gap-1.5 rounded-2xl bg-white border border-gray-200 px-3 py-1 text-sm text-gray-700 shadow-sm break-words"
              >
                {chipContent}
                {onRemove && (
                  <button
                    type="button"
                    onClick={onRemove}
                    aria-label={removeLabel}
                    title={removeLabel}
                    data-testid="applied-filter-chip-remove"
                    className="-me-1 inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-gray-500 transition-colors hover:bg-gray-100 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:min-h-11 [@media(pointer:coarse)]:min-w-11"
                  >
                    <Icon icon={IconProp.Close} className="h-3 w-3" />
                  </button>
                )}
              </div>
            );
          },
        )}
      </div>

      <div className="flex -ml-3 mt-3 -mb-1">
        {/** Edit Filter Button */}
        <Button
          className="font-medium text-gray-900"
          icon={IconProp.Filter}
          onClick={props.onEditFilters}
          title={tx("Edit Filters")}
          isTitleTranslated={true}
          iconSize={SizeProp.Smaller}
          buttonStyle={ButtonStyleType.SECONDARY_LINK}
        />

        {/** Clear Filter Button */}
        <Button
          onClick={props.onClearFilters}
          className="font-medium text-gray-900"
          icon={IconProp.Close}
          title={tx("Clear Filters")}
          isTitleTranslated={true}
          buttonStyle={ButtonStyleType.SECONDARY_LINK}
        />
      </div>
    </div>
  );
};

export default AppliedFilters;
