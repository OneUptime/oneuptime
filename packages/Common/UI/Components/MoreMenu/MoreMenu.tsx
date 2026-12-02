import React, {
  forwardRef,
  ReactElement,
  useCallback,
  useEffect,
  useId,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import IconProp from "../../../Types/Icon/IconProp";
import useComponentOutsideClick from "../../Types/UseComponentOutsideClick";
import { consumePressForAnchoredPopup } from "../../Types/LayeredDismissal";
import Icon from "../Icon/Icon";
import Button, { ComponentProps as ButtonProps } from "../Button/Button";
import { getMoreMenuBareTriggerClassName } from "./MoreMenuTriggerStyle";
import DROPDOWN_MENU_Z_INDEX from "../Dropdown/DropdownMenuZIndex";
import LayeredPopover from "../Tooltip/LayeredPopover";
import useTranslateValue from "../../Utils/Translation";

export interface ComponentProps {
  children: Array<ReactElement>;
  elementToBeShownInsteadOfButton?: ReactElement | undefined;
  /*
   * Classes applied to the custom-trigger wrapper (the focusable element that
   * opens the menu). Lets callers style a custom trigger — e.g. to match a
   * button group — while keeping the menu's keyboard/ARIA behavior.
   */
  triggerClassName?: string | undefined;
  menuIcon?: IconProp | undefined;
  showChevron?: boolean | undefined;
  text?: string | undefined;
  /*
   * The trigger's accessible name, separately from `text`. The default trigger
   * renders `text` as a visible label beside the icon, so an icon-only overflow
   * menu has to pass `text=""` — which would otherwise leave every one of them
   * called "More options" and tell a screen reader user nothing about which
   * thing the menu belongs to.
   */
  ariaLabel?: string | undefined;
  /*
   * The aria label is in the reader's words already: a sentence the page
   * builds around a value, or a front end's own keyed text. Said as given,
   * never looked up again (#7790). Left unset, it is English, looked up here.
   */
  isAriaLabelTranslated?: boolean | undefined;
  dataTestId?: string | undefined;
  isDisabled?: boolean | undefined;
  /*
   * Open the menu upwards, for a trigger that sits at the bottom of its
   * surface. The menu is absolutely positioned and has no flipping logic,
   * so a downward menu under a trigger a dozen pixels from the bottom of a
   * clipped container (the session replay transport inside a fullscreen
   * player) is drawn outside it and cannot be reached at all. Callers that
   * know they are at the bottom say so; everything else keeps opening down.
   */
  isOpeningUpwards?: boolean | undefined;
  /*
   * Render the open menu into document.body, `fixed` against its trigger,
   * instead of absolutely inside the trigger's wrapper. For triggers that live
   * inside a clipping container - a table row sits in an `overflow-x-auto`
   * scroller, so an absolute menu under its last row is cut off or scrolls the
   * table instead of showing. Placement follows the other portalled popups:
   * below the trigger and right-aligned to it, flipped above when there is not
   * room below, clamped to the viewport.
   */
  isMenuPortaled?: boolean | undefined;
  /*
   * Line the menu's left edge up with the trigger's, instead of right edge to
   * right edge. Right suits the ⋯ menus at the end of a row or a card, and
   * stays the default. Left suits a trigger at the start of a line - a pill
   * that names a value and opens the choices for it - whose right-aligned
   * menu would hang out past the left of the table it sits in. Without room
   * to the right, the menu falls back to hanging leftwards, and either way it
   * is kept inside the viewport.
   */
  isMenuLeftAligned?: boolean | undefined;
  /*
   * A wider menu (WIDE_MENU_WIDTH) for items whose names are long - a kind
   * of log, a product - so each keeps one line instead of wrapping in the
   * 14rem every other menu has. Still kept inside the viewport on a phone.
   */
  isMenuWide?: boolean | undefined;
  /*
   * Open as it is first drawn, at its trigger: a menu that was open when
   * what holds it was drawn again - a table's row, as the table changes how
   * it fits (RowActionsStore) - opens again where its trigger is now.
   */
  isInitiallyOpen?: boolean | undefined;
  /*
   * Told when the menu opens or closes: not as it is first drawn, nor as it
   * is taken away, which close nothing for what holds it (RowActions).
   */
  onOpenChange?: ((isOpen: boolean) => void) | undefined;
}

/*
 * Every role a menu's items can have: an action (menuitem), and one choice of
 * several (menuitemradio, a feed's sort order) or an on/off item
 * (menuitemcheckbox). All three take part in the roving focus and close the
 * menu when picked; leaving the last two out would also have the promotion
 * in getMenuItems rewrite a choice's role to plain menuitem.
 */
export const MENU_ITEM_SELECTOR: string =
  '[role="menuitem"], [role="menuitemradio"], [role="menuitemcheckbox"]';

// Matches the mt-2 / mb-2 gap the in-place menu keeps from its trigger.
const PORTALED_MENU_GAP_PX: number = 8;
const PORTALED_MENU_VIEWPORT_PADDING_PX: number = 8;
// w-56, for a measurement that finds no width at all (no layout: jsdom).
const PORTALED_MENU_FALLBACK_WIDTH_PX: number = 224;

/*
 * The portalled menu's width, w-56's, set on the element itself. Its first
 * measurement places it, and the Tailwind runtime the dashboards load writes
 * the rule for a class the page has not used yet only after that: a menu
 * measured without it took the width of its widest content - a locked
 * item's reason, read to screen readers from a span its sr-only rule had
 * not hidden yet, is a whole sentence - found no room to hang left of its
 * trigger, opened at the left edge of the screen, and jumped back under its
 * trigger a frame later. A tooltip shown in that frame stayed at the left.
 */
export const PORTALED_MENU_WIDTH: string = "14rem";

/*
 * A wide menu's width (isMenuWide), on the element itself for the same
 * reason, in-place or portalled: room for a label of about 38 characters
 * beside its icon on one line ("Azure Key Vault, Storage and SQL logs",
 * which 20rem broke in two, as 14rem breaks "Azure activity and Entra ID
 * logs"), and still inside a 390px phone's screen.
 */
export const WIDE_MENU_WIDTH: string = "21rem";
// WIDE_MENU_WIDTH in pixels, for a measurement that finds no width at all.
const WIDE_MENU_FALLBACK_WIDTH_PX: number = 336;
// A wide menu never runs past the viewport's edges on a narrow phone.
export const WIDE_MENU_MAX_WIDTH: string = "calc(100vw - 1rem)";

/*
 * Exactly one of left / right is set, and exactly one of top / bottom. Right
 * is the usual anchor: it lines the menu's right edge up with the trigger's
 * whatever width the menu turns out to have.
 */
interface PortaledMenuPosition {
  top: number | undefined;
  bottom: number | undefined;
  left: number | undefined;
  right: number | undefined;
  isAbove: boolean;
}

/*
 * A fullscreen element hides everything outside it, so a menu opened from
 * inside one has to be portalled into it rather than into the body.
 */
const getMenuPortalTarget: () => HTMLElement | null =
  (): HTMLElement | null => {
    if (typeof document === "undefined") {
      return null;
    }

    const fullscreenElement: Element | null = document.fullscreenElement;

    return fullscreenElement instanceof HTMLElement
      ? fullscreenElement
      : document.body;
  };

const isMenuItemDisabled: (item: HTMLElement) => boolean = (
  item: HTMLElement,
): boolean => {
  return (
    item.getAttribute("aria-disabled") === "true" ||
    (item instanceof HTMLButtonElement && item.disabled)
  );
};

const MoreMenu: React.ForwardRefExoticComponent<
  ComponentProps & React.RefAttributes<unknown>
> = forwardRef(
  (props: ComponentProps, componentRef: React.ForwardedRef<unknown>) => {
    const { translateString } = useTranslateValue();
    const text: string | undefined = translateString(props.text);
    const ariaLabel: string | undefined = props.isAriaLabelTranslated
      ? props.ariaLabel
      : translateString(props.ariaLabel);
    const moreOptionsLabel: string =
      translateString("More options") || "More options";
    const uniqueId: string = useId();
    const menuId: string = `menu-${uniqueId}`;
    const buttonId: string = `menu-button-${uniqueId}`;
    const customTrigger: ReactElement | undefined =
      props.elementToBeShownInsteadOfButton;
    const isNativeButtonTrigger: boolean = Boolean(
      customTrigger && customTrigger.type === "button",
    );
    /*
     * The shared Button as the trigger - an empty paging ladder's primary
     * "Add a way to reach you" - drawn by Button, with the menu's id, aria
     * and click handed to it, as a native <button> trigger is. It used to
     * have to be a <button> drawn by hand in the Button's colours (#9195).
     */
    const isSharedButtonTrigger: boolean = Boolean(
      customTrigger && customTrigger.type === Button,
    );
    const isButtonTrigger: boolean =
      isNativeButtonTrigger || isSharedButtonTrigger;
    const {
      ref: outsideClickRef,
      isComponentVisible,
      setIsComponentVisible,
    } = useComponentOutsideClick(Boolean(props.isInitiallyOpen));
    const menuElementRef: React.MutableRefObject<HTMLDivElement | null> =
      useRef<HTMLDivElement | null>(null);
    const triggerAnchorRef: React.MutableRefObject<HTMLElement | null> =
      useRef<HTMLElement | null>(null);
    const [focusedIndex, setFocusedIndex] = useState<number>(-1);
    const isMenuPortaled: boolean = Boolean(props.isMenuPortaled);
    const [portaledMenuPosition, setPortaledMenuPosition] =
      useState<PortaledMenuPosition | null>(null);

    const setMenuRef: (node: HTMLDivElement | null) => void = useCallback(
      (node: HTMLDivElement | null): void => {
        menuElementRef.current = node;
        /*
         * When rendered via LayeredPopover (!isMenuPortaled), LayeredPopover
         * owns outside-click dismissal (and ignores clicks on the trigger so
         * toggling works cleanly). Keep outsideClickRef active only for the
         * fixed-portal mode.
         */
        outsideClickRef.current = isMenuPortaled ? node : null;
      },
      [isMenuPortaled, outsideClickRef],
    );

    const syncTriggerAnchorRef: (node: HTMLDivElement | null) => void =
      useCallback(
        (node: HTMLDivElement | null): void => {
          if (!node) {
            triggerAnchorRef.current = null;
            return;
          }

          const byId: HTMLElement | null = node.querySelector<HTMLElement>(
            `[id="${buttonId}"]`,
          );
          triggerAnchorRef.current =
            byId || (node.firstElementChild as HTMLElement | null) || node;
        },
        [buttonId],
      );

    /*
     * Menu sections and dividers are valid top-level children, so the list of
     * keyboard targets cannot be derived from props.children. Read the actual
     * rendered menuitem descendants instead; this also supports arbitrarily
     * nested sections while skipping non-action content.
     */
    const getMenuItems: () => Array<HTMLElement> =
      useCallback((): Array<HTMLElement> => {
        const menuElement: HTMLElement | null = menuElementRef.current;

        if (!menuElement) {
          return [];
        }

        /*
         * Some established callers pass their own button as a menu child
         * (usually wrapped for spacing) instead of MoreMenuItem. Promote that
         * existing interactive element to a menuitem so it remains reachable
         * by roving focus and participates in delegated dismissal. Explicit
         * menuitems and anything nested inside one are left untouched.
         */
        Array.from(
          menuElement.querySelectorAll<HTMLElement>(
            'button, a[href], [role="button"]',
          ),
        ).forEach((item: HTMLElement) => {
          if (!item.closest(MENU_ITEM_SELECTOR)) {
            item.setAttribute("role", "menuitem");
          }
        });

        return Array.from(
          menuElement.querySelectorAll<HTMLElement>(MENU_ITEM_SELECTOR),
        ).filter((item: HTMLElement) => {
          /*
           * A locked item that explains itself (MoreMenuItem with a tooltip)
           * stays in the roving focus so its reason can be reached from the
           * keyboard; activating it is still refused below.
           */
          return (
            !isMenuItemDisabled(item) ||
            item.getAttribute("data-focusable-when-disabled") === "true"
          );
        });
      }, []);

    useImperativeHandle(componentRef, () => {
      return {
        closeDropdown() {
          setIsComponentVisible(false);
        },
        openDropdown() {
          setIsComponentVisible(true);
        },
        flipDropdown() {
          setIsComponentVisible(!isDropdownVisible);
        },
      };
    });

    const [isDropdownVisible, setDropdownVisible] = useState<boolean>(
      Boolean(props.isInitiallyOpen),
    );

    /*
     * The menu is mounted in its closed state (faded, slightly shrunk towards
     * origin-top-right) and flipped open one frame later so the browser has
     * something to transition from — the same pattern Modal uses. A menu
     * open as it is first drawn was open already: it is where it was, with
     * nothing to grow from.
     */
    const [hasMenuEntered, setHasMenuEntered] = useState<boolean>(
      Boolean(props.isInitiallyOpen),
    );

    useEffect(() => {
      setDropdownVisible(isComponentVisible);
      if (isComponentVisible) {
        setFocusedIndex(0);
      } else {
        setFocusedIndex(-1);
      }
    }, [isComponentVisible]);

    /*
     * Whether the menu is open, as its holder was last told
     * (onOpenChange): a change, never how it was first drawn.
     */
    const onOpenChangeRef: React.MutableRefObject<
      ((isOpen: boolean) => void) | undefined
    > = useRef<((isOpen: boolean) => void) | undefined>(props.onOpenChange);
    onOpenChangeRef.current = props.onOpenChange;
    const toldIsOpenRef: React.MutableRefObject<boolean> =
      useRef<boolean>(isComponentVisible);

    useEffect(() => {
      if (toldIsOpenRef.current === isComponentVisible) {
        return;
      }

      toldIsOpenRef.current = isComponentVisible;
      onOpenChangeRef.current?.(isComponentVisible);
    }, [isComponentVisible]);

    useEffect(() => {
      if (!isComponentVisible) {
        setHasMenuEntered(false);
        return undefined;
      }

      const open: () => void = (): void => {
        setHasMenuEntered(true);
      };

      const frame: number = requestAnimationFrame(open);

      /*
       * A hidden or throttled tab never runs an animation frame; the timer
       * skips the transition rather than leaving the menu at zero opacity.
       */
      const fallbackTimer: ReturnType<typeof setTimeout> = setTimeout(open, 80);

      return () => {
        cancelAnimationFrame(frame);
        clearTimeout(fallbackTimer);
      };
    }, [isComponentVisible]);

    useEffect(() => {
      if (props.isDisabled && isComponentVisible) {
        setIsComponentVisible(false);
      }
    }, [props.isDisabled, isComponentVisible, setIsComponentVisible]);

    const updatePortaledMenuPosition: () => void = useCallback((): void => {
      if (typeof window === "undefined") {
        return;
      }

      const trigger: HTMLElement | null = document.getElementById(buttonId);

      if (!trigger) {
        return;
      }

      const menuElement: HTMLElement | null = menuElementRef.current;
      const triggerRect: DOMRect = trigger.getBoundingClientRect();
      const menuWidth: number =
        menuElement?.offsetWidth ||
        (props.isMenuWide
          ? WIDE_MENU_FALLBACK_WIDTH_PX
          : PORTALED_MENU_FALLBACK_WIDTH_PX);
      const menuHeight: number = menuElement?.offsetHeight || 0;

      /*
       * `right` on a fixed element is measured from the edge of the layout
       * viewport, which stops short of a classic vertical scrollbar - so the
       * width that matters is clientWidth, not innerWidth.
       */
      const viewportWidth: number =
        document.documentElement.clientWidth || window.innerWidth;
      // The same holds for `bottom` and a classic horizontal scrollbar.
      const viewportHeight: number =
        document.documentElement.clientHeight || window.innerHeight;

      /*
       * Right edge to right edge, like the in-place menu's `right-0`, and
       * anchored by that right edge rather than by a left computed from the
       * menu's width. The width is not settled at first measurement: the
       * Tailwind runtime the dashboards load generates the rule for a class
       * the page has not used yet a moment AFTER the element carrying it
       * mounts, so the first width read is the unstyled one. A left-anchored
       * menu then grew rightwards off the screen; a right-anchored one just
       * grows leftwards into place.
       */
      const isOverflowingLeft: boolean =
        triggerRect.right - menuWidth < PORTALED_MENU_VIEWPORT_PADDING_PX;

      /*
       * Left edge to left edge instead (isMenuLeftAligned), while the menu
       * fits to the right of the trigger. Reading the width for that is safe
       * now: it is set on the element itself (PORTALED_MENU_WIDTH), not left
       * to a class the Tailwind runtime might not have written yet.
       */
      const isLeftAligned: boolean =
        Boolean(props.isMenuLeftAligned) &&
        triggerRect.left + menuWidth <=
          viewportWidth - PORTALED_MENU_VIEWPORT_PADDING_PX;

      const right: number | undefined =
        isLeftAligned || isOverflowingLeft
          ? undefined
          : Math.max(
              viewportWidth - triggerRect.right,
              PORTALED_MENU_VIEWPORT_PADDING_PX,
            );
      /*
       * Without room to hang leftwards - a trigger near the left edge, as on
       * the mobile cards - the menu hangs rightwards from the trigger's own
       * left edge instead, still kept inside the viewport.
       */
      const left: number | undefined = isLeftAligned
        ? Math.max(triggerRect.left, PORTALED_MENU_VIEWPORT_PADDING_PX)
        : isOverflowingLeft
          ? Math.max(
              Math.min(
                triggerRect.left,
                viewportWidth - PORTALED_MENU_VIEWPORT_PADDING_PX - menuWidth,
              ),
              PORTALED_MENU_VIEWPORT_PADDING_PX,
            )
          : undefined;

      const spaceBelow: number =
        viewportHeight -
        triggerRect.bottom -
        PORTALED_MENU_GAP_PX -
        PORTALED_MENU_VIEWPORT_PADDING_PX;
      const spaceAbove: number =
        triggerRect.top -
        PORTALED_MENU_GAP_PX -
        PORTALED_MENU_VIEWPORT_PADDING_PX;
      const isAbove: boolean = props.isOpeningUpwards
        ? spaceAbove >= menuHeight || spaceAbove > spaceBelow
        : menuHeight > spaceBelow && spaceAbove > spaceBelow;

      setPortaledMenuPosition({
        top: isAbove ? undefined : triggerRect.bottom + PORTALED_MENU_GAP_PX,
        bottom: isAbove
          ? viewportHeight - triggerRect.top + PORTALED_MENU_GAP_PX
          : undefined,
        left,
        right,
        isAbove,
      });
    }, [
      buttonId,
      props.isOpeningUpwards,
      props.isMenuLeftAligned,
      props.isMenuWide,
    ]);

    /*
     * Measured before paint, so the menu never flashes at the corner of the
     * viewport; until then it is mounted `visibility: hidden`. Repositioned on
     * every scroll (captured, because the table's own scroller does not bubble
     * one to window) so it stays attached to its trigger.
     */
    useLayoutEffect(() => {
      if (!isMenuPortaled || !isComponentVisible) {
        setPortaledMenuPosition(null);
        return undefined;
      }

      let animationFrame: number | null = null;

      const schedulePositionUpdate: () => void = (): void => {
        if (animationFrame !== null) {
          return;
        }

        animationFrame = window.requestAnimationFrame((): void => {
          animationFrame = null;
          updatePortaledMenuPosition();
        });
      };

      updatePortaledMenuPosition();

      window.addEventListener("resize", schedulePositionUpdate);
      document.addEventListener("scroll", schedulePositionUpdate, true);

      /*
       * The menu's own size decides whether it fits below its trigger, and
       * that size can change after it opens - its styles arriving late (see
       * updatePortaledMenuPosition), or its items changing. Place it again
       * whenever it does.
       */
      const menuElement: HTMLElement | null = menuElementRef.current;
      const resizeObserver: ResizeObserver | null =
        menuElement && typeof ResizeObserver !== "undefined"
          ? new ResizeObserver(schedulePositionUpdate)
          : null;

      if (menuElement && resizeObserver) {
        resizeObserver.observe(menuElement);
      }

      return () => {
        window.removeEventListener("resize", schedulePositionUpdate);
        document.removeEventListener("scroll", schedulePositionUpdate, true);
        resizeObserver?.disconnect();
        if (animationFrame !== null) {
          window.cancelAnimationFrame(animationFrame);
        }
      };
    }, [isMenuPortaled, isComponentVisible, updatePortaledMenuPosition]);

    /*
     * A portalled menu is not inside the Modal it was opened from, so a press
     * outside it could also read as a press on that Modal's backdrop. The press
     * is spent on closing the menu; claim it so the dialog behind survives.
     */
    useEffect(() => {
      if (!isMenuPortaled || !isComponentVisible) {
        return undefined;
      }

      const handlePointerDown: (event: MouseEvent) => void = (
        event: MouseEvent,
      ): void => {
        const target: EventTarget | null = event.target;

        if (!(target instanceof Node)) {
          return;
        }

        const menuElement: HTMLElement | null = menuElementRef.current;

        if (
          menuElement?.contains(target) ||
          document.getElementById(buttonId)?.contains(target)
        ) {
          return;
        }

        consumePressForAnchoredPopup(event);
      };

      document.addEventListener("mousedown", handlePointerDown, true);

      return () => {
        document.removeEventListener("mousedown", handlePointerDown, true);
      };
    }, [buttonId, isMenuPortaled, isComponentVisible]);

    /*
     * A portalled menu is `visibility: hidden` until it has been measured, and
     * a hidden element refuses focus - so the first item is focused once the
     * menu has a position, not merely once it is open.
     */
    const isMenuPlaced: boolean =
      !isMenuPortaled || portaledMenuPosition !== null;

    useEffect(() => {
      const menuItems: Array<HTMLElement> = getMenuItems();

      menuItems.forEach((item: HTMLElement, index: number) => {
        item.tabIndex = index === focusedIndex ? 0 : -1;
      });

      if (!isMenuPlaced) {
        return;
      }

      if (focusedIndex >= 0 && menuItems.length > 0) {
        const safeFocusedIndex: number = Math.min(
          focusedIndex,
          menuItems.length - 1,
        );

        if (safeFocusedIndex !== focusedIndex) {
          setFocusedIndex(safeFocusedIndex);
        } else {
          menuItems[safeFocusedIndex]?.focus();
        }
      }
    }, [
      focusedIndex,
      getMenuItems,
      isComponentVisible,
      isMenuPlaced,
      props.children,
    ]);

    const restoreFocusToTrigger: () => void = useCallback((): void => {
      /*
       * Return focus after item selection (WAI-ARIA menu-button pattern).
       * Deferred to the next frame so the menu has unmounted, and only reclaimed
       * if focus fell back to <body> — so we never steal focus that the activated
       * item intentionally moved elsewhere (e.g. into a dialog it opened). Escape
       * has a separate unconditional path below; outside-click dismissal leaves
       * focus where the user clicked.
       */
      requestAnimationFrame(() => {
        const activeElement: Element | null = document.activeElement;
        if (!activeElement || activeElement === document.body) {
          document.getElementById(buttonId)?.focus();
        }
      });
    }, [buttonId]);

    const focusTrigger: () => void = useCallback((): void => {
      document.getElementById(buttonId)?.focus();
    }, [buttonId]);

    const handleKeyDown: (event: React.KeyboardEvent) => void = useCallback(
      (event: React.KeyboardEvent): void => {
        if (!isComponentVisible) {
          return;
        }

        if (event.key === "Escape") {
          event.preventDefault();
          setIsComponentVisible(false);
          /*
           * Escape always returns focus to the menu button. Do this immediately:
           * a deferred callback can run before React unmounts the focused menu
           * item and incorrectly decide that focus should be left alone.
           */
          focusTrigger();
          return;
        }

        if (event.key === "Tab") {
          setIsComponentVisible(false);

          /*
           * Both the tooltip layer (LayeredPopover) and fixed-portal mode draw
           * the menu at the end of the body, so hand focus back to the trigger
           * first and let the browser's Tab move on from there.
           */
          focusTrigger();
          return;
        }

        const menuItems: Array<HTMLElement> = getMenuItems();
        const itemCount: number = menuItems.length;

        if (itemCount === 0) {
          return;
        }

        const activeElement: Element | null = document.activeElement;
        const activeIndex: number = menuItems.findIndex((item: HTMLElement) => {
          return item === activeElement || item.contains(activeElement);
        });
        const currentIndex: number =
          activeIndex >= 0
            ? activeIndex
            : focusedIndex >= 0 && focusedIndex < itemCount
              ? focusedIndex
              : 0;
        const moveFocusToItem: (index: number) => void = (
          index: number,
        ): void => {
          setFocusedIndex(index);
          /*
           * Move DOM focus in the same keyboard event as well as recording the
           * roving index. React may batch consecutive keyboard events, so the
           * next Enter/Space must target the newly selected item immediately.
           */
          menuItems[index]?.focus();
        };

        switch (event.key) {
          case "ArrowDown":
            event.preventDefault();
            moveFocusToItem((currentIndex + 1) % itemCount);
            break;
          case "ArrowUp":
            event.preventDefault();
            moveFocusToItem((currentIndex - 1 + itemCount) % itemCount);
            break;
          case "Home":
            event.preventDefault();
            moveFocusToItem(0);
            break;
          case "End":
            event.preventDefault();
            moveFocusToItem(itemCount - 1);
            break;
          case "Enter":
          case " ": {
            const eventTarget: EventTarget = event.target;
            const menuItem: HTMLElement | undefined = menuItems.find(
              (item: HTMLElement) => {
                return (
                  eventTarget instanceof Node &&
                  (item === eventTarget || item.contains(eventTarget))
                );
              },
            );

            if (menuItem) {
              /*
               * Prevent the native button activation from adding a second
               * click, then use the exact focused item as the activation
               * target. Its own handler runs once and the delegated menu click
               * below closes the menu.
               */
              event.preventDefault();
              menuItem.click();
            }
            break;
          }
        }
      },
      [
        focusedIndex,
        focusTrigger,
        getMenuItems,
        isComponentVisible,
        setIsComponentVisible,
      ],
    );

    const handleMenuClick: (event: React.MouseEvent<HTMLDivElement>) => void = (
      event: React.MouseEvent<HTMLDivElement>,
    ): void => {
      const eventTarget: EventTarget = event.target;

      if (!(eventTarget instanceof Element)) {
        return;
      }

      const menuItem: Element | null = eventTarget.closest(MENU_ITEM_SELECTOR);

      if (
        menuItem instanceof HTMLElement &&
        event.currentTarget.contains(menuItem) &&
        !isMenuItemDisabled(menuItem) &&
        isComponentVisible
      ) {
        setIsComponentVisible(false);
        restoreFocusToTrigger();
      }
    };

    /*
     * Hand focus back to the trigger BEFORE the chosen item's own handler runs.
     * Most items open a dialog (Edit, Delete, Show ID), and Modal remembers
     * whatever held focus when it first rendered so it can return focus there
     * on close. Left alone, that is the menu item - which the same update
     * unmounts - so closing the dialog dropped focus to <body>. With the
     * trigger focused first, the dialog remembers the trigger instead; an item
     * that moves focus somewhere itself still wins, because it runs after.
     */
    const handleMenuClickCapture: (
      event: React.MouseEvent<HTMLDivElement>,
    ) => void = (event: React.MouseEvent<HTMLDivElement>): void => {
      const eventTarget: EventTarget = event.target;

      if (!(eventTarget instanceof Element)) {
        return;
      }

      const menuItem: Element | null = eventTarget.closest(MENU_ITEM_SELECTOR);

      if (
        menuItem instanceof HTMLElement &&
        event.currentTarget.contains(menuItem) &&
        !isMenuItemDisabled(menuItem) &&
        isComponentVisible
      ) {
        focusTrigger();
      }
    };

    const getNativeButtonTrigger: () => ReactElement | null =
      (): ReactElement | null => {
        if (!customTrigger || !isNativeButtonTrigger) {
          return null;
        }

        const trigger: ReactElement<
          React.ButtonHTMLAttributes<HTMLButtonElement>
        > = customTrigger as ReactElement<
          React.ButtonHTMLAttributes<HTMLButtonElement>
        >;
        const isTriggerDisabled: boolean = Boolean(
          props.isDisabled || trigger.props.disabled,
        );

        return React.cloneElement(trigger, {
          id: buttonId,
          type: trigger.props.type || "button",
          className: [trigger.props.className, props.triggerClassName]
            .filter(Boolean)
            .join(" "),
          disabled: isTriggerDisabled,
          "aria-disabled": isTriggerDisabled,
          "aria-label":
            trigger.props["aria-label"] ||
            ariaLabel ||
            text ||
            moreOptionsLabel,
          "aria-haspopup": "menu",
          "aria-expanded": isComponentVisible,
          "aria-controls": isComponentVisible ? menuId : undefined,
          onClick: (event: React.MouseEvent<HTMLButtonElement>): void => {
            trigger.props.onClick?.(event);

            if (!event.defaultPrevented && !isTriggerDisabled) {
              setIsComponentVisible(!isDropdownVisible);
            }
          },
        });
      };

    const getSharedButtonTrigger: () => ReactElement | null =
      (): ReactElement | null => {
        if (!customTrigger || !isSharedButtonTrigger) {
          return null;
        }

        const trigger: ReactElement<ButtonProps> =
          customTrigger as ReactElement<ButtonProps>;
        const isTriggerDisabled: boolean = Boolean(
          props.isDisabled || trigger.props.disabled,
        );

        return React.cloneElement(trigger, {
          id: buttonId,
          disabled: isTriggerDisabled,
          className: [trigger.props.className, props.triggerClassName]
            .filter(Boolean)
            .join(" "),
          ariaLabel: trigger.props.ariaLabel || ariaLabel || undefined,
          isAriaLabelTranslated: trigger.props.ariaLabel
            ? trigger.props.isAriaLabelTranslated
            : true,
          ariaHaspopup: "menu",
          ariaExpanded: isComponentVisible,
          ariaControls: isComponentVisible ? menuId : undefined,
          onClick: (): void => {
            trigger.props.onClick?.();

            if (!isTriggerDisabled) {
              setIsComponentVisible(!isDropdownVisible);
            }
          },
        });
      };

    const isMenuAbove: boolean = isMenuPortaled
      ? Boolean(portaledMenuPosition?.isAbove)
      : Boolean(props.isOpeningUpwards);

    const menuPortalTarget: HTMLElement | null = isMenuPortaled
      ? getMenuPortalTarget()
      : null;

    /*
     * The corner the menu grows from as it opens: the one at its trigger. Only
     * a left-aligned menu that really is anchored by its left edge grows from
     * the left; every other menu keeps the right, as it always has.
     */
    const isMenuGrowingFromLeft: boolean = Boolean(
      props.isMenuLeftAligned &&
        (!isMenuPortaled || portaledMenuPosition?.right === undefined),
    );

    const menu: ReactElement = (
      <div
        ref={setMenuRef}
        id={menuId}
        data-ou-own-entrance="true"
        /*
         * Once settled the menu carries no transform class at all: a
         * lingering scale would make it the containing block for any
         * position:fixed descendant (the Modal invariant). Placed by
         * LayeredPopover on the shared tooltip layer by default, or by the
         * fixed-portal geometry below when isMenuPortaled is set.
         */
        className={`w-56 max-w-[calc(100vw-1rem)] rounded-lg bg-white text-start shadow-xl ring-1 ring-gray-200 focus:outline-none py-1 transition duration-150 ease-out motion-reduce:transition-none ${
          isMenuAbove
            ? isMenuGrowingFromLeft
              ? "origin-bottom-left"
              : "origin-bottom-right"
            : isMenuGrowingFromLeft
              ? "origin-top-left"
              : "origin-top-right"
        } ${hasMenuEntered ? "opacity-100" : "opacity-0 scale-95"}`}
        style={
          isMenuPortaled
            ? {
                position: "fixed",
                width: props.isMenuWide ? WIDE_MENU_WIDTH : PORTALED_MENU_WIDTH,
                ...(props.isMenuWide ? { maxWidth: WIDE_MENU_MAX_WIDTH } : {}),
                top: portaledMenuPosition?.top,
                bottom: portaledMenuPosition?.bottom,
                left: portaledMenuPosition ? portaledMenuPosition.left : 0,
                right: portaledMenuPosition?.right,
                zIndex: DROPDOWN_MENU_Z_INDEX,
                visibility: portaledMenuPosition ? "visible" : "hidden",
              }
            : props.isMenuWide
              ? // Over the w-56 class: the width is set on the element itself.
                { width: WIDE_MENU_WIDTH, maxWidth: WIDE_MENU_MAX_WIDTH }
              : undefined
        }
        role="menu"
        aria-orientation="vertical"
        aria-labelledby={buttonId}
        onClickCapture={handleMenuClickCapture}
        onClick={handleMenuClick}
      >
        {props.children.map((child: ReactElement, index: number) => {
          return (
            <React.Fragment key={child.key || index}>{child}</React.Fragment>
          );
        })}
      </div>
    );

    return (
      <div
        ref={syncTriggerAnchorRef}
        className="relative inline-block text-left"
        onKeyDown={handleKeyDown}
      >
        {/*
         * Its own trigger is a bare ⋯ (MoreMenuTriggerStyle), as a row's
         * is, with its words beside the icon when it has some. It was an
         * outline Button, whose style drew nothing until that style got a
         * border: these menus sit in rows and toolbars of bare icons, and a
         * card header draws its bordered ⋯ itself (CardMoreMenu).
         */}
        {!props.elementToBeShownInsteadOfButton && (
          <button
            id={buttonId}
            type="button"
            className={getMoreMenuBareTriggerClassName(
              Boolean(text),
              props.isDisabled,
            )}
            disabled={props.isDisabled}
            aria-disabled={Boolean(props.isDisabled)}
            data-testid={props.dataTestId}
            onClick={() => {
              setIsComponentVisible(!isDropdownVisible);
            }}
            aria-label={ariaLabel || text || moreOptionsLabel}
            aria-expanded={isComponentVisible}
            aria-haspopup="menu"
            aria-controls={isComponentVisible ? menuId : undefined}
          >
            <Icon
              icon={props.menuIcon || IconProp.More}
              className="h-5 w-5 flex-shrink-0"
            />
            {text ? <span>{text}</span> : <></>}
            {props.showChevron ? (
              <Icon
                icon={IconProp.ChevronDown}
                className="h-3.5 w-3.5 flex-shrink-0"
              />
            ) : (
              <></>
            )}
          </button>
        )}

        {getNativeButtonTrigger()}
        {getSharedButtonTrigger()}

        {props.elementToBeShownInsteadOfButton &&
          !isButtonTrigger &&
          props.triggerClassName && (
            <button
              id={buttonId}
              type="button"
              className={props.triggerClassName}
              disabled={props.isDisabled}
              data-testid={props.dataTestId}
              onClick={() => {
                setIsComponentVisible(!isDropdownVisible);
              }}
              aria-label={ariaLabel || text || moreOptionsLabel}
              aria-haspopup="menu"
              aria-expanded={isComponentVisible}
              aria-controls={isComponentVisible ? menuId : undefined}
            >
              {props.elementToBeShownInsteadOfButton}
            </button>
          )}

        {props.elementToBeShownInsteadOfButton &&
          !isButtonTrigger &&
          !props.triggerClassName && (
            <div
              /*
               * Keep the legacy keyboard-operable wrapper for unstyled custom
               * triggers. Many callers provide a visual <div>, not an interactive
               * element, so dropping this role/tab stop would make their menu
               * mouse-only. Styled custom triggers use the native button above.
               */
              id={buttonId}
              role="button"
              tabIndex={props.isDisabled ? -1 : 0}
              data-testid={props.dataTestId}
              aria-label={ariaLabel || text || undefined}
              aria-haspopup="menu"
              aria-expanded={isComponentVisible}
              aria-controls={isComponentVisible ? menuId : undefined}
              aria-disabled={Boolean(props.isDisabled)}
              onClick={() => {
                if (!props.isDisabled) {
                  setIsComponentVisible(!isDropdownVisible);
                }
              }}
              onKeyDown={(event: React.KeyboardEvent<HTMLDivElement>) => {
                if (
                  !props.isDisabled &&
                  event.target === event.currentTarget &&
                  (event.key === "Enter" || event.key === " ")
                ) {
                  event.preventDefault();
                  setIsComponentVisible(!isDropdownVisible);
                }
              }}
            >
              {props.elementToBeShownInsteadOfButton}
            </div>
          )}

        {isComponentVisible && !isMenuPortaled && (
          <LayeredPopover
            anchorRef={triggerAnchorRef}
            align={props.isMenuLeftAligned ? "start" : "end"}
            side={props.isOpeningUpwards ? "top" : "bottom"}
            gap={PORTALED_MENU_GAP_PX}
            onClose={() => {
              setIsComponentVisible(false);
            }}
          >
            {menu}
          </LayeredPopover>
        )}
        {isComponentVisible &&
          isMenuPortaled &&
          menuPortalTarget &&
          createPortal(menu, menuPortalTarget)}
      </div>
    );
  },
);

MoreMenu.displayName = "MoreMenu";

export default MoreMenu;
