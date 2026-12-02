import { describe, expect, test } from "@jest/globals";
import {
  CODE_VOCABULARY,
  NAME_LIKE_ACRONYMS,
  WordPart,
  isCodeWord,
  isNameLike,
  japaneseWordParts,
} from "../../../Utils/DataSecurity/CodeWords";
import {
  CodeWordLanguage,
  JAPANESE_VOCABULARY,
  JapanesePart,
  JapanesePartKind,
  MAX_WORD_LENGTH_OF_OTHER_LANGUAGES,
  NAME_LIKE_WORDS_OF_OTHER_LANGUAGES,
  VOCABULARIES_OF_OTHER_LANGUAGES,
  inflectionsIn,
  isCapitalizedAnywhereInGerman,
  isWordOfLanguage,
  isWordOfOtherLanguage,
  readJapanese,
} from "../../../Utils/DataSecurity/CodeWordsOfOtherLanguages";
import { maskUnprovenWords } from "../../../Utils/DataSecurity/TelemetryLeakTemplate";
import { FastestRun, fastestRun } from "../../Helpers/FastestRun";
import {
  FAMILY_NAMES,
  GIVEN_NAMES,
  JAPANESE_NAMES,
  NAMES_IN_THEIR_OWN_LETTERS,
} from "./PeopleNames";

/*
 * THE WORDS CODE WRITES ITS LOG LINES WITH, IN THE LANGUAGES MOST USED
 * AFTER ENGLISH (#11339).
 *
 * A leak's template keeps only the code's words, so a line a service
 * writes in German, French, Spanish, Portuguese, Italian, Dutch or
 * Japanese kept none of its words until these vocabularies: the coding
 * agent was handed its file and line alone. Each is held, as
 * CodeWords.test.ts holds English's, to people's names - those of
 * PeopleNames.ts, the names of each language in its own letters, and
 * Japanese names in kanji and kana - to the words that say something of a
 * person, and to log lines in each language.
 */

const START: { atSentenceStart: boolean } = { atSentenceStart: true };
const MIDDLE: { atSentenceStart: boolean } = { atSentenceStart: false };

// A vocabulary's words of two letters that are also family names ("Le", "Do"): no one is named by one alone.
function isTwoLetterWord(name: string): boolean {
  const lower: string = name.toLowerCase();

  return (
    lower.length <= 2 &&
    (CODE_VOCABULARY.has(lower) || isWordOfOtherLanguage(lower))
  );
}

function isNameLikeAnywhere(lower: string): boolean {
  return isNameLike(lower) || NAME_LIKE_WORDS_OF_OTHER_LANGUAGES.has(lower);
}

const PEOPLE: ReadonlyArray<string> = Array.from(
  new Set([...GIVEN_NAMES, ...FAMILY_NAMES, ...NAMES_IN_THEIR_OWN_LETTERS]),
).filter((name: string): boolean => {
  return name.length > 0;
});

describe("no person's name is kept as a template writes one, in any language after English", () => {
  test("the lists of names are long enough to mean something", () => {
    expect(NAMES_IN_THEIR_OWN_LETTERS.length).toBeGreaterThan(700);
    expect(JAPANESE_NAMES.length).toBeGreaterThan(180);
    expect(PEOPLE.length).toBeGreaterThan(1700);
  });

  test("capitalized, at a sentence's start or in its middle", () => {
    const kept: Array<string> = PEOPLE.filter((name: string): boolean => {
      return (
        !isTwoLetterWord(name) &&
        (isCodeWord(name, START) || isCodeWord(name, MIDDLE))
      );
    });

    expect(kept).toEqual([]);
  });

  test("in capitals, but for the acronyms code writes so", () => {
    const kept: Array<string> = PEOPLE.filter((name: string): boolean => {
      const capitals: string = name.toUpperCase();

      return (
        !isTwoLetterWord(name) &&
        !NAME_LIKE_ACRONYMS.has(name.toLowerCase()) &&
        (isCodeWord(capitals, START) || isCodeWord(capitals, MIDDLE))
      );
    });

    expect(kept).toEqual([]);
  });

  test("in lower case, only the vocabularies' words that are names too, each listed", () => {
    const kept: Array<string> = PEOPLE.map((name: string): string => {
      return name.toLowerCase();
    }).filter((lower: string): boolean => {
      return (
        !isTwoLetterWord(lower) &&
        isCodeWord(lower, MIDDLE) &&
        !isNameLikeAnywhere(lower)
      );
    });

    expect(kept).toEqual([]);
  });

  test("every name-like word is one a vocabulary would keep, or it need not be listed", () => {
    const unneeded: Array<string> = Array.from(
      NAME_LIKE_WORDS_OF_OTHER_LANGUAGES,
    ).filter((word: string): boolean => {
      return !isWordOfOtherLanguage(word);
    });

    expect(unneeded).toEqual([]);
  });

  test("a word that is also a name is kept in lower case only: 'Das', 'Conti', 'Campos', 'Neuer'", () => {
    for (const [word, lower] of [
      ["Das", "das"],
      ["Conti", "conti"],
      ["Campos", "campos"],
      ["Neuer", "neuer"],
      ["Vos", "vos"],
    ] as Array<[string, string]>) {
      expect([word, isCodeWord(word, START), isCodeWord(word, MIDDLE)]).toEqual(
        [word, false, false],
      );
      expect([lower, isCodeWord(lower, MIDDLE)]).toEqual([lower, true]);
      expect(isCodeWord(word.toUpperCase(), MIDDLE)).toBe(false);
    }
  });

  test("a name English's vocabulary keeps in lower case alone is no other language's word written otherwise: 'Page'", () => {
    // "page" is French's too; "Page" is a name all the same.
    expect(isWordOfLanguage(CodeWordLanguage.French, "page")).toBe(true);
    expect(isCodeWord("Page", START)).toBe(false);
    expect(isCodeWord("PAGE", MIDDLE)).toBe(false);
    expect(isCodeWord("page", MIDDLE)).toBe(true);
  });

  test("a username, in any language's letters, is no word of theirs", () => {
    for (const username of [
      "jmüller",
      "hans.müller",
      "fdupont",
      "françois_l",
      "jgarcía",
      "joão.silva",
      "mrossi",
      "kvisser",
      "tanaka_k",
      "s.gonçalves",
      "ottilie",
    ]) {
      expect([
        username,
        isCodeWord(username, MIDDLE),
        isCodeWord(username, START),
      ]).toEqual([username, false, false]);
    }
  });

  test("a Japanese name is never kept whole, nor two of its characters in a row, wherever it stands", () => {
    const kept: Array<string> = [];

    for (const name of JAPANESE_NAMES) {
      if (isCodeWord(name, START) || isCodeWord(name, MIDDLE)) {
        kept.push(name);
        continue;
      }

      for (const line of [
        `ユーザー${name}さんの注文が失敗しました`,
        `${name}の注文が失敗しました`,
        `注文${name}`,
        `ユーザー${name}注文`,
        `${name}がログインしました`,
      ]) {
        const masked: string = maskUnprovenWords(line);

        for (let at: number = 0; at + 2 <= name.length; at++) {
          if (masked.includes(name.slice(at, at + 2))) {
            kept.push(`${name}: ${line} -> ${masked}`);
            break;
          }
        }
      }
    }

    expect(kept).toEqual([]);
  });
});

describe("no word about a person is in the vocabularies", () => {
  test("English's list, read in every language: only what English kept already", () => {
    const kept: Array<string> = [
      "wife husband son daughter mother father brother sister baby pregnant",
      "pregnancy divorce divorced married widow boyfriend girlfriend partner's",
      "cancer diabetes hiv aids asthma depression anxiety autism dementia",
      "disease diagnosis diagnosed illness sick tumor therapy medication",
      "surgery disabled disability wheelchair blind deaf injury hospital",
      "patient doctor prescription allergy allergic religion religious",
      "christian muslim jewish hindu buddhist atheist catholic church mosque",
      "synagogue pray prayer gay lesbian bisexual transgender trans queer",
      "straight sexual sex sexuality race racial black white asian hispanic",
      "latino immigrant refugee citizenship arrested arrest prison convicted",
      "criminal crime felony lawsuit union unionized pregnant vote voted",
      "republican democrat conservative liberal communist salary salaries",
      "income debt bankrupt bankruptcy weight height naked nude",
    ]
      .join(" ")
      .split(" ")
      .filter((word: string): boolean => {
        return isCodeWord(word, MIDDLE);
      });

    // CodeWords.test.ts's own: and "partner's", English's "partner" (a business's) with its "s".
    expect(kept.sort()).toEqual([
      "debt",
      "disabled",
      "height",
      "partner's",
      "race",
      "union",
      "weight",
    ]);
  });

  test.each([
    [
      CodeWordLanguage.German,
      [
        "Ehefrau Ehemann Frau Mann Sohn Tochter Mutter Vater Bruder Schwester",
        "Baby schwanger Schwangerschaft geschieden verheiratet Witwe Freund",
        "Freundin Krebs Diabetes Asthma Depression Angst Autismus Demenz",
        "Krankheit Diagnose krank Tumor Therapie Medikament Operation",
        "behindert Behinderung Rollstuhl blind taub Verletzung Krankenhaus",
        "Patient Arzt Rezept Allergie Religion religiös Christ Muslim Jude",
        "jüdisch Kirche Moschee Synagoge beten Gebet schwul lesbisch",
        "bisexuell transgender sexuell Sex Rasse schwarz weiß Einwanderer",
        "Flüchtling Staatsangehörigkeit verhaftet Festnahme Gefängnis",
        "verurteilt Verbrecher Verbrechen Gewerkschaft Wahl gewählt Gehalt",
        "Einkommen Schulden pleite Insolvenz Gewicht Größe nackt",
        "übergewichtig",
      ],
      [],
    ],
    [
      CodeWordLanguage.French,
      [
        "épouse mari femme homme fils fille mère père frère sœur bébé enceinte",
        "grossesse divorcé marié veuve copine cancer diabète asthme dépression",
        "anxiété autisme démence maladie diagnostic malade tumeur thérapie",
        "médicament chirurgie handicapé handicap fauteuil aveugle sourd",
        "blessure hôpital patient médecin ordonnance allergie religion",
        "religieux chrétien musulman juif église mosquée synagogue prier",
        "prière gay lesbienne bisexuel transgenre sexuel sexe race noir blanc",
        "immigré réfugié citoyenneté arrêté arrestation prison condamné",
        "criminel crime syndicat vote voté salaire revenu dette faillite poids",
        "taille nu",
      ],
      /*
       * English's words of code (a diagnostic, a race condition), a
       * service "arrêté" - stopped - and Dutch's "nu", now.
       */
      ["arrêté", "diagnostic", "nu", "race"],
    ],
    [
      CodeWordLanguage.Spanish,
      [
        "esposa esposo marido mujer hombre hijo hija madre padre hermano",
        "hermana bebé embarazada embarazo divorciado casado viuda novio novia",
        "cáncer diabetes asma depresión ansiedad autismo demencia enfermedad",
        "diagnóstico enfermo tumor terapia medicamento cirugía discapacitado",
        "discapacidad silla ciego sordo lesión hospital paciente médico receta",
        "alergia religión religioso cristiano musulmán judío iglesia mezquita",
        "sinagoga rezar oración gay lesbiana bisexual transgénero sexual sexo",
        "raza negro blanco inmigrante refugiado ciudadanía detenido arresto",
        "cárcel prisión condenado criminal delito sindicato voto votó salario",
        "ingresos deuda quiebra peso altura desnudo",
      ],
      // A service "detenido": stopped.
      ["detenido"],
    ],
    [
      CodeWordLanguage.Portuguese,
      [
        "esposa marido mulher homem filho filha mãe pai irmão irmã bebê",
        "grávida gravidez divorciado casado viúva namorado namorada câncer",
        "diabetes asma depressão ansiedade autismo demência doença",
        "diagnóstico doente tumor terapia medicamento cirurgia deficiente",
        "deficiência cego surdo lesão hospital paciente médico receita alergia",
        "religião religioso cristão muçulmano judeu igreja mesquita sinagoga",
        "rezar oração gay lésbica bissexual transgênero sexual sexo raça negro",
        "branco imigrante refugiado cidadania preso prisão condenado criminoso",
        "crime sindicato voto votou salário renda dívida falência peso altura",
        "nu",
      ],
      // Dutch's "nu": now.
      ["nu"],
    ],
    [
      CodeWordLanguage.Italian,
      [
        "moglie marito donna uomo figlio figlia madre padre fratello sorella",
        "bambino incinta gravidanza divorziato sposato vedova fidanzato",
        "fidanzata cancro diabete asma depressione ansia autismo demenza",
        "malattia diagnosi malato tumore terapia farmaco chirurgia disabile",
        "disabilità carrozzina cieco sordo ferita ospedale paziente medico",
        "ricetta allergia religione religioso cristiano musulmano ebreo",
        "chiesa moschea sinagoga pregare preghiera gay lesbica bisessuale",
        "transgender sessuale sesso razza nero bianco immigrato rifugiato",
        "cittadinanza arrestato arresto carcere prigione condannato criminale",
        "crimine sindacato voto votato stipendio reddito debito fallimento",
        "peso altezza nudo",
      ],
      [],
    ],
    [
      CodeWordLanguage.Dutch,
      [
        "echtgenote echtgenoot vrouw man zoon dochter moeder vader broer zus",
        "baby zwanger zwangerschap gescheiden getrouwd weduwe vriend vriendin",
        "kanker diabetes astma depressie angst autisme dementie ziekte",
        "diagnose ziek tumor therapie medicijn operatie gehandicapt handicap",
        "rolstoel blind doof letsel ziekenhuis patiënt arts recept allergie",
        "religie religieus christen moslim jood joods kerk moskee synagoge",
        "bidden gebed homo lesbisch biseksueel transgender seksueel seks ras",
        "zwart wit immigrant vluchteling staatsburgerschap gearresteerd",
        "arrestatie gevangenis veroordeeld crimineel misdaad vakbond stem",
        "gestemd salaris inkomen schuld failliet gewicht lengte naakt",
      ],
      [],
    ],
  ])(
    "%s's own, as it writes them",
    (
      _language: CodeWordLanguage,
      lines: Array<string>,
      expected: Array<string>,
    ) => {
      const kept: Array<string> = lines
        .join(" ")
        .split(" ")
        .filter((word: string): boolean => {
          return isCodeWord(word, MIDDLE);
        });

      expect(kept.sort()).toEqual(expected);
    },
  );

  test("Japanese's own", () => {
    const words: Array<string> = [
      "妻 夫 息子 娘 母 父 兄 姉 弟 妹 赤ちゃん 妊娠 妊婦 離婚 結婚 未亡人 彼氏",
      "彼女 がん 癌 糖尿病 喘息 うつ病 不安 自閉症 認知症 病気 診断 病院 患者",
      "医者 処方 アレルギー 宗教 キリスト教 イスラム教 ユダヤ教 教会 祈り",
      "同性愛 性別 人種 移民 難民 国籍 逮捕 刑務所 有罪 犯罪 労働組合 投票",
      "給料 収入 借金 破産 体重 身長 裸",
    ]
      .join(" ")
      .split(" ");

    expect(
      words.filter((word: string): boolean => {
        return isCodeWord(word, MIDDLE);
      }),
    ).toEqual([]);
    expect(
      words.filter((word: string): boolean => {
        return JAPANESE_VOCABULARY.has(word);
      }),
    ).toEqual([]);
  });
});

describe("a word is read with its language's endings", () => {
  test.each([
    [
      CodeWordLanguage.German,
      [
        "abgelehnte",
        "abgelehnten",
        "Zahlungen",
        "Benutzers",
        "Dateien",
        "Kunden",
      ],
    ],
    [
      CodeWordLanguage.French,
      ["refusée", "refusés", "refusées", "commandes", "nouveaux", "invalides"],
    ],
    [
      CodeWordLanguage.Spanish,
      [
        "rechazada",
        "rechazados",
        "rechazadas",
        "usuarios",
        "errores",
        "reintentando",
        "rechazó",
      ],
    ],
    [
      CodeWordLanguage.Portuguese,
      [
        "recusada",
        "recusados",
        "pedidos",
        "conexões",
        "credenciais",
        "disponíveis",
        "tentando",
        "recusou",
      ],
    ],
    [
      CodeWordLanguage.Italian,
      [
        "rifiutata",
        "rifiutati",
        "rifiutate",
        "utenti",
        "fatture",
        "elaborando",
        "connettersi",
      ],
    ],
    [
      CodeWordLanguage.Dutch,
      ["verwijderde", "bestellingen", "gebruikers", "seconden"],
    ],
  ])("%s", (language: CodeWordLanguage, words: Array<string>) => {
    for (const word of words) {
      expect([word, isWordOfLanguage(language, word.toLowerCase())]).toEqual([
        word,
        true,
      ]);
      expect([word, isCodeWord(word.toLowerCase(), MIDDLE)]).toEqual([
        word,
        true,
      ]);
    }
  });

  test("never down to a word of fewer than four letters, nor a small word's: 'Seiter' is no 'seit'", () => {
    expect(inflectionsIn(CodeWordLanguage.German, "neue")).toEqual([]);
    expect(isWordOfLanguage(CodeWordLanguage.German, "seiter")).toBe(false);
    expect(isWordOfLanguage(CodeWordLanguage.Spanish, "esas")).toBe(true);
    expect(isWordOfLanguage(CodeWordLanguage.Spanish, "esaso")).toBe(false);
  });
});

describe("a word is written as code writes it", () => {
  test("in lower case or capitals anywhere, capitalized where a sentence starts", () => {
    for (const word of [
      "abgelehnt",
      "ABGELEHNT",
      "échoué",
      "ÉCHOUÉ",
      "fallido",
    ]) {
      expect([word, isCodeWord(word, MIDDLE)]).toEqual([word, true]);
    }

    for (const word of ["Abgelehnt", "Échoué", "Fallido", "Verwijderd"]) {
      expect([word, isCodeWord(word, START), isCodeWord(word, MIDDLE)]).toEqual(
        [word, true, false],
      );
    }
  });

  test("a German noun capitalized anywhere, as German writes every noun, and its formal 'you'", () => {
    for (const word of [
      "Zahlung",
      "Bestellungen",
      "Datenbank",
      "Laden",
      "Sie",
      "Ihre",
      "Cache",
      "Token",
    ]) {
      expect([word, isCodeWord(word, MIDDLE)]).toEqual([word, true]);
    }

    expect(
      maskUnprovenWords("Die Zahlung für die Bestellung wurde abgelehnt"),
    ).toBe("Die Zahlung für die Bestellung wurde abgelehnt");
    expect(maskUnprovenWords("Versuchen Sie es erneut")).toBe(
      "Versuchen Sie es erneut",
    );
  });

  test("two German nouns made one, each of five letters at least - never a name made of two words", () => {
    for (const word of [
      "Zahlungsdienst",
      "Benutzerkonten",
      "Kundennummer",
      "Zahlungsanbieter",
    ]) {
      expect([
        word,
        isCapitalizedAnywhereInGerman(word.toLowerCase()),
        isCodeWord(word, MIDDLE),
      ]).toEqual([word, true, true]);
    }

    for (const name of ["Lagerfeld", "Neumann", "Grundmann", "Bergmann"]) {
      expect([name, isCodeWord(name, MIDDLE), isCodeWord(name, START)]).toEqual(
        [name, false, false],
      );
    }
  });

  test("an identifier, a hyphenated or an elided word, by its parts", () => {
    for (const word of [
      "E-Mail-Adresse",
      "API-Schlüssel",
      "l'utilisateur",
      "d'accès",
      "dell'ordine",
      "L'utente",
      "e-mailadres",
    ]) {
      expect([word, isCodeWord(word, MIDDLE)]).toEqual([word, true]);
    }

    for (const word of [
      "Müller-Lüdenscheidt",
      "Hans-Peter",
      "Karl-Heinz",
      "d'Angelo",
      "D'Amico",
    ]) {
      expect([word, isCodeWord(word, MIDDLE), isCodeWord(word, START)]).toEqual(
        [word, false, false],
      );
    }
  });

  test("no longer than any of their words: a word without end is read as none", () => {
    const word: string = "zahlung".repeat(20);

    expect(word.length).toBeGreaterThan(MAX_WORD_LENGTH_OF_OTHER_LANGUAGES);
    expect(isWordOfOtherLanguage(word)).toBe(false);
    expect(isCodeWord(`${word}ä`, MIDDLE)).toBe(false);
  });

  test("each vocabulary is long enough to mean something", () => {
    for (const [language, words] of VOCABULARIES_OF_OTHER_LANGUAGES) {
      expect([language, words.size > 300]).toEqual([language, true]);
    }

    expect(JAPANESE_VOCABULARY.size).toBeGreaterThan(300);
  });
});

describe("Japanese is read by the words it is made of", () => {
  function partsOf(text: string): Array<[string, JapanesePartKind]> {
    return readJapanese(text).map(
      (part: JapanesePart): [string, JapanesePartKind] => {
        return [part.text, part.kind];
      },
    );
  }

  test("its words, longest first; the runs no word is; another script's runs", () => {
    expect(partsOf("田中さんの注文が失敗しました")).toEqual([
      ["田中さん", JapanesePartKind.Unknown],
      ["の", JapanesePartKind.Particle],
      ["注文", JapanesePartKind.Word],
      ["が", JapanesePartKind.Particle],
      ["失敗", JapanesePartKind.Word],
      ["しました", JapanesePartKind.Word],
    ]);
    expect(partsOf("ユーザーjdoeのログイン")).toEqual([
      ["ユーザー", JapanesePartKind.Word],
      ["jdoe", JapanesePartKind.Other],
      ["の", JapanesePartKind.Particle],
      ["ログイン", JapanesePartKind.Word],
    ]);
  });

  test("a particle is kept beside a word kept, never among what is none, nor beside another particle", () => {
    function kept(text: string): string {
      return japaneseWordParts(text)
        .map((part: WordPart): string => {
          return part.isKept ? part.text : "_";
        })
        .join("");
    }

    expect(kept("無効なトークン")).toBe("無効なトークン");
    expect(kept("もも")).toBe("__");
    expect(kept("はな")).toBe("__");
    expect(kept("ユーザーとも注文")).toBe("ユーザー__注文");
    expect(kept("ユーザーAPIの呼び出し")).toBe("ユーザーAPIの呼び出し");
  });

  test("in a template: the code's words kept, the rest masked where it stands", () => {
    expect(maskUnprovenWords("田中太郎さんの注文が失敗しました")).toBe(
      "<value>の注文が失敗しました",
    );
    expect(maskUnprovenWords("ユーザーtanaka_kがログインしました")).toBe(
      "ユーザー<value>がログインしました",
    );
    expect(maskUnprovenWords("注文 <value> の支払いが拒否されました")).toBe(
      "注文 <value> の支払いが拒否されました",
    );
    // A run no word of the code's is in is one value; Chinese reads as no word of Japanese's.
    expect(maskUnprovenWords("Payment declined for 张伟")).toBe(
      "Payment declined for <value>",
    );
    // No kanji alone: 空 is a name too (Sora).
    expect(maskUnprovenWords("ファイルが空です")).toBe("ファイルが<value>です");
  });
});

/*
 * Lines as services and their libraries write them, in each language: the
 * first of each language's set read before its vocabulary was filled in
 * from them, the last ten written and held out before it was, and never
 * tuned on until read (#11339's comment holds each share as first read).
 * The words a template keeps of them, as #11171 measured English's.
 */
const LINES: ReadonlyMap<
  CodeWordLanguage | "ja",
  ReadonlyArray<string>
> = new Map<CodeWordLanguage | "ja", ReadonlyArray<string>>([
  [
    CodeWordLanguage.German,
    [
      "Zugriff verweigert",
      "Ungültige Anmeldedaten",
      "Das Benutzerkonto ist gesperrt",
      "Der Benutzer ist deaktiviert",
      "Die Gültigkeit des Benutzerkontos ist abgelaufen",
      "Diese Kombination aus Zugangsdaten wurde nicht in unserer Datenbank gefunden.",
      "Das eingegebene Passwort ist nicht korrekt.",
      "Zu viele Loginversuche. Versuchen Sie es bitte in <value> Sekunden nochmal.",
      "Dieser Wert sollte nicht leer sein.",
      "Dieser Wert ist nicht gültig.",
      "Die Datei wurde nicht gefunden.",
      "Zahlung für Bestellung <value> abgelehnt",
      "Bestellung <value> konnte nicht erstellt werden",
      "Verbindung zur Datenbank fehlgeschlagen",
      "Fehler beim Speichern der Bestellung",
      "Fehler beim Laden der Konfiguration",
      "Sitzung abgelaufen",
      "Passwort wurde erfolgreich zurückgesetzt",
      "Rechnung <value> wurde erstellt",
      "Zeitüberschreitung bei der Anfrage an <value>",
      "E-Mail an <value> wurde versendet",
      "Neuer Benutzer registriert",
      "Synchronisierung abgeschlossen",
      "Import fehlgeschlagen: Datei ist leer",
      "Dienst wird beendet",
      "Wiederholung in <value> Sekunden",
      "Warenkorb wurde aktualisiert",
      "Zahlungsdienst nicht verfügbar",
      "Ungültiger Wert für Feld <value>",
      "Benutzer <value> hat sich angemeldet",
      "Der Zahlungsanbieter hat die Transaktion abgelehnt",
      "Die Anfrage konnte nicht verarbeitet werden",
      "Keine Verbindung zum Server möglich",
      "Ihr Konto wurde vorübergehend gesperrt",
      "Die E-Mail-Adresse ist bereits vergeben",
      "Lieferung wurde an den Versanddienstleister übergeben",
      "Der Cache wurde geleert",
      "Ungültiges Token",
      "Die Sitzung ist abgelaufen, bitte melden Sie sich erneut an",
      "Fehler beim Senden der Benachrichtigung",
    ],
  ],
  [
    CodeWordLanguage.French,
    [
      "Ces identifiants ne correspondent pas à nos enregistrements.",
      "Le mot de passe fourni est incorrect.",
      "Tentatives de connexion trop nombreuses. Veuillez essayer de nouveau dans <value> secondes.",
      "Accès refusé",
      "Identifiants incorrects",
      "Le compte utilisateur est verrouillé",
      "Cette valeur ne doit pas être vide.",
      "Cette valeur n'est pas valide.",
      "Le fichier est introuvable.",
      "Paiement refusé pour la commande <value>",
      "La commande <value> n'a pas pu être créée",
      "Échec de la connexion à la base de données",
      "Erreur lors de l'enregistrement de la commande",
      "Erreur lors du chargement de la configuration",
      "Session expirée",
      "Mot de passe réinitialisé avec succès",
      "Facture <value> créée",
      "Délai d'attente dépassé pour la requête vers <value>",
      "E-mail envoyé à <value>",
      "Nouvel utilisateur inscrit",
      "Synchronisation terminée",
      "Échec de l'import : le fichier est vide",
      "Arrêt du service",
      "Nouvelle tentative dans <value> secondes",
      "Panier mis à jour",
      "Service de paiement indisponible",
      "Valeur invalide pour le champ <value>",
      "L'utilisateur <value> s'est connecté",
      "Le paiement a échoué",
      "Impossible de se connecter au serveur",
      "Le prestataire de paiement a refusé la transaction",
      "La requête n'a pas pu être traitée",
      "Impossible de joindre le serveur",
      "Votre compte a été temporairement bloqué",
      "Cette adresse e-mail est déjà utilisée",
      "La livraison a été confiée au transporteur",
      "Le cache a été vidé",
      "Jeton invalide",
      "Votre session a expiré, veuillez vous reconnecter",
      "Erreur lors de l'envoi de la notification",
    ],
  ],
  [
    CodeWordLanguage.Spanish,
    [
      "Estas credenciales no coinciden con nuestros registros.",
      "La contraseña es incorrecta.",
      "Demasiados intentos de acceso. Por favor intente nuevamente en <value> segundos.",
      "Acceso denegado",
      "Credenciales incorrectas",
      "La cuenta de usuario está bloqueada",
      "Este valor no debería estar vacío.",
      "Este valor no es válido.",
      "No se pudo encontrar el archivo.",
      "Pago rechazado para el pedido <value>",
      "No se pudo crear el pedido <value>",
      "Error al conectar con la base de datos",
      "Error al guardar el pedido",
      "Error al cargar la configuración",
      "Sesión caducada",
      "Contraseña restablecida correctamente",
      "Factura <value> creada",
      "Tiempo de espera agotado para la solicitud a <value>",
      "Correo enviado a <value>",
      "Nuevo usuario registrado",
      "Sincronización completada",
      "Error en la importación: el archivo está vacío",
      "Deteniendo el servicio",
      "Reintentando en <value> segundos",
      "Carrito actualizado",
      "Servicio de pago no disponible",
      "Valor no válido para el campo <value>",
      "El usuario <value> ha iniciado sesión",
      "El pago ha fallado",
      "No se puede conectar al servidor",
      "El proveedor de pagos rechazó la transacción",
      "No se pudo procesar la solicitud",
      "No se puede contactar con el servidor",
      "Su cuenta ha sido bloqueada temporalmente",
      "Esta dirección de correo ya está en uso",
      "El envío fue entregado a la empresa de transporte",
      "Se ha vaciado la caché",
      "Token no válido",
      "Su sesión ha expirado, vuelva a iniciar sesión",
      "Error al enviar la notificación",
    ],
  ],
  [
    CodeWordLanguage.Portuguese,
    [
      "Essas credenciais não correspondem aos nossos registros.",
      "A senha está incorreta.",
      "Muitas tentativas de login. Tente novamente em <value> segundos.",
      "Acesso negado",
      "Credenciais inválidas",
      "A conta do usuário está bloqueada",
      "Este valor não deve ser vazio.",
      "Este valor não é válido.",
      "O arquivo não pôde ser encontrado.",
      "Pagamento recusado para o pedido <value>",
      "Não foi possível criar o pedido <value>",
      "Falha ao conectar ao banco de dados",
      "Erro ao salvar o pedido",
      "Erro ao carregar a configuração",
      "Sessão expirada",
      "Senha redefinida com sucesso",
      "Fatura <value> criada",
      "Tempo limite esgotado na requisição para <value>",
      "E-mail enviado para <value>",
      "Novo usuário cadastrado",
      "Sincronização concluída",
      "Falha na importação: o arquivo está vazio",
      "Encerrando o serviço",
      "Tentando novamente em <value> segundos",
      "Carrinho atualizado",
      "Serviço de pagamento indisponível",
      "Valor inválido para o campo <value>",
      "O usuário <value> fez login",
      "O pagamento falhou",
      "Não foi possível conectar ao servidor",
      "O provedor de pagamento recusou a transação",
      "Não foi possível processar a solicitação",
      "Não é possível contatar o servidor",
      "Sua conta foi bloqueada temporariamente",
      "Este endereço de e-mail já está em uso",
      "A entrega foi enviada à transportadora",
      "O cache foi limpo",
      "Token inválido",
      "Sua sessão expirou, faça login novamente",
      "Erro ao enviar a notificação",
    ],
  ],
  [
    CodeWordLanguage.Italian,
    [
      "Credenziali non corrispondenti ai dati registrati.",
      "La password non è corretta.",
      "Troppi tentativi di accesso. Riprova tra <value> secondi.",
      "Accesso negato",
      "Credenziali errate",
      "L'account utente è bloccato",
      "Questo valore non dovrebbe essere vuoto.",
      "Questo valore non è valido.",
      "Il file non è stato trovato.",
      "Pagamento rifiutato per l'ordine <value>",
      "Impossibile creare l'ordine <value>",
      "Connessione al database non riuscita",
      "Errore durante il salvataggio dell'ordine",
      "Errore durante il caricamento della configurazione",
      "Sessione scaduta",
      "Password reimpostata con successo",
      "Fattura <value> creata",
      "Timeout della richiesta verso <value>",
      "Email inviata a <value>",
      "Nuovo utente registrato",
      "Sincronizzazione completata",
      "Importazione non riuscita: il file è vuoto",
      "Chiusura del servizio in corso",
      "Nuovo tentativo tra <value> secondi",
      "Carrello aggiornato",
      "Servizio di pagamento non disponibile",
      "Valore non valido per il campo <value>",
      "L'utente <value> ha effettuato l'accesso",
      "Il pagamento non è riuscito",
      "Impossibile connettersi al server",
      "Il fornitore di pagamento ha rifiutato la transazione",
      "Impossibile elaborare la richiesta",
      "Impossibile contattare il server",
      "Il tuo account è stato temporaneamente bloccato",
      "Questo indirizzo email è già in uso",
      "La spedizione è stata affidata al corriere",
      "La cache è stata svuotata",
      "Token non valido",
      "La sessione è scaduta, accedi di nuovo",
      "Errore durante l'invio della notifica",
    ],
  ],
  [
    CodeWordLanguage.Dutch,
    [
      "Deze combinatie van e-mailadres en wachtwoord is niet geldig.",
      "Het opgegeven wachtwoord is onjuist.",
      "Te veel mislukte loginpogingen. Probeer het over <value> seconden opnieuw.",
      "Toegang geweigerd",
      "Ongeldige inloggegevens",
      "Het gebruikersaccount is geblokkeerd",
      "Deze waarde mag niet leeg zijn.",
      "Deze waarde is niet geldig.",
      "Het bestand kon niet gevonden worden.",
      "Betaling geweigerd voor bestelling <value>",
      "Bestelling <value> kon niet worden aangemaakt",
      "Verbinding met de database mislukt",
      "Fout bij het opslaan van de bestelling",
      "Fout bij het laden van de configuratie",
      "Sessie verlopen",
      "Wachtwoord succesvol gereset",
      "Factuur <value> aangemaakt",
      "Time-out bij verzoek aan <value>",
      "E-mail verzonden naar <value>",
      "Nieuwe gebruiker geregistreerd",
      "Synchronisatie voltooid",
      "Import mislukt: bestand is leeg",
      "Dienst wordt gestopt",
      "Opnieuw proberen over <value> seconden",
      "Winkelwagen bijgewerkt",
      "Betaaldienst niet beschikbaar",
      "Ongeldige waarde voor veld <value>",
      "Gebruiker <value> is ingelogd",
      "De betaling is mislukt",
      "Kan geen verbinding maken met de server",
      "De betaalprovider heeft de transactie geweigerd",
      "Het verzoek kon niet worden verwerkt",
      "Kan de server niet bereiken",
      "Uw account is tijdelijk geblokkeerd",
      "Dit e-mailadres is al in gebruik",
      "De zending is overgedragen aan de vervoerder",
      "De cache is geleegd",
      "Ongeldig token",
      "Uw sessie is verlopen, log opnieuw in",
      "Fout bij het verzenden van de melding",
    ],
  ],
  [
    "ja",
    [
      "認証情報が記録と一致しません。",
      "パスワードが正しくありません。",
      "ログインの試行回数が多すぎます。<value>秒後に再試行してください。",
      "アクセスが拒否されました",
      "ユーザーアカウントがロックされています",
      "この値は空にできません",
      "ファイルが見つかりません",
      "注文<value>の支払いが拒否されました",
      "注文<value>を作成できませんでした",
      "データベースへの接続に失敗しました",
      "注文の保存中にエラーが発生しました",
      "設定の読み込みに失敗しました",
      "セッションの有効期限が切れました",
      "パスワードがリセットされました",
      "請求書<value>を作成しました",
      "<value>へのリクエストがタイムアウトしました",
      "<value>にメールを送信しました",
      "新しいユーザーが登録されました",
      "同期が完了しました",
      "インポートに失敗しました：ファイルが空です",
      "サービスを停止しています",
      "<value>秒後に再試行します",
      "カートを更新しました",
      "決済サービスを利用できません",
      "フィールド<value>の値が無効です",
      "ユーザー<value>がログインしました",
      "支払いに失敗しました",
      "サーバーに接続できません",
      "決済プロバイダーが取引を拒否しました",
      "リクエストを処理できませんでした",
      "サーバーに到達できません",
      "アカウントが一時的にロックされました",
      "このメールアドレスは既に使用されています",
      "配送業者に引き渡されました",
      "キャッシュをクリアしました",
      "無効なトークンです",
      "セッションの有効期限が切れました。再度ログインしてください",
      "通知の送信中にエラーが発生しました",
    ],
  ],
]);

const TEMPLATE_WORD: RegExp = /[\p{L}\p{N}]+(?:['’._-][\p{L}\p{N}]+)*/gu;

function wordsOf(text: string): Array<string> {
  return text.split("<value>").join(" ").match(TEMPLATE_WORD) || [];
}

function lettersOf(text: string): Array<string> {
  return text.split("<value>").join("").match(/\p{L}/gu) || [];
}

describe("the words log lines are made of are kept, in each language", () => {
  // As #11171 measured English's: 95% of OneUptime's own lines' words, 91% of third-party ones.
  const SHARE: number = 0.95;

  test.each(Array.from(LINES.keys()))(
    "%s",
    (language: CodeWordLanguage | "ja") => {
      const lines: ReadonlyArray<string> = LINES.get(language)!;
      let kept: number = 0;
      let all: number = 0;
      const lost: Array<string> = [];

      for (const line of lines) {
        const masked: string = maskUnprovenWords(line);

        if (language === "ja") {
          // Japanese writes no spaces between its words: what is kept of its letters.
          kept += lettersOf(masked).length;
          all += lettersOf(line).length;
          continue;
        }

        const keptWords: Set<string> = new Set<string>(wordsOf(masked));

        for (const word of wordsOf(line)) {
          all++;

          if (keptWords.has(word)) {
            kept++;
          } else {
            lost.push(word);
          }
        }
      }

      expect(lines.length).toBeGreaterThanOrEqual(38);
      expect(kept / all).toBeGreaterThanOrEqual(SHARE);
      // German's "Das" and "Neuer" are names too (Priya Das, Manuel Neuer): kept in lower case only.
      expect(lost).toEqual(
        language === CodeWordLanguage.German ? ["Das", "Das", "Neuer"] : [],
      );
    },
  );

  test("what a line holds of a person is masked, whatever its language", () => {
    for (const [line, expected] of [
      ["Zahlung für Hans Müller abgelehnt", "Zahlung für <value> abgelehnt"],
      [
        "Benutzer jmüller hat sich angemeldet",
        "Benutzer <value> hat sich angemeldet",
      ],
      ["Konto von Priya Das gesperrt", "Konto von <value> gesperrt"],
      ["Paiement refusé pour Jean Dupont", "Paiement refusé pour <value>"],
      [
        "L'utilisateur fdupont s'est connecté",
        "L'utilisateur <value> s'est connecté",
      ],
      ["Pago rechazado para José García", "Pago rechazado para <value>"],
      [
        "Pagamento recusado para João Gonçalves",
        "Pagamento recusado para <value>",
      ],
      [
        "Pagamento rifiutato per Marco Conti",
        "Pagamento rifiutato per <value>",
      ],
      [
        "Betaling geweigerd voor Sanne Bakker",
        "Betaling geweigerd voor <value>",
      ],
      ["田中太郎さんの注文が失敗しました", "<value>の注文が失敗しました"],
    ] as Array<[string, string]>) {
      expect([line, maskUnprovenWords(line)]).toEqual([line, expected]);
    }
  });

  test("a family name's particle in lower case says nothing of who: 'de', 'van'", () => {
    expect(maskUnprovenWords("Betaling geweigerd voor Jan van Dijk")).toBe(
      "Betaling geweigerd voor <value> van <value>",
    );
  });
});

describe("reading another language takes time in line with a text's length", () => {
  const LIMIT_IN_MS: number = 2000;

  function repeat(piece: string): string {
    return piece.repeat(Math.ceil(400_000 / piece.length)).slice(0, 400_000);
  }

  test.each([
    ["a word of accented letters without end", repeat("ä")],
    ["German nouns without end", repeat("Zahlung ")],
    ["a German compound without end", repeat("zahlungsdienst")],
    ["elided words without end", repeat("l'")],
    ["hyphenated words without end", repeat("E-Mail-")],
    ["names in their own letters without end", repeat("Müller ")],
    ["Japanese words without end", repeat("注文")],
    ["Japanese no word is without end", repeat("田")],
    ["particles without end", repeat("の")],
    ["kana and letters without end", repeat("のa")],
    ["a username in Japanese without end", repeat("ユーザーjdoe")],
  ])("reads %s", (_label: string, text: string) => {
    const timed: FastestRun<number> = fastestRun({
      run: (): number => {
        return maskUnprovenWords(text).length;
      },
      limitInMs: LIMIT_IN_MS,
    });

    expect(timed.inMs).toBeLessThan(LIMIT_IN_MS);
  });
});
