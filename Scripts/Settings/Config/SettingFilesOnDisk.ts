import fs from "fs";
import path from "path";
import { SETTING_GROUPS, SETTING_PREFIXES } from "./Settings";
import {
  REFERENCE_MARKER,
  SETTING_FILES,
  renderChartSettingNames,
  renderCloudTemplate,
  renderSettingRegistry,
  renderSettingsReference,
  renderTemplate,
} from "./SettingFiles";
import {
  MarkdownHeading,
  getMarkdownHeadingShape,
  readMarkdownHeadings,
} from "../../../packages/Common/Utils/MarkdownHeadings";

/*
 * The files `npm run generate-settings` writes, as they should read now
 * (#12879): each one's path from the repository's root, and its text. The
 * script writes them; Tests/Server/Config/SettingFiles.test.ts reads each
 * one and fails when it is not this.
 */
export interface ExpectedSettingFile {
  // From the repository's root.
  path: string;
  text: string;
}

const DOCS_CONTENT: string = "packages/App/FeatureSet/Docs/Content";

// The reference's path in one language: "en", "de"...
const referencePathIn: (language: string) => string = (
  language: string,
): string => {
  return SETTING_FILES.reference.replace(
    `${DOCS_CONTENT}/en/`,
    `${DOCS_CONTENT}/${language}/`,
  );
};

const readIfThere: (file: string) => string | null = (
  file: string,
): string | null => {
  try {
    return fs.readFileSync(file, "utf8");
  } catch {
    return null;
  }
};

// A link to a heading of another docs page: its page and its anchor.
const DOCS_ANCHOR_LINK: RegExp =
  /\]\(\/docs\/([a-z0-9-]+\/[a-z0-9-]+)#([^)\s]+)\)/g;

/*
 * The reference's tables in one language, their links to a heading of
 * another page pointing at that heading as the language's copy of the page
 * names it, as docs:localize-anchors does for the pages written by hand
 * (Scripts/Docs/LocalizeAnchors.ts). A heading's anchor is made of its
 * words, so a translated heading has an anchor of its own; a copy keeps
 * its English page's shape, so the heading in the English heading's place
 * is the one meant. A link into a copy of another shape, a stale
 * translation, keeps its English anchor until that page is translated
 * again.
 */
export const localizeReferenceAnchors: (data: {
  root: string;
  language: string;
  text: string;
}) => string = (data: {
  root: string;
  language: string;
  text: string;
}): string => {
  const at: number = data.text.indexOf(REFERENCE_MARKER);

  if (data.language === "en" || at === -1) {
    return data.text;
  }

  const anchorsByPage: Map<string, Map<string, string> | null> = new Map();

  const anchorsOf: (page: string) => Map<string, string> | null = (
    page: string,
  ): Map<string, string> | null => {
    if (anchorsByPage.has(page)) {
      return anchorsByPage.get(page) || null;
    }

    const english: string | null = readIfThere(
      path.join(data.root, DOCS_CONTENT, "en", `${page}.md`),
    );
    const translated: string | null = readIfThere(
      path.join(data.root, DOCS_CONTENT, data.language, `${page}.md`),
    );
    let anchors: Map<string, string> | null = null;

    if (english !== null && translated !== null) {
      const from: Array<MarkdownHeading> = readMarkdownHeadings(english);
      const to: Array<MarkdownHeading> = readMarkdownHeadings(translated);

      if (getMarkdownHeadingShape(from) === getMarkdownHeadingShape(to)) {
        anchors = new Map();

        from.forEach((heading: MarkdownHeading, index: number): void => {
          if (!anchors!.has(heading.anchor)) {
            anchors!.set(heading.anchor, to[index]!.anchor);
          }
        });
      }
    }

    anchorsByPage.set(page, anchors);

    return anchors;
  };

  const tables: string = data.text
    .slice(at)
    .replace(
      DOCS_ANCHOR_LINK,
      (link: string, page: string, anchor: string): string => {
        const translated: string | undefined = anchorsOf(page)?.get(anchor);

        return translated ? `](/docs/${page}#${translated})` : link;
      },
    );

  return data.text.slice(0, at) + tables;
};

export const expectedSettingFiles: (
  root: string,
) => Array<ExpectedSettingFile> = (
  root: string,
): Array<ExpectedSettingFile> => {
  const files: Array<ExpectedSettingFile> = [];
  const template: string | null = readIfThere(
    path.join(root, SETTING_FILES.template),
  );

  if (template === null) {
    throw new Error(
      `${SETTING_FILES.template} is not in ${root}: run this from a checkout of OneUptime.`,
    );
  }

  files.push({
    path: SETTING_FILES.template,
    text: renderTemplate(template, SETTING_GROUPS),
  });

  // OneUptime Cloud's settings, and those for developing and testing OneUptime: config.example.env leaves them out (#12851).
  files.push({
    path: SETTING_FILES.cloudTemplate,
    text: renderCloudTemplate(SETTING_GROUPS),
  });

  files.push({
    path: SETTING_FILES.registry,
    text: renderSettingRegistry({
      groups: SETTING_GROUPS,
      prefixes: SETTING_PREFIXES,
    }),
  });

  files.push({
    path: SETTING_FILES.chartNames,
    text: renderChartSettingNames({
      groups: SETTING_GROUPS,
      prefixes: SETTING_PREFIXES,
    }),
  });

  // The reference, in every language it is written in: its opening is each language's own.
  let languages: Array<string> = [];

  try {
    languages = fs
      .readdirSync(path.join(root, DOCS_CONTENT), { withFileTypes: true })
      .filter((entry: fs.Dirent): boolean => {
        return entry.isDirectory();
      })
      .map((entry: fs.Dirent): string => {
        return entry.name;
      })
      .sort();
  } catch {
    languages = ["en"];
  }

  for (const language of languages) {
    const current: string | null = readIfThere(
      path.join(root, referencePathIn(language)),
    );

    if (current === null) {
      continue;
    }

    files.push({
      path: referencePathIn(language),
      text: localizeReferenceAnchors({
        root: root,
        language: language,
        text: renderSettingsReference({
          current: current,
          groups: SETTING_GROUPS,
          prefixes: SETTING_PREFIXES,
        }),
      }),
    });
  }

  return files;
};

// The files whose text on disk is not what the list makes: their paths.
export const driftedSettingFiles: (root: string) => Array<string> = (
  root: string,
): Array<string> => {
  return expectedSettingFiles(root)
    .filter((file: ExpectedSettingFile): boolean => {
      return readIfThere(path.join(root, file.path)) !== file.text;
    })
    .map((file: ExpectedSettingFile): string => {
      return file.path;
    });
};
