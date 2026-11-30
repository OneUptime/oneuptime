import ComponentCode, { RunOptions, RunReturnType } from "../../ComponentCode";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import { JSONObject, JSONValue } from "../../../../../Types/JSON";
import JSONFunctions from "../../../../../Types/JSONFunctions";
import ComponentMetadata, {
  Port,
} from "../../../../../Types/Workflow/Component";
import ComponentID from "../../../../../Types/Workflow/ComponentID";
import TransformComponents, {
  TransformDateFormat,
  TransformOperation,
} from "../../../../../Types/Workflow/Components/Transform";
import LinearRegExp, {
  LinearRegExpMatch,
} from "../../../../../Utils/LinearRegExp/LinearRegExp";
import { getLinearRegExp } from "../../../../../Utils/LinearRegExp/PatternCache";
import CaptureSpan from "../../../../Utils/Telemetry/CaptureSpan";

const MAX_REGEX_PATTERN_LENGTH: number = 256;
const MAX_REGEX_INPUT_LENGTH: number = 100_000;
const NUMERIC_STRING_PATTERN: RegExp = /^-?\d+(\.\d+)?$/;

const isEmptyValue: (value: unknown) => boolean = (value: unknown): boolean => {
  if (value === null || value === undefined) {
    return true;
  }

  if (typeof value === "string") {
    return value.trim().length === 0;
  }

  if (Array.isArray(value)) {
    return value.length === 0;
  }

  return false;
};

const toText: (value: unknown) => string = (value: unknown): string => {
  if (value === null || value === undefined) {
    return "";
  }

  if (typeof value === "string") {
    return value;
  }

  if (typeof value === "number" || typeof value === "boolean") {
    return String(value);
  }

  try {
    return JSON.stringify(value);
  } catch {
    return String(value);
  }
};

const parseDateInput: (value: unknown) => Date | null = (
  value: unknown,
): Date | null => {
  if (value instanceof Date && !isNaN(value.getTime())) {
    return value;
  }

  if (typeof value === "number" && Number.isFinite(value)) {
    // Treat 10-digit epoch timestamps as seconds, larger as milliseconds.
    const ms: number = Math.abs(value) < 1e11 ? value * 1000 : value;
    const date: Date = new Date(ms);
    return isNaN(date.getTime()) ? null : date;
  }

  if (typeof value === "string") {
    const trimmed: string = value.trim();

    if (!trimmed) {
      return null;
    }

    if (NUMERIC_STRING_PATTERN.test(trimmed)) {
      return parseDateInput(Number(trimmed));
    }

    const parsed: Date = new Date(trimmed);
    return isNaN(parsed.getTime()) ? null : parsed;
  }

  return null;
};

const formatDateValue: (date: Date, format: string) => string | number = (
  date: Date,
  format: string,
): string | number => {
  const iso: string = date.toISOString();

  switch (format) {
    case TransformDateFormat.DateOnly:
      return iso.slice(0, 10);
    case TransformDateFormat.TimeOnly:
      return iso.slice(11, 19);
    case TransformDateFormat.UTC:
      return date.toUTCString();
    case TransformDateFormat.UnixSeconds:
      return Math.floor(date.getTime() / 1000);
    case TransformDateFormat.UnixMs:
      return date.getTime();
    case TransformDateFormat.ISO:
    default:
      return iso;
  }
};

const toArrayForJoin: (value: unknown) => Array<unknown> | null = (
  value: unknown,
): Array<unknown> | null => {
  if (Array.isArray(value)) {
    return value;
  }

  if (typeof value === "string") {
    const trimmed: string = value.trim();

    if (!trimmed) {
      return [];
    }

    try {
      const parsed: unknown = JSONFunctions.parse(trimmed);

      if (Array.isArray(parsed)) {
        return parsed;
      }
    } catch {
      // Fall through to wrap single text value.
    }

    return [value];
  }

  if (value === null || value === undefined) {
    return [];
  }

  return [value];
};

const unescapeDelimiter: (raw: string) => string = (raw: string): string => {
  return raw.replace(/\\n/g, "\n").replace(/\\r/g, "\r").replace(/\\t/g, "\t");
};

export default class TransformData extends ComponentCode {
  public constructor() {
    super();

    const Component: ComponentMetadata | undefined = TransformComponents.find(
      (i: ComponentMetadata) => {
        return i.id === ComponentID.TransformData;
      },
    );

    if (!Component) {
      throw new BadDataException("Transform Data component not found.");
    }

    this.setMetadata(Component);
  }

  @CaptureSpan()
  public override async run(
    args: JSONObject,
    options: RunOptions,
  ): Promise<RunReturnType> {
    const successPort: Port | undefined = this.getMetadata().outPorts.find(
      (p: Port) => {
        return p.id === "success";
      },
    );
    const errorPort: Port | undefined = this.getMetadata().outPorts.find(
      (p: Port) => {
        return p.id === "error";
      },
    );

    if (!successPort) {
      throw options.onError(new BadDataException("Success port not found."));
    }

    if (!errorPort) {
      throw options.onError(new BadDataException("Error port not found."));
    }

    const operation: string = (
      args["operation"]?.toString().trim().toLowerCase() ||
      TransformOperation.Default
    ).toString();
    const input: unknown = args["input"];

    try {
      switch (operation) {
        case TransformOperation.Default: {
          const fallback: JSONValue =
            args["fallback"] !== undefined && args["fallback"] !== null
              ? (args["fallback"] as JSONValue)
              : "";
          const hasValue: boolean = !isEmptyValue(input);
          const result: JSONValue = hasValue ? (input as JSONValue) : fallback;

          return {
            returnValues: {
              result,
              matched: hasValue,
            },
            executePort: successPort,
          };
        }

        case TransformOperation.FormatDate: {
          const parsed: Date | null = parseDateInput(input);

          if (!parsed) {
            return {
              returnValues: {
                result: "",
                matched: false,
                error: "Input Value could not be parsed as a valid date.",
              },
              executePort: errorPort,
            };
          }

          const format: string = (
            args["date-format"]?.toString().trim().toLowerCase() ||
            TransformDateFormat.ISO
          ).toString();

          return {
            returnValues: {
              result: formatDateValue(parsed, format),
              matched: true,
            },
            executePort: successPort,
          };
        }

        case TransformOperation.RegexExtract: {
          const pattern: string = args["pattern"]
            ? args["pattern"].toString()
            : "";

          if (!pattern) {
            return {
              returnValues: {
                result: "",
                matched: false,
                error: "Regular Expression Pattern is required.",
              },
              executePort: errorPort,
            };
          }

          if (pattern.length > MAX_REGEX_PATTERN_LENGTH) {
            return {
              returnValues: {
                result: "",
                matched: false,
                error: `Regular Expression Pattern cannot exceed ${MAX_REGEX_PATTERN_LENGTH} characters.`,
              },
              executePort: errorPort,
            };
          }

          const text: string = toText(input);

          if (text.length > MAX_REGEX_INPUT_LENGTH) {
            return {
              returnValues: {
                result: "",
                matched: false,
                error: `Input Value cannot exceed ${MAX_REGEX_INPUT_LENGTH} characters for regex extraction.`,
              },
              executePort: errorPort,
            };
          }

          const regex: LinearRegExp = getLinearRegExp(pattern, "", {
            captures: true,
            maxLength: MAX_REGEX_PATTERN_LENGTH,
          });
          const match: LinearRegExpMatch | null = regex.exec(text);

          if (!match) {
            return {
              returnValues: {
                result: "",
                matched: false,
              },
              executePort: successPort,
            };
          }

          const values: Array<string | undefined> = [
            match.value,
            ...match.captures,
          ];

          const rawGroup: unknown = args["group"];
          const requestedGroup: number | null =
            rawGroup !== undefined &&
            rawGroup !== null &&
            String(rawGroup).trim() !== ""
              ? Number(rawGroup)
              : null;

          const groupIndex: number =
            requestedGroup !== null &&
            Number.isInteger(requestedGroup) &&
            requestedGroup >= 0
              ? requestedGroup
              : values.length > 1
                ? 1
                : 0;

          return {
            returnValues: {
              result: values[groupIndex] ?? "",
              matched: true,
            },
            executePort: successPort,
          };
        }

        case TransformOperation.Replace: {
          const search: string = args["search"]
            ? args["search"].toString()
            : "";
          const replacement: string =
            args["replacement"] !== undefined && args["replacement"] !== null
              ? args["replacement"].toString()
              : "";
          const useRegex: boolean =
            args["use-regex"] === true ||
            String(args["use-regex"] || "").toLowerCase() === "true";

          if (!search) {
            return {
              returnValues: {
                result: toText(input),
                matched: false,
                error: "Find Text or Pattern is required.",
              },
              executePort: errorPort,
            };
          }

          const text: string = toText(input);

          if (useRegex) {
            if (search.length > MAX_REGEX_PATTERN_LENGTH) {
              return {
                returnValues: {
                  result: text,
                  matched: false,
                  error: `Pattern cannot exceed ${MAX_REGEX_PATTERN_LENGTH} characters.`,
                },
                executePort: errorPort,
              };
            }

            if (text.length > MAX_REGEX_INPUT_LENGTH) {
              return {
                returnValues: {
                  result: text,
                  matched: false,
                  error: `Input Value cannot exceed ${MAX_REGEX_INPUT_LENGTH} characters for regex replace.`,
                },
                executePort: errorPort,
              };
            }

            const regex: LinearRegExp = getLinearRegExp(search, "g", {
              maxLength: MAX_REGEX_PATTERN_LENGTH,
            });
            const matched: boolean = regex.test(text);

            return {
              returnValues: {
                result: matched
                  ? regex.replace(text, (): string => {
                      return replacement;
                    })
                  : text,
                matched,
              },
              executePort: successPort,
            };
          }

          const matched: boolean = text.includes(search);

          return {
            returnValues: {
              result: text.split(search).join(replacement),
              matched,
            },
            executePort: successPort,
          };
        }

        case TransformOperation.Split: {
          const text: string = toText(input);
          const rawDelimiter: string =
            args["delimiter"] !== undefined &&
            args["delimiter"] !== null &&
            args["delimiter"].toString() !== ""
              ? args["delimiter"].toString()
              : ",";
          const delimiter: string = unescapeDelimiter(rawDelimiter);
          const parts: Array<string> =
            text.length === 0
              ? []
              : text.split(delimiter).map((part: string): string => {
                  return part.trim();
                });

          return {
            returnValues: {
              result: parts as unknown as JSONValue,
              matched: parts.length > 0,
            },
            executePort: successPort,
          };
        }

        case TransformOperation.Join: {
          const list: Array<unknown> | null = toArrayForJoin(input);
          const rawDelimiter: string =
            args["join-delimiter"] !== undefined &&
            args["join-delimiter"] !== null &&
            args["join-delimiter"].toString() !== ""
              ? args["join-delimiter"].toString()
              : ", ";
          const delimiter: string = unescapeDelimiter(rawDelimiter);
          const joined: string = (list || [])
            .map((item: unknown): string => {
              return toText(item);
            })
            .join(delimiter);

          return {
            returnValues: {
              result: joined,
              matched: (list || []).length > 0,
            },
            executePort: successPort,
          };
        }

        case TransformOperation.Lowercase: {
          const text: string = toText(input);
          return {
            returnValues: {
              result: text.toLowerCase(),
              matched: text.length > 0,
            },
            executePort: successPort,
          };
        }

        case TransformOperation.Uppercase: {
          const text: string = toText(input);
          return {
            returnValues: {
              result: text.toUpperCase(),
              matched: text.length > 0,
            },
            executePort: successPort,
          };
        }

        case TransformOperation.Trim: {
          const text: string = toText(input);
          return {
            returnValues: {
              result: text.trim(),
              matched: text.length > 0,
            },
            executePort: successPort,
          };
        }

        default:
          return {
            returnValues: {
              result: "",
              matched: false,
              error: `Unsupported transform operation: ${operation}`,
            },
            executePort: errorPort,
          };
      }
    } catch (err: unknown) {
      const message: string = err instanceof Error ? err.message : String(err);
      options.log(`Transform Data failed: ${message}`);

      return {
        returnValues: {
          result: "",
          matched: false,
          error: message,
        },
        executePort: errorPort,
      };
    }
  }
}
