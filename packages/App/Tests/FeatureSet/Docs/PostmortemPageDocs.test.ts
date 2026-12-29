import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import Incident from "Common/Models/DatabaseModels/Incident";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { dashboardTranslator, drawnActionLabel } from "./DocsDashboardLabels";
import { INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS } from "../../../FeatureSet/Dashboard/src/Components/Postmortem/IncidentPostmortemForm";

/*
 * The docs against the incident Postmortem page they describe.
 *
 * The team writes the postmortem together on the page, with no Save button,
 * and Version History keeps its earlier versions (#12070). Its attachments
 * and the status page are on the Publishing card under it: Edit Publishing
 * asks Postmortem Attachments and Publish on Status Page, and Notify
 * Subscribers and Postmortem Published At only while that is on. Apply
 * Template is offered only once the project has a postmortem template, in
 * the Postmortem card's ⋯ and, while the postmortem is empty, in Start with;
 * an empty postmortem takes the template at once, a written one asks first
 * and keeps a version, and a template changes what the postmortem says and
 * nothing else. An episode's template still opens in its Edit Postmortem
 * dialog. The English and Persian pages say so, every language names the
 * labels as its Dashboard draws them, and the labels they quote are the
 * ones the page draws.
 */

const PACKAGES_ROOT: string = path.resolve(__dirname, "../../../..");
const CONTENT_DIR: string = path.join(
  PACKAGES_ROOT,
  "App/FeatureSet/Docs/Content",
);
const DASHBOARD_SRC: string = path.join(
  PACKAGES_ROOT,
  "App/FeatureSet/Dashboard/src",
);

// The path the old dialog gave: postmortem templates are not in Project Settings.
const WRONG_POSTMORTEM_TEMPLATES_PATH: RegExp =
  /Project Settings\s*(?:>|→)\s*Incident/;

// The line every language's settings page applies a template on.
const POSTMORTEM_ROUTE: string =
  "/dashboard/{projectId}/incidents/{incidentId}/postmortem";

function readDoc(language: string, page: string): string {
  return fs.readFileSync(path.join(CONTENT_DIR, language, page), "utf8");
}

function readSource(relativePath: string): string {
  return fs.readFileSync(path.join(DASHBOARD_SRC, relativePath), "utf8");
}

/*
 * Code with its white space and its trailing commas taken out: what a
 * declaration says whichever way Prettier wraps it.
 */
function compact(code: string): string {
  return code.split(/\s+/).join("").split(",)").join(")");
}

// The source from a marker, included, to the next `end` after it.
function between(source: string, start: string, end: string): string {
  const from: number = source.indexOf(start);

  expect({ marker: start, found: from >= 0 }).toEqual({
    marker: start,
    found: true,
  });

  const to: number = source.indexOf(end, from + start.length);

  expect({ marker: end, found: to >= 0 }).toEqual({ marker: end, found: true });

  return source.slice(from, to);
}

// Whether `source` declares `constant` as the Dashboard key `text`.
function expectLabelDeclared(
  source: string,
  constant: string,
  text: string,
): void {
  expect(compact(source)).toContain(
    compact(
      `export const ${constant}: string = translationKey(${JSON.stringify(text)});`,
    ),
  );
}

const LANGUAGES: Array<string> = fs
  .readdirSync(CONTENT_DIR, { withFileTypes: true })
  .filter((entry: fs.Dirent): boolean => {
    return (
      entry.isDirectory() &&
      fs.existsSync(path.join(CONTENT_DIR, entry.name, "incidents/settings.md"))
    );
  })
  .map((entry: fs.Dirent): string => {
    return entry.name;
  });

const POSTMORTEM_PAGE: string = readSource(
  "Pages/Incidents/View/Postmortem.tsx",
);
const EPISODE_POSTMORTEM_PAGE: string = readSource(
  "Pages/Incidents/EpisodeView/Postmortem.tsx",
);
const POSTMORTEM_WORKSPACE: string = readSource(
  "Components/Postmortem/Document/PostmortemWorkspace.tsx",
);
const POSTMORTEM_HISTORY: string = readSource(
  "Components/Postmortem/Document/PostmortemHistoryModal.tsx",
);
const POSTMORTEM_MORE_MENU: string = readSource(
  "Components/Postmortem/PostmortemMoreMenu.tsx",
);

// The label of the button or field each docs label names, as the source draws it.
const PAGE_SOURCES: Array<string> = [
  POSTMORTEM_PAGE,
  POSTMORTEM_WORKSPACE,
  POSTMORTEM_HISTORY,
  POSTMORTEM_MORE_MENU,
  EPISODE_POSTMORTEM_PAGE,
  readSource("Components/Postmortem/IncidentPostmortemForm.ts"),
  readSource("Components/Postmortem/PostmortemCardButtons.ts"),
  readSource("Components/Postmortem/ApplyPostmortemTemplateModal.tsx"),
];

function isDrawnLabel(label: string): boolean {
  return PAGE_SOURCES.some((source: string): boolean => {
    return source.includes(`"${label}"`);
  });
}

// The incident page's Postmortem item, in a language: its bullet, whatever dash follows.
function postmortemItem(language: string): string {
  const item: string | undefined = readDoc(language, "incidents/index.md")
    .split("\n")
    .find((line: string): boolean => {
      return line.startsWith(
        `- **${drawnActionLabel(language, "Postmortem")}** `,
      );
    });

  expect({ language, found: item !== undefined }).toEqual({
    language,
    found: true,
  });

  return item!;
}

// The settings page's lines on postmortem templates, in a language.
function templateLines(language: string): {
  step: string;
  paragraph: string;
} {
  const lines: Array<string> = readDoc(language, "incidents/settings.md").split(
    "\n",
  );
  const paragraph: string | undefined = lines.find((line: string): boolean => {
    return line.includes(POSTMORTEM_ROUTE);
  });
  const step: string | undefined = lines.find((line: string): boolean => {
    return (
      line.startsWith("3. ") &&
      line.includes(`**${drawnActionLabel(language, "Apply Template")}**`)
    );
  });

  expect({ language, paragraph: paragraph !== undefined }).toEqual({
    language,
    paragraph: true,
  });
  expect({ language, step: step !== undefined }).toEqual({
    language,
    step: true,
  });

  return { step: step!, paragraph: paragraph! };
}

// The labels the incident's postmortem drew before it was written together.
const RETIRED_LABELS: Array<string> = [
  "Edit Postmortem Note",
  "Write Postmortem",
  "Start from Template",
  "Postmortem Note",
];

describe("the Postmortem page's docs", () => {
  test("are written in every language that has incident settings", () => {
    expect(LANGUAGES).toEqual(expect.arrayContaining(["en", "fa", "de"]));
    expect(LANGUAGES.length).toBeGreaterThanOrEqual(17);
  });

  test("the English settings page says where Apply Template is: the card's ⋯, and Start with while the postmortem is empty", () => {
    const settings: string = readDoc("en", "incidents/settings.md");
    const quickStart: string = between(
      POSTMORTEM_WORKSPACE,
      "const renderQuickStart:",
      "\n  };\n",
    );

    expect(settings).toContain(
      "3. Save it. Every incident's **Postmortem** page now offers **Apply Template**: in the **Postmortem** card's **⋯** menu, and in **Start with**, under the postmortem, while it is empty.",
    );

    // The card's ⋯ holds it once the project has a template...
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact("const hasTemplates: boolean = props.templates.length > 0;"),
    );
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact("hasTemplates={hasTemplates}"),
    );
    expect(compact(POSTMORTEM_MORE_MENU)).toContain(
      compact("if (props.hasTemplates && isWritable) {"),
    );
    expectLabelDeclared(
      POSTMORTEM_MORE_MENU,
      "APPLY_TEMPLATE",
      "Apply Template",
    );

    // ...and Start with, under the postmortem, while it is empty.
    expectLabelDeclared(POSTMORTEM_WORKSPACE, "START_WITH", "Start with");
    expect(quickStart).toContain(
      "if (!isEmpty || !isDocumentWritable || !editor) {",
    );
    expect(quickStart).toContain("translator.translateText(START_WITH)");
    expect(compact(quickStart)).toContain(
      compact("{hasTemplates ? (<Button title={APPLY_TEMPLATE}"),
    );
    expect(POSTMORTEM_PAGE).toContain(
      "templates={postmortemTemplates.templates}",
    );
  });

  test("the English settings page says an empty postmortem takes a template at once, and a written one asks first and keeps what it said", () => {
    const settings: string = readDoc("en", "incidents/settings.md");
    const offer: string = between(
      POSTMORTEM_WORKSPACE,
      "const offerReplacement:",
      "\n  };\n",
    );
    const replace: string = between(
      POSTMORTEM_WORKSPACE,
      "const replaceDocument:",
      "\n  };\n",
    );

    expect(settings).toContain(
      "That opens an **Apply Postmortem Template** dialog with a **Select Template** dropdown; an empty postmortem takes the template you pick at once, for everyone writing it, to change as you would your own words. A written one asks first, with **Replace the Postmortem?**, and keeps what it said in its version history, so you can restore it.",
    );

    // The template picked is offered to the postmortem everyone writes...
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact("offerReplacement(template.note);"),
    );

    // ...which takes it at once while it is empty, else asks first...
    expect(offer).toContain("if (editor && editor.isEmpty) {");
    expect(offer.indexOf("replaceDocument(markdown)")).toBeLessThan(
      offer.indexOf("setPendingReplacement({ markdown: markdown });"),
    );
    expectLabelDeclared(
      POSTMORTEM_WORKSPACE,
      "REPLACE_POSTMORTEM_TITLE",
      "Replace the Postmortem?",
    );
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact("title={REPLACE_POSTMORTEM_TITLE}"),
    );

    // ...and keeps what a written one said as a version before replacing it.
    expect(replace).toContain("if (!editor.isEmpty) {");
    expect(replace).toContain(
      "version.kind = PostmortemVersionKind.BeforeReplace;",
    );
    expect(replace.indexOf("ModelAPI.create(")).toBeLessThan(
      replace.indexOf(".setContent(markdownToDocument(markdown)"),
    );
  });

  test("the English settings page says a template changes only what the postmortem says", () => {
    const settings: string = readDoc("en", "incidents/settings.md");
    const replace: string = between(
      POSTMORTEM_WORKSPACE,
      "const replaceDocument:",
      "\n  };\n",
    );

    expect(settings).toContain(
      "A template changes only what the postmortem says, so whether it is on the status page, when it was published and its attachments stay as they were.",
    );

    // The document's words, and nothing of the incident's.
    expect(replace).toContain(".setContent(markdownToDocument(markdown)");
    expect(replace).not.toContain("updateById");
    expect(replace).not.toContain("modelType: Incident,");
  });

  test("the English settings page says when Apply Template appears, and where templates are made", () => {
    const settings: string = readDoc("en", "incidents/settings.md");

    expect(settings).toContain(
      "**Apply Template** is shown only once the project has a postmortem template; with just one, it is already picked.",
    );
    expect(settings).toContain(
      "**Incidents → Settings → Templates & Notes → Postmortem Templates**",
    );
    expect(settings).not.toMatch(WRONG_POSTMORTEM_TEMPLATES_PATH);
  });

  test("the English settings page says an episode's template opens in its Edit Postmortem dialog", () => {
    const settings: string = readDoc("en", "incidents/settings.md");
    const picked: string = between(
      EPISODE_POSTMORTEM_PAGE,
      "const handleTemplatePicked:",
      "\n  };\n",
    );
    const dialog: string = between(
      EPISODE_POSTMORTEM_PAGE,
      "{draftNote !== null ? (",
      "/>",
    );

    expect(settings).toContain(
      "Incident episodes have a **Postmortem** page too and draw on the same template library: there, the template opens in the **Edit Postmortem** dialog, to change before you save it.",
    );
    expect(settings).not.toContain(
      "Incident episodes have the same **Postmortem** page",
    );
    expect(picked).toContain("setDraftNote(template.note);");
    expect(dialog).toContain('title="Edit Postmortem"');
    expect(dialog).toContain('submitButtonText="Save Changes"');
    expect(compact(dialog)).toContain(compact("postmortemNote: draftNote"));
  });

  /*
   * Each language's paragraph that applies a template names Apply Template
   * by its own label: once where it says to use it, and again in the
   * sentence that says it appears only once there is a template.
   */
  const APPLY_TEMPLATE_LABELS: Record<string, string> = {
    en: "**Apply Template**",
    fa: "**اعمال قالب**",
    de: "**Vorlage anwenden**",
    da: "**Anvend skabelon**",
    es: "**Aplicar plantilla**",
    fr: "**Appliquer le modèle**",
    hi: "**टेम्पलेट लागू करें**",
    it: "**Applica modello**",
    ja: "**テンプレートを適用**",
    ko: "**템플릿 적용**",
    pt: "**Aplicar modelo**",
    ru: "**Применить шаблон**",
    sv: "**Tillämpa mall**",
    "zh-CN": "**应用模板**",
    "zh-TW": "**套用範本**",
    no: "**Bruk mal**",
    nl: "**Sjabloon toepassen**",
  };

  test("every language has its Apply Template label listed here", () => {
    expect(Object.keys(APPLY_TEMPLATE_LABELS).sort()).toEqual(
      [...LANGUAGES].sort(),
    );
  });

  test.each(LANGUAGES)(
    "the %s settings page says when and where Apply Template appears, as its Dashboard draws it",
    (language: string) => {
      const lines: { step: string; paragraph: string } =
        templateLines(language);
      const label: string = APPLY_TEMPLATE_LABELS[language]!;

      expect(label).toBe(`**${drawnActionLabel(language, "Apply Template")}**`);
      expect(lines.paragraph.split(label).length - 1).toBe(2);

      // The card's ⋯, and Start with while the postmortem is empty.
      expect(lines.step).toContain("**⋯**");
      expect(lines.step).toContain(
        `**${drawnActionLabel(language, "Start with")}**`,
      );

      // A written postmortem asks first; an episode's opens its dialog.
      for (const drawn of ["Replace the Postmortem?", "Edit Postmortem"]) {
        expect(lines.paragraph).toContain(
          `**${drawnActionLabel(language, drawn)}**`,
        );
      }

      for (const retired of RETIRED_LABELS) {
        expect({
          retired,
          named: `${lines.step}\n${lines.paragraph}`.includes(
            `**${drawnActionLabel(language, retired)}**`,
          ),
        }).toEqual({ retired, named: false });
      }

      expect(readDoc(language, "incidents/settings.md")).not.toMatch(
        WRONG_POSTMORTEM_TEMPLATES_PATH,
      );
    },
  );

  test("the English incident page says the team writes it together, with no Save button, and Version History keeps its versions", () => {
    const item: string = postmortemItem("en");

    expect(item).toContain(
      "Your team writes it together, on the page: everyone who has it open sees each edit as it is typed, and can comment on its words and mention the people it needs. There is no Save button, and **Version History** keeps its earlier versions.",
    );

    // One editor everyone writes in, with comments and @mentions beside it...
    expect(POSTMORTEM_PAGE).toContain("<PostmortemWorkspace");
    expect(POSTMORTEM_WORKSPACE).toContain(
      "<LazyCollaborativeEditor {...editorProps} />",
    );
    expect(POSTMORTEM_WORKSPACE).toContain(
      "onComment: canComment ? onComment : undefined,",
    );
    expect(POSTMORTEM_WORKSPACE).toContain(
      "getMentionCandidates: getMentionCandidates,",
    );
    expect(POSTMORTEM_WORKSPACE).toContain("<PostmortemCommentsPanel");

    // ...no Save button, and Version History in the card's ⋯.
    expect(POSTMORTEM_WORKSPACE).not.toContain("Save Changes");
    expect(POSTMORTEM_MORE_MENU).toContain("text={VERSION_HISTORY}");
    expect(POSTMORTEM_WORKSPACE).toContain("onOpenHistory={");
    expectLabelDeclared(
      POSTMORTEM_HISTORY,
      "VERSION_HISTORY",
      "Version History",
    );
  });

  test("the English incident page says its attachments and the status page are on the Publishing card, and names Edit Publishing's fields in the order it asks them", () => {
    const item: string = postmortemItem("en");
    const titles: Array<string> =
      INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS.map(
        (
          field: (typeof INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS)[number],
        ) => {
          return field.title || "";
        },
      );

    expect(item).toContain(
      "Its attachments and the status page are on the **Publishing** card, under it: **Edit Publishing** asks for the **Postmortem Attachments**, then **Publish on Status Page**; only while that is on does it ask **Notify Subscribers** and **Postmortem Published At**, which turning publishing on sets to now.",
    );

    // The card, under the postmortem, and its Edit Publishing.
    expectLabelDeclared(POSTMORTEM_PAGE, "PUBLISHING_TITLE", "Publishing");
    expectLabelDeclared(POSTMORTEM_PAGE, "EDIT_PUBLISHING", "Edit Publishing");
    expect(POSTMORTEM_PAGE).toContain("title: PUBLISHING_TITLE,");
    expect(POSTMORTEM_PAGE).toContain("editButtonText={EDIT_PUBLISHING}");
    expect(POSTMORTEM_PAGE).toContain(
      "formFields={INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS}",
    );
    expect(POSTMORTEM_PAGE.indexOf("<PostmortemWorkspace")).toBeLessThan(
      POSTMORTEM_PAGE.indexOf('name="Postmortem Publishing"'),
    );

    // Its fields, in the item's order, after Edit Publishing.
    const order: Array<number> = [
      "**Edit Publishing**",
      ...titles.map((title: string): string => {
        return `**${title}**`;
      }),
    ].map((label: string): number => {
      return item.indexOf(label);
    });

    expect(titles).toEqual([
      "Postmortem Attachments",
      "Publish on Status Page",
      "Notify Subscribers",
      "Postmortem Published At",
    ]);
    expect(
      order.every((position: number): boolean => {
        return position > -1;
      }),
    ).toBe(true);
    expect(
      [...order].sort((a: number, b: number): number => {
        return a - b;
      }),
    ).toEqual(order);

    // The last two only while Publish on Status Page is on.
    for (const field of INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS) {
      const isAskedOnlyWhilePublishing: boolean = [
        "Notify Subscribers",
        "Postmortem Published At",
      ].includes(field.title || "");
      const asked: (values: FormValues<Incident>) => boolean =
        field.showIf ||
        ((): boolean => {
          return true;
        });

      expect({
        field: field.title,
        whileOff: asked({
          showPostmortemOnStatusPage: false,
        } as FormValues<Incident>),
        whileOn: asked({
          showPostmortemOnStatusPage: true,
        } as FormValues<Incident>),
      }).toEqual({
        field: field.title,
        whileOff: !isAskedOnlyWhilePublishing,
        whileOn: true,
      });
    }

    expect(item).toContain(
      "**Apply Template** — shown once the project has a postmortem template",
    );
  });

  test("the English incident page says the Postmortem card shows where it stands and who owns it", () => {
    expect(postmortemItem("en")).toContain(
      "The **Postmortem** card also shows where the postmortem stands, such as **Not Started**, **Draft** or **Completed**, and who owns it: see [Postmortems](/docs/incidents/postmortems).",
    );
    expectLabelDeclared(POSTMORTEM_WORKSPACE, "POSTMORTEM_TITLE", "Postmortem");
    expect(POSTMORTEM_WORKSPACE).toContain("title={POSTMORTEM_TITLE}");
    expect(POSTMORTEM_WORKSPACE).toContain("{props.summary}");
    expect(compact(POSTMORTEM_PAGE)).toContain(
      compact("summary={<PostmortemSummary"),
    );
  });

  test("the Persian incident page says the same, as the Persian Dashboard draws it", () => {
    const item: string = postmortemItem("fa");

    for (const label of [
      "Version History",
      "Generate with AI",
      "Apply Template",
      "Publishing",
      "Edit Publishing",
      "Postmortem Attachments",
      "Publish on Status Page",
      "Notify Subscribers",
      "Postmortem Published At",
    ]) {
      expect(item).toContain(`**${drawnActionLabel("fa", label)}**`);
    }
  });

  test.each(LANGUAGES)(
    "the %s incident page names Edit Publishing and Version History, not the dialog the postmortem had",
    (language: string) => {
      const item: string = postmortemItem(language);

      for (const label of [
        "Version History",
        "Publishing",
        "Edit Publishing",
      ]) {
        expect({
          label,
          named: item.includes(`**${drawnActionLabel(language, label)}**`),
        }).toEqual({ label, named: true });
      }

      for (const retired of RETIRED_LABELS) {
        expect({
          retired,
          named: item.includes(`**${drawnActionLabel(language, retired)}**`),
        }).toEqual({ retired, named: false });
      }
    },
  );

  /*
   * Beside a long postmortem the comments scroll along as it is read, and
   * two buttons count the open threads out of view (#16271). The postmortems
   * page quotes them with figures, so each language's is held to what its
   * Dashboard draws for those figures, in its own digits.
   */
  test.each(LANGUAGES)(
    'the %s postmortems page quotes "3 threads above" and "4 threads below" as the Dashboard draws them',
    (language: string) => {
      const page: string = readDoc(language, "incidents/postmortems.md");
      const buttons: string = compact(
        readSource(
          "Components/Postmortem/Document/PostmortemCommentsElsewhere.tsx",
        ),
      );

      for (const { one, other, count } of [
        {
          one: "{{count}} thread above",
          other: "{{count}} threads above",
          count: 3,
        },
        {
          one: "{{count}} thread below",
          other: "{{count}} threads below",
          count: 4,
        },
      ]) {
        expect(buttons).toContain(
          compact(
            `{ one: translationKey("${one}"), other: translationKey("${other}"), }`,
          ),
        );

        const drawn: string = dashboardTranslator(language).translatePlural(
          { one: one, other: other },
          count,
        );

        expect({
          drawn,
          quoted: page.includes(`**${drawn}**`),
        }).toEqual({ drawn, quoted: true });
      }
    },
  );

  test("the incident's Postmortem page draws no dialog to write it in", () => {
    for (const source of [POSTMORTEM_PAGE, POSTMORTEM_WORKSPACE]) {
      // Its empty state drew Write Postmortem and Start from Template.
      expect(source).not.toContain("<PostmortemEmptyState");
      expect(source).not.toContain("Edit Postmortem Note");
      expect(source).not.toContain("WRITE_POSTMORTEM");
      expect(source).not.toContain("START_FROM_TEMPLATE");
    }

    expect(POSTMORTEM_PAGE).not.toContain("formSteps=");
  });

  test.each([
    "Apply Template",
    "Apply Postmortem Template",
    "Select Template",
    "Replace the Postmortem?",
    "Start with",
    "Generate with AI",
    "Version History",
    "Publishing",
    "Edit Publishing",
    "Postmortem Attachments",
    "Publish on Status Page",
    "Notify Subscribers",
    "Postmortem Published At",
    "Edit Postmortem",
  ])("quotes %s as the page draws it", (label: string) => {
    expect(isDrawnLabel(label)).toBe(true);

    const english: string =
      readDoc("en", "incidents/settings.md") +
      readDoc("en", "incidents/index.md");

    expect(english).toContain(`**${label}**`);
  });

  test.each(RETIRED_LABELS)(
    "no longer quotes %s for the incident's postmortem",
    (label: string) => {
      const english: string = [
        templateLines("en").step,
        templateLines("en").paragraph,
        postmortemItem("en"),
      ].join("\n");

      expect(english).not.toContain(`**${label}**`);
    },
  );
});
