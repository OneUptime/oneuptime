import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";
import { JSONObject } from "Common/Types/JSON";
import { SpanEvent } from "Common/Models/AnalyticsModels/Span";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import LazyMarkdownViewer from "Common/UI/Components/Markdown.tsx/LazyMarkdownViewer";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { LABEL_WITH_COLON } from "Common/UI/Utils/LabelWithColon";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { joinWithArrowsOn } from "Common/Types/DirectionArrow";
import LlmSpanDisplayUtil, {
  LlmMessage,
  LlmSpanDisplay,
} from "../../Utils/LlmSpanDisplay";
import { LlmCallContent } from "Common/Utils/Telemetry/LlmMessageParser";
import {
  LLM_LOG_EVENTS_LOADING,
  LLM_LOG_EVENTS_SOURCE,
} from "../LlmConversations/LlmConversationCopy";
import LlmLogEventsNote from "../LlmConversations/LlmLogEventsNote";
import {
  LlmSpanLogEventsState,
  LlmSpanMessages,
  fetchSpanLogEventContent,
  isNotAllowedError,
  lacksMessages,
  mergeSpanMessages,
  nanosToMs,
} from "./LlmSpanLogEvents";
import {
  formatReaderDollars,
  getReaderNumberLocale,
} from "Common/Types/DateLanguage";

export interface ComponentProps {
  attributes: JSONObject | undefined;
  events?: Array<SpanEvent> | undefined;
  // Optional latency label, rendered alongside token/cost metrics.
  durationLabel?: string | undefined;
  /*
   * The span, for the prompt and answer it sent as GenAI log events when
   * its own attributes and events hold none, or not all of them
   * (LlmSpanLogEvents). Without a trace id, span id and start time no log is
   * read.
   */
  traceId?: string | undefined;
  spanId?: string | undefined;
  startTimeUnixNano?: number | string | undefined;
  endTimeUnixNano?: number | string | undefined;
}

function getRoleColor(role: string): { bg: string; text: string } {
  const normalized: string = (role || "").toLowerCase();
  if (normalized.includes("system")) {
    return {
      bg: "var(--ou-surface-tertiary, #f3f4f6)",
      text: "var(--ou-text-secondary, #374151)",
    };
  }
  if (normalized.includes("assistant") || normalized.includes("choice")) {
    return {
      bg: "var(--ou-accent-soft, #eef2ff)",
      text: "var(--ou-link, #4338ca)",
    };
  }
  if (normalized.includes("tool")) {
    return {
      bg: "color-mix(in srgb, #06b6d4 14%, var(--ou-surface-primary, #ffffff))",
      text: "var(--ou-tool-text, #0e7490)",
    };
  }
  if (normalized.includes("user")) {
    return {
      bg: "color-mix(in srgb, #22c55e 14%, var(--ou-surface-primary, #ffffff))",
      text: "var(--ou-success-text, #166534)",
    };
  }
  return {
    bg: "var(--ou-surface-secondary, #f9fafb)",
    text: "var(--ou-text-secondary, #4b5563)",
  };
}

// A measure of the call: its name in English (a key of the locales), its value as reported.
const Metric: FunctionComponent<{
  label: string;
  value: string;
}> = (props: { label: string; value: string }): ReactElement => {
  const translator: Translator = useTranslator();

  return (
    <div className="rounded-lg border border-gray-200 bg-gray-50 px-3 py-2">
      <div className="text-[11px] uppercase tracking-wide text-gray-500">
        {translator.translateText(props.label)}
      </div>
      <div className="mt-0.5 font-mono text-sm font-semibold text-gray-800">
        {props.value}
      </div>
    </div>
  );
};

const MessageBlock: FunctionComponent<{
  message: LlmMessage;
}> = (props: { message: LlmMessage }): ReactElement => {
  const translator: Translator = useTranslator();
  const colors: { bg: string; text: string } = getRoleColor(props.message.role);
  return (
    <div className="overflow-hidden rounded-lg border border-gray-200">
      <div
        className="px-3 py-1.5 text-[11px] font-semibold uppercase tracking-wide"
        style={{ backgroundColor: colors.bg, color: colors.text }}
      >
        {/* The role as the call recorded it ("system", "assistant"). */}
        {props.message.role || translator.translateText("message")}
      </div>
      <div className="max-h-72 overflow-auto bg-white px-3 py-2 text-[13px] leading-6 text-gray-800">
        {props.message.content ? (
          /*
           * In safe mode, whoever it says wrote it: the people who use the
           * application and the model did, not this project.
           */
          <LazyMarkdownViewer text={props.message.content} safeMode={true} />
        ) : (
          <span className="italic text-gray-500">
            {translator.translateText("(no text content)")}
          </span>
        )}
      </div>
    </div>
  );
};

const Messages: FunctionComponent<{
  title: string;
  messages: Array<LlmMessage>;
  // Whether they are the chat so far: with the end of one, the next are missing.
  isHistory: boolean;
}> = (props: {
  title: string;
  messages: Array<LlmMessage>;
  isHistory: boolean;
}): ReactElement | null => {
  const translator: Translator = useTranslator();

  if (props.messages.length === 0) {
    return null;
  }
  return (
    <div className="space-y-2">
      <div className="text-[11px] uppercase tracking-wide text-gray-500">
        {translator.translateText(props.title)}
      </div>
      <div className="space-y-2">
        {props.messages.map(
          (message: LlmMessage, index: number): ReactElement => {
            if (!message.cutOff) {
              return <MessageBlock key={index} message={message} />;
            }
            return (
              <React.Fragment key={index}>
                {/* Where the cut left nothing of it, the note stands for it. */}
                {message.content ? <MessageBlock message={message} /> : <></>}
                <div
                  className="text-xs italic text-gray-500"
                  data-testid="llm-span-cut-off"
                >
                  {props.isHistory && message.role !== "system"
                    ? translator.translateText(
                        "The chat history was cut off before it reached OneUptime. A message may be missing here.",
                      )
                    : translator.translateText(
                        "The rest was cut off before it reached OneUptime.",
                      )}
                </div>
              </React.Fragment>
            );
          },
        )}
      </div>
    </div>
  );
};

/*
 * First-class panel for LLM / GenAI / AI-agent spans. Renders model, token
 * usage, cost (when the SDK reports it), request params, and the prompt /
 * completion content. Returns null for non-LLM spans so callers can include it
 * unconditionally.
 */
const LlmSpanPanel: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement | null => {
  const translator: Translator = useTranslator();
  const display: LlmSpanDisplay = useMemo(() => {
    return LlmSpanDisplayUtil.parse({
      attributes: props.attributes,
      events: props.events,
    });
  }, [props.attributes, props.events]);

  const traceId: string = props.traceId || "";
  const spanId: string = props.spanId || "";
  const startMs: number | null = nanosToMs(props.startTimeUnixNano);
  const endMs: number | null = nanosToMs(props.endTimeUnixNano);

  /*
   * The span holds no prompt, or no answer: the OpenTelemetry
   * instrumentations for JavaScript and Java (and Python's with `true` or
   * `event_only`) send them as GenAI log events instead. Or its client cut
   * them off: Gemini CLI sends them whole as a log event.
   */
  const readsLogEvents: boolean =
    display.isLlmSpan &&
    Boolean(traceId && spanId) &&
    startMs !== null &&
    lacksMessages(display);

  const [logEvents, setLogEvents] = useState<LlmSpanLogEventsState>({
    kind: "idle",
  });
  const [retryToken, setRetryToken] = useState<number>(0);

  useEffect(() => {
    if (!readsLogEvents || startMs === null) {
      setLogEvents({ kind: "idle" });
      return;
    }

    let cancelled: boolean = false;
    setLogEvents({ kind: "loading" });

    fetchSpanLogEventContent({
      traceId: traceId,
      spanId: spanId,
      startMs: startMs,
      endMs: endMs ?? startMs,
    })
      .then((content: LlmCallContent) => {
        if (!cancelled) {
          setLogEvents({ kind: "loaded", content: content });
        }
      })
      .catch((error: unknown) => {
        if (!cancelled) {
          setLogEvents(
            isNotAllowedError(error)
              ? { kind: "notAllowed" }
              : { kind: "failed" },
          );
        }
      });

    return () => {
      cancelled = true;
    };
  }, [readsLogEvents, traceId, spanId, startMs, endMs, retryToken]);

  if (!display.isLlmSpan) {
    return null;
  }

  // The span's own prompt and answer win; the log events fill in the rest.
  const messages: LlmSpanMessages = mergeSpanMessages({
    span: display,
    logContent: logEvents.kind === "loaded" ? logEvents.content : null,
  });

  const chips: Array<{ label: string; value: string }> = [];
  if (display.system) {
    chips.push({ label: "Provider", value: display.system });
  }
  if (display.operation) {
    chips.push({ label: "Operation", value: display.operation });
  }
  if (display.requestModel) {
    const model: string =
      display.responseModel && display.responseModel !== display.requestModel
        ? joinWithArrowsOn(
            [display.requestModel, display.responseModel],
            translator.language,
          )
        : display.requestModel;
    chips.push({ label: "Model", value: model });
  }
  if (display.agentName) {
    chips.push({ label: "Agent", value: display.agentName });
  }
  if (display.toolName) {
    chips.push({ label: "Tool", value: display.toolName });
  }

  /*
   * Who ran the call. Email leads because it is the one identity value a
   * manager reads without a lookup table; the id is only shown when it adds
   * something the email does not already say, since most emitters populate
   * exactly one of the two.
   */
  if (display.userEmail) {
    chips.push({ label: "User", value: display.userEmail });
  }
  if (display.userId && display.userId !== display.userEmail) {
    chips.push({
      label: display.userEmail ? "User ID" : "User",
      value: display.userId,
    });
  }
  if (display.team) {
    chips.push({ label: "Team", value: display.team });
  }

  /*
   * The end user is the caller's own CUSTOMER, not the employee above, so it
   * carries a label that cannot be misread as one. Charging this identity as
   * if it were an employee is what would break internal chargeback — see
   * LlmEndUserAttributeKeys in Common/Types/Telemetry/LlmConventions.ts.
   */
  if (display.endUser) {
    chips.push({ label: "End user (customer)", value: display.endUser });
  }

  const metrics: Array<{ label: string; value: string }> = [];
  metrics.push({
    label: "Input tokens",
    value: display.inputTokens.toLocaleString(getReaderNumberLocale()),
  });
  metrics.push({
    label: "Output tokens",
    value: display.outputTokens.toLocaleString(getReaderNumberLocale()),
  });
  metrics.push({
    label: "Total tokens",
    value: display.totalTokens.toLocaleString(getReaderNumberLocale()),
  });
  metrics.push({
    label: "Cost",
    value: display.hasCost
      ? formatReaderDollars(display.cost, { decimals: 6 })
      : translator.translateText("not reported by SDK") || "",
  });
  if (props.durationLabel) {
    metrics.push({ label: "Latency", value: props.durationLabel });
  }

  const params: Array<{ label: string; value: string }> = [];
  if (display.temperature) {
    params.push({ label: "Temperature", value: display.temperature });
  }
  if (display.maxTokens) {
    params.push({ label: "Max tokens", value: display.maxTokens });
  }
  if (display.topP) {
    params.push({ label: "Top P", value: display.topP });
  }
  if (display.finishReasons) {
    params.push({ label: "Finish reason", value: display.finishReasons });
  }

  return (
    <section className="space-y-3">
      <header className="flex items-center gap-2">
        <Icon icon={IconProp.Sparkles} className="h-4 w-4 text-violet-500" />
        <span className="text-[11px] font-semibold uppercase tracking-wide text-violet-500">
          {translator.translateText("AI / LLM Call")}
        </span>
      </header>

      <div className="space-y-4 rounded-lg border border-violet-100 bg-violet-50/40 p-4">
        {chips.length > 0 && (
          <div className="flex flex-wrap gap-2">
            {chips.map(
              (chip: { label: string; value: string }): ReactElement => {
                return (
                  <span
                    key={chip.label}
                    className="inline-flex items-center gap-1.5 rounded-full border border-violet-200 bg-white px-2.5 py-1 text-xs"
                  >
                    <span className="text-gray-500">
                      {translator.translateText(chip.label)}
                    </span>
                    <span className="font-mono font-medium text-gray-800">
                      {chip.value}
                    </span>
                  </span>
                );
              },
            )}
          </div>
        )}

        <div className="grid grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-5">
          {metrics.map(
            (metric: { label: string; value: string }): ReactElement => {
              return (
                <Metric
                  key={metric.label}
                  label={metric.label}
                  value={metric.value}
                />
              );
            },
          )}
        </div>

        {params.length > 0 && (
          <div className="flex flex-wrap gap-x-6 gap-y-1 text-xs text-gray-600">
            {params.map(
              (param: { label: string; value: string }): ReactElement => {
                return (
                  <span key={param.label}>
                    <span className="text-gray-500">
                      {translator.translateTemplate(LABEL_WITH_COLON, {
                        label: translatableTerm(param.label),
                      })}
                    </span>{" "}
                    <span className="font-mono text-gray-800">
                      {param.value}
                    </span>
                  </span>
                );
              },
            )}
          </div>
        )}

        {/*
         * The log events' read draws one line where the prompt will be:
         * "Reading ..." while it runs, then where the prompt and answer were
         * read from - the same line, so nothing jumps when it answers.
         */}
        {logEvents.kind === "loading" ? (
          <div
            className="flex items-center gap-1.5 text-xs text-gray-500"
            role="status"
            data-testid="llm-span-log-events-loading"
          >
            <Icon
              icon={IconProp.Logs}
              className="h-3.5 w-3.5 animate-pulse text-gray-400"
            />
            <span>{translator.translateText(LLM_LOG_EVENTS_LOADING)}</span>
          </div>
        ) : (
          <></>
        )}

        {logEvents.kind === "notAllowed" || logEvents.kind === "failed" ? (
          <LlmLogEventsNote
            state={logEvents.kind}
            testIdPrefix="llm-span"
            isAnnounced={true}
            onRetry={() => {
              setRetryToken(retryToken + 1);
            }}
          />
        ) : (
          <></>
        )}

        {messages.fromLogEvents ? (
          <div
            className="flex items-center gap-1.5 text-xs text-gray-500"
            data-testid="llm-span-log-events-source"
          >
            <Icon icon={IconProp.Logs} className="h-3.5 w-3.5 text-gray-400" />
            <span>{translator.translateText(LLM_LOG_EVENTS_SOURCE)}</span>
          </div>
        ) : (
          <></>
        )}

        <Messages
          title="Prompt"
          messages={messages.promptMessages}
          isHistory={true}
        />
        <Messages
          title="Completion"
          messages={messages.completionMessages}
          isHistory={false}
        />
      </div>
    </section>
  );
};

export default LlmSpanPanel;
