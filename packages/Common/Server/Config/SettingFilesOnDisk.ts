import fs from "fs";
import path from "path";
import { SETTING_GROUPS, SETTING_PREFIXES } from "./Settings";
import {
  SETTING_FILES,
  renderChartSettingNames,
  renderCloudTemplate,
  renderSettingRegistry,
  renderSettingsReference,
  renderTemplate,
} from "./SettingFiles";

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
      text: renderSettingsReference({
        current: current,
        groups: SETTING_GROUPS,
        prefixes: SETTING_PREFIXES,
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
