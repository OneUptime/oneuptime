import ComponentCode, { RunOptions, RunReturnType } from "../../ComponentCode";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import { JSONObject, JSONValue } from "../../../../../Types/JSON";
import JSONFunctions from "../../../../../Types/JSONFunctions";
import ComponentMetadata, {
  Port,
} from "../../../../../Types/Workflow/Component";
import ComponentID from "../../../../../Types/Workflow/ComponentID";
import ForEachComponents, {
  ForEachOperation,
} from "../../../../../Types/Workflow/Components/ForEach";
import CaptureSpan from "../../../../Utils/Telemetry/CaptureSpan";

const DEFAULT_MAX_ITEMS: number = 100;
const HARD_MAX_ITEMS: number = 1000;

const parseItemsList: (raw: unknown) => Array<JSONValue> | null = (
  raw: unknown,
): Array<JSONValue> | null => {
  if (Array.isArray(raw)) {
    return raw as Array<JSONValue>;
  }

  if (raw === null || raw === undefined) {
    return [];
  }

  if (typeof raw === "string") {
    const trimmed: string = raw.trim();

    if (!trimmed) {
      return [];
    }

    if (trimmed.startsWith("[")) {
      try {
        const parsed: unknown = JSONFunctions.parse(trimmed);

        if (Array.isArray(parsed)) {
          return parsed as Array<JSONValue>;
        }
      } catch {
        return null;
      }
    }

    if (trimmed.includes("\n")) {
      return trimmed
        .split(/\r?\n/)
        .map((line: string): string => {
          return line.trim();
        })
        .filter((line: string): boolean => {
          return line.length > 0;
        });
    }

    if (trimmed.includes(",")) {
      return trimmed
        .split(",")
        .map((item: string): string => {
          return item.trim();
        })
        .filter((item: string): boolean => {
          return item.length > 0;
        });
    }

    return [trimmed];
  }

  return null;
};

const readPathFromItem: (
  item: unknown,
  path: string,
) => JSONValue | undefined = (
  item: unknown,
  path: string,
): JSONValue | undefined => {
  const cleanPath: string = path.trim();

  if (!cleanPath || cleanPath === "this") {
    return item as JSONValue;
  }

  const segments: Array<string> = cleanPath.split(".");
  let current: unknown = item;

  for (const segment of segments) {
    if (
      current === null ||
      current === undefined ||
      typeof current !== "object"
    ) {
      return undefined;
    }

    if (
      segment === "__proto__" ||
      segment === "prototype" ||
      segment === "constructor"
    ) {
      return undefined;
    }

    current = (current as Record<string, unknown>)[segment];
  }

  return current as JSONValue | undefined;
};

const formatValueAsText: (value: unknown) => string = (
  value: unknown,
): string => {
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

const renderItemTemplate: (
  template: string,
  item: JSONValue,
  index: number,
) => string = (template: string, item: JSONValue, index: number): string => {
  return template.replace(
    /\{\{\s*([^{}]+?)\s*\}\}/g,
    (_full: string, token: string): string => {
      const key: string = token.trim();

      if (key === "@index") {
        return String(index);
      }

      if (key === "this") {
        return formatValueAsText(item);
      }

      const resolved: JSONValue | undefined = readPathFromItem(item, key);
      return formatValueAsText(resolved);
    },
  );
};

const unescapeDelimiter: (raw: string) => string = (raw: string): string => {
  return raw.replace(/\\n/g, "\n").replace(/\\r/g, "\r").replace(/\\t/g, "\t");
};

export default class ForEach extends ComponentCode {
  public constructor() {
    super();

    const Component: ComponentMetadata | undefined = ForEachComponents.find(
      (i: ComponentMetadata) => {
        return i.id === ComponentID.ForEach;
      },
    );

    if (!Component) {
      throw new BadDataException("For Each component not found.");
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
    const emptyPort: Port | undefined = this.getMetadata().outPorts.find(
      (p: Port) => {
        return p.id === "empty";
      },
    );
    const errorPort: Port | undefined = this.getMetadata().outPorts.find(
      (p: Port) => {
        return p.id === "error";
      },
    );

    if (!successPort || !emptyPort || !errorPort) {
      throw options.onError(new BadDataException("For Each ports not found."));
    }

    const parsedItems: Array<JSONValue> | null = parseItemsList(args["items"]);

    if (parsedItems === null) {
      return {
        returnValues: {
          results: [],
          joined: "",
          count: 0,
          first: null,
          error: "Items List must be an array, JSON array, or delimited list.",
        },
        executePort: errorPort,
      };
    }

    const rawMax: number =
      args["max-items"] !== undefined && args["max-items"] !== null
        ? Number(args["max-items"])
        : DEFAULT_MAX_ITEMS;
    const maxItems: number = Number.isFinite(rawMax)
      ? Math.max(1, Math.min(HARD_MAX_ITEMS, Math.floor(rawMax)))
      : DEFAULT_MAX_ITEMS;

    const items: Array<JSONValue> = parsedItems.slice(0, maxItems);

    if (parsedItems.length > maxItems) {
      options.log(
        `For Each truncated input list from ${parsedItems.length} to ${maxItems} items.`,
      );
    }

    const operation: string = (
      args["operation"]?.toString().trim().toLowerCase() ||
      ForEachOperation.MapTemplate
    ).toString();

    let results: Array<JSONValue> = [];

    try {
      switch (operation) {
        case ForEachOperation.MapTemplate: {
          const template: string =
            args["template"] !== undefined && args["template"] !== null
              ? args["template"].toString()
              : "{{this}}";

          results = items.map((item: JSONValue, index: number): string => {
            return renderItemTemplate(template, item, index);
          });
          break;
        }

        case ForEachOperation.Pluck: {
          const fieldPath: string = args["field-path"]
            ? args["field-path"].toString().trim()
            : "";

          if (!fieldPath) {
            return {
              returnValues: {
                results: [],
                joined: "",
                count: 0,
                first: null,
                error: "Field Path is required for Extract Field.",
              },
              executePort: errorPort,
            };
          }

          results = items
            .map((item: JSONValue): JSONValue | undefined => {
              return readPathFromItem(item, fieldPath);
            })
            .filter((value: JSONValue | undefined): value is JSONValue => {
              return value !== undefined;
            });
          break;
        }

        case ForEachOperation.Filter: {
          const filterField: string = args["filter-field"]
            ? args["filter-field"].toString().trim()
            : "";
          const expectedValue: string =
            args["filter-value"] !== undefined && args["filter-value"] !== null
              ? args["filter-value"].toString()
              : "";

          results = items.filter((item: JSONValue): boolean => {
            const candidate: JSONValue | undefined = filterField
              ? readPathFromItem(item, filterField)
              : item;

            return formatValueAsText(candidate) === expectedValue;
          });
          break;
        }

        default:
          return {
            returnValues: {
              results: [],
              joined: "",
              count: 0,
              first: null,
              error: `Unsupported For Each operation: ${operation}`,
            },
            executePort: errorPort,
          };
      }
    } catch (err: unknown) {
      const message: string = err instanceof Error ? err.message : String(err);

      return {
        returnValues: {
          results: [],
          joined: "",
          count: 0,
          first: null,
          error: message,
        },
        executePort: errorPort,
      };
    }

    const rawDelimiter: string =
      args["delimiter"] !== undefined &&
      args["delimiter"] !== null &&
      args["delimiter"].toString() !== ""
        ? args["delimiter"].toString()
        : "\n";
    const delimiter: string = unescapeDelimiter(rawDelimiter);
    const joined: string = results
      .map((entry: JSONValue): string => {
        return formatValueAsText(entry);
      })
      .join(delimiter);

    return {
      returnValues: {
        results: results as unknown as JSONValue,
        joined,
        count: results.length,
        first: results.length > 0 ? results[0]! : null,
      },
      executePort: results.length > 0 ? successPort : emptyPort,
    };
  }
}
