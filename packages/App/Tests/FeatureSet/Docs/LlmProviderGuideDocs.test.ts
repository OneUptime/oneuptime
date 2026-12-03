import { SUPPORTED_DOCS_LANGUAGE_CODES } from "Common/Types/Docs/DocsLanguage";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import LlmType from "Common/Types/LLM/LlmType";
import { LLM_PROVIDER_TYPE_COPY } from "Common/UI/Components/AI/LlmProviderFormCopy";
import { MORE_FIELDS_SECTION_TITLE } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import API from "Common/Utils/API";
import LLMService, {
  LLMCompletionRequest,
} from "Common/Server/Utils/LLM/LLMService";
import { startEachTestOnSelfHostedEgressPolicy } from "Common/Tests/Server/Utils/EgressPolicyEnvironment";
import { drawnDashboardLabel } from "./DocsDashboardLabels";
import { drawnPath } from "./DocsProductsMenu";
import { toLatinDigits } from "./DocsTranslationChecks";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The LLM provider guide, in every docs language, against the English page
 * and the product.
 *
 * Fifteen of the sixteen translations fell behind the English page, in
 * languages most of which nobody on the team can proofread. So this reads
 * every copy and holds it to what can be checked without reading it: the
 * English page's sections in the English page's order; the same
 * GLOBAL_LLM_PROVIDER_* variables and examples, and the provider types the
 * startup sync accepts; the provider form's fields, the way to the LLM
 * Providers page and its create button, under the names the dashboard gives
 * them in that language; the models OneUptime itself asks for when a
 * provider's Model Name is left blank; and the capability English leads
 * with.
 */

const PACKAGES_ROOT: string = path.resolve(__dirname, "../../../..");
const CONTENT_DIR: string = path.join(
  PACKAGES_ROOT,
  "App/FeatureSet/Docs/Content",
);
const PAGE: string = "ai/llm-provider.md";

// Registers the global provider from the GLOBAL_LLM_PROVIDER_* variables.
const STARTUP_SYNC: string =
  "App/FeatureSet/Workers/StartupMigrations/SeedGlobalLlmProviderFromEnv.ts";

/*
 * The form Project Settings > AI > LLM Providers creates a provider with:
 * the shared one, which a provider's own page and the Admin Dashboard's
 * Global LLM Providers draw too.
 */
const PROVIDER_FORM: string =
  "Common/UI/Components/AI/LlmProviderFormFields.tsx";

// The pages that draw it.
const PROVIDER_FORM_PAGES: Array<string> = [
  "App/FeatureSet/Dashboard/src/Pages/Settings/LlmProviders.tsx",
  "App/FeatureSet/Dashboard/src/Pages/Settings/LlmProviderView.tsx",
  "App/FeatureSet/AdminDashboard/src/Pages/Settings/LlmProviders/Index.tsx",
];

// Where Project Settings > AI > LLM Providers comes from.
const SETTINGS_LAYOUT: string =
  "App/FeatureSet/Dashboard/src/Pages/Settings/Layout.tsx";
const SETTINGS_MENU: string =
  "App/FeatureSet/Dashboard/src/Pages/Settings/SideMenu.tsx";
const PROVIDER_MODEL: string = "Common/Models/DatabaseModels/LlmProvider.ts";

const TRANSLATIONS: Array<string> = SUPPORTED_DOCS_LANGUAGE_CODES.filter(
  (language: string): boolean => {
    return language !== "en";
  },
);

const GLOBAL_PROVIDER_VARIABLE: RegExp = /GLOBAL_LLM_PROVIDER_[A-Z_]+/g;

// A line of an example that sets one of them.
const GLOBAL_PROVIDER_SETTING: RegExp = /^GLOBAL_LLM_PROVIDER_[A-Z_]+=/;

const FENCE: RegExp = /^\s*```(.*)$/;

function readPage(language: string): string {
  return fs.readFileSync(path.join(CONTENT_DIR, language, PAGE), "utf8");
}

interface Outline {
  headingLevels: Array<number>;
  fences: Array<string>;
}

/*
 * The page's skeleton: the level of each heading, in order, and the info
 * string of each fenced block. A "#" inside a fence is a shell comment, not
 * a heading. A diagram's caption is written in the page's language
 * (AiDocsTranslations holds it), so a diagram counts by its kind alone.
 */
function outlineOf(markdown: string): Outline {
  const outline: Outline = { headingLevels: [], fences: [] };
  let inFence: boolean = false;

  for (const line of markdown.split("\n")) {
    const fence: RegExpMatchArray | null = line.match(FENCE);

    if (fence) {
      if (!inFence) {
        const info: string = fence[1]!.trim();

        outline.fences.push(info.startsWith("mermaid") ? "mermaid" : info);
      }

      inFence = !inFence;
      continue;
    }

    const heading: RegExpMatchArray | null = inFence
      ? null
      : line.match(/^(#{1,6}) /);

    if (heading) {
      outline.headingLevels.push(heading[1]!.length);
    }
  }

  return outline;
}

function fencedLines(markdown: string): Array<string> {
  const lines: Array<string> = [];
  let inFence: boolean = false;

  for (const line of markdown.split("\n")) {
    if (FENCE.test(line)) {
      inFence = !inFence;
      continue;
    }

    if (inFence) {
      lines.push(line.trim());
    }
  }

  return lines;
}

function globalProviderVariablesIn(markdown: string): Array<string> {
  return [...new Set(markdown.match(GLOBAL_PROVIDER_VARIABLE) || [])].sort();
}

/*
 * What the dashboard draws for a label in that language, Persian included
 * (the AI pages name the Dashboard as each language's Dashboard draws it).
 */
function dashboardLabel(language: string, english: string): string {
  return drawnDashboardLabel(language, english);
}

// One field of the provider form, from its key to the next field's.
function formField(field: string): string {
  const form: string = fs.readFileSync(
    path.join(PACKAGES_ROOT, PROVIDER_FORM),
    "utf8",
  );
  const start: number = form.search(
    new RegExp(`field: \\{\\s*${field}: true,`),
  );

  if (start === -1) {
    return "";
  }

  const next: number = form.indexOf("field: {", start + 1);

  return form.slice(start, next === -1 ? undefined : next);
}

function formFieldTitle(field: string): string {
  return formField(field).match(/title: "([^"]+)"/)?.[1] || "";
}

function hasBulletFor(markdown: string, label: string): boolean {
  return markdown.split("\n").some((line: string): boolean => {
    return line.startsWith(`- **${label}**`);
  });
}

/*
 * A heading's section: the heading line and everything under it, up to the
 * next heading of the same level or higher.
 */
function sectionOf(markdown: string, heading: string): string {
  const lines: Array<string> = markdown.split("\n");
  const start: number = lines.indexOf(heading);

  if (start === -1) {
    return "";
  }

  const level: number = heading.indexOf(" ");
  let end: number = start + 1;
  let inFence: boolean = false;

  for (; end < lines.length; end++) {
    if (FENCE.test(lines[end]!)) {
      inFence = !inFence;
      continue;
    }

    const next: RegExpMatchArray | null = inFence
      ? null
      : lines[end]!.match(/^(#{1,6}) /);

    if (next && next[1]!.length <= level) {
      break;
    }
  }

  return lines.slice(start, end).join("\n");
}

// The models a provider's section lists, in order.
function listedModels(markdown: string, provider: string): Array<string> {
  return [
    ...sectionOf(markdown, `### ${provider}`).matchAll(/^ {3}- `([^`]+)` /gm),
  ].map((match: RegExpMatchArray): string => {
    return match[1]!;
  });
}

// The model a provider section's example configuration uses.
function exampleModel(markdown: string, provider: string): string {
  const example: Array<string> = fencedLines(
    sectionOf(markdown, `### ${provider}`),
  );

  return example[example.length - 1]?.split(": ")[1] || "";
}

// The model LLMService asks a provider for, given this provider config.
async function modelRequestedBy(
  llmProviderConfig: {
    llmType: LlmType;
    apiKey: string;
    baseUrl: string;
  },
  reply: JSONObject,
): Promise<string> {
  const post: ReturnType<typeof jest.spyOn> = jest
    .spyOn(API, "post")
    .mockResolvedValue({
      jsonData: reply,
    } as unknown as HTTPResponse<JSONObject>) as ReturnType<typeof jest.spyOn>;

  await LLMService.getCompletion({
    llmProviderConfig,
    messages: [{ role: "user", content: "which incidents are active?" }],
  });

  const request: { data: JSONObject } = post.mock.calls[0]![0] as {
    data: JSONObject;
  };

  return request.data["model"] as string;
}

// The cells after the variable's own, in the table row that documents it.
function tableRowOf(markdown: string, variable: string): string | undefined {
  return markdown
    .split("\n")
    .find((line: string): boolean => {
      return new RegExp(`^\\|\\s*\`${variable}\`\\s*\\|`).test(line);
    })
    ?.replace(new RegExp(`^\\|\\s*\`${variable}\`\\s*\\|`), "");
}

describe("every translation of the LLM provider guide has the English page's sections", () => {
  test("every docs language is checked", () => {
    expect(SUPPORTED_DOCS_LANGUAGE_CODES).toHaveLength(17);
    expect(TRANSLATIONS).toHaveLength(16);
  });

  test.each(TRANSLATIONS)("%s", (language: string) => {
    expect(outlineOf(readPage(language))).toEqual(outlineOf(readPage("en")));
  });
});

describe("every LLM provider guide documents the GLOBAL_LLM_PROVIDER_* variables", () => {
  const englishVariables: Array<string> = globalProviderVariablesIn(
    readPage("en"),
  );

  test("the English page documents only variables the startup sync reads", () => {
    const startupSync: string = fs.readFileSync(
      path.join(PACKAGES_ROOT, STARTUP_SYNC),
      "utf8",
    );

    expect(englishVariables).toEqual([
      "GLOBAL_LLM_PROVIDER_API_KEY",
      "GLOBAL_LLM_PROVIDER_BASE_URL",
      // A smaller model for the short calls (#12383).
      "GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME",
      "GLOBAL_LLM_PROVIDER_MODEL_NAME",
      "GLOBAL_LLM_PROVIDER_NAME",
      "GLOBAL_LLM_PROVIDER_TYPE",
    ]);

    for (const variable of englishVariables) {
      expect(startupSync).toContain(`process.env["${variable}"]`);
    }
  });

  test.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s gives each variable a row of its own",
    (language: string) => {
      const markdown: string = readPage(language);

      expect(globalProviderVariablesIn(markdown)).toEqual(englishVariables);

      for (const variable of englishVariables) {
        expect({ variable, row: tableRowOf(markdown, variable) }).toEqual({
          variable,
          row: expect.any(String),
        });
      }
    },
  );

  test.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s lists every provider type GLOBAL_LLM_PROVIDER_TYPE takes, and no other",
    (language: string) => {
      const row: string =
        tableRowOf(readPage(language), "GLOBAL_LLM_PROVIDER_TYPE") || "";
      const listed: Array<string> = [...row.matchAll(/`([^`]+)`/g)].map(
        (match: RegExpMatchArray): string => {
          return match[1]!;
        },
      );

      expect(listed).toEqual(Object.values(LlmType));
    },
  );

  test.each(TRANSLATIONS)(
    "%s sets the variables exactly as the English examples do",
    (language: string) => {
      const settingsIn: (markdown: string) => Array<string> = (
        markdown: string,
      ): Array<string> => {
        return fencedLines(markdown).filter((line: string): boolean => {
          return GLOBAL_PROVIDER_SETTING.test(line);
        });
      };

      expect(settingsIn(readPage(language))).toEqual(
        settingsIn(readPage("en")),
      );
    },
  );
});

describe("every LLM provider guide calls the provider field what the form calls it", () => {
  const fieldTitle: string = formFieldTitle("llmType");

  /*
   * The form's field was called LLM Type, and the guides went on using that
   * name, in every spelling their languages gave it, after it was renamed.
   */
  const OLD_NAMES: Array<string> = [
    "LLM Type",
    "LLM-Typ",
    "LLM-type",
    "Tipo de LLM",
    "Tipo LLM",
    "Type de LLM",
    "LLM タイプ",
    "LLM の種類",
    "LLM 유형",
    "LLM 类型",
    "типа LLM",
  ];

  test("the form's provider type field is titled LLM Provider", () => {
    expect(fieldTitle).toBe("LLM Provider");
  });

  /*
   * The field is the form's first step now, a card per provider, which the
   * guide's step names in bold rather than as one bullet among the fields.
   */
  test.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s names the field as the dashboard draws it",
    (language: string) => {
      const label: string = dashboardLabel(language, fieldTitle);
      const markdown: string = readPage(language);

      expect({
        label,
        named: markdown.includes(`**${label}**`),
        listedAsField: hasBulletFor(markdown, label),
      }).toEqual({ label, named: true, listedAsField: false });
    },
  );

  test.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s keys the provider of every example by that name",
    (language: string) => {
      const keys: Array<string> = [];

      for (const line of fencedLines(readPage(language))) {
        const provider: RegExpMatchArray | null = line.match(
          /^(.+): (OpenAI|Anthropic|Ollama|OpenAI Compatible)$/,
        );

        if (provider) {
          keys.push(provider[1]!);
        }
      }

      // OpenAI, Anthropic, Ollama, OpenAI Compatible, in-cluster vLLM.
      expect(keys).toHaveLength(5);

      for (const key of keys) {
        expect([fieldTitle, dashboardLabel(language, fieldTitle)]).toContain(
          key,
        );
      }
    },
  );

  test.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s no longer calls it LLM Type",
    (language: string) => {
      const markdown: string = readPage(language).toLowerCase();

      expect(
        OLD_NAMES.filter((name: string): boolean => {
          return markdown.includes(name.toLowerCase());
        }),
      ).toEqual([]);
    },
  );
});

describe("every LLM provider guide says what is under More fields", () => {
  const FOLDED: Array<string> = [
    "description",
    "isDefault",
    "additionalParams",
    "requestTimeoutInSeconds",
    "fastModelName",
  ];

  test("the form folds Description, Set as Default, Additional Parameters, Response Timeout and Fast Model Name under More fields", () => {
    expect(formFieldTitle("description")).toBe("Description");
    expect(formFieldTitle("isDefault")).toBe("Set as Default");
    expect(formFieldTitle("additionalParams")).toBe("Additional Parameters");
    expect(formFieldTitle("requestTimeoutInSeconds")).toBe(
      "Response Timeout (Seconds)",
    );
    expect(formFieldTitle("fastModelName")).toBe("Fast Model Name");

    for (const field of FOLDED) {
      expect(formField(field)).toContain("collapsibleSection: advancedSection");
    }
  });

  test.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s names the fold and its fields as the dashboard draws them",
    (language: string) => {
      const fold: string = dashboardLabel(language, MORE_FIELDS_SECTION_TITLE);
      const bullet: string | undefined = readPage(language)
        .split("\n")
        .find((line: string): boolean => {
          return line.startsWith(`- **${fold}**`);
        });

      expect({ fold, bullet }).toEqual({ fold, bullet: expect.any(String) });

      for (const field of FOLDED) {
        expect(bullet).toContain(
          `**${dashboardLabel(language, formFieldTitle(field))}**`,
        );
      }

      expect(bullet).toContain('`{"temperature": 0.2}`');
    },
  );
});

/*
 * Issue #6438: a self-hosted model took longer to answer than the 120
 * seconds every provider was given, and nothing could change that. A
 * provider's Response Timeout now can; each guide says how long OneUptime
 * waits when it is left empty, for Ollama too, and what it may be set to -
 * the numbers LLMService and the form use, in the page's own digits.
 */
describe("every LLM provider guide says how long OneUptime waits for a provider", () => {
  startEachTestOnSelfHostedEgressPolicy();

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const DIGIT_GROUP: RegExp = /(\d)[\s.,'٬](\d{3})(?!\d)/g;

  /*
   * The numbers a text states, code left out, in any digits and digit
   * groups: "3,600", "3.600", "3 600" and "۳٬۶۰۰" are all 3600.
   */
  function numbersIn(text: string): Array<number> {
    let joined: string = toLatinDigits(text.replace(/`[^`\n]*`/g, " "));
    let previous: string = "";

    while (joined !== previous) {
      previous = joined;
      joined = joined.replace(DIGIT_GROUP, "$1$2");
    }

    return Array.from(joined.matchAll(/\d+/g)).map(
      (match: RegExpMatchArray): number => {
        return Number(match[0]);
      },
    );
  }

  // How long LLMService waits for this provider, with no timeout of its own.
  async function secondsWaitedFor(
    llmProviderConfig: {
      llmType: LlmType;
      apiKey?: string;
      baseUrl: string;
    },
    reply: JSONObject,
  ): Promise<number> {
    const post: ReturnType<typeof jest.spyOn> = jest
      .spyOn(API, "post")
      .mockResolvedValue({
        jsonData: reply,
      } as unknown as HTTPResponse<JSONObject>) as ReturnType<
      typeof jest.spyOn
    >;

    await LLMService.getCompletion({
      llmProviderConfig: { ...llmProviderConfig, modelName: "a-model" },
      messages: [{ role: "user", content: "which incidents are active?" }],
    });

    const request: { options: { timeout: number } } = post.mock
      .calls[0]![0] as { options: { timeout: number } };

    return request.options.timeout / 1000;
  }

  // What the bullet says after the timeout's label.
  function timeoutPart(language: string): string {
    const fold: string = dashboardLabel(language, MORE_FIELDS_SECTION_TITLE);
    const label: string = `**${dashboardLabel(
      language,
      formFieldTitle("requestTimeoutInSeconds"),
    )}**`;
    const bullet: string =
      readPage(language)
        .split("\n")
        .find((line: string): boolean => {
          return line.startsWith(`- **${fold}**`);
        }) || "";

    return bullet.includes(label) ? bullet.split(label)[1]! : "";
  }

  test("the numbers: 120 seconds left empty, 300 for Ollama, and 10 to 3,600 seconds, which the form allows", async () => {
    // A private address, which a self-hosted install reaches.
    expect(
      await secondsWaitedFor(
        {
          llmType: LlmType.OpenAI,
          apiKey: "sk-test",
          baseUrl: "http://10.0.0.12:8000/v1",
        },
        { choices: [{ message: { content: "OK" }, finish_reason: "stop" }] },
      ),
    ).toBe(120);

    jest.restoreAllMocks();

    expect(
      await secondsWaitedFor(
        { llmType: LlmType.Ollama, baseUrl: "http://10.0.0.12:11434" },
        {
          message: { role: "assistant", content: "OK" },
          prompt_eval_count: 1,
          eval_count: 1,
        },
      ),
    ).toBe(300);

    expect(LLMService.MIN_PROVIDER_TIMEOUT_IN_SECONDS).toBe(10);
    expect(LLMService.MAX_PROVIDER_TIMEOUT_IN_SECONDS).toBe(3600);

    const field: string = formField("requestTimeoutInSeconds");

    expect(field).toContain(
      `minValue: ${LLMService.MIN_PROVIDER_TIMEOUT_IN_SECONDS},`,
    );
    expect(field).toContain(
      `maxValue: ${LLMService.MAX_PROVIDER_TIMEOUT_IN_SECONDS},`,
    );
  });

  test("the numbers read in any digits and digit groups", () => {
    expect(numbersIn("from 10 to 3,600 seconds")).toEqual([10, 3600]);
    expect(numbersIn("de 10 à 3 600 secondes")).toEqual([10, 3600]);
    expect(numbersIn("von 10 bis 3.600 Sekunden")).toEqual([10, 3600]);
    expect(numbersIn("از ۱۰ تا ۳٬۶۰۰ ثانیه")).toEqual([10, 3600]);
    expect(numbersIn('`{"temperature": 0.2}` and 120')).toEqual([120]);
  });

  test.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s gives the timeout left empty, Ollama's and the range",
    (language: string) => {
      const part: string = timeoutPart(language);

      expect({ language, part }).toEqual({
        language,
        part: expect.any(String),
      });
      expect(part.length).toBeGreaterThan(0);
      expect(numbersIn(part)).toEqual(
        expect.arrayContaining([
          120,
          300,
          LLMService.MIN_PROVIDER_TIMEOUT_IN_SECONDS,
          LLMService.MAX_PROVIDER_TIMEOUT_IN_SECONDS,
        ]),
      );
      // Ollama is named: its own default is the 300 seconds.
      expect(part).toContain("Ollama");
    },
  );
});

describe("every LLM provider guide recommends the models OneUptime defaults to", () => {
  startEachTestOnSelfHostedEgressPolicy();

  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * Model ids and names the guides used to recommend, long since retired,
   * matched in any case: "gpt-4o", "Production GPT-4", "Claude 3 Opus".
   */
  const RETIRED_MODELS: Array<string> = [
    "gpt-4",
    "gpt-3.5",
    "claude-3",
    "claude 3",
    "llama 2",
    "codellama",
  ];

  test("with Model Name left blank, OpenAI and Anthropic are asked for the model the English page recommends first", async () => {
    const english: string = readPage("en");

    // A private address, which a self-hosted install reaches.
    expect(
      await modelRequestedBy(
        {
          llmType: LlmType.OpenAI,
          apiKey: "sk-test",
          baseUrl: "http://10.0.0.12:8000/v1",
        },
        { choices: [{ message: { content: "OK" }, finish_reason: "stop" }] },
      ),
    ).toBe(listedModels(english, "OpenAI")[0]);

    jest.restoreAllMocks();

    expect(
      await modelRequestedBy(
        {
          llmType: LlmType.Anthropic,
          apiKey: "sk-ant-test",
          baseUrl: "http://10.0.0.12:8000/v1",
        },
        { content: [{ type: "text", text: "OK" }], stop_reason: "end_turn" },
      ),
    ).toBe(listedModels(english, "Anthropic")[0]);
  });

  test.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s lists the English page's models, and configures its example with the first",
    (language: string) => {
      const markdown: string = readPage(language);

      for (const provider of ["OpenAI", "Anthropic"]) {
        const listed: Array<string> = listedModels(markdown, provider);

        expect({ provider, listed }).toEqual({
          provider,
          listed: listedModels(readPage("en"), provider),
        });
        expect({ provider, example: exampleModel(markdown, provider) }).toEqual(
          { provider, example: listed[0] },
        );
      }
    },
  );

  test.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s gives the English page's Model Name examples",
    (language: string) => {
      const examplesIn: (markdown: string, label: string) => Array<string> = (
        markdown: string,
        label: string,
      ): Array<string> => {
        const bullet: string =
          markdown.split("\n").find((line: string): boolean => {
            return line.startsWith(`- **${label}**`);
          }) || "";

        return [...bullet.matchAll(/`([^`]+)`/g)].map(
          (match: RegExpMatchArray): string => {
            return match[1]!;
          },
        );
      };

      expect(
        examplesIn(
          readPage(language),
          dashboardLabel(language, formFieldTitle("modelName")),
        ),
      ).toEqual(examplesIn(readPage("en"), formFieldTitle("modelName")));
    },
  );

  test.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s names no retired model",
    (language: string) => {
      const markdown: string = readPage(language).toLowerCase();

      expect(
        RETIRED_MODELS.filter((model: string): boolean => {
          return markdown.includes(model);
        }),
      ).toEqual([]);
    },
  );
});

describe("every LLM provider guide says what OneUptime does with a current Claude model", () => {
  /*
   * Issue #4583: current Claude models refuse temperature, top_p and top_k,
   * and think before they answer. The Anthropic section says what OneUptime
   * does about both and how to make the models think less, and names, in
   * inline code, the settings involved. Those names are a promise about
   * LLMService, so they are held to it here, and every translation has to
   * name the same ones.
   */
  startEachTestOnSelfHostedEgressPolicy();

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const INLINE_CODE: RegExp = /`([^`]+)`/g;

  const EFFORT_EXAMPLE: string = '{"output_config": {"effort": "low"}}';

  const SAMPLING_PARAMETERS: Array<string> = ["temperature", "top_p", "top_k"];

  const FIELDS_ONEUPTIME_KEEPS: Array<string> = [
    "model",
    "messages",
    "system",
    "tools",
    "tool_choice",
    "stream",
  ];

  // The inline code of the Anthropic section after its example configuration.
  function currentModelSettings(markdown: string): Array<string> {
    const section: string = sectionOf(markdown, "### Anthropic");
    const afterExample: string = section.slice(section.lastIndexOf("```") + 3);

    return [...afterExample.matchAll(INLINE_CODE)]
      .map((match: RegExpMatchArray): string => {
        return match[1]!;
      })
      .sort();
  }

  // The body LLMService sends Anthropic for this request.
  async function anthropicRequestBody(
    modelName: string,
    request: Partial<LLMCompletionRequest>,
  ): Promise<JSONObject> {
    const post: ReturnType<typeof jest.spyOn> = jest
      .spyOn(API, "post")
      .mockResolvedValue({
        jsonData: {
          content: [{ type: "text", text: "OK" }],
          stop_reason: "end_turn",
        },
      } as unknown as HTTPResponse<JSONObject>) as ReturnType<
      typeof jest.spyOn
    >;

    await LLMService.getCompletion({
      llmProviderConfig: {
        llmType: LlmType.Anthropic,
        apiKey: "sk-ant-test",
        // A private address, which a self-hosted install reaches.
        baseUrl: "http://10.0.0.12:8000/v1",
        modelName: modelName,
      },
      messages: [
        { role: "system", content: "be brief" },
        { role: "user", content: "which incidents are active?" },
      ],
      ...request,
    });

    const body: JSONObject = (post.mock.calls[0]![0] as { data: JSONObject })
      .data;

    jest.restoreAllMocks();

    return body;
  }

  test("the English page names the sampling parameters, the effort setting and the fields OneUptime keeps", () => {
    expect(currentModelSettings(readPage("en"))).toEqual(
      [
        ...SAMPLING_PARAMETERS,
        EFFORT_EXAMPLE,
        ...FIELDS_ONEUPTIME_KEEPS,
      ].sort(),
    );
  });

  test.each(TRANSLATIONS)("%s names the same settings", (language: string) => {
    expect(currentModelSettings(readPage(language))).toEqual(
      currentModelSettings(readPage("en")),
    );
  });

  test("a current model never gets the sampling parameters the page names", async () => {
    const body: JSONObject = await anthropicRequestBody(
      listedModels(readPage("en"), "Anthropic")[0]!,
      {
        temperature: 0.2,
        additionalParams: { temperature: 0.2, top_p: 0.9, top_k: 40 },
      },
    );

    for (const parameter of SAMPLING_PARAMETERS) {
      expect({ parameter, sent: body[parameter] }).toEqual({
        parameter,
        sent: undefined,
      });
    }
  });

  test("the effort setting it suggests is JSON that reaches every request, a protected one included", async () => {
    const effort: JSONObject = JSON.parse(EFFORT_EXAMPLE) as JSONObject;

    for (const protectRequestParameters of [false, true]) {
      const body: JSONObject = await anthropicRequestBody("claude-opus-5-5", {
        protectRequestParameters,
        additionalParams: effort,
      });

      expect({
        protectRequestParameters,
        outputConfig: body["output_config"],
      }).toEqual({
        protectRequestParameters,
        outputConfig: effort["output_config"],
      });
    }
  });

  test("the fields it says OneUptime keeps cannot be replaced from Additional Parameters, and other settings can be set", async () => {
    for (const field of FIELDS_ONEUPTIME_KEEPS) {
      const body: JSONObject = await anthropicRequestBody("claude-opus-5-5", {
        additionalParams: { [field]: "replaced" },
      });

      expect({ field, replaced: body[field] === "replaced" }).toEqual({
        field,
        replaced: false,
      });
    }

    const body: JSONObject = await anthropicRequestBody("claude-opus-5-5", {
      additionalParams: { metadata: { user_id: "oneuptime" } },
    });

    expect(body["metadata"]).toEqual({ user_id: "oneuptime" });
  });
});

describe("every LLM provider form suggests the Anthropic model OneUptime defaults to", () => {
  /*
   * The Model Name field's placeholder and description gave an example per
   * provider. They said claude-sonnet-5 after the default had moved on, and
   * the forms in the Dashboard (create and edit) and the Admin Dashboard
   * (global providers) each carried their own copy.
   *
   * Now the three draw one form, whose Model Name names the picked
   * provider's default from LlmProviderFormCopy (held to LLMService in
   * Common's LlmProviderFormCopyFacts), and no field writes a model of its
   * own.
   */
  const CLAUDE_MODEL_ID: RegExp = /claude-[a-z0-9.-]*[a-z0-9]/g;

  test.each(PROVIDER_FORM_PAGES)("%s draws the shared form", (file: string) => {
    const page: string = fs.readFileSync(
      path.join(PACKAGES_ROOT, file),
      "utf8",
    );

    expect(page).toMatch(
      /formFields=\{get(?:Project|Global)LlmProviderFormFields\(/,
    );
    expect(page.match(CLAUDE_MODEL_ID) || []).toEqual([]);
  });

  test("the shared form names no model of its own", () => {
    expect(formField("modelName")).not.toMatch(CLAUDE_MODEL_ID);
    expect(formField("modelName")).not.toContain("placeholder:");
    expect(formField("modelName")).toContain(
      '{ model: copy?.defaultModel || "" }',
    );
  });

  test("the Anthropic model it names is the one LLMService asks for", () => {
    expect(LLM_PROVIDER_TYPE_COPY[LlmType.Anthropic].defaultModel).toBe(
      LLMService.ANTHROPIC_DEFAULT_MODEL,
    );
  });
});

describe("no LLM provider guide says AI fix tasks cannot use the global provider", () => {
  /*
   * They can. A fix task uses the provider its project owns and, when the
   * project owns none, the global one - on Cloud too, where that usage is
   * billed as metered AI tokens (LlmProviderService
   * .getLlmProviderForMeteredAgentPath, held to that in
   * LlmProviderProjectOwned.test.ts). The vLLM section of 15 translations
   * said otherwise, in these words.
   */
  const CLAIM: Record<string, string> = {
    en: "cannot use global providers",
    da: "kan ikke bruge globale udbydere",
    de: "können keine globalen Anbieter verwenden",
    es: "no pueden usar proveedores globales",
    fr: "ne peuvent pas utiliser les fournisseurs globaux",
    hi: "global providers का उपयोग नहीं कर सकते",
    it: "non possono usare i provider globali",
    ja: "グローバルプロバイダーを使用できない",
    ko: "글로벌 공급자를 사용할 수 없으며",
    nl: "kunnen geen globale providers gebruiken",
    no: "kan ikke bruke globale leverandører",
    pt: "não podem usar provedores globais",
    ru: "не могут использовать глобальных провайдеров",
    sv: "kan inte använda globala leverantörer",
    "zh-CN": "无法使用全局提供商",
    "zh-TW": "無法使用全域供應商",
  };

  test.each(Object.keys(CLAIM))("%s", (language: string) => {
    expect(readPage(language)).not.toContain(CLAIM[language]);
  });

  test("the English vLLM step says fix tasks fall back to the global provider", () => {
    const step: string =
      sectionOf(readPage("en"), "### Self-Hosted vLLM on Kubernetes (Helm)")
        .split("\n")
        .find((line: string): boolean => {
          return line.includes("`vllm.globalProvider.enabled`");
        }) || "";

    expect(step).toContain("including AI fix tasks");
    expect(step).toContain(
      "agent fix tasks use the global provider when the project owns no provider of its own",
    );
  });
});

describe("every LLM provider guide sends readers to the page the dashboard has", () => {
  function readSource(file: string): string {
    return fs.readFileSync(path.join(PACKAGES_ROOT, file), "utf8");
  }

  test("LLM Providers is under AI in the Project Settings menu", () => {
    const menu: string = readSource(SETTINGS_MENU);
    const aiSection: number = menu.search(/title: "AI",\s*items:/);
    const aiItems: number = menu.indexOf("items:", aiSection);
    // The next section's items, which end the AI section's.
    const nextItems: number = menu.indexOf("items:", aiItems + 1);

    expect(aiSection).toBeGreaterThan(-1);
    expect(
      menu.slice(aiSection, nextItems === -1 ? undefined : nextItems),
    ).toContain('title: "LLM Providers"');
    expect(readSource(SETTINGS_LAYOUT)).toContain('title={"Project Settings"}');
    expect(readSource(PROVIDER_MODEL)).toContain(
      'singularName: "LLM Provider"',
    );
  });

  test.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s gives the way there, and the create button, in the dashboard's words",
    (language: string) => {
      const markdown: string = readPage(language);
      // One bold path, as the menus draw it: "**Project Settings → AI → LLM Providers**".
      const way: string = drawnPath(language, [
        "Project Settings",
        "AI",
        "LLM Providers",
      ]);
      const createButton: string = dashboardLabel(
        language,
        "Create {{itemName}}",
      ).replace("{{itemName}}", dashboardLabel(language, "LLM Provider"));

      // Step 1, and where the GLOBAL_LLM_PROVIDER_* section ends.
      expect({ way, times: markdown.split(way).length - 1 }).toEqual({
        way,
        times: 2,
      });
      expect(markdown).toContain(`**${createButton}**`);
    },
  );
});

describe("every LLM provider guide leads with autonomous investigations", () => {
  const AI_SRE_LINK: string = "](/docs/ai/ai-sre)";

  test("the AI SRE page exists in English, which every language falls back to", () => {
    expect(fs.existsSync(path.join(CONTENT_DIR, "en", "ai", "ai-sre.md"))).toBe(
      true,
    );
  });

  test.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s links AI SRE from the first thing it says a provider does",
    (language: string) => {
      const lines: Array<string> = readPage(language).split("\n");
      const firstSection: number = lines.findIndex((line: string): boolean => {
        return line.startsWith("## ");
      });
      const firstCapability: string | undefined = lines
        .slice(firstSection)
        .find((line: string): boolean => {
          return line.startsWith("- **");
        });

      expect(firstCapability).toContain(AI_SRE_LINK);
    },
  );
});
