import path from "path";
import ts from "typescript";

/*
 * THE CLICKHOUSE PARAMETERS OF THE SERVER CODE THAT CARRY A PERSONAL VALUE
 * (issues #11622, #11623), read from its syntax tree.
 *
 * A statement's parameter is an object literal with a `type:
 * TableColumnType.X` and a `value:` (Server/Utils/AnalyticsDatabase/
 * Statement). One carries a personal value when its value names one - an
 * address or its spellings, an email, a scrub rule's token, a case's
 * observables or the needles and patterns made of them, a threat intel
 * indicator, a watchlist's entries, a data type's own pattern - by the
 * names this code base gives them (PERSONAL_NAMES), or is made by a
 * function that makes one (PERSONAL_SOURCES). Such a parameter must be
 * kept out of ClickHouse's records: `keepOutOfPlan` or `readByIndex` on it
 * (sendAsHex alone is not enough: each shard of a Distributed table writes
 * the folded text down), or the value bound through a helper that keeps it
 * out (keptOutList, textParam, HashedAddressSearch.listParameter), which
 * builds no such literal at the call.
 */

export interface PersonalValueParameter {
  // The repository-relative path.
  file: string;
  line: number;
  // The value's expression, its white space collapsed.
  value: string;
  // Whether the parameter is kept out of ClickHouse's records.
  keptOut: boolean;
}

/*
 * The names a personal value goes by in this code base: a variable, a
 * parameter or a property holding one.
 */
export const PERSONAL_NAMES: ReadonlySet<string> = new Set<string>([
  // Addresses, as a person or a case gives them, and the spellings a record may hold them in.
  "address",
  "addresses",
  "spelling",
  "spellings",
  "ipAddress",
  "clientAddress",
  // People, and the key Real User Monitoring knows a signed-in person by.
  "email",
  "emails",
  "emailAddress",
  "identifiedUserKey",
  "identifiedUserKeys",
  "userKey",
  // A scrub rule's keyed tokens, and a text with them in place of its addresses.
  "token",
  "tokens",
  "hashed",
  "hashedForm",
  // A case's values, as "In your logs and traces" searches for them.
  "needles",
  "messagePattern",
  "observable",
  "observables",
  // Threat intel.
  "indicatorValue",
  "indicatorValues",
  // A watchlist's entries.
  "exactValues",
  // A data type's detectors, a project's own among them, as one RE2 expression.
  "prefilter",
]);

/*
 * Names that are a personal value only in some of the code: in Data
 * Security's reads a metric's name is the value a detector may have found
 * something in (a name built from a user's email); everywhere else it is
 * the key a person charts or a monitor reads.
 */
export const PERSONAL_NAMES_UNDER: ReadonlyArray<{
  folder: string;
  names: ReadonlySet<string>;
}> = [
  {
    folder: "packages/Common/Server/Utils/DataSecurity/",
    names: new Set<string>(["metricName"]),
  },
];

// Functions whose result is a personal value.
export const PERSONAL_SOURCES: ReadonlySet<string> = new Set<string>([
  "getAddressRequestSpellings",
  "getSecurityAddressSpellings",
  "getObservableSearchValues",
  "getLogJsonClientNeedles",
  "getThreatIntelAddressValues",
  "allNeedles",
  "allSpellings",
  "hashedFormOf",
  "ofIpAddress",
  "withHashedForms",
]);

// The parameter types a text is sent as.
const TEXT_TYPES: ReadonlySet<string> = new Set<string>([
  "TableColumnType.Text",
  "TableColumnType.ArrayText",
]);

// What keeps a parameter out of ClickHouse's records.
const KEPT_OUT_PROPERTIES: ReadonlySet<string> = new Set<string>([
  "keepOutOfPlan",
  "readByIndex",
]);

function propertyName(property: ts.ObjectLiteralElementLike): string | null {
  if (
    (ts.isPropertyAssignment(property) ||
      ts.isShorthandPropertyAssignment(property)) &&
    ts.isIdentifier(property.name)
  ) {
    return property.name.text;
  }

  return null;
}

function propertyValue(
  property: ts.ObjectLiteralElementLike,
): ts.Expression | null {
  if (ts.isPropertyAssignment(property)) {
    return property.initializer;
  }

  if (ts.isShorthandPropertyAssignment(property)) {
    return property.name;
  }

  return null;
}

// Every name an expression reads: identifiers, and the names of the properties it reads.
function namesIn(expression: ts.Node): Array<string> {
  const names: Array<string> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (ts.isIdentifier(node)) {
      names.push(node.text);
    }

    ts.forEachChild(node, visit);
  };

  visit(expression);

  return names;
}

export function isPersonalValueExpression(
  file: string,
  expression: ts.Expression,
): boolean {
  const scoped: Set<string> = new Set<string>();

  for (const { folder, names } of PERSONAL_NAMES_UNDER) {
    if (file.startsWith(folder)) {
      for (const name of names) {
        scoped.add(name);
      }
    }
  }

  return namesIn(expression).some((name: string): boolean => {
    return (
      PERSONAL_NAMES.has(name) || scoped.has(name) || PERSONAL_SOURCES.has(name)
    );
  });
}

/*
 * The parameters of a source file that carry a personal value: each
 * StatementParameter literal whose value names one, and whether it is kept
 * out of ClickHouse's records.
 */
export function findPersonalValueParameters(
  file: string,
  sourceText: string,
): Array<PersonalValueParameter> {
  if (!sourceText.includes("TableColumnType.")) {
    return [];
  }

  const source: ts.SourceFile = ts.createSourceFile(
    path.basename(file),
    sourceText,
    ts.ScriptTarget.Latest,
    true,
  );
  const found: Array<PersonalValueParameter> = [];

  const visit: (node: ts.Node) => void = (node: ts.Node): void => {
    if (ts.isObjectLiteralExpression(node)) {
      const properties: Map<string, ts.ObjectLiteralElementLike> = new Map();

      for (const property of node.properties) {
        const name: string | null = propertyName(property);

        if (name) {
          properties.set(name, property);
        }
      }

      const type: ts.Expression | null = properties.has("type")
        ? propertyValue(properties.get("type")!)
        : null;
      const value: ts.Expression | null = properties.has("value")
        ? propertyValue(properties.get("value")!)
        : null;

      // Only text holds a person's value: a count or a date made from one does not.
      if (
        type &&
        value &&
        TEXT_TYPES.has(type.getText(source)) &&
        isPersonalValueExpression(file, value)
      ) {
        found.push({
          file,
          line:
            source.getLineAndCharacterOfPosition(node.getStart(source)).line +
            1,
          value: value.getText(source).replace(/\s+/g, " "),
          keptOut: [...KEPT_OUT_PROPERTIES].some((name: string): boolean => {
            const keptOut: ts.Expression | null = properties.has(name)
              ? propertyValue(properties.get(name)!)
              : null;

            // Set to a condition, it is the read's own choice; set to false, it is not kept out.
            return (
              keptOut !== null && keptOut.kind !== ts.SyntaxKind.FalseKeyword
            );
          }),
        });
      }
    }

    ts.forEachChild(node, visit);
  };

  visit(source);

  return found;
}
