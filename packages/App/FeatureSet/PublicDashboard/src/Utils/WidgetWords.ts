import {
  isLazyLoadableLanguageCode,
  LoadedLocale,
  loadLocale,
} from "../../../Dashboard/src/Utils/I18nLocaleLoader";
import { withNoBreakSpacesInLocale } from "Common/Types/NoBreakSpaces";
import {
  addVisitorWords,
  changeVisitorLanguage,
} from "Common/UI/Utils/VisitorLanguage";
/*
 * The page's own words, in place before a widget's join them. The board
 * needs them as the entry does, so the build gives them a file both load:
 * one a browser keeps across a release that did not change them, where the
 * entry is new with each.
 */
import "./i18n";

/*
 * THE WIDGETS' WORDS, IN THE LANGUAGE THE VISITOR READS (#22102).
 *
 * This page's own locale files (src/Locales) hold what it words itself: its
 * toolbar, its sign-in pages, its error pages. The widgets on its board are
 * the Dashboard's, and so are their words - "No incidents found", a list's
 * "Title" and "State" - in the Dashboard's locale files. The board loads
 * them from there, in the one language its visitor reads, with its code
 * (App.tsx), so its first frame is in that language. A page without a
 * board loads none.
 *
 * The build ships of each language only the words this page's code spells
 * (../../widget-locales.js). English needs none: the key of each word is
 * its English.
 */

/*
 * A few of the Dashboard's words are nested, and code names one by its
 * path: t("markdownCallouts.note"). This page's i18next reads every key as
 * it is written, dots and all (VisitorLanguage), so each is kept under its
 * path.
 */
const wordsByPath: (
  locale: Record<string, unknown>,
  parent?: string,
) => Record<string, string> = (
  locale: Record<string, unknown>,
  parent: string = "",
): Record<string, string> => {
  const words: Record<string, string> = {};

  for (const [key, value] of Object.entries(locale)) {
    if (typeof value === "string") {
      words[`${parent}${key}`] = value;
    } else if (typeof value === "object" && value !== null) {
      Object.assign(
        words,
        wordsByPath(value as Record<string, unknown>, `${parent}${key}.`),
      );
    }
  }

  return words;
};

// Each language's words, while they load and once they have.
const loads: Map<string, Promise<void>> = new Map<string, Promise<void>>();

/*
 * Loads the widgets' words in a language, once. Always resolves: words that
 * do not arrive leave the widgets in English, as they leave the Dashboard,
 * and are asked for again the next time.
 */
export const loadWidgetWords: (language: string) => Promise<void> = (
  language: string,
): Promise<void> => {
  if (!isLazyLoadableLanguageCode(language)) {
    return Promise.resolve();
  }

  const loading: Promise<void> | undefined = loads.get(language);

  if (loading) {
    return loading;
  }

  const load: Promise<void> = loadLocale(language)
    .then((loaded: LoadedLocale): void => {
      addVisitorWords(
        language,
        wordsByPath(
          // The build sets them as the language sets a line; a test's import does not.
          loaded.noBreakSpacesSet
            ? loaded.resource
            : withNoBreakSpacesInLocale({ locale: loaded.resource, language }),
        ),
      );
    })
    .catch((): void => {
      loads.delete(language);
    });

  loads.set(language, load);

  return load;
};

// The language picked last: the words of two picks can arrive in either order.
let lastPicked: string = "";

/*
 * Shows the page in a language its visitor picked: the widgets' words
 * first, then the switch, so the toolbar and the board change together.
 */
export const showPageInLanguage: (language: string) => Promise<void> = async (
  language: string,
): Promise<void> => {
  lastPicked = language;

  await loadWidgetWords(language);

  if (lastPicked === language) {
    await changeVisitorLanguage(language);
  }
};
