/*
 * WHAT TYPING IN A PICKER FINDS: EVERY NAME THAT HOLDS THE TYPED WORDS, IN
 * ANY ORDER (#14304).
 *
 * Names are built from parts, "Alpha Service - Team X - Primary", and whoever
 * looks for one types the parts that tell it from the others: "alpha
 * primary". Looked for as one piece of text, that found nothing. So each word
 * is looked for by itself, and a name is found when it holds them all.
 *
 * React-free: the queries a picker sends are built from it too
 * (EntityDropdownQuery).
 */

/*
 * A dash, a slash, a dot or a bracket standing alone: what joins the parts of
 * a name, and no part of it. A "%" or a "#" is one: "cpu %".
 */
const JOINS_WORDS_PATTERN: RegExp = /^[\p{Pd}\p{Pc}\p{Ps}\p{Pe}/\\|:;,.·•]+$/u;

/*
 * The words to look for, each once. "alpha - primary" is two words: the dash
 * would keep out "Alpha (Primary)". It is looked for when nothing else is
 * typed.
 */
export const getTypedWords: (searchText: string) => Array<string> = (
  searchText: string,
): Array<string> => {
  const typed: Array<string> = searchText.split(/\s+/).filter(Boolean);
  const words: Array<string> = typed.filter((word: string): boolean => {
    return !JOINS_WORDS_PATTERN.test(word);
  });
  const seen: Set<string> = new Set<string>();

  return (words.length > 0 ? words : typed).filter((word: string): boolean => {
    const key: string = word.toLowerCase();

    if (seen.has(key)) {
      return false;
    }

    seen.add(key);
    return true;
  });
};

/*
 * Whether something is found by what is typed: every word is in one of its
 * texts (its name, its email), whatever its case. Nothing typed finds it all.
 */
export const holdsSearchWords: (
  texts: Array<string | undefined>,
  searchText: string,
) => boolean = (
  texts: Array<string | undefined>,
  searchText: string,
): boolean => {
  const lowerCaseTexts: Array<string> = texts.map(
    (text: string | undefined): string => {
      return (text || "").toLowerCase();
    },
  );

  return getTypedWords(searchText).every((word: string): boolean => {
    const wanted: string = word.toLowerCase();

    return lowerCaseTexts.some((text: string): boolean => {
      return text.includes(wanted);
    });
  });
};

/*
 * The same through a search that looks for one text at a time: a person,
 * whose name and email are read through a team membership (a query through a
 * relation holds one condition a column), or a list filter's own loader.
 *
 * One word is searched for as it is. Of several, the longest is, as the one
 * that leaves the fewest, and what it finds stays when it holds the others
 * too. The text is also searched for as typed: in a project with a page full
 * of Marias, "Maria Li" is still found.
 */
export const searchForEveryWord: <TFound>(data: {
  searchText: string;
  search: (
    text: string,
    // One word of several: what it finds is narrowed here, by the others.
    isOneWordOfSeveral: boolean,
  ) => Promise<Array<TFound>>;
  getTexts: (found: TFound) => Array<string | undefined>;
  getKey: (found: TFound) => string;
}) => Promise<Array<TFound>> = async <TFound>(data: {
  searchText: string;
  search: (text: string, isOneWordOfSeveral: boolean) => Promise<Array<TFound>>;
  getTexts: (found: TFound) => Array<string | undefined>;
  getKey: (found: TFound) => string;
}): Promise<Array<TFound>> => {
  const words: Array<string> = getTypedWords(data.searchText);

  if (words.length <= 1) {
    return await data.search(words[0] || "", false);
  }

  const longestWord: string = words.reduce(
    (longest: string, word: string): string => {
      return word.length > longest.length ? word : longest;
    },
  );

  const [byWord, asTyped]: [Array<TFound>, Array<TFound>] = await Promise.all([
    data.search(longestWord, true),
    data.search(data.searchText.trim(), false),
  ]);

  const found: Array<TFound> = byWord.filter((item: TFound): boolean => {
    return holdsSearchWords(data.getTexts(item), data.searchText);
  });
  const keys: Set<string> = new Set<string>(found.map(data.getKey));

  return [
    ...found,
    ...asTyped.filter((item: TFound): boolean => {
      return !keys.has(data.getKey(item));
    }),
  ];
};
