import IconProp from "../../../../Types/Icon/IconProp";
import { translationKey } from "../../../../Types/Translator";
import { HeaderAlertType } from "../HeaderAlert";

// The parts of the bell's panel.
export enum NotificationBellSection {
  /*
   * Open work nobody has acknowledged that is the reader's to pick up: the
   * one part the bell's red number counts (#16262).
   */
  WaitingForYou = "WaitingForYou",
  // The same, of others alone: drawn plainly, and never in the number.
  WaitingForOthers = "WaitingForOthers",
  // How the person is reached when they are on call: what is left to set up.
  OnCall = "OnCall",
  // What is counted in the open project alone.
  InThisProject = "InThisProject",
  Information = "Information",
}

// In the order the panel draws them.
export const NOTIFICATION_BELL_SECTIONS: ReadonlyArray<NotificationBellSection> =
  [
    NotificationBellSection.WaitingForYou,
    NotificationBellSection.WaitingForOthers,
    NotificationBellSection.OnCall,
    NotificationBellSection.InThisProject,
    NotificationBellSection.Information,
  ];

export const NOTIFICATION_BELL_HEADINGS: Readonly<
  Record<NotificationBellSection, string>
> = {
  [NotificationBellSection.WaitingForYou]: translationKey("Waiting for you"),
  [NotificationBellSection.WaitingForOthers]:
    translationKey("Waiting for others"),
  [NotificationBellSection.OnCall]: translationKey("On-Call"),
  [NotificationBellSection.InThisProject]: translationKey("In this project"),
  [NotificationBellSection.Information]: translationKey("Information"),
};

export interface NotificationItem {
  id: string;
  icon: IconProp;
  title: string;
  count: number;
  alertType: HeaderAlertType;
  // Which part of the panel draws it.
  section: NotificationBellSection;
  tooltip?: string;
  onClick?: () => void;
  // A short sentence under the title, saying why the item is there.
  description?: string | undefined;
  /*
   * Puts it away, from a button of its own beside it: an item that asks the
   * person to do something is as easy to put off as to act on (#7040).
   * dismissTitle names that button, in the reader's words.
   */
  onDismiss?: (() => void) | undefined;
  dismissTitle?: string | undefined;
}

/*
 * What the bell says before it is opened (#16253, #16262):
 *
 *   - a number, in red: how many things wait for the reader. Every one of
 *     them, so it is the sum of the lines under Waiting for you, not how
 *     many lines there are;
 *   - without any, a dot: amber where something asks for somebody's
 *     attention - open work that waits for others alone, an open security
 *     case, an on-call setup to finish - and gray where there is only
 *     something to read;
 *   - nothing (null) with nothing to say.
 *
 * A state, such as being on duty, is no notification: it has no line here,
 * and is in sight for as long as it lasts (the Dashboard's OnDutyPill).
 */
export interface NotificationBellBadge {
  // How many things wait for the reader; null for a dot.
  count: number | null;
  alertType:
    | HeaderAlertType.ERROR
    | HeaderAlertType.WARNING
    | HeaderAlertType.INFO;
}

export const getNotificationBellBadge: (
  items: Array<NotificationItem>,
) => NotificationBellBadge | null = (
  items: Array<NotificationItem>,
): NotificationBellBadge | null => {
  const shown: Array<NotificationItem> = items.filter(
    (item: NotificationItem): boolean => {
      return item.count > 0;
    },
  );

  const waitingForReader: number = shown.reduce(
    (total: number, item: NotificationItem): number => {
      return item.section === NotificationBellSection.WaitingForYou
        ? total + item.count
        : total;
    },
    0,
  );

  if (waitingForReader > 0) {
    return { count: waitingForReader, alertType: HeaderAlertType.ERROR };
  }

  const isAnyOf: (alertTypes: Array<HeaderAlertType>) => boolean = (
    alertTypes: Array<HeaderAlertType>,
  ): boolean => {
    return shown.some((item: NotificationItem): boolean => {
      return alertTypes.includes(item.alertType);
    });
  };

  if (isAnyOf([HeaderAlertType.ERROR, HeaderAlertType.WARNING])) {
    return { count: null, alertType: HeaderAlertType.WARNING };
  }

  if (isAnyOf([HeaderAlertType.INFO])) {
    return { count: null, alertType: HeaderAlertType.INFO };
  }

  return null;
};
