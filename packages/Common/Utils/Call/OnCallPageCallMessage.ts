import {
  TemplateVariable,
  TemplateVariableGroups,
  formatTemplateVariable,
} from "../../Types/Template/TemplateVariable";
import {
  Translator,
  createTranslator,
  translationKey,
} from "../../Types/Translator";
import { cutForSpeech } from "./CallSpeech";

/*
 * A PROJECT'S OWN WORDS FOR ITS ON-CALL CALLS (#12547).
 *
 * A page's call says who calls, what happened, how bad and which one, the
 * keys, and then the title (Utils/Call/OnCallPageCall). The title is the one
 * part a project writes, record by record. A project that wants its calls
 * to say more, or to say it its own way - the resources affected, the
 * state, its own words around them - writes a call message once, in Project
 * Settings > Notifications > Notification Channels, and every page's call
 * says it where it said the title:
 *
 *   {{severity}} on {{resourcesAffected}}. {{title}}.
 *
 *   This is a call from Acme Production.
 *   A new Critical Incident has been created: I N C 42.
 *   Press 1 to acknowledge, or 2 to escalate.
 *   Critical Incident on Checkout API, payments-db. Checkout API is offline.
 *
 * Only that part is the project's. Who calls, the headline and its number,
 * the keys, what a key answers and the goodbye stay OneUptime's: they are
 * what makes a call a page that can be acknowledged, they are said in the
 * language of the person it calls, and a message never moves the keys - it
 * is said after them, and again with them, as the title was.
 *
 * WHAT A CALL CAN SAY OF A RECORD. Six values, the same for an incident,
 * an alert and their episodes: its title, severity, resources affected,
 * state, number and description. A project's own names (a severity called
 * "P1") are said as written, in every language the call is spoken in: the
 * message is the project's text, written once, in its own words.
 *
 * WHEN A VALUE IS MISSING. A sentence of the message that names a value
 * the record does not have - an incident that affects no resource, an
 * alert with no description - is skipped, not said with a hole in it; so is a
 * sentence with a variable no call knows, which the project cannot save
 * (getCallMessageTemplateProblem) but an older or newer release might have.
 * A message with nothing left to say is no message: the call says the
 * title, as it always did. A call is never lost to its message.
 *
 * HOW IT SOUNDS. A value is said as a voice can say it: an address
 * (https://..., www...) is no words and is left out, braces are never read,
 * and each value is cut to CALL_MESSAGE_VALUE_MAX_LENGTH characters, so one
 * long description cannot crowd out the rest. The whole message is cut to
 * CALL_MESSAGE_MAX_LENGTH, after a whole word (CallSpeech's cutForSpeech):
 * a call is paid for by the minute, and the keys are said again after it. A
 * description is Markdown, which the worker turns into text first
 * (Markdown.convertToPlainText). Whatever a value holds, it is text in the
 * call: the Notification service escapes every word it puts into TwiML, so
 * no value is ever markup or SSML (CallService.buildTwimlForCall).
 *
 * Pure, with no Node, browser or database APIs: the Dashboard's preview
 * says exactly what the call will.
 */

// The longest message a project can keep, as typed, placeholders and all.
export const CALL_MESSAGE_TEMPLATE_MAX_LENGTH: number = 500;

/*
 * The most of the message a call says, in characters, the "…" of a cut
 * included: about ten seconds, said after the keys and again with them. It
 * keeps a page's call in about a minute when nobody presses a key, and in
 * what a voice's characters are priced for (Types/Call/CallVoice's
 * CALL_VOICE_MOST_CHARACTERS_IN_A_PAGE).
 */
export const CALL_MESSAGE_MAX_LENGTH: number = 150;

/*
 * The most of one value a call says: the most of a title it ever said
 * (CallSpeech's CALL_TITLE_MAX_LENGTH), so one long value cannot crowd out
 * the rest of the message.
 */
export const CALL_MESSAGE_VALUE_MAX_LENGTH: number = 100;

// What a call message can say about the record a call is about.
export enum CallMessageVariable {
  Title = "title",
  Severity = "severity",
  ResourcesAffected = "resourcesAffected",
  State = "state",
  Number = "number",
  Description = "description",
}

// The values a call message is filled with, as the record holds them.
export type CallMessageValues = Partial<
  Record<CallMessageVariable, string | null | undefined>
>;

/*
 * The variables, in the order the message editor offers them, each with
 * the Dashboard's own word for it (looked up in the reader's language) and
 * what it might hold.
 */
export const CALL_MESSAGE_TEMPLATE_VARIABLES: ReadonlyArray<TemplateVariable> =
  [
    {
      name: CallMessageVariable.Title,
      description: "Title",
      example: "Checkout API is offline",
    },
    {
      name: CallMessageVariable.Severity,
      description: "Severity",
      example: "Critical Incident",
    },
    {
      name: CallMessageVariable.ResourcesAffected,
      description: "Resources Affected",
      example: "Checkout API, payments-db",
    },
    {
      name: CallMessageVariable.State,
      description: "State",
      example: "Created",
    },
    {
      name: CallMessageVariable.Number,
      description: "Number",
      example: "INC-42",
    },
    {
      name: CallMessageVariable.Description,
      description: "Description",
      example: "Error rate is above 5% in eu-west-1.",
    },
  ];

export const CALL_MESSAGE_TEMPLATE_VARIABLE_GROUPS: TemplateVariableGroups = [
  { variables: CALL_MESSAGE_TEMPLATE_VARIABLES },
];

const CALL_MESSAGE_VARIABLE_NAMES: ReadonlySet<string> = new Set(
  Object.values(CallMessageVariable) as Array<string>,
);

// Whether `name` is one of the variables a call message can say.
export const isCallMessageVariable: (name: string) => boolean = (
  name: string,
): boolean => {
  return CALL_MESSAGE_VARIABLE_NAMES.has(name);
};

/*
 * A placeholder as a call message holds one: anything between double
 * braces on one line, so a name no call knows ("{{monitor-name}}", "{{ }}")
 * is found and refused rather than read out. Spaces inside the braces are
 * allowed, as the subscriber templates allow them. A fresh pattern each
 * time: a shared global one would carry its lastIndex.
 */
const getPlaceholderPattern: () => RegExp = (): RegExp => {
  return /\{\{([^{}\r\n]*)\}\}/g;
};

// The names of the placeholders `template` holds, each once, in order.
export const getCallMessagePlaceholderNames: (
  template: string | null | undefined,
) => Array<string> = (template: string | null | undefined): Array<string> => {
  if (typeof template !== "string" || !template) {
    return [];
  }

  const names: Array<string> = [];

  for (const match of template.matchAll(getPlaceholderPattern())) {
    const name: string = (match[1] || "").trim();

    if (!names.includes(name)) {
      names.push(name);
    }
  }

  return names;
};

/*
 * Whether `template` says `variable` - so a value that takes a read of its
 * own, such as the resources affected, is read only for a message that
 * says it.
 */
export const callMessageUsesVariable: (
  template: string | null | undefined,
  variable: CallMessageVariable,
) => boolean = (
  template: string | null | undefined,
  variable: CallMessageVariable,
): boolean => {
  return getCallMessagePlaceholderNames(template).includes(variable);
};

// The placeholders `template` holds that no call can say, each once.
export const getUnknownCallMessageVariables: (
  template: string | null | undefined,
) => Array<string> = (template: string | null | undefined): Array<string> => {
  return getCallMessagePlaceholderNames(template).filter(
    (name: string): boolean => {
      return !isCallMessageVariable(name);
    },
  );
};

export enum CallMessageTemplateProblemKind {
  NotText = "NotText",
  TooLong = "TooLong",
  UnknownVariable = "UnknownVariable",
}

export type CallMessageTemplateProblem =
  | { kind: CallMessageTemplateProblemKind.NotText }
  | { kind: CallMessageTemplateProblemKind.TooLong }
  | {
      kind: CallMessageTemplateProblemKind.UnknownVariable;
      // Each placeholder no call can say, as written between the braces.
      names: Array<string>;
    };

/*
 * What is wrong with a call message a project would save, or null: none
 * (no message, or a blank one, which is stored as none) is fine. Measured
 * as stored, trimmed.
 */
export const getCallMessageTemplateProblem: (
  value: unknown,
) => CallMessageTemplateProblem | null = (
  value: unknown,
): CallMessageTemplateProblem | null => {
  if (value === null || value === undefined) {
    return null;
  }

  if (typeof value !== "string") {
    return { kind: CallMessageTemplateProblemKind.NotText };
  }

  if (value.trim().length > CALL_MESSAGE_TEMPLATE_MAX_LENGTH) {
    return { kind: CallMessageTemplateProblemKind.TooLong };
  }

  const unknown: Array<string> = getUnknownCallMessageVariables(value);

  if (unknown.length > 0) {
    return {
      kind: CallMessageTemplateProblemKind.UnknownVariable,
      names: unknown,
    };
  }

  return null;
};

export const CALL_MESSAGE_NOT_TEXT: string = translationKey(
  "A call message is text. Write it as text, or leave it empty.",
);

export const CALL_MESSAGE_TOO_LONG: string = translationKey(
  "A call message holds up to {{count}} characters. Make it shorter.",
);

/*
 * A placeholder no call can say, named as it was typed. The variables a
 * call can say are listed under the message, where one is a click away.
 */
export const CALL_MESSAGE_UNKNOWN_VARIABLE: string = translationKey(
  "{{variable}} is not something a call can say. Pick a variable from Template variables, or take it out.",
);

/*
 * The same for the API, which has no list under its field: what the
 * message can say instead, in English, as the server's refusals are.
 */
export const CALL_MESSAGE_UNKNOWN_VARIABLE_FOR_API: string =
  "{{variable}} is not something a call can say. A call message can say {{variables}}.";

const ENGLISH: Translator = createTranslator(undefined);

/*
 * The problem in words, in `translator`'s language - the message editor's
 * - or in English for the server's refusal, which also names every
 * variable a call can say.
 */
export const describeCallMessageTemplateProblem: (
  problem: CallMessageTemplateProblem,
  translator?: Translator | undefined,
) => string = (
  problem: CallMessageTemplateProblem,
  translator?: Translator | undefined,
): string => {
  const words: Translator = translator || ENGLISH;

  switch (problem.kind) {
    case CallMessageTemplateProblemKind.NotText:
      return (
        words.translateText(CALL_MESSAGE_NOT_TEXT) || CALL_MESSAGE_NOT_TEXT
      );
    case CallMessageTemplateProblemKind.TooLong:
      return words.translateTemplate(CALL_MESSAGE_TOO_LONG, {
        count: words.formatNumber(CALL_MESSAGE_TEMPLATE_MAX_LENGTH),
      });
    case CallMessageTemplateProblemKind.UnknownVariable: {
      const variable: string = formatTemplateVariable(problem.names[0] || "");

      if (translator) {
        return translator.translateTemplate(CALL_MESSAGE_UNKNOWN_VARIABLE, {
          variable: variable,
        });
      }

      return ENGLISH.translateTemplate(CALL_MESSAGE_UNKNOWN_VARIABLE_FOR_API, {
        variable: variable,
        variables: CALL_MESSAGE_TEMPLATE_VARIABLES.map(
          (each: TemplateVariable): string => {
            return formatTemplateVariable(each.name);
          },
        ).join(", "),
      });
    }
  }
};

/*
 * The message as it is kept: trimmed, and none for an empty or blank one -
 * a project with none says the title, as every project starts.
 */
export const toStoredCallMessageTemplate: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const trimmed: string = value.trim();

  return trimmed ? trimmed : null;
};

// An address a voice would read out character by character: left out.
const ADDRESS: RegExp = /\b(?:https?:\/\/|www\.)[^\s<>"'`]+/giu;

// Something a voice says: a letter or a digit, in any script.
const HAS_WORDS: RegExp = /[\p{L}\p{N}]/u;

/*
 * A value as a voice can say it: no address, no braces, on one line, cut
 * after a whole word to CALL_MESSAGE_VALUE_MAX_LENGTH characters. Nothing
 * for anything that is not text, or that holds no word once that is done.
 */
export const toSpokenCallMessageValue: (value: unknown) => string = (
  value: unknown,
): string => {
  if (typeof value !== "string") {
    return "";
  }

  const spoken: string = cutForSpeech(
    value.replace(ADDRESS, " ").replace(/[{}]/g, " "),
    CALL_MESSAGE_VALUE_MAX_LENGTH,
  );

  return HAS_WORDS.test(spoken) ? spoken : "";
};

/*
 * Marks that end a sentence where whitespace (or the line's end) follows
 * them, and marks that end one wherever they stand: Chinese and Japanese
 * write no space after "。", Hindi none after its danda.
 */
const SENTENCE_END_BEFORE_SPACE: RegExp = /[.!?…]/;
const SENTENCE_END_ANYWHERE: RegExp = /[。！？।؟]/;
const WHITESPACE: RegExp = /\s/;

// Whatever already ends a sentence, in any of OneUptime's languages.
const ENDS_SENTENCE: RegExp = /[.!?…。！？।؟]$/u;

// A sentence Chinese or Japanese ended: the next follows with no space.
const NO_SPACE_AFTER: RegExp = /[。！？]$/u;

interface MessagePart {
  text: string;
  // The last part of a line: the call pauses after it, as after a sentence.
  endsLine: boolean;
}

/*
 * The message cut into what is said or skipped as a whole: each line, and
 * each sentence of a line.
 */
const getMessageParts: (template: string) => Array<MessagePart> = (
  template: string,
): Array<MessagePart> => {
  const parts: Array<MessagePart> = [];

  for (const line of template.split(/\r\n?|\n/)) {
    const sentences: Array<string> = [];
    let sentence: string = "";

    for (let index: number = 0; index < line.length; index++) {
      const character: string = line.charAt(index);
      const next: string = line.charAt(index + 1);

      sentence += character;

      if (
        SENTENCE_END_ANYWHERE.test(character) ||
        (SENTENCE_END_BEFORE_SPACE.test(character) &&
          (next === "" || WHITESPACE.test(next)))
      ) {
        sentences.push(sentence);
        sentence = "";
      }
    }

    sentences.push(sentence);

    const said: Array<string> = sentences.filter((each: string): boolean => {
      return each.trim() !== "";
    });

    said.forEach((each: string, index: number) => {
      parts.push({ text: each, endsLine: index === said.length - 1 });
    });
  }

  return parts;
};

/*
 * A part with its values in it, or null to skip it: it names a value the
 * record does not have, or a variable no call knows. One pass, so a value
 * that holds braces is never filled in again.
 */
const fillPart: (text: string, values: CallMessageValues) => string | null = (
  text: string,
  values: CallMessageValues,
): string | null => {
  let isSkipped: boolean = false;

  const filled: string = text.replace(
    getPlaceholderPattern(),
    (_placeholder: string, rawName: string): string => {
      const name: string = rawName.trim();
      const value: string = isCallMessageVariable(name)
        ? toSpokenCallMessageValue(values[name as CallMessageVariable])
        : "";

      if (!value) {
        isSkipped = true;
      }

      return value;
    },
  );

  return isSkipped ? null : filled;
};

/*
 * The message as one text a voice says: one space between words, none
 * before a mark, a sentence ended once ("offline.." where a title ended
 * itself is "offline."), and no stray braces.
 */
const tidy: (text: string) => string = (text: string): string => {
  return text
    .replace(/[{}]/g, " ")
    .replace(/\s+/g, " ")
    .replace(/\s+([。！？、，；：।؟])/gu, "$1")
    .replace(/\s+([,.;:!?…])(?=\s|$)/g, "$1")
    .replace(/([.!?…])(?:\s*\.)+(?=\s|$)/g, "$1")
    .replace(/,(\s*[.!?…])(?=\s|$)/g, "$1")
    .replace(/^[\s,.;:!?…]+/, "")
    .trim();
};

/*
 * `template` filled with `values` - each sentence whose values are all
 * there - before it is cut to the most a call says: the message editor's
 * preview says when it was. Nothing for no message, and for one with
 * nothing left to say.
 */
export const composeCallMessage: (
  template: unknown,
  values: CallMessageValues,
) => string = (template: unknown, values: CallMessageValues): string => {
  const stored: string | null = toStoredCallMessageTemplate(template);

  if (!stored) {
    return "";
  }

  const kept: Array<MessagePart> = [];

  for (const part of getMessageParts(stored)) {
    const filled: string | null = fillPart(part.text, values);

    if (filled === null) {
      continue;
    }

    const text: string = tidy(filled);

    if (HAS_WORDS.test(text)) {
      kept.push({ text: text, endsLine: part.endsLine });
    }
  }

  let message: string = "";

  kept.forEach((part: MessagePart, index: number) => {
    const isLast: boolean = index === kept.length - 1;
    const text: string =
      part.endsLine && !isLast && !ENDS_SENTENCE.test(part.text)
        ? `${part.text}.`
        : part.text;

    message += index === 0 || NO_SPACE_AFTER.test(message) ? text : ` ${text}`;
  });

  const composed: string = tidy(message);

  return HAS_WORDS.test(composed) ? composed : "";
};

/*
 * What a call says for `template`, filled with `values`: each sentence
 * whose values are all there, cut to CALL_MESSAGE_MAX_LENGTH characters.
 * Nothing for no message, and for one with nothing left to say - the call
 * then says the title (OnCallPageCall's getOnCallPageCallDetails).
 */
export const renderCallMessage: (
  template: unknown,
  values: CallMessageValues,
) => string = (template: unknown, values: CallMessageValues): string => {
  const spoken: string = cutForSpeech(
    composeCallMessage(template, values),
    CALL_MESSAGE_MAX_LENGTH,
  );

  return HAS_WORDS.test(spoken) ? spoken : "";
};

/*
 * The record the message editor's preview says, as a page's call would be
 * filled: an incident's, OneUptime's default severity and state, with
 * every value there.
 */
export const CALL_MESSAGE_SAMPLE_VALUES: Readonly<
  Record<CallMessageVariable, string>
> = {
  [CallMessageVariable.Title]: "Checkout API is offline",
  [CallMessageVariable.Severity]: "Critical Incident",
  [CallMessageVariable.ResourcesAffected]: "Checkout API, payments-db",
  [CallMessageVariable.State]: "Created",
  [CallMessageVariable.Number]: "INC-42",
  [CallMessageVariable.Description]: "Error rate is above 5% in eu-west-1.",
};
