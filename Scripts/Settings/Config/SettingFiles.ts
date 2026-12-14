import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingPrefixDefinition,
  SettingRestart,
  SettingTemplatePart,
  SettingType,
  getSettingHelmValues,
  getSettingOwner,
  getSettingReaders,
  getSettingRestart,
  isSecretSetting,
} from "../../../packages/Common/Types/Configuration/Setting";

/*
 * WHAT `npm run generate-settings` WRITES FROM THE LIST OF SETTINGS (#12879).
 *
 * Pure: the list (Settings.ts) in, each file's text out. The script
 * (Scripts/Config/GenerateSettingFiles.ts) writes them; the tests
 * (Tests/Server/Config/SettingFiles.test.ts) read each file and fail when
 * it is not what these make, so a setting changed in a file and not in the
 * list is found before it ships.
 */

// The files these make, from the repository's root.
export const SETTING_FILES: {
  template: string;
  cloudTemplate: string;
  registry: string;
  chartNames: string;
  reference: string;
} = {
  template: "config.example.env",
  cloudTemplate: "config.cloud.example.env",
  registry: "Scripts/Install/SettingRegistry.json",
  chartNames: "HelmChart/Public/oneuptime/files/setting-names.txt",
  reference:
    "packages/App/FeatureSet/Docs/Content/en/self-hosted/settings-reference.md",
};

export const GENERATE_SETTINGS_COMMAND: string = "npm run generate-settings";

// The line config.example.env's ADVANCED part opens with, under its rule.
export const ADVANCED_HEADING: string =
  "# ADVANCED: everything below works as it is.";

const RULE: string =
  "# ==============================================================================";

const ADVANCED_BANNER: ReadonlyArray<string> = [
  RULE,
  ADVANCED_HEADING,
  "#",
  "# Leave these settings unless a guide tells you to change one. They are",
  "# grouped by what they are for. OneUptime Cloud's settings, and those for",
  "# developing and testing OneUptime, are in config.cloud.example.env: your",
  "# server needs none of them.",
  RULE,
];

// config.cloud.example.env's opening, above its groups (#12851).
const CLOUD_BANNER: ReadonlyArray<string> = [
  RULE,
  "# OneUptime Cloud's settings, and those for developing and testing OneUptime",
  "#",
  "# A self-hosted server needs none of these: config.example.env, which npm",
  "# start copies to config.env, leaves them out, and Docker Compose and the",
  "# Helm chart give each its default. OneUptime Cloud's tooling and CI add",
  "# this file to config.env before turning billing on",
  "# (Tests/Scripts/enable-billing-env-var.sh). A config.env made from an",
  "# older config.example.env still holds them, which works as before.",
  "#",
  `# Made by ${GENERATE_SETTINGS_COMMAND} from the list of settings`,
  "# (packages/Common/Server/Config/Settings.ts): change them there.",
  RULE,
];

// The lines of one setting: its comment, then NAME=value.
const settingLines: (
  setting: SettingDefinition,
  isFirstOfGroup: boolean,
) => Array<string> = (
  setting: SettingDefinition,
  isFirstOfGroup: boolean,
): Array<string> => {
  const line: SettingDefinition["template"] = setting.template;

  if (!line) {
    return [];
  }

  const lines: Array<string> = [];

  if (line.isNewBlock && !isFirstOfGroup) {
    lines.push("");
  }

  for (const comment of line.comment || []) {
    lines.push(comment === "" ? "#" : `# ${comment}`);
  }

  lines.push(`${line.isCommentedOut ? "# " : ""}${setting.name}=${line.value}`);

  return lines;
};

// A group as a template writes it: its heading, then its settings that have a line.
export const renderTemplateGroup: (
  group: SettingGroupDefinition,
) => Array<string> = (group: SettingGroupDefinition): Array<string> => {
  const lines: Array<string> = [`# --- ${group.title} ---`, ""];
  let isFirst: boolean = true;

  for (const setting of group.settings) {
    if (!setting.template) {
      continue;
    }

    lines.push(...settingLines(setting, isFirst));
    isFirst = false;
  }

  return lines;
};

// The groups written in one part of a template, each after a blank line.
const renderTemplateGroups: (
  groups: ReadonlyArray<SettingGroupDefinition>,
  part: SettingTemplatePart,
) => Array<string> = (
  groups: ReadonlyArray<SettingGroupDefinition>,
  part: SettingTemplatePart,
): Array<string> => {
  const lines: Array<string> = [];

  for (const group of groups) {
    if (group.template !== part) {
      continue;
    }

    lines.push("", ...renderTemplateGroup(group));
  }

  return lines;
};

/*
 * config.example.env with its ADVANCED part made from the list: the part
 * above ADVANCED_HEADING's rule is kept as written, and everything from it
 * on is the list's. A template without the heading gets the part at its
 * end.
 */
export const renderTemplate: (
  current: string,
  groups: ReadonlyArray<SettingGroupDefinition>,
) => string = (
  current: string,
  groups: ReadonlyArray<SettingGroupDefinition>,
): string => {
  const lines: Array<string> = current.split("\n");
  let start: number = lines.indexOf(ADVANCED_HEADING);

  if (start === -1) {
    start = lines.length;

    while (start > 0 && lines[start - 1] === "") {
      start--;
    }
  } else if (start > 0 && lines[start - 1] === RULE) {
    start--;
  }

  const opening: Array<string> = lines.slice(0, start);

  while (opening.length > 0 && opening[opening.length - 1] === "") {
    opening.pop();
  }

  return (
    [
      ...opening,
      "",
      ...ADVANCED_BANNER,
      ...renderTemplateGroups(groups, SettingTemplatePart.Advanced),
    ].join("\n") + "\n"
  );
};

/*
 * config.cloud.example.env, made from the list alone: its opening, then the
 * groups it marks Cloud (#12851).
 */
export const renderCloudTemplate: (
  groups: ReadonlyArray<SettingGroupDefinition>,
) => string = (groups: ReadonlyArray<SettingGroupDefinition>): string => {
  return (
    [
      ...CLOUD_BANNER,
      ...renderTemplateGroups(groups, SettingTemplatePart.Cloud),
    ].join("\n") + "\n"
  );
};

// The part of config.example.env the list makes: from ADVANCED_HEADING's rule on.
export const getAdvancedPart: (template: string) => string = (
  template: string,
): string => {
  const at: number = template.indexOf(`${RULE}\n${ADVANCED_HEADING}\n`);

  return at === -1 ? "" : template.slice(at);
};

// A NAME=value line of a template.
const TEMPLATE_ASSIGNMENT: RegExp = /^([A-Za-z_][A-Za-z0-9_]*)=(.*)$/;

// The NAME=value lines of a template, in its order: { name, value, part }.
export const getTemplateSettings: (
  template: string,
) => Array<{ name: string; value: string; isAdvanced: boolean }> = (
  template: string,
): Array<{ name: string; value: string; isAdvanced: boolean }> => {
  const found: Array<{ name: string; value: string; isAdvanced: boolean }> = [];
  let isAdvanced: boolean = false;

  for (const line of template.split("\n")) {
    if (line === ADVANCED_HEADING) {
      isAdvanced = true;
      continue;
    }

    const match: RegExpExecArray | null = TEMPLATE_ASSIGNMENT.exec(line);

    if (match) {
      found.push({
        name: match[1] as string,
        value: match[2] as string,
        isAdvanced: isAdvanced,
      });
    }
  }

  return found;
};

/*
 * Scripts/Install/SettingRegistry.json: what the install scripts, which run
 * before anything is installed and cannot read TypeScript, need of the
 * list. One setting a line, so a change to one is one line of a diff.
 */
export const renderSettingRegistry: (data: {
  groups: ReadonlyArray<SettingGroupDefinition>;
  prefixes: ReadonlyArray<SettingPrefixDefinition>;
}) => string = (data: {
  groups: ReadonlyArray<SettingGroupDefinition>;
  prefixes: ReadonlyArray<SettingPrefixDefinition>;
}): string => {
  const settingLine: (
    setting: SettingDefinition,
    group: SettingGroupDefinition,
  ) => string = (
    setting: SettingDefinition,
    group: SettingGroupDefinition,
  ): string => {
    const entry: Record<string, unknown> = {
      name: setting.name,
      group: group.id,
      type: setting.type,
    };

    if (setting.defaultValue !== undefined) {
      entry["default"] = setting.defaultValue;
    }

    for (const key of [
      "min",
      "max",
      "isMinExcluded",
      "isAnyNumberForm",
      "values",
      "aliases",
      "isExact",
    ] as const) {
      if (setting[key] !== undefined) {
        entry[key] = setting[key];
      }
    }

    if (isSecretSetting(setting)) {
      entry["secret"] = true;
    }

    entry["restart"] = getSettingRestart(setting);
    entry["readBy"] = getSettingReaders(setting);

    if (setting.helm !== undefined) {
      entry["helm"] = setting.helm;
    }

    entry["owner"] = getSettingOwner(setting);

    for (const key of ["forOneRunOf", "replacedBy", "since"] as const) {
      if (setting[key] !== undefined) {
        entry[key] = setting[key];
      }
    }

    if (setting.template) {
      entry["template"] = group.template;

      if (!setting.template.isCommentedOut) {
        entry["templateValue"] = setting.template.value;
      }
    }

    return `    ${JSON.stringify(entry)}`;
  };

  const settings: Array<string> = [];

  for (const group of data.groups) {
    for (const setting of group.settings) {
      settings.push(settingLine(setting, group));
    }
  }

  return [
    "{",
    `  "about": "Every setting OneUptime reads, made by ${GENERATE_SETTINGS_COMMAND} from packages/Common/Server/Config/Settings.ts: change it there.",`,
    `  "version": 1,`,
    `  "groups": [`,
    data.groups
      .map((group: SettingGroupDefinition): string => {
        return `    ${JSON.stringify({ id: group.id, title: group.title, template: group.template })}`;
      })
      .join(",\n"),
    "  ],",
    `  "prefixes": [`,
    data.prefixes
      .map((family: SettingPrefixDefinition): string => {
        return `    ${JSON.stringify({ prefix: family.prefix, owner: family.owner, readBy: family.readBy })}`;
      })
      .join(",\n"),
    "  ],",
    `  "settings": [`,
    settings.join(",\n"),
    "  ]",
    "}",
    "",
  ].join("\n");
};

/*
 * HelmChart/Public/oneuptime/files/setting-names.txt: every name the list
 * holds, a line each, then each family's beginning with a * after it.
 * NOTES.txt and the chart's findings name an extraEnv entry that is none of
 * these (oneuptime.unknownExtraEnvNames in _helpers.tpl).
 */
export const renderChartSettingNames: (data: {
  groups: ReadonlyArray<SettingGroupDefinition>;
  prefixes: ReadonlyArray<SettingPrefixDefinition>;
}) => string = (data: {
  groups: ReadonlyArray<SettingGroupDefinition>;
  prefixes: ReadonlyArray<SettingPrefixDefinition>;
}): string => {
  const names: Array<string> = [];

  for (const group of data.groups) {
    for (const setting of group.settings) {
      names.push(setting.name);
    }
  }

  return (
    [
      `# Every setting OneUptime reads, made by ${GENERATE_SETTINGS_COMMAND} from`,
      "# packages/Common/Server/Config/Settings.ts: change it there. A name ending",
      "# with * is a family of names that begin so.",
      ...names.sort(),
      ...data.prefixes.map((family: SettingPrefixDefinition): string => {
        return `${family.prefix}*`;
      }),
    ].join("\n") + "\n"
  );
};

// The line of settings-reference.md from which the list writes the rest.
export const REFERENCE_MARKER: string = `<!-- Everything below is made by ${GENERATE_SETTINGS_COMMAND} from packages/Common/Server/Config/Settings.ts: change it there. -->`;

// Text outside code, in a table cell: nothing Markdown would read as a column or a tag.
const cellText: (text: string) => string = (text: string): string => {
  return (
    text
      // A column's edge and emphasis, and the backslash that would undo their escape.
      .replace(/[\\|*]/g, "\\$&")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
  );
};

/*
 * What a reader types, written as code: a family of names, such as
 * GLOBAL_PROBE_1_..., whose underscores the docs would otherwise draw as
 * emphasis, and an address with a part to fill in, such as
 * https://<host>/mcp, which the docs never show as text.
 */
const CELL_CODE: RegExp =
  /(\b[A-Z][A-Z0-9]*(?:_[A-Z0-9]+)*_\.\.\.|(?:https?:\/\/|\/)[^\s|`<>]*<[^\s|`<>]+>[^\s|`]*)/;

// Punctuation that ends the sentence around an address, not the address.
const CELL_CODE_TRAILER: RegExp = /[.,;:)"']+$/;

// A table cell's text: no line breaks, code as code, and nothing Markdown would read as a column or a tag.
const cell: (text: string) => string = (text: string): string => {
  const flat: string = text.replace(/\s+/g, " ").trim();

  // Code the text already has stays as written.
  return flat
    .split(/(`[^`]*`)/)
    .map((piece: string, index: number): string => {
      // A column's edge, and the backslash that would undo its escape.
      if (index % 2 === 1) {
        return piece.replace(/[\\|]/g, "\\$&");
      }

      return piece
        .split(CELL_CODE)
        .map((part: string, partIndex: number): string => {
          if (partIndex % 2 === 0) {
            return cellText(part);
          }

          // A family's name ends in its own "...".
          const code: string = part.endsWith("_...")
            ? part
            : part.replace(CELL_CODE_TRAILER, "");

          return `\`${code}\`${cellText(part.slice(code.length))}`;
        })
        .join("");
    })
    .join("");
};

// What it takes, in words: "true or false", "a whole number, 1 or more".
export const describeSettingValues: (setting: SettingDefinition) => string = (
  setting: SettingDefinition,
): string => {
  const range: string =
    setting.min !== undefined && setting.max !== undefined
      ? `, ${setting.min} to ${setting.max}`
      : setting.min !== undefined
        ? setting.isMinExcluded
          ? `, more than ${setting.min}`
          : `, ${setting.min} or more`
        : setting.max !== undefined
          ? `, at most ${setting.max}`
          : "";

  switch (setting.type) {
    case SettingType.Boolean:
      return "true or false";
    case SettingType.Enum: {
      const values: ReadonlyArray<string> = setting.values || [];

      return values.length <= 1
        ? values.join("")
        : `${values.slice(0, -1).join(", ")} or ${values[values.length - 1]}`;
    }
    case SettingType.Integer:
      return `a whole number${range}`;
    case SettingType.Number:
      return `a number${range}`;
    case SettingType.Duration:
      return `a whole number of ${durationUnitOf(setting.name)}${range}`;
    case SettingType.Url:
      return "an address";
    case SettingType.Host:
      return "a host name or IP address";
    case SettingType.Secret:
      return "a secret";
    default:
      return isSecretSetting(setting) ? "a secret" : "text";
  }
};

// The unit a duration's name ends with: _MS, _SECONDS, _MINUTES, _HOURS, _DAYS.
export const durationUnitOf: (name: string) => string = (
  name: string,
): string => {
  if (name.endsWith("_MS")) {
    return "milliseconds";
  }

  for (const unit of ["SECONDS", "MINUTES", "HOURS", "DAYS"]) {
    if (name.endsWith(`_${unit}`) || name.includes(`_${unit}_`)) {
      return unit.toLowerCase();
    }
  }

  return "milliseconds";
};

// What a change to it needs, as the Configuration page says it.
export const describeSettingRestart: (setting: SettingDefinition) => string = (
  setting: SettingDefinition,
): string => {
  // Nothing to restart: it is given to the run that needs it (#13036).
  if (setting.forOneRunOf) {
    return `set in the shell, for one run of ${setting.forOneRunOf}`;
  }

  switch (getSettingRestart(setting)) {
    case SettingRestart.Live:
      return "applies live";
    case SettingRestart.Recreate:
      return setting.guide
        ? `more than a restart: see [its guide](${setting.guide})`
        : "more than a restart";
    default:
      return "npm start / helm upgrade";
  }
};

// A comment that opens a sentence, rather than a list or an example.
const SENTENCE_START: RegExp = /^[A-Z]/;

/*
 * The first sentence of its comment in config.example.env, for a setting
 * the list gives no description of: what the reference says it is for.
 */
const firstSentenceOf: (setting: SettingDefinition) => string = (
  setting: SettingDefinition,
): string => {
  if (setting.description) {
    return setting.description;
  }

  const comment: string = (setting.template?.comment || [])
    .join(" ")
    .replace(/\s+/g, " ")
    .trim();

  if (!SENTENCE_START.test(comment)) {
    return "";
  }

  const end: number = comment.search(/[.:;](\s|$)/);
  const sentence: string = end === -1 ? comment : comment.slice(0, end + 1);

  if (sentence.length <= 160) {
    return sentence.replace(/[:;]$/, ".");
  }

  return `${sentence.slice(0, sentence.lastIndexOf(" ", 157))}...`;
};

const referenceRow: (setting: SettingDefinition) => string = (
  setting: SettingDefinition,
): string => {
  const helm: ReadonlyArray<string> = getSettingHelmValues(setting);
  const helmCell: string =
    helm.length > 0
      ? helm
          .map((value: string): string => {
            return `\`${value}\``;
          })
          .join(", ")
      : setting.helm === null
        ? "extraEnv"
        : "";
  // A secret's default is never written down: there is none to show.
  const defaultCell: string =
    setting.defaultValue !== undefined &&
    setting.defaultValue !== "" &&
    !isSecretSetting(setting)
      ? `\`${cell(setting.defaultValue)}\``
      : "";

  return `| \`${setting.name}\` | ${cell(firstSentenceOf(setting))} | ${cell(describeSettingValues(setting))} | ${defaultCell} | ${helmCell} | ${cell(describeSettingRestart(setting))} |`;
};

/*
 * The docs' settings reference: the page as written down to REFERENCE_MARKER
 * (its title and opening, written by hand and translated), then a table of
 * each group's settings, made from the list. The same in every language
 * the page is in, so a translation never drifts from the list: only its
 * links to another page's heading take that heading's anchor in the
 * language (SettingFilesOnDisk, localizeReferenceAnchors).
 */
export const renderSettingsReference: (data: {
  current: string;
  groups: ReadonlyArray<SettingGroupDefinition>;
  prefixes: ReadonlyArray<SettingPrefixDefinition>;
}) => string = (data: {
  current: string;
  groups: ReadonlyArray<SettingGroupDefinition>;
  prefixes: ReadonlyArray<SettingPrefixDefinition>;
}): string => {
  const at: number = data.current.indexOf(REFERENCE_MARKER);
  const opening: string = (
    at === -1 ? data.current : data.current.slice(0, at)
  ).trimEnd();
  const lines: Array<string> = [opening, "", REFERENCE_MARKER];

  for (const group of data.groups) {
    lines.push("", `## ${group.title}`, "");
    lines.push(
      "| Setting | What it is for | Value | Default | Helm value | A change needs |",
      "| --- | --- | --- | --- | --- | --- |",
    );

    for (const setting of group.settings) {
      lines.push(referenceRow(setting));
    }
  }

  lines.push(
    "",
    "## Families of names",
    "",
    "| Names | What they are |",
    "| --- | --- |",
  );

  for (const family of data.prefixes) {
    lines.push(`| \`${family.prefix}...\` | ${cell(family.description)} |`);
  }

  return lines.join("\n") + "\n";
};
