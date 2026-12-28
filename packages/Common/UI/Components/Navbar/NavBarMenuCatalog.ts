import Route from "../../../Types/API/Route";
import {
  getWordVariants,
  isSameWord,
  matchWordWithTypo,
} from "../../../Utils/WordMatch";
import Navigation from "../../Utils/Navigation";
import {
  isCompactWordPrefix,
  normalizePaletteQuery,
} from "../CommandPalette/PaletteFilter";
import type { MoreMenuHub, MoreMenuItem } from "./NavBar";
import { useState } from "react";

/*
 * The products menu's catalog rules: which product is the page the user is
 * on, how products group into categories, and which categories are open.
 *
 * Kept out of the components so the desktop products menu (NavBarMenuModal)
 * and the phone menu (NavBar) answer these questions the same way, and so the
 * rules can be read and tested in one place, like the side menu's
 * SideMenuSectionState.ts.
 */

/*
 * One menu item can own several route prefixes (e.g. a merged "Network" item
 * spanning /network-devices and /network-sites) — check them all.
 */
export function isMoreMenuItemActive(item: MoreMenuItem): boolean {
  const routesToCheck: Array<Route> = [
    item.activeRoute || item.route,
    ...(item.additionalActiveRoutes || []),
  ];
  return routesToCheck.some((route: Route) => {
    return Navigation.isStartWith(route);
  });
}

// The heading a product without a category is listed under.
export const UNCATEGORIZED_TITLE: string = "Other";

export function categoryOf(item: MoreMenuItem): string {
  return item.category || UNCATEGORIZED_TITLE;
}

export interface MenuCategory {
  title: string;
  items: Array<MoreMenuItem>;
}

export interface MenuHub {
  hub: MoreMenuHub;
  items: Array<MoreMenuItem>;
}

// Looks an English text up in the reader's language.
export type MenuWordLookup = (text: string) => string;

/*
 * THE WORDS A PRODUCT IS DRAWN WITH, LOOKED UP ONCE (#8075).
 *
 * An item's title, description and category are English, looked up where
 * they are drawn - the Admin Dashboard hands its menu over so ("Users",
 * "Management") - unless the item says each is in the reader's words
 * already (isTitleTranslated, isDescriptionTranslated,
 * isCategoryTranslated), as the Dashboard's keyed ones are: those are
 * drawn as given. The products menu drew all three as given, so the Admin
 * Dashboard's menu read English in every language; the bar, its
 * breadcrumb, a pin and the phone's rows already followed the rule
 * (#7790).
 */
export function getItemTitle(
  item: MoreMenuItem,
  lookUp: MenuWordLookup,
): string {
  return item.isTitleTranslated ? item.title : lookUp(item.title);
}

export function getItemDescription(
  item: MoreMenuItem,
  lookUp: MenuWordLookup,
): string {
  return item.isDescriptionTranslated
    ? item.description
    : lookUp(item.description);
}

/*
 * A category's heading. The items of one category share its words, and
 * say alike whether they are translated. A product without a category is
 * under the menu's own "Other", looked up.
 */
export function getCategoryHeading(
  category: MenuCategory,
  lookUp: MenuWordLookup,
): string {
  const first: MoreMenuItem | undefined = category.items[0];

  if (!first?.category) {
    return lookUp(UNCATEGORIZED_TITLE);
  }

  return first.isCategoryTranslated ? category.title : lookUp(category.title);
}

export function getHubTitle(hub: MoreMenuHub, lookUp: MenuWordLookup): string {
  return hub.isTitleTranslated ? hub.title : lookUp(hub.title);
}

export function getHubDescription(
  hub: MoreMenuHub,
  lookUp: MenuWordLookup,
): string | undefined {
  if (!hub.description) {
    return undefined;
  }

  return hub.isDescriptionTranslated
    ? hub.description
    : lookUp(hub.description);
}

export function categoryHasHubs(items: ReadonlyArray<MoreMenuItem>): boolean {
  return items.some((item: MoreMenuItem): boolean => {
    return Boolean(item.hub);
  });
}

/*
 * Products within a category grouped by their hub, in the order each hub
 * first appears: when products in use float to the top of a category, their
 * hub floats first too, with the active runtime leading it.
 */
export function groupItemsByHub(
  items: ReadonlyArray<MoreMenuItem>,
): Array<MenuHub> {
  const hubs: Array<MenuHub> = [];
  const byId: Map<string, MenuHub> = new Map();

  for (const item of items) {
    if (!item.hub) {
      continue;
    }

    let group: MenuHub | undefined = byId.get(item.hub.id);

    if (!group) {
      group = { hub: item.hub, items: [] };
      byId.set(item.hub.id, group);
      hubs.push(group);
    }

    group.items.push(item);
  }

  return hubs;
}

/**
 * How a product in the products menu matched a search query, best first.
 * Title matches outrank curated keywords, which outrank hub titles, which
 * outrank descriptions — so typing a product's own name always puts that
 * product first, ahead of products that merely mention the word in their
 * description.
 */
export enum MenuSearchMatchRank {
  /** The whole title: "services", "service", "oncall", "on-call". */
  TitleExact = 0,
  /** The title starts with the query: "servi", "storage", "docker" -> "Docker Swarm". */
  TitlePrefix = 1,
  /** Every query word starts (or is singular/plural of) a word of the title. */
  TitleWords = 2,
  /** A curated keyword matches the whole query: "k8s", "rum", "error" -> "errors". */
  KeywordExact = 3,
  /** A keyword starts with the query, or holds every query word at word starts. */
  KeywordWords = 4,
  /** The hub title matches the query: "Containers & Clusters", "Hosts & Network". */
  Hub = 5,
  /** Every query word starts (or is singular/plural of) a word of the description. */
  DescriptionWords = 6,
  /** Mid-word substring inside the title ("forms" in "App Platforms"). */
  TitleSubstring = 7,
  /**
   * Substring inside a keyword, hub or description for scripts written without
   * spaces between words (Chinese, Japanese, Thai, etc.).
   */
  ScriptSubstring = 8,
  /** Title initials ("sm" -> "Scheduled Maintenance"). Fallback only. */
  TitleInitials = 9,
  /** Typo in a title or keyword word ("servcies" -> "Services"). Fallback only. */
  Typo = 10,
  /**
   * Mid-word substring inside a keyword, hub or description ("blade" ->
   * "FlashBlade"). Fallback only, for queries of 4+ characters.
   */
  FieldSubstring = 11,
}

export interface MenuSearchMatch {
  item: MoreMenuItem;
  rank: MenuSearchMatchRank;
  /** Higher is better. */
  score: number;
}

const MENU_SEARCH_FALLBACK_RANKS: ReadonlySet<MenuSearchMatchRank> =
  new Set<MenuSearchMatchRank>([
    MenuSearchMatchRank.TitleInitials,
    MenuSearchMatchRank.Typo,
    MenuSearchMatchRank.FieldSubstring,
  ]);

// Scripts where words are written without spaces between them.
const NON_SPACE_SCRIPT: RegExp =
  /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Thai}\p{Script=Lao}\p{Script=Khmer}\p{Script=Myanmar}]/u;

// Shortest Latin/spaced query allowed to match mid-word inside a title.
const TITLE_SUBSTRING_MIN_LENGTH: number = 3;

// Shortest Latin/spaced query allowed for mid-word keyword/hub/description fallback.
const FIELD_SUBSTRING_MIN_LENGTH: number = 4;

// Shortest query word whose plural or singular counts as the same word.
const SAME_WORD_MIN_LENGTH: number = 3;

// Shortest query word where a typo is forgiven ("form" must not match "from").
const TYPO_MIN_LENGTH: number = 5;

const SCORE_TITLE_EXACT: number = 100;
const SCORE_TITLE_LITERAL_BONUS: number = 2;
const SCORE_TITLE_PREFIX: number = 90;
const SCORE_TITLE_WORDS: number = 80;
const SCORE_TITLE_EXACT_WORD_SET_BONUS: number = 4;
const SCORE_KEYWORD_EXACT: number = 70;
const SCORE_KEYWORD_LITERAL_BONUS: number = 2;
const SCORE_KEYWORD_WORDS: number = 60;
const SCORE_KEYWORD_PREFIX_BONUS: number = 4;
const SCORE_HUB_EXACT: number = 55;
const SCORE_HUB_LITERAL_BONUS: number = 1;
const SCORE_HUB_PREFIX: number = 52;
const SCORE_HUB_WORDS: number = 50;
const SCORE_DESCRIPTION_WORDS: number = 40;
const SCORE_DESCRIPTION_PHRASE_BONUS: number = 4;
const SCORE_TITLE_SUBSTRING: number = 32;
const SCORE_SCRIPT_KEYWORD_SUBSTRING: number = 28;
const SCORE_SCRIPT_HUB_SUBSTRING: number = 26;
const SCORE_SCRIPT_DESCRIPTION_SUBSTRING: number = 24;
const SCORE_TITLE_INITIALS: number = 20;
const SCORE_TITLE_TYPO: number = 18;
const SCORE_SHORT_TITLE_SUBSTRING: number = 16;
const SCORE_KEYWORD_TYPO: number = 15;
const SCORE_FALLBACK_KEYWORD_SUBSTRING: number = 14;
const SCORE_FALLBACK_HUB_SUBSTRING: number = 13;
const SCORE_FALLBACK_DESCRIPTION_SUBSTRING: number = 12;

interface PreparedSearchText {
  words: Array<string>;
  variants: Array<Array<string>>;
  compact: string;
  spaced: string;
}

const prepareSearchText: (text: string) => PreparedSearchText = (
  text: string,
): PreparedSearchText => {
  const normalized: string = normalizePaletteQuery(text);
  const words: Array<string> = normalized ? normalized.split(" ") : [];

  return {
    words,
    variants: words.map((word: string): Array<string> => {
      return getWordVariants(word);
    }),
    compact: words.join(""),
    spaced: words.join(" "),
  };
};

const prepareUniqueTexts: (
  texts: ReadonlyArray<string>,
) => Array<PreparedSearchText> = (
  texts: ReadonlyArray<string>,
): Array<PreparedSearchText> => {
  const seen: Set<string> = new Set();
  const prepared: Array<PreparedSearchText> = [];

  for (const text of texts) {
    if (!text) {
      continue;
    }

    const entry: PreparedSearchText = prepareSearchText(text);

    if (entry.words.length === 0 || seen.has(entry.spaced)) {
      continue;
    }

    seen.add(entry.spaced);
    prepared.push(entry);
  }

  return prepared;
};

const searchWordMatches: (
  token: string,
  tokenVariants: Array<string>,
  word: string,
  wordVariants: Array<string>,
) => boolean = (
  token: string,
  tokenVariants: Array<string>,
  word: string,
  wordVariants: Array<string>,
): boolean => {
  if (word.startsWith(token)) {
    return true;
  }

  return (
    token.length >= SAME_WORD_MIN_LENGTH &&
    isSameWord(token, word, tokenVariants, wordVariants)
  );
};

const preparedTextHasWord: (
  text: PreparedSearchText,
  token: string,
  tokenVariants: Array<string>,
) => boolean = (
  text: PreparedSearchText,
  token: string,
  tokenVariants: Array<string>,
): boolean => {
  return text.words.some((word: string, index: number): boolean => {
    return searchWordMatches(
      token,
      tokenVariants,
      word,
      text.variants[index] || [],
    );
  });
};

const preparedTextHasEveryWord: (
  text: PreparedSearchText,
  query: PreparedSearchText,
) => boolean = (
  text: PreparedSearchText,
  query: PreparedSearchText,
): boolean => {
  return query.words.every((token: string, index: number): boolean => {
    return preparedTextHasWord(text, token, query.variants[index] || []);
  });
};

const isSameWordSequence: (
  text: PreparedSearchText,
  query: PreparedSearchText,
) => boolean = (
  text: PreparedSearchText,
  query: PreparedSearchText,
): boolean => {
  return (
    text.words.length === query.words.length &&
    text.words.every((word: string, index: number): boolean => {
      return isSameWord(
        query.words[index]!,
        word,
        query.variants[index],
        text.variants[index],
      );
    })
  );
};

const isSameWordSet: (
  text: PreparedSearchText,
  query: PreparedSearchText,
) => boolean = (
  text: PreparedSearchText,
  query: PreparedSearchText,
): boolean => {
  return (
    text.words.length === query.words.length &&
    text.words.every((word: string, index: number): boolean => {
      return query.words.some((token: string, queryIndex: number): boolean => {
        return isSameWord(
          token,
          word,
          query.variants[queryIndex],
          text.variants[index],
        );
      });
    })
  );
};

const isNamePrefix: (
  name: PreparedSearchText,
  query: PreparedSearchText,
) => boolean = (
  name: PreparedSearchText,
  query: PreparedSearchText,
): boolean => {
  return (
    name.spaced.startsWith(query.spaced) ||
    isCompactWordPrefix(name.words, query.compact)
  );
};

const hasTypoMatch: (
  text: PreparedSearchText,
  query: PreparedSearchText,
) => boolean = (
  text: PreparedSearchText,
  query: PreparedSearchText,
): boolean => {
  let typoCount: number = 0;

  const matched: boolean = query.words.every(
    (token: string, index: number): boolean => {
      const variants: Array<string> = query.variants[index] || [];

      if (preparedTextHasWord(text, token, variants)) {
        return true;
      }

      if (
        token.length >= TYPO_MIN_LENGTH &&
        text.words.some((word: string): boolean => {
          return matchWordWithTypo(token, word);
        })
      ) {
        typoCount++;
        return true;
      }

      return false;
    },
  );

  return matched && typoCount > 0;
};

interface PreparedMenuItem {
  item: MoreMenuItem;
  titles: Array<PreparedSearchText>;
  keywords: Array<PreparedSearchText>;
  hubs: Array<PreparedSearchText>;
  descriptions: Array<PreparedSearchText>;
}

const prepareMenuItem: (
  item: MoreMenuItem,
  lookUp: MenuWordLookup,
) => PreparedMenuItem = (
  item: MoreMenuItem,
  lookUp: MenuWordLookup,
): PreparedMenuItem => {
  return {
    item,
    titles: prepareUniqueTexts([getItemTitle(item, lookUp), item.title]),
    keywords: prepareUniqueTexts(item.keywords || []),
    hubs: item.hub
      ? prepareUniqueTexts([getHubTitle(item.hub, lookUp), item.hub.title])
      : [],
    descriptions: prepareUniqueTexts([
      getItemDescription(item, lookUp),
      item.description,
    ]),
  };
};

const matchPreparedMenuItem: (
  prepared: PreparedMenuItem,
  query: PreparedSearchText,
) => MenuSearchMatch | null = (
  prepared: PreparedMenuItem,
  query: PreparedSearchText,
): MenuSearchMatch | null => {
  // 1. Title: exact > prefix > all query words.
  let bestTitleMatch: MenuSearchMatch | null = null;

  for (const title of prepared.titles) {
    let candidate: MenuSearchMatch | null = null;

    if (title.compact === query.compact) {
      candidate = {
        item: prepared.item,
        rank: MenuSearchMatchRank.TitleExact,
        score: SCORE_TITLE_EXACT + SCORE_TITLE_LITERAL_BONUS,
      };
    } else if (isSameWordSequence(title, query)) {
      candidate = {
        item: prepared.item,
        rank: MenuSearchMatchRank.TitleExact,
        score: SCORE_TITLE_EXACT,
      };
    } else if (isNamePrefix(title, query)) {
      candidate = {
        item: prepared.item,
        rank: MenuSearchMatchRank.TitlePrefix,
        score: SCORE_TITLE_PREFIX,
      };
    } else if (preparedTextHasEveryWord(title, query)) {
      candidate = {
        item: prepared.item,
        rank: MenuSearchMatchRank.TitleWords,
        score:
          SCORE_TITLE_WORDS +
          (isSameWordSet(title, query) ? SCORE_TITLE_EXACT_WORD_SET_BONUS : 0),
      };
    }

    if (
      candidate &&
      (!bestTitleMatch || candidate.score > bestTitleMatch.score)
    ) {
      bestTitleMatch = candidate;
    }
  }

  if (bestTitleMatch) {
    return bestTitleMatch;
  }

  // 2. Keywords: exact > prefix > all query words.
  let bestKeywordMatch: MenuSearchMatch | null = null;

  for (const keyword of prepared.keywords) {
    let candidate: MenuSearchMatch | null = null;

    if (keyword.compact === query.compact) {
      candidate = {
        item: prepared.item,
        rank: MenuSearchMatchRank.KeywordExact,
        score: SCORE_KEYWORD_EXACT + SCORE_KEYWORD_LITERAL_BONUS,
      };
    } else if (isSameWordSequence(keyword, query)) {
      candidate = {
        item: prepared.item,
        rank: MenuSearchMatchRank.KeywordExact,
        score: SCORE_KEYWORD_EXACT,
      };
    } else if (isNamePrefix(keyword, query)) {
      candidate = {
        item: prepared.item,
        rank: MenuSearchMatchRank.KeywordWords,
        score: SCORE_KEYWORD_WORDS + SCORE_KEYWORD_PREFIX_BONUS,
      };
    } else if (preparedTextHasEveryWord(keyword, query)) {
      candidate = {
        item: prepared.item,
        rank: MenuSearchMatchRank.KeywordWords,
        score: SCORE_KEYWORD_WORDS,
      };
    }

    if (
      candidate &&
      (!bestKeywordMatch || candidate.score > bestKeywordMatch.score)
    ) {
      bestKeywordMatch = candidate;
    }
  }

  if (bestKeywordMatch) {
    return bestKeywordMatch;
  }

  // 3. Hub title: exact > prefix > all query words.
  let bestHubMatch: MenuSearchMatch | null = null;

  for (const hub of prepared.hubs) {
    let candidate: MenuSearchMatch | null = null;

    if (hub.compact === query.compact) {
      candidate = {
        item: prepared.item,
        rank: MenuSearchMatchRank.Hub,
        score: SCORE_HUB_EXACT + SCORE_HUB_LITERAL_BONUS,
      };
    } else if (isSameWordSequence(hub, query)) {
      candidate = {
        item: prepared.item,
        rank: MenuSearchMatchRank.Hub,
        score: SCORE_HUB_EXACT,
      };
    } else if (isNamePrefix(hub, query)) {
      candidate = {
        item: prepared.item,
        rank: MenuSearchMatchRank.Hub,
        score: SCORE_HUB_PREFIX,
      };
    } else if (preparedTextHasEveryWord(hub, query)) {
      candidate = {
        item: prepared.item,
        rank: MenuSearchMatchRank.Hub,
        score: SCORE_HUB_WORDS,
      };
    }

    if (candidate && (!bestHubMatch || candidate.score > bestHubMatch.score)) {
      bestHubMatch = candidate;
    }
  }

  if (bestHubMatch) {
    return bestHubMatch;
  }

  // 4. Description: every query word starts (or matches singular/plural of) a word.
  let bestDescriptionMatch: MenuSearchMatch | null = null;

  for (const description of prepared.descriptions) {
    if (!preparedTextHasEveryWord(description, query)) {
      continue;
    }

    const isPhrase: boolean = description.spaced.includes(query.spaced);
    const candidate: MenuSearchMatch = {
      item: prepared.item,
      rank: MenuSearchMatchRank.DescriptionWords,
      score:
        SCORE_DESCRIPTION_WORDS +
        (isPhrase ? SCORE_DESCRIPTION_PHRASE_BONUS : 0),
    };

    if (!bestDescriptionMatch || candidate.score > bestDescriptionMatch.score) {
      bestDescriptionMatch = candidate;
    }
  }

  if (bestDescriptionMatch) {
    return bestDescriptionMatch;
  }

  const isNonSpaceScript: boolean = NON_SPACE_SCRIPT.test(query.compact);

  // 5. Mid-word substring inside the title ("forms" in "App Platforms").
  if (query.compact.length >= TITLE_SUBSTRING_MIN_LENGTH || isNonSpaceScript) {
    for (const title of prepared.titles) {
      if (
        title.spaced.includes(query.spaced) ||
        title.compact.includes(query.compact)
      ) {
        return {
          item: prepared.item,
          rank: MenuSearchMatchRank.TitleSubstring,
          score: SCORE_TITLE_SUBSTRING,
        };
      }
    }
  }

  // 6. Non-space-delimited scripts (Chinese, Japanese, Thai): substrings in other fields.
  if (isNonSpaceScript) {
    if (
      prepared.keywords.some((keyword: PreparedSearchText): boolean => {
        return (
          keyword.spaced.includes(query.spaced) ||
          keyword.compact.includes(query.compact)
        );
      })
    ) {
      return {
        item: prepared.item,
        rank: MenuSearchMatchRank.ScriptSubstring,
        score: SCORE_SCRIPT_KEYWORD_SUBSTRING,
      };
    }

    if (
      prepared.hubs.some((hub: PreparedSearchText): boolean => {
        return (
          hub.spaced.includes(query.spaced) ||
          hub.compact.includes(query.compact)
        );
      })
    ) {
      return {
        item: prepared.item,
        rank: MenuSearchMatchRank.ScriptSubstring,
        score: SCORE_SCRIPT_HUB_SUBSTRING,
      };
    }

    if (
      prepared.descriptions.some((description: PreparedSearchText): boolean => {
        return (
          description.spaced.includes(query.spaced) ||
          description.compact.includes(query.compact)
        );
      })
    ) {
      return {
        item: prepared.item,
        rank: MenuSearchMatchRank.ScriptSubstring,
        score: SCORE_SCRIPT_DESCRIPTION_SUBSTRING,
      };
    }
  }

  // Fallbacks from here on: offered only when no product matched directly.

  // 7. Title initials ("sm" -> "Scheduled Maintenance").
  if (query.words.length === 1 && query.compact.length >= 2) {
    for (const title of prepared.titles) {
      if (title.words.length < 2) {
        continue;
      }

      const initials: string = title.words
        .map((word: string): string => {
          return word.charAt(0);
        })
        .join("");

      if (initials.startsWith(query.compact)) {
        return {
          item: prepared.item,
          rank: MenuSearchMatchRank.TitleInitials,
          score: SCORE_TITLE_INITIALS,
        };
      }
    }
  }

  // 8. Typo in a title or keyword word ("servcies" -> "Services").
  if (
    prepared.titles.some((title: PreparedSearchText): boolean => {
      return hasTypoMatch(title, query);
    })
  ) {
    return {
      item: prepared.item,
      rank: MenuSearchMatchRank.Typo,
      score: SCORE_TITLE_TYPO,
    };
  }

  if (
    prepared.keywords.some((keyword: PreparedSearchText): boolean => {
      return hasTypoMatch(keyword, query);
    })
  ) {
    return {
      item: prepared.item,
      rank: MenuSearchMatchRank.Typo,
      score: SCORE_KEYWORD_TYPO,
    };
  }

  // 9. Short (1-2 char) mid-word title substring when no word-start matched.
  if (query.compact.length < TITLE_SUBSTRING_MIN_LENGTH && !isNonSpaceScript) {
    for (const title of prepared.titles) {
      if (
        title.spaced.includes(query.spaced) ||
        title.compact.includes(query.compact)
      ) {
        return {
          item: prepared.item,
          rank: MenuSearchMatchRank.FieldSubstring,
          score: SCORE_SHORT_TITLE_SUBSTRING,
        };
      }
    }
  }

  // 10. Mid-word substring in a keyword, hub or description ("blade" -> "FlashBlade").
  if (query.compact.length >= FIELD_SUBSTRING_MIN_LENGTH) {
    if (
      prepared.keywords.some((keyword: PreparedSearchText): boolean => {
        return (
          keyword.spaced.includes(query.spaced) ||
          keyword.compact.includes(query.compact)
        );
      })
    ) {
      return {
        item: prepared.item,
        rank: MenuSearchMatchRank.FieldSubstring,
        score: SCORE_FALLBACK_KEYWORD_SUBSTRING,
      };
    }

    if (
      prepared.hubs.some((hub: PreparedSearchText): boolean => {
        return (
          hub.spaced.includes(query.spaced) ||
          hub.compact.includes(query.compact)
        );
      })
    ) {
      return {
        item: prepared.item,
        rank: MenuSearchMatchRank.FieldSubstring,
        score: SCORE_FALLBACK_HUB_SUBSTRING,
      };
    }

    if (
      prepared.descriptions.some((description: PreparedSearchText): boolean => {
        return description.spaced.includes(query.spaced);
      })
    ) {
      return {
        item: prepared.item,
        rank: MenuSearchMatchRank.FieldSubstring,
        score: SCORE_FALLBACK_DESCRIPTION_SUBSTRING,
      };
    }
  }

  return null;
};

/**
 * How one products-menu item matches `query`, or null when it does not match.
 * Searches the item's words as drawn (in the reader's language) and as handed
 * over, along with its keywords and hub title, ranking title matches above
 * keywords, hubs and descriptions.
 */
export function matchMenuItem(
  item: MoreMenuItem,
  query: string,
  lookUp: MenuWordLookup,
): MenuSearchMatch | null {
  if (query.trim().length === 0) {
    return {
      item,
      rank: MenuSearchMatchRank.TitleExact,
      score: 0,
    };
  }

  const preparedQuery: PreparedSearchText = prepareSearchText(query);

  if (preparedQuery.words.length === 0) {
    return null;
  }

  return matchPreparedMenuItem(prepareMenuItem(item, lookUp), preparedQuery);
}

/**
 * Filter and rank products-menu items against `query`, best match first.
 * Ties keep the catalog's own order (so products in use stay ahead of unused
 * ones, and listed products stay ahead of hidden ones). Fallbacks (initials,
 * typos, mid-word non-title substrings) are offered only when no item matches
 * directly.
 */
export function searchMenuItems(
  items: ReadonlyArray<MoreMenuItem>,
  query: string,
  lookUp: MenuWordLookup,
): Array<MoreMenuItem> {
  if (query.trim().length === 0) {
    return [...items];
  }

  const preparedQuery: PreparedSearchText = prepareSearchText(query);

  if (preparedQuery.words.length === 0) {
    return [];
  }

  interface IndexedMenuMatch {
    match: MenuSearchMatch;
    index: number;
  }

  const matches: Array<IndexedMenuMatch> = [];

  items.forEach((item: MoreMenuItem, index: number): void => {
    const match: MenuSearchMatch | null = matchPreparedMenuItem(
      prepareMenuItem(item, lookUp),
      preparedQuery,
    );

    if (match) {
      matches.push({ match, index });
    }
  });

  const hasDirectMatch: boolean = matches.some(
    (entry: IndexedMenuMatch): boolean => {
      return !MENU_SEARCH_FALLBACK_RANKS.has(entry.match.rank);
    },
  );

  return matches
    .filter((entry: IndexedMenuMatch): boolean => {
      return (
        !hasDirectMatch || !MENU_SEARCH_FALLBACK_RANKS.has(entry.match.rank)
      );
    })
    .sort((a: IndexedMenuMatch, b: IndexedMenuMatch): number => {
      if (b.match.score !== a.match.score) {
        return b.match.score - a.match.score;
      }

      return a.index - b.index;
    })
    .map((entry: IndexedMenuMatch): MoreMenuItem => {
      return entry.match.item;
    });
}

/*
 * Whether a product matches what was typed into the menu's search: its
 * words as drawn - so a German admin finds Users by typing "Benutzer" - and
 * as handed over, with its hub title and keywords, so both hub names
 * ("containers", "virtualization", "storage") and familiar product acronyms
 * find it whatever the language.
 */
export function doesItemMatchSearch(
  item: MoreMenuItem,
  query: string,
  lookUp: MenuWordLookup,
): boolean {
  return matchMenuItem(item, query, lookUp) !== null;
}

/*
 * Products grouped by category, in the order each category first appears in
 * the catalog: the catalog's own order is the order people see.
 */
export function groupItemsByCategory(
  items: ReadonlyArray<MoreMenuItem>,
): Array<MenuCategory> {
  const categories: Array<MenuCategory> = [];
  const byTitle: Map<string, MenuCategory> = new Map();

  for (const item of items) {
    const title: string = categoryOf(item);
    let category: MenuCategory | undefined = byTitle.get(title);

    if (!category) {
      category = { title, items: [] };
      byTitle.set(title, category);
      categories.push(category);
    }

    category.items.push(item);
  }

  return categories;
}

/*
 * Which categories are open.
 *
 * The maintainer asked to "reduce decision / choice paralysis as much as
 * possible: show people as few options as possible". The Dashboard's products
 * menu used to open on every one of its 40-odd products, each a card with a
 * two-line description, so someone looking for Incidents read past
 * Kubernetes, Proxmox and Ceph to find it.
 *
 * So a menu that names the categories it opens on (the Dashboard names
 * Essentials) draws every category as a row that folds: its name, how many
 * products it holds and what they are called. One click, or Enter, opens it
 * or folds it again. Nothing is removed: search ignores folding and finds
 * every product, and the category holding the page the user is on opens by
 * itself, so the menu always shows where they are.
 *
 * The categories a menu names open with it, every time. The maintainer asked
 * to "always have Essentials expanded by default": they are the products a
 * problem flows through, and the reason most people open the menu. Then to
 * have Essentials "in this group as well and have it open by default and not
 * collapsed": a row of the same list as every other category, which folds
 * like the others. Folding it lasts until the menu closes. It is never
 * remembered, so one stray click does not hide the essentials on every later
 * visit, and a fold of them remembered from before, when a fold of Essentials
 * was remembered like any other, is ignored.
 *
 * Every other category starts folded. What someone opens or folds among them
 * is remembered on their browser, so a team that lives in Infrastructure
 * does not open it again on every visit. A menu that names no categories
 * (the Admin Dashboard's six entries) shows every category open, with
 * nothing to fold, as before.
 */
export interface CategoryFoldState {
  // The categories that open with the menu. Every other one starts folded.
  openByDefault: ReadonlyArray<string>;
  // The categories holding the page the user is on.
  holdingCurrentPage: ReadonlyArray<string>;
  // What this person opened or folded before, on this browser.
  remembered: ReadonlyMap<string, boolean>;
  // What they opened or folded since this menu was opened.
  chosenNow: ReadonlyMap<string, boolean>;
}

/*
 * Whether opening or folding the category is remembered on the browser: not
 * for the categories the menu opens on, which open with the next menu
 * whatever was done to them in this one.
 */
export function isCategoryFoldRemembered(
  category: string,
  state: CategoryFoldState,
): boolean {
  return !state.openByDefault.includes(category);
}

/*
 * A choice made in this menu wins, for every category. Otherwise a category
 * the menu opens on is open, whatever was remembered; so is the category of
 * the page the user is on, which must never be folded away when the menu
 * opens; then what they chose last time holds; otherwise it is folded.
 */
export function isCategoryOpen(
  category: string,
  state: CategoryFoldState,
): boolean {
  const chosenNow: boolean | undefined = state.chosenNow.get(category);

  if (chosenNow !== undefined) {
    return chosenNow;
  }

  if (state.openByDefault.includes(category)) {
    return true;
  }

  if (state.holdingCurrentPage.includes(category)) {
    return true;
  }

  const remembered: boolean | undefined = state.remembered.get(category);

  if (remembered !== undefined) {
    return remembered;
  }

  return false;
}

/*
 * Category title -> open (true) or folded (false), for the categories the
 * person opened or folded themselves (never the ones the menu opens on). Per
 * browser: it is a convenience, so a private window, blocked storage or a
 * damaged value just means the defaults.
 */
export const CATEGORY_FOLDS_STORAGE_KEY: string =
  "oneuptime-navbar-product-categories";

export function readRememberedCategoryFolds(): Map<string, boolean> {
  const folds: Map<string, boolean> = new Map();

  try {
    if (typeof window === "undefined" || !window.localStorage) {
      return folds;
    }

    const raw: string | null = window.localStorage.getItem(
      CATEGORY_FOLDS_STORAGE_KEY,
    );

    if (!raw) {
      return folds;
    }

    const parsed: unknown = JSON.parse(raw);

    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return folds;
    }

    for (const [category, isOpen] of Object.entries(parsed)) {
      if (typeof isOpen === "boolean") {
        folds.set(category, isOpen);
      }
    }
  } catch {
    // Storage blocked (private mode, a sandboxed frame) or bad JSON.
    return new Map();
  }

  return folds;
}

export function rememberCategoryFold(category: string, isOpen: boolean): void {
  try {
    if (typeof window === "undefined" || !window.localStorage) {
      return;
    }

    const folds: Map<string, boolean> = readRememberedCategoryFolds();
    folds.set(category, isOpen);

    window.localStorage.setItem(
      CATEGORY_FOLDS_STORAGE_KEY,
      JSON.stringify(Object.fromEntries(folds)),
    );
  } catch {
    // Storage blocked or full: the choice still holds while the menu is open.
  }
}

export interface CategoryFolds {
  /*
   * Whether categories fold at all, each with a row that folds and opens
   * it: false for a menu that names no categories to open on.
   */
  isEnabled: boolean;
  isOpen: (category: string) => boolean;
  /*
   * Open a folded category, or fold an open one. The choice is remembered,
   * but for the categories the menu opens on: those open with the next menu
   * again. In a menu that folds nothing, it does nothing.
   */
  toggle: (category: string) => void;
  /*
   * Open or fold a list of categories at once (for example Expand all /
   * Collapse all). Categories the menu opens on update for this open menu
   * without writing to browser memory, matching toggle().
   */
  setAllOpen: (categories: ReadonlyArray<string>, isOpen: boolean) => void;
}

/*
 * The fold state of one open menu. Call it in the component that mounts when
 * the menu opens, so each opening starts from the categories it opens on,
 * the remembered choices and the page the user is on now.
 */
export function useCategoryFolds(
  items: ReadonlyArray<MoreMenuItem>,
  categoriesOpenByDefault: ReadonlyArray<string> | undefined,
): CategoryFolds {
  const isEnabled: boolean = Boolean(categoriesOpenByDefault);

  const [remembered] = useState<Map<string, boolean>>(() => {
    return isEnabled ? readRememberedCategoryFolds() : new Map();
  });

  const [chosenNow, setChosenNow] = useState<Map<string, boolean>>(() => {
    return new Map();
  });

  const holdingCurrentPage: Array<string> = items
    .filter((item: MoreMenuItem): boolean => {
      return isMoreMenuItemActive(item);
    })
    .map(categoryOf);

  const state: CategoryFoldState = {
    openByDefault: categoriesOpenByDefault || [],
    holdingCurrentPage,
    remembered,
    chosenNow,
  };

  const isOpen: (category: string) => boolean = (category: string): boolean => {
    return !isEnabled || isCategoryOpen(category, state);
  };

  const toggle: (category: string) => void = (category: string): void => {
    if (!isEnabled) {
      return;
    }

    const nextIsOpen: boolean = !isCategoryOpen(category, state);

    setChosenNow((previous: Map<string, boolean>) => {
      const next: Map<string, boolean> = new Map(previous);
      next.set(category, nextIsOpen);
      return next;
    });

    if (isCategoryFoldRemembered(category, state)) {
      rememberCategoryFold(category, nextIsOpen);
    }
  };

  const setAllOpen: (
    categories: ReadonlyArray<string>,
    nextIsOpen: boolean,
  ) => void = (
    categories: ReadonlyArray<string>,
    nextIsOpen: boolean,
  ): void => {
    if (!isEnabled) {
      return;
    }

    setChosenNow((previous: Map<string, boolean>) => {
      const next: Map<string, boolean> = new Map(previous);

      for (const category of categories) {
        next.set(category, nextIsOpen);
      }

      return next;
    });

    for (const category of categories) {
      if (isCategoryFoldRemembered(category, state)) {
        rememberCategoryFold(category, nextIsOpen);
      }
    }
  };

  return { isEnabled, isOpen, toggle, setAllOpen };
}

// The heading of the hidden products' row when the caller names none.
export const DEFAULT_HIDDEN_PRODUCTS_TITLE: string = "More products";

/*
 * The hidden products as the list holds them: each under the hidden row's
 * title in place of its own category, after every listed product, so the
 * row is the list's last one and folds, opens, searches and moves the
 * keyboard cursor the way a category does. The row's title is English
 * (NavBar's moreMenuHiddenTitle), looked up where it is drawn, whatever
 * the product's own category said of its words.
 */
export const getMenuItemsWithHidden: (data: {
  items: ReadonlyArray<MoreMenuItem>;
  hiddenItems?: ReadonlyArray<MoreMenuItem> | undefined;
  hiddenTitle: string;
}) => Array<MoreMenuItem> = (data: {
  items: ReadonlyArray<MoreMenuItem>;
  hiddenItems?: ReadonlyArray<MoreMenuItem> | undefined;
  hiddenTitle: string;
}): Array<MoreMenuItem> => {
  return [
    ...data.items,
    ...(data.hiddenItems || []).map((item: MoreMenuItem): MoreMenuItem => {
      return {
        ...item,
        category: data.hiddenTitle,
        isCategoryTranslated: false,
      };
    }),
  ];
};
