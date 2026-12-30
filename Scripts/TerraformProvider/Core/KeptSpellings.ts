import { TerraformAttribute } from "./Types";

/*
 * TEXTS THAT ONEUPTIME KEEPS IN A SPELLING OF ITS OWN
 * (OneUptime/oneuptime#18815).
 *
 * Every text a configuration writes gets the plan modifier KeepSpelling, and
 * its resource the steps after a create, an update and a read
 * (StaticFiles/spelling.go): the state holds the text as the configuration
 * writes it, whatever spelling OneUptime answers it in. That needs no entry
 * here, so a new column has it from its first day.
 *
 * What is told here is the text's kind, by which spelling.go knows what
 * OneUptime keeps for a text it has not answered yet: right after an import,
 * and when a configuration changes a text's spelling only. The spec tells it
 * by the column's type. The columns of KEPT_BY_COLUMN are plain text to the
 * spec, and OneUptime reads each as something more. The ID of a record is an
 * "ID", a text of no kind is "Text", and a secret one is "Secret", which
 * counts to its last character.
 *
 * StaticFiles/testdata/kept_spellings.json holds what OneUptime keeps for a
 * text of each kind. The server's test (ou-domain-core's
 * kept_spellings_tests.rs) and the provider's (StaticFiles/spelling_test.go)
 * both read it.
 */

// The spec's x-oneuptime-type of a text that OneUptime rewrites.
const KEPT_BY_TYPE: ReadonlyArray<string> = ["Email", "Phone", "URL"];

// By table and column.
const KEPT_BY_COLUMN: Readonly<Record<string, string>> = {
  "DashboardDomain.subdomain": "Subdomain",
  "FormDomain.subdomain": "Subdomain",
  "OpenStackCloud.authUrl": "KeystoneAddress",
  "StatusPageDomain.subdomain": "Subdomain",
  "VMwareVCenter.vcenterUrl": "VCenterAddress",
};

// The kind that a column's type gives it, from its schema in the spec.
export function getKindOfType(prop: any): string | undefined {
  const typeName: unknown =
    prop?.["x-oneuptime-type"] || prop?.example?.["_type"];

  return typeof typeName === "string" && KEPT_BY_TYPE.includes(typeName)
    ? typeName
    : undefined;
}

export function getKindOfColumn(
  tableName: string,
  columnName: string,
): string | undefined {
  return KEPT_BY_COLUMN[`${tableName}.${columnName}`];
}

/*
 * The kind of text an attribute is, for the attributes whose spelling the
 * state keeps: each one a configuration writes that is text to OneUptime.
 * Null for what is compared in a way of its own (a time, a permission, a
 * JSON value, a person), for a value of a fixed list, for what a delete does,
 * and for what OneUptime alone writes once the record exists.
 */
export function getSpellingKind(
  name: string,
  attr: TerraformAttribute,
): string | null {
  const isWritten: boolean = Boolean(attr.optional || attr.required);
  const isOther: boolean =
    attr.type !== "string" ||
    ["id", "project_id", "projectId"].includes(name) ||
    attr.serverOwned === "after-create" ||
    Boolean(
      attr.isDateTime ||
        attr.isPermission ||
        (attr.isComplexObject && !attr.isWrappedScalar) ||
        attr.person ||
        attr.personEmailOf ||
        attr.deleteChoice ||
        attr.enumValues?.length,
    );

  if (!isWritten || isOther) {
    return null;
  }
  if (attr.keptAs) {
    return attr.keptAs;
  }
  if (attr.relation || attr.format === "uuid") {
    return "ID";
  }
  return attr.sensitive ? "Secret" : "Text";
}

// The file's name, in StaticFiles/testdata and in the provider's own testdata.
export const KEPT_SPELLINGS_FILE: string = "kept_spellings.json";
