import LayeredPopover, {
  LayeredPopoverCloseReason,
} from "Common/UI/Components/Tooltip/LayeredPopover";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  RefObject,
} from "react";
import { FILTER_CHIP_POPOVER_CLASSES } from "./FilterChipStyles";

/*
 * What a filter chip opens (FilterChipDropdown, FilterChipDateRange,
 * FilterChipValueInput): how the values are compared and, under it, what to
 * pick or type.
 *
 * Drawn on the layer every menu is drawn on (LayeredPopover), under the
 * chip's start edge, or above it where the window has no room under it. It
 * closes on a press beside it, on Escape, and as Tab leaves it, with the
 * focus back on the chip. It was drawn in place and closed on a press alone,
 * so whoever opened a filter with the keyboard needed a mouse to leave it
 * (#22133).
 */

const GAP_UNDER_THE_CHIP_PX: number = 8;

/*
 * The page's own margin on a phone. Labels beside Owner starts 207px into a
 * 390px screen, and its popover ran past the screen's edge: the whole page
 * scrolled sideways, half of the search box out of sight.
 */
export const FILTER_CHIP_POPOVER_SCREEN_MARGIN_PX: number = 16;

export interface ComponentProps {
  // The chip's button: it hangs from it, and gives the focus back to it.
  chipRef: RefObject<HTMLButtonElement>;
  // The filter's name, in English: what a screen reader calls the popover.
  label: string;
  widthClassName: string;
  onClose: (reason: LayeredPopoverCloseReason) => void;
  children: ReactNode;
}

const FilterChipPopover: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <LayeredPopover
      anchorRef={props.chipRef}
      gap={GAP_UNDER_THE_CHIP_PX}
      windowPaddingPx={FILTER_CHIP_POPOVER_SCREEN_MARGIN_PX}
      onClose={props.onClose}
    >
      <div
        className={`${FILTER_CHIP_POPOVER_CLASSES} ${props.widthClassName}`}
        role="dialog"
        aria-label={translator.translateText(props.label)}
      >
        {props.children}
      </div>
    </LayeredPopover>
  );
};

export default FilterChipPopover;
