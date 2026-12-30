// UX rule: Docs/ux/README.md#in-every-language
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readDashboardLocale } from "Common/Tests/Helpers/DashboardLocales";
import {
  EVERY_LOCALE_FOLDER,
  LOCALE_FOLDERS,
  LocaleFolder,
} from "Common/Tests/Helpers/OneWordPerThingRules";

/*
 * A LANGUAGE SPEAKS WITH ONE VOICE (#22195).
 *
 * Every word of a text can be right, and the texts together still read as if
 * two people were speaking:
 *
 *   - OneUptime's Portuguese is Brazil's: "usuário", "arquivo", "excluir".
 *     Some 270 texts were Portugal's: "Anónimo" stood beside "Anônimo",
 *     "Partilhar" beside "Compartilhar";
 *   - the server's Spanish called its reader "tú" in most emails and
 *     "usted" in 145 texts, sometimes both in one email;
 *   - three Dutch pages about on-call said "u" in one line and "je" in the
 *     next, and the Italian upgrade guide "voi" and "tu".
 *
 * OneWordInSentencesPerThing holds a language to one word for a thing; here
 * it is held to one country's words and to one way to address its reader.
 */

const PACKAGES: string = path.resolve(__dirname, "../../..");
const DOCS: string = path.join(PACKAGES, "App/FeatureSet/Docs");
const DASHBOARD_PAGES: string = path.join(
  PACKAGES,
  "App/FeatureSet/Dashboard/src/Pages",
);

interface Said {
  // Where a text stands: its place in a locale file, or a page's line.
  place: string;
  text: string;
}

// Each text of a locale file, by its place in the file ("pages.home.title").
function textsOf(node: unknown, place: string = ""): Array<Said> {
  if (typeof node === "string") {
    return [{ place, text: node }];
  }

  return Object.entries((node ?? {}) as Record<string, unknown>).flatMap(
    ([key, value]: [string, unknown]): Array<Said> => {
      return textsOf(value, place ? `${place}.${key}` : key);
    },
  );
}

function textsOfFile(file: string): Array<Said> {
  return textsOf(JSON.parse(fs.readFileSync(file, "utf8")));
}

function localeFile(folder: LocaleFolder, language: string): string {
  return path.join(PACKAGES, LOCALE_FOLDERS[folder], `${language}.json`);
}

const FENCE: RegExp = /^\s*(?:```|~~~)/;
const CODE: RegExp = /`[^`]*`/g;
const ADDRESS_OF_A_LINK: RegExp = /\]\([^)]*\)/g;

// The lines of a docs page that are not code, without the code and the addresses in them.
function linesOfPage(language: string, page: string): Array<Said> {
  let inSample: boolean = false;

  return fs
    .readFileSync(path.join(DOCS, "Content", language, page), "utf8")
    .split("\n")
    .map((text: string, index: number): Said => {
      const fence: boolean = FENCE.test(text);
      const code: boolean = inSample || fence;

      inSample = fence ? !inSample : inSample;

      return {
        place: `${page}:${index + 1}`,
        text: code
          ? ""
          : text.replace(CODE, " ").replace(ADDRESS_OF_A_LINK, "]"),
      };
    });
}

function pagesOf(language: string): Array<string> {
  return fs
    .readdirSync(path.join(DOCS, "Content", language), { recursive: true })
    .map(String)
    .filter((page: string): boolean => {
      return page.endsWith(".md");
    });
}

// The Dashboard's setup guides, whose words are modules beside their pages.
function guidesOf(language: string): Array<string> {
  return fs
    .readdirSync(DASHBOARD_PAGES)
    .map((product: string): string => {
      return `${product}/DocumentationTranslations/${language}.ts`;
    })
    .filter((guide: string): boolean => {
      return fs.existsSync(path.join(DASHBOARD_PAGES, guide));
    });
}

function linesOfGuide(guide: string): Array<Said> {
  return fs
    .readFileSync(path.join(DASHBOARD_PAGES, guide), "utf8")
    .split("\n")
    .map((text: string, index: number): Said => {
      return { place: `${guide}:${index + 1}`, text: text.replace(CODE, " ") };
    });
}

// The places whose text says one of the words, with the word.
function placesSaying(words: RegExp, texts: Array<Said>): Array<string> {
  return texts.flatMap(({ place, text }: Said): Array<string> => {
    const said: RegExpMatchArray | null = text.match(words);

    return said ? [`${place}: ${said[0]}`] : [];
  });
}

/*
 * Words and spellings of Portugal that Brazil does not use. It says usuário,
 * arquivo, tela, celular, senha, equipe, compartilhar, assinar, registro,
 * controle, seção, faturamento, anônimo, eletrônico, autônomo,
 * criptografar, monitorar, gerenciar, detectar and por padrão.
 *
 * A word both countries have, with two meanings, is left out: "ligação" is a
 * phone call in Brazil, and "eliminar" is to do away with something.
 */
const ONLY_IN_PORTUGAL: RegExp =
  /(?<![\p{L}\p{N}_-])(?:utilizador\p{L}*|ficheiros?|ecrãs?|telemóve\p{L}+|palavras?-passe|equipas?|partilh\p{L}+|subscrev\p{L}+|subscriç\p{L}+|subscritor\p{L}*|registos?|controlos?|secç\p{L}+|fact?uraç\p{L}+|anónim\p{L}+|elec?trónic\p{L}+|autónom\p{L}+|(?:des)?encript\p{L}+|monitoriz\p{L}+|comutador\p{L}*|gerir|gerid\p{L}+|consolas?|connosco|convosco|deteç\p{L}+|detet[aeo]\p{L}*|receç\p{L}+|excepto|correu|correram|por predefinição|terminar sessão)(?![\p{L}\p{N}_-])/iu;

describe("OneUptime's Portuguese", () => {
  test("is told from Portugal's by words that Brazil does not use", () => {
    for (const portugal of [
      "Anónimo",
      "Partilhar formulário",
      "Subscrever o calendário",
      "Gerir subscrição",
      "Introduza a sua palavra-passe",
      "O que correu mal",
      "Os ficheiros da equipa",
      "Comutadores de rede",
      "Deteta falhas",
    ]) {
      expect(portugal).toMatch(ONLY_IN_PORTUGAL);
    }

    for (const brazil of [
      "Anônimo",
      "Compartilhar formulário",
      "Assinar o calendário",
      "Gerenciar assinatura",
      "Digite sua senha",
      "O que deu errado",
      "Os arquivos da equipe",
      "O equipamento da rede",
      "Detecta falhas",
      "Uma ligação telefônica",
      "para eliminar esse limite",
      "Capacidade subscrita",
    ]) {
      expect(brazil).not.toMatch(ONLY_IN_PORTUGAL);
    }
  });

  test("is Brazil's in the Dashboard", () => {
    expect(
      placesSaying(ONLY_IN_PORTUGAL, textsOf(readDashboardLocale("pt"))),
    ).toEqual([]);
  });

  test.each(
    EVERY_LOCALE_FOLDER.map((folder: LocaleFolder) => {
      return [folder];
    }),
  )("is Brazil's in the words of: %s", (folder: LocaleFolder) => {
    const texts: Array<Said> = textsOfFile(localeFile(folder, "pt"));

    expect(texts.length).toBeGreaterThan(20);
    expect(placesSaying(ONLY_IN_PORTUGAL, texts)).toEqual([]);
  });

  test("is Brazil's in the Dashboard's setup guides", () => {
    const guides: Array<string> = guidesOf("pt");

    expect(guides.length).toBeGreaterThan(12);
    expect(
      placesSaying(ONLY_IN_PORTUGAL, guides.flatMap(linesOfGuide)),
    ).toEqual([]);
  });

  test("is Brazil's in the docs and their menu", () => {
    const pages: Array<string> = pagesOf("pt");

    expect(pages.length).toBeGreaterThan(200);
    expect(
      placesSaying(
        ONLY_IN_PORTUGAL,
        pages.flatMap((page: string): Array<Said> => {
          return linesOfPage("pt", page);
        }),
      ),
    ).toEqual([]);
    expect(
      placesSaying(
        ONLY_IN_PORTUGAL,
        textsOfFile(path.join(DOCS, "Locales/pt.json")),
      ),
    ).toEqual([]);
  });
});

/*
 * The server's Spanish: its emails, chat messages, calls and answers. "Usted"
 * hides in the verbs, "Abra" for "Abre", and in "su", which is also "its" and
 * "their". So a sentence is read for a formal request at its start, and
 * "su" for an English "your" that names nobody else's thing.
 */
const USTED: RegExp =
  /(?<!\p{L})(?:[Uu]sted(?:es)?|[Pp]óngase|[Aa]segúrese|Haga|Vaya|Abra|Compruebe|Revise|Introduzca|Escriba|Elija|Seleccione|Inicie|Cree|Añada|Pida|Contacte|Utilice|Use|Configure|Vuelva|Espere|Intente|Inténtelo|Consulte|Solicite|Ignore|Responda|Pulse|Acceda|Verifique|Actualice|Elimine|Guarde|Copie|Pegue|Ponga|Establezca|Ejecute|Defina|Proporcione|Indique|Confirme|Acepte|Instale|Reinicie|Permita|Conceda|Quite|Cambie|Conecte|Lea|Mantenga|Tenga|Deje|Pregunte|Gestione|Desmarque)(?!\p{L})/u;
const SU: RegExp = /(?<!\p{L})[Ss]us?(?!\p{L})/u;
const YOUR: RegExp = /\byours?\b/i;
const SOMEBODY_ELSES: RegExp = /\b(?:its|their|his|her)\b|['’]s\b/i;
// What another page is called, "¿Olvidó su contraseña?", and a value put in.
const NAMED_IN_SPANISH: RegExp = /«[^»]*»|\{\{[^}]*\}\}/g;

function saysUsted(english: string, spanish: string): boolean {
  const said: string = spanish.replace(NAMED_IN_SPANISH, " ");

  return (
    USTED.test(said) ||
    (YOUR.test(english) && !SOMEBODY_ELSES.test(english) && SU.test(said))
  );
}

describe("the server's Spanish", () => {
  test("is read for usted in the verb and in the possessive", () => {
    expect(saysUsted("Open the link above.", "Abra el enlace de arriba.")).toBe(
      true,
    );
    expect(saysUsted("Create your account", "Crear su cuenta")).toBe(true);
    expect(saysUsted("Open the link above.", "Abre el enlace de arriba.")).toBe(
      false,
    );
    expect(saysUsted("Create your account", "Crear tu cuenta")).toBe(false);
    // Somebody else's, and a page's own name.
    expect(
      saysUsted(
        "Your teammate changed their address.",
        "Tu compañero cambió su dirección.",
      ),
    ).toBe(false);
    expect(
      saysUsted(
        "Use Forgot password? to set your password.",
        "Usa «¿Olvidó su contraseña?» para establecer tu contraseña.",
      ),
    ).toBe(false);
    // Not a request: "so that each one runs more".
    expect(
      saysUsted(
        "Let each one run more jobs.",
        "Deja que cada uno ejecute más trabajos.",
      ),
    ).toBe(false);
  });

  test("calls its reader tú in every text", () => {
    const english: Map<string, string> = new Map(
      textsOfFile(localeFile("Server", "en")).map(
        ({ place, text }: Said): [string, string] => {
          return [place, text];
        },
      ),
    );
    const spanish: Array<Said> = textsOfFile(localeFile("Server", "es"));

    expect(spanish.length).toBeGreaterThan(1000);
    expect(
      spanish.filter(({ place, text }: Said): boolean => {
        return saysUsted(english.get(place)!, text);
      }),
    ).toEqual([]);
  });
});

/*
 * Pages that address their reader one way from top to bottom. A page that
 * mixes two ways joins the list when it is put right.
 */
const DUTCH_U: RegExp = /(?<![\p{L}-])(?:u|uw|uzelf)(?![\p{L}-])/iu;
const DUTCH_JE: RegExp =
  /(?<![\p{L}-])(?:je|jij|jou|jouw|jezelf|jullie)(?![\p{L}-])/iu;
const ITALIAN_VOI: RegExp = /(?<!\p{L})(?:voi|vi|vostr[oaie])(?!\p{L})/iu;
const ITALIAN_TU: RegExp = /(?<!\p{L})(?:tu|ti|tuo|tua|tuoi|tue)(?!\p{L})/iu;
// The words of the product, and the names of other pages, which speak as their own page does.
const SAID_ELSEWHERE: RegExp = /\[[^\]]*\]|\*\*[^*]+\*\*|"[^"]*"|“[^”]*”/g;

const ADDRESSED_ONE_WAY: ReadonlyArray<
  [language: string, page: string, says: RegExp, never: RegExp]
> = [
  ["nl", "on-call/schedules.md", DUTCH_U, DUTCH_JE],
  ["nl", "on-call/policies.md", DUTCH_U, DUTCH_JE],
  ["nl", "on-call/escalation-rules.md", DUTCH_U, DUTCH_JE],
  ["nl", "on-call/index.md", DUTCH_JE, DUTCH_U],
  ["nl", "on-call/readiness.md", DUTCH_JE, DUTCH_U],
  ["it", "installation/upgrading.md", ITALIAN_VOI, ITALIAN_TU],
];

describe("a page addresses its reader one way", () => {
  test.each(ADDRESSED_ONE_WAY)(
    "%s: %s",
    (language: string, page: string, says: RegExp, never: RegExp) => {
      const lines: Array<Said> = linesOfPage(language, page).map(
        ({ place, text }: Said): Said => {
          return { place, text: text.replace(SAID_ELSEWHERE, " ") };
        },
      );

      expect(placesSaying(says, lines).length).toBeGreaterThan(5);
      expect(placesSaying(never, lines)).toEqual([]);
    },
  );
});
