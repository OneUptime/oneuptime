import { describe, expect, test } from "@jest/globals";
import { getFeedEventTypeLabel } from "Common/UI/Components/Feed/FeedOptions";
import fs from "fs";
import path from "path";
import {
  getDefaultContext,
  I18nContext,
  runUnspelled,
  UnspelledSummary,
} from "../../FeatureSet/Dashboard/scripts/i18n/I18n";
import { LocaleTree } from "../../FeatureSet/Dashboard/scripts/i18n/LocaleFiles";
import {
  getUnspelledReport,
  NOT_SPELLED_WHOLE_FILE,
  UnspelledReport,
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

/*
 * The report reads ee/ as well as packages/ (CODE_DIRECTORIES): the
 * Enterprise screens spell sentences of en.json too - custom roles, Team
 * Compliance, the audit log and its exports, the retention overrides. The
 * App Test job deletes ee/ before it runs (core is the Community Edition by
 * construction), and a directory that is not there is read as no code, so
 * there every sentence only ee/ spells would look spelled by none. Without
 * ee/ this holds what fewer files cannot get wrong - no sentence kept on
 * purpose is spelled again - and the Enterprise Edition Test workflow
 * (test.ee.yaml) runs it with ee/ present, where every sentence is held.
 */
const ENTERPRISE_PRESENT: boolean = fs.existsSync(
  path.join(getDefaultContext().repositoryRoot, "ee"),
);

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

      if (!ENTERPRISE_PRESENT) {
        expect({
          fix: FIX,
          keptButSpelled: summary.report.staleListed,
        }).toEqual({ fix: FIX, keptButSpelled: [] });
        return;
      }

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

/*
 * A FEED'S EVENT TYPE LABELS ARE NEVER TAKEN OUT (#12562).
 *
 * The event type filter of every activity feed labels each event type by
 * its name (getFeedEventTypeLabel: DockerSwarmClusterCreated reads "Docker
 * Swarm Cluster Created", ServiceLevelObjectiveCreated "SLO Created") and
 * looks the label up whole, so no code spells one. --remove took eleven of
 * them out of every locale while the report did not read names. Here the
 * report reads the feeds' models alone, and counts every label of every
 * event type spelled: a new event type's label is the moment its model
 * names it, and --remove leaves it.
 */
describe("a feed's event type labels", () => {
  const MODELS_DIRECTORY: string = "packages/Common/Models/DatabaseModels";

  const getFeedEventTypeLabels: (repositoryRoot: string) => Array<string> = (
    repositoryRoot: string,
  ): Array<string> => {
    const labels: Set<string> = new Set<string>();
    const directory: string = path.join(repositoryRoot, MODELS_DIRECTORY);

    for (const file of fs.readdirSync(directory).sort()) {
      if (!file.endsWith(".ts")) {
        continue;
      }

      const source: string = fs.readFileSync(
        path.join(directory, file),
        "utf8",
      );
      const enumNames: Array<string> = Array.from(
        source.matchAll(/export enum (\w+FeedEventType)\b/g),
        (match: RegExpMatchArray): string => {
          return match[1] as string;
        },
      );

      if (enumNames.length === 0) {
        continue;
      }

      // The values the model exports: loaded, not parsed.
      // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
      const exported: Record<string, unknown> = require(
        path.join(directory, file.replace(/\.ts$/, "")),
      );

      for (const enumName of enumNames) {
        for (const value of Object.values(
          exported[enumName] as Record<string, string>,
        )) {
          labels.add(getFeedEventTypeLabel(value));
        }
      }
    }

    return Array.from(labels);
  };

  test("are each counted spelled by the report from the feeds' models alone, so --remove never takes one out", () => {
    const repositoryRoot: string = getDefaultContext().repositoryRoot;
    const labels: Array<string> = getFeedEventTypeLabels(repositoryRoot);

    // Every feed's: an empty scan would pass whatever the report did.
    expect(labels.length).toBeGreaterThan(200);
    expect(labels).toEqual(
      expect.arrayContaining([
        "Docker Swarm Cluster Created",
        "Burn Rate Rule Added",
        "Issue Fix Not Applied",
        "Video Call Transcript Added",
      ]),
    );

    const english: LocaleTree = {};

    for (const label of labels) {
      english[label] = label;
    }

    const report: UnspelledReport = getUnspelledReport({
      repositoryRoot: repositoryRoot,
      english: english,
      // Not the Dashboard's pages, which spell many labels whole: the models alone.
      sourceRoots: [],
      codeDirectories: [MODELS_DIRECTORY],
      listed: [],
    });

    expect(report.sentences).toBe(labels.length);
    expect(
      report.unspelled.map((entry: UnspelledSentence): string => {
        return entry.sentence;
      }),
    ).toEqual([]);
  });
});
