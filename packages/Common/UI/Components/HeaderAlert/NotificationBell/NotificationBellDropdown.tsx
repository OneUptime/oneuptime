import React, { ReactElement, RefObject, useEffect, useRef } from "react";
import {
  NOTIFICATION_BELL_HEADINGS,
  NOTIFICATION_BELL_SECTIONS,
  NotificationBellSection as NotificationBellSectionName,
  NotificationItem,
} from "./NotificationItem";
import NotificationBellItem from "./NotificationBellItem";
import NotificationBellSection from "./NotificationBellSection";
import { HeaderAlertType } from "../HeaderAlert";
import Icon from "../../Icon/Icon";
import IconProp from "../../../../Types/Icon/IconProp";
import { Translator } from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";

export interface ComponentProps {
  items: Array<NotificationItem>;
  onItemClick: (item: NotificationItem) => void;
  // Drawn first, under the panel's title (NotificationBell's notice).
  notice?: ReactElement | undefined;
  /** Optional sticky footer link to the user's notification settings page. */
  onNotificationSettingsClick?: (() => void) | undefined;
  /** Focus the first or last actionable row when opened via ArrowDown/ArrowUp. */
  initialFocus?: "first" | "last" | null | undefined;
  onInitialFocusHandled?: (() => void) | undefined;
}

const ACTION_BUTTON_SELECTOR: string = '[data-notification-bell-action="true"]';

// The colour each section's heading is drawn in: red for the reader's alone.
const SECTION_ALERT_TYPES: Record<
  NotificationBellSectionName,
  HeaderAlertType
> = {
  [NotificationBellSectionName.WaitingForYou]: HeaderAlertType.ERROR,
  [NotificationBellSectionName.WaitingForOthers]: HeaderAlertType.INFO,
  [NotificationBellSectionName.OnCall]: HeaderAlertType.SUCCESS,
  [NotificationBellSectionName.InThisProject]: HeaderAlertType.INFO,
  [NotificationBellSectionName.Information]: HeaderAlertType.INFO,
};

const NotificationBellDropdown: (props: ComponentProps) => ReactElement = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const dropdownRef: RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);

  const getActionButtons: () => Array<HTMLElement> = (): Array<HTMLElement> => {
    const container: HTMLDivElement | null = dropdownRef.current;
    if (!container) {
      return [];
    }

    return Array.from(
      container.querySelectorAll<HTMLElement>(ACTION_BUTTON_SELECTOR),
    );
  };

  useEffect(() => {
    if (!props.initialFocus) {
      return;
    }

    const buttons: Array<HTMLElement> = getActionButtons();
    if (buttons.length > 0) {
      const target: HTMLElement | undefined =
        props.initialFocus === "last"
          ? buttons[buttons.length - 1]
          : buttons[0];
      target?.focus();
    }

    props.onInitialFocusHandled?.();
  }, [props.initialFocus, props.onInitialFocusHandled]);

  const handleKeyDown: (event: React.KeyboardEvent<HTMLDivElement>) => void = (
    event: React.KeyboardEvent<HTMLDivElement>,
  ): void => {
    if (
      event.key !== "ArrowDown" &&
      event.key !== "ArrowUp" &&
      event.key !== "Home" &&
      event.key !== "End"
    ) {
      return;
    }

    const buttons: Array<HTMLElement> = getActionButtons();
    if (buttons.length === 0) {
      return;
    }

    event.preventDefault();

    if (event.key === "Home") {
      buttons[0]?.focus();
      return;
    }

    if (event.key === "End") {
      buttons[buttons.length - 1]?.focus();
      return;
    }

    const activeElement: Element | null = document.activeElement;
    let currentIndex: number =
      activeElement instanceof HTMLElement
        ? buttons.indexOf(activeElement)
        : -1;

    if (currentIndex === -1 && activeElement instanceof HTMLElement) {
      const enclosingBox: Element | null = activeElement.closest(
        '[data-testid$="-box"]',
      );
      const rowButton: HTMLElement | null =
        enclosingBox?.querySelector<HTMLElement>(ACTION_BUTTON_SELECTOR) ||
        null;
      if (rowButton) {
        currentIndex = buttons.indexOf(rowButton);
      }
    }

    if (event.key === "ArrowDown") {
      const nextIndex: number =
        currentIndex < 0 ? 0 : (currentIndex + 1) % buttons.length;
      buttons[nextIndex]?.focus();
      return;
    }

    const prevIndex: number =
      currentIndex < 0
        ? buttons.length - 1
        : (currentIndex - 1 + buttons.length) % buttons.length;
    buttons[prevIndex]?.focus();
  };

  // Each section's items with something to show, in the order given.
  const sections: Array<{
    section: NotificationBellSectionName;
    items: Array<NotificationItem>;
  }> = NOTIFICATION_BELL_SECTIONS.map(
    (
      section: NotificationBellSectionName,
    ): {
      section: NotificationBellSectionName;
      items: Array<NotificationItem>;
    } => {
      return {
        section: section,
        items: props.items.filter((item: NotificationItem): boolean => {
          return item.count > 0 && item.section === section;
        }),
      };
    },
  ).filter(
    (group: {
      section: NotificationBellSectionName;
      items: Array<NotificationItem>;
    }): boolean => {
      return group.items.length > 0;
    },
  );

  const hasItems: boolean = sections.length > 0;

  return (
    /*
     * Wide enough for "3 Unacknowledged Incidents" on one line, and never
     * wider than the screen, where NotificationBell's LayeredPopover keeps
     * it clear of both edges. Tall enough for every kind of work that waits
     * for the reader and for others; it scrolls past that, and in a window
     * that has less room (LayeredPopover).
     */
    <div
      ref={dropdownRef}
      data-testid="notification-bell-dropdown"
      onKeyDown={handleKeyDown}
      className="flex flex-col w-80 max-w-[calc(100vw-1rem)] rounded-xl bg-white shadow-lg ring-1 ring-gray-200 max-h-[38rem] overflow-hidden ou-animate-menu-in"
    >
      <div className="flex-shrink-0 px-4 py-2.5 border-b border-gray-100">
        <span className="text-sm font-semibold text-gray-900">
          {translator.translateText("Notifications")}
        </span>
      </div>

      <div className="flex-1 overflow-y-auto overscroll-contain">
        {props.notice ? (
          <div
            className="border-b border-gray-100"
            data-testid="notification-bell-notice"
          >
            {props.notice}
          </div>
        ) : (
          <></>
        )}

        {!hasItems && !props.notice && (
          <div
            className="flex flex-col items-center px-4 py-7 text-center"
            data-testid="notification-bell-empty"
          >
            <span
              aria-hidden="true"
              className="mb-2 flex h-9 w-9 items-center justify-center rounded-full bg-emerald-50 text-emerald-600"
            >
              <Icon icon={IconProp.CheckCircle} className="h-5 w-5" />
            </span>
            <p className="text-sm font-medium text-gray-900">
              {translator.translateText("You're all caught up")}
            </p>
            <p className="mt-0.5 text-xs text-gray-500">
              {translator.translateText(
                "No incident or alert is waiting to be acknowledged.",
              )}
            </p>
          </div>
        )}

        {sections.map(
          (group: {
            section: NotificationBellSectionName;
            items: Array<NotificationItem>;
          }): ReactElement => {
            return (
              <NotificationBellSection
                key={group.section}
                title={NOTIFICATION_BELL_HEADINGS[group.section]}
                alertType={SECTION_ALERT_TYPES[group.section]}
              >
                {group.items.map((item: NotificationItem) => {
                  return (
                    <NotificationBellItem
                      key={item.id}
                      item={item}
                      onClick={() => {
                        props.onItemClick(item);
                      }}
                    />
                  );
                })}
              </NotificationBellSection>
            );
          },
        )}
      </div>

      {props.onNotificationSettingsClick && (
        <div className="flex-shrink-0 border-t border-gray-100 p-1.5">
          <button
            type="button"
            data-testid="notification-bell-settings"
            data-notification-bell-action="true"
            className="flex w-full items-center justify-between gap-2 rounded-lg px-3 py-2 text-xs font-medium text-gray-600 hover:bg-gray-50 hover:text-gray-900 transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            onClick={props.onNotificationSettingsClick}
          >
            <span className="inline-flex items-center gap-2">
              <Icon
                icon={IconProp.Settings}
                className="h-3.5 w-3.5 text-gray-400"
              />
              <span>{translator.translateText("Notification settings")}</span>
            </span>
            <span aria-hidden="true">
              <Icon
                icon={IconProp.ChevronRight}
                className="h-3.5 w-3.5 text-gray-400"
              />
            </span>
          </button>
        </div>
      )}
    </div>
  );
};

export default NotificationBellDropdown;
