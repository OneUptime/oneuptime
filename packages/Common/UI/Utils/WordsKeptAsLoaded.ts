import type { ResourceKey, ResourceStore } from "i18next";

/*
 * A LANGUAGE'S WORDS, KEPT AS THEY WERE LOADED (#12588).
 *
 * i18next copies the words a backend hands it: BackendConnector.loaded adds
 * them with ResourceStore.addResourceBundle, whose `{ ...pack, ...resources }`
 * builds a new object of every entry. For a Dashboard language's core,
 * 23,862 to 27,866 entries, that took 18 to 32 ms of a server's core, and
 * longer on a phone's, on the main thread before the first render, since
 * Index.tsx waits for the language.
 *
 * A frontend's backend hands its words here before it answers i18next.
 * When the store holds no words of the language yet, as it holds none
 * before the language's first load, the words become the language's
 * bundle as they are, and i18next is handed nothing to copy: with no error
 * and no data, BackendConnector.loaded takes the language as loaded and
 * adds nothing. Words an area brings later are merged into them in place
 * (addResourceBundle with deep, Dashboard/src/Utils/LocaleAreas.ts), which
 * costs what the area's words do, not the core's.
 *
 * Words that come when the store already holds some of the language - a
 * reload, or words added before the language loaded - are handed back, for
 * i18next to merge as it always did, so none it holds is lost.
 */
export const keepWordsAsLoaded: (data: {
  // The store i18next handed the backend's init (services.resourceStore).
  store: ResourceStore | undefined;
  language: string;
  namespace: string;
  words: ResourceKey;
}) => ResourceKey | null = (data: {
  store: ResourceStore | undefined;
  language: string;
  namespace: string;
  words: ResourceKey;
}): ResourceKey | null => {
  const { store, language, namespace, words } = data;

  if (
    !store ||
    typeof words !== "object" ||
    words === null ||
    store.data[language]?.[namespace] !== undefined
  ) {
    return words;
  }

  store.data[language] = {
    ...store.data[language],
    [namespace]: words,
  };

  return null;
};
