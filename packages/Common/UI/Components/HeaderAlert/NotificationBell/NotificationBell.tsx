import React, { ReactElement, useCallback, useRef, useState } from "react";
import Icon from "../../Icon/Icon";
import IconProp from "../../../../Types/Icon/IconProp";
import LayeredPopover from "../../Tooltip/LayeredPopover";
import {
  NotificationBellBadge,
  NotificationItem,
  getNotificationBellBadge,
} from "./NotificationItem";
import NotificationBellDropdown from "./NotificationBellDropdown";
import { HeaderAlertType } from "../HeaderAlert";
import { Translator } from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";

// The badge's colour for the kind of item it counts.
export const BADGE_COLOR_CLASS_NAMES: Record<HeaderAlertType, string> = {
  [HeaderAlertType.ERROR]: "bg-red-500",
  // 600, not 500: its white count reads on it.
  [HeaderAlertType.WARNING]: "bg-amber-600",
  [HeaderAlertType.SUCCESS]: "bg-emerald-500",
  [HeaderAlertType.INFO]: "bg-gray-500",
};

export interface ComponentProps {
  items: Array<NotificationItem>;
  onItemClick: (item: NotificationItem) => void;
  /*
   * A line of its own at the top of the panel, drawn as given: what the
   * bell could not check - who is on call - with Try again (#9120).
   */
  notice?: ReactElement | undefined;
  /** Optional sticky footer link to the user's notification settings page. */
  onNotificationSettingsClick?: (() => void) | undefined;
}

const NotificationBell: (props: ComponentProps) => ReactElement = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isComponentVisible, setIsComponentVisible] = useState<boolean>(false);
  const [pendingFocus, setPendingFocus] = useState<"first" | "last" | null>(
    null,
  );
  const bellButtonRef: React.RefObject<HTMLButtonElement> =
    useRef<HTMLButtonElement>(null);

  const handleInitialFocusHandled: () => void = useCallback((): void => {
    setPendingFocus(null);
  }, []);

  const handleBellKeyDown: (
    event: React.KeyboardEvent<HTMLButtonElement>,
  ) => void = (event: React.KeyboardEvent<HTMLButtonElement>): void => {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") {
      return;
    }

    event.preventDefault();
    setPendingFocus(event.key === "ArrowUp" ? "last" : "first");
    if (!isComponentVisible) {
      setIsComponentVisible(true);
    }
  };

  /*
   * The badge counts the most urgent kind of item there is, in its colour:
   * critical, then what asks the person to do something, then their
   * on-call duty, then the rest (getNotificationBellBadge).
   */
  const badge: NotificationBellBadge | null = getNotificationBellBadge(
    props.items,
  );
  const badgeCount: number = badge ? badge.count : 0;
  const badgeColor: string = badge
    ? BADGE_COLOR_CLASS_NAMES[badge.alertType]
    : BADGE_COLOR_CLASS_NAMES[HeaderAlertType.INFO];

  return (
    <div className="relative flex-shrink-0">
      <button
        ref={bellButtonRef}
        type="button"
        className="flex items-center justify-center h-9 w-9 rounded-lg bg-gray-50 border border-gray-200 hover:bg-gray-100 hover:border-gray-300 active:bg-gray-200/70 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-1 transition-all duration-150"
        onClick={() => {
          setPendingFocus(null);
          setIsComponentVisible(!isComponentVisible);
        }}
        onKeyDown={handleBellKeyDown}
        aria-expanded={isComponentVisible}
        aria-haspopup="true"
      >
        <span className="sr-only">
          {translator.translateText("View notifications")}
        </span>
        <Icon className="h-5 w-5 text-gray-500" icon={IconProp.Bell} />
      </button>

      {badgeCount > 0 && (
        <span
          className={`absolute -top-1 -end-1 flex h-5 w-5 items-center justify-center rounded-full ${badgeColor} text-xs font-semibold text-white ring-2 ring-white`}
        >
          {badgeCount > 99 ? "99+" : badgeCount}
        </span>
      )}

      {isComponentVisible && (
        <LayeredPopover
          anchorRef={bellButtonRef}
          align="end"
          gap={8}
          onClose={() => {
            setPendingFocus(null);
            setIsComponentVisible(false);
          }}
        >
          <NotificationBellDropdown
            items={props.items}
            notice={props.notice}
            initialFocus={pendingFocus}
            onInitialFocusHandled={handleInitialFocusHandled}
            onItemClick={(item: NotificationItem) => {
              setPendingFocus(null);
              setIsComponentVisible(false);
              props.onItemClick(item);
            }}
            onNotificationSettingsClick={
              props.onNotificationSettingsClick
                ? () => {
                    setPendingFocus(null);
                    setIsComponentVisible(false);
                    props.onNotificationSettingsClick?.();
                  }
                : undefined
            }
          />
        </LayeredPopover>
      )}
    </div>
  );
};

export default NotificationBell;
