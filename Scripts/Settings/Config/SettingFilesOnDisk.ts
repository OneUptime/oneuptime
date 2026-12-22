import fs from "fs";
import path from "path";
import { SETTING_GROUPS, SETTING_PREFIXES } from "./Settings";
import { SETTINGS_NO_LONGER_READ } from "./NoLongerRead";
import {
  REFERENCE_MARKER,
  SETTING_FILES,
  SettingNotRead,
  notReadOfListed,
  notReadOfNoLongerRead,
  renderChartSettingNames,
  renderChartSettingsNotRead,
  renderCloudTemplate,
  renderReadByEnterprise,
  renderSettingList,
  renderSettingRegistry,
  renderSettingsNotRead,
  renderSettingsRead,
  renderSettingsReference,
  renderTemplate,
} from "./SettingFiles";
import {
  CodeReads,
  codeReadsOf,
  isReadByCode,
  isReadByServices,
} from "./ReadByCode";
import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingNoLongerReadDefinition,
  SettingOwner,
  SettingReader,
  getSettingOwner,
  getSettingReaders,
} from "../../../packages/Common/Types/Configuration/Setting";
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

// What runs in OneUptime's containers: a setting only these read is read when their code reads it.
const CONTAINER_READERS: ReadonlyArray<SettingReader> = [
  SettingReader.App,
  SettingReader.Probe,
  SettingReader.Runner,
  SettingReader.Ingress,
];

/*
 * Whether the code decides if a setting of the list is read: one of
 * OneUptime's own (or set by its compose files and chart) that only its
 * containers read. A setting the scripts, Docker Compose or a datastore
 * reads, or the system's own (PATH), is read where the list says.
 */
export const isReadOnlyByContainers: (setting: SettingDefinition) => boolean = (
  setting: SettingDefinition,
): boolean => {
  return (
    getSettingOwner(setting) !== SettingOwner.Platform &&
    getSettingReaders(setting).every((reader: SettingReader): boolean => {
      return CONTAINER_READERS.includes(reader);
    })
  );
};

export interface SettingsReadByCode {
  reads: CodeReads;
  // Every setting of the list, and of NoLongerRead.ts, that the Rust services read.
  read: Array<string>;
  /*
   * Every setting of the list, and every name Docker Compose gives one in a
   * container, that the Enterprise Edition's own code reads.
   */
  readByEnterprise: Array<string>;
  // Every setting OneUptime knows that nothing reads.
  notRead: Array<SettingNotRead>;
}

/*
 * What the code reads of the list (#14400). Throws when NoLongerRead.ts
 * and the list or the code disagree: a setting that is in both, or one the
 * code reads again, is the list's.
 */
export const settingsReadByCode: (
  root: string,
  data?: {
    groups: ReadonlyArray<SettingGroupDefinition>;
    noLongerRead: ReadonlyArray<SettingNoLongerReadDefinition>;
  },
) => SettingsReadByCode = (
  root: string,
  data?: {
    groups: ReadonlyArray<SettingGroupDefinition>;
    noLongerRead: ReadonlyArray<SettingNoLongerReadDefinition>;
  },
): SettingsReadByCode => {
  const groups: ReadonlyArray<SettingGroupDefinition> =
    data?.groups || SETTING_GROUPS;
  const noLongerRead: ReadonlyArray<SettingNoLongerReadDefinition> =
    data?.noLongerRead || SETTINGS_NO_LONGER_READ;
  const reads: CodeReads = codeReadsOf(root);
  const listed: Map<string, SettingDefinition> = new Map();

  for (const group of groups) {
    for (const setting of group.settings) {
      listed.set(setting.name, setting);
    }
  }

  const problems: Array<string> = [];
  const notRead: Array<SettingNotRead> = [];
  const read: Set<string> = new Set();

  for (const setting of noLongerRead) {
    if (listed.has(setting.name)) {
      problems.push(
        `${setting.name} is in NoLongerRead.ts and in the list of settings: keep it in one`,
      );
    }

    if (isReadByServices(reads, setting.name)) {
      problems.push(
        `${setting.name} is in NoLongerRead.ts, and the code reads it (${Array.from(reads.rust.get(setting.name) || ["nginx"]).join(", ")}): move it back to its group's file`,
      );
    }

    notRead.push(notReadOfNoLongerRead(setting));
  }

  for (const setting of listed.values()) {
    if (reads.rust.has(setting.name)) {
      read.add(setting.name);
    }

    if (isReadOnlyByContainers(setting) && !isReadByCode(reads, setting.name)) {
      notRead.push(notReadOfListed(setting));
    }
  }

  if (problems.length > 0) {
    throw new Error(problems.join("\n"));
  }

  notRead.sort((a: SettingNotRead, b: SettingNotRead): number => {
    return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
  });

  // The names asked of the code above: the list's, and those isReadByCode asks for them.
  const asked: Set<string> = new Set(listed.keys());

  for (const block of reads.compose.blocks) {
    for (const entry of block.entries) {
      asked.add(entry.target);
    }
  }

  return {
    reads: reads,
    read: Array.from(read).sort(),
    readByEnterprise: Array.from(asked)
      .filter((name: string): boolean => {
        return reads.enterprise.has(name);
      })
      .sort(),
    notRead: notRead,
  };
};

export const expectedSettingFiles: (
  root: string,
) => Array<ExpectedSettingFile> = (
  root: string,
): Array<ExpectedSettingFile> => {
  const files: Array<ExpectedSettingFile> = [];
  const byCode: SettingsReadByCode = settingsReadByCode(root);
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
      notRead: byCode.notRead,
    }),
  });

  files.push({
    path: SETTING_FILES.chartNames,
    text: renderChartSettingNames({
      groups: SETTING_GROUPS,
      prefixes: SETTING_PREFIXES,
      notRead: byCode.notRead,
    }),
  });

  files.push({
    path: SETTING_FILES.chartNotRead,
    text: renderChartSettingsNotRead(byCode.notRead),
  });

  // What the Rust services read, and what nothing reads, for ou-config (#14400).
  files.push({
    path: SETTING_FILES.read,
    text: renderSettingsRead(byCode.read),
  });

  files.push({
    path: SETTING_FILES.notRead,
    text: renderSettingsNotRead(byCode.notRead),
  });

  // Each setting as the Rust services read its value, for ou-config (#14998).
  files.push({
    path: SETTING_FILES.list,
    text: renderSettingList(SETTING_GROUPS),
  });

  // What the Enterprise Edition's own code reads, for a checkout without ee/.
  files.push({
    path: SETTING_FILES.readByEnterprise,
    text: renderReadByEnterprise(byCode.readByEnterprise),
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
          notRead: byCode.notRead,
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
