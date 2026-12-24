import {
  NotificationMethodChoice,
  isPagedMethod,
} from "../NotificationMethodChoice";
import {
  PagingLadderStep,
  PagingMethodColumn,
  getChannelForPagingMethodColumn,
  getPagingLadderMethodKey,
  getPagingMethodColumnForChannel,
} from "Common/Types/NotificationRule/PagingLadder";
import { OnCallPageChannel } from "Common/Types/OnCallDutyPolicy/OnCallPageChannel";
import NotificationMethodUtil from "Common/UI/Utils/NotificationMethodUtil";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

/*
 * THE METHODS A LADDER CAN NAME (#6820), one shape for both places the
 * ladder is drawn:
 *
 *   - your own page reads your methods (NotificationMethodUtil.getLabel's
 *     "SMS: +15550100", split into its channel and its identifier);
 *   - an admin's view of a member is handed the member's methods masked by
 *     On-Call Readiness ("SMS: +1 ••• ••• 4821"), and never reads the rows
 *     (OnCallRulesTable says why).
 *
 * React-free, so tests read it.
 */

export interface PagingMethodChoice {
  methodColumn: PagingMethodColumn;
  methodId: string;
  channel: OnCallPageChannel;
  /*
   * The channel's English name, as NotificationMethodUtil.getLabel and the
   * readiness payload write it: "SMS", "Call", "Push". The page names a
   * method from its channel, in the reader's words (MethodLabel).
   */
  title: string;
  // The number, the address or the device; masked for a member. "" when unknown.
  identifier: string;
  isVerified: boolean;
  /*
   * Not verified, and paged all the same: an SMS or call number an
   * administrator added, on a server that pages such numbers before they
   * are verified (#11265). A step may name it (#12627); it is marked
   * Unverified wherever it is drawn.
   */
  isUsableUnverified?: boolean | undefined;
  /*
   * A phone with the OneUptime app, where a push can ring as a critical
   * alert. A browser cannot. Unknown for a member's (masked) devices, which
   * are offered the level, as the grid offers it.
   */
  hasPushLevel: boolean;
  /*
   * A channel, not anybody's method: a step of the project's default
   * ladder (#7449), named by its channel alone ("Push notification"), never
   * as a device or a number nobody has given.
   */
  isChannelOnly?: boolean | undefined;
  /*
   * A custom channel that an administrator turned off (#20730). It is in the
   * person's rules still and pages them again once it is on: until then its
   * steps are not sent, and none is added for it.
   */
  isTurnedOff?: boolean | undefined;
}

/*
 * A method's line, as the cards name it: "SMS: +15550100" - or, for a
 * channel of the project's default, its name alone.
 */
export const getMethodChoiceLabel: (
  translator: Translator,
  choice: PagingMethodChoice,
) => string = (translator: Translator, choice: PagingMethodChoice): string => {
  if (choice.isChannelOnly) {
    return NotificationMethodUtil.getMethodName(translator, choice.channel);
  }

  return NotificationMethodUtil.getMethodLabel(
    translator,
    choice.channel,
    choice.identifier,
  );
};

/*
 * A method as NotificationMethodUtil.getLabel names it ("SMS: +15550100"),
 * split back into its channel's name and its identifier.
 */
export const splitMethodLabel: (label: string) => {
  title: string;
  identifier: string;
} = (label: string): { title: string; identifier: string } => {
  const separator: number = label.indexOf(": ");

  if (separator === -1) {
    return { title: label, identifier: "" };
  }

  return {
    title: label.slice(0, separator),
    identifier: label.slice(separator + 2),
  };
};

// A member's methods, as readiness masked them.
export const getMemberMethodChoices: (
  methods: ReadonlyArray<NotificationMethodChoice>,
) => Array<PagingMethodChoice> = (
  methods: ReadonlyArray<NotificationMethodChoice>,
): Array<PagingMethodChoice> => {
  const choices: Array<PagingMethodChoice> = [];

  for (const method of methods) {
    const column: PagingMethodColumn | null = getPagingMethodColumnForChannel(
      method.methodType,
    );

    if (!column || !method.methodId) {
      continue;
    }

    choices.push({
      methodColumn: column,
      methodId: method.methodId,
      channel: getChannelForPagingMethodColumn(column),
      title: method.methodType,
      identifier: method.maskedIdentifier || "",
      isVerified: method.isVerified,
      ...(method.isUsableUnverified && !method.isVerified
        ? { isUsableUnverified: true }
        : {}),
      hasPushLevel: column === "userPushId",
    });
  }

  return choices;
};

/*
 * Whether a page reaches the method a step names: verified, or a number
 * an administrator added that this server pages before it is verified, and
 * no channel that is turned off. What the server lets a new step name
 * (PagingLadderService).
 */
export const isPagedMethodChoice: (choice: PagingMethodChoice) => boolean = (
  choice: PagingMethodChoice,
): boolean => {
  return isPagedMethod(choice) && !choice.isTurnedOff;
};

/*
 * Whether the method is drawn marked Unverified: a number not verified
 * yet that a page reaches all the same.
 */
export const isUnverifiedButPaged: (choice: PagingMethodChoice) => boolean = (
  choice: PagingMethodChoice,
): boolean => {
  return !choice.isVerified && Boolean(choice.isUsableUnverified);
};

// The choice a step names, when the page knows it.
export const findMethodChoice: (
  choices: ReadonlyArray<PagingMethodChoice>,
  step: { methodColumn: PagingMethodColumn; methodId: string },
) => PagingMethodChoice | undefined = (
  choices: ReadonlyArray<PagingMethodChoice>,
  step: { methodColumn: PagingMethodColumn; methodId: string },
): PagingMethodChoice | undefined => {
  const key: string = getPagingLadderMethodKey(step);

  return choices.find((choice: PagingMethodChoice): boolean => {
    return getPagingLadderMethodKey(choice) === key;
  });
};

/*
 * The methods a ladder is read with: the person's, and the custom channels
 * of their rules that are not among those, as one that is turned off is not
 * (#20730).
 */
export const withChannelsOfRules: (
  methods: ReadonlyArray<PagingMethodChoice>,
  channels: ReadonlyArray<PagingMethodChoice>,
) => Array<PagingMethodChoice> = (
  methods: ReadonlyArray<PagingMethodChoice>,
  channels: ReadonlyArray<PagingMethodChoice>,
): Array<PagingMethodChoice> => {
  return [
    ...methods,
    ...channels.filter((channel: PagingMethodChoice): boolean => {
      return !findMethodChoice(methods, channel);
    }),
  ];
};

/*
 * The methods a step can be added for: the ones a page reaches - verified,
 * or a number an administrator added that this server pages unverified
 * (#12627) - and push only while the server sends push
 * (PushNotificationsTurnedOff). A number a page would never call is never
 * offered. A method already in the ladder is offered again - a call at
 * once and again after ten minutes is two steps.
 */
export const getAddableMethodChoices: (data: {
  choices: ReadonlyArray<PagingMethodChoice>;
  isPushTurnedOff: boolean;
}) => Array<PagingMethodChoice> = (data: {
  choices: ReadonlyArray<PagingMethodChoice>;
  isPushTurnedOff: boolean;
}): Array<PagingMethodChoice> => {
  return data.choices.filter((choice: PagingMethodChoice): boolean => {
    if (!isPagedMethodChoice(choice)) {
      return false;
    }

    return !(data.isPushTurnedOff && choice.methodColumn === "userPushId");
  });
};

// The step a newly added method starts as: at once, as a verified method's rules start.
export const getNewStep: (choice: PagingMethodChoice) => PagingLadderStep = (
  choice: PagingMethodChoice,
): PagingLadderStep => {
  return {
    methodColumn: choice.methodColumn,
    methodId: choice.methodId,
    notifyAfterMinutes: 0,
  };
};
