import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  RefObject,
  useLayoutEffect,
} from "react";
import {
  FACET_FILTER_BAR_FOLDED_SELECTOR,
  FILTER_CHIP_ACTIVE_CLASSES,
  FILTER_CHIP_BOX_CLASSES,
  FILTER_CHIP_CLEAR_CLASSES,
  FILTER_CHIP_CLEAR_PLACE_CLASSES,
  FILTER_CHIP_INACTIVE_CLASSES,
  FILTER_CHIP_TRIGGER_CLASSES,
} from "./FilterChipStyles";

/*
 * The pill of a facet bar chip (FilterChipDropdown, FilterChipValueInput,
 * FilterChipDateRange): the chip's button, which opens its popover, and the
 * button that clears the chip, side by side.
 *
 * The clear control used to sit inside the chip's button, as a span acting
 * as a button. A screen reader reads a button's content as part of that
 * button, so the clear control was lost to it - it heard one button, "Status
 * · Open Clear Status filter" - and a control inside a control is invalid
 * HTML besides. Now the two are siblings in one pill, which looks and behaves
 * as before: the pill is drawn around both (FilterChipStyles), the clear
 * button sits where it always sat, Tab reaches the chip and then its clear
 * button, and Enter or Space on either does what a click does. The clear
 * button goes with the filter it clears: the focus of a key press on it stays
 * on the chip.
 */

export interface ComponentProps {
  // Draws the chip as an applied filter (indigo) rather than an empty one.
  isActive: boolean;
  isExpanded: boolean;
  // The chip's own button, which its popover hangs from (FilterChipPopover).
  buttonRef: RefObject<HTMLButtonElement>;
  onToggle: () => void;
  // What the chip says: its icon, label and value.
  children: ReactNode;
  // The clear button's name, "Clear Status filter". Shown with onClear.
  clearLabel?: string | undefined;
  onClear?: (() => void) | undefined;
}

const FilterChipButton: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const canClear: boolean = Boolean(props.onClear);
  const isSet: boolean = props.isActive || props.isExpanded;

  /*
   * A row folded on a phone takes a chip away with its last pick
   * (FacetFilterBar), and would take the focus with it: after the clear
   * button, an option picked again, or Escape out of a popover left empty.
   * "Filter", the row's first button, which opens the chips again, has the
   * focus then.
   */
  useLayoutEffect(() => {
    const chip: HTMLButtonElement | null = props.buttonRef.current;

    if (!isSet && chip && chip === document.activeElement) {
      chip
        .closest(FACET_FILTER_BAR_FOLDED_SELECTOR)
        ?.querySelector("button")
        ?.focus({ preventScroll: true });
    }
  }, [isSet]);

  return (
    <div
      data-testid="filter-chip"
      /*
       * Whether the chip holds a filter, or is open to be given one. On a
       * phone the bar folds away the chips that are neither (FacetFilterBar)
       * and keeps these in sight: a chip whose last pick is taken away stays
       * where its popover hangs from until that is closed.
       */
      data-filter-chip-set={isSet ? "true" : "false"}
      className={`${FILTER_CHIP_BOX_CLASSES} ${
        props.isActive
          ? FILTER_CHIP_ACTIVE_CLASSES
          : FILTER_CHIP_INACTIVE_CLASSES
      }`}
    >
      <button
        ref={props.buttonRef}
        type="button"
        onClick={props.onToggle}
        className={FILTER_CHIP_TRIGGER_CLASSES}
        aria-expanded={props.isExpanded}
        aria-haspopup="dialog"
      >
        {props.children}
        {canClear && (
          <span
            aria-hidden="true"
            data-testid="filter-chip-clear-place"
            className={FILTER_CHIP_CLEAR_PLACE_CLASSES}
          />
        )}
      </button>
      {canClear && (
        <button
          type="button"
          data-testid="filter-chip-clear"
          onClick={(event: React.MouseEvent) => {
            props.onClear?.();

            // Pressed with a key, which has no clicks to count.
            if (event.detail === 0) {
              props.buttonRef.current?.focus({ preventScroll: true });
            }
          }}
          className={FILTER_CHIP_CLEAR_CLASSES}
          aria-label={props.clearLabel}
        >
          <Icon icon={IconProp.Close} className="h-3 w-3" />
        </button>
      )}
    </div>
  );
};

export default FilterChipButton;
