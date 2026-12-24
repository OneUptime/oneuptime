import {
  SettingDefinition,
  SettingGroupDefinition,
  SettingNoLongerReadDefinition,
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
import { ENTERPRISE_READS_FILE } from "./ReadByCode";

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
  chartNotRead: string;
  read: string;
  readByEnterprise: string;
  notRead: string;
  list: string;
  reference: string;
} = {
  template: "config.example.env",
  cloudTemplate: "config.cloud.example.env",
  registry: "Scripts/Install/SettingRegistry.json",
  chartNames: "HelmChart/Public/oneuptime/files/setting-names.txt",
  chartNotRead: "HelmChart/Public/oneuptime/files/settings-not-read.txt",
  read: "rust/crates/ou-config/src/settings_read.txt",
  readByEnterprise: ENTERPRISE_READS_FILE,
  notRead: "rust/crates/ou-config/src/settings_not_read.txt",
  list: "rust/crates/ou-config/src/settings_list.json",
  reference:
    "packages/App/FeatureSet/Docs/Content/en/self-hosted/settings-reference.md",
};

/*
 * A setting OneUptime knows that nothing reads (#14400): one of
 * NoLongerRead.ts's, or one the list still holds that the code no longer
 * reads, until it is read again or moved there.
 */
export interface SettingNotRead {
  name: string;
  // Why it does nothing, said to whoever set it.
  why: string;
  // The last release that shipped it; none while the list still holds it.
  lastShippedIn?: string | undefined;
  // The chart's values that set it, which the chart no longer has.
  helm: ReadonlyArray<string>;
  // The values releases shipped for it, which nobody chose.
  shipped: ReadonlyArray<string>;
  // Still in the list, its template and its chart value: only named, never commented out.
  isListed: boolean;
}

// What a setting the list holds and nothing reads is said to be.
export const LISTED_NOT_READ_WHY: string =
  "Nothing in this release of OneUptime reads it.";

export const notReadOfNoLongerRead: (
  setting: SettingNoLongerReadDefinition,
) => SettingNotRead = (
  setting: SettingNoLongerReadDefinition,
): SettingNotRead => {
  return {
    name: setting.name,
    // One line, as the server, the scripts and the chart say it.
    why: setting.why.replace(/\s+/g, " ").trim(),
    lastShippedIn: setting.lastShippedIn,
    helm: setting.helm || [],
    shipped: setting.shipped || [],
    isListed: false,
  };
};

export const notReadOfListed: (setting: SettingDefinition) => SettingNotRead = (
  setting: SettingDefinition,
): SettingNotRead => {
  const shipped: Array<string> = [];

  if (setting.template && !setting.template.isCommentedOut) {
    shipped.push(setting.template.value);
  }

  if (
    setting.defaultValue !== undefined &&
    shipped.indexOf(setting.defaultValue) === -1
  ) {
    shipped.push(setting.defaultValue);
  }

  return {
    name: setting.name,
    why: LISTED_NOT_READ_WHY,
    helm: [],
    shipped: shipped,
    isListed: true,
  };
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
  notRead?: ReadonlyArray<SettingNotRead> | undefined;
}) => string = (data: {
  groups: ReadonlyArray<SettingGroupDefinition>;
  prefixes: ReadonlyArray<SettingPrefixDefinition>;
  notRead?: ReadonlyArray<SettingNotRead> | undefined;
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

    for (const key of [
      "startingValueOf",
      "isReadOnce",
      "forOneRunOf",
      "replacedBy",
      "since",
    ] as const) {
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
    "  ],",
    // What nothing reads, for npm start, npm run doctor and npm run update (#14400).
    `  "notRead": [`,
    (data.notRead || [])
      .map((setting: SettingNotRead): string => {
        const entry: Record<string, unknown> = {
          name: setting.name,
          why: setting.why,
        };

        if (setting.lastShippedIn !== undefined) {
          entry["lastShippedIn"] = setting.lastShippedIn;
        }

        if (setting.helm.length > 0) {
          entry["helm"] = setting.helm;
        }

        if (setting.shipped.length > 0) {
          entry["shipped"] = setting.shipped;
        }

        if (setting.isListed) {
          entry["listed"] = true;
        }

        return `    ${JSON.stringify(entry)}`;
      })
      .join(",\n"),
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
  notRead?: ReadonlyArray<SettingNotRead> | undefined;
}) => string = (data: {
  groups: ReadonlyArray<SettingGroupDefinition>;
  prefixes: ReadonlyArray<SettingPrefixDefinition>;
  notRead?: ReadonlyArray<SettingNotRead> | undefined;
}): string => {
  const names: Array<string> = [];
  const notRead: ReadonlySet<string> = new Set(
    (data.notRead || []).map((setting: SettingNotRead): string => {
      return setting.name;
    }),
  );

  for (const group of data.groups) {
    for (const setting of group.settings) {
      if (!notRead.has(setting.name)) {
        names.push(setting.name);
      }
    }
  }

  return (
    [
      `# Every setting OneUptime reads, made by ${GENERATE_SETTINGS_COMMAND} from`,
      "# Scripts/Settings/Config/Settings.ts and the code that reads them: change",
      "# them there. A name ending with * is a family of names that begin so.",
      ...names.sort(),
      ...data.prefixes.map((family: SettingPrefixDefinition): string => {
        return `${family.prefix}*`;
      }),
    ].join("\n") + "\n"
  );
};

/*
 * rust/crates/ou-config/src/settings_read.txt: every setting the Rust
 * services' code reads (ReadByCode.ts), a name a line. ou-config holds it,
 * so the server and oneuptime doctor know what they read.
 */
export const renderSettingsRead: (names: ReadonlyArray<string>) => string = (
  names: ReadonlyArray<string>,
): string => {
  return (
    [
      `# Every setting OneUptime's Rust services read, made by ${GENERATE_SETTINGS_COMMAND}`,
      "# from their code (Scripts/Settings/Config/ReadByCode.ts): never edit it.",
      ...Array.from(new Set(names)).sort(),
    ].join("\n") + "\n"
  );
};

/*
 * Scripts/Settings/Config/ReadByEnterprise.txt: every setting the Enterprise
 * Edition's own code reads (ReadByCode.ts), a name a line, for a checkout
 * without ee/ to make every other file the same from.
 */
export const renderReadByEnterprise: (
  names: ReadonlyArray<string>,
) => string = (names: ReadonlyArray<string>): string => {
  return (
    [
      "# Every setting the Enterprise Edition's own code (ee/Rust) reads, made by",
      `# ${GENERATE_SETTINGS_COMMAND} from that code: never edit it.`,
      "# A checkout without ee/ reads them here (Scripts/Settings/Config/ReadByCode.ts).",
      ...Array.from(new Set(names)).sort(),
    ].join("\n") + "\n"
  );
};

/*
 * rust/crates/ou-config/src/settings_list.json: each setting of the list,
 * in its order, with what the Rust services need to read its value as
 * OneUptime reads it (ou_config::settings_list, as SettingValues.ts and
 * EffectiveSettings.ts read it): its type, its default and the values it
 * takes, whether it is a secret, whose it is, and the setting that replaced
 * it. A setting's other spellings are pairs, in their order. With it each
 * server process tells the others the settings it runs with (#14998).
 *
 * And what Admin Dashboard > Settings > Configuration says of it, as
 * ConfigurationPage.ts said it (#15575): its group, its description, what it
 * takes in words, what a change needs, its guide, the page that holds it
 * (and whether only a new server reads the setting) or that it overrides,
 * and the Helm value that sets it; with the groups, in their order.
 */
export const renderSettingList: (
  groups: ReadonlyArray<SettingGroupDefinition>,
) => string = (groups: ReadonlyArray<SettingGroupDefinition>): string => {
  const settings: Array<string> = [];

  for (const group of groups) {
    for (const setting of group.settings) {
      const entry: Record<string, unknown> = {
        name: setting.name,
        type: setting.type,
        group: group.id,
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
      ] as const) {
        if (setting[key] !== undefined) {
          entry[key] = setting[key];
        }
      }

      if (setting.aliases !== undefined) {
        entry["aliases"] = Object.entries(setting.aliases);
      }

      if (setting.isExact !== undefined) {
        entry["isExact"] = setting.isExact;
      }

      if (isSecretSetting(setting)) {
        entry["secret"] = true;
      }

      entry["owner"] = getSettingOwner(setting);

      if (setting.replacedBy !== undefined) {
        entry["replacedBy"] = setting.replacedBy;
      }

      // What the Configuration page says of it (#15575).
      if (setting.description) {
        entry["description"] = setting.description;
      }

      entry["takes"] = describeSettingValues(setting);
      entry["restart"] = getSettingRestart(setting);

      for (const key of [
        "guide",
        "startingValueOf",
        "isReadOnce",
        "overridesPage",
      ] as const) {
        if (setting[key] !== undefined) {
          entry[key] = setting[key];
        }
      }

      const helmValue: string | undefined = getSettingHelmValues(setting)[0];

      if (helmValue !== undefined) {
        entry["helmValue"] = helmValue;
      }

      settings.push(`    ${JSON.stringify(entry)}`);
    }
  }

  const groupEntries: Array<string> = groups.map(
    (group: SettingGroupDefinition): string => {
      return `    ${JSON.stringify({ id: group.id, title: group.title })}`;
    },
  );

  return [
    "{",
    `  "about": "Every setting of the list, as the Rust services read its value and the Configuration page says it: made by ${GENERATE_SETTINGS_COMMAND} from Scripts/Settings/Config/Settings.ts, never edit it.",`,
    `  "groups": [`,
    groupEntries.join(",\n"),
    "  ],",
    `  "settings": [`,
    settings.join(",\n"),
    "  ]",
    "}",
    "",
  ].join("\n");
};

// A value a line of a tab-separated file cannot hold.
const LINE_BREAK_OR_TAB: RegExp = /[\t\r\n]/;

/*
 * rust/crates/ou-config/src/settings_not_read.txt: every setting OneUptime
 * knows that nothing reads, a setting a line: its name, the last release
 * that shipped it (empty while the list still holds it), why it does
 * nothing, and the values a release ships for it, each after a tab. The
 * server names each one set when it starts, and oneuptime doctor each one
 * config.env sets: one the list still holds only at a value of its own,
 * not at one a release ships, which nobody chose.
 */
export const renderSettingsNotRead: (
  notRead: ReadonlyArray<SettingNotRead>,
) => string = (notRead: ReadonlyArray<SettingNotRead>): string => {
  return (
    [
      `# Every setting OneUptime knows that nothing reads, made by ${GENERATE_SETTINGS_COMMAND}`,
      "# from Scripts/Settings/Config/NoLongerRead.ts and the code: never edit it.",
      "# NAME, the last release that shipped it (empty while one still does), why it",
      "# does nothing, then each value a release ships for it: a tab between each.",
      ...notRead
        .slice()
        .sort((a: SettingNotRead, b: SettingNotRead): number => {
          return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
        })
        .map((setting: SettingNotRead): string => {
          return [
            setting.name,
            setting.lastShippedIn || "",
            setting.why.replace(/\s+/g, " "),
            ...setting.shipped.filter((value: string): boolean => {
              return value.trim() !== "" && !LINE_BREAK_OR_TAB.test(value);
            }),
          ].join("\t");
        }),
    ].join("\n") + "\n"
  );
};

/*
 * HelmChart/Public/oneuptime/files/settings-not-read.txt: what the chart
 * names when an install sets it (oneuptime.settingsNotRead in
 * _setting-names.tpl): a setting an extraEnv entry may set, and a value of
 * the chart's that no longer sets anything, each with why: the name or the
 * value's path, a tab, why, and for a value each value a release shipped
 * for the setting, after a tab each - a values file that copied a release's
 * defaults set it to one of them, so it is not named.
 */
export const renderChartSettingsNotRead: (
  notRead: ReadonlyArray<SettingNotRead>,
) => string = (notRead: ReadonlyArray<SettingNotRead>): string => {
  const lines: Array<string> = [];

  for (const setting of notRead) {
    const why: string = setting.why.replace(/\s+/g, " ");

    lines.push(`${setting.name}\t${why}`);

    // A value the chart still has is set by its default: only a value it no longer has is the install's own.
    if (!setting.isListed) {
      for (const value of setting.helm) {
        lines.push([value, why, ...setting.shipped].join("\t"));
      }
    }
  }

  return (
    [
      `# What OneUptime no longer reads, made by ${GENERATE_SETTINGS_COMMAND} from`,
      "# Scripts/Settings/Config/NoLongerRead.ts and the code: never edit it.",
      "# A setting's name or a value's path, a tab, why it does nothing; for a",
      "# value, then each value a release shipped for it, a tab before each.",
      ...lines.sort(),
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
  // Others are read in any case, and without the spaces around them.
  const exactly: string = setting.isExact ? ", exactly as written" : "";

  switch (setting.type) {
    case SettingType.Boolean:
      return `true or false${exactly}`;
    case SettingType.Enum: {
      const values: ReadonlyArray<string> = setting.values || [];

      return values.length <= 1
        ? values.join("")
        : `${values.slice(0, -1).join(", ")} or ${values[values.length - 1]}${exactly}`;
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

  if (setting.isReadOnce) {
    return `its page in the Admin Dashboard: \`${setting.startingValueOf}\``;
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
  notRead?: ReadonlyArray<SettingNotRead> | undefined;
}) => string = (data: {
  current: string;
  groups: ReadonlyArray<SettingGroupDefinition>;
  prefixes: ReadonlyArray<SettingPrefixDefinition>;
  notRead?: ReadonlyArray<SettingNotRead> | undefined;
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

  const gone: Array<SettingNotRead> = (data.notRead || [])
    .filter((setting: SettingNotRead): boolean => {
      return !setting.isListed;
    })
    .sort((a: SettingNotRead, b: SettingNotRead): number => {
      return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
    });

  if (gone.length > 0) {
    lines.push(
      "",
      "## Settings OneUptime no longer reads",
      "",
      "Nothing reads these any more, so they do nothing: delete them where you set them. OneUptime names each one it finds set when it starts, and so do `npm start`, `npm run doctor`, `oneuptime doctor` and the Helm chart; `npm run update` names each line of one `config.env` still has.",
      "",
      "| Setting | Why it does nothing | Helm value it had | Last in |",
      "| --- | --- | --- | --- |",
    );

    for (const setting of gone) {
      const helm: string = setting.helm
        .map((value: string): string => {
          return `\`${value}\``;
        })
        .join(", ");

      lines.push(
        `| \`${setting.name}\` | ${cell(setting.why)} | ${helm} | ${setting.lastShippedIn || ""} |`,
      );
    }
  }

  return lines.join("\n") + "\n";
};
