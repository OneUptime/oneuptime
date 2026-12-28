import fs from "fs";
import os from "os";
import path from "path";
import { describe, expect, test } from "@jest/globals";
import {
  SETTING_GROUPS,
  SETTING_PREFIXES,
} from "../../../../../Scripts/Settings/Config/Settings";
import {
  ADVANCED_HEADING,
  REFERENCE_MARKER,
  SETTING_FILES,
  describeSettingRestart,
  describeSettingValues,
  durationUnitOf,
  getAdvancedPart,
  getTemplateSettings,
  renderChartSettingNames,
  renderCloudTemplate,
  renderSettingList,
  renderSettingRegistry,
  renderSettingsReference,
  renderTemplate,
} from "../../../../../Scripts/Settings/Config/SettingFiles";
import {
  ExpectedSettingFile,
  driftedSettingFiles,
  expectedSettingFiles,
  localizeReferenceAnchors,
} from "../../../../../Scripts/Settings/Config/SettingFilesOnDisk";
import {
  SettingGroupDefinition,
  SettingOwner,
  SettingReader,
  SettingRestart,
  SettingTemplatePart,
  SettingType,
} from "../../../Types/Configuration/Setting";

/*
 * The ADVANCED part of config.example.env, the docs' settings reference,
 * Scripts/Install/SettingRegistry.json and the Helm chart's
 * files/setting-names.txt are made from the list of every setting
 * (Server/Config/Settings.ts) by `npm run generate-settings` (#12879). A
 * setting changed in one of them and not in the list, or in the list and
 * not regenerated, fails here.
 */

const REPOSITORY_ROOT: string = path.resolve(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "..",
);

const readFromRoot: (file: string) => string = (file: string): string => {
  return fs.readFileSync(path.join(REPOSITORY_ROOT, file), "utf8");
};

const group: (
  data: Partial<SettingGroupDefinition>,
) => SettingGroupDefinition = (
  data: Partial<SettingGroupDefinition>,
): SettingGroupDefinition => {
  return {
    id: "example",
    title: "Example",
    template: SettingTemplatePart.Advanced,
    settings: [],
    ...data,
  };
};

describe("the files the list of settings makes", () => {
  test("each one is what the list makes now: run npm run generate-settings when this fails", () => {
    expect(driftedSettingFiles(REPOSITORY_ROOT)).toEqual([]);
  });

  test("are config.example.env, config.cloud.example.env, the registry the scripts read, the chart's names, the list the Rust services read and the docs' reference", () => {
    const paths: Array<string> = expectedSettingFiles(REPOSITORY_ROOT).map(
      (file: ExpectedSettingFile): string => {
        return file.path;
      },
    );

    expect(paths).toEqual(
      expect.arrayContaining([
        SETTING_FILES.template,
        SETTING_FILES.cloudTemplate,
        SETTING_FILES.registry,
        SETTING_FILES.chartNames,
        SETTING_FILES.list,
        SETTING_FILES.reference,
      ]),
    );
  });

  test("config.example.env's ADVANCED part holds every setting of the list's ADVANCED groups that has a line, in the list's order", () => {
    const template: string = readFromRoot(SETTING_FILES.template);
    const advanced: Array<string> = getTemplateSettings(template)
      .filter((entry: { isAdvanced: boolean }): boolean => {
        return entry.isAdvanced;
      })
      .map((entry: { name: string }): string => {
        return entry.name;
      });
    const listed: Array<string> = [];

    for (const each of SETTING_GROUPS) {
      if (each.template !== SettingTemplatePart.Advanced) {
        continue;
      }

      for (const setting of each.settings) {
        if (setting.template && !setting.template.isCommentedOut) {
          listed.push(setting.name);
        }
      }
    }

    expect(advanced).toEqual(listed);
    expect(advanced).toContain("LOG_LEVEL");
  });

  test("the opening part of config.example.env, above ADVANCED, is written by hand: every setting there is in the list too", () => {
    const template: string = readFromRoot(SETTING_FILES.template);
    const opening: Array<string> = getTemplateSettings(template)
      .filter((entry: { isAdvanced: boolean }): boolean => {
        return !entry.isAdvanced;
      })
      .map((entry: { name: string }): string => {
        return entry.name;
      });
    const listed: Set<string> = new Set<string>();

    for (const each of SETTING_GROUPS) {
      for (const setting of each.settings) {
        listed.add(setting.name);
      }
    }

    expect(opening[0]).toBe("HOST");
    expect(
      opening.filter((name: string): boolean => {
        return !listed.has(name);
      }),
    ).toEqual([]);
  });

  test("the registry is JSON the install scripts can read, with every setting once", () => {
    const registry: {
      settings: Array<{ name: string; secret?: boolean }>;
      prefixes: Array<{ prefix: string }>;
    } = JSON.parse(readFromRoot(SETTING_FILES.registry));
    const names: Array<string> = registry.settings.map(
      (entry: { name: string }): string => {
        return entry.name;
      },
    );

    expect(new Set(names).size).toBe(names.length);
    expect(names).toContain("DISABLE_INSTANCE_CHECK_IN");
    expect(
      registry.settings.find((entry: { name: string }): boolean => {
        return entry.name === "ENCRYPTION_SECRET";
      })?.secret,
    ).toBe(true);
    expect(registry.prefixes.length).toBe(SETTING_PREFIXES.length);
  });
});

describe("the list the Rust services read each setting's value through", () => {
  test("holds a line a setting, with what reading its value needs: its other spellings as pairs, in their order", () => {
    const text: string = renderSettingList([
      group({
        settings: [
          {
            name: "LOG_LEVEL",
            type: SettingType.Enum,
            defaultValue: "INFO",
            values: ["DEBUG", "INFO"],
            aliases: { WARNING: "INFO", warn: "INFO" },
            helm: "logLevel",
            template: { value: "INFO" },
          },
          { name: "ZED_PASSWORD", type: SettingType.Secret },
          {
            name: "PATH",
            type: SettingType.String,
            owner: SettingOwner.Platform,
          },
          {
            name: "REDIS_PORT",
            type: SettingType.Integer,
            min: 1,
            max: 65535,
            isExact: false,
            replacedBy: "VALKEY_PORT",
          },
        ],
      }),
    ]);
    const list: {
      groups: Array<Record<string, unknown>>;
      settings: Array<Record<string, unknown>>;
    } = JSON.parse(text);

    expect(
      text.split("\n").filter((line: string): boolean => {
        return line.startsWith('    {"name":');
      }),
    ).toHaveLength(4);
    expect(list.groups).toEqual([{ id: "example", title: "Example" }]);
    expect(list.settings).toEqual([
      {
        name: "LOG_LEVEL",
        type: "enum",
        group: "example",
        default: "INFO",
        values: ["DEBUG", "INFO"],
        aliases: [
          ["WARNING", "INFO"],
          ["warn", "INFO"],
        ],
        owner: "oneuptime",
        takes: "DEBUG or INFO",
        restart: "process",
        helmValue: "logLevel",
      },
      {
        name: "ZED_PASSWORD",
        type: "secret",
        group: "example",
        secret: true,
        owner: "oneuptime",
        takes: "a secret",
        restart: "process",
      },
      {
        name: "PATH",
        type: "string",
        group: "example",
        owner: "platform",
        takes: "text",
        restart: "process",
      },
      {
        name: "REDIS_PORT",
        type: "integer",
        group: "example",
        min: 1,
        max: 65535,
        isExact: false,
        owner: "oneuptime",
        replacedBy: "VALKEY_PORT",
        takes: "a whole number, 1 to 65535",
        restart: "process",
      },
    ]);
  });

  /*
   * And what Admin Dashboard > Settings > Configuration says of each one
   * (#15575): its description, what a change needs, its guide, the page it
   * goes with and its Helm value, as ConfigurationPage.ts read them.
   */
  test("holds what the Configuration page says of each setting", () => {
    const list: { settings: Array<Record<string, unknown>> } = JSON.parse(
      renderSettingList([
        group({
          id: "features",
          title: "Features",
          settings: [
            {
              name: "SERVER_PRODUCTS",
              type: SettingType.String,
              description: "The products this server offers.",
              startingValueOf: "/admin/settings/products",
              helm: ["products.onThisServer", "products.other"],
            },
            {
              name: "DISABLE_SIGNUP",
              type: SettingType.Boolean,
              startingValueOf: "/admin/settings/authentication",
              isReadOnce: true,
            },
            {
              name: "GLOBAL_EMAIL_SMTP_HOST",
              type: SettingType.String,
              overridesPage: "/admin/settings/smtp",
              restart: SettingRestart.Recreate,
              guide: "/docs/self-hosted/email",
            },
          ],
        }),
      ]),
    );

    expect(list.settings).toEqual([
      {
        name: "SERVER_PRODUCTS",
        type: "string",
        group: "features",
        owner: "oneuptime",
        description: "The products this server offers.",
        takes: "text",
        restart: "live",
        startingValueOf: "/admin/settings/products",
        helmValue: "products.onThisServer",
      },
      {
        name: "DISABLE_SIGNUP",
        type: "boolean",
        group: "features",
        owner: "oneuptime",
        takes: "true or false",
        restart: "live",
        startingValueOf: "/admin/settings/authentication",
        isReadOnce: true,
      },
      {
        name: "GLOBAL_EMAIL_SMTP_HOST",
        type: "string",
        group: "features",
        owner: "oneuptime",
        takes: "text",
        restart: "recreate",
        guide: "/docs/self-hosted/email",
        overridesPage: "/admin/settings/smtp",
      },
    ]);
  });

  test("is every setting of the list, once, in its order", () => {
    const list: { settings: Array<{ name: string }> } = JSON.parse(
      readFromRoot(SETTING_FILES.list),
    );
    const names: Array<string> = [];

    for (const each of SETTING_GROUPS) {
      for (const setting of each.settings) {
        names.push(setting.name);
      }
    }

    expect(
      list.settings.map((entry: { name: string }): string => {
        return entry.name;
      }),
    ).toEqual(names);
  });
});

describe("config.example.env's ADVANCED part", () => {
  const opening: string = ["# START HERE", "HOST=localhost", ""].join("\n");
  const groups: Array<SettingGroupDefinition> = [
    group({
      title: "Logs",
      settings: [
        {
          name: "LOG_LEVEL",
          type: SettingType.Enum,
          values: ["DEBUG", "INFO"],
          template: {
            value: "INFO",
            comment: ["How much OneUptime logs.", ""],
          },
        },
        {
          name: "LOG_FORMAT",
          type: SettingType.Enum,
          values: ["text", "json"],
          template: { value: "text", isNewBlock: true },
        },
        // No line: not written.
        { name: "LOG_SOMETHING_ELSE", type: SettingType.String },
        {
          name: "LOG_EXAMPLE",
          type: SettingType.String,
          template: { value: "x", isCommentedOut: true },
        },
      ],
    }),
    group({
      title: "Cloud only",
      template: SettingTemplatePart.Cloud,
      settings: [
        {
          name: "BILLING_ENABLED",
          type: SettingType.Boolean,
          template: { value: "false" },
        },
      ],
    }),
  ];

  test("keeps the part above it as written, and writes each group of the part after it", () => {
    const rendered: string = renderTemplate(opening, groups);

    expect(rendered.startsWith("# START HERE\nHOST=localhost\n\n")).toBe(true);
    expect(rendered).toContain(ADVANCED_HEADING);
    expect(rendered).toContain(
      [
        "# --- Logs ---",
        "",
        "# How much OneUptime logs.",
        "#",
        "LOG_LEVEL=INFO",
        "",
        "LOG_FORMAT=text",
        "# LOG_EXAMPLE=x",
      ].join("\n"),
    );
    expect(rendered).not.toContain("LOG_SOMETHING_ELSE");
    // A group of another part is not this file's.
    expect(rendered).not.toContain("BILLING_ENABLED");
    expect(rendered.endsWith("\n")).toBe(true);
  });

  test("made again from what it made, it is the same: the part from the heading on is replaced, not added to", () => {
    const once: string = renderTemplate(opening, groups);

    expect(renderTemplate(once, groups)).toBe(once);
    expect(getAdvancedPart(once).startsWith("# ====")).toBe(true);
    expect(getAdvancedPart(opening)).toBe("");
  });

  test("a setting changed in the list changes the file, so a file not made again is found", () => {
    const once: string = renderTemplate(opening, groups);
    const changed: Array<SettingGroupDefinition> = [
      group({
        title: "Logs",
        settings: [
          {
            name: "LOG_LEVEL",
            type: SettingType.Enum,
            values: ["DEBUG", "INFO"],
            template: { value: "DEBUG" },
          },
        ],
      }),
    ];

    expect(renderTemplate(once, changed)).not.toBe(once);
    expect(renderTemplate(once, changed)).toContain("LOG_LEVEL=DEBUG");
  });

  test("its settings are read in order, each marked by the part it is in", () => {
    expect(getTemplateSettings(renderTemplate(opening, groups))).toEqual([
      { name: "HOST", value: "localhost", isAdvanced: false },
      { name: "LOG_LEVEL", value: "INFO", isAdvanced: true },
      { name: "LOG_FORMAT", value: "text", isAdvanced: true },
    ]);
  });

  // OneUptime Cloud's settings and the tests' (#12851).
  test("the groups of the Cloud part go to config.cloud.example.env, under its own opening", () => {
    const cloud: string = renderCloudTemplate(groups);

    expect(cloud.startsWith("# ====")).toBe(true);
    expect(cloud).toContain("# OneUptime Cloud's settings");
    expect(cloud).toContain("Tests/Scripts/enable-billing-env-var.sh");
    expect(cloud).toContain("# --- Cloud only ---\n\nBILLING_ENABLED=false\n");
    // A group of another part is not this file's.
    expect(cloud).not.toContain("LOG_LEVEL");
    expect(cloud.endsWith("\n")).toBe(true);
    expect(
      getTemplateSettings(cloud).map((entry: { name: string }): string => {
        return entry.name;
      }),
    ).toEqual(["BILLING_ENABLED"]);
  });

  test("config.example.env holds none of the list's Cloud settings, and config.cloud.example.env each one with a line", () => {
    const names: (text: string) => Array<string> = (
      text: string,
    ): Array<string> => {
      return getTemplateSettings(text).map(
        (entry: { name: string }): string => {
          return entry.name;
        },
      );
    };
    const template: Array<string> = names(readFromRoot(SETTING_FILES.template));
    const cloud: Array<string> = names(
      readFromRoot(SETTING_FILES.cloudTemplate),
    );
    const listed: Array<string> = [];

    for (const each of SETTING_GROUPS) {
      if (each.template !== SettingTemplatePart.Cloud) {
        continue;
      }

      for (const setting of each.settings) {
        if (setting.template && !setting.template.isCommentedOut) {
          listed.push(setting.name);
        }
      }
    }

    expect(cloud).toEqual(listed);
    expect(cloud).toEqual(
      expect.arrayContaining(["BILLING_ENABLED", "SUBSCRIPTION_PLAN_BASIC"]),
    );
    expect(
      template.filter((name: string): boolean => {
        return listed.includes(name);
      }),
    ).toEqual([]);
  });
});

describe("the settings reference in the docs", () => {
  const groups: Array<SettingGroupDefinition> = [
    group({
      title: "Logs",
      settings: [
        {
          name: "LOG_LEVEL",
          type: SettingType.Enum,
          description: "How much OneUptime logs.",
          defaultValue: "INFO",
          values: ["DEBUG", "INFO", "WARN"],
          helm: "logLevel",
        },
        {
          name: "SOME_PASSWORD",
          type: SettingType.Secret,
          description: "A | password.",
          defaultValue: "never-shown",
          helm: null,
        },
        {
          name: "A_DATABASE_PASSWORD",
          type: SettingType.Secret,
          restart: SettingRestart.Recreate,
          guide: "/docs/example#change",
          template: {
            value: "",
            comment: [
              "The password of the database: keep it. Changing it needs more.",
            ],
          },
        },
      ],
    }),
  ];

  test("keeps its opening as written, and makes a table of each group from the list", () => {
    const current: string = `# Settings Reference\n\nWritten by hand.\n\n${REFERENCE_MARKER}\n\nold table\n`;
    const rendered: string = renderSettingsReference({
      current: current,
      groups: groups,
      prefixes: SETTING_PREFIXES,
    });

    expect(
      rendered.startsWith("# Settings Reference\n\nWritten by hand.\n\n"),
    ).toBe(true);
    expect(rendered).not.toContain("old table");
    expect(rendered).toContain("## Logs");
    expect(rendered).toContain(
      "| `LOG_LEVEL` | How much OneUptime logs. | DEBUG, INFO or WARN | `INFO` | `logLevel` | npm start / helm upgrade |",
    );
    expect(rendered).toContain("## Families of names");
    expect(rendered).toContain("| `OTEL_...` |");
  });

  test("never writes a secret's default, and keeps a table whole when a cell holds a |", () => {
    const rendered: string = renderSettingsReference({
      current: REFERENCE_MARKER,
      groups: groups,
      prefixes: [],
    });

    expect(rendered).not.toContain("never-shown");
    expect(rendered).toContain(
      "| `SOME_PASSWORD` | A \\| password. | a secret |  | extraEnv |",
    );
    // A setting with no description says what its comment in config.example.env says first.
    expect(rendered).toContain(
      "| `A_DATABASE_PASSWORD` | The password of the database. | a secret |",
    );
    expect(rendered).not.toContain("The password of the database: keep it.");
  });

  test("writes a family of names and an address to fill in as code, which the docs draw as written", () => {
    const rendered: string = renderSettingsReference({
      current: REFERENCE_MARKER,
      groups: [
        group({
          title: "Code in words",
          settings: [
            {
              name: "AN_MCP_SWITCH",
              type: SettingType.Boolean,
              description:
                "OAuth sign-in for the MCP server (https://<host>/mcp).",
              helm: "a.b",
            },
            {
              name: "A_QUEUE_PAGE",
              type: SettingType.Boolean,
              description:
                "Shows the queues at /worker/inspect/queue/<SECRET>. Kept `as <written>`.",
              helm: "a.c",
            },
          ],
        }),
      ],
      prefixes: [
        {
          ...SETTING_PREFIXES[0]!,
          prefix: "PROBE_",
          description:
            "A probe's own settings, which Docker Compose sets from GLOBAL_PROBE_1_... and GLOBAL_PROBE_2_..., and the Helm chart from probes.<name>.",
        },
      ],
    });

    expect(rendered).toContain(
      "| `AN_MCP_SWITCH` | OAuth sign-in for the MCP server (`https://<host>/mcp`). |",
    );
    expect(rendered).toContain(
      "| `A_QUEUE_PAGE` | Shows the queues at `/worker/inspect/queue/<SECRET>`. Kept `as <written>`. |",
    );
    // A name's own underscores stay as written; a Helm value's placeholder is no address.
    expect(rendered).toContain(
      "| `PROBE_...` | A probe's own settings, which Docker Compose sets from `GLOBAL_PROBE_1_...` and `GLOBAL_PROBE_2_...`, and the Helm chart from probes.&lt;name&gt;. |",
    );
  });

  test("says what a change needs, and where a guide says more", () => {
    expect(
      describeSettingRestart({ name: "A", type: SettingType.String }),
    ).toBe("npm start / helm upgrade");
    expect(
      describeSettingRestart({
        name: "A",
        type: SettingType.String,
        startingValueOf: "/admin/settings/products",
      }),
    ).toBe("applies live");
    // Only a new server reads it: a restart changes nothing (#20666).
    expect(
      describeSettingRestart({
        name: "A",
        type: SettingType.String,
        startingValueOf: "/admin/settings/authentication",
        isReadOnce: true,
      }),
    ).toBe("its page in the Admin Dashboard: `/admin/settings/authentication`");
    expect(
      describeSettingRestart({
        name: "A",
        type: SettingType.Secret,
        restart: SettingRestart.Recreate,
        guide: "/docs/x",
      }),
    ).toBe("more than a restart: see [its guide](/docs/x)");
    // A switch for one run is given to that run, in the shell (#13036).
    expect(
      describeSettingRestart({
        name: "ONEUPTIME_UPDATE_TO",
        type: SettingType.String,
        readBy: [SettingReader.Scripts],
        forOneRunOf: "npm run update",
      }),
    ).toBe("set in the shell, for one run of npm run update");
  });

  test("says what each type takes, in words", () => {
    expect(
      describeSettingValues({ name: "A", type: SettingType.Boolean }),
    ).toBe("true or false");
    // TRUE does not turn on what has to be exactly true (#18697).
    expect(
      describeSettingValues({
        name: "A",
        type: SettingType.Boolean,
        isExact: true,
      }),
    ).toBe("true or false, exactly as written");
    expect(
      describeSettingValues({
        name: "A",
        type: SettingType.Enum,
        values: ["yes", "no"],
        isExact: true,
      }),
    ).toBe("yes or no, exactly as written");
    expect(
      describeSettingValues({
        name: "A",
        type: SettingType.Integer,
        min: 1,
      }),
    ).toBe("a whole number, 1 or more");
    expect(
      describeSettingValues({
        name: "A",
        type: SettingType.Number,
        min: 0,
        isMinExcluded: true,
      }),
    ).toBe("a number, more than 0");
    expect(
      describeSettingValues({
        name: "A_TIMEOUT_MS",
        type: SettingType.Duration,
        min: 0,
        max: 60000,
      }),
    ).toBe("a whole number of milliseconds, 0 to 60000");
    expect(durationUnitOf("RETENTION_IN_DAYS")).toBe("days");
    expect(durationUnitOf("A_TIMEOUT")).toBe("milliseconds");
    expect(durationUnitOf("WINDOW_SECONDS")).toBe("seconds");
    expect(durationUnitOf("A_MINUTES_LIMIT")).toBe("minutes");
    expect(
      describeSettingValues({ name: "SOME_TOKEN", type: SettingType.String }),
    ).toBe("a secret");
    expect(describeSettingValues({ name: "A", type: SettingType.Url })).toBe(
      "an address",
    );
  });
});

describe("the settings reference in a translated copy", () => {
  // A docs folder of its own: an English page and its German copy.
  const docsRoot: (de: string) => string = (de: string): string => {
    const root: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "setting-files-"),
    );
    const content: string = path.join(
      root,
      "packages/App/FeatureSet/Docs/Content",
    );

    fs.mkdirSync(path.join(content, "en/installation"), { recursive: true });
    fs.mkdirSync(path.join(content, "de/installation"), { recursive: true });
    fs.writeFileSync(
      path.join(content, "en/installation/docker-compose.md"),
      "# Docker Compose\n\n## Install\n\n```bash\nnpm start\n```\n\n## Change the database password\n",
    );
    fs.writeFileSync(
      path.join(content, "de/installation/docker-compose.md"),
      de,
    );

    return root;
  };

  const reference: string = `# Settings Reference\n\nSee [the guide](/docs/installation/docker-compose#install).\n\n${REFERENCE_MARKER}\n\n| \`A\` | more than a restart: see [its guide](/docs/installation/docker-compose#change-the-database-password) |\n`;

  test("points a link to another page's heading at the heading the language's copy has in its place", () => {
    const root: string = docsRoot(
      "# Docker Compose\n\n## Installieren\n\n```bash\nnpm start\n```\n\n## Das Datenbankpasswort ändern\n",
    );

    const localized: string = localizeReferenceAnchors({
      root: root,
      language: "de",
      text: reference,
    });

    expect(localized).toContain(
      "[its guide](/docs/installation/docker-compose#das-datenbankpasswort-ändern)",
    );
    // The opening is the translator's, who localizes its anchors as on every other page.
    expect(localized).toContain(
      "[the guide](/docs/installation/docker-compose#install)",
    );
    expect(
      localizeReferenceAnchors({ root: root, language: "en", text: reference }),
    ).toBe(reference);

    fs.rmSync(root, { recursive: true, force: true });
  });

  test("keeps the English anchor while the copy is not the English page's shape", () => {
    const root: string = docsRoot(
      "# Docker Compose\n\n## Installieren\n\n## Das Datenbankpasswort ändern\n",
    );

    expect(
      localizeReferenceAnchors({ root: root, language: "de", text: reference }),
    ).toBe(reference);

    fs.rmSync(root, { recursive: true, force: true });
  });
});

describe("the registry the install scripts read, and the chart's names", () => {
  const groups: Array<SettingGroupDefinition> = [
    group({
      settings: [
        {
          name: "LOG_LEVEL",
          type: SettingType.Enum,
          defaultValue: "INFO",
          values: ["DEBUG", "INFO"],
          aliases: { WARNING: "INFO" },
          helm: "logLevel",
          template: { value: "INFO" },
        },
        {
          name: "ZED_PASSWORD",
          type: SettingType.Secret,
          template: { value: "", isCommentedOut: true },
        },
      ],
    }),
  ];

  test("the registry holds a line a setting, with what the scripts need of it", () => {
    const text: string = renderSettingRegistry({
      groups: groups,
      prefixes: SETTING_PREFIXES.slice(0, 1),
    });
    const registry: {
      settings: Array<Record<string, unknown>>;
    } = JSON.parse(text);

    expect(
      text.split("\n").filter((line: string): boolean => {
        return line.startsWith('    {"name":');
      }),
    ).toHaveLength(2);
    expect(registry.settings[0]).toEqual({
      name: "LOG_LEVEL",
      group: "example",
      type: "enum",
      default: "INFO",
      values: ["DEBUG", "INFO"],
      aliases: { WARNING: "INFO" },
      restart: "process",
      readBy: ["app"],
      helm: "logLevel",
      owner: "oneuptime",
      template: "advanced",
      templateValue: "INFO",
    });
    // A line commented out sets nothing: no value in the template.
    expect(registry.settings[1]).toEqual(
      expect.objectContaining({ name: "ZED_PASSWORD", secret: true }),
    );
    expect(registry.settings[1]?.["templateValue"]).toBeUndefined();
  });

  test("a switch for one run names the command that reads it from the shell, for the scripts to say so of config.env (#13036)", () => {
    const registry: {
      settings: Array<Record<string, unknown>>;
    } = JSON.parse(
      renderSettingRegistry({
        groups: [
          {
            id: "example",
            title: "Example",
            template: null,
            settings: [
              {
                name: "ONEUPTIME_UPDATE_TO",
                type: SettingType.String,
                readBy: [SettingReader.Scripts],
                forOneRunOf: "npm run update",
              },
              {
                name: "DOCTOR_SCHEDULE",
                type: SettingType.String,
                readBy: [SettingReader.Scripts],
              },
            ],
          },
        ],
        prefixes: [],
      }),
    );

    expect(registry.settings[0]?.["forOneRunOf"]).toBe("npm run update");
    expect(registry.settings[1]?.["forOneRunOf"]).toBeUndefined();
  });

  test("the chart's names are every setting's, in order, then each family's beginning with a *", () => {
    const text: string = renderChartSettingNames({
      groups: groups,
      prefixes: SETTING_PREFIXES.slice(0, 1),
    });
    const names: Array<string> = text
      .split("\n")
      .filter((line: string): boolean => {
        return line !== "" && !line.startsWith("#");
      });

    expect(names).toEqual(["LOG_LEVEL", "ZED_PASSWORD", "OTEL_*"]);
  });
});
