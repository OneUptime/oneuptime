import {
  composedValue,
  createTranslator,
  fillTemplate,
  formatInline,
  formatList,
  getPluralCategory,
  getSentenceLanguage,
  getSentenceParts,
  getTemplateAround,
  getTemplatePlaceholders,
  isComposedValue,
  isOneFormOnlyForOne,
  isTranslatableTerm,
  PluralTemplate,
  SAME_AS_ENGLISH_MARK,
  TextLookup,
  toLabelTerm,
  toSentenceTerm,
  translatableTerm,
  translateNamedAction,
  translationKey,
  Translator,
  wordsAfterDrawnValue,
} from "../../../UI/Utils/TranslateTemplate";
import {
  getCodeInSentence,
  setCodeApartInSentence,
} from "../../../Types/CodeInSentence";
import { withMeaningKeyAsItsWord } from "../../../Types/MeaningKeys";
import {
  withDurationWordsHeld,
  withNoBreakSpaces,
  withPlainSpaces,
} from "../../../Types/NoBreakSpaces";
import {
  FIRST_STRONG_ISOLATE,
  isNumberAlone,
  isNumberJoinedToASign,
  POP_DIRECTIONAL_ISOLATE,
  setApartInSentence,
} from "../../../Types/ReadingDirection";
import { writeStatusChangeNote } from "../../../Utils/Monitor/StatusChangeNotes";
import { describe, expect, test } from "@jest/globals";

/*
 * The translator every shared component and utility uses to put a string on
 * the screen: fixed strings, whole sentences with {{placeholders}},
 * count-dependent sentences, and model names inside a sentence.
 *
 * These run it against plain dictionaries shaped the way the Dashboard's
 * locale files are (the English text is the key, a sentence's one form lives
 * under the key plus "_one"). The Russian one also has i18next's "_few" and
 * "_many" forms, which the translator reads when a dictionary has them. A
 * lookup answers with the key itself when it has nothing, exactly as
 * useTranslateValue().translateString does.
 */

type Dictionary = Record<string, string>;

const lookupFrom: (...dictionaries: Array<Dictionary>) => TextLookup = (
  ...dictionaries: Array<Dictionary>
): TextLookup => {
  return (text: string): string => {
    for (const dictionary of dictionaries) {
      if (dictionary[text] !== undefined) {
        return dictionary[text] as string;
      }
    }

    return text;
  };
};

const ROWS: PluralTemplate = {
  one: "{{count}} row",
  other: "{{count}} rows",
};

const SHOWING: PluralTemplate = {
  one: "Showing {{range}} of {{total}} {{itemName}}",
  other: "Showing {{range}} of {{total}} {{itemsName}}",
};

// What en.json holds for the templates above: the key maps to itself.
const ENGLISH: Dictionary = {
  [ROWS.other]: ROWS.other,
  [`${ROWS.other}_one`]: ROWS.one,
  [SHOWING.other]: SHOWING.other,
  [`${SHOWING.other}_one`]: SHOWING.one,
  "Create {{itemName}}": "Create {{itemName}}",
  "Incident Grouping Rule": "Incident Grouping Rule",
  Incidents: "Incidents",
};

const GERMAN: Dictionary = {
  [ROWS.other]: "{{count}} Zeilen",
  [`${ROWS.other}_one`]: "{{count}} Zeile",
  [SHOWING.other]: "{{range}} von {{total}} {{itemsName}}",
  [`${SHOWING.other}_one`]: "{{range}} von {{total}} {{itemName}}",
  "Create {{itemName}}": "{{itemName}} erstellen",
  "No {{itemsName}} yet.": "Noch keine {{itemsName}}.",
  "Incident Grouping Rule": "Vorfall-Gruppierungsregel",
  Incidents: "Vorfälle",
  Incident: "Vorfall",
};

const RUSSIAN: Dictionary = {
  [ROWS.other]: "{{count}} строки",
  [`${ROWS.other}_one`]: "{{count}} строка",
  [`${ROWS.other}_few`]: "{{count}} строки",
  [`${ROWS.other}_many`]: "{{count}} строк",
  Incidents: "Инциденты",
  "No {{itemsName}} yet.": "Пока нет: {{itemsName}}.",
};

const JAPANESE: Dictionary = {
  [ROWS.other]: "{{count}} 行",
  [`${ROWS.other}_one`]: "{{count}} 行",
};

// A locale file that still carries English placeholders for the sentence.
const FRENCH_UNTRANSLATED: Dictionary = {
  [ROWS.other]: ROWS.other,
  [`${ROWS.other}_one`]: ROWS.one,
  Incidents: "Incidents",
};

const english: Translator = createTranslator(lookupFrom(ENGLISH), "en");
const german: Translator = createTranslator(lookupFrom(GERMAN, ENGLISH), "de");
const russian: Translator = createTranslator(
  lookupFrom(RUSSIAN, ENGLISH),
  "ru",
);
const japanese: Translator = createTranslator(
  lookupFrom(JAPANESE, ENGLISH),
  "ja",
);
const frenchPlaceholders: Translator = createTranslator(
  lookupFrom(FRENCH_UNTRANSLATED, ENGLISH),
  "fr",
);
const nothingSetUp: Translator = createTranslator(undefined, undefined);

describe("translatableTerm and translationKey", () => {
  test("a term carries its English text and whether it sits in a sentence", () => {
    expect(translatableTerm("Incidents")).toEqual({
      translatableTerm: "Incidents",
      inSentence: false,
    });
    expect(translatableTerm("Incidents", { inSentence: true })).toEqual({
      translatableTerm: "Incidents",
      inSentence: true,
    });
  });

  test("isTranslatableTerm tells a term from plain values", () => {
    expect(isTranslatableTerm(translatableTerm("x"))).toBe(true);
    expect(isTranslatableTerm("x")).toBe(false);
    expect(isTranslatableTerm(3)).toBe(false);
    expect(isTranslatableTerm(null)).toBe(false);
    expect(isTranslatableTerm(undefined)).toBe(false);
    expect(isTranslatableTerm({ translatableTerm: 4 })).toBe(false);
  });

  test("translationKey hands its text back unchanged", () => {
    expect(translationKey("Create {{itemName}}")).toBe("Create {{itemName}}");
  });
});

describe("toSentenceTerm", () => {
  test.each([
    ["Monitors", "en", "monitors"],
    ["On-Call Duty Policies", "en", "on-call duty policies"],
    ["API Keys", "en", "API keys"],
    ["SLOs", "en", "SLOs"],
    ["GitHub Repositories", "en", "GitHub repositories"],
    ["IoT Devices", "en", "IoT devices"],
    ["Kubernetes Clusters", "en", "Kubernetes clusters"],
    ["AWS Account", "en", "AWS account"],
    ["Azure Subscription", "en", "Azure subscription"],
    ["Google Cloud Project", "en", "Google Cloud project"],
    // Only after "Google" is "Cloud" a name.
    ["Cloud Resources", "en", "cloud resources"],
    ["Cloud Google", "en", "cloud Google"],
    // Notification methods named in a sentence ("Remove this ... method?").
    ["Microsoft Teams", "en", "Microsoft Teams"],
    ["Mattermost", "en", "Mattermost"],
    ["Phone call", "en", "phone call"],
    ["Push notification", "en", "push notification"],
    // Only after "Microsoft" is "Teams" a name.
    ["Teams", "en", "teams"],
    // ... alone or as a compound's first part.
    ["Google Cloud-projekt", "da", "Google Cloud-projekt"],
    ["Google Cloud-project", "nl", "Google Cloud-project"],
    ["Projekt i Google Cloud", "sv", "projekt i Google Cloud"],
    // The cloud vendors of CloudPlatform, with their clouds (#7692).
    ["Alibaba Cloud Functions", "en", "Alibaba Cloud functions"],
    ["Tencent Cloud Functions", "en", "Tencent Cloud functions"],
    [
      "Incident Episode State Timeline",
      "en",
      "incident episode state timeline",
    ],
    ["  Status    Pages  ", "en", "status pages"],
    ["Règles De Groupement", "fr", "règles de groupement"],
    ["Инциденты", "ru", "инциденты"],
    ["Vorfälle", "de", "Vorfälle"],
    ["Vorfall-Gruppierungsregeln", "de-AT", "Vorfall-Gruppierungsregeln"],
    ["インシデント", "ja", "インシデント"],
    // A script without case keeps its Latin words' capitals (#7951).
    ["Kubernetes Pod", "ja", "Kubernetes Pod"],
    ["Deployment در Kubernetes", "fa", "Deployment در Kubernetes"],
    ["Pod في Kubernetes", "ar", "Pod في Kubernetes"],
    ["Kubernetes Pod", "en", "Kubernetes pod"],
  ])(
    "%s in %s reads %s mid-sentence",
    (label: string, language: string, expected: string) => {
      expect(toSentenceTerm(label, language)).toBe(expected);
    },
  );

  /*
   * Every vendor the product names keeps its capital in a sentence (#7692):
   * the network vendors of the device catalog, the cloud vendors of
   * CloudPlatform and the integrations. "Meraki devices" never read
   * "meraki devices".
   */
  test.each([
    "Arista",
    "Aruba",
    "Cambium",
    "Cisco",
    "Dell",
    "Fortinet",
    "Huawei",
    "Juniper",
    "Meraki",
    "Sophos",
    "Ubiquiti",
    "Alibaba",
    "Tencent",
    "Alertmanager",
    "Datadog",
    "Opsgenie",
    "Splunk",
    "Vercel",
    "Zabbix",
  ])("%s keeps its capital in the middle of a sentence", (vendor: string) => {
    expect(toSentenceTerm(`${vendor} Devices`, "en")).toBe(`${vendor} devices`);
    expect(toSentenceTerm(`Appareils ${vendor}`, "fr")).toBe(
      `appareils ${vendor}`,
    );
  });

  test("an empty or blank label stays empty", () => {
    expect(toSentenceTerm("", "en")).toBe("");
    expect(toSentenceTerm("   ")).toBe("");
  });

  test("an unknown language code still lower-cases", () => {
    expect(toSentenceTerm("Status Pages", "not-a-language-code!!")).toBe(
      "status pages",
    );
  });
});

/*
 * A name the locale words for the middle of a sentence ("clúster de
 * Kubernetes"), drawn where it starts a label: a row, a chip, a line.
 */
describe("toLabelTerm", () => {
  test.each([
    // The Template sync settings card's infrastructure rows (#7607).
    ["clúster de Kubernetes", "es", "Clúster de Kubernetes"],
    ["cluster Kubernetes", "fr", "Cluster Kubernetes"],
    ["hôte Docker", "fr", "Hôte Docker"],
    ["host Docker", "it", "Host Docker"],
    ["cluster Kubernetes", "pt", "Cluster Kubernetes"],
    ["кластер Kubernetes", "ru", "Кластер Kubernetes"],
    ["облако OpenStack", "ru", "Облако OpenStack"],
    ["nube OpenStack", "es", "Nube OpenStack"],
    // Upper-cased the way the language writes a capital.
    ["istanbul", "tr", "İstanbul"],
    ["istanbul", "en", "Istanbul"],
    // Already a capital: a German noun, a compound, an English label.
    ["Kubernetes-Cluster", "de", "Kubernetes-Cluster"],
    ["Docker-хост", "ru", "Docker-хост"],
    ["Kubernetes cluster", "en", "Kubernetes cluster"],
    // A script without case reads the same.
    ["ホスト", "ja", "ホスト"],
    ["호스트", "ko", "호스트"],
    ["主机", "zh-CN", "主机"],
    ["主機", "zh-TW", "主機"],
    ["होस्ट", "hi", "होस्ट"],
    ["خوشه Kubernetes", "fa", "خوشه Kubernetes"],
    ["عنقود Kubernetes", "ar", "عنقود Kubernetes"],
    // A first word that keeps its own case.
    ["vCenter archivados", "es", "vCenter archivados"],
    ["iOS", "en", "iOS"],
    ["eBPF-Programme", "de", "eBPF-Programme"],
    // A name its maker writes all in lower case (#8252), in every language.
    ["kubectl command", "en", "kubectl command"],
    ["kubectl 命令", "zh-CN", "kubectl 命令"],
    ["kubectl कमांड", "hi", "kubectl कमांड"],
    ["commande kubectl", "fr", "Commande kubectl"],
    ["systemd unit", "en", "systemd unit"],
    ["systemd-Dienst", "de", "systemd-Dienst"],
    ["journald logs", "en", "journald logs"],
    ["etcd database", "en", "etcd database"],
    ["containerd runtime", "en", "containerd runtime"],
    ["kubelet", "en", "kubelet"],
    ["npm package", "en", "npm package"],
    ["pnpm workspace", "en", "pnpm workspace"],
    ["curl command", "en", "curl command"],
    ["gpt-4o mini", "en", "gpt-4o mini"],
    ["kubectl's output", "en", "kubectl's output"],
    ["kubectl: not found", "en", "kubectl: not found"],
    // A word that only starts like one is still a word.
    ["curling", "en", "Curling"],
    ["npmx tool", "en", "Npmx tool"],
    // Only the first word's case is the label's to change.
    ["e-mail del proyecto", "es", "E-mail del proyecto"],
    // Anything but a letter first.
    ["3 réplicas", "es", "3 réplicas"],
    ["(sin nombre)", "es", "(sin nombre)"],
    [" clúster", "es", " clúster"],
  ])(
    "%s in %s starts a label as %s",
    (text: string, language: string, expected: string) => {
      expect(toLabelTerm(text, language)).toBe(expected);
    },
  );

  test("an empty text stays empty", () => {
    expect(toLabelTerm("", "es")).toBe("");
  });

  test("without a language, or with one that is not a code, it still capitalizes", () => {
    expect(toLabelTerm("clúster de Kubernetes")).toBe("Clúster de Kubernetes");
    expect(toLabelTerm("clúster de Kubernetes", "not-a-language-code!!")).toBe(
      "Clúster de Kubernetes",
    );
  });

  test("it undoes nothing toSentenceTerm keeps", () => {
    expect(toLabelTerm(toSentenceTerm("Kubernetes Clusters", "en"), "en")).toBe(
      "Kubernetes clusters",
    );
    expect(toLabelTerm(toSentenceTerm("Monitors", "en"), "en")).toBe(
      "Monitors",
    );
  });
});

describe("getPluralCategory", () => {
  test.each([
    ["en", 1, "one"],
    ["en", 0, "other"],
    ["en", 2, "other"],
    ["ru", 1, "one"],
    ["ru", 3, "few"],
    ["ru", 5, "many"],
    ["ru", 21, "one"],
    ["ja", 1, "other"],
    ["fr", 0, "one"],
  ])("%s %d is %s", (language: string, count: number, category: string) => {
    expect(getPluralCategory(language, count)).toBe(category);
  });

  test("falls back to the English rule for a code Intl rejects", () => {
    expect(getPluralCategory("!!", 1)).toBe("one");
    expect(getPluralCategory("!!", 4)).toBe("other");
  });
});

describe("translateText", () => {
  test("answers with the stored wording", () => {
    expect(german.translateText("Incidents")).toBe("Vorfälle");
  });

  test("answers with the text itself when nothing has it", () => {
    expect(german.translateText("Rows per page")).toBe("Rows per page");
    expect(nothingSetUp.translateText("Rows per page")).toBe("Rows per page");
  });

  test("leaves undefined and empty strings alone", () => {
    expect(german.translateText(undefined)).toBeUndefined();
    expect(german.translateText("")).toBe("");
  });

  test("an empty stored value never blanks the text", () => {
    const blank: Translator = createTranslator(lookupFrom({ Save: "" }), "de");

    expect(blank.translateText("Save")).toBe("Save");
  });

  test("a lookup that throws is treated as no translation", () => {
    const broken: Translator = createTranslator((): string => {
      throw new Error("boom");
    }, "de");

    expect(broken.translateText("Save")).toBe("Save");
    expect(
      broken.translateTemplate("Create {{itemName}}", { itemName: "X" }),
    ).toBe("Create X");
  });
});

describe("hasTranslation", () => {
  test("is true only for a wording that differs from the English", () => {
    expect(german.hasTranslation("Incidents")).toBe(true);
    expect(english.hasTranslation("Incidents")).toBe(false);
    expect(frenchPlaceholders.hasTranslation("Incidents")).toBe(false);
    expect(nothingSetUp.hasTranslation("Incidents")).toBe(false);
    expect(german.hasTranslation("")).toBe(false);
  });
});

describe("translateTerm", () => {
  test("translates a name and keeps its casing when it stands alone", () => {
    expect(german.translateTerm("Incidents")).toBe("Vorfälle");
    expect(english.translateTerm(" Incidents ")).toBe("Incidents");
  });

  test("cases a translated name for the reader's language mid-sentence", () => {
    expect(german.translateTerm("Incidents", { inSentence: true })).toBe(
      "Vorfälle",
    );
    expect(russian.translateTerm("Incidents", { inSentence: true })).toBe(
      "инциденты",
    );
  });

  /*
   * German writes "Labels" and "Monitor" as English does, so the locale holds
   * them unchanged - and they keep their capital, as German nouns do.
   */
  test("a name spelled the same in the reader's language is cased its way", () => {
    expect(german.translateTerm("Labels", { inSentence: true })).toBe("Labels");
    expect(german.translateTerm("API Keys", { inSentence: true })).toBe(
      "API Keys",
    );
    expect(
      frenchPlaceholders.translateTerm("API Keys", { inSentence: true }),
    ).toBe("API keys");
    expect(english.translateTerm("API Keys", { inSentence: true })).toBe(
      "API keys",
    );
  });

  test("a translated German sentence keeps the capital of a noun German shares with English", () => {
    expect(
      german.translateTemplate("No {{itemsName}} yet.", {
        itemsName: translatableTerm("Labels", { inSentence: true }),
      }),
    ).toBe("Noch keine Labels.");
  });

  test("an empty name is an empty string", () => {
    expect(german.translateTerm(undefined)).toBe("");
    expect(german.translateTerm("")).toBe("");
  });
});

describe("translateTemplate", () => {
  test("fills the translated sentence, with the term translated too", () => {
    expect(
      german.translateTemplate("Create {{itemName}}", {
        itemName: translatableTerm("Incident Grouping Rule"),
      }),
    ).toBe("Vorfall-Gruppierungsregel erstellen");
  });

  test("English fills the English sentence with the English term", () => {
    expect(
      english.translateTemplate("Create {{itemName}}", {
        itemName: translatableTerm("Incident Grouping Rule"),
      }),
    ).toBe("Create Incident Grouping Rule");
  });

  /*
   * The sentence is wholly English or wholly translated: a locale without
   * the sentence does not get English words around its own word for the
   * name.
   */
  test("a sentence the locale lacks stays wholly English, name included", () => {
    expect(
      russian.translateTemplate("Create {{itemName}}", {
        itemName: translatableTerm("Incidents"),
      }),
    ).toBe("Create Incidents");
  });

  test("a translated sentence with an untranslated term keeps the English term", () => {
    expect(
      russian.translateTemplate("No {{itemsName}} yet.", {
        itemsName: translatableTerm("Status Pages", { inSentence: true }),
      }),
    ).toBe("Пока нет: status pages.");
  });

  test("plain values go in literally and are never translated", () => {
    expect(
      german.translateTemplate("Create {{itemName}}", {
        itemName: "Incidents",
      }),
    ).toBe("Incidents erstellen");
    expect(
      german.translateTemplate("Create {{itemName}}", {
        itemName: "{{itemName}} $t(x)",
      }),
    ).toBe("{{itemName}} $t(x) erstellen");
  });

  test("numbers go in as text", () => {
    expect(english.translateTemplate("Page {{page}}", { page: 3 })).toBe(
      "Page 3",
    );
  });

  test("a placeholder with no value is left showing", () => {
    expect(german.translateTemplate("Create {{itemName}}")).toBe(
      "{{itemName}} erstellen",
    );
  });

  test("without any translation set up the English sentence is filled", () => {
    expect(
      nothingSetUp.translateTemplate("Create {{itemName}}", {
        itemName: translatableTerm("Monitor"),
      }),
    ).toBe("Create Monitor");
  });
});

describe("translatePlural", () => {
  test("English picks one or other by the count", () => {
    expect(english.translatePlural(ROWS, 1)).toBe("1 row");
    expect(english.translatePlural(ROWS, 0)).toBe("0 rows");
    expect(english.translatePlural(ROWS, 2)).toBe("2 rows");
  });

  test("writes the count the reader's way", () => {
    expect(english.translatePlural(ROWS, 1234)).toBe("1,234 rows");
    expect(german.translatePlural(ROWS, 1234)).toBe("1.234 Zeilen");
  });

  test("German uses its own one and other forms", () => {
    expect(german.translatePlural(ROWS, 1)).toBe("1 Zeile");
    expect(german.translatePlural(ROWS, 7)).toBe("7 Zeilen");
  });

  test.each([
    [1, "1 строка"],
    [3, "3 строки"],
    [5, "5 строк"],
    [21, "21 строка"],
    [22, "22 строки"],
    [1.5, "1,5 строки"],
  ])(
    "Russian picks the CLDR form for %d",
    (count: number, expected: string) => {
      expect(russian.translatePlural(ROWS, count)).toBe(expected);
    },
  );

  test("a language with one form uses the key's own wording for every count", () => {
    expect(japanese.translatePlural(ROWS, 1)).toBe("1 行");
    expect(japanese.translatePlural(ROWS, 3)).toBe("3 行");
  });

  test("a missing category falls back to the language's general form", () => {
    const russianWithoutMany: Translator = createTranslator(
      lookupFrom({ [ROWS.other]: "{{count}} строки" }, ENGLISH),
      "ru",
    );

    expect(russianWithoutMany.translatePlural(ROWS, 5)).toBe("5 строки");
  });

  test("English placeholders in a locale give the English sentence", () => {
    expect(frenchPlaceholders.translatePlural(ROWS, 1)).toBe("1 row");
    expect(frenchPlaceholders.translatePlural(ROWS, 2)).toBe("2 rows");
  });

  /*
   * French counts 0 as "one", Russian counts 21 as "one": with the English
   * placeholder still in the "_one" key, the sentence is English and takes
   * English's form for the count.
   */
  test("an English one form left in a locale never puts other counts in the singular", () => {
    const russianPlaceholders: Translator = createTranslator(
      lookupFrom(FRENCH_UNTRANSLATED, ENGLISH),
      "ru",
    );

    expect(frenchPlaceholders.translatePlural(ROWS, 0)).toBe("0 rows");
    expect(russianPlaceholders.translatePlural(ROWS, 21)).toBe("21 rows");
    expect(russianPlaceholders.translatePlural(ROWS, 1)).toBe("1 row");
  });

  /*
   * #7728: a language's plural can read like English's singular - Italian
   * says "3 host", French, Spanish, Hindi and Persian "3 VM". A form a
   * locale holds is read against the English text of its own key only:
   * read against English's one form too, such a plural was taken for an
   * English placeholder, and the count read "3 hosts", "3 VMs".
   */
  describe("a plural that reads like English's singular", () => {
    const HOSTS: PluralTemplate = {
      one: "{{count}} host",
      other: "{{count}} hosts",
    };
    const VMS: PluralTemplate = { one: "{{count}} VM", other: "{{count}} VMs" };

    // A language that words both forms alike, as these locales do.
    const wordedAlike: (
      template: PluralTemplate,
      wording: string,
      language: string,
    ) => Translator = (
      template: PluralTemplate,
      wording: string,
      language: string,
    ): Translator => {
      return createTranslator(
        lookupFrom(
          {
            [template.other]: wording,
            [`${template.other}_one`]: wording,
          },
          ENGLISH,
        ),
        language,
      );
    };

    test("Italian says 3 host", () => {
      const italian: Translator = wordedAlike(HOSTS, "{{count}} host", "it");

      expect(italian.translatePlural(HOSTS, 3)).toBe("3 host");
      expect(italian.translatePlural(HOSTS, 12345)).toBe("12.345 host");
      expect(italian.translatePlural(HOSTS, 1)).toBe("1 host");
    });

    test.each([
      ["fr", "3 VM"],
      ["es", "3 VM"],
      ["hi", "3 VM"],
      ["fa", "۳ VM"],
    ])("%s says %s", (language: string, expected: string) => {
      expect(
        wordedAlike(VMS, "{{count}} VM", language).translatePlural(VMS, 3),
      ).toBe(expected);
    });

    /*
     * French, Hindi and Persian count 0 as one, and their one form reads
     * like English's one form too. Their general form reads the same - the
     * language words the sentence alike for every count - so that one form
     * is theirs, not an English one left in the locale: "0 VM".
     */
    test.each([
      ["fr", "0 VM"],
      ["hi", "0 VM"],
      ["fa", "۰ VM"],
    ])(
      "%s says %s for zero, which it counts as one",
      (language: string, expected: string) => {
        expect(getPluralCategory(language, 0)).toBe("one");
        expect(
          wordedAlike(VMS, "{{count}} VM", language).translatePlural(VMS, 0),
        ).toBe(expected);
      },
    );

    test("the sentence is the reader's, its values with it", () => {
      const FILTERS: PluralTemplate = {
        one: "{{count}} filter ({{condition}})",
        other: "{{count}} filters ({{condition}})",
      };
      const swedish: Translator = createTranslator(
        lookupFrom(
          {
            [FILTERS.other]: "{{count}} filter ({{condition}})",
            [`${FILTERS.other}_one`]: "{{count}} filter ({{condition}})",
            ANY: "VALFRI",
          },
          ENGLISH,
        ),
        "sv",
      );

      // Never an English sentence around the Swedish word: "3 filters (ANY)".
      expect(
        swedish.translatePlural(FILTERS, 3, {
          condition: translatableTerm("ANY"),
        }),
      ).toBe("3 filter (VALFRI)");
    });

    /*
     * A one form left as English's is still English where the language's
     * general form reads otherwise: Russian puts 21 in its "one" form,
     * French puts 0 there, and neither may borrow English's "1 row" - the
     * sentence is English, in English's form for the count.
     */
    test("a one form left as English still reads English's form for 21 in Russian and 0 in French", () => {
      const russianOneLeft: Translator = createTranslator(
        lookupFrom(
          { [ROWS.other]: "{{count}} строк", [`${ROWS.other}_one`]: ROWS.one },
          ENGLISH,
        ),
        "ru",
      );
      const frenchOneLeft: Translator = createTranslator(
        lookupFrom(
          { [ROWS.other]: "{{count}} lignes", [`${ROWS.other}_one`]: ROWS.one },
          ENGLISH,
        ),
        "fr",
      );

      expect(russianOneLeft.translatePlural(ROWS, 21)).toBe("21 rows");
      expect(russianOneLeft.translatePlural(ROWS, 1)).toBe("1 row");
      expect(russianOneLeft.translatePlural(ROWS, 5)).toBe("5 строк");
      expect(frenchOneLeft.translatePlural(ROWS, 0)).toBe("0 rows");
      expect(frenchOneLeft.translatePlural(ROWS, 3)).toBe("3 lignes");
    });

    test("a general form left as English's plural still reads English", () => {
      const italianLeft: Translator = createTranslator(
        lookupFrom(
          { [HOSTS.other]: HOSTS.other, [`${HOSTS.other}_one`]: HOSTS.one },
          ENGLISH,
        ),
        "it",
      );
      const frenchLeft: Translator = createTranslator(
        lookupFrom(
          { [VMS.other]: VMS.other, [`${VMS.other}_one`]: VMS.one },
          ENGLISH,
        ),
        "fr",
      );

      expect(italianLeft.translatePlural(HOSTS, 3)).toBe("3 hosts");
      expect(italianLeft.translatePlural(HOSTS, 1)).toBe("1 host");
      // Nothing worded, so zero - one in French - reads English's form.
      expect(frenchLeft.translatePlural(VMS, 0)).toBe("0 VMs");
      expect(frenchLeft.translatePlural(VMS, 3)).toBe("3 VMs");
    });

    /*
     * A "_few" or "_many" form, read when a dictionary has one, is English
     * left in the locale only as English's other form - what English says
     * for every count it holds. English's one form there is the language's
     * own, as in its general form: Italian counts a million as "many".
     */
    test("a many form that reads like English's one form is the language's own", () => {
      const italianWithMany: Translator = createTranslator(
        lookupFrom(
          {
            [HOSTS.other]: "{{count}} host",
            [`${HOSTS.other}_one`]: "{{count}} host",
            [`${HOSTS.other}_many`]: "{{count}} host",
          },
          ENGLISH,
        ),
        "it",
      );

      expect(getPluralCategory("it", 1000000)).toBe("many");
      expect(italianWithMany.translatePlural(HOSTS, 1000000)).toBe(
        "1.000.000 host",
      );
    });
  });

  /*
   * A one form a language words exactly as English does, on purpose, beside
   * a general form of its own: French "{{count}} signal" beside "{{count}}
   * signaux", Russian "{{count}} CPU" beside "CPU: {{count}}". Read alone
   * it is an English one form left in the locale, so the locale marks it as
   * its own: the "_one" key plus SAME_AS_ENGLISH_MARK, holding the same
   * text (the Dashboard's bundle adds one for each such form on its
   * same-as-English lists). Unmarked, French at 0 and Russian at 21 read
   * English's "0 signals", "21 CPUs" (#7788).
   */
  describe("a one form a language words as English does on purpose", () => {
    const SIGNALS: PluralTemplate = {
      one: "{{count}} signal",
      other: "{{count}} signals",
    };
    const CPUS: PluralTemplate = {
      one: "{{count}} CPU",
      other: "{{count}} CPUs",
    };

    const markOf: (template: PluralTemplate) => string = (
      template: PluralTemplate,
    ): string => {
      return `${template.other}_one${SAME_AS_ENGLISH_MARK}`;
    };

    const english: Dictionary = {
      ...ENGLISH,
      [SIGNALS.other]: SIGNALS.other,
      [`${SIGNALS.other}_one`]: SIGNALS.one,
      [CPUS.other]: CPUS.other,
      [`${CPUS.other}_one`]: CPUS.one,
    };

    const french: Dictionary = {
      [SIGNALS.other]: "{{count}} signaux",
      [`${SIGNALS.other}_one`]: SIGNALS.one,
    };
    const russian: Dictionary = {
      [CPUS.other]: "CPU: {{count}}",
      [`${CPUS.other}_one`]: CPUS.one,
    };

    test("French says 0 signal, and 1 signal, where the form is marked", () => {
      const marked: Translator = createTranslator(
        lookupFrom({ ...french, [markOf(SIGNALS)]: SIGNALS.one }, english),
        "fr",
      );

      expect(getPluralCategory("fr", 0)).toBe("one");
      expect(marked.translatePlural(SIGNALS, 0)).toBe("0 signal");
      expect(marked.translatePlural(SIGNALS, 1)).toBe("1 signal");
      expect(marked.translatePlural(SIGNALS, 3)).toBe("3 signaux");
    });

    test("Russian says 21 CPU, and 1 CPU, where the form is marked", () => {
      const marked: Translator = createTranslator(
        lookupFrom({ ...russian, [markOf(CPUS)]: CPUS.one }, english),
        "ru",
      );

      expect(getPluralCategory("ru", 21)).toBe("one");
      expect(marked.translatePlural(CPUS, 21)).toBe("21 CPU");
      expect(marked.translatePlural(CPUS, 1)).toBe("1 CPU");
      expect(marked.translatePlural(CPUS, 5)).toBe("CPU: 5");
    });

    test("the same form unmarked is English left in the locale: 0 signals, 21 CPUs", () => {
      const frenchUnmarked: Translator = createTranslator(
        lookupFrom(french, english),
        "fr",
      );
      const russianUnmarked: Translator = createTranslator(
        lookupFrom(russian, english),
        "ru",
      );

      expect(frenchUnmarked.translatePlural(SIGNALS, 0)).toBe("0 signals");
      expect(frenchUnmarked.translatePlural(SIGNALS, 1)).toBe("1 signal");
      expect(russianUnmarked.translatePlural(CPUS, 21)).toBe("21 CPUs");
      expect(russianUnmarked.translatePlural(CPUS, 1)).toBe("1 CPU");
    });

    // A mark vouches for the text it holds, and for no other.
    test("a mark holding other text leaves the form English's", () => {
      const russianRowsMarkedElsewhere: Translator = createTranslator(
        lookupFrom(
          {
            [ROWS.other]: "{{count}} строк",
            [`${ROWS.other}_one`]: ROWS.one,
            [`${ROWS.other}_one${SAME_AS_ENGLISH_MARK}`]: "{{count}} строка",
          },
          ENGLISH,
        ),
        "ru",
      );

      expect(russianRowsMarkedElsewhere.translatePlural(ROWS, 21)).toBe(
        "21 rows",
      );
    });

    // The mark of one plural says nothing of another's one form.
    test("a mark is read for its own plural only", () => {
      const frenchSignalsMarked: Translator = createTranslator(
        lookupFrom(
          {
            ...french,
            [markOf(SIGNALS)]: SIGNALS.one,
            [ROWS.other]: "{{count}} lignes",
            [`${ROWS.other}_one`]: ROWS.one,
          },
          english,
        ),
        "fr",
      );

      expect(frenchSignalsMarked.translatePlural(SIGNALS, 0)).toBe("0 signal");
      expect(frenchSignalsMarked.translatePlural(ROWS, 0)).toBe("0 rows");
    });
  });

  /*
   * A one form written for an English one that names no count ("Fired
   * once") can only say one. Russian puts 21, 31 and 101 in its "one"
   * form, French puts 0 and 1.5 there: such a count reads the language's
   * general form, which reads right for any count - never "fired once" for
   * 31 (#6149's follow-up: a security case's detection that fired 31 times).
   */
  describe("a one form that names no count", () => {
    const FIRED: PluralTemplate = {
      one: "Fired once",
      other: "Fired {{count}} times",
    };
    const russianFired: Translator = createTranslator(
      lookupFrom(
        {
          [FIRED.other]: "Срабатываний: {{count}}",
          [`${FIRED.other}_one`]: "Сработало один раз",
        },
        ENGLISH,
      ),
      "ru",
    );
    const frenchFired: Translator = createTranslator(
      lookupFrom(
        {
          [FIRED.other]: "Déclenchée {{count}} fois",
          [`${FIRED.other}_one`]: "Déclenchée une fois",
        },
        ENGLISH,
      ),
      "fr",
    );

    test("is said for one", () => {
      expect(russianFired.translatePlural(FIRED, 1)).toBe("Сработало один раз");
      expect(frenchFired.translatePlural(FIRED, 1)).toBe("Déclenchée une fois");
      expect(english.translatePlural(FIRED, 1)).toBe("Fired once");
    });

    test.each([21, 31, 101, 1001])(
      "never for %d, which Russian counts as one: its general form names the count",
      (count: number) => {
        expect(getPluralCategory("ru", count)).toBe("one");
        expect(russianFired.translatePlural(FIRED, count)).toBe(
          `Срабатываний: ${russianFired.formatNumber(count)}`,
        );
      },
    );

    test("nor for a fraction French counts as one", () => {
      expect(getPluralCategory("fr", 1.5)).toBe("one");
      expect(frenchFired.translatePlural(FIRED, 1.5)).toBe(
        "Déclenchée 1,5 fois",
      );
    });

    test("nor for zero, which French counts as one", () => {
      expect(getPluralCategory("fr", 0)).toBe("one");
      expect(frenchFired.translatePlural(FIRED, 0)).toBe("Déclenchée 0 fois");
    });

    test("the other counts read the general form, as before", () => {
      expect(russianFired.translatePlural(FIRED, 5)).toBe("Срабатываний: 5");
      expect(russianFired.translatePlural(FIRED, 22)).toBe("Срабатываний: 22");
    });

    test("a one form that names the count still holds 21 in Russian", () => {
      expect(russian.translatePlural(ROWS, 21)).toBe("21 строка");
    });

    test("English is untouched", () => {
      expect(english.translatePlural(FIRED, 21)).toBe("Fired 21 times");
      expect(english.translatePlural(FIRED, 0)).toBe("Fired 0 times");
    });
  });

  /*
   * The UI review of #6149's follow-up: a pair that names the count in
   * neither form is a word drawn beside a number shown on its own - "21"
   * over "days" on a countdown, a log total over "logs" - or a number
   * another value holds. Its one form is the language's form for that
   * number: Russian says "21 день" and "21 журнал", never "21 дней".
   */
  describe("a word beside a number shown on its own", () => {
    const DAYS: PluralTemplate = { one: "day", other: "days" };
    const EVENTS: PluralTemplate = {
      one: "{{number}} event",
      other: "{{number}} events",
    };
    const russianWords: Translator = createTranslator(
      lookupFrom({
        [DAYS.other]: "дней",
        [`${DAYS.other}_one`]: "день",
        [`${DAYS.other}_few`]: "дня",
        [EVENTS.other]: "Событий: {{number}}",
        [`${EVENTS.other}_one`]: "{{number}} событие",
      }),
      "ru",
    );
    const frenchWords: Translator = createTranslator(
      lookupFrom({
        [DAYS.other]: "jours",
        [`${DAYS.other}_one`]: "jour",
      }),
      "fr",
    );

    test("says only one when the other form names the count and the one form does not", () => {
      expect(
        isOneFormOnlyForOne({
          one: "Fired once",
          other: "Fired {{count}} times",
        }),
      ).toBe(true);
      expect(
        isOneFormOnlyForOne({
          one: "Show the host",
          other: "Show every host ({{count}})",
        }),
      ).toBe(true);
      expect(isOneFormOnlyForOne(ROWS)).toBe(false);
      expect(isOneFormOnlyForOne(DAYS)).toBe(false);
      expect(isOneFormOnlyForOne(EVENTS)).toBe(false);
    });

    test.each([1, 21, 31, 101])(
      "Russian draws %d's word in its one form",
      (count: number) => {
        expect(getPluralCategory("ru", count)).toBe("one");
        expect(russianWords.translatePlural(DAYS, count)).toBe("день");
        expect(
          russianWords.translatePlural(EVENTS, count, {
            number: String(count),
          }),
        ).toBe(`${count} событие`);
      },
    );

    test("and the other counts in their own forms", () => {
      expect(russianWords.translatePlural(DAYS, 22)).toBe("дня");
      expect(russianWords.translatePlural(DAYS, 25)).toBe("дней");
      expect(russianWords.translatePlural(EVENTS, 25, { number: "25" })).toBe(
        "Событий: 25",
      );
    });

    test("French draws zero's word in its one form", () => {
      expect(getPluralCategory("fr", 0)).toBe("one");
      expect(frenchWords.translatePlural(DAYS, 0)).toBe("jour");
      expect(frenchWords.translatePlural(DAYS, 2)).toBe("jours");
    });
  });

  test("a locale without the template gives the English sentence", () => {
    const korean: Translator = createTranslator(lookupFrom(ENGLISH), "ko");

    expect(korean.translatePlural(ROWS, 1)).toBe("1 row");
    expect(korean.translatePlural(ROWS, 4)).toBe("4 rows");
  });

  test("without any translation set up English plural rules still apply", () => {
    expect(nothingSetUp.translatePlural(ROWS, 1)).toBe("1 row");
    expect(nothingSetUp.translatePlural(ROWS, 3)).toBe("3 rows");
  });

  test("fills the other placeholders, terms translated with the sentence", () => {
    const values: Record<string, ReturnType<typeof translatableTerm> | string> =
      {
        range: "1-10",
        total: "25",
        itemName: translatableTerm("Incident", { inSentence: true }),
        itemsName: translatableTerm("Incidents", { inSentence: true }),
      };

    expect(english.translatePlural(SHOWING, 25, values)).toBe(
      "Showing 1-10 of 25 incidents",
    );
    expect(english.translatePlural(SHOWING, 1, { ...values, range: "1" })).toBe(
      "Showing 1 of 25 incident",
    );
    expect(german.translatePlural(SHOWING, 25, values)).toBe(
      "1-10 von 25 Vorfälle",
    );
    expect(german.translatePlural(SHOWING, 1, values)).toBe(
      "1-10 von 25 Vorfall",
    );
  });

  test("a caller's own count value wins over the formatted count", () => {
    expect(english.translatePlural(ROWS, 3, { count: "three" })).toBe(
      "three rows",
    );
  });
});

describe("formatNumber", () => {
  test("follows the reader's language", () => {
    expect(english.formatNumber(1234567)).toBe("1,234,567");
    expect(german.formatNumber(1234567)).toBe("1.234.567");
  });

  test("an unusable language code still formats", () => {
    const odd: Translator = createTranslator(undefined, "!!");

    expect(odd.formatNumber(12)).toBe((12).toLocaleString());
  });
});

describe("fillTemplate with terms", () => {
  test("puts a term in as its English text, cased when in a sentence", () => {
    expect(
      fillTemplate("No {{itemsName}} yet.", {
        itemsName: translatableTerm("API Keys", { inSentence: true }),
      }),
    ).toBe("No API keys yet.");
    expect(
      fillTemplate("Create {{itemName}}", {
        itemName: translatableTerm(" Monitor "),
      }),
    ).toBe("Create Monitor");
  });
});

/*
 * A word cased for the middle of a sentence (an inSentence term) takes a
 * capital where the sentence starts with it (#7692). A connection card's
 * French says "Configurez le collecteur OneUptime" and, a sentence later,
 * "Le collecteur OneUptime ne remonte plus de données": one value, cased
 * where each sentence puts it.
 */
describe("a word cased for the middle of a sentence, where a sentence starts with it", () => {
  const SET_UP: string = "Set up the {{agentName}} — it takes a few minutes.";
  const STOPPED: string =
    "OneUptime last heard from this host {{lastHeard}}. The {{agentName}} is no longer reporting.";

  const frenchWith: (collector: string) => Translator = (
    collector: string,
  ): Translator => {
    return createTranslator(
      lookupFrom({
        [SET_UP]:
          "Configurez {{agentName}} — cela ne prend que quelques minutes.",
        [STOPPED]:
          "OneUptime a reçu des données de cet hôte pour la dernière fois {{lastHeard}}. {{agentName}} ne remonte plus de données.",
        "OneUptime collector": collector,
      }),
      "fr",
    );
  };

  const COLLECTOR: ReturnType<typeof translatableTerm> = translatableTerm(
    "OneUptime collector",
    { inSentence: true },
  );
  const MONITORS: ReturnType<typeof translatableTerm> = translatableTerm(
    "Monitors",
    { inSentence: true },
  );

  test("French starts the sentence with the name's capital, and says it lower-case in the middle of one", () => {
    // Stored as the middle of a sentence says it, or with a capital.
    for (const stored of [
      "le collecteur OneUptime",
      "Le collecteur OneUptime",
    ]) {
      const french: Translator = frenchWith(stored);

      expect(
        french.translateTemplate(STOPPED, {
          lastHeard: "il y a 3 heures",
          agentName: COLLECTOR,
        }),
      ).toBe(
        "OneUptime a reçu des données de cet hôte pour la dernière fois il y a 3 heures. Le collecteur OneUptime ne remonte plus de données.",
      );
      expect(french.translateTemplate(SET_UP, { agentName: COLLECTOR })).toBe(
        "Configurez le collecteur OneUptime — cela ne prend que quelques minutes.",
      );
    }
  });

  test("English: at the start of a sentence, after a sentence's end, and on a line of its own", () => {
    for (const [template, filled] of [
      [
        "{{items}} are checked every minute.",
        "Monitors are checked every minute.",
      ],
      ["{{items}} checked:", "Monitors checked:"],
      // A sentence, then a link of its own.
      ["{{items}} are down. See {{link}}", "Monitors are down. See {{link}}"],
      [
        "Nothing is down. {{items}} are checked every minute.",
        "Nothing is down. Monitors are checked every minute.",
      ],
      [
        "Is anything down? {{items}} say no.",
        "Is anything down? Monitors say no.",
      ],
      [
        "Look (see below). {{items}} come next.",
        "Look (see below). Monitors come next.",
      ],
      ['"{{items}}" is a page of its own.', '"Monitors" is a page of its own.'],
      ["Checked\n{{items}} and hosts", "Checked\nMonitors and hosts"],
    ] as Array<[string, string]>) {
      expect(fillTemplate(template, { items: MONITORS })).toBe(filled);
      expect(english.translateTemplate(template, { items: MONITORS })).toBe(
        filled,
      );
    }
  });

  test("Spanish starts a question after its opening mark", () => {
    const spanish: Translator = createTranslator(
      lookupFrom({
        "Are {{items}} up?": "¿{{items}} están activos?",
        "Are all {{items}} up?": "¿Están activos todos los {{items}}?",
        Monitors: "monitores",
      }),
      "es",
    );

    expect(
      spanish.translateTemplate("Are {{items}} up?", { items: MONITORS }),
    ).toBe("¿Monitores están activos?");
    expect(
      spanish.translateTemplate("Are all {{items}} up?", { items: MONITORS }),
    ).toBe("¿Están activos todos los monitores?");
  });

  test("the middle of a sentence, a piece of one and an abbreviation's full stop start none", () => {
    for (const [template, filled] of [
      ["No {{items}} yet.", "No monitors yet."],
      ["Status: {{items}}.", "Status: monitors."],
      ["Pick one, e.g. {{items}}.", "Pick one, e.g. monitors."],
      ["Pick one (i.e. {{items}}).", "Pick one (i.e. monitors)."],
      // Pieces of other sentences, cased where those put them.
      ["{{items}} and hosts", "monitors and hosts"],
      ["{{items}} {{name}}", "monitors web-1"],
    ] as Array<[string, string]>) {
      expect(fillTemplate(template, { items: MONITORS, name: "web-1" })).toBe(
        filled,
      );
    }
  });

  test("a word a language shortens before a value ends no sentence with its full stop", () => {
    const PER_SIGNAL: string =
      "OneUptime AI fixes one resource per {{signal}}.";
    const danish: Translator = createTranslator(
      lookupFrom({
        [PER_SIGNAL]: "OneUptime AI retter én ressource pr. {{signal}}.",
        Incident: "Hændelse",
      }),
      "da",
    );

    expect(
      danish.translateTemplate(PER_SIGNAL, {
        signal: translatableTerm("Incident", { inSentence: true }),
      }),
    ).toBe("OneUptime AI retter én ressource pr. hændelse.");

    for (const [template, filled] of [
      ["Byte pr. {{items}}", "Byte pr. monitors"],
      ["Sendt i dag kl. {{items}}.", "Sendt i dag kl. monitors."],
      // Starting a sentence itself, with its capital.
      ["Ca. {{items}} tilbage.", "Ca. monitors tilbage."],
      ["Máx. {{items}} cada uno.", "Máx. monitors cada uno."],
      ["Filtern, z. B. {{items}}.", "Filtern, z. B. monitors."],
      ["Filtra (ad es. {{items}}).", "Filtra (ad es. monitors)."],
      ["Filtrer (par ex. {{items}}).", "Filtrer (par ex. monitors)."],
      ["Filter (bijv. {{items}}).", "Filter (bijv. monitors)."],
      ["в сред. {{items}}", "в сред. monitors"],
      // Nor does such a full stop make a piece of a sentence one.
      ["{{items}} pr. {{name}}", "monitors pr. web-1"],
      // A unit after a number still ends one, and so does a word of its own.
      [
        "Checked every 5 min. {{items}} are next.",
        "Checked every 5 min. Monitors are next.",
      ],
      ["Así es. {{items}} siguen.", "Así es. Monitors siguen."],
    ] as Array<[string, string]>) {
      expect(fillTemplate(template, { items: MONITORS, name: "web-1" })).toBe(
        filled,
      );
    }
  });

  test("a name, a word as written and a composed value go in as they are", () => {
    expect(fillTemplate("{{name}} is down.", { name: "web-1" })).toBe(
      "web-1 is down.",
    );
    // A Kubernetes kind is written as Kubernetes names it.
    expect(
      fillTemplate("{{kind}} is ready.", { kind: translatableTerm("pod") }),
    ).toBe("pod is ready.");
    expect(
      fillTemplate("{{items}} are next.", {
        items: composedValue((): string => {
          return "monitors and hosts";
        }),
      }),
    ).toBe("monitors and hosts are next.");
    // A word that keeps its own case.
    expect(
      fillTemplate("{{items}} are next.", {
        items: translatableTerm("vCenter Servers", { inSentence: true }),
      }),
    ).toBe("vCenter servers are next.");
  });

  test("German capitals a word it writes lower-case; a script without case is drawn as it is", () => {
    const NEXT: string = "{{items}} come next.";
    const german: Translator = createTranslator(
      lookupFrom({
        [NEXT]: "{{items}} kommen als Nächstes.",
        "Scheduled events": "geplante Ereignisse",
      }),
      "de",
    );
    const persian: Translator = createTranslator(
      lookupFrom({ [NEXT]: "{{items}} بعدی هستند.", Monitors: "مانیتورها" }),
      "fa",
    );

    expect(
      german.translateTemplate(NEXT, {
        items: translatableTerm("Scheduled events", { inSentence: true }),
      }),
    ).toBe("Geplante Ereignisse kommen als Nächstes.");
    expect(persian.translateTemplate(NEXT, { items: MONITORS })).toBe(
      "مانیتورها بعدی هستند.",
    );
  });

  test("a sentence drawn in pieces and a count-dependent one are cased the same", () => {
    expect(
      getSentenceParts({
        translator: frenchWith("le collecteur OneUptime"),
        template: STOPPED,
        slots: ["lastHeard"],
        values: { agentName: COLLECTOR },
      }),
    ).toEqual([
      {
        kind: "text",
        text: "OneUptime a reçu des données de cet hôte pour la dernière fois ",
      },
      { kind: "slot", slot: "lastHeard" },
      {
        kind: "text",
        text: ". Le collecteur OneUptime ne remonte plus de données.",
      },
    ]);
    // An English sentence in pieces.
    expect(
      getSentenceParts({
        translator: english,
        template: "Checked {{lastHeard}}. {{items}} are next.",
        slots: ["lastHeard"],
        values: { items: MONITORS },
      }),
    ).toEqual([
      { kind: "text", text: "Checked " },
      { kind: "slot", slot: "lastHeard" },
      { kind: "text", text: ". Monitors are next." },
    ]);
    expect(
      english.translatePlural(
        {
          one: "{{items}} have {{count}} check.",
          other: "{{items}} have {{count}} checks.",
        },
        2,
        { items: MONITORS },
      ),
    ).toBe("Monitors have 2 checks.");
  });
});

/*
 * A term beside Chinese or Japanese words (#7864). The zh-CN, zh-TW and ja
 * files put a space between their words and a {{placeholder}}: right beside
 * a name in Latin letters ("请设置 OneUptime 收集器"), wrong beside a term
 * the language words in its own script ("请设置 设备上的导出器"). One key
 * takes names of both kinds, so the Translator drops the space where a term
 * and the words meet in Chinese or Japanese on both sides of it.
 */
describe("a term beside Chinese or Japanese words", () => {
  const SET_UP: string = "Set up the {{agentName}} — it takes a few minutes.";
  const STOPPED: string = "The {{agentName}} is no longer reporting.";
  const REVOKES: string = "This revokes the {{agentName}}'s key.";
  const STOPPED_SINCE: string =
    "OneUptime last heard from this host {{lastHeard}}. The {{agentName}} is no longer reporting.";
  const ABOUT: string = "Did you set up the {{agentName}}? {{agentName}}";

  const CHINESE: Dictionary = {
    [SET_UP]: "请设置 {{agentName}}，只需几分钟。",
    [STOPPED]: "{{agentName}} 已不再上报数据。",
    [REVOKES]: "此操作会撤销 {{agentName}} 的密钥。",
    [STOPPED_SINCE]:
      "OneUptime 最后一次收到此主机的数据是在 {{lastHeard}}。{{agentName}} 已不再上报数据。",
    // A space after a full-width question mark: punctuation's spacing.
    [ABOUT]: "你设置了吗？ {{agentName}}",
    "OpenTelemetry exporter on your devices": "设备上的导出器",
    "OneUptime collector": "OneUptime 收集器",
    "Database AI agent": "数据库 AI 代理",
  };

  const EXPORTER: ReturnType<typeof translatableTerm> = translatableTerm(
    "OpenTelemetry exporter on your devices",
    { inSentence: true },
  );
  const COLLECTOR: ReturnType<typeof translatableTerm> = translatableTerm(
    "OneUptime collector",
    { inSentence: true },
  );
  const OTEL_COLLECTOR: ReturnType<typeof translatableTerm> = translatableTerm(
    "OpenTelemetry Collector",
  );
  const DATABASE_AGENT: ReturnType<typeof translatableTerm> =
    translatableTerm("Database AI agent");

  const chinese: Translator = createTranslator(lookupFrom(CHINESE), "zh-CN");

  test("zh-CN: no space where a term and the words meet in Chinese", () => {
    expect(chinese.translateTemplate(SET_UP, { agentName: EXPORTER })).toBe(
      "请设置设备上的导出器，只需几分钟。",
    );
    expect(chinese.translateTemplate(STOPPED, { agentName: COLLECTOR })).toBe(
      "OneUptime 收集器已不再上报数据。",
    );
    // On both sides of it.
    expect(
      chinese.translateTemplate(REVOKES, { agentName: DATABASE_AGENT }),
    ).toBe("此操作会撤销数据库 AI 代理的密钥。");
  });

  test("zh-CN: the space beside a Latin letter stays, on either side", () => {
    expect(chinese.translateTemplate(SET_UP, { agentName: COLLECTOR })).toBe(
      "请设置 OneUptime 收集器，只需几分钟。",
    );
    expect(
      chinese.translateTemplate(STOPPED, { agentName: OTEL_COLLECTOR }),
    ).toBe("OpenTelemetry Collector 已不再上报数据。");
    expect(
      chinese.translateTemplate(REVOKES, { agentName: OTEL_COLLECTOR }),
    ).toBe("此操作会撤销 OpenTelemetry Collector 的密钥。");
  });

  test("a plain value keeps the template's spaces: a name someone typed is set apart", () => {
    expect(
      chinese.translateTemplate(SET_UP, { agentName: "设备上的导出器" }),
    ).toBe("请设置 设备上的导出器，只需几分钟。");
    expect(
      chinese.translateTemplate(REVOKES, { agentName: "数据库 AI 代理" }),
    ).toBe("此操作会撤销 数据库 AI 代理 的密钥。");
    // A date the reader's language writes, and a composed value.
    expect(
      chinese.translateTemplate(STOPPED_SINCE, {
        lastHeard: "几秒前",
        agentName: composedValue((): string => {
          return "数据库代理";
        }),
      }),
    ).toBe(
      "OneUptime 最后一次收到此主机的数据是在 几秒前。数据库代理 已不再上报数据。",
    );
  });

  test("a space beside punctuation is the template's own", () => {
    expect(chinese.translateTemplate(ABOUT, { agentName: EXPORTER })).toBe(
      "你设置了吗？ 设备上的导出器",
    );

    // The wave dash: punctuation of Chinese and Japanese, not a letter.
    const BETWEEN: string = "From {{from}} to {{to}}";
    const days: Translator = createTranslator(
      lookupFrom({
        [BETWEEN]: "{{from}} 〜 {{to}}",
        Monday: "月曜日",
        Friday: "金曜日",
      }),
      "ja",
    );

    expect(
      days.translateTemplate(BETWEEN, {
        from: translatableTerm("Monday"),
        to: translatableTerm("Friday"),
      }),
    ).toBe("月曜日 〜 金曜日");
  });

  test("zh-TW and ja the same way: kana, and the prolonged sound mark, are letters", () => {
    const traditional: Translator = createTranslator(
      lookupFrom({
        [SET_UP]: "請設定 {{agentName}}，只需幾分鐘。",
        [REVOKES]: "這會撤銷 {{agentName}} 的金鑰。",
        "OpenTelemetry exporter on your devices": "裝置上的匯出器",
        "Database AI agent": "資料庫 AI 代理程式",
      }),
      "zh-TW",
    );
    const japanese: Translator = createTranslator(
      lookupFrom({
        [SET_UP]:
          "{{agentName}} をセットアップしてください — 数分で完了します。",
        [REVOKES]: "{{agentName}} のキーを無効にします。",
        [STOPPED_SINCE]:
          "OneUptime がこのホストから最後にデータを受信したのは {{lastHeard}} です。{{agentName}} は報告を停止しています。",
        "OneUptime collector": "OneUptime コレクター",
        "Database AI agent": "データベース AI エージェント",
        "a while ago": "少し前",
      }),
      "ja",
    );

    expect(traditional.translateTemplate(SET_UP, { agentName: EXPORTER })).toBe(
      "請設定裝置上的匯出器，只需幾分鐘。",
    );
    expect(
      traditional.translateTemplate(REVOKES, { agentName: DATABASE_AGENT }),
    ).toBe("這會撤銷資料庫 AI 代理程式的金鑰。");
    expect(japanese.translateTemplate(SET_UP, { agentName: COLLECTOR })).toBe(
      "OneUptime コレクターをセットアップしてください — 数分で完了します。",
    );
    expect(
      japanese.translateTemplate(REVOKES, { agentName: DATABASE_AGENT }),
    ).toBe("データベース AI エージェントのキーを無効にします。");
    expect(
      japanese.translateTemplate(SET_UP, { agentName: OTEL_COLLECTOR }),
    ).toBe(
      "OpenTelemetry Collector をセットアップしてください — 数分で完了します。",
    );
    // A term on both sides of a value's spaces: "少し前" is a term too.
    expect(
      japanese.translateTemplate(STOPPED_SINCE, {
        lastHeard: translatableTerm("a while ago"),
        agentName: COLLECTOR,
      }),
    ).toBe(
      "OneUptime がこのホストから最後にデータを受信したのは少し前です。OneUptime コレクターは報告を停止しています。",
    );
  });

  test("ko, en and the other languages keep the template's spaces", () => {
    // The same words, read as a language that puts spaces between its words.
    for (const language of ["ko", "en", "de", "fa"]) {
      expect(
        createTranslator(lookupFrom(CHINESE), language).translateTemplate(
          SET_UP,
          { agentName: EXPORTER },
        ),
      ).toBe("请设置 设备上的导出器，只需几分钟。");
    }

    const korean: Translator = createTranslator(
      lookupFrom({
        [SET_UP]: "지금 {{agentName}} 설정을 시작하세요. 몇 분이면 됩니다.",
        "OpenTelemetry exporter on your devices": "디바이스의 익스포터",
      }),
      "ko",
    );

    expect(korean.translateTemplate(SET_UP, { agentName: EXPORTER })).toBe(
      "지금 디바이스의 익스포터 설정을 시작하세요. 몇 분이면 됩니다.",
    );
    expect(english.translateTemplate(SET_UP, { agentName: EXPORTER })).toBe(
      "Set up the OpenTelemetry exporter on your devices — it takes a few minutes.",
    );
  });

  test("two terms side by side meet the same way; a term and a typed name do not", () => {
    const ACTION: string = "{{action}} {{itemName}}";
    const KIND_AND_NAME: string = "{{kind}} {{name}}";
    const words: Translator = createTranslator(
      lookupFrom({ Update: "更新", Monitor: "监控器", Host: "主机" }),
      "zh-CN",
    );

    // A template with no words of its own takes the reader's words.
    expect(
      words.translateTemplate(ACTION, {
        action: translatableTerm("Update"),
        itemName: translatableTerm("Monitor"),
      }),
    ).toBe("更新监控器");
    expect(
      words.translateTemplate(KIND_AND_NAME, {
        kind: translatableTerm("Host"),
        name: "数据库一号",
      }),
    ).toBe("主机 数据库一号");
    expect(
      words.translateTemplate(KIND_AND_NAME, {
        kind: translatableTerm("Host"),
        name: "web-1",
      }),
    ).toBe("主机 web-1");
  });

  test("a letter written as a surrogate pair, and the iteration and prolonged sound marks, are letters too", () => {
    const edges: Translator = createTranslator(
      lookupFrom({
        [REVOKES]: "此操作会撤销 {{agentName}} 的密钥。",
        // A character outside the Basic Multilingual Plane (a surrogate pair).
        Rare: "𠀀代理𠀀",
        // The iteration mark "々" and the prolonged sound mark "ー".
        Marks: "人々ー",
      }),
      "zh-CN",
    );

    expect(
      edges.translateTemplate(REVOKES, { agentName: translatableTerm("Rare") }),
    ).toBe("此操作会撤销𠀀代理𠀀的密钥。");
    expect(
      edges.translateTemplate(REVOKES, {
        agentName: translatableTerm("Marks"),
      }),
    ).toBe("此操作会撤销人々ー的密钥。");
  });

  test("a sentence with its values set apart, one drawn in pieces and a count-dependent one meet the same way", () => {
    expect(
      chinese.translateTemplate(
        REVOKES,
        { agentName: DATABASE_AGENT },
        { setsValuesApart: true },
      ),
    ).toBe("此操作会撤销数据库 AI 代理的密钥。");
    // A slot is drawn by the caller: its spaces stay.
    expect(
      getSentenceParts({
        translator: chinese,
        template: STOPPED_SINCE,
        slots: ["lastHeard"],
        values: { agentName: COLLECTOR },
      }),
    ).toEqual([
      { kind: "text", text: "OneUptime 最后一次收到此主机的数据是在 " },
      { kind: "slot", slot: "lastHeard" },
      { kind: "text", text: "。OneUptime 收集器已不再上报数据。" },
    ]);

    const LEFT: PluralTemplate = {
      one: "{{count}} {{itemName}} is left.",
      other: "{{count}} {{itemsName}} are left.",
    };
    const counting: Translator = createTranslator(
      lookupFrom(
        { [LEFT.other]: "剩下 {{itemsName}} {{count}} 个。" },
        {
          Monitors: "监控器",
        },
      ),
      "zh-CN",
    );

    expect(
      counting.translatePlural(LEFT, 3, {
        itemsName: translatableTerm("Monitors", { inSentence: true }),
      }),
    ).toBe("剩下监控器 3 个。");
  });

  test("a value set apart in a sentence read right to left is set apart as before", () => {
    const persian: Translator = createTranslator(
      lookupFrom({
        [STOPPED]: "{{agentName}} دیگر داده‌ای گزارش نمی‌کند.",
        "OneUptime collector": "گردآورنده OneUptime",
      }),
      "fa",
    );

    expect(
      persian.translateTemplate(
        STOPPED,
        { agentName: COLLECTOR },
        { setsValuesApart: true },
      ),
    ).toBe(
      `${FIRST_STRONG_ISOLATE}گردآورنده OneUptime${POP_DIRECTIONAL_ISOLATE} دیگر داده‌ای گزارش نمی‌کند.`,
    );
    // A Persian name in a Chinese sentence.
    expect(
      chinese.translateTemplate(
        SET_UP,
        { agentName: translatableTerm("گردآورنده") },
        { setsValuesApart: true },
      ),
    ).toBe(
      `请设置 ${FIRST_STRONG_ISOLATE}گردآورنده${POP_DIRECTIONAL_ISOLATE}，只需几分钟。`,
    );
  });
});

describe("language", () => {
  test("defaults to English", () => {
    expect(nothingSetUp.language).toBe("en");
    expect(german.language).toBe("de");
  });
});

/*
 * A value put together from other translated strings - names joined with
 * "or", clauses joined into one sentence - goes into a sentence in the
 * sentence's language. A locale with wordings of the pieces but not of the
 * sentence still reads one English sentence, and a locale with the sentence
 * reads the pieces in its own words.
 */
describe("composedValue", () => {
  const NEEDS: string = "Changing this needs {{permissions}}.";
  const EITHER: string = "{{first}} or {{second}}";
  const ROWS_NEED: PluralTemplate = {
    one: "{{count}} row needs {{permissions}}.",
    other: "{{count}} rows need {{permissions}}.",
  };

  const either: ReturnType<typeof composedValue> = composedValue(
    (translator: Translator): string => {
      return translator.translateTemplate(EITHER, {
        first: "Project Owner",
        second: translatableTerm("Incidents"),
      });
    },
  );

  const withSentence: Translator = createTranslator(
    lookupFrom(
      {
        [NEEDS]: "Dafür braucht es {{permissions}}.",
        [EITHER]: "{{first}} oder {{second}}",
        [ROWS_NEED.other]: "{{count}} Zeilen brauchen {{permissions}}.",
        [`${ROWS_NEED.other}_one`]: "{{count}} Zeile braucht {{permissions}}.",
      },
      GERMAN,
      ENGLISH,
    ),
    "de",
  );

  // Has the pieces' wordings, but not the sentence's.
  const withPiecesOnly: Translator = createTranslator(
    lookupFrom({ [EITHER]: "{{first}} oder {{second}}" }, GERMAN, ENGLISH),
    "de",
  );

  test("isComposedValue tells a composed value from terms and plain values", () => {
    expect(isComposedValue(either)).toBe(true);
    expect(isComposedValue(translatableTerm("Incidents"))).toBe(false);
    expect(isComposedValue("x")).toBe(false);
    expect(isComposedValue(3)).toBe(false);
    expect(isComposedValue(null)).toBe(false);
    expect(isComposedValue({ compose: "x" })).toBe(false);
  });

  test("a translated sentence builds it in the reader's language", () => {
    expect(withSentence.translateTemplate(NEEDS, { permissions: either })).toBe(
      "Dafür braucht es Project Owner oder Vorfälle.",
    );
  });

  test("a sentence the locale lacks builds it in English, pieces and all", () => {
    expect(
      withPiecesOnly.translateTemplate(NEEDS, { permissions: either }),
    ).toBe("Changing this needs Project Owner or Incidents.");
  });

  test("English and fillTemplate build it in English", () => {
    expect(english.translateTemplate(NEEDS, { permissions: either })).toBe(
      "Changing this needs Project Owner or Incidents.",
    );
    expect(nothingSetUp.translateTemplate(NEEDS, { permissions: either })).toBe(
      "Changing this needs Project Owner or Incidents.",
    );
    expect(fillTemplate(NEEDS, { permissions: either })).toBe(
      "Changing this needs Project Owner or Incidents.",
    );
  });

  test("a count-dependent sentence builds it in the sentence's language too", () => {
    expect(
      withSentence.translatePlural(ROWS_NEED, 1, { permissions: either }),
    ).toBe("1 Zeile braucht Project Owner oder Vorfälle.");
    expect(
      withSentence.translatePlural(ROWS_NEED, 3, { permissions: either }),
    ).toBe("3 Zeilen brauchen Project Owner oder Vorfälle.");
    expect(
      withPiecesOnly.translatePlural(ROWS_NEED, 3, { permissions: either }),
    ).toBe("3 rows need Project Owner or Incidents.");
  });

  test("it is built with the very translator the sentence is filled with", () => {
    const languages: Array<string> = [];
    const value: ReturnType<typeof composedValue> = composedValue(
      (translator: Translator): string => {
        languages.push(translator.language);
        return "x";
      },
    );

    withSentence.translateTemplate(NEEDS, { permissions: value });
    withPiecesOnly.translateTemplate(NEEDS, { permissions: value });

    expect(languages).toEqual(["de", "en"]);
  });
});

/*
 * A sentence that ends in a value which brings a full stop of its own - a
 * shortened unit, a year, half a day on a 12-hour clock - ends with that
 * one. With the sentence's after it a test page's result read "Ada Lovelace
 * подтвердил по электронной почте через 14 сек.." (#21832).
 */
describe("a sentence that ends in a value with a full stop of its own", () => {
  const ANSWERED: string = "Answered after {{time}}.";
  const ANSWERED_THEN: string =
    "Answered after {{time}}. Nobody else was paged.";
  const QUOTED: string = "They wrote: “Back in {{time}}.”";
  const AGO: string = "{{time}} ago";
  const SECONDS: PluralTemplate = {
    one: "{{count}} second",
    other: "{{count}} seconds",
  };
  const ROWS_AFTER: PluralTemplate = {
    one: "{{count}} row after {{time}}.",
    other: "{{count}} rows after {{time}}.",
  };

  const russianAnswers: Translator = createTranslator(
    lookupFrom({
      [ANSWERED]: "Ответ получен через {{time}}.",
      [ANSWERED_THEN]:
        "Ответ получен через {{time}}. Больше никого не вызвали.",
      [QUOTED]: "Написали: «Вернусь через {{time}}.»",
      [AGO]: "{{time}} назад",
      [SECONDS.other]: "{{count}} сек.",
      [`${SECONDS.other}_one`]: "{{count}} сек.",
      [ROWS_AFTER.other]: "Строк: {{count}}, через {{time}}.",
      [`${ROWS_AFTER.other}_one`]: "Строк: {{count}}, через {{time}}.",
    }),
    "ru",
    { drawsOnPage: true },
  );
  // As the page sets it, the figure held to its unit.
  const seconds: string = russianAnswers.translatePlural(SECONDS, 14);
  const IN_RUSSIAN: string = "14\u{00A0}сек";

  test("the value brings its unit's full stop, and the sentence adds none", () => {
    expect(seconds).toBe(`${IN_RUSSIAN}.`);
    expect(russianAnswers.translateTemplate(ANSWERED, { time: seconds })).toBe(
      `Ответ получен через ${IN_RUSSIAN}.`,
    );
    expect(
      russianAnswers.translateTemplate(ANSWERED_THEN, { time: seconds }),
    ).toBe(`Ответ получен через ${IN_RUSSIAN}. Больше никого не вызвали.`);
    expect(russianAnswers.translateTemplate(QUOTED, { time: seconds })).toBe(
      `Написали: «Вернусь через ${IN_RUSSIAN}.»`,
    );
    expect(
      russianAnswers.translatePlural(ROWS_AFTER, 2, { time: seconds }),
    ).toBe(`Строк: 2, через ${IN_RUSSIAN}.`);
  });

  test("a value the sentence composes does the same", () => {
    expect(
      russianAnswers.translateTemplate(ANSWERED, {
        time: composedValue((translator: Translator): string => {
          return translator.translatePlural(SECONDS, 14);
        }),
      }),
    ).toBe(`Ответ получен через ${IN_RUSSIAN}.`);
  });

  test("in the middle of a sentence the value keeps it", () => {
    expect(russianAnswers.translateTemplate(AGO, { time: seconds })).toBe(
      `${IN_RUSSIAN}. назад`,
    );
  });

  test("set apart in a sentence read right to left, the full stop is the sentence's, outside the value's marks", () => {
    const persian: Translator = createTranslator(
      lookupFrom({ [ANSWERED]: "پاسخ پس از {{time}}." }),
      "fa",
      { drawsOnPage: true },
    );

    expect(
      persian.translateTemplate(
        ANSWERED,
        { time: "۹:۴۹ ق.ظ." },
        { setsValuesApart: true },
      ),
    ).toBe(
      `پاسخ پس از ${FIRST_STRONG_ISOLATE}۹:۴۹ ق.ظ${POP_DIRECTIONAL_ISOLATE}.`,
    );
  });

  test("a sentence a page still has in English does the same; English that is stored keeps both", () => {
    const untranslated: Translator = createTranslator(
      lookupFrom({ [SECONDS.other]: "{{count}} сек." }),
      "ru",
      { drawsOnPage: true },
    );

    for (const setsValuesApart of [false, true]) {
      expect(
        untranslated.translateTemplate(
          ANSWERED,
          { time: "14 сек." },
          { setsValuesApart },
        ),
      ).toBe("Answered after 14 сек.");
    }

    // The pages that read a stored line back look for it word for word.
    expect(fillTemplate(ANSWERED, { time: "14 сек." })).toBe(
      "Answered after 14 сек..",
    );
  });

  test("no other dot is taken for the sentence's full stop, or for a value's", () => {
    const plain: Translator = createTranslator(undefined, "en", {
      drawsOnPage: true,
    });

    for (const [template, values, read] of [
      // An ellipsis, and a dot between two values.
      ["Checking {{host}}...", { host: "Acme Inc." }, "Checking Acme Inc...."],
      ["{{host}}.{{domain}}", { host: "a.", domain: "b" }, "a..b"],
      // A value that ends in dots, or in a number, not in an abbreviation.
      ["It is in {{path}}.", { path: "../.." }, "It is in ../..."],
      ["Waiting for {{name}}.", { name: "more..." }, "Waiting for more...."],
      [
        "It starts with {{prefix}}.",
        { prefix: "10.0." },
        "It starts with 10.0..",
      ],
      // Nothing after the value but another mark.
      ["Is it {{name}}?", { name: "Acme Inc." }, "Is it Acme Inc.?"],
    ] as Array<[string, Record<string, string>, string]>) {
      expect({
        template,
        read: plain.translateTemplate(template, values),
      }).toEqual({ template, read });
    }
  });

  test("the words after a value drawn as an element go without their full stop", () => {
    expect(wordsAfterDrawnValue(".", "5 мин.")).toBe("");
    expect(wordsAfterDrawnValue(". Потом", "5 мин.")).toBe(" Потом");
    expect(wordsAfterDrawnValue(`${POP_DIRECTIONAL_ISOLATE}.`, "۹ ق.ظ.")).toBe(
      POP_DIRECTIONAL_ISOLATE,
    );
    expect(wordsAfterDrawnValue(".", "5 minutes")).toBe(".");
    expect(wordsAfterDrawnValue(" назад.", "5 мин.")).toBe(" назад.");
    expect(wordsAfterDrawnValue("...", "5 мин.")).toBe("...");
  });
});

describe("defensive handling of missing or malformed translation inputs", () => {
  test("translatableTerm coerces undefined and null without rendering [object Object]", () => {
    const missing: ReturnType<typeof translatableTerm> = translatableTerm(
      undefined as unknown as string,
    );
    const fromNull: ReturnType<typeof translatableTerm> = translatableTerm(
      null as unknown as string,
    );

    expect(missing).toEqual({ translatableTerm: "", inSentence: false });
    expect(isTranslatableTerm(missing)).toBe(true);
    expect(isTranslatableTerm(fromNull)).toBe(true);
    expect(
      german.translateTemplate("Create {{itemName}}", { itemName: missing }),
    ).toBe(" erstellen");
    expect(
      english.translateTemplate("Create {{itemName}}", { itemName: missing }),
    ).toBe("Create ");
  });

  test("string helpers tolerate undefined and null inputs without throwing", () => {
    expect(toSentenceTerm(undefined as unknown as string, "en")).toBe("");
    expect(toLabelTerm(undefined as unknown as string, "en")).toBe("");
    expect(getTemplatePlaceholders(undefined as unknown as string)).toEqual([]);
    expect(isOneFormOnlyForOne(undefined as unknown as PluralTemplate)).toBe(
      false,
    );
    expect(fillTemplate(undefined as unknown as string)).toBe("");
    expect(
      fillTemplate("Hello {{name}}", null as unknown as Record<string, string>),
    ).toBe("Hello {{name}}");
    expect(
      fillTemplate("Hello {{name}}", {
        name: undefined as unknown as string,
      }),
    ).toBe("Hello ");
    expect(german.translateTemplate(undefined as unknown as string)).toBe("");
    expect(
      german.translatePlural(undefined as unknown as PluralTemplate, 1),
    ).toBe("");
    expect(
      german.translatePlural(
        {
          one: undefined as unknown as string,
          other: undefined as unknown as string,
        },
        1,
      ),
    ).toBe("");
    expect(german.formatNumber(undefined as unknown as number)).toBe("");
    expect(
      getSentenceLanguage(german, undefined as unknown as PluralTemplate),
    ).toBe("de");
    expect(
      translateNamedAction(german, {
        template: "Create {{itemName}}",
        itemName: undefined as unknown as string,
      }),
    ).toBe(" erstellen");
    expect(
      getSentenceParts({
        translator: german,
        template: undefined as unknown as string,
        slots: ["a"],
      }),
    ).toEqual([]);
    expect(
      getTemplateAround(german, undefined as unknown as string, "a"),
    ).toEqual({ before: "", after: "" });
    expect(formatList(undefined as unknown as Array<string>, german)).toBe("");
    expect(formatInline(undefined as unknown as Array<string>, german)).toBe(
      "",
    );
  });

  test("composedValue returning undefined does not crash wordless, translated, or RTL templates", () => {
    const broken: ReturnType<typeof composedValue> = composedValue(
      (): string => {
        return undefined as unknown as string;
      },
    );
    const persian: Translator = createTranslator(
      (key: string): string | undefined => {
        return key === "Check {{x}}" ? "بررسی {{x}}" : undefined;
      },
      "fa",
    );

    expect(english.translateTemplate("{{x}}", { x: broken })).toBe("");
    expect(english.translateTemplate("Check {{x}}", { x: broken })).toBe(
      "Check ",
    );
    expect(
      persian.translateTemplate(
        "Check {{x}}",
        { x: broken },
        { setsValuesApart: true },
      ),
    ).toBe("بررسی ");
    expect(
      japanese.translateTemplate("{{a}} {{b}}", { a: broken, b: "ok" }),
    ).toBe(" ok");
  });

  test("i18n companion utilities tolerate undefined and non-string inputs", () => {
    expect(withMeaningKeyAsItsWord(undefined as unknown as string)).toBe("");
    expect(
      withNoBreakSpaces(
        undefined as unknown as string,
        undefined as unknown as string,
        "fr",
      ),
    ).toBe("");
    expect(withDurationWordsHeld(undefined as unknown as string)).toBe("");
    expect(withPlainSpaces(undefined as unknown as string)).toBe("");
    expect(setApartInSentence(undefined as unknown as string, "rtl")).toBe("");
    expect(isNumberAlone(undefined as unknown as string)).toBe(false);
    expect(
      isNumberJoinedToASign(
        undefined as unknown as string,
        undefined as unknown as string,
        undefined as unknown as string,
      ),
    ).toBe(false);
    expect(getCodeInSentence(undefined as unknown as string)).toEqual([]);
    expect(setCodeApartInSentence(undefined as unknown as string, "ar")).toBe(
      "",
    );
    expect(writeStatusChangeNote(undefined as unknown as string)).toBe("");
  });
});
