import { JSONArray, JSONObject } from "../../Types/JSON";
import Json2Csv from "json2csv";

/*
 * Leading characters that spreadsheet applications (Excel, LibreOffice Calc,
 * Google Sheets) interpret as formulas or control prefixes when opening a CSV
 * export. Prefixing string cells with a single quote neutralizes formula
 * execution while preserving numbers and plain text verbatim.
 */
const CSV_FORMULA_PREFIX_REGEX: RegExp = /^[=+\-@\t\r]/;

function sanitizeCsvRow(row: JSONObject): JSONObject {
  const sanitized: JSONObject = {};

  for (const [key, value] of Object.entries(row)) {
    if (typeof value === "string" && CSV_FORMULA_PREFIX_REGEX.test(value)) {
      sanitized[key] = `'${value}`;
    } else {
      sanitized[key] = value;
    }
  }

  return sanitized;
}

export default {
  ToCsv: (json: JSONArray): string => {
    if (json.length === 0) {
      throw new Error("Cannot convert to CSV when the object length is 0");
    }
    const fields: Array<string> = Object.keys(json[0] || {});
    const sanitizedRows: JSONArray = json.map((item: JSONObject) => {
      return item && typeof item === "object" ? sanitizeCsvRow(item) : item;
    });
    const opts: JSONObject = { fields };
    const parser: Json2Csv.Parser<JSONArray> = new Json2Csv.Parser(opts);
    return parser.parse(sanitizedRows);
  },
};
