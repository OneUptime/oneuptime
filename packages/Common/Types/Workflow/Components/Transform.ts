import IconProp from "../../Icon/IconProp";
import ComponentID from "../ComponentID";
import ComponentMetadata, {
  ComponentInputType,
  ComponentType,
} from "../Component";
import { translationKey } from "../../Translator";

export enum TransformOperation {
  Default = "default",
  FormatDate = "format-date",
  RegexExtract = "regex-extract",
  Replace = "replace",
  Split = "split",
  Join = "join",
  Lowercase = "lowercase",
  Uppercase = "uppercase",
  Trim = "trim",
}

export enum TransformDateFormat {
  ISO = "iso",
  DateOnly = "date-only",
  TimeOnly = "time-only",
  UTC = "utc",
  UnixSeconds = "unix-seconds",
  UnixMs = "unix-ms",
}

const components: Array<ComponentMetadata> = [
  {
    id: ComponentID.TransformData,
    title: translationKey("Transform Data"),
    category: translationKey("Utils"),
    description: translationKey(
      "Format dates, extract text with regex, find and replace, split or join lists, or apply a default value without writing JavaScript.",
    ),
    iconProp: IconProp.AdjustmentsHorizontal,
    componentType: ComponentType.Component,
    arguments: [
      {
        id: "operation",
        name: translationKey("Operation"),
        description: translationKey("How to transform the input value."),
        type: ComponentInputType.Choice,
        required: true,
        choices: [
          {
            value: TransformOperation.Default,
            label: translationKey("Default / Fallback"),
            description: translationKey(
              "Use the fallback value when the input is empty.",
            ),
          },
          {
            value: TransformOperation.FormatDate,
            label: translationKey("Format Date"),
            description: translationKey(
              "Format a date or timestamp as ISO, UTC, date-only, time-only, or Unix time.",
            ),
          },
          {
            value: TransformOperation.RegexExtract,
            label: translationKey("Regex Extract"),
            description: translationKey(
              "Extract matching text or a capture group with a regular expression.",
            ),
          },
          {
            value: TransformOperation.Replace,
            label: translationKey("Find and Replace"),
            description: translationKey(
              "Replace text or a regular expression pattern.",
            ),
          },
          {
            value: TransformOperation.Split,
            label: translationKey("Split Text"),
            description: translationKey(
              "Split text into a list using a delimiter.",
            ),
          },
          {
            value: TransformOperation.Join,
            label: translationKey("Join List"),
            description: translationKey(
              "Join a list of values into a single text string.",
            ),
          },
          {
            value: TransformOperation.Lowercase,
            label: translationKey("Lowercase"),
            description: translationKey("Convert text to lowercase."),
          },
          {
            value: TransformOperation.Uppercase,
            label: translationKey("Uppercase"),
            description: translationKey("Convert text to uppercase."),
          },
          {
            value: TransformOperation.Trim,
            label: translationKey("Trim Whitespace"),
            description: translationKey(
              "Remove leading and trailing spaces and line breaks.",
            ),
          },
        ],
      },
      {
        id: "input",
        name: translationKey("Input Value"),
        description: translationKey(
          "The value from an earlier step or variable to transform.",
        ),
        type: ComponentInputType.AnyValue,
        required: false,
        placeholder: "{{local.components.webhook-1.returnValues.request-body}}",
      },
      {
        id: "fallback",
        name: translationKey("Fallback Value"),
        description: translationKey(
          "Returned when Input Value is empty, null, or blank.",
        ),
        type: ComponentInputType.Text,
        required: false,
        placeholder: "Unknown",
        shownWhen: {
          argumentId: "operation",
          values: [TransformOperation.Default],
          includesEmpty: true,
        },
      },
      {
        id: "date-format",
        name: translationKey("Date Format"),
        description: translationKey("Output format for the parsed date."),
        type: ComponentInputType.Choice,
        required: false,
        choices: [
          {
            value: TransformDateFormat.ISO,
            label: translationKey("ISO 8601"),
            description: translationKey(
              "Standard ISO timestamp, such as 2026-05-01T14:30:00.000Z.",
            ),
          },
          {
            value: TransformDateFormat.DateOnly,
            label: translationKey("Date Only (YYYY-MM-DD)"),
            description: translationKey("UTC calendar date."),
          },
          {
            value: TransformDateFormat.TimeOnly,
            label: translationKey("Time Only (HH:MM:SS)"),
            description: translationKey("UTC time of day."),
          },
          {
            value: TransformDateFormat.UTC,
            label: translationKey("UTC Readable"),
            description: translationKey("Human-readable UTC date and time."),
          },
          {
            value: TransformDateFormat.UnixSeconds,
            label: translationKey("Unix Timestamp (Seconds)"),
            description: translationKey("Whole seconds since 1970-01-01 UTC."),
          },
          {
            value: TransformDateFormat.UnixMs,
            label: translationKey("Unix Timestamp (Milliseconds)"),
            description: translationKey("Milliseconds since 1970-01-01 UTC."),
          },
        ],
        shownWhen: {
          argumentId: "operation",
          values: [TransformOperation.FormatDate],
        },
      },
      {
        id: "pattern",
        name: translationKey("Regular Expression Pattern"),
        description: translationKey(
          "Regular expression to match against Input Value.",
        ),
        type: ComponentInputType.Text,
        required: true,
        placeholder: "INC-(\\d+)",
        shownWhen: {
          argumentId: "operation",
          values: [TransformOperation.RegexExtract],
        },
      },
      {
        id: "group",
        name: translationKey("Capture Group Index"),
        description: translationKey(
          "Group index to return (0 for the full match, 1 for the first capture group). Defaults to 1 when groups exist, otherwise 0.",
        ),
        type: ComponentInputType.Number,
        required: false,
        isAdvanced: true,
        placeholder: "1",
        shownWhen: {
          argumentId: "operation",
          values: [TransformOperation.RegexExtract],
        },
      },
      {
        id: "search",
        name: translationKey("Find Text or Pattern"),
        description: translationKey("Text or pattern to replace."),
        type: ComponentInputType.Text,
        required: true,
        placeholder: "old-value",
        shownWhen: {
          argumentId: "operation",
          values: [TransformOperation.Replace],
        },
      },
      {
        id: "replacement",
        name: translationKey("Replace With"),
        description: translationKey("Replacement text."),
        type: ComponentInputType.Text,
        required: false,
        placeholder: "new-value",
        shownWhen: {
          argumentId: "operation",
          values: [TransformOperation.Replace],
        },
      },
      {
        id: "use-regex",
        name: translationKey("Use Regular Expression"),
        description: translationKey(
          "Treat Find Text or Pattern as a regular expression.",
        ),
        type: ComponentInputType.Boolean,
        required: false,
        isAdvanced: true,
        shownWhen: {
          argumentId: "operation",
          values: [TransformOperation.Replace],
        },
      },
      {
        id: "delimiter",
        name: translationKey("Split Delimiter"),
        description: translationKey(
          "Separator used to split Input Value into a list. Defaults to a comma.",
        ),
        type: ComponentInputType.Text,
        required: false,
        placeholder: ",",
        shownWhen: {
          argumentId: "operation",
          values: [TransformOperation.Split],
        },
      },
      {
        id: "join-delimiter",
        name: translationKey("Join Delimiter"),
        description: translationKey(
          "Separator inserted between list items. Defaults to a comma and space.",
        ),
        type: ComponentInputType.Text,
        required: false,
        placeholder: ", ",
        shownWhen: {
          argumentId: "operation",
          values: [TransformOperation.Join],
        },
      },
    ],
    returnValues: [
      {
        id: "result",
        name: translationKey("Result"),
        description: translationKey("The transformed value."),
        type: ComponentInputType.AnyValue,
        required: false,
      },
      {
        id: "matched",
        name: translationKey("Matched"),
        description: translationKey(
          "True when the operation matched or transformed a non-empty value.",
        ),
        type: ComponentInputType.Boolean,
        required: false,
      },
      {
        id: "error",
        name: translationKey("Error"),
        description: translationKey("Error, if there is any."),
        type: ComponentInputType.Text,
        required: false,
      },
    ],
    inPorts: [
      {
        title: translationKey("In"),
        description: translationKey(
          "Please connect components to this port for this component to work.",
        ),
        id: "in",
      },
    ],
    outPorts: [
      {
        title: translationKey("Success"),
        description: translationKey(
          "Executed when the transformation succeeds.",
        ),
        id: "success",
      },
      {
        title: translationKey("Error"),
        description: translationKey(
          "Executed when the input or pattern is invalid.",
        ),
        id: "error",
      },
    ],
  },
];

export default components;
