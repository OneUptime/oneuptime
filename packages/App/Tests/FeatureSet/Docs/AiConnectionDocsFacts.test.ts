import {
  AI_GATEWAYS,
  ASSISTANTS,
  COMPANY_TOOLS,
  CURSOR,
  LLM,
  PROVIDER_ACCOUNTS,
} from "./AiObservabilityDocsPages";
import {
  DocsHeading,
  NAV_PAGES,
  parseDocsLink,
  readPage,
  scanMarkdown,
} from "./DocsContentSupport";
import { tables } from "./DocsPageShape";
import { withoutProductLevels } from "./DocsProductLevels";
import LlmObservabilityConnection from "Common/Models/DatabaseModels/LlmObservabilityConnection";
import {
  LlmConnectionCatalog,
  LlmConnectionDefinition,
  LlmConnectionField,
  LlmConnectionKind,
  getLlmConnectionDefinitionsOfKind,
} from "Common/Types/LlmObservability/LlmConnectionCatalog";
import LlmConnectionProvider from "Common/Types/LlmObservability/LlmConnectionProvider";
import {
  AllLlmProviderTokenTypes,
  LLM_CONNECTION_ID_ATTRIBUTE,
  LLM_CONNECTION_NAME_ATTRIBUTE,
  LLM_PROVIDER_API_KEY_ATTRIBUTE,
  LLM_PROVIDER_COST_ESTIMATED_ATTRIBUTE,
  LLM_PROVIDER_MODEL_ATTRIBUTE,
  LLM_PROVIDER_NAME_ATTRIBUTE,
  LLM_PROVIDER_PERSON_ATTRIBUTE,
  LLM_PROVIDER_PROJECT_ATTRIBUTE,
  LlmProviderUsageMetricNames,
} from "Common/Types/LlmObservability/LlmProviderUsageMetrics";
import Permission from "Common/Types/Permission";
import ProductKey from "Common/Types/Product/ProductKey";
import {
  LlmCompletionJsonAttributeKeys,
  LlmConversationIdAttributeKeys,
  LlmPromptJsonAttributeKeys,
  LlmUserIdBaseAttributeKeys,
} from "Common/Types/Telemetry/LlmConventions";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Connecting AI with no code: what the AI Provider Accounts and Company AI
 * Tools pages, and what the AI / LLM Observability, AI Gateways and AI
 * Coding Assistants pages say about it, held to the code that does it - the
 * connections' catalog (each provider's title, fields, credential, interval
 * and first read), the form that asks for them, the reads' schedule, the
 * metrics a provider account is kept as, the Usage and Budgets views of
 * them, and who may read a company AI tool's chats. The translations are
 * held to these English pages by AiToolingAndSecurityDocsTranslations and
 * AiObservabilityDocsTranslations.
 *
 * What the providers' own consoles call things (OpenAI's Admin keys,
 * Microsoft Graph's permissions, OpenRouter's Broadcast) is the vendors' and
 * is not in this repository; the catalog's hints name them, and the pages
 * are held to the hints.
 *
 * App tests read no React module, so the Dashboard's words are read from its
 * source files as text; Common's types are imported, and the server modules
 * that reach a database are read as text too.
 */

const REPO_DIR: string = path.resolve(__dirname, "../../../../..");
const DASHBOARD: string = "packages/App/FeatureSet/Dashboard/src";
const SERVER: string = "packages/Common/Server/Utils/LlmObservability";

const SOURCES: Record<string, string> = {
  connectPage: `${DASHBOARD}/Pages/Llm/Connect.tsx`,
  form: `${DASHBOARD}/Components/AI/Connect/LlmConnectionFormModal.tsx`,
  testPanel: `${DASHBOARD}/Components/AI/Connect/LlmConnectionTestPanel.tsx`,
  connectionsTable: `${DASHBOARD}/Components/AI/Connect/LlmConnectionsTable.tsx`,
  otherTools: `${DASHBOARD}/Components/AI/Connect/LlmOtherAiTools.tsx`,
  usagePage: `${DASHBOARD}/Pages/Llm/Usage.tsx`,
  providerUsageQuery: `${DASHBOARD}/Components/AI/LlmProviderUsageQuery.ts`,
  budgets: `${DASHBOARD}/Pages/Llm/Budgets.tsx`,
  pullRunner: `${SERVER}/LlmConnectionPullRunner.ts`,
  usageDays: `${SERVER}/LlmUsageDays.ts`,
  testResults: `${SERVER}/LlmConnectorTestResults.ts`,
  privacy: `${SERVER}/LlmConversationPrivacy.ts`,
  anthropic: `${SERVER}/Connectors/Anthropic/AnthropicConnector.ts`,
  claudeEnterprise: `${SERVER}/Connectors/ClaudeEnterprise/ClaudeEnterpriseConnector.ts`,
  copilot: `${SERVER}/Connectors/Microsoft365Copilot/Microsoft365CopilotConnector.ts`,
  azure: `${SERVER}/Connectors/AzureOpenAI/AzureOpenAIConnector.ts`,
  cursor: `${SERVER}/Connectors/Cursor/CursorConnector.ts`,
  cursorClient: `${SERVER}/Connectors/Cursor/CursorAdminClient.ts`,
  usageWriter: `${SERVER}/LlmProviderUsageWriter.ts`,
  connectionHealth: `${DASHBOARD}/Components/AI/Connect/LlmConnectionHealth.ts`,
  testWords: `${DASHBOARD}/Components/AI/Connect/LlmConnectionTestWords.ts`,
  setupCheckWords: `${DASHBOARD}/Components/AI/SetupCheck/LlmSetupCheckWords.ts`,
  providerUsage: `${DASHBOARD}/Components/AI/LlmProviderUsage.tsx`,
  connectionService:
    "packages/Common/Server/Services/LlmObservabilityConnectionService.ts",
};

const INLINE_CODE: RegExp = /`([^`]+)`/g;
const LINE_BREAK: RegExp = /\n/;
// A label written as a translation key: `label: translationKey("Model"),`.
const LABEL_KEY: RegExp = /label: translationKey\("([^"]+)"\)/g;
// A title written as a translation key: `title: translationKey("..."),`.
const TITLE_KEY: RegExp = /title: translationKey\("([^"]+)"\)/g;
// The prefix a secret field's description gives: "It starts with sk-admin-.".
const STARTS_WITH: RegExp = /It starts with (\S+?)\.(?:\s|$)/;

function source(name: string): string {
  return fs.readFileSync(path.join(REPO_DIR, SOURCES[name] as string), "utf8");
}

function englishPage(page: string): string {
  return readPage("en", page);
}

function allMatches(
  text: string,
  pattern: RegExp,
  group: number,
): Array<string> {
  return Array.from(text.matchAll(pattern)).map(
    (match: RegExpMatchArray): string => {
      return match[group] as string;
    },
  );
}

function codeSpans(text: string): Array<string> {
  return allMatches(text, INLINE_CODE, 1);
}

/*
 * A section of a page: from its heading to the next heading of the same
 * level or higher, without the heading line itself.
 */
function section(markdown: string, heading: string): string {
  const headings: Array<DocsHeading> = scanMarkdown(markdown).headings;
  const index: number = headings.findIndex((entry: DocsHeading): boolean => {
    return entry.text === heading;
  });

  expect({ heading, found: index >= 0 }).toEqual({ heading, found: true });

  const start: DocsHeading = headings[index] as DocsHeading;
  const next: DocsHeading | undefined = headings
    .slice(index + 1)
    .find((entry: DocsHeading): boolean => {
      return entry.level <= start.level;
    });
  const lines: Array<string> = markdown.split(LINE_BREAK);

  return lines
    .slice(start.line, next ? next.line - 1 : lines.length)
    .join("\n");
}

// The rows of a section's table (the first unless told), without the header.
function rowsOf(
  markdown: string,
  heading: string,
  which: number = 0,
): Array<Array<string>> {
  const found: Array<Array<Array<string>>> = tables(section(markdown, heading));

  expect(found.length).toBeGreaterThan(which);

  return (found[which] as Array<Array<string>>).slice(1);
}

function rowNamed(rows: Array<Array<string>>, name: string): Array<string> {
  const row: Array<string> | undefined = rows.find(
    (cells: Array<string>): boolean => {
      return cells[0] === name;
    },
  );

  expect({ name, found: row !== undefined }).toEqual({ name, found: true });

  return row as Array<string>;
}

// The page of the docs a connection's guide is on.
function guidePage(definition: LlmConnectionDefinition): string {
  return definition.kind === LlmConnectionKind.CompanyTool
    ? COMPANY_TOOLS
    : PROVIDER_ACCOUNTS;
}

// What each connection's credential needs, as the catalog's hint names it.
const CREDENTIAL_NEEDS: Record<LlmConnectionProvider, Array<string>> = {
  [LlmConnectionProvider.OpenAI]: ["Admin keys", "organization owners"],
  [LlmConnectionProvider.Anthropic]: ["Admin keys", "organization admins"],
  [LlmConnectionProvider.AzureOpenAI]: [
    "Microsoft Entra ID",
    "Monitoring Reader",
  ],
  [LlmConnectionProvider.AwsBedrock]: [
    "cloudwatch:GetMetricData",
    "cloudwatch:ListMetrics",
  ],
  [LlmConnectionProvider.GoogleVertexAI]: ["Monitoring Viewer", "JSON key"],
  [LlmConnectionProvider.Cursor]: [
    "Settings, Cursor Admin API Keys",
    "team admin",
    "Teams and Enterprise",
  ],
  [LlmConnectionProvider.ClaudeEnterprise]: [
    "primary owner",
    "Compliance API",
    "read:compliance_user_data",
  ],
  [LlmConnectionProvider.Microsoft365Copilot]: [
    "Microsoft Entra ID",
    "AiEnterpriseInteraction.Read.All",
    "User.Read.All",
    "admin consent",
  ],
};

// Where each page walks through connecting.
const CONNECT_SECTIONS: Record<string, string> = {
  [PROVIDER_ACCOUNTS]: "Connect an account",
  [COMPANY_TOOLS]: "Connect a tool",
};

describe("each connection's guide", () => {
  it.each(LlmConnectionCatalog)(
    "$provider links to a heading of a page in the nav, titled as its tile",
    (definition: LlmConnectionDefinition) => {
      const link: { page: string; anchor: string | null } | null =
        parseDocsLink(definition.docsPath);

      expect(link).not.toBeNull();
      expect(link!.page).toBe(guidePage(definition));
      expect(NAV_PAGES).toContain(link!.page);

      const heading: DocsHeading | undefined = scanMarkdown(
        englishPage(link!.page),
      ).headings.find((entry: DocsHeading): boolean => {
        return entry.slug === link!.anchor;
      });

      expect(heading).toEqual(
        expect.objectContaining({ level: 2, text: definition.title }),
      );
    },
  );

  it.each(LlmConnectionCatalog)(
    "$provider names every field its form asks for, as the form labels it",
    (definition: LlmConnectionDefinition) => {
      const guide: string = section(
        englishPage(guidePage(definition)),
        definition.title,
      );
      const fields: Array<LlmConnectionField> = [
        ...definition.configFields,
        ...definition.secretFields,
      ];

      for (const field of fields) {
        expect({ field: field.key, named: guide }).toEqual({
          field: field.key,
          named: expect.stringContaining(`**${field.title}**`),
        });
      }

      // A setting most people leave alone is folded, and the guide says where.
      if (
        fields.some((field: LlmConnectionField): boolean => {
          return Boolean(field.isAdvanced);
        })
      ) {
        expect(guide).toContain("under **More fields**");
      }
    },
  );

  it.each(LlmConnectionCatalog)(
    "$provider gives the credential's prefix its field's description gives",
    (definition: LlmConnectionDefinition) => {
      const guide: string = section(
        englishPage(guidePage(definition)),
        definition.title,
      );

      for (const field of definition.secretFields) {
        const prefix: RegExpMatchArray | null =
          field.description.match(STARTS_WITH);

        if (prefix) {
          expect(codeSpans(guide)).toContain(prefix[1]);
        }
      }
    },
  );

  it.each(LlmConnectionCatalog)(
    "$provider says what the credential needs, as the form's hint does",
    (definition: LlmConnectionDefinition) => {
      const guide: string = section(
        englishPage(guidePage(definition)),
        definition.title,
      );

      for (const need of CREDENTIAL_NEEDS[definition.provider]) {
        expect({ need, hint: definition.hint }).toEqual({
          need,
          hint: expect.stringContaining(need),
        });
        expect({ need, guide }).toEqual({
          need,
          guide: expect.stringContaining(need),
        });
      }
    },
  );

  it("has a guide for every provider the catalog knows, and no other", () => {
    expect(Object.keys(CREDENTIAL_NEEDS).sort()).toEqual(
      LlmConnectionCatalog.map(
        (definition: LlmConnectionDefinition): string => {
          return definition.provider;
        },
      ).sort(),
    );
  });
});

describe("the AI Provider Accounts page", () => {
  const page: string = englishPage(PROVIDER_ACCOUNTS);
  const accounts: Array<LlmConnectionDefinition> =
    getLlmConnectionDefinitionsOfKind(LlmConnectionKind.ProviderAccount);

  it("lists the providers in the order the tiles show them, with the cost each reports or OneUptime estimates", () => {
    const rows: Array<Array<string>> = rowsOf(page, "What each provider gives");

    expect(
      rows.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual(
      accounts.map((definition: LlmConnectionDefinition): string => {
        return definition.title;
      }),
    );

    for (const definition of accounts) {
      const cost: string = rowNamed(rows, definition.title)[1] as string;

      expect({ provider: definition.provider, cost }).toEqual({
        provider: definition.provider,
        cost: definition.costIsEstimated
          ? "Estimated from tokens"
          : expect.stringMatching(/ reports$/),
      });
    }
  });

  it("says every account is read every 15 minutes but a Cursor team, read every hour, and the first read goes back 30 days", () => {
    const rows: Array<Array<string>> = rowsOf(page, "How reads are scheduled");

    for (const definition of accounts) {
      expect({
        provider: definition.provider,
        interval: definition.pullIntervalInMinutes,
        backfill: definition.backfillDays,
      }).toEqual({
        provider: definition.provider,
        interval:
          definition.provider === LlmConnectionProvider.Cursor ? 60 : 15,
        backfill: 30,
      });
    }

    expect(page).toContain("OneUptime reads its usage every 15 minutes");
    expect(page).toContain(
      "A Cursor team connects the same way, with its Admin API key, and is read every hour.",
    );
    expect(page).toContain("brings in the last 30 days");
    expect(rowNamed(rows, "The first")[1]).toBe(
      "Within a minute of connecting, back 30 days",
    );
    expect(rowNamed(rows, "The next ones")[1]).toBe("Every 15 minutes");
    expect(rowNamed(rows, "A Cursor team's next ones")[1]).toBe("Every hour");
    // The list of connections says so above its rows.
    expect(source("connectionsTable")).toContain(
      '"Read every 15 minutes, Cursor every hour. Usage and cost arrive in Usage, under Provider accounts, and a budget can count them."',
    );
  });

  it("reads the last days again on every read, as many as the reads reopen", () => {
    expect(source("usageDays")).toContain(
      "export const LLM_USAGE_REOPEN_DAYS: number = 3;",
    );
    expect(page).toContain("and the last 3 days again, today included");
  });

  it("tries a failed read again when the pull runner does", () => {
    const runner: string = source("pullRunner");
    const rows: Array<Array<string>> = rowsOf(page, "How reads are scheduled");

    expect(runner).toContain(
      "const RETRY_AFTER_REFUSED_CREDENTIAL_MS: number = 60 * 60 * 1000;",
    );
    expect(runner).toContain(
      "const RETRY_AFTER_FAILURE_MS: number = 15 * 60 * 1000;",
    );
    expect(rowNamed(rows, "After a key or permission is refused")[1]).toBe(
      "60 minutes later",
    );
    expect(rowNamed(rows, "After any other failure")[1]).toBe(
      "15 minutes later",
    );
  });

  it("tests the last 7 days and keeps nothing, as the test does", () => {
    expect(source("testResults")).toContain(
      "export const LLM_CONNECTION_TEST_DAYS: number = 7;",
    );
    expect(source("testPanel")).toContain(
      '"Reads the last 7 days of usage. Nothing is kept until you connect."',
    );
    expect(page).toContain(
      "OneUptime reads the last 7 days of usage and shows what it found",
    );
    expect(page).toContain("Nothing is kept until you connect.");
  });

  it("says Anthropic counts no requests, as its connector does", () => {
    expect(source("anthropic")).toContain(
      "The usage report counts no requests",
    );
    expect(page).toContain(
      "Every provider but Anthropic counts requests too: Anthropic's usage report has none.",
    );
  });

  it("names the three metrics, their token types and the attributes each point carries", () => {
    const rows: Array<Array<string>> = rowsOf(page, "Budgets and alerts");
    const budgets: string = section(page, "Budgets and alerts");

    expect(
      rows.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual(
      LlmProviderUsageMetricNames.map((name: string): string => {
        return `\`${name}\``;
      }),
    );

    expect(
      codeSpans(rowNamed(rows, "`oneuptime.llm.provider.tokens`")[1] as string),
    ).toEqual(["gen_ai.token.type", ...AllLlmProviderTokenTypes]);

    for (const attribute of [
      LLM_CONNECTION_ID_ATTRIBUTE,
      LLM_CONNECTION_NAME_ATTRIBUTE,
      LLM_PROVIDER_NAME_ATTRIBUTE,
      LLM_PROVIDER_MODEL_ATTRIBUTE,
      LLM_PROVIDER_PERSON_ATTRIBUTE,
      LLM_PROVIDER_PROJECT_ATTRIBUTE,
      LLM_PROVIDER_API_KEY_ATTRIBUTE,
      LLM_PROVIDER_COST_ESTIMATED_ATTRIBUTE,
    ]) {
      expect(codeSpans(budgets)).toContain(attribute);
    }
  });

  it("ranks the usage by the groupings Usage's Provider accounts offers", () => {
    const labels: Array<string> = allMatches(
      source("providerUsageQuery"),
      LABEL_KEY,
      1,
    );
    const usage: string = section(page, "See the usage");

    expect(labels).toEqual([
      "Model",
      "Person",
      "Provider",
      "Project or resource",
      "API key",
      "Connection",
    ]);

    for (const label of labels) {
      expect(usage).toContain(`**${label}**`);
    }

    expect(source("usagePage")).toContain(
      'label: translationKey("Provider accounts")',
    );
    expect(usage).toContain("Open **Usage** and pick **Provider accounts**.");
  });

  it("budgets the bill with the Budgets form's own field and option", () => {
    const budgets: string = source("budgets");

    expect(budgets).toContain('title: "Count spend from",');
    expect(budgets).toContain('title: "Provider accounts",');
    expect(budgets).toContain('title: "Your AI calls",');
    expect(page).toContain("set **Count spend from** to **Provider accounts**");
  });

  it("lists a connection's actions as the list draws them", () => {
    const table: string = source("connectionsTable");

    for (const action of [
      "Read now",
      "Test",
      "Turn off",
      "Edit",
      "View error",
    ]) {
      expect(table).toContain(`title: "${action}",`);
      expect(page).toContain(`**${action}**`);
    }

    for (const column of ["Status", "Last read"]) {
      expect(table).toContain(`title: "${column}",`);
      expect(page).toContain(`**${column}**`);
    }
  });
});

/*
 * #5776: an account that read nothing said "No usage yet" whatever its
 * reads had covered, and an Azure connection that could see no resource
 * looked like a quiet account. The page now says what a working account's
 * status names, and what to do when it reads no usage or the views stay
 * empty. Since #12551 an Azure connection that can see no resource is not
 * working at all (see the next suite).
 */
describe("the AI Provider Accounts page: an account that reads no usage", () => {
  const page: string = englishPage(PROVIDER_ACCOUNTS);

  it("says what a working account's status names", () => {
    const health: string = source("connectionHealth");

    expect(health).toContain('"Last used {{date}}"');
    expect(health).toContain('"No usage since {{date}}"');
    expect(health).toContain('"No Azure OpenAI or Foundry resource found"');
    // Kept on each read's result by the pull runner.
    expect(source("pullRunner")).toContain("newestUsageDay");
    expect(source("pullRunner")).toContain("readSince");
    expect(page).toContain(
      "A working account's status names the last day it had usage or, when its reads found none, the first day they read.",
    );
  });

  it("says what OpenAI's reports leave out, and the Azure role a resource needs, as the setup check does", () => {
    expect(source("setupCheckWords")).toContain(
      "Azure OpenAI and ChatGPT use are not in it.",
    );
    expect(source("azure")).toContain(
      "Give the app registration the Monitoring Reader role on the subscription, or on the resource groups, that hold them.",
    );
    expect(page).toContain(
      ":::details The account works, but its status says no usage",
    );
    expect(page).toContain(
      "OpenAI's reports count the API calls made with that organization's keys, not Azure OpenAI or ChatGPT.",
    );
    expect(page).toContain(
      "An Azure connection reads only the resources its app can see: give the app Monitoring Reader where they are.",
    );
  });

  it("says accounts bring no calls or conversations, and links to what is arriving", () => {
    const llm: Array<string> = scanMarkdown(englishPage(LLM)).headings.map(
      (heading: DocsHeading): string => {
        return heading.text;
      },
    );

    expect(llm).toContain("Check what is arriving");
    expect(page).toContain(
      ":::details Accounts are connected, but Conversations and Calls are empty",
    );
    expect(page).toContain(
      "[Check what is arriving](/docs/telemetry/ai-llm-observability#check-what-is-arriving)",
    );
  });
});

/*
 * #12551: an Azure subscription whose resources the app registration may
 * not read was a working account with no usage, and its reads moved on past
 * days nobody read; a failed read forgot what the reads had covered; Usage
 * showed what the accounts that could be read used as if it were all; and
 * an account given another key or subscription went on from the old one's
 * last day. The page says what each does now, held to the code that does it.
 */
describe("the AI Provider Accounts page: an account that could not be read", () => {
  const page: string = englishPage(PROVIDER_ACCOUNTS);
  const AZURE_HEADLINE: string =
    "Azure accepted the app registration, but it may not read the subscription's Azure OpenAI or Foundry resources";

  it("says an Azure connection that can read no resource is Not working, with the role to give, as the connector and the Dashboard say", () => {
    const azure: string = source("azure");

    expect(azure).toContain(
      "The app registration can see no Azure OpenAI or Foundry resource in subscription",
    );
    expect(azure).toContain("kind: LlmConnectionFailureKind.Permission,");
    expect(source("connectionHealth")).toContain(
      'label: translationKey("Not working"),',
    );
    expect(page).toContain(
      "An Azure connection whose app can read no Azure OpenAI or Foundry resource is **Not working**, and says which role to give.",
    );
  });

  it("has a troubleshooting entry under the words the Dashboard shows, with the role and where it goes", () => {
    const words: string = source("testWords");

    expect(words).toContain(`"${AZURE_HEADLINE}."`);
    expect(words).toContain(
      '"Give the app registration the Monitoring Reader role on the subscription, or on the resource groups, that hold them. Then test again."',
    );
    expect(page).toContain(`:::details ${AZURE_HEADLINE}\n`);
    expect(page).toContain(
      "Give it the Monitoring Reader role on the subscription, or on the resource groups, that hold them, then click **Read now**: the read brings in the days it missed.",
    );
    // A missing role is tried again an hour later, as the schedule says.
    expect(
      rowNamed(
        rowsOf(page, "How reads are scheduled"),
        "After a key or permission is refused",
      )[1],
    ).toBe("60 minutes later");
  });

  it("says another account's settings start its reads over, back 30 days, as the connection service does", () => {
    const service: string = source("connectionService");

    for (const column of [
      "pullState",
      "lastPullResult",
      "lastPulledAt",
      "lastSuccessfulPullAt",
    ]) {
      expect(service).toContain(`incoming["${column}"] = null;`);
    }

    for (const definition of getLlmConnectionDefinitionsOfKind(
      LlmConnectionKind.ProviderAccount,
    )) {
      expect({
        provider: definition.provider,
        backfill: definition.backfillDays,
      }).toEqual({ provider: definition.provider, backfill: 30 });
    }

    expect(page).toContain(
      "Changing an account's settings or credentials starts its reads over, back 30 days.",
    );
    expect(
      rowNamed(
        rowsOf(page, "How reads are scheduled"),
        "After its settings or credentials change",
      )[1],
    ).toBe("Within a minute, back 30 days");
  });

  it("says Usage names an account it could not read, with the way to Connect, as the view does", () => {
    const view: string = source("providerUsage");

    expect(view).toContain(
      'other: "{{names}} could not be read, so their usage may be missing here.",',
    );
    expect(view).toContain('translationKey("Open Connect")');
    expect(page).toContain(
      "An account whose last read failed is named above the figures, because what it used since may be missing from them. **Open Connect** shows why, and what to do.",
    );
  });
});

/*
 * #5547: a Cursor team, connected with its Admin API key and read by the
 * hour. The Cursor section, the schedule and the troubleshooting are held
 * to the connector, its Admin API client, the pull runner, the writer and
 * the words the Dashboard draws.
 */
describe("the AI Provider Accounts page: a Cursor team", () => {
  const page: string = englishPage(PROVIDER_ACCOUNTS);
  const cursor: string = section(page, "Cursor");

  it("reads by the hour, the last hours again, and a day again once it is over, as the connector does", () => {
    const connector: string = source("cursor");

    expect(connector).toContain(
      "export const CURSOR_REREAD_HOURS: number = 3;",
    );
    expect(connector).toContain(
      "export const CURSOR_SETTLE_AFTER_HOURS: number = 6;",
    );
    expect(connector).toContain(
      "export const CURSOR_MAX_PIECE_HOURS: number = 24;",
    );
    expect(cursor).toContain(
      "so OneUptime reads a Cursor team every hour and keeps its usage by the hour",
    );
    expect(cursor).toContain(
      "the 3 hours before them again, because Cursor adds requests late",
    );
    expect(cursor).toContain(
      "reads a day again in full once 6 hours of the next have passed",
    );
    expect(cursor).toContain(
      "The first read goes back 30 days, newest first, a day at a time",
    );
  });

  it("goes on a minute after a read that stopped part way, and waits an hour after a failure, as the pull runner does", () => {
    const runner: string = source("pullRunner");
    const rows: Array<Array<string>> = rowsOf(page, "How reads are scheduled");

    expect(runner).toContain("const CONTINUE_AFTER_MS: number = 60 * 1000;");
    expect(runner).toContain(": Math.max(interval, RETRY_AFTER_FAILURE_MS);");
    expect(rowNamed(rows, "A Cursor read that stopped part way")[1]).toBe(
      "A minute later",
    );
    expect(rowNamed(rows, "A Cursor team's, after any failure")[1]).toBe(
      "60 minutes later",
    );
  });

  it("names the rate limits of Cursor's Admin API, and the one wait a read takes", () => {
    const client: string = source("cursorClient");

    expect(client).toContain(
      "60 usage-event requests a minute per team and 20 a\n * minute for the other endpoints",
    );
    expect(client).toContain(
      "export const CURSOR_RATE_LIMIT_WAIT_MS: number = 60 * 1000;",
    );
    expect(page).toContain(
      "Cursor's Admin API takes 20 requests a minute from a team, 60 for usage events, shared with every tool that reads it. OneUptime waits a minute once and goes on.",
    );
  });

  it("says what the test and the list show of a team, as the Dashboard draws them", () => {
    expect(source("testWords")).toContain(
      'add("members", translationKey("Members")',
    );
    expect(source("testWords")).toContain(
      'add("people", translationKey("People")',
    );
    expect(source("connectionHealth")).toContain(
      '"Still reading earlier usage"',
    );
    expect(cursor).toContain(
      "The test also shows the team's **Members**, and as **People** how many of them used Cursor.",
    );
    expect(cursor).toContain(
      "its line says **Still reading earlier usage** until they are done",
    );
  });

  it("answers the test's permission failure with the Dashboard's own words", () => {
    expect(source("testWords")).toContain(
      '"Cursor accepted the key, but it may not read the team\'s usage."',
    );
    expect(page).toContain(
      ":::details Cursor accepted the key, but it may not read the team's usage",
    );
  });

  it("stamps a Cursor team's points at the start of their UTC hour, as the writer does", () => {
    expect(source("usageWriter")).toContain("toStartOfHour(time, 'UTC')");
    expect(page).toContain(
      "A Cursor team's points hold an hour's usage each, stamped at the start of its UTC hour.",
    );
  });

  it("points to the other way in, and keeps the two apart as the setup check says", () => {
    expect(source("setupCheckWords")).toContain(
      "never added together, and a budget counts one of them.",
    );
    expect(cursor).toContain("[Cursor](/docs/telemetry/cursor)");
    expect(cursor).toContain(
      "this account shows under **Provider accounts**, the export under **Your AI calls**, never added together, and a budget counts one of them.",
    );
  });

  it("says the key can change team settings, and that OneUptime only reads with it", () => {
    expect(page).toContain(
      "Cursor's Admin API key is the exception: it can also change some team settings, such as spend limits, and OneUptime only reads with it.",
    );
  });
});

describe("the Cursor page", () => {
  const page: string = englishPage(CURSOR);

  it("sets the two ways in side by side, and links to the account's guide", () => {
    const rows: Array<Array<string>> = rowsOf(page, "Two ways in");

    expect(
      rows.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual([
      "Cursor plan",
      "Set up",
      "What arrives",
      "From when",
      "Shows in **Usage** under",
    ]);
    expect(rowNamed(rows, "Shows in **Usage** under").slice(1)).toEqual([
      "**Provider accounts**",
      "**Your AI calls**",
    ]);
    expect(section(page, "Two ways in")).toContain(
      "[AI Provider Accounts](/docs/telemetry/ai-provider-accounts#cursor)",
    );
    expect(page).toContain("Both bring usage and cost, not conversations.");
  });

  it("no longer says OneUptime does not call Cursor's Admin API, or that it is Enterprise-only", () => {
    expect(page).not.toContain("which OneUptime does not call");
    expect(page).not.toContain("It is Enterprise-only");
  });
});

describe("connecting, on both pages", () => {
  it("walks through the form's own steps and its Connect button", () => {
    const form: string = source("form");

    for (const step of ["Credentials", "Privacy", "Test"]) {
      expect(form).toContain(`title: "${step}" }`);
    }

    /*
     * No step only reads aloud: where a credential comes from is said on
     * Credentials, above the field it goes in.
     */
    expect(form).not.toContain('title: "Set up" }');

    expect(form).toContain(
      'submitButtonText={isEditing ? "Save changes" : "Connect"}',
    );

    for (const [page, heading] of Object.entries(CONNECT_SECTIONS)) {
      const steps: string = section(englishPage(page), heading);

      expect(steps).toContain("**Products → AI / LLM → Connect**");
      expect(steps).toContain("On **Credentials**");
      expect(steps).toContain("On **Test**, click **Test connection**.");
      expect(steps).toContain("Click **Connect**.");
    }

    expect(section(englishPage(COMPANY_TOOLS), "Connect a tool")).toContain(
      "On **Privacy**",
    );
    expect(
      section(englishPage(PROVIDER_ACCOUNTS), "Connect an account"),
    ).not.toContain("**Set up**");
  });

  it("opens each kind under the tiles' own card titles", () => {
    const connect: string = source("connectPage");

    expect(connect).toContain('title="Your AI provider accounts"');
    expect(connect).toContain(`title="Your company's AI tools"`);
    expect(englishPage(PROVIDER_ACCOUNTS)).toContain(
      "Under **Your AI provider accounts**, click the provider's tile.",
    );
    expect(englishPage(COMPANY_TOOLS)).toContain(
      "Under **Your company's AI tools**, click the tool's tile.",
    );
  });

  it("says only project owners and admins connect, as the connection's permissions say", () => {
    const connection: LlmObservabilityConnection =
      new LlmObservabilityConnection();

    for (const permissions of [
      connection.getCreatePermissions(),
      connection.getUpdatePermissions(),
      connection.getDeletePermissions(),
    ]) {
      /*
       * The AI / LLM product's Admin level (#10289) connects, changes and
       * removes them too, as Project Admin does: the permissions page
       * describes a product's levels once for every product, its
       * connections and credentials included, as the other pages leave
       * them to it.
       */
      expect(permissions).toContain(Permission.LlmObservabilityAdmin);
      expect(
        withoutProductLevels({
          permissions: permissions,
          product: ProductKey.Llm,
        }).sort(),
      ).toEqual([Permission.ProjectOwner, Permission.ProjectAdmin].sort());
    }

    for (const page of [PROVIDER_ACCOUNTS, COMPANY_TOOLS]) {
      expect(section(englishPage(page), "Before you begin")).toContain(
        "The Project Owner or Project Admin role. Only they can connect, change or remove",
      );
    }
  });
});

describe("the Company AI Tools page", () => {
  const page: string = englishPage(COMPANY_TOOLS);
  const tools: Array<LlmConnectionDefinition> =
    getLlmConnectionDefinitionsOfKind(LlmConnectionKind.CompanyTool);

  it("says every tool is read every 15 minutes, and the first read goes back 7 days", () => {
    for (const definition of tools) {
      expect(definition.pullIntervalInMinutes).toBe(15);
      expect(definition.backfillDays).toBe(7);
    }

    expect(page).toContain("into **Conversations** every 15 minutes");
    expect(page).toContain("brings in the last 7 days");
  });

  it("counts the chats of the last 7 days in a test, and reads none of them", () => {
    expect(source("testPanel")).toContain(
      '"Counts the chats of the last 7 days. Nothing anyone wrote is read, shown or kept."',
    );
    expect(page).toContain(
      "OneUptime counts the chats of the last 7 days: nothing anyone wrote is read, shown or kept.",
    );
  });

  it("brings in a question with no answer after an hour, as both tools do, with no tokens and no cost", () => {
    for (const tool of ["claudeEnterprise", "copilot"]) {
      expect(source(tool)).toContain(
        "const UNANSWERED_AFTER_IN_MS: number = 60 * 60 * 1000;",
      );
      expect(source(tool)).toContain("carry no tokens");
    }

    expect(page).toContain(
      "A question with no answer for an hour arrives on its own",
    );
    expect(page).toContain("these calls carry no tokens and no cost");
  });

  it("sets who can read with the form's own setting, options and default", () => {
    const form: string = source("form");
    const rows: Array<Array<string>> = rowsOf(page, "Privacy");
    const readers: Array<string> = rowNamed(
      rows,
      "**Who can read conversations**",
    );
    const keep: Array<string> = rowNamed(rows, "**Keep what was written**");

    expect(form).toContain('title: "Who can read conversations",');
    expect(form).toContain("defaultValue: LlmConversationReaders.Admins,");
    // Two answers in view, as radio buttons.
    expect(form).toContain('title: "Project Owners and Project Admins",');
    expect(form).toContain('title: "Everyone who can read AI calls",');
    expect(readers[1]).toContain(
      "**Project Owners and Project Admins**, the default: nobody else in the project sees these conversations",
    );
    expect(readers[1]).toContain("**Everyone who can read AI calls**");

    expect(form).toContain('title: "Keep what was written",');
    expect(form).toContain('initialValues["storeConversationText"] = true;');
    expect(keep[1]).toContain("On, the default");
  });

  it("applies a change of readers within a minute, as the privacy cache allows", () => {
    expect(source("privacy")).toContain(
      "const CACHE_TTL_MS: number = 30 * 1000;",
    );
    expect(page).toContain("A change to who can read applies within a minute.");
  });

  it("has a section for every other AI tool the Connect tab names", () => {
    const titles: Array<string> = allMatches(
      source("otherTools"),
      TITLE_KEY,
      1,
    );
    const others: Array<string> = scanMarkdown(
      section(page, "Other AI tools"),
    ).headings.map((heading: DocsHeading): string => {
      return heading.text;
    });

    expect(titles.length).toBeGreaterThan(0);
    expect(others).toEqual(titles);
  });

  it("tells the reader to tell their people first, before anything else", () => {
    // The sections, the page's title aside.
    const sections: Array<string> = scanMarkdown(page)
      .headings.filter((heading: DocsHeading): boolean => {
        return heading.level === 2;
      })
      .map((heading: DocsHeading): string => {
        return heading.text;
      });

    expect(sections[0]).toBe("Tell your people first");
    expect(section(page, "Tell your people first")).toContain("> [!IMPORTANT]");
  });
});

describe("the other AI pages", () => {
  it("AI / LLM Observability shows the provider accounts beside the calls, and never adds them", () => {
    const page: string = englishPage(LLM);

    expect(source("usagePage")).toContain(
      'label: translationKey("Your AI calls")',
    );
    expect(page).toContain(
      "These are **Your AI calls**. Pick **Provider accounts** instead",
    );
    expect(page).toContain("The two are never added together.");
    expect(page).toContain(
      "A budget whose **Count spend from** is **Provider accounts** counts what your connected accounts were billed instead",
    );
    expect(page).toContain(
      "The conversations of a company AI tool are the exception: only Project Owners and Project Admins can read them",
    );
  });

  it("AI Gateways reads OpenRouter's user and session as the person and the conversation", () => {
    const openRouter: string = section(englishPage(AI_GATEWAYS), "OpenRouter");

    expect(LlmUserIdBaseAttributeKeys[0]).toBe("user.id");
    expect(LlmConversationIdAttributeKeys).toContain("session.id");
    expect(LlmPromptJsonAttributeKeys).toContain("gen_ai.prompt");
    expect(LlmCompletionJsonAttributeKeys).toContain("gen_ai.completion");
    expect(openRouter).toContain(
      "A request's `user` arrives as `user.id`, which OneUptime reads as the person who made the call",
    );
    expect(openRouter).toContain(
      "its `session_id` as `session.id`, which groups calls into a conversation",
    );
    expect(openRouter).toContain("as `gen_ai.prompt` and `gen_ai.completion`");
    expect(openRouter).toContain("`https://oneuptime.com/otlp/v1/traces`");
  });

  it("AI Coding Assistants no longer says OneUptime reads no provider's usage", () => {
    const page: string = englishPage("telemetry/ai-coding-assistants");

    expect(page).not.toContain(
      "does not poll any vendor's admin or billing API",
    );
    expect(page).not.toContain("OpenAI's usage and costs endpoints");
    expect(page).toContain(
      "[AI Provider Accounts](/docs/telemetry/ai-provider-accounts)",
    );
  });

  it("AI Coding Assistants reads Cursor's Admin API now, and says where", () => {
    const page: string = englishPage(ASSISTANTS);

    expect(page).not.toContain("but not Cursor's Admin API");
    expect(page).toContain("**No coding-tool admin connector but Cursor's.**");
    expect(page).toContain(
      "connect its Admin API key as a [provider account](/docs/telemetry/ai-provider-accounts#cursor)",
    );
  });

  it("AI / LLM Observability and Company AI Tools list Cursor among the provider accounts", () => {
    const llm: string = englishPage(LLM);

    expect(llm).toContain(
      "What each OpenAI, Anthropic, Azure, Bedrock, Vertex AI or Cursor account used and cost, by day or by hour",
    );
    expect(llm).toContain(
      "your connected OpenAI, Anthropic, Azure, Bedrock, Vertex AI and Cursor accounts were billed",
    );
    expect(llm).toContain(
      "Usage and cost of your OpenAI, Anthropic, Azure, Bedrock, Vertex AI and Cursor accounts, with no code.",
    );
    expect(englishPage(COMPANY_TOOLS)).toContain(
      "Usage and cost of your OpenAI, Anthropic, Azure, Bedrock, Vertex AI and Cursor accounts.",
    );
  });
});
