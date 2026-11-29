import AIChatPageContextType from "Common/Types/AI/AIChatPageContext";
import Route from "Common/Types/API/Route";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { DashboardPageContext } from "./PageContext";

/*
 * BRIDGE ASK AI -> CODE (#11669):
 *
 * When the reader is looking at an Incident, Alert, Exception or Trace in Ask
 * AI, offer a one-click handoff to Code ("Ask Code to open a PR for this")
 * that opens /code with the entity context prefilled in the request box.
 */

export const ASK_AI_CODE_HANDOFF_LABEL: string = translationKey(
  "Ask Code to open a PR for this",
);

export const CODE_HANDOFF_QUERY_PARAM: string = "prompt";
export const MAX_CODE_HANDOFF_PROMPT_LENGTH: number = 2000;

const SUPPORTED_CODE_HANDOFF_TYPES: ReadonlyArray<AIChatPageContextType> = [
  AIChatPageContextType.Incident,
  AIChatPageContextType.Alert,
  AIChatPageContextType.Exception,
  AIChatPageContextType.Trace,
];

const CODE_HANDOFF_PROMPT_TEMPLATES: Readonly<
  Record<
    | AIChatPageContextType.Incident
    | AIChatPageContextType.Alert
    | AIChatPageContextType.Exception
    | AIChatPageContextType.Trace,
    {
      withTitle: string;
      withoutTitle: string;
    }
  >
> = {
  [AIChatPageContextType.Incident]: {
    withTitle: translationKey(
      "Investigate incident {{title}} (ID: {{id}}) and open a pull request to fix the root cause.",
    ),
    withoutTitle: translationKey(
      "Investigate incident {{id}} and open a pull request to fix the root cause.",
    ),
  },
  [AIChatPageContextType.Alert]: {
    withTitle: translationKey(
      "Investigate alert {{title}} (ID: {{id}}) and open a pull request to fix the root cause.",
    ),
    withoutTitle: translationKey(
      "Investigate alert {{id}} and open a pull request to fix the root cause.",
    ),
  },
  [AIChatPageContextType.Exception]: {
    withTitle: translationKey(
      "Investigate exception {{title}} (ID: {{id}}) and open a pull request to fix it.",
    ),
    withoutTitle: translationKey(
      "Investigate exception {{id}} and open a pull request to fix it.",
    ),
  },
  [AIChatPageContextType.Trace]: {
    withTitle: translationKey(
      "Investigate trace {{title}} (ID: {{id}}) and open a pull request to fix the issue.",
    ),
    withoutTitle: translationKey(
      "Investigate trace {{id}} and open a pull request to fix the issue.",
    ),
  },
};

export function isCodeHandoffContext(
  context: DashboardPageContext | null | undefined,
): boolean {
  if (!context || !context.entityId) {
    return false;
  }

  return SUPPORTED_CODE_HANDOFF_TYPES.includes(context.type);
}

export function buildCodeHandoffPrompt(
  context: DashboardPageContext,
  translator: Translator,
): string | null {
  if (!isCodeHandoffContext(context) || !context.entityId) {
    return null;
  }

  const templates:
    | {
        withTitle: string;
        withoutTitle: string;
      }
    | undefined =
    CODE_HANDOFF_PROMPT_TEMPLATES[
      context.type as
        | AIChatPageContextType.Incident
        | AIChatPageContextType.Alert
        | AIChatPageContextType.Exception
        | AIChatPageContextType.Trace
    ];

  if (!templates) {
    return null;
  }

  const title: string = (context.entityTitle || "").trim();
  const id: string = context.entityId.trim();

  if (title) {
    return translator.translateTemplate(templates.withTitle, { title, id });
  }

  return translator.translateTemplate(templates.withoutTitle, { id });
}

export function buildCodeHandoffRoute(
  context: DashboardPageContext,
  translator: Translator,
): Route | null {
  const prompt: string | null = buildCodeHandoffPrompt(context, translator);

  if (!prompt) {
    return null;
  }

  const baseRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.CODE] as Route,
  );
  const encoded: string = encodeURIComponent(
    prompt.slice(0, MAX_CODE_HANDOFF_PROMPT_LENGTH),
  );

  return new Route(
    `${baseRoute.toString()}?${CODE_HANDOFF_QUERY_PARAM}=${encoded}`,
  );
}

export function readCodeHandoffPromptFromQuery(
  rawQueryPrompt: string | null | undefined,
): string | undefined {
  const trimmed: string = (rawQueryPrompt || "").trim();

  if (!trimmed) {
    return undefined;
  }

  return trimmed.slice(0, MAX_CODE_HANDOFF_PROMPT_LENGTH);
}
