import ProfileAggregationService, {
  FunctionListItem,
} from "../../Server/Services/ProfileAggregationService";
import { Statement } from "../../Server/Utils/AnalyticsDatabase/Statement";
import { JSONObject } from "../../Types/JSON";

/*
 * What ClickHouse answers a function list statement (ProfileFunctionsStatement,
 * #12518) with, worked out from the stack rows it would count - for unit
 * tests whose ClickHouse stand-in holds stack rows.
 *
 * The stacks are counted into functions by buildFunctionList, the count the
 * statement is proven against (App/Tests/Telemetry/ProfileFunctionsClickhouse
 * .test.ts), and each function is given its place in the list's sort and
 * among the own-code leaders, and how many stacks its service kept. Only the
 * functions the statement's WHERE keeps are answered, the counts as
 * ClickHouse writes them in JSON (a UInt64 as a string). The stack rows
 * stand in for the stack read's, so they are met in the order given:
 * heaviest first, as the read sorts them.
 */

type Sort = "selfValue" | "totalValue" | "sampleCount" | "ownValue";

export function isProfileFunctionsStatement(statement: Statement): boolean {
  return statement.query.includes(" AS sortRank");
}

function sortOf(statement: Statement): Sort {
  const match: RegExpMatchArray | null = statement.query.match(
    /OVER \((?:PARTITION BY serviceId )?ORDER BY (\w+) DESC[^)]*\) AS sortRank/,
  );

  if (!match) {
    throw new Error("Not a function list statement: no sortRank window.");
  }

  return match[1] as Sort;
}

// The statement's WHERE: how many functions the sort shows, and the leaders.
function cutOf(statement: Statement): { shown: number; leaders: number } {
  const match: RegExpMatchArray | null = statement.query.match(
    /WHERE sortRank <= \{(p\d+):Int32\} OR \(ownValue > 0 AND ownRank <= \{(p\d+):Int32\}\)/,
  );

  if (!match) {
    throw new Error("Not a function list statement: no cut.");
  }

  return {
    shown: Number(statement.query_params[match[1]!]),
    leaders: Number(statement.query_params[match[2]!]),
  };
}

function compare(
  sortBy: Sort,
): (a: FunctionListItem, b: FunctionListItem) => number {
  return (a: FunctionListItem, b: FunctionListItem): number => {
    switch (sortBy) {
      case "totalValue":
        return b.totalValue - a.totalValue;
      case "sampleCount":
        return b.sampleCount - a.sampleCount;
      case "ownValue":
        return b.ownValue - a.ownValue || b.selfValue - a.selfValue;
      default:
        return b.selfValue - a.selfValue;
    }
  };
}

function functionRowsOfStacks(data: {
  stacks: Array<JSONObject>;
  sortBy: Sort;
  shown: number;
  leaders: number;
  serviceId: string | undefined;
}): Array<JSONObject> {
  // Met in order, and a sort keeps a tie in the order the functions were met.
  const sorted: Array<FunctionListItem> =
    ProfileAggregationService.buildFunctionList(data.stacks).sort(
      compare(data.sortBy),
    );
  const byOwnTime: Array<FunctionListItem> = [...sorted].sort(
    (a: FunctionListItem, b: FunctionListItem): number => {
      return b.ownValue - a.ownValue;
    },
  );

  return sorted
    .map((item: FunctionListItem, index: number): JSONObject => {
      return {
        ...(data.serviceId !== undefined && { serviceId: data.serviceId }),
        functionName: item.functionName,
        fileName: item.fileName,
        lineNumber: item.lineNumber,
        frameType: item.frameType,
        selfValue: item.selfValue,
        totalValue: item.totalValue,
        sampleCount: String(item.sampleCount),
        ownValue: item.ownValue,
        sortRank: String(index + 1),
        ownRank: String(byOwnTime.indexOf(item) + 1),
        keptStacks: String(data.stacks.length),
      };
    })
    .filter((row: JSONObject): boolean => {
      return (
        Number(row["sortRank"]) <= data.shown ||
        (Number(row["ownValue"]) > 0 && Number(row["ownRank"]) <= data.leaders)
      );
    });
}

/*
 * The rows the statement answers for these stack rows: each service's apart
 * when it counts by service (each stack row then names its serviceId).
 */
export function profileFunctionRows(
  statement: Statement,
  stacks: Array<JSONObject>,
): Array<JSONObject> {
  const sortBy: Sort = sortOf(statement);
  const { shown, leaders } = cutOf(statement);

  if (!statement.query.includes("PARTITION BY serviceId")) {
    return functionRowsOfStacks({
      stacks,
      sortBy,
      shown,
      leaders,
      serviceId: undefined,
    });
  }

  const byService: Map<string, Array<JSONObject>> = new Map();

  for (const stack of stacks) {
    const serviceId: string = String(stack["serviceId"] || "");
    const serviceStacks: Array<JSONObject> = byService.get(serviceId) || [];

    serviceStacks.push(stack);
    byService.set(serviceId, serviceStacks);
  }

  return Array.from(byService.entries()).flatMap(
    ([serviceId, serviceStacks]: [string, Array<JSONObject>]) => {
      return functionRowsOfStacks({
        stacks: serviceStacks,
        sortBy,
        shown,
        leaders,
        serviceId,
      });
    },
  );
}
