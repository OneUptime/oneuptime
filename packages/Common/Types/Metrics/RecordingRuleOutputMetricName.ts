import {
  KeyFormat,
  makeKeyFromName,
  makeUniqueKeyFromName,
} from "../../Utils/KeyFromName";
import {
  readRefusalValues,
  RefusalWithValues,
} from "../Exception/RefusalWithValues";
import { translationKey } from "../Translator";

/*
 * The metric a recording rule writes: its Output Metric Name.
 *
 * Nobody has to type one. It is made from the rule's name - "HTTP 5xx error
 * rate" writes http_5xx_error_rate - by the form while the name is typed and
 * by the server when a create leaves it out. Someone who wants a particular
 * name ("http.server.error_rate") still sets it, on create or later.
 *
 * Underscores, as metric names are written in OpenTelemetry and Prometheus
 * alike. Metric, trace and log recording rules write into the same metric
 * store, so a made name is kept clear of every rule of the project, of all
 * three kinds: two rules writing one series would mix their data. A name
 * someone typed is held to the same rule (#18721): the server refuses one
 * another rule has, where a rule is saved or switched on.
 *
 * Pure, so the dashboard and the server make the same name from the same
 * rule name.
 */

export const RECORDING_RULE_OUTPUT_METRIC_NAME_MAX_LENGTH: number = 64;

/*
 * What a rule name with nothing usable in it becomes ("!!!", or a name
 * written wholly in a script with no Latin transliteration).
 */
export const RECORDING_RULE_OUTPUT_METRIC_NAME_FALLBACK: string =
  "recording_rule";

// How Utils/KeyFromName makes an output metric name from a rule's name.
export const RECORDING_RULE_OUTPUT_METRIC_NAME_FORMAT: KeyFormat = {
  separator: "_",
  maxLength: RECORDING_RULE_OUTPUT_METRIC_NAME_MAX_LENGTH,
  fallback: RECORDING_RULE_OUTPUT_METRIC_NAME_FALLBACK,
};

export type GetOutputMetricNameFromRuleNameFunction = (
  ruleName: string,
) => string;

/**
 * The metric a rule of this name writes when no other rule of the project
 * writes it: "HTTP 5xx error rate" -> "http_5xx_error_rate".
 */
export const getOutputMetricNameFromRuleName: GetOutputMetricNameFromRuleNameFunction =
  (ruleName: string): string => {
    return makeKeyFromName(ruleName, RECORDING_RULE_OUTPUT_METRIC_NAME_FORMAT);
  };

export type GenerateOutputMetricNameFunction = (data: {
  ruleName: string;
  // The output metric names the project's recording rules, of every kind, write.
  existingNames: Iterable<string | null | undefined>;
}) => string;

/**
 * The output metric name for a new rule created without one: its name's,
 * or the first of name_2, name_3, ... that no other rule writes.
 */
export const generateOutputMetricName: GenerateOutputMetricNameFunction =
  (data: {
    ruleName: string;
    existingNames: Iterable<string | null | undefined>;
  }): string => {
    return makeUniqueKeyFromName({
      name: data.ruleName,
      existingKeys: data.existingNames,
      format: RECORDING_RULE_OUTPUT_METRIC_NAME_FORMAT,
    });
  };

/*
 * AN OUTPUT METRIC NAME ANOTHER RECORDING RULE OF THE PROJECT HAS (#18721).
 *
 * The other rule may be of any of the three kinds, so the sentence says
 * which kind it is, and its name. Kept as templates (RefusalWithValues): the
 * server answers in English, and the Dashboard says the sentence in the
 * reader's language, under the form's Output Metric Name.
 */
export const OUTPUT_METRIC_NAME_TAKEN_REFUSAL: RefusalWithValues = {
  template: translationKey(
    'The {{kind}} "{{rule}}" already has the output metric name {{metric}}. Give this rule another one, so that the numbers of the two rules do not mix.',
  ),
  terms: [],
  kindTerms: ["kind"],
};

// For whoever may not read the other rule: it is not named.
export const OUTPUT_METRIC_NAME_TAKEN_BY_ANOTHER_REFUSAL: RefusalWithValues = {
  template: translationKey(
    "Another recording rule of this project already has the output metric name {{metric}}. Give this rule another one, so that the numbers of the two rules do not mix.",
  ),
  terms: [],
};

export const OUTPUT_METRIC_NAME_TAKEN_REFUSALS: ReadonlyArray<RefusalWithValues> =
  [
    OUTPUT_METRIC_NAME_TAKEN_REFUSAL,
    OUTPUT_METRIC_NAME_TAKEN_BY_ANOTHER_REFUSAL,
  ];

// Whether the server refused a rule because another one has its metric's name.
export const isOutputMetricNameTakenRefusal: (message: string) => boolean = (
  message: string,
): boolean => {
  return OUTPUT_METRIC_NAME_TAKEN_REFUSALS.some(
    (refusal: RefusalWithValues): boolean => {
      return readRefusalValues(refusal, message) !== null;
    },
  );
};

/*
 * The name as the metric store has it: without the spaces around it, and
 * with its capital letters, so "Orders" and "orders" are two metrics.
 */
export const getStoredOutputMetricName: (name: unknown) => string = (
  name: unknown,
): string => {
  return typeof name === "string" ? name.trim() : "";
};
