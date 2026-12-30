import {
  getSentencePartsAndLanguage,
  PluralTemplate,
  SentencePart,
  SentenceParts,
  TemplateValues,
  Translator,
  wordsAfterDrawnValue,
} from "../../Utils/TranslateTemplate";
import { SentenceLanguageContext } from "../../Utils/SentenceLanguage";
import useTranslator from "../../Utils/UseTranslator";
import React, {
  Fragment,
  FunctionComponent,
  isValidElement,
  ReactElement,
  ReactNode,
} from "react";

/*
 * A whole sentence in the reader's language with some of its values drawn as
 * elements - "{{field}} contains {{value}}" with the field and the value in
 * bold. Gluing translated fragments around the elements instead ("Status" +
 * t("contains") + "api") reads each word out of context and keeps English
 * word order in every language; here the locale moves {{field}} and {{value}}
 * wherever its grammar puts them.
 *
 * The slots are drawn exactly as given and never go through translation. A
 * translation that lost a slot or repeated one falls back to the English
 * sentence, so nothing the reader needs is dropped.
 *
 * The slots are told the language the sentence came out in
 * (SentenceLanguageContext): a time or a duration drawn there is written in
 * it, so an English sentence never holds a German date.
 */

export interface ComponentProps {
  // English template (the translation key), or a count-dependent one.
  template: string | PluralTemplate;
  // Picks the form of a PluralTemplate; fills its {{count}}.
  count?: number | undefined;
  // Placeholder name -> what to draw there.
  slots: Record<string, ReactNode>;
  // Values for the other placeholders (text, numbers, translatableTerm()).
  values?: TemplateValues | undefined;
  /*
   * Draws the text between the slots. By default it is plain text; a flex
   * row, which drops the spaces at the ends of loose text, can wrap each
   * piece in an element of its own instead.
   */
  renderText?: ((text: string) => ReactNode) | undefined;
}

/*
 * The text a slot draws, read from its children: "5 мин." in a duration in
 * bold. A component that writes its text itself has none to read here.
 */
const getDrawnText: (slot: ReactNode) => string = (slot: ReactNode): string => {
  if (typeof slot === "string" || typeof slot === "number") {
    return String(slot);
  }

  if (Array.isArray(slot)) {
    return slot.map(getDrawnText).join("");
  }

  return isValidElement(slot)
    ? getDrawnText((slot.props as { children?: ReactNode }).children)
    : "";
};

const TranslatedSentence: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  /*
   * A value is set apart from the words around it where it could move them
   * (TranslateTemplate's SentenceOptions): a name in Latin letters and the
   * time after it in a Persian sentence. A slot is too, in a sentence read
   * right to left drawn as one line of text; one whose pieces renderText
   * draws as boxes of their own keeps its slots as they are.
   */
  const sentence: SentenceParts = getSentencePartsAndLanguage({
    translator: translator,
    template: props.template,
    slots: Object.keys(props.slots),
    values: props.values,
    count: props.count,
    setsSlotsApart: !props.renderText,
  });

  /*
   * The sentence's words at `index`. After a slot that ends in a full stop
   * of its own - Russian's "5 мин." in bold - they go without the
   * sentence's: "через 5 мин.", never "через 5 мин..".
   */
  const getWords: (words: string, index: number) => string = (
    words: string,
    index: number,
  ): string => {
    const before: SentencePart | undefined = sentence.parts[index - 1];

    return before?.kind === "slot"
      ? wordsAfterDrawnValue(words, getDrawnText(props.slots[before.slot]))
      : words;
  };

  return (
    <SentenceLanguageContext.Provider value={sentence.language}>
      {sentence.parts.map((part: SentencePart, index: number): ReactElement => {
        if (part.kind === "slot") {
          return <Fragment key={index}>{props.slots[part.slot]}</Fragment>;
        }

        const words: string = getWords(part.text, index);

        return (
          <Fragment key={index}>
            {words && props.renderText ? props.renderText(words) : words}
          </Fragment>
        );
      })}
    </SentenceLanguageContext.Provider>
  );
};

export default TranslatedSentence;
