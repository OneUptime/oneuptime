import {
  LlmConnectionDefinition,
  LlmConnectionKind,
} from "Common/Types/LlmObservability/LlmConnectionCatalog";
import LlmConnectionProvider from "Common/Types/LlmObservability/LlmConnectionProvider";
import {
  LlmConnectionFailureKind,
  LlmConnectionTestCounts,
  LlmConnectionTestResult,
} from "Common/Types/LlmObservability/LlmConnectionTest";
import {
  formatReaderCount,
  formatReaderFigure,
} from "Common/Types/DateLanguage";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import { formatLlmCost } from "../../LlmConversations/LlmConversationFormat";

/*
 * What a connection test says, in the dashboard's own words: a headline
 * from the status and the failure kind, what to do about a failure, and
 * what the test found as labelled figures. The provider's own message is
 * kept apart, as the details of a failure - it is English, and it is the
 * provider's, not ours.
 *
 * Every string here is an English translation key; the panel translates
 * them when it draws them.
 */

export interface LlmConnectionTestWords {
  headline: string;
  // What to do next; absent when there is nothing to do.
  advice?: string | undefined;
  // The provider's or the server's own words, for a failure.
  details?: string | undefined;
}

export interface LlmConnectionTestFigure {
  key: string;
  label: string;
  value: string;
}

const FAILURE_WORDS: Record<
  LlmConnectionFailureKind,
  { headline: string; advice: string }
> = {
  [LlmConnectionFailureKind.Authentication]: {
    headline: translationKey("The key or secret was not accepted."),
    advice: translationKey(
      "Check that you copied all of it, that it has not been revoked, and that it is the kind this connection asks for.",
    ),
  },
  [LlmConnectionFailureKind.Permission]: {
    headline: translationKey(
      "The credential works, but it may not read what this connection needs.",
    ),
    advice: translationKey(
      "Give it the role or scope the setup guide names, then test again.",
    ),
  },
  [LlmConnectionFailureKind.RateLimited]: {
    headline: translationKey("The provider asked OneUptime to slow down."),
    advice: translationKey(
      "Nothing is wrong with the settings. Test again in a minute.",
    ),
  },
  [LlmConnectionFailureKind.Unavailable]: {
    headline: translationKey("The provider could not be reached."),
    advice: translationKey(
      "Test again in a few minutes. If it keeps failing, check that your OneUptime server can reach the provider.",
    ),
  },
  [LlmConnectionFailureKind.Settings]: {
    headline: translationKey("A setting is not right."),
    advice: translationKey("Fix the setting named below, then test again."),
  },
  [LlmConnectionFailureKind.Other]: {
    headline: translationKey("The provider refused the test."),
    advice: translationKey(
      "Its answer is below. Check the settings, then test again.",
    ),
  },
};

/*
 * Cursor's own words for a key that works but may not read the team: what
 * it refuses is a personal key, or a team whose plan has no Admin API -
 * a role or scope, as the general words have it, would send people looking
 * for a setting Cursor does not have.
 */
const CURSOR_PERMISSION_WORDS: { headline: string; advice: string } = {
  headline: translationKey(
    "Cursor accepted the key, but it may not read the team's usage.",
  ),
  advice: translationKey(
    "Use an Admin API key of a Teams or Enterprise team: a team admin creates it in the Cursor dashboard, under Settings, Cursor Admin API Keys. Then test again.",
  ),
};

/*
 * Azure's own words for an app registration that signs in but may read no
 * Azure OpenAI or Foundry resource: Azure refuses it where its role is
 * missing altogether, and lists no resource where its role is on scopes
 * that hold none (AzureOpenAIConnector) - both a read with nothing to read,
 * mended by the same role in the right place. "A role or scope", as the
 * general words have it, does not say which role, or where.
 */
const AZURE_PERMISSION_WORDS: { headline: string; advice: string } = {
  headline: translationKey(
    "Azure accepted the app registration, but it may not read the subscription's Azure OpenAI or Foundry resources.",
  ),
  advice: translationKey(
    "Give the app registration the Monitoring Reader role on the subscription, or on the resource groups, that hold them. Then test again.",
  ),
};

/*
 * A busy Cursor team's test counts its week of requests instead of reading
 * them all (CursorConnector), so it has requests and members and no cost,
 * tokens or people: said, so the missing figures are not taken for a team
 * that spent nothing.
 */
export const CURSOR_COUNTED_ONLY_ADVICE: string = translationKey(
  "A busy team's test counts its requests only. Cost, tokens and people arrive with the first read.",
);

/*
 * Cursor's words for a key that reads nothing: a Cursor key belongs to a
 * team, not to an organization.
 */
export const CURSOR_NO_USAGE_ADVICE: string = translationKey(
  "Usage shows up as soon as there is some. If your team uses Cursor, check that the key belongs to the right team.",
);

function isCountedOnly(data: {
  result: LlmConnectionTestResult;
  definition: LlmConnectionDefinition;
}): boolean {
  const counts: LlmConnectionTestCounts | undefined = data.result.counts;

  // A test that read the events has tokens and cost, even when they are 0.
  return (
    data.definition.provider === LlmConnectionProvider.Cursor &&
    counts !== undefined &&
    (counts.requests || 0) > 0 &&
    counts.costUsd === undefined &&
    counts.inputTokens === undefined &&
    counts.outputTokens === undefined
  );
}

export function getLlmConnectionTestWords(data: {
  result: LlmConnectionTestResult;
  definition: LlmConnectionDefinition;
}): LlmConnectionTestWords {
  const isTool: boolean =
    data.definition.kind === LlmConnectionKind.CompanyTool;
  const isCursor: boolean =
    data.definition.provider === LlmConnectionProvider.Cursor;

  /*
   * "It works", never "Connected": a test in the form runs before anything
   * is saved, and the connection is made only by the Connect button.
   */
  if (data.result.status === "pass") {
    return {
      headline: isTool
        ? translationKey("It works. Here is what the first read will bring in.")
        : translationKey(
            "It works. Here is what the account used in the last 7 days.",
          ),
      ...(isCountedOnly(data) ? { advice: CURSOR_COUNTED_ONLY_ADVICE } : {}),
    };
  }

  if (data.result.status === "warn") {
    return {
      headline: isTool
        ? translationKey("It works, but nobody has used it in the last 7 days.")
        : translationKey(
            "It works, but the account has no usage in the last 7 days.",
          ),
      advice: isTool
        ? translationKey(
            "Conversations show up as soon as people use it. If they do use it, check that the credential belongs to the right organization or tenant.",
          )
        : isCursor
          ? CURSOR_NO_USAGE_ADVICE
          : translationKey(
              "Usage shows up as soon as there is some. If the account is in use, check that the key belongs to the right organization.",
            ),
    };
  }

  const isPermission: boolean =
    data.result.failureKind === LlmConnectionFailureKind.Permission;

  const words: { headline: string; advice: string } =
    isCursor && isPermission
      ? CURSOR_PERMISSION_WORDS
      : data.definition.provider === LlmConnectionProvider.AzureOpenAI &&
          isPermission
        ? AZURE_PERMISSION_WORDS
        : FAILURE_WORDS[
            data.result.failureKind || LlmConnectionFailureKind.Other
          ] || FAILURE_WORDS[LlmConnectionFailureKind.Other];

  return {
    headline: words.headline,
    advice: words.advice,
    details: data.result.message || undefined,
  };
}

/*
 * Why a saved connection's last read failed, in the words a test uses for
 * the same failure: what went wrong and what to do. Only a failure of a
 * known kind has words of its own - anything else ("the provider refused
 * the test") is left to the provider's answer, shown on its own.
 */
export function getLlmConnectionReadFailureWords(data: {
  definition: LlmConnectionDefinition | undefined;
  lastPullResult: JSONObject | undefined;
}): LlmConnectionTestWords | undefined {
  const failureKind: JSONValue | undefined =
    data.lastPullResult?.["failureKind"];

  if (
    !data.definition ||
    typeof failureKind !== "string" ||
    failureKind === LlmConnectionFailureKind.Other ||
    !(Object.values(LlmConnectionFailureKind) as Array<string>).includes(
      failureKind,
    )
  ) {
    return undefined;
  }

  const words: LlmConnectionTestWords = getLlmConnectionTestWords({
    definition: data.definition,
    result: {
      provider: data.definition.provider,
      status: "fail",
      message: "",
      failureKind: failureKind as LlmConnectionFailureKind,
      durationMs: 0,
    },
  });

  return { headline: words.headline, advice: words.advice };
}

// "12.3K", "1,204": the figure as the page's language writes it, the scale as written.
function formatWhole(value: number): string {
  if (value >= 1_000_000_000) {
    return `${formatReaderFigure(value / 1_000_000_000, { decimals: 1 })}B`;
  }

  if (value >= 1_000_000) {
    return `${formatReaderFigure(value / 1_000_000, { decimals: 1 })}M`;
  }

  if (value >= 10_000) {
    return `${formatReaderFigure(value / 1_000, { decimals: 1 })}K`;
  }

  return formatReaderCount(Math.round(value));
}

/*
 * What each provider calls the grouping its usage is reported by: an
 * OpenAI project, an Anthropic workspace, an Azure resource, an AWS or
 * Google Cloud Region.
 */
export function getLlmProviderGroupingLabel(
  provider: LlmConnectionProvider | string | undefined,
): string {
  switch (provider) {
    case LlmConnectionProvider.Anthropic:
      return translationKey("Workspaces");
    case LlmConnectionProvider.AzureOpenAI:
      return translationKey("Resources");
    case LlmConnectionProvider.AwsBedrock:
    case LlmConnectionProvider.GoogleVertexAI:
      return translationKey("Regions");
    default:
      return translationKey("Projects");
  }
}

/*
 * What the test found, as figures: only those the provider reports (a
 * Bedrock test has no cost, a Copilot test no models), and none at all for
 * a failure.
 */
export function getLlmConnectionTestFigures(
  result: LlmConnectionTestResult,
  provider?: LlmConnectionProvider | string | undefined,
): Array<LlmConnectionTestFigure> {
  if (result.status === "fail" || !result.counts) {
    return [];
  }

  const counts: LlmConnectionTestCounts = result.counts;
  const figures: Array<LlmConnectionTestFigure> = [];

  const add: (key: string, label: string, value: string) => void = (
    key: string,
    label: string,
    value: string,
  ): void => {
    figures.push({ key, label, value });
  };

  if (counts.costUsd !== undefined && counts.costUsd > 0) {
    // Money as the AI pages write it: "$1,204.50", not "$1204.50".
    add("cost", translationKey("Cost"), formatLlmCost(counts.costUsd));
  }

  const tokens: number = (counts.inputTokens || 0) + (counts.outputTokens || 0);

  if (tokens > 0) {
    add("tokens", translationKey("Tokens"), formatWhole(tokens));
  }

  if (counts.requests !== undefined && counts.requests > 0) {
    add("requests", translationKey("Requests"), formatWhole(counts.requests));
  }

  if (counts.models !== undefined && counts.models > 0) {
    add("models", translationKey("Models"), formatWhole(counts.models));
  }

  if (counts.conversations !== undefined) {
    add(
      "conversations",
      translationKey("Conversations"),
      formatWhole(counts.conversations),
    );
  }

  if (counts.people !== undefined && counts.people > 0) {
    add("people", translationKey("People"), formatWhole(counts.people));
  }

  // A team's members, whether they used it or not (Cursor).
  if (counts.members !== undefined && counts.members > 0) {
    add("members", translationKey("Members"), formatWhole(counts.members));
  }

  if (counts.apiKeys !== undefined && counts.apiKeys > 0) {
    add("apiKeys", translationKey("API keys"), formatWhole(counts.apiKeys));
  }

  if (counts.projects !== undefined && counts.projects > 0) {
    add(
      "projects",
      getLlmProviderGroupingLabel(provider || result.provider),
      formatWhole(counts.projects),
    );
  }

  return figures;
}
