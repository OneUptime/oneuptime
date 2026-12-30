/*
 * WHAT IS LEFT OF THE SERVER'S ENGLISH IN WHAT A READER GETS FOR A LINE OF IT
 * (#22215): every three words in a row that both have. None, when the line is
 * said in the reader's language whole. What the line quotes - a name, an
 * address, a provider's own words - stays as it is, and is not looked at.
 */

// A letter or a digit, or an apostrophe inside a word.
const WORD: RegExp = /[\p{L}\p{N}']+/gu;

// Stands where something quoted was: no word, so nothing is read across it.
const QUOTE: string = "|";

function toWords(text: string, quoted: ReadonlyArray<string>): Array<string> {
  return quoted
    .reduce((rest: string, quote: string): string => {
      return rest.split(quote).join(` ${QUOTE} `);
    }, text)
    .split(QUOTE)
    .flatMap((part: string, index: number): Array<string> => {
      return [...(index > 0 ? [QUOTE] : []), ...(part.match(WORD) || [])];
    });
}

function threeInARow(words: ReadonlyArray<string>): Array<string> {
  return words
    .slice(0, -2)
    .map((_word: string, index: number): Array<string> => {
      return words.slice(index, index + 3);
    })
    .filter((three: Array<string>): boolean => {
      return !three.includes(QUOTE);
    })
    .map((three: Array<string>): string => {
      return three.join(" ");
    });
}

export function getEnglishLeft(data: {
  line: string;
  words: string;
  quoted: ReadonlyArray<string>;
}): Array<string> {
  const said: Array<string> = threeInARow(toWords(data.words, data.quoted));

  return threeInARow(toWords(data.line, data.quoted)).filter(
    (three: string): boolean => {
      return said.includes(three);
    },
  );
}
