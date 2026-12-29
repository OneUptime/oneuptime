import React, {
  ReactElement,
  useCallback,
  useId,
  useRef,
  useState,
} from "react";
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
import {
  PluralTemplate,
  Translator,
  translationKey,
} from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";

/*
 * The mark on the bell, in the colour of what it says. 600, not 500: the
 * white number reads on the red, and the amber dot is told from the page.
 */
export const BADGE_COLOR_CLASS_NAMES: Record<
  NotificationBellBadge["alertType"],
  string
> = {
  [HeaderAlertType.ERROR]: "bg-red-600",
  [HeaderAlertType.WARNING]: "bg-amber-600",
  [HeaderAlertType.INFO]: "bg-gray-500",
};

// The largest number the mark has room for; more of them read "99+".
const MAX_COUNT_ON_BELL: number = 99;

// What the mark says, to somebody who hears the page.
const WAITING_FOR_YOU: PluralTemplate = {
  one: "{{count}} item is waiting for you.",
  other: "{{count}} items are waiting for you.",
};
const ONLY_OTHER_NOTIFICATIONS: string = translationKey(
  "Nothing is waiting for you, but there are other notifications.",
);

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

  // How much waits for the reader, or a dot (getNotificationBellBadge).
  const badge: NotificationBellBadge | null = getNotificationBellBadge(
    props.items,
  );
  const badgeTextId: string = `notification-bell-badge-${useId()}`;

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
        aria-describedby={badge ? badgeTextId : undefined}
      >
        <span className="sr-only">
          {translator.translateText("View notifications")}
        </span>
        <Icon className="h-5 w-5 text-gray-500" icon={IconProp.Bell} />
      </button>

      {badge && (
        <>
          {badge.count === null ? (
            <span
              aria-hidden="true"
              data-testid="notification-bell-dot"
              className={`pointer-events-none absolute -top-0.5 -end-0.5 h-3 w-3 rounded-full ${BADGE_COLOR_CLASS_NAMES[badge.alertType]} ring-2 ring-white`}
            />
          ) : (
            <span
              aria-hidden="true"
              data-testid="notification-bell-count"
              className={`pointer-events-none absolute -top-1 -end-1 flex h-5 min-w-5 items-center justify-center rounded-full px-1 ${BADGE_COLOR_CLASS_NAMES[badge.alertType]} text-xs font-semibold text-white ring-2 ring-white`}
            >
              {badge.count > MAX_COUNT_ON_BELL
                ? `${translator.formatNumber(MAX_COUNT_ON_BELL)}+`
                : translator.formatNumber(badge.count)}
            </span>
          )}
          <span id={badgeTextId} className="sr-only">
            {badge.count === null
              ? translator.translateText(ONLY_OTHER_NOTIFICATIONS)
              : translator.translatePlural(WAITING_FOR_YOU, badge.count)}
          </span>
        </>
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
