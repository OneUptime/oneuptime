import Icon from "../Icon/Icon";
import IconProp from "../../../Types/Icon/IconProp";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import useTranslateValue from "../../Utils/Translation";

export type CollapsibleSectionVariant = "default" | "card" | "bordered";

/*
 * The frames of the framed variants, and the same frames for a section
 * that is flush on a phone (isFlushOnPhones): rules above and below it
 * there, no sides, no corners and no shadow, and from sm up the frame
 * above, class for class.
 */
export const COLLAPSIBLE_SECTION_CARD_FRAME_CLASS_NAME: string =
  "bg-white border border-gray-200 rounded-lg shadow-sm overflow-hidden";

export const COLLAPSIBLE_SECTION_CARD_FLUSH_ON_PHONES_FRAME_CLASS_NAME: string =
  "bg-white border-y border-gray-200 overflow-hidden sm:border sm:rounded-lg sm:shadow-sm";

export const COLLAPSIBLE_SECTION_BORDERED_FRAME_CLASS_NAME: string =
  "border border-gray-200 rounded-lg overflow-hidden";

export const COLLAPSIBLE_SECTION_BORDERED_FLUSH_ON_PHONES_FRAME_CLASS_NAME: string =
  "border-y border-gray-200 overflow-hidden sm:border sm:rounded-lg";

export interface ComponentProps {
  title: string;
  /*
   * Under the title while the section is open. It wraps: cut to one line, an
   * HTML widget's "The widget always runs isolated from the rest of
   * OneUptime." could not be read on a phone (issue #22194).
   */
  description?: string | ReactElement | undefined;
  /*
   * Under the title while the section is folded: what is inside, or what it
   * is set to, so the reader knows without opening it. It wraps rather than
   * being cut off, and the header's button is described by it.
   */
  collapsedDescription?: string | ReactElement | undefined;
  children: ReactElement;
  isCollapsed?: boolean | undefined;
  onToggle?: ((isCollapsed: boolean) => void) | undefined;
  badge?: string | ReactElement | undefined;
  rightElement?: ReactElement | undefined;
  className?: string | undefined;
  headerClassName?: string | undefined;
  variant?: CollapsibleSectionVariant | undefined;
  defaultCollapsed?: boolean | undefined;
  /*
   * A framed section (card, bordered) with no frame of its own on a phone,
   * only rules above and below: for a section that reaches out to the sides
   * of the box it is in there (negative margins in className), so its
   * header's band and its body are as wide as that box - a monitor
   * criteria's Filters, Actions and Settings, inside the criteria's box.
   * From sm up it is framed as ever.
   */
  isFlushOnPhones?: boolean | undefined;
}

const CollapsibleSection: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString, translateValue } = useTranslateValue();
  const [isCollapsed, setIsCollapsed] = useState<boolean>(
    props.defaultCollapsed ?? props.isCollapsed ?? false,
  );

  useEffect(() => {
    if (props.isCollapsed !== undefined) {
      setIsCollapsed(props.isCollapsed);
    }
  }, [props.isCollapsed]);

  const handleToggle: () => void = (): void => {
    const newCollapsedState: boolean = !isCollapsed;
    setIsCollapsed(newCollapsedState);
    if (props.onToggle) {
      props.onToggle(newCollapsedState);
    }
  };

  const variant: CollapsibleSectionVariant = props.variant || "default";

  // Associate the role="button" header with its visible title text (WCAG 4.1.2).
  const sectionId: string = React.useId();
  const collapsibleTitleId: string = `collapsible-title-${sectionId}`;
  const collapsibleBodyId: string = `collapsible-body-${sectionId}`;
  const collapsedDescriptionId: string = `collapsible-summary-${sectionId}`;
  const showCollapsedDescription: boolean = Boolean(
    props.collapsedDescription && isCollapsed,
  );

  const getContainerClassName: () => string = (): string => {
    const baseClassName: string = props.className || "";

    switch (variant) {
      case "card":
        return `${
          props.isFlushOnPhones
            ? COLLAPSIBLE_SECTION_CARD_FLUSH_ON_PHONES_FRAME_CLASS_NAME
            : COLLAPSIBLE_SECTION_CARD_FRAME_CLASS_NAME
        } ${baseClassName}`;
      case "bordered":
        return `${
          props.isFlushOnPhones
            ? COLLAPSIBLE_SECTION_BORDERED_FLUSH_ON_PHONES_FRAME_CLASS_NAME
            : COLLAPSIBLE_SECTION_BORDERED_FRAME_CLASS_NAME
        } ${baseClassName}`;
      default:
        return baseClassName;
    }
  };

  /*
   * A framed section's sides are 12px on a phone and 16px from sm up: it
   * sits in other boxes there, and each one's padding came off its fields'
   * width. Flush on a phone (isFlushOnPhones), its words start 12px in from
   * the sides of the box it reaches out to - where that box's own start.
   */
  const getHeaderClassName: () => string = (): string => {
    const baseHeaderClassName: string = props.headerClassName || "";

    switch (variant) {
      case "card":
        return `px-3 py-3 bg-gray-50 sm:px-4 ${baseHeaderClassName}`;
      case "bordered":
        return `px-3 py-3 bg-gray-50 sm:px-4 ${baseHeaderClassName}`;
      default:
        return `py-2 ${baseHeaderClassName}`;
    }
  };

  const getContentClassName: () => string = (): string => {
    switch (variant) {
      case "card":
        return "px-3 py-3 sm:px-4";
      case "bordered":
        return "px-3 py-3 sm:px-4";
      default:
        return "py-2";
    }
  };

  return (
    <div className={getContainerClassName()}>
      <div
        className={`flex items-center justify-between cursor-pointer select-none ${getHeaderClassName()}`}
        onClick={handleToggle}
        role="button"
        tabIndex={0}
        onKeyDown={(e: React.KeyboardEvent) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            handleToggle();
          }
        }}
        aria-expanded={!isCollapsed}
        aria-controls={collapsibleBodyId}
        aria-labelledby={collapsibleTitleId}
        aria-describedby={
          showCollapsedDescription ? collapsedDescriptionId : undefined
        }
      >
        <div className="flex items-center flex-1 min-w-0">
          <Icon
            icon={isCollapsed ? IconProp.ChevronRight : IconProp.ChevronDown}
            className="w-4 h-4 text-gray-500 mr-2 flex-shrink-0 transition-transform duration-200"
          />
          <div className="flex-1 min-w-0">
            {/*
             * The badge goes under the title when the two do not fit on one
             * line - on a phone, or with a long summary such as the monitor
             * criteria's "When no criteria match: Operational" - instead of
             * running off the edge of the header.
             */}
            <div
              className="flex flex-wrap items-center gap-x-2 gap-y-1"
              data-testid="collapsible-section-heading"
            >
              <span
                id={collapsibleTitleId}
                className="text-sm font-medium text-gray-900 truncate"
              >
                {translateString(props.title) ?? props.title}
              </span>
              {isCollapsed && props.badge && (
                <span className="max-w-full flex-shrink-0">
                  {typeof props.badge === "string" ? (
                    <span className="inline-flex items-center px-2 py-0.5 rounded text-xs font-medium bg-gray-100 text-gray-600">
                      {props.badge}
                    </span>
                  ) : (
                    props.badge
                  )}
                </span>
              )}
            </div>
            {props.description && !isCollapsed && (
              <p
                className="text-xs text-gray-500 mt-0.5 break-words"
                data-testid="collapsible-section-description"
              >
                {translateValue(props.description)}
              </p>
            )}
            {showCollapsedDescription && (
              <p
                id={collapsedDescriptionId}
                data-testid="collapsible-section-summary"
                className="text-sm text-gray-500 mt-0.5 break-words"
              >
                {translateValue(props.collapsedDescription)}
              </p>
            )}
          </div>
        </div>
        {props.rightElement && (
          <div
            className="ml-2 flex-shrink-0"
            onClick={(e: React.MouseEvent) => {
              e.stopPropagation();
            }}
          >
            {props.rightElement}
          </div>
        )}
      </div>

      {/*
       * The body stays mounted while collapsed, so the fields in it keep
       * their state. Folded, it is also `invisible` (visibility: hidden):
       * max-h-0 and opacity-0 alone stop the fields being SEEN, but they were
       * still tab stops and still read out, so a keyboard user filled in an
       * "Advanced Options" field they could not see. A transition follows
       * the property list of the state it goes to: folding transitions
       * visibility with the rest, so it turns invisible once the fold has
       * finished; opening leaves it out, so the fields are reachable at once.
       * `relative` keeps what is placed absolutely in it inside the fold, off
       * the page's own height (FoldedSection).
       *
       * Open, nothing caps its height (FoldedSection does the same): a cap of
       * 5,000 pixels cut the end of a tall section off - a long form, a guide,
       * a section of many criteria on a phone - with nothing to scroll to.
       */}
      <div
        id={collapsibleBodyId}
        className={`duration-200 ease-in-out overflow-hidden ${
          isCollapsed
            ? "relative max-h-0 opacity-0 invisible transition-all"
            : "opacity-100 transition-opacity"
        }`}
      >
        <div className={getContentClassName()}>{props.children}</div>
      </div>
    </div>
  );
};

export default CollapsibleSection;
