import { MembershipKind } from "Common/Utils/DeveloperDocs/PeopleByEmail";
import { ListOrderFacts } from "Common/Utils/DeveloperDocs/ListOrderFacts";

export interface TerraformProviderConfig {
  outputDir: string;
  providerName: string;
  providerVersion: string;
  goModuleName: string;
}

export interface OpenAPIOperation {
  operationId: string;
  method: string;
  path: string;
  summary?: string;
  description?: string;
  tags?: string[];
  parameters?: OpenAPIParameter[];
  requestBody?: OpenAPIRequestBody;
  responses?: Record<string, OpenAPIResponse>;
}

export interface OpenAPIParameter {
  name: string;
  in: "query" | "path" | "header" | "cookie";
  required?: boolean;
  schema: OpenAPISchema;
  description?: string;
}

export interface OpenAPIRequestBody {
  content: Record<string, OpenAPIMediaType>;
  required?: boolean;
  description?: string;
}

export interface OpenAPIResponse {
  description: string;
  content?: Record<string, OpenAPIMediaType>;
}

export interface OpenAPIMediaType {
  schema: OpenAPISchema;
}

export interface OpenAPISchema {
  type?: string | string[];
  format?: string;
  properties?: Record<string, OpenAPISchema>;
  items?: OpenAPISchema;
  required?: string[];
  description?: string;
  example?: any;
  enum?: any[];
  $ref?: string;
}

export interface OpenAPISpec {
  openapi: string;
  info: {
    title: string;
    version: string;
    description?: string;
  };
  servers: Array<{
    url: string;
    description?: string;
  }>;
  paths: Record<string, Record<string, OpenAPIOperation>>;
  components?: {
    schemas?: Record<string, OpenAPISchema>;
    securitySchemes?: Record<string, any>;
  };
  tags?: Array<{
    name: string;
    description?: string;
    /*
     * The names the model had before it was renamed (TableMetadata's
     * formerSingularName): the first is kept as a deprecated alias.
     */
    "x-former-names"?: Array<string>;
    // The model's table: two models can share a singular name, so a tag's.
    "x-oneuptime-table"?: string;
    /*
     * A telemetry table's (logs, spans, metrics...): records the product
     * keeps for a while, which the provider reads but never manages.
     */
    "x-oneuptime-telemetry"?: boolean;
    /*
     * A drag-ordered list's (@ListOrderColumn): which column numbers a row,
     * and what a write of it does (Common/Utils/DeveloperDocs/
     * ListOrderFacts). The resource's page says so in its Order section.
     */
    "x-oneuptime-list-order"?: ListOrderFacts;
  }>;
}

/*
 * The resource or data source a relation attribute points at, from the
 * spec's x-oneuptime-relation: `name` is its Terraform name (without the
 * provider prefix).
 */
export interface TerraformRelation {
  name: string;
  isList: boolean;
  /*
   * A type with a data source and no resource - a record OneUptime makes
   * itself, such as an AI run or a scan: its ID is read with the data
   * source, never referred to as a resource's.
   */
  dataSourceOnly?: boolean;
}

export interface TerraformResource {
  name: string;
  /*
   * The model's table name (TeamMember for team_member), from its schemas'
   * names: what Common's rules for clients are keyed by.
   */
  tableName?: string | undefined;
  /*
   * The name this resource had before type names kept mixed-case words whole
   * (io_t_fleet for iot_fleet). Still registered, as a deprecated alias, so
   * configurations that use it keep working.
   */
  legacyName?: string | undefined;
  /*
   * A name this resource had that another resource has now (the link of a
   * status page and a subscriber notification template, whose name is the
   * template's): no alias can keep it, so a moved block brings state across
   * from it instead.
   */
  movedFrom?: string | undefined;
  /*
   * A drag-ordered list's facts, from its tag (x-oneuptime-list-order): its
   * page gets an Order section, and the number attribute links to it.
   */
  listOrder?: ListOrderFacts | undefined;
  goTypeName: string;
  description?: string; // Human description from the spec's tag (model tableDescription)
  operations: {
    create?: OpenAPIOperation;
    read?: OpenAPIOperation;
    update?: OpenAPIOperation;
    delete?: OpenAPIOperation;
    list?: OpenAPIOperation;
  };
  schema: Record<string, TerraformAttribute>;
  operationSchemas?: {
    create?: Record<string, TerraformAttribute>;
    update?: Record<string, TerraformAttribute>;
    read?: Record<string, TerraformAttribute>;
  };
  /*
   * A row imported by what it joins and who or what joins it -
   * `<team_id>/<email address or user id>`, `<monitor_id>/<team_id>` - as
   * well as by its own ID.
   */
  membershipImport?: TerraformMembershipImport | undefined;
  /*
   * What a delete of the record says besides its ID
   * (Common/Utils/DeveloperDocs/DeleteChoices.ts): a custom role that
   * workflows run as is deleted only by a delete that says what they run
   * as instead. The attributes that say it carry deleteChoice.
   */
  deleteChoices?: TerraformDeleteChoices | undefined;
}

export interface TerraformDeleteChoices {
  // The record in a sentence's middle: "custom role".
  noun: string;
  // Why a delete of it says more than the record, in a sentence.
  whenNeeded: string;
  // The attributes that say it, in the order the choices are given.
  attributes: Array<string>;
}

/*
 * An attribute that is a choice the record's delete takes: never sent by a
 * create or an update, never read back - the provider keeps what the
 * configuration says, and sends it in the body of the DELETE, as
 * miscDataProps[key].
 */
export interface TerraformDeleteChoice {
  // Its key in the delete's miscDataProps: workflowsRunAs.
  key: string;
  /*
   * The attribute it goes with, and that one's value then: given only
   * while workflows_run_as_on_delete is "CustomRole", and needed then.
   */
  requiredWith?: { attribute: string; value: string } | undefined;
}

export interface TerraformMembershipImport {
  // The Terraform attribute of what the row joins: team_id, monitor_id.
  parentAttribute: string;
  // What that is, in words: "team", "on call schedule layer".
  parentNoun: string;
  // Its API field: teamId.
  parentApiField: string;
  // The Terraform attribute of who or what joins it: user_id, team_id.
  personAttribute: string;
  // Its API field: userId.
  personApiField: string;
  /*
   * The attribute naming the person by email address (user_email), when it
   * is a person: then the import takes their address too.
   */
  personEmailAttribute?: string | undefined;
  // The list endpoint the membership is found in.
  listPath: string;
  // A team's member, an owner, or who an on-call layer or rule pages.
  kind: MembershipKind;
}

export interface TerraformDataSource {
  name: string;
  // See TerraformResource.legacyName.
  legacyName?: string | undefined;
  goTypeName: string;
  description?: string; // Human description from the spec's tag (model tableDescription)
  operations: {
    read?: OpenAPIOperation;
    list?: OpenAPIOperation;
  };
  schema: Record<string, TerraformAttribute>;
  /*
   * A data source written by hand, in StaticFiles/, in place of the one the
   * spec would give: the file's name. `oneuptime_user` is one - a project
   * API key cannot read User records, so it finds people among the
   * project's team members.
   */
  staticFile?: string | undefined;
}

export interface TerraformAttribute {
  type: string;
  description?: string;
  required?: boolean;
  computed?: boolean;
  optional?: boolean; // Explicitly mark as optional (useful for optional+computed fields)
  sensitive?: boolean;
  /*
   * A secret OneUptime answers once - in the answer to the create that makes
   * the record - and never reads back (the spec's x-oneuptime-shown-once): a
   * project API key's api_key. Kept in state from that answer: no read
   * clears it, and an update keeps it. Known only for a record this
   * Terraform created; an imported one has none.
   */
  shownOnce?: boolean;
  /*
   * The attribute whose new value a change of this one needs in the same
   * apply (the spec's x-oneuptime-changes-only-with): a monitor secret's
   * secret_type changes only together with a new secret_value, which
   * OneUptime reads for the new type. The parser reads the API's name of
   * that attribute and resolves it to its Terraform name once the
   * resource's schema is known; the resource's ModifyPlan then refuses a
   * plan that changes this attribute and keeps that one, before anything
   * is written (StaticFiles/changestogether.go, #9814).
   */
  changesOnlyWith?: string | undefined;
  /*
   * OneUptime keeps the attribute once the record exists (the spec's
   * x-oneuptime-server-owned, from the model's TableColumnMetadata
   * .serverOwned), so the provider never fights it over the value (#9985):
   *   - "always": only OneUptime writes it - a heartbeat's time, a count, a
   *     flag - so it is read only (computed), and no create or update sends
   *     it;
   *   - "after-create": a create may give its first value - the status a
   *     new monitor starts in - and OneUptime moves it on from there. It is
   *     optional and computed, a create sends it, no update does, and once
   *     the record exists the plan keeps the state's value whatever the
   *     configuration says (StaticFiles/serverowned.go): never a change,
   *     never a replacement;
   *   - "shared": people set it and OneUptime changes it too - the labels a
   *     label rule adds, an exception OneUptime resolves (#10052). It is an
   *     ordinary optional attribute that a create and an update send, with
   *     two differences (StaticFiles/shared.go): left out of a
   *     configuration, the plan keeps OneUptime's value even where the
   *     attribute has a default; and under Crossplane a manifest's value is
   *     sent when it changes, not every time OneUptime moves the record's,
   *     and a list keeps the entries OneUptime added;
   *   - "once-true": a yes that is asked for - a domain is verified (#18787).
   *     A create sends what is configured, and an update sends a `true` to a
   *     record that does not say so yet, as a change of the plan. Once it is
   *     true, the plan keeps it whatever the configuration says.
   */
  serverOwned?: TerraformServerOwned | undefined;
  /*
   * OneUptime rewrites the value as the record runs - a heartbeat's time,
   * the latest request a monitor received, a count an agent reports (the
   * spec's x-oneuptime-volatile, from the model's TableColumnMetadata
   * .volatile). No resource keeps a read-only one in state, so a plan or a
   * drift check never reports OneUptime's activity as a change (#12470);
   * data sources still read it.
   */
  volatile?: boolean;
  forceNew?: boolean;
  default?: any;
  apiFieldName?: string; // Original OpenAPI field name for API requests
  example?: any; // Example value from OpenAPI spec
  isComplexObject?: boolean; // Flag to indicate this string field is actually a complex object
  /*
   * A complex object that is one value in a wrapper ({_type: "Color",
   * value: "#ff0000"}): written, and kept in state, as the plain value.
   */
  isWrappedScalar?: boolean;
  format?: string; // OpenAPI format information (e.g., "binary", "date-time", etc.)
  isDateTime?: boolean; // RFC3339 timestamp (spec DateTime wrapper) — uses semantic instant equality
  /*
   * A phone number (spec Phone wrapper): written and kept in state as the
   * plain number, and compared as OneUptime keeps it - as written, or as its
   * digits (StaticFiles/phone.go).
   */
  isPhone?: boolean;
  /*
   * A permission's key, such as IncidentMember (the spec's
   * x-oneuptime-type Permission): a team's, an API key's or a custom
   * role's permission. A plain string, which the provider took as JSON
   * until OneUptime#10300, so it still takes the key written with
   * jsonencode() as the same permission, from a configuration and from
   * state (StaticFiles/permissionkey.go).
   */
  isPermission?: boolean;
  /*
   * The kind of text whose spelling OneUptime keeps (Core/KeptSpellings.ts):
   * "Email", "URL", "Subdomain". Unset for an ID and a text of no kind.
   */
  keptAs?: string | undefined;
  isMonitorSteps?: boolean; // MonitorSteps wrapper — emitted as a typed nested attribute (monitorsteps.go)
  enumValues?: string[]; // Allowed values from the spec's enum — emitted as a OneOf validator
  /*
   * For list/set attributes: how elements are shaped on the wire.
   * "entity" = array of entity references ({_id: "..."}), "scalar" = plain values.
   */
  elementKind?: "entity" | "scalar";
  elementType?: string; // OpenAPI type of scalar elements ("string" | "number" | ...)
  /*
   * What a relation id (or a list of them) points at, when the spec says.
   * Set by the parser once every resource and data source is known.
   */
  relationTag?: string | undefined;
  // The table of what the relation points at (User for a person).
  relationTableName?: string | undefined;
  relation?: TerraformRelation | undefined;
  /*
   * Data sources: a lookup argument. Set in configuration, it filters the
   * list the data source must find exactly one match in.
   */
  isLookupFilter?: boolean;
  /*
   * A person, or people, the resource names by user ID (`user_id`,
   * `owner_users`): the attribute that names them by email address instead
   * (Common/Utils/DeveloperDocs/PeopleByEmail.ts).
   */
  person?: TerraformPersonAttribute | undefined;
  /*
   * The email companion of a person attribute (`user_email` beside
   * `user_id`): the Terraform name of the attribute it names the person of.
   * It is never sent to the API: the provider finds the person by it.
   */
  personEmailOf?: string | undefined;
  /*
   * A choice the record's delete takes (TerraformResource.deleteChoices):
   * workflows_run_as_on_delete. Only ever in `schema`, never in a request
   * schema.
   */
  deleteChoice?: TerraformDeleteChoice | undefined;
}

/*
 * An attribute people set and OneUptime changes too (serverOwned "shared"),
 * as a resource's ModifyPlan names it to PlanShared (StaticFiles/shared.go):
 * its Terraform name, and whether it is a list or a set held entry by entry.
 */
export interface SharedAttribute {
  name: string;
  entries: boolean;
}

/*
 * A list of related records people and OneUptime both add to (a shared
 * attribute held entry by entry: a record's labels), as a resource's
 * generated code holds it to the entries a configuration declares and
 * updates it entry by entry (StaticFiles/entries.go, #10134, #10135).
 */
export interface HeldEntryAttribute {
  // Its Terraform name: labels.
  name: string;
  // Its field of the resource's model: Labels.
  fieldName: string;
  // The API's name of it, in an update's addToList and removeFromList.
  apiName: string;
  type: "set" | "list";
}

// The spec's x-oneuptime-server-owned: who keeps the value once the record exists.
export type TerraformServerOwned =
  | "always"
  | "after-create"
  | "shared"
  | "once-true";

export const TERRAFORM_SERVER_OWNED_KINDS: ReadonlyArray<TerraformServerOwned> =
  ["always", "after-create", "shared", "once-true"];

export interface TerraformPersonAttribute {
  // The companion's Terraform name: user_email, owner_user_emails.
  emailAttribute: string;
  // One person (a user ID) or a set of them (user IDs).
  isList: boolean;
  /*
   * The API requires the person: in Terraform the ID or the email address
   * is, exactly one of them.
   */
  isRequired: boolean;
  /*
   * Someone named by an address nobody in the project has is invited by it
   * (a team member), instead of refused.
   */
  invitesByEmail: boolean;
}

export interface GoType {
  name: string;
  type: string;
  jsonTag?: string;
  description?: string;
  required?: boolean;
}
