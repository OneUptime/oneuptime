import { describe, expect, test } from "@jest/globals";
import {
  getDefaultContext,
  I18nContext,
  runUnspelled,
  UnspelledSummary,
} from "../../FeatureSet/Dashboard/scripts/i18n/I18n";
import {
  NOT_SPELLED_WHOLE_FILE,
  UnspelledSentence,
} from "../../FeatureSet/Dashboard/scripts/i18n/UnspelledSentences";

/*
 * EVERY SENTENCE OF EN.JSON IS ONE THE CODE SPELLS, OR ONE KEPT ON PURPOSE
 * (#12562).
 *
 * A production build loads a sentence no code spells whole with every
 * language's core, before the first render, since it cannot tell which
 * area draws it (Common/UI/esbuild-locale-areas.js). npm run i18n:extract
 * adds the sentences the code gives and takes none out, so each sentence a
 * change reworded stayed in every locale: 2,540 of them were 0.5 MB of
 * German's core, downloaded and parsed before every German reader's first
 * page. They are gone, and this holds the rest to the list of those kept
 * on purpose - put together while the page runs, short names that may
 * come as data, or spelled by tests alone - so none joins them unseen.
 *
 * Here the report runs over the repository as npm run i18n:unspelled does,
 * changing nothing.
 */

const FIX: string = `Run \`npm run i18n:unspelled\` in packages/App/FeatureSet/Dashboard. Take a sentence the code no longer uses out of every locale with \`npm run i18n:unspelled -- --remove\`, which also takes a listed sentence the code spells again off i18n/${NOT_SPELLED_WHOLE_FILE}. A sentence the page puts together while it runs, or is sent as data: spell it whole where it is looked up, or add it to i18n/${NOT_SPELLED_WHOLE_FILE} (src/Locales/README.md).`;

describe("the sentences of en.json no code spells whole", () => {
  /*
   * The extractor's whole scan and every script of the repository read:
   * a minute or so on a development machine, more on a slow runner.
   */
  const WHOLE_SCAN_TIMEOUT_IN_MS: number = 600000;

  test(
    "are each kept on purpose, and every one kept is still one",
    () => {
      const printed: Array<string> = [];
      const context: I18nContext = {
        ...getDefaultContext(),
        write: (text: string): void => {
          printed.push(text);
        },
      };
      const summary: UnspelledSummary = runUnspelled(context);

      expect({
        fix: FIX,
        notKept: summary.report.unspelled
          .filter((entry: UnspelledSentence): boolean => {
            return !entry.isListed;
          })
          .map((entry: UnspelledSentence): string => {
            return entry.sentence;
          }),
        keptButSpelled: summary.report.staleListed,
      }).toEqual({ fix: FIX, notKept: [], keptButSpelled: [] });
      expect(summary.exitCode).toBe(0);
    },
    WHOLE_SCAN_TIMEOUT_IN_MS,
  );
});
