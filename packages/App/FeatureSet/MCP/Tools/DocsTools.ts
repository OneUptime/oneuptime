/**
 * Docs Tools
 *
 * Public, read-only MCP tools that let any connected agent search and read
 * OneUptime's built-in documentation directly without leaving the conversation.
 *
 * Uses the same AIDocsReader index that Ask AI and the docs site search box
 * use (Common/Server/Utils/AI/Docs/AIDocsLibrary + Docs/Utils/AIDocsReader),
 * so answers match the installed OneUptime version and work in air-gapped
 * self-hosted deployments.
 */

import AIDocsLibrary, {
  AIDocsPage,
  AIDocsReader,
  AIDocsSearchHit,
} from "Common/Server/Utils/AI/Docs/AIDocsLibrary";
import DocsAIReader from "../../Docs/Utils/AIDocsReader";
import { McpToolInfo } from "../Types/McpTypes";
import ModelType from "../Types/ModelType";
import OneUptimeOperation from "../Types/OneUptimeOperation";
import { readOnlyToolAnnotations } from "./ToolAnnotations";

export const SEARCH_DOCS_TOOL_NAME: string = "search_docs";
export const READ_DOCS_TOOL_NAME: string = "read_docs";

export const DOCS_TOOL_NAMES: ReadonlySet<string> = new Set<string>([
  SEARCH_DOCS_TOOL_NAME,
  READ_DOCS_TOOL_NAME,
]);

const DEFAULT_SEARCH_LIMIT: number = 5;
const MAX_SEARCH_LIMIT: number = 10;

let fallbackReader: AIDocsReader | null = null;

function getDocsReader(): AIDocsReader {
  const registered: AIDocsReader | null = AIDocsLibrary.getReader();
  if (registered) {
    return registered;
  }

  if (!fallbackReader) {
    fallbackReader = new DocsAIReader();
  }

  return fallbackReader;
}

export function generateDocsTools(): McpToolInfo[] {
  return [
    {
      name: SEARCH_DOCS_TOOL_NAME,
      title: "Search Docs",
      description:
        "Search OneUptime's built-in documentation. Returns matching pages, summaries and section links. No authentication required. Follow up with read_docs using a result's page path.",
      inputSchema: {
        type: "object",
        properties: {
          query: {
            type: "string",
            description:
              'Search query, e.g. "how to set up on-call rotation" or "OpenTelemetry logs".',
          },
          limit: {
            type: "number",
            description: `Maximum results to return (default ${DEFAULT_SEARCH_LIMIT}, max ${MAX_SEARCH_LIMIT}).`,
            minimum: 1,
            maximum: MAX_SEARCH_LIMIT,
          },
          language: {
            type: "string",
            description: 'Optional docs language code (default "en").',
          },
        },
        required: ["query"],
        additionalProperties: false,
      },
      annotations: readOnlyToolAnnotations(),
      modelName: "Docs",
      operation: OneUptimeOperation.Read,
      modelType: ModelType.Database,
      singularName: "Documentation",
      pluralName: "Documentation",
      tableName: "Docs",
      apiPath: "",
    },
    {
      name: READ_DOCS_TOOL_NAME,
      title: "Read Docs Page",
      description:
        'Read a OneUptime documentation page in full Markdown. Pass the page path from search_docs, such as "introduction/which-one" or "ai/mcp-server". No authentication required.',
      inputSchema: {
        type: "object",
        properties: {
          page: {
            type: "string",
            description:
              'Docs page path without leading /docs/, e.g. "introduction/which-one" or "monitor/website-monitor".',
          },
          language: {
            type: "string",
            description: 'Optional docs language code (default "en").',
          },
        },
        required: ["page"],
        additionalProperties: false,
      },
      annotations: readOnlyToolAnnotations(),
      modelName: "Docs",
      operation: OneUptimeOperation.Read,
      modelType: ModelType.Database,
      singularName: "Documentation",
      pluralName: "Documentation",
      tableName: "Docs",
      apiPath: "",
    },
  ];
}

export function isDocsTool(toolName: string): boolean {
  return DOCS_TOOL_NAMES.has(toolName);
}

export async function handleDocsTool(
  toolName: string,
  args: Record<string, unknown>,
): Promise<string> {
  const reader: AIDocsReader = getDocsReader();
  const language: string =
    typeof args["language"] === "string" && args["language"].trim()
      ? args["language"].trim()
      : "en";

  if (toolName === SEARCH_DOCS_TOOL_NAME) {
    const query: string =
      typeof args["query"] === "string" ? args["query"].trim() : "";

    if (!query) {
      return JSON.stringify({
        success: false,
        error: "A non-empty query string is required.",
      });
    }

    const requestedLimit: number =
      typeof args["limit"] === "number" && Number.isFinite(args["limit"])
        ? Math.floor(args["limit"])
        : DEFAULT_SEARCH_LIMIT;
    const limit: number = Math.min(
      Math.max(requestedLimit, 1),
      MAX_SEARCH_LIMIT,
    );

    const hits: Array<AIDocsSearchHit> = await reader.search({
      query,
      language,
      limit,
    });

    return JSON.stringify({
      success: true,
      query,
      language,
      count: hits.length,
      results: hits.map((hit: AIDocsSearchHit) => {
        return {
          page: hit.page,
          url: `/docs/${hit.page}${hit.section ? `#${hit.section.anchor}` : ""}`,
          title: hit.title,
          group: hit.group,
          summary: hit.summary,
          ...(hit.section ? { section: hit.section } : {}),
        };
      }),
    });
  }

  if (toolName === READ_DOCS_TOOL_NAME) {
    const rawPage: string =
      typeof args["page"] === "string" ? args["page"].trim() : "";

    if (!rawPage) {
      return JSON.stringify({
        success: false,
        error:
          'A docs page path is required, e.g. "introduction/which-one". Use search_docs to find page paths.',
      });
    }

    const cleanedPage: string = rawPage
      .replace(/#.*$/, "")
      .replace(/^\/+/, "")
      .replace(/^docs\//i, "")
      .replace(/\.md$/i, "");

    const doc: AIDocsPage | null = await reader.readPage({
      page: cleanedPage,
      language,
    });

    if (!doc) {
      return JSON.stringify({
        success: false,
        error: `Documentation page "${cleanedPage}" was not found. Use search_docs to find valid page paths.`,
      });
    }

    return JSON.stringify({
      success: true,
      page: doc.page,
      url: `/docs/${doc.page}`,
      title: doc.title,
      group: doc.group,
      language: doc.language,
      sections: doc.sections,
      markdown: doc.markdown,
    });
  }

  return JSON.stringify({
    success: false,
    error: `Unknown docs tool: ${toolName}`,
  });
}
