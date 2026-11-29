// UX rule: Docs/ux/README.md#in-every-language
import { describe, expect, test } from "@jest/globals";
import { readDashboardLocale } from "Common/Tests/Helpers/DashboardLocales";
import {
  FEATURE_WORD_RULES,
  FeatureWordRule,
} from "Common/Tests/Helpers/OneWordPerThingRules";
import {
  ExtractedString,
  scanSourceRoots,
} from "../../FeatureSet/Dashboard/scripts/i18n/ExtractStrings";

/*
 * A FEATURE NAMES ITS THING WITH ONE WORD (#11569).
 *
 * A word can name two things in a language and be right for each: French
 * says "balise" for an HTML tag and a Microsoft Teams tag, "étiquette" for
 * a cloud's tag. What a reader must never meet is both words for one thing
 * on one page: Cloud > Tags titled its card "Étiquettes obligatoires",
 * buttons "Exiger une étiquette", and named its field "Clé de balise",
 * because the Tag Key key was the Schedules' and Cost Groups' too, which
 * said "balise" - in French, Danish and Persian. The Data Security pages
 * named a store's cloud tags both ways, and the session replay a page's
 * tags both ways, in Danish and Persian. The AI agent setup's Tag row said
 * the bare "Tag" key, a Microsoft Teams tag's too ("Balise", "Mærke",
 * "Marca", 標籤), beside its "Only change resources tagged ...", and
 * Chinese named a store's and a page's tags 标签 / 標籤 beside their "Tags",
 * 标记 / 標記.
 *
 * Each string the Dashboard's sources draw is read by the feature that
 * draws it (Components/<X> and Pages/<X> are feature X), as the extractor
 * finds it, and each feature's strings that name the thing
 * (OneWordPerThingRules' FEATURE_WORD_RULES) say one of a language's two
 * words, never both.
 */

const DASHBOARD_SOURCES: string = "packages/App/FeatureSet/Dashboard/src";

interface DrawnWithTheOtherWord {
  // Where it is drawn, under the Dashboard's src.
  file: string;
  text: string;
  why: string;
}

/*
 * A string a feature draws with the other word on purpose, left out where
 * it is drawn, and only there: the same key elsewhere is held.
 */
const DRAWN_WITH_THE_OTHER_WORD: ReadonlyArray<DrawnWithTheOtherWord> = [
  {
    file: "Components/Cloud/CostGroups/CloudCostGroupWords.ts",
    text: "Tag",
    why: "the cost group rule editor's Tag field, beside its Label field: the cloud word is the label's in French, until #11169 gives a cost tag a key of its own",
  },
];

// Each English the Dashboard's sources draw, with the features that draw it.
const FEATURES_OF: Map<string, Set<string>> = new Map<string, Set<string>>();

// The strings DRAWN_WITH_THE_OTHER_WORD names, as the sources draw them.
const LEFT_OUT: Set<string> = new Set<string>();

for (const entry of scanSourceRoots([
  { directory: DASHBOARD_SOURCES, kind: "ui" },
]).strings as Array<ExtractedString>) {
  const where: string = entry.file.slice(DASHBOARD_SOURCES.length + 1);

  if (
    DRAWN_WITH_THE_OTHER_WORD.some((drawn: DrawnWithTheOtherWord): boolean => {
      return drawn.file === where && drawn.text === entry.text;
    })
  ) {
    LEFT_OUT.add(`${where}: ${entry.text}`);
    continue;
  }

  const parts: Array<string> = where.split("/");
  const feature: string =
    parts.length > 2 && (parts[0] === "Components" || parts[0] === "Pages")
      ? parts[1]!
      : parts[0]!;
  const features: Set<string> = FEATURES_OF.get(entry.text) || new Set();

  features.add(feature);
  FEATURES_OF.set(entry.text, features);
}

// What a text says in words: a placeholder's name and code are not words.
const NOT_WORDS: RegExp = /\{\{[^{}]*\}\}|`[^`]*`/g;

interface FeatureWords {
  word: Array<string>;
  other: Array<string>;
}

// For each feature, its strings that name the thing, by the word they say.
function wordsByFeature(
  rule: FeatureWordRule,
  words: Record<string, string>,
): Map<string, FeatureWords> {
  const english: Record<string, string> = readDashboardLocale("en");
  const byFeature: Map<string, FeatureWords> = new Map<string, FeatureWords>();

  for (const [key, features] of FEATURES_OF) {
    const value: string | undefined = words[key];

    if (
      typeof value !== "string" ||
      value === english[key] ||
      !rule.english.test(key) ||
      rule.except.test(key)
    ) {
      continue;
    }

    const text: string = value.replace(NOT_WORDS, " ");
    const says: "word" | "other" | null = rule.other.test(text)
      ? "other"
      : rule.word.test(text)
        ? "word"
        : null;

    if (!says) {
      continue;
    }

    for (const feature of features) {
      const found: FeatureWords = byFeature.get(feature) || {
        word: [],
        other: [],
      };

      found[says].push(key);
      byFeature.set(feature, found);
    }
  }

  return byFeature;
}

// The features that say both words, and the strings that say the other.
function featuresSayingBoth(
  rule: FeatureWordRule,
  words: Record<string, string>,
): Array<string> {
  return Array.from(wordsByFeature(rule, words))
    .filter(([, found]: [string, FeatureWords]): boolean => {
      return found.word.length > 0 && found.other.length > 0;
    })
    .flatMap(([feature, found]: [string, FeatureWords]): Array<string> => {
      return found.other.map((key: string): string => {
        return `${feature}: ${key}`;
      });
    })
    .sort();
}

describe("a feature names a tag with one word", () => {
  test("reads the Dashboard's sources, Cloud's tags among them", () => {
    expect(FEATURES_OF.size).toBeGreaterThan(30000);
    expect(Array.from(FEATURES_OF.get("Tag Key") || [])).toContain("Cloud");
    expect(Array.from(FEATURES_OF.get("Required Tags") || [])).toContain(
      "Cloud",
    );
  });

  test.each(
    FEATURE_WORD_RULES.map(
      (rule: FeatureWordRule): [string, string, FeatureWordRule] => {
        return [rule.language, rule.thing, rule];
      },
    ),
  )(
    "%s: every feature says one word for %s",
    (_language: string, _thing: string, rule: FeatureWordRule) => {
      expect(
        featuresSayingBoth(rule, readDashboardLocale(rule.language)),
      ).toEqual([]);

      // Cloud says the word, and many times: a check that finds no tag would pass.
      const cloud: FeatureWords | undefined = wordsByFeature(
        rule,
        readDashboardLocale(rule.language),
      ).get("Cloud");

      expect(cloud?.word.length).toBeGreaterThan(40);
      expect(cloud?.other).toEqual([]);
    },
  );

  test.each([
    ["fr", "Clé d'étiquette", "Valeur d'étiquette"],
    ["da", "Tag-nøgle", "Tag-værdi"],
    ["fa", "کلید تگ", "مقدار تگ"],
  ])(
    "%s: Tag Key and Tag Value say the word the Costs page's tag key does",
    (language: string, tagKey: string, tagValue: string) => {
      const words: Record<string, string> = readDashboardLocale(language);

      expect(words["Tag Key"]).toBe(tagKey);
      expect(words["Tag key"]).toBe(tagKey);
      expect(words["Tag Value"]).toBe(tagValue);
    },
  );

  test("would find the Required Tags card's field saying the other word (main before #11569)", () => {
    const french: FeatureWordRule = FEATURE_WORD_RULES.find(
      (rule: FeatureWordRule): boolean => {
        return rule.language === "fr";
      },
    )!;

    expect(
      featuresSayingBoth(french, {
        ...readDashboardLocale("fr"),
        "Tag Key": "Clé de balise",
      }),
    ).toEqual(["Cloud: Tag Key"]);
  });

  test("leaves a script tag and a Microsoft Teams tag their own word", () => {
    const french: FeatureWordRule = FEATURE_WORD_RULES.find(
      (rule: FeatureWordRule): boolean => {
        return rule.language === "fr";
      },
    )!;

    for (const english of [
      "Add one script tag to your site",
      "Connect a Microsoft Teams tag",
      "Microsoft Teams tags",
      "Tag the cluster with project labels",
    ]) {
      expect({ english, held: !french.except.test(english) }).toEqual({
        english,
        held: false,
      });
    }

    for (const english of [
      "Tag Key",
      "Required Tags",
      "Cloud tags",
      "Tag",
      "Tags",
      "Tag (cloud tag)",
    ]) {
      expect({ english, held: !french.except.test(english) }).toEqual({
        english,
        held: true,
      });
    }
  });

  test("leaves out only what it lists, where it is drawn, and each is still drawn there", () => {
    expect(Array.from(LEFT_OUT).sort()).toEqual(
      DRAWN_WITH_THE_OTHER_WORD.map((drawn: DrawnWithTheOtherWord): string => {
        return `${drawn.file}: ${drawn.text}`;
      }).sort(),
    );

    // The bare "Tag" is held where anything else draws it.
    expect(Array.from(FEATURES_OF.get("Tag") || [])).not.toContain("Cloud");
  });

  test.each([
    ["fr", "Balise"],
    ["da", "Mærke"],
    ["fa", "برچسب"],
    ["pt", "Marca"],
    ["zh-TW", "標籤"],
  ])(
    "%s: would find the AI agent setup's Tag row saying the bare Tag's word, %s (main before this fix)",
    (language: string, bareTag: string) => {
      const rule: FeatureWordRule = FEATURE_WORD_RULES.find(
        (found: FeatureWordRule): boolean => {
          return found.language === language;
        },
      )!;

      expect(
        featuresSayingBoth(rule, {
          ...readDashboardLocale(language),
          "Tag (cloud tag)": bareTag,
        }),
      ).toEqual(["Cloud: Tag (cloud tag)"]);
    },
  );

  test("zh-CN: would find a page's tags named 标签 beside its Tags, 标记 (main before this fix)", () => {
    const chinese: FeatureWordRule = FEATURE_WORD_RULES.find(
      (rule: FeatureWordRule): boolean => {
        return rule.language === "zh-CN";
      },
    )!;

    expect(
      featuresSayingBoth(chinese, {
        ...readDashboardLocale("zh-CN"),
        "Tags set": "已设置标签",
      }),
    ).toEqual(["SessionReplay: Tags set"]);
  });
});
