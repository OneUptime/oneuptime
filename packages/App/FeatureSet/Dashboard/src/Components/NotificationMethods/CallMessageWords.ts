import {
  FoldedSectionItem,
  foldedSectionItem,
} from "Common/UI/Components/FoldedSection/FoldedSectionItem";
import {
  ON_CALL_PAGE_CALL_PROMPT,
  OnCallPageCallRecord,
  getOnCallPageCallDetails,
  getOnCallPageCallHeadline,
  getOnCallPageCallMessage,
  getOnCallPageCallOpening,
} from "Common/Utils/Call/OnCallPageCall";
import {
  CALL_MESSAGE_SAMPLE_VALUES,
  CallMessageVariable,
  composeCallMessage,
  getCallMessagePlaceholderNames,
  toStoredCallMessageTemplate,
} from "Common/Utils/Call/OnCallPageCallMessage";
import { getPageAnchorNameForTitle } from "Common/UI/Utils/PageAnchor";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * THE PROJECT'S OWN CALL MESSAGE (#12547), IN PROJECT SETTINGS >
 * NOTIFICATION CHANNELS' MORE SETTINGS.
 *
 * A call is the one page a responder only hears, and the title was the one
 * part of it a project wrote. Here a project writes, once, what every
 * on-call call says about its incident, alert or episode after the keys,
 * with the record's values in it (Common/Utils/Call/OnCallPageCallMessage,
 * Project.callMessageTemplate). Who calls, the headline, the keys and the
 * goodbye stay OneUptime's. Empty, as every project starts, calls say the
 * title.
 *
 * Folded away with the project's other call settings: most projects never
 * change it. Folded, the header names it, a shade darker once it is set.
 *
 * React-free, so the page and the tests read the same names and words.
 */

export const CALL_MESSAGE_TITLE: string = translationKey("Call Message");

// The card's place on the page: its title's, as in any More settings.
export const CALL_MESSAGE_PLACE: string =
  getPageAnchorNameForTitle(CALL_MESSAGE_TITLE);

// The column the card writes.
export type CallMessageColumn = "callMessageTemplate";

export const CALL_MESSAGE_COLUMN: CallMessageColumn = "callMessageTemplate";

export const CALL_MESSAGE_TEST_ID: string = "call-message";

export const CALL_MESSAGE_PREVIEW_TEST_ID: string = "call-message-preview";

export const CALL_MESSAGE_COPY: {
  cardDescription: string;
  button: string;
  fieldTitle: string;
  placeholder: string;
  variablesDescription: string;
  noMessage: string;
  previewLabel: string;
  skippedSentences: string;
  cut: string;
} = {
  // Under the card's title: what it is for, and what it takes the place of.
  cardDescription: translationKey(
    "What on-call calls say about the incident or alert after the keys, in place of its title.",
  ),
  button: translationKey("Edit Call Message"),
  fieldTitle: translationKey("Message"),
  // An example, in the field while it is empty.
  placeholder: translationKey(
    "{{severity}} on {{resourcesAffected}}. {{title}}.",
  ),
  // The first line of the open variables list: what they are filled with.
  variablesDescription: translationKey(
    "Filled in from the incident, alert or episode the call is about.",
  ),
  // The card's row while no message is kept.
  noMessage: translationKey("None: calls say the title."),
  // Above the sample call, which the call's own builder writes, in English.
  previewLabel: translationKey(
    "A page's call in English, for an example incident:",
  ),
  // Under the sample call: what happens to a value a record does not have.
  skippedSentences: translationKey(
    "A sentence that names something the incident or alert does not have is skipped. With nothing left to say, calls say the title.",
  ),
  // Under the sample call, when it was cut.
  cut: translationKey("Calls say up to {{count}} characters of the message."),
};

/*
 * The card as More settings' folded header names it: a shade darker once
 * the project keeps a message, which is a paragraph, never shown there.
 */
export const getCallMessageFoldedItem: (value: unknown) => FoldedSectionItem = (
  value: unknown,
): FoldedSectionItem => {
  return foldedSectionItem(CALL_MESSAGE_TITLE, {
    key: CALL_MESSAGE_PLACE,
    isSet: Boolean(toStoredCallMessageTemplate(value)),
  });
};

// Who the sample call is from, when the page knows no project.
export const CALL_MESSAGE_SAMPLE_PROJECT_NAME: string = "Acme Production";

/*
 * The incident the sample call is about, with every value a message can
 * say: the editor's own examples (CALL_MESSAGE_SAMPLE_VALUES).
 */
export const CALL_MESSAGE_SAMPLE_RECORD: Readonly<OnCallPageCallRecord> = {
  noun: "incident",
  title: CALL_MESSAGE_SAMPLE_VALUES[CallMessageVariable.Title],
  severityName: CALL_MESSAGE_SAMPLE_VALUES[CallMessageVariable.Severity],
  resourcesAffected:
    CALL_MESSAGE_SAMPLE_VALUES[CallMessageVariable.ResourcesAffected],
  stateName: CALL_MESSAGE_SAMPLE_VALUES[CallMessageVariable.State],
  number: CALL_MESSAGE_SAMPLE_VALUES[CallMessageVariable.Number],
  description: CALL_MESSAGE_SAMPLE_VALUES[CallMessageVariable.Description],
};

// What the sample call says for a message, and what to say under it.
export interface CallMessagePreview {
  // Before the message, as a first page's call says it: who calls, the headline, the keys.
  lead: string;
  // After the keys: the message - or the title, for none or one with nothing to say.
  said: string;
  // The message is said; false, the title is.
  isMessage: boolean;
  // The message is longer than a call says, and is cut.
  isCut: boolean;
  /*
   * The message names a value, or has nothing to say: what happens to a
   * sentence whose value a record does not have is said under it.
   */
  isSkippingSaid: boolean;
}

/*
 * What a page's call about the sample incident says with `template` as the
 * project's message, written by the call's own builder
 * (Utils/Call/OnCallPageCall), in English: the words the call says, so the
 * preview never promises what a call does not say.
 */
export const getCallMessagePreview: (
  template: unknown,
  projectName?: string | null | undefined,
) => CallMessagePreview = (
  template: unknown,
  projectName?: string | null | undefined,
): CallMessagePreview => {
  const stored: string | null = toStoredCallMessageTemplate(template);
  const input: {
    record: OnCallPageCallRecord;
    messageTemplate: string | null;
  } = { record: { ...CALL_MESSAGE_SAMPLE_RECORD }, messageTemplate: stored };
  const message: string = getOnCallPageCallMessage(input);

  return {
    lead: [
      getOnCallPageCallOpening(projectName || CALL_MESSAGE_SAMPLE_PROJECT_NAME),
      getOnCallPageCallHeadline({ record: input.record }),
      ON_CALL_PAGE_CALL_PROMPT,
    ].join(" "),
    said: getOnCallPageCallDetails(input),
    isMessage: Boolean(message),
    isCut:
      Boolean(message) &&
      message !== composeCallMessage(stored, CALL_MESSAGE_SAMPLE_VALUES),
    isSkippingSaid:
      Boolean(stored) &&
      (!message || getCallMessagePlaceholderNames(stored).length > 0),
  };
};
