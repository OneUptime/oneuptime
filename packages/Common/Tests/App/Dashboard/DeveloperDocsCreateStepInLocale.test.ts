import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import i18next from "i18next";
import Incident from "../../../Models/DatabaseModels/Incident";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import {
  getEmptyFixtureLiveData,
  getFixtureLiveData,
} from "../../Utils/DeveloperDocs/DeveloperDocsLiveFixture";
import {
  DeveloperDocsGuide,
  DeveloperDocsGuideContext,
  DeveloperDocsStep,
  getDeveloperDocsGuide,
} from "../../../../App/FeatureSet/Dashboard/src/Components/DeveloperDocs/DeveloperDocsGuides";
import {
  DeveloperDocsPageType,
  DeveloperDocsScope,
} from "../../../../App/FeatureSet/Dashboard/src/Components/DeveloperDocs/DeveloperDocsPages";
import { getDeveloperDocsResource } from "../../../../App/FeatureSet/Dashboard/src/Components/DeveloperDocs/DeveloperDocsResources";

/*
 * A CREATE STEP SAYS WHAT IT SETS IN THE READER'S LANGUAGE (#11523).
 *
 * The Terraform, API and CLI guides described their create step with an
 * English sentence glued from the kind's name - "The fields most incidents
 * set." - and glued "Replace the values in angle brackets with your own."
 * onto it, and the page looked the result up: no locale had a key for it,
 * so every language read it in English, while the Kubernetes guide's same
 * sentence read in the reader's. Each sentence is a key now, filled with the
 * kind's name as a term of the sentence, and two sentences are joined as
 * their language joins them.
 */

function listContext(
  overrides: Partial<DeveloperDocsGuideContext> = {},
): DeveloperDocsGuideContext {
  return {
    resource: getDeveloperDocsResource(Incident),
    scope: DeveloperDocsScope.List,
    oneuptimeUrl: "https://oneuptime.example.com",
    platformVersion: "14.0.11",
    apiKeysUrl:
      "/dashboard/8f2a1b3c-4d5e-4f60-9a7b-1c2d3e4f5a6b/settings/api-keys",
    live: getFixtureLiveData(),
    importTargets: [
      {
        id: "7a8b9c0d-1234-4b2c-9d8e-0123456789ab",
        displayName: "Checkout requests are failing",
      },
    ],
    totalCount: 1,
    ...overrides,
  };
}

// The guide's step that creates one, by what its description says it sets.
function createDescription(
  type: DeveloperDocsPageType,
  fieldsMostSet: string,
  context: DeveloperDocsGuideContext = listContext(),
): string {
  const guide: DeveloperDocsGuide = getDeveloperDocsGuide(type, context);
  const step: DeveloperDocsStep | undefined = guide.steps.find(
    (candidate: DeveloperDocsStep): boolean => {
      return (candidate.description || "").startsWith(fieldsMostSet);
    },
  );

  expect({ type, found: Boolean(step) }).toEqual({ type, found: true });

  return step!.description!;
}

async function inLanguage(language: string): Promise<void> {
  await i18next.changeLanguage(language);
}

beforeAll(async () => {
  await i18next.init({
    lng: "en",
    fallbackLng: "en",
    resources: {
      en: { translation: readDashboardLocale("en") },
      de: { translation: readDashboardLocale("de") },
      "zh-CN": { translation: readDashboardLocale("zh-CN") },
    },
    interpolation: { escapeValue: false },
    keySeparator: false,
    nsSeparator: false,
  });
});

afterAll(async () => {
  await inLanguage("en");
});

describe("a create step's description, in the reader's language", () => {
  test("in English, word for word as before", async () => {
    await inLanguage("en");

    expect(
      createDescription(DeveloperDocsPageType.Terraform, "The fields most"),
    ).toBe("The fields most incidents set, filled in from this project.");
    expect(
      createDescription(DeveloperDocsPageType.Api, "The fields most"),
    ).toBe(
      "The fields most incidents set, filled in from this project. It answers with the new one, and its _id.",
    );
    expect(
      createDescription(DeveloperDocsPageType.Cli, "The fields most"),
    ).toBe(
      "The fields most incidents set, filled in from this project. It prints the new one, with its _id.",
    );
    expect(
      createDescription(
        DeveloperDocsPageType.Terraform,
        "The fields most",
        listContext({ live: getEmptyFixtureLiveData() }),
      ),
    ).toBe(
      "The fields most incidents set. Replace the values in angle brackets with your own.",
    );
  });

  test.each([
    [DeveloperDocsPageType.Terraform, ""],
    [
      DeveloperDocsPageType.Api,
      " Die Antwort enthält den neuen Eintrag und seine _id.",
    ],
    [
      DeveloperDocsPageType.Cli,
      " Der Befehl gibt den neuen Eintrag mit seiner _id aus.",
    ],
  ])(
    "in German: the %s guide's create step",
    async (type: DeveloperDocsPageType, answer: string) => {
      await inLanguage("de");

      const german: Record<string, string> = readDashboardLocale("de");
      const fields: string = german[
        "The fields most {{plural}} set, filled in from this project."
      ]!.replace("{{plural}}", german["Incidents"]!);

      expect(createDescription(type, "Die Felder")).toBe(`${fields}${answer}`);
    },
  );

  test("in German, with placeholders: the note to replace them is German too", async () => {
    await inLanguage("de");

    const description: string = createDescription(
      DeveloperDocsPageType.Cli,
      "Die Felder",
      listContext({ live: getEmptyFixtureLiveData() }),
    );

    expect(description).toContain(
      "Ersetzen Sie die Werte in spitzen Klammern durch Ihre eigenen.",
    );
    expect(description).not.toMatch(/The fields|Replace the values|It prints/);
  });

  test("in Chinese: two sentences follow each other with no space", async () => {
    await inLanguage("zh-CN");

    const description: string = createDescription(
      DeveloperDocsPageType.Terraform,
      "大多数",
      listContext({ live: getEmptyFixtureLiveData() }),
    );

    expect(description).toMatch(/字段。将尖括号中的值替换为您自己的值。$/);
  });
});
