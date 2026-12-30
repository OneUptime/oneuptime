import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";

export interface PromQLValidationIssue {
  severity: "error" | "warning";
  message: string;
}

const UNEXPECTED_CLOSING_MESSAGE: string = translationKey(
  'Unexpected closing "{{char}}" with no matching opener.',
);
const INVALID_RANGE_SELECTOR_MESSAGE: string = translationKey(
  'Invalid range selector "[{{selector}}]". Use a PromQL duration like [5m], [1h], or [30s].',
);
const UNCLOSED_STRING_MESSAGE: string = translationKey(
  "Unclosed string literal starting with {{quote}}.",
);
const MISSING_CLOSING_MESSAGE: string = translationKey(
  'Missing closing "{{expected}}" for "{{opener}}".',
);
const RANGE_VECTOR_REQUIRED_MESSAGE: string = translationKey(
  "{{fn}}() requires a range vector selector such as [5m].",
);

function formatValidationTemplate(
  template: string,
  values: Record<string, string>,
  translator?: Translator,
): string {
  if (translator) {
    return translator.translateTemplate(template, values);
  }

  return template.replace(
    /\{\{([a-zA-Z0-9_]+)\}\}/g,
    (_match: string, key: string): string => {
      return values[key] !== undefined ? values[key]! : "";
    },
  );
}

export interface PromQLSnippet {
  syntax: string;
  template: string;
}

export const PROMQL_FUNCTION_SNIPPETS: ReadonlyArray<PromQLSnippet> = [
  {
    syntax: "rate(...[5m])",
    template: "rate(metric_name[5m])",
  },
  {
    syntax: "sum by (...)",
    template: "sum by (service_name) (rate(metric_name[5m]))",
  },
  {
    syntax: "avg by (...)",
    template: "avg by (host_name) (metric_name)",
  },
  {
    syntax: "histogram_quantile(0.95, ...)",
    template: "histogram_quantile(0.95, sum by (le) (rate(metric_bucket[5m])))",
  },
  {
    syntax: "topk(5, ...)",
    template: "topk(5, metric_name)",
  },
  {
    syntax: "increase(...[1h])",
    template: "increase(metric_name[1h])",
  },
];

const RANGE_FUNCTIONS: ReadonlyArray<string> = [
  "rate",
  "irate",
  "increase",
  "delta",
  "idelta",
  "deriv",
  "changes",
  "resets",
  "avg_over_time",
  "sum_over_time",
  "min_over_time",
  "max_over_time",
  "count_over_time",
  "quantile_over_time",
];

// PromQL duration syntax (e.g. 5m, 1h30m, 500ms) or a dashboard variable {{range}}.
const VALID_DURATION_SEGMENT: RegExp =
  /^(?:(?:\d+(?:ms|s|m|h|d|w|y))+|\{\{[a-zA-Z0-9_.-]+\}\})(?::(?:(?:\d+(?:ms|s|m|h|d|w|y))+|\{\{[a-zA-Z0-9_.-]+\}\})?)?$/;

/*
 * Convert an OTel dotted metric name (e.g. "system.cpu.utilization") to the
 * underscore identifier PromQL expects ("system_cpu_utilization").
 */
export function toPromQLMetricName(metricName: string): string {
  return metricName
    .trim()
    .replace(/[^a-zA-Z0-9_:]/g, "_")
    .replace(/^([0-9])/, "_$1");
}

/*
 * Convert an OTel dotted attribute key (e.g. "service.name") to a PromQL
 * label name ("service_name").
 */
export function toPromQLLabelName(attributeKey: string): string {
  return attributeKey
    .trim()
    .replace(/[^a-zA-Z0-9_]/g, "_")
    .replace(/^([0-9])/, "_$1");
}

// A letter of a metric's name, as a query writes it.
const METRIC_NAME_LETTER_PATTERN: RegExp = /[a-zA-Z0-9_:]/;

// The end of a query up to the value of its __name__: `{__name__=`.
const NAME_MATCHER_PATTERN: RegExp = /(^|[^a-zA-Z0-9_])__name__\s*=\s*$/;

/*
 * The query with another metric in the place of `metric`, wherever it asks for
 * that one: by its name, or as `{__name__="..."}`. A longer name that only
 * holds it, a label and any other text of the query stay as they are.
 */
export function replaceMetricInQuery(data: {
  query: string;
  metric: string;
  replacement: string;
}): string {
  const { query, metric, replacement } = data;

  if (!metric) {
    return query;
  }

  let replaced: string = "";
  let quote: string | null = null;
  let isInBraces: boolean = false;
  let position: number = 0;

  while (position < query.length) {
    const character: string = query[position]!;
    const isMetric: boolean = query.startsWith(metric, position);
    const after: string = query.charAt(position + metric.length);

    if (quote) {
      const isNameAskedFor: boolean =
        isMetric &&
        after === quote &&
        query.charAt(position - 1) === quote &&
        NAME_MATCHER_PATTERN.test(query.slice(0, position - 1));

      if (isNameAskedFor) {
        replaced += replacement;
        position += metric.length;
        continue;
      }

      // A quote or a backslash after one is a letter of the text.
      if (character === "\\" && quote !== "`") {
        replaced += query.slice(position, position + 2);
        position += 2;
        continue;
      }

      if (character === quote) {
        quote = null;
      }
    } else if (character === '"' || character === "'" || character === "`") {
      quote = character;
    } else if (character === "{" || character === "}") {
      isInBraces = character === "{";
    } else if (
      isMetric &&
      !isInBraces &&
      !METRIC_NAME_LETTER_PATTERN.test(query.charAt(position - 1)) &&
      !METRIC_NAME_LETTER_PATTERN.test(after)
    ) {
      replaced += replacement;
      position += metric.length;
      continue;
    }

    replaced += character;
    position += 1;
  }

  return replaced;
}

export function filterMetricSuggestions(
  metricNames: ReadonlyArray<string>,
  filterText: string,
  limit: number = 12,
): Array<string> {
  const query: string = filterText.trim().toLowerCase();
  const seen: Set<string> = new Set<string>();
  const matches: Array<string> = [];

  for (const rawName of metricNames) {
    const trimmed: string = rawName.trim();
    if (!trimmed) {
      continue;
    }

    const promName: string = toPromQLMetricName(trimmed);
    if (seen.has(promName)) {
      continue;
    }

    if (
      !query ||
      trimmed.toLowerCase().includes(query) ||
      promName.toLowerCase().includes(query)
    ) {
      seen.add(promName);
      matches.push(promName);
      if (matches.length >= limit) {
        break;
      }
    }
  }

  return matches;
}

/*
 * Lightweight, synchronous PromQL syntax checks that catch the most common
 * authoring typos before the query ever hits the server: unbalanced
 * delimiters, unclosed quotes, invalid range durations, and rate()/increase()
 * calls missing a [duration] range selector.
 */
export function validatePromQLSyntax(
  query: string,
  translator?: Translator,
): Array<PromQLValidationIssue> {
  const trimmed: string = (query || "").trim();

  if (!trimmed) {
    return [];
  }

  const issues: Array<PromQLValidationIssue> = [];
  const stack: Array<{ char: string; expected: string }> = [];
  let inQuote: string | null = null;
  let isEscaped: boolean = false;
  let bracketStart: number = -1;

  for (let i: number = 0; i < trimmed.length; i++) {
    const ch: string = trimmed[i]!;

    if (inQuote) {
      if (isEscaped) {
        isEscaped = false;
        continue;
      }
      if (ch === "\\" && inQuote !== "`") {
        isEscaped = true;
        continue;
      }
      if (ch === inQuote) {
        inQuote = null;
      }
      continue;
    }

    if (ch === '"' || ch === "'" || ch === "`") {
      inQuote = ch;
      continue;
    }

    if (ch === "(") {
      stack.push({ char: "(", expected: ")" });
    } else if (ch === "{") {
      stack.push({ char: "{", expected: "}" });
    } else if (ch === "[") {
      stack.push({ char: "[", expected: "]" });
      bracketStart = i;
    } else if (ch === ")" || ch === "}" || ch === "]") {
      const top: { char: string; expected: string } | undefined = stack.pop();
      if (!top || top.expected !== ch) {
        issues.push({
          severity: "error",
          message: formatValidationTemplate(
            UNEXPECTED_CLOSING_MESSAGE,
            { char: ch },
            translator,
          ),
        });
        break;
      }

      if (ch === "]" && bracketStart >= 0) {
        const inner: string = trimmed.slice(bracketStart + 1, i).trim();
        if (!inner || !VALID_DURATION_SEGMENT.test(inner)) {
          issues.push({
            severity: "error",
            message: formatValidationTemplate(
              INVALID_RANGE_SELECTOR_MESSAGE,
              { selector: inner },
              translator,
            ),
          });
        }
        bracketStart = -1;
      }
    }
  }

  if (inQuote) {
    issues.push({
      severity: "error",
      message: formatValidationTemplate(
        UNCLOSED_STRING_MESSAGE,
        { quote: inQuote },
        translator,
      ),
    });
  }

  if (stack.length > 0 && issues.length === 0) {
    const unclosed: { char: string; expected: string } =
      stack[stack.length - 1]!;
    issues.push({
      severity: "error",
      message: formatValidationTemplate(
        MISSING_CLOSING_MESSAGE,
        { expected: unclosed.expected, opener: unclosed.char },
        translator,
      ),
    });
  }

  // Warn if a range function like rate() or increase() is called without any [...] selector.
  if (issues.length === 0) {
    const rangeFnPattern: RegExp = new RegExp(
      `\\b(${RANGE_FUNCTIONS.join("|")})\\s*\\(`,
      "i",
    );
    const match: RegExpMatchArray | null = trimmed.match(rangeFnPattern);
    if (match && !trimmed.includes("[")) {
      issues.push({
        severity: "warning",
        message: formatValidationTemplate(
          RANGE_VECTOR_REQUIRED_MESSAGE,
          { fn: match[1] || "" },
          translator,
        ),
      });
    }
  }

  return issues;
}

export function insertTokenIntoQuery(data: {
  currentQuery: string;
  token: string;
  mode?: "append" | "label" | undefined;
}): string {
  const existing: string = data.currentQuery || "";
  const token: string = data.token;

  if (!existing.trim()) {
    return data.mode === "label" ? `{${token}=""}` : token;
  }

  if (data.mode === "label") {
    const lastOpenBrace: number = existing.lastIndexOf("{");
    const lastCloseBrace: number = existing.lastIndexOf("}");
    if (lastOpenBrace >= 0 && lastCloseBrace > lastOpenBrace) {
      const inside: string = existing
        .slice(lastOpenBrace + 1, lastCloseBrace)
        .trim();
      const separator: string = inside.length > 0 ? ", " : "";
      return (
        existing.slice(0, lastCloseBrace) +
        `${separator}${token}=""` +
        existing.slice(lastCloseBrace)
      );
    }
    return `${existing.trimEnd()}{${token}=""}`;
  }

  const trailingSeparatorPattern: RegExp = /[\s([{,=]$/;
  const needsSpace: boolean =
    !trailingSeparatorPattern.test(existing) && !token.startsWith(" ");
  return `${existing}${needsSpace ? " " : ""}${token}`;
}
