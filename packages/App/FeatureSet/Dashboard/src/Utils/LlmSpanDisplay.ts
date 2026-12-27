import { JSONObject } from "Common/Types/JSON";
import { SpanEvent } from "Common/Models/AnalyticsModels/Span";
import {
  LlmAgentNameAttributeKeys,
  LlmAttributeNamespacePrefixes,
  LlmCompletionIndexedMessageConventions,
  LlmCompletionJsonAttributeKeys,
  LlmContentEventNames,
  LlmCostAttributeKeys,
  LlmEndUserAttributeKeys,
  LlmFinishReasonAttributeKeys,
  LlmIndexedMessageConvention,
  LlmMaxTokensAttributeKeys,
  LlmOperationAttributeKeys,
  LlmPromptIndexedMessageConventions,
  LlmPromptJsonAttributeKeys,
  LlmRequestModelAttributeKeys,
  LlmResponseModelAttributeKeys,
  LlmSystemAttributeKeys,
  LlmTeamAttributeKeys,
  LlmTemperatureAttributeKeys,
  LlmToolNameAttributeKeys,
  LlmTopPAttributeKeys,
  LlmUserEmailAttributeKeys,
  LlmUserIdAttributeKeys,
} from "Common/Types/Telemetry/LlmConventions";
import {
  LlmCallKind,
  LlmCallKindUtil,
} from "Common/Types/Telemetry/LlmCallKind";
import LlmTokenUsageUtil, {
  LlmTokenUsage,
} from "Common/Types/Telemetry/LlmTokenUsage";
import LlmMessageParser, {
  LlmCallContent,
  LlmMessage as ParsedLlmMessage,
  LlmMessageParserOptions,
} from "Common/Utils/Telemetry/LlmMessageParser";

/*
 * Frontend helper for rendering LLM / GenAI / agent spans in a first-class
 * panel. It mirrors the metric extraction done server-side at ingest
 * (Common/Server/Utils/Telemetry/LlmSpan.ts) but additionally reconstructs the
 * prompt / completion CONTENT for display. Content is intentionally left out of
 * the denormalized DB columns and lives in the span attributes/events map, so
 * this parsing happens at render time on whatever the API returned. It is read
 * with LlmMessageParser, as the log events of a call are, so a call says here
 * what it says in its conversation.
 *
 * The recognized attribute keys / event names / message conventions all come
 * from the shared Common/Types/Telemetry/LlmConventions module, which the
 * server extractor imports too — so the two cannot drift out of sync.
 */

export interface LlmMessage {
  role: string;
  content: string;
  // Whether the rest of it, and what came after it, never reached OneUptime.
  cutOff?: boolean | undefined;
}

export interface LlmSpanDisplay {
  isLlmSpan: boolean;
  system: string;
  operation: string;
  requestModel: string;
  responseModel: string;
  inputTokens: number;
  outputTokens: number;
  totalTokens: number;
  cost: number;
  hasCost: boolean;
  agentName: string;
  toolName: string;
  /*
   * WHO ran the call — the EMPLOYEE / internal actor. These mirror the
   * llmUserId / llmUserEmail / llmTeam columns the ingest extractor
   * denormalizes, so the panel and the LLM calls table always name the same
   * person for the same span. "" when the instrumentation reports none, which
   * is still the common case for library-instrumented server code.
   */
  userId: string;
  userEmail: string;
  team: string;
  /*
   * The caller's own DOWNSTREAM CUSTOMER (OpenAI's `user` request parameter,
   * LiteLLM's end-user id) — a DIFFERENT human from the employee above, and
   * deliberately kept in its own field rather than folded in as a fallback.
   * See the comment where it is populated in parse() for why conflating the
   * two would corrupt internal chargeback.
   */
  endUser: string;
  temperature: string;
  maxTokens: string;
  topP: string;
  finishReasons: string;
  // The instructions a call names apart from its messages, if it does.
  instructions: Array<LlmMessage>;
  promptMessages: Array<LlmMessage>;
  completionMessages: Array<LlmMessage>;
}

type FlatAttributes = Record<string, string>;

// A span's attributes by their dotted names, each with the value it came with.
type AttributeValues = Record<string, unknown>;

/*
 * What these were given and gave back is no chat but a tool's arguments, the
 * texts to embed, what was found: a conversation has no messages of theirs.
 */
const KINDS_WITHOUT_CHAT: ReadonlyArray<LlmCallKind> = [
  LlmCallKind.Tool,
  LlmCallKind.Embedding,
  LlmCallKind.Retrieval,
];

const JSON_MESSAGE_KEYS: ReadonlyArray<string> = [
  ...LlmPromptJsonAttributeKeys,
  ...LlmCompletionJsonAttributeKeys,
];

const INDEXED_MESSAGE_PREFIXES: ReadonlyArray<string> = [
  ...LlmPromptIndexedMessageConventions,
  ...LlmCompletionIndexedMessageConventions,
].map((convention: LlmIndexedMessageConvention): string => {
  return `${convention.prefix}.`;
});

// Messages as the panel shows them: each with all it says as one text.
export function toPanelMessages(
  messages: Array<ParsedLlmMessage>,
): Array<LlmMessage> {
  return messages.map((message: ParsedLlmMessage): LlmMessage => {
    return {
      role: message.role,
      content: LlmMessageParser.toDisplayText(message),
      ...(message.cutOff ? { cutOff: true } : {}),
    };
  });
}

// Instructions that stand apart, as the message they are to the model.
export function toPanelInstructions(
  content: LlmCallContent,
): Array<LlmMessage> {
  if (!content.systemInstructions) {
    return [];
  }

  return [
    {
      role: "system",
      content: content.systemInstructions,
      ...(content.areInstructionsCutOff ? { cutOff: true } : {}),
    },
  ];
}

export default class LlmSpanDisplayUtil {
  /**
   * Build the display model for an LLM span. Returns isLlmSpan=false for
   * non-LLM spans so callers can render nothing.
   */
  public static parse(data: {
    attributes: JSONObject | undefined;
    events?: Array<SpanEvent> | undefined;
  }): LlmSpanDisplay {
    const values: AttributeValues = this.flatten(data.attributes);
    const flat: FlatAttributes = this.toTexts(values);

    const display: LlmSpanDisplay = {
      isLlmSpan: false,
      system: this.firstString(flat, LlmSystemAttributeKeys),
      operation: this.firstString(flat, LlmOperationAttributeKeys),
      requestModel: this.firstString(flat, LlmRequestModelAttributeKeys),
      responseModel: this.firstString(flat, LlmResponseModelAttributeKeys),
      // Read below, once the span's model and provider are known.
      inputTokens: 0,
      outputTokens: 0,
      totalTokens: 0,
      cost: 0,
      hasCost: false,
      agentName: this.firstString(flat, LlmAgentNameAttributeKeys),
      toolName: this.firstString(flat, LlmToolNameAttributeKeys),
      // Resolved below, but only once the span is known to be an LLM span.
      userId: "",
      userEmail: "",
      team: "",
      endUser: "",
      temperature: this.firstString(flat, LlmTemperatureAttributeKeys),
      maxTokens: this.firstString(flat, LlmMaxTokensAttributeKeys),
      topP: this.firstString(flat, LlmTopPAttributeKeys),
      finishReasons: this.firstString(flat, LlmFinishReasonAttributeKeys),
      instructions: [],
      promptMessages: [],
      completionMessages: [],
    };

    if (!display.requestModel && display.responseModel) {
      display.requestModel = display.responseModel;
    }

    /*
     * The token counts the ingest extractor stores, read the same way
     * (LlmTokenUsage): cached tokens counted in the input, and Claude Code's
     * traces beta read from its own keys on a span that names its model.
     */
    const usage: LlmTokenUsage = LlmTokenUsageUtil.read({
      numberOf: (key: string): number | null => {
        return this.numberOrNull(flat[key]);
      },
      namesModelOrProvider: Boolean(
        display.system || display.requestModel || display.responseModel,
      ),
    });

    display.inputTokens = usage.inputTokens;
    display.outputTokens = usage.outputTokens;
    display.totalTokens = usage.totalTokens;

    for (const key of LlmCostAttributeKeys) {
      if (flat[key] !== undefined && flat[key] !== "") {
        const parsed: number = Number(flat[key]);
        if (isFinite(parsed)) {
          display.cost = parsed;
          display.hasCost = true;
          break;
        }
      }
    }

    this.readMessages(values, data.events, display);

    display.isLlmSpan = this.detectIsLlm(values, data.events, display);

    /*
     * Identity is resolved ONLY for LLM spans, gated exactly as the ingest
     * extractor gates the llmUserId / llmUserEmail / llmTeam columns
     * (Common/Server/Utils/Telemetry/LlmSpan.ts). "user.id", "user.email" and
     * "team.id" are GENERIC OTel general-semconv keys that RUM browser spans
     * and ordinary backend HTTP spans routinely carry: parsing them
     * unconditionally would let this panel name an employee for a span whose
     * stored columns are empty, so the span view and the LLM calls table
     * would disagree about who made the call.
     *
     * Identity is also deliberately kept out of detectIsLlm above — an
     * identity attribute is not evidence that a span talked to a model.
     */
    if (display.isLlmSpan) {
      display.userId = this.firstString(flat, LlmUserIdAttributeKeys);
      display.userEmail = this.firstString(flat, LlmUserEmailAttributeKeys);
      display.team = this.firstString(flat, LlmTeamAttributeKeys);

      /*
       * The end user is the caller's own DOWNSTREAM CUSTOMER, not the
       * employee — gen_ai.user / llm.user carry OpenAI's `user` REQUEST
       * parameter, and litellm.metadata.user_api_key_end_user_id is
       * LiteLLM's explicit end-user id (as opposed to the key-OWNER id,
       * which IS the employee and is read above).
       *
       * It gets its own field and its own "End user (customer)" label, and
       * is never a fallback for userId / userEmail: a support bot serving
       * 40k customers would otherwise manufacture 40k phantom "employees"
       * while the engineer who owns that spend appeared to have spent
       * nothing. See LlmEndUserAttributeKeys for the full rationale.
       */
      display.endUser = this.firstString(flat, LlmEndUserAttributeKeys);
    }

    return display;
  }

  private static detectIsLlm(
    values: AttributeValues,
    events: Array<SpanEvent> | undefined,
    display: LlmSpanDisplay,
  ): boolean {
    if (
      display.system ||
      display.operation ||
      display.requestModel ||
      display.responseModel ||
      display.agentName ||
      display.toolName ||
      display.totalTokens > 0 ||
      // An input.value can be on any span: only a chat in it says so.
      JSON_MESSAGE_KEYS.some((key: string): boolean => {
        return this.holdsChat(values[key]);
      }) ||
      (Array.isArray(events) &&
        events.some((event: SpanEvent): boolean => {
          return LlmContentEventNames.includes(event?.name);
        }))
    ) {
      return true;
    }

    return Object.keys(values).some((key: string) => {
      return LlmAttributeNamespacePrefixes.some((prefix: string) => {
        return key.startsWith(prefix);
      });
    });
  }

  /*
   * What the call was sent and what it answered. Messages in indexed
   * attributes come first: an OpenInference span has its whole request in
   * input.value beside them.
   */
  private static readMessages(
    values: AttributeValues,
    events: Array<SpanEvent> | undefined,
    display: LlmSpanDisplay,
  ): void {
    const hasChat: boolean = !KINDS_WITHOUT_CHAT.includes(
      LlmCallKindUtil.getKind({
        operation: display.operation,
        model: display.requestModel,
        toolName: display.toolName,
        agentName: display.agentName,
      }),
    );
    const indexed: AttributeValues = {};
    const others: AttributeValues = {};

    for (const key of Object.keys(values)) {
      const isIndexed: boolean = INDEXED_MESSAGE_PREFIXES.some(
        (prefix: string): boolean => {
          return key.startsWith(prefix);
        },
      );

      if (isIndexed) {
        indexed[key] = values[key];
      } else if (
        hasChat ||
        !JSON_MESSAGE_KEYS.includes(key) ||
        this.holdsChat(values[key])
      ) {
        others[key] = values[key];
      }
    }

    // One call: its messages are read however long they are.
    const options: LlmMessageParserOptions = { maxJsonLength: Infinity };
    const first: LlmCallContent = LlmMessageParser.readCallContent({
      attributes: indexed,
      options: options,
    });
    const rest: LlmCallContent = LlmMessageParser.readCallContent({
      attributes: others,
      events: events,
      options: options,
    });

    display.instructions = toPanelInstructions(rest);
    display.promptMessages = toPanelMessages(
      first.input.length > 0 ? first.input : rest.input,
    );
    display.completionMessages = toPanelMessages(
      first.output.length > 0 ? first.output : rest.output,
    );
  }

  // Whether a value is a chat, or the JSON of one: messages with a role or a content.
  private static holdsChat(value: unknown): boolean {
    let list: unknown = value;

    if (typeof value === "string") {
      try {
        list = JSON.parse(value);
      } catch {
        return false;
      }
    }

    return (Array.isArray(list) ? list : [list]).some(
      (item: unknown): boolean => {
        const message: JSONObject | null = item as JSONObject | null;
        return Boolean(message?.["role"] || message?.["content"]);
      },
    );
  }

  // Flatten possibly-nested attributes into dotted keys.
  private static flatten(
    obj: JSONObject | undefined,
    prefix: string = "",
    out: AttributeValues = {},
  ): AttributeValues {
    if (!obj) {
      return out;
    }
    for (const key of Object.keys(obj)) {
      const value: unknown = (obj as Record<string, unknown>)[key];
      const full: string = prefix ? `${prefix}.${key}` : key;
      if (value === null || value === undefined) {
        continue;
      }
      if (typeof value === "object" && !Array.isArray(value)) {
        this.flatten(value as JSONObject, full, out);
      } else {
        out[full] = value;
      }
    }
    return out;
  }

  // The same attributes with each value as one text.
  private static toTexts(values: AttributeValues): FlatAttributes {
    const texts: FlatAttributes = {};
    for (const key of Object.keys(values)) {
      const value: unknown = values[key];
      texts[key] = Array.isArray(value)
        ? value
            .map((entry: unknown): string => {
              return String(entry);
            })
            .join(", ")
        : String(value);
    }
    return texts;
  }

  private static firstString(
    flat: FlatAttributes,
    keys: Array<string>,
  ): string {
    for (const key of keys) {
      const value: string | undefined = flat[key];
      if (
        value !== undefined &&
        value !== null &&
        String(value).trim() !== ""
      ) {
        return String(value).trim();
      }
    }
    return "";
  }

  // A flattened attribute's number, or null when it holds none.
  private static numberOrNull(value: string | undefined): number | null {
    if (value === undefined || value === null || String(value).trim() === "") {
      return null;
    }

    const parsed: number = Number(value);

    return isFinite(parsed) ? parsed : null;
  }
}
