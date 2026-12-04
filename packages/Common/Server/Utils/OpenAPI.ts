import {
  OpenAPIRegistry,
  OpenApiGeneratorV3,
  RouteConfig,
} from "@asteasolutions/zod-to-openapi";
import OldestKeyMap from "../../Utils/OldestKeyMap";
import type {
  HeadersObject,
  ParameterObject,
  ReferenceObject,
  SchemaObject,
} from "@asteasolutions/zod-to-openapi/dist/types";
import DatabaseBaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Models from "../../Models/DatabaseModels/Index";
import AnalyticsBaseModel from "../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AnalyticsModels from "../../Models/AnalyticsModels/Index";
import { JSONObject, JSONValue } from "../../Types/JSON";
import { ModelSchema, ModelSchemaType } from "../../Utils/Schema/ModelSchema";
import {
  AnalyticsModelSchema,
  AnalyticsModelSchemaType,
} from "../../Utils/Schema/AnalyticsModelSchema";
import LocalCache from "../Infrastructure/LocalCache";
import { Host, HttpProtocol } from "../EnvironmentConfig";
import Permission from "../../Types/Permission";
import { getApiSingularName } from "../../Utils/ModelApiName";
import {
  ADD_TO_LIST_KEY,
  REMOVE_FROM_LIST_KEY,
} from "../../Types/Database/ListChanges";
import { FIELDS_LEFT_OUT_HEADER } from "../../Types/API/FieldsLeftOut";
import {
  COUNT_BY_GROUP_MAX_COLUMNS,
  COUNT_BY_GROUP_MAX_GROUPS,
  COUNT_BY_GROUP_ROUTE,
} from "../../Types/Database/CountByGroup";
import {
  DeleteChoicesOfTable,
  getDeleteChoiceApiName,
  getDeleteChoices,
} from "../../Utils/DeveloperDocs/DeleteChoices";
import {
  ListOrderFacts,
  getListOrderFacts,
  listOrderFactsToJSON,
} from "../../Utils/DeveloperDocs/ListOrderFacts";
import { getCountByGroupColumns } from "../../Utils/DeveloperDocs/CountByGroupFacts";
import {
  doesTableMatchOpenApiGroups,
  OpenApiSpecGroupKey,
} from "../../Utils/ApiResourceCategories";
import OpenAPISpecThread, { OpenAPISpecResponse } from "./OpenAPISpecThread";
import {
  OPENAPI_SPEC_SERVER_URL_PLACEHOLDER,
  PREBUILT_OPENAPI_SPEC_PATH,
  openAPISpecResponseOf,
  prebuiltOpenAPISpecOf,
  readPrebuiltOpenAPISpec,
} from "./OpenAPISpecPrebuilt";
import logger from "./Logger";
import fs from "fs";
import zlib from "zlib";

/*
 * THE FIELDS EVERY LIST OR GET-ITEM TAKES OR ANSWERS, DESCRIBED ONCE.
 *
 * Each has the same type and words on every resource. Written out on each
 * endpoint, they took 0.4 MB more of a spec held to a budget
 * (OpenAPISpecBudget). So each is a schema of its own, published once by
 * these names, that each endpoint refers to:
 * - readableColumnsOnly (BaseAPI.readsOnlyReadableColumns, #12183), on
 *   every database model's list and get-item;
 * - a list's limit and skip, on every resource's list (#12677);
 * - countUpTo (BaseAPI.getCountUpTo; the cap is getList's countCap) and
 *   the answer's isCountCapped, on every database model's list (#12677).
 */
export const READABLE_COLUMNS_ONLY_SCHEMA_NAME: string = "ReadableColumnsOnly";
export const LIST_LIMIT_SCHEMA_NAME: string = "ListLimit";
export const LIST_SKIP_SCHEMA_NAME: string = "ListSkip";
export const LIST_COUNT_UP_TO_SCHEMA_NAME: string = "ListCountUpTo";
export const LIST_IS_COUNT_CAPPED_SCHEMA_NAME: string = "ListIsCountCapped";

const SHARED_FIELD_SCHEMAS: Readonly<Record<string, SchemaObject>> = {
  [READABLE_COLUMNS_ONLY_SCHEMA_NAME]: {
    type: "boolean",
    description:
      "Leave the selected fields your permissions do not let you read out of the answer, rather than refuse the request for the first of them.",
  },
  [LIST_LIMIT_SCHEMA_NAME]: {
    type: "number",
    description: "Maximum number of items to return. Defaults to 10.",
    default: 10,
    minimum: 1,
  },
  [LIST_SKIP_SCHEMA_NAME]: {
    type: "number",
    description: "Number of items to skip for pagination. Defaults to 0.",
    default: 0,
    minimum: 0,
  },
  [LIST_COUNT_UP_TO_SCHEMA_NAME]: {
    type: "integer",
    description:
      "Count the matching items no further than this, or than the end of the page if that is further. When more match, count is where it stopped and isCountCapped is true. Leave it out to count every matching item.",
    minimum: 1,
  },
  [LIST_IS_COUNT_CAPPED_SCHEMA_NAME]: {
    type: "boolean",
    description:
      "True when the request set countUpTo and more items match than were counted: count is where the count stopped. Absent when count is exact.",
  },
};

// A field's shared schema (SHARED_FIELD_SCHEMAS), as an endpoint refers to it.
function sharedField(name: string): ReferenceObject {
  return { $ref: `#/components/schemas/${name}` };
}

/*
 * WHAT A GROUPED COUNT ANSWERS, DESCRIBED ONCE (#12670).
 *
 * POST <path>/count-by-group (Types/Database/CountByGroup) answers the same
 * shape on every resource that answers it: the groups, the largest first,
 * and whether there were more. Published once, by this name, as each
 * grouped count's answer; what each resource may group by is its own
 * <Table>GroupBySchema.
 */
export const COUNT_BY_GROUP_ANSWER_SCHEMA_NAME: string = "CountByGroupAnswer";

const COUNT_BY_GROUP_ANSWER_SCHEMA: SchemaObject = {
  type: "object",
  description: `How many of the records the query matches have each value of the fields named in groupBy: the largest groups first, at most ${COUNT_BY_GROUP_MAX_GROUPS.toLocaleString("en-US")} of them.`,
  properties: {
    groups: {
      type: "array",
      maxItems: COUNT_BY_GROUP_MAX_GROUPS,
      items: {
        type: "object",
        properties: {
          values: {
            type: "object",
            description:
              "The group's value of each field named in groupBy, by the field's name: an ID as text, a date as ISO text, null for none.",
            additionalProperties: {
              oneOf: [
                { type: "string", nullable: true },
                { type: "number" },
                { type: "boolean" },
              ],
            },
          },
          count: {
            type: "integer",
            minimum: 0,
            description: "How many of the matched records have those values.",
          },
        },
      },
    },
    hasMore: {
      type: "boolean",
      description:
        "True when there were more groups: the smallest are left out.",
    },
  },
};

/*
 * THE ERROR ANSWERS, DESCRIBED ONCE (#12677).
 *
 * Every endpoint documents the same nine error answers in the same words,
 * and every one that names a record by its id a 404 too. Written out on
 * each of about 3,100 endpoints, they were 3.8 MB of the spec, held to a
 * budget (OpenAPISpecBudget). So each is a response of its own, published
 * once under components/responses by its name here, that each endpoint
 * refers to. What an endpoint answers is unchanged: only how the spec says
 * it.
 */
interface SharedErrorResponse {
  status: string;
  name: string;
  description: string;
}

// In the order every endpoint lists them.
const GENERIC_ERROR_RESPONSES: ReadonlyArray<SharedErrorResponse> = [
  {
    status: "400",
    name: "BadRequest",
    description:
      "Bad request. This response indicates that the request was malformed or contained invalid data.",
  },
  {
    status: "401",
    name: "Unauthorized",
    description:
      "Unauthorized. This response indicates that the request requires user authentication.",
  },
  {
    status: "402",
    name: "PaymentRequired",
    description:
      "Payment Required. This response indicates that the request requires payment or a valid subscription.",
  },
  {
    status: "403",
    name: "Forbidden",
    description:
      "Forbidden. This response indicates that the server understood the request, but refuses to authorize it.",
  },
  {
    status: "408",
    name: "RequestTimeout",
    description:
      "Request Timeout. This response indicates that the server timed out waiting for the request.",
  },
  {
    status: "405",
    name: "ProjectNotFound",
    description:
      "Project not found. This response indicates that the requested project does not exist or is not accessible.",
  },
  {
    status: "415",
    name: "ServerUnreachable",
    description:
      "Unable to reach server. This response indicates that the server is currently unreachable or down.",
  },
  {
    status: "422",
    name: "NotAuthorized",
    description:
      "Not authorized. This response indicates that the user does not have permission to access the requested resource.",
  },
  {
    status: "500",
    name: "InternalServerError",
    description:
      "Internal Server Error. This response indicates that the server encountered an unexpected condition that prevented it from fulfilling the request.",
  },
];

// The 404 of an endpoint that names one record by its id.
const NOT_FOUND_RESPONSE: SharedErrorResponse = {
  status: "404",
  name: "NotFound",
  description:
    "Not found. The record does not exist, belongs to another project, or is one you may not read - the same answer for each.",
};

// Each error answer, by its status, as an endpoint refers to it.
function sharedErrorResponses(
  responses: ReadonlyArray<SharedErrorResponse>,
): JSONObject {
  const byStatus: JSONObject = {};

  for (const response of responses) {
    byStatus[response.status] = {
      $ref: `#/components/responses/${response.name}`,
    };
  }

  return byStatus;
}

/*
 * The spec as GET /api/openapi/spec serves it: its JSON, gzipped, with an
 * ETag. See OpenAPIUtil.getOpenAPISpecResponse.
 */
export type { OpenAPISpecResponse };

export default class OpenAPIUtil {
  private static specResponse: OpenAPISpecResponse | null = null;
  private static readonly MAX_SCOPED_SPEC_CACHE_ENTRIES: number = 64;
  private static scopedSpecResponses: OldestKeyMap<
    string,
    OpenAPISpecResponse
  > = new OldestKeyMap<string, OpenAPISpecResponse>();
  // Builds the thread runs or will run, by their groups: asked again, shared.
  private static buildsInThread: Map<string, Promise<OpenAPISpecResponse>> =
    new Map<string, Promise<OpenAPISpecResponse>>();
  // The spec the image built (OpenAPISpecPrebuilt), and the read of it under way.
  private static prebuiltSpecPath: string = PREBUILT_OPENAPI_SPEC_PATH;
  private static prebuiltSpecRead: Promise<OpenAPISpecResponse> | null = null;

  /**
   * Helper method to check if permissions should exclude API generation.
   * Returns true if:
   * 1. The permissions array is empty or undefined, OR
   * 2. The permissions array contains Permission.Public or Permission.CurrentUser
   */
  private static shouldExcludeApiForPermissions(
    permissions: Array<Permission> | undefined,
  ): boolean {
    if (!permissions || permissions.length === 0) {
      return true;
    }

    return (
      permissions.length > 0 &&
      permissions.every((permission: Permission) => {
        return (
          permission === Permission.Public ||
          permission === Permission.CurrentUser
        );
      })
    );
  }

  /*
   * The spec, built once and kept as a document (scripts and tests read it
   * so). The App does not keep it: it serves getOpenAPISpecResponse.
   */
  public static generateOpenAPISpec(): JSONObject {
    // check if the cache is already in LocalCache
    const cachedSpec: JSONValue | undefined = LocalCache.getJSON(
      "openapi",
      "spec",
    );

    if (cachedSpec) {
      return cachedSpec as JSONObject;
    }

    const spec: JSONObject = OpenAPIUtil.buildOpenAPISpec();

    LocalCache.setJSON("openapi", "spec", spec as JSONObject);

    return spec;
  }

  /*
   * Kept gzipped because the document is large and asked for rarely: its
   * JSON was 22.9 MB on 2026-11-16, twice that as a string (it has
   * characters past Latin-1, so V8 holds two bytes a character), and more
   * still as the objects generateOpenAPISpec keeps (33 MB when the JSON was
   * 16.5 MB). Gzipped it was 1 MB, sent as it is to a client that accepts
   * gzip (browsers, HTTP libraries, curl --compressed; nginx passes it on as
   * it is) and gunzipped for one that does not. Tests/Server/Utils/
   * OpenAPISpecBudget holds both sizes to a budget.
   */
  private static toGzippedSpecResponse(spec: JSONObject): OpenAPISpecResponse {
    const json: Buffer = Buffer.from(JSON.stringify(spec), "utf8");

    return openAPISpecResponseOf(json, zlib.gzipSync(json));
  }

  /*
   * What the App image keeps for the whole spec (OpenAPISpecPrebuilt): its
   * JSON, gzipped, with a placeholder in place of the server URL. Built here,
   * in this thread, by OpenAPISpecPrebuild.ts when the image is built.
   */
  public static buildPrebuiltOpenAPISpec(): Buffer {
    const spec: JSONObject = OpenAPIUtil.buildOpenAPISpec({
      serverUrl: OPENAPI_SPEC_SERVER_URL_PLACEHOLDER,
    });

    return prebuiltOpenAPISpecOf(Buffer.from(JSON.stringify(spec), "utf8"));
  }

  // The URL of this deployment's API, which a spec names as its server.
  private static serverUrl(): string {
    return `${HttpProtocol.toString()}${Host.toString()}/api`;
  }

  // Test seam: where the App looks for the spec its image built.
  public static setPrebuiltSpecPath(filePath: string): void {
    OpenAPIUtil.prebuiltSpecPath = filePath;
  }

  /*
   * The spec's gzipped JSON and ETag, built here, in this thread: the whole
   * spec for no groups, or the spec of these groups. What the OpenAPI
   * spec's thread runs (OpenAPISpecWorker.cjs); the App does not call it.
   */
  public static buildOpenAPISpecResponse(
    groups: ReadonlyArray<OpenApiSpecGroupKey> = [],
  ): OpenAPISpecResponse {
    return OpenAPIUtil.toGzippedSpecResponse(
      groups.length > 0
        ? OpenAPIUtil.buildOpenAPISpec({ groups: groups })
        : OpenAPIUtil.buildOpenAPISpec(),
    );
  }

  /*
   * What GET /api/openapi/spec serves: the spec's JSON, gzipped. It is made
   * the first time it is asked for and then kept. The App asks for it a few
   * seconds after it starts serving, so the first request finds it ready.
   *
   * In an image, it is the spec the image built, read from disk with this
   * deployment's server URL put in (OpenAPISpecPrebuilt, #12497): no build
   * at all.
   *
   * Without one (the App running from its TypeScript sources), it is built
   * in a thread of its own (OpenAPISpecThread, #12168): building it walks
   * every model for seconds of CPU, which on the event loop held up every
   * request on the pod. A build asked for while one runs is the same build,
   * and so is a read.
   */
  public static async getOpenAPISpecResponse(): Promise<OpenAPISpecResponse> {
    if (!OpenAPIUtil.specResponse) {
      OpenAPIUtil.specResponse = await OpenAPIUtil.readOrBuildWholeSpec();
    }

    return OpenAPIUtil.specResponse;
  }

  /*
   * The prebuilt spec if the image has one, otherwise the thread's build.
   * Checked synchronously, so that without a prebuilt spec the thread is
   * asked at once, as it always was.
   */
  private static readOrBuildWholeSpec(): Promise<OpenAPISpecResponse> {
    if (!fs.existsSync(OpenAPIUtil.prebuiltSpecPath)) {
      return OpenAPIUtil.buildInThread([]);
    }

    if (!OpenAPIUtil.prebuiltSpecRead) {
      OpenAPIUtil.prebuiltSpecRead = OpenAPIUtil.readPrebuiltSpec().finally(
        (): void => {
          OpenAPIUtil.prebuiltSpecRead = null;
        },
      );
    }

    return OpenAPIUtil.prebuiltSpecRead;
  }

  /*
   * A prebuilt spec that can't be read is a fault in the image's build. The
   * thread then builds the same document, so the API still serves it, and
   * the error says why it is slower.
   */
  private static async readPrebuiltSpec(): Promise<OpenAPISpecResponse> {
    const filePath: string = OpenAPIUtil.prebuiltSpecPath;

    try {
      const prebuilt: OpenAPISpecResponse | null =
        await readPrebuiltOpenAPISpec({
          filePath: filePath,
          serverUrl: OpenAPIUtil.serverUrl(),
        });

      if (prebuilt) {
        return prebuilt;
      }
    } catch (error) {
      logger.error(
        `The OpenAPI spec this image built (${filePath}) could not be read. It is built in its thread instead:`,
      );
      logger.error(error);
    }

    return OpenAPIUtil.buildInThread([]);
  }

  /*
   * Category-scoped OpenAPI spec for GET /api/openapi/spec?group=<category>.
   * Keeps the response small enough for Swagger Editor, Postman, and browser
   * tools without loading the full 22+ MB spec. Built in the spec's thread,
   * as the whole spec is, and the last MAX_SCOPED_SPEC_CACHE_ENTRIES kept.
   */
  public static async getScopedOpenAPISpecResponse(
    groups: ReadonlyArray<OpenApiSpecGroupKey>,
  ): Promise<OpenAPISpecResponse> {
    const canonicalGroups: Array<OpenApiSpecGroupKey> = Array.from(
      new Set<OpenApiSpecGroupKey>(groups),
    ).sort();

    if (canonicalGroups.length === 0) {
      return OpenAPIUtil.getOpenAPISpecResponse();
    }

    const cacheKey: string = canonicalGroups.join(",");
    const cached: OpenAPISpecResponse | undefined =
      OpenAPIUtil.scopedSpecResponses.get(cacheKey);

    if (cached) {
      return cached;
    }

    const response: OpenAPISpecResponse =
      await OpenAPIUtil.buildInThread(canonicalGroups);
    // Kept by a caller that asked for the same build, while this one waited.
    const keptMeanwhile: OpenAPISpecResponse | undefined =
      OpenAPIUtil.scopedSpecResponses.get(cacheKey);

    if (keptMeanwhile) {
      return keptMeanwhile;
    }

    if (
      OpenAPIUtil.scopedSpecResponses.size >=
      OpenAPIUtil.MAX_SCOPED_SPEC_CACHE_ENTRIES
    ) {
      const oldestKey: string | undefined =
        OpenAPIUtil.scopedSpecResponses.oldestKey();
      if (oldestKey !== undefined) {
        OpenAPIUtil.scopedSpecResponses.delete(oldestKey);
      }
    }

    OpenAPIUtil.scopedSpecResponses.set(cacheKey, response);

    return response;
  }

  // A build in the spec's thread, or the one of these groups it runs already.
  private static buildInThread(
    groups: Array<OpenApiSpecGroupKey>,
  ): Promise<OpenAPISpecResponse> {
    const key: string = groups.join(",");
    const inFlight: Promise<OpenAPISpecResponse> | undefined =
      OpenAPIUtil.buildsInThread.get(key);

    if (inFlight) {
      return inFlight;
    }

    const build: Promise<OpenAPISpecResponse> = OpenAPISpecThread.build(
      groups,
    ).finally((): void => {
      OpenAPIUtil.buildsInThread.delete(key);
    });

    OpenAPIUtil.buildsInThread.set(key, build);

    return build;
  }

  /*
   * The spec, built anew from every model (or only the requested groups),
   * naming this deployment's API as its server unless told another URL.
   * Nothing is kept.
   */
  public static buildOpenAPISpec(options?: {
    groups?: ReadonlyArray<OpenApiSpecGroupKey>;
    serverUrl?: string;
  }): JSONObject {
    const requestedGroups: ReadonlyArray<OpenApiSpecGroupKey> =
      options?.groups || [];
    const isScoped: boolean = requestedGroups.length > 0;
    const registry: OpenAPIRegistry = new OpenAPIRegistry();

    // Published once; the lists and get-items refer to them.
    for (const [name, schema] of Object.entries(SHARED_FIELD_SCHEMAS)) {
      registry.registerComponent("schemas", name, schema);
    }

    // Published once; each grouped count refers to it.
    registry.registerComponent(
      "schemas",
      COUNT_BY_GROUP_ANSWER_SCHEMA_NAME,
      COUNT_BY_GROUP_ANSWER_SCHEMA,
    );

    // Published once; every endpoint refers to them.
    for (const response of [...GENERIC_ERROR_RESPONSES, NOT_FOUND_RESPONSE]) {
      registry.registerComponent("responses", response.name, {
        description: response.description,
      });
    }

    const tags: Array<{
      name: string;
      description: string;
      "x-former-names"?: Array<string>;
      "x-oneuptime-table": string;
      "x-oneuptime-telemetry"?: boolean;
      "x-oneuptime-list-order"?: JSONObject;
    }> = [];

    // Register schemas and paths for all models
    for (const ModelClass of Models) {
      const model: DatabaseBaseModel = new ModelClass();
      const modelName: string | null = model.tableName;

      if (!modelName) {
        continue;
      }

      if (
        isScoped &&
        !doesTableMatchOpenApiGroups(modelName, requestedGroups)
      ) {
        continue;
      }

      // check if enable documentation is enabled

      if (!model.enableDocumentation) {
        continue;
      }

      if (!model.crudApiPath) {
        continue;
      }

      /*
       * Add tag for this model, by the name the API keeps: a model renamed on
       * screen keeps its tag, and so its Terraform resource (ModelApiName).
       */
      const singularModelName: string = getApiSingularName(model) || modelName;
      const listOrderFacts: ListOrderFacts | null = getListOrderFacts(model);
      tags.push({
        name: singularModelName,
        description:
          model.tableDescription || `API endpoints for ${singularModelName}`,
        /*
         * The name it had before it was renamed, so the Terraform provider
         * keeps that name working as a deprecated alias - or, where another
         * model's tag has it now, moves a resource's state from it.
         */
        ...(model.formerSingularName
          ? { "x-former-names": [model.formerSingularName] }
          : {}),
        /*
         * The model the tag is of. A client tells a model's endpoints apart,
         * and names them (ClientResourceNames.ts), by it: two tags had one
         * name - the subscriber notification template's and its link's to a
         * status page - until the link got its own (#10664), and no two may
         * now (ModelNamesAreUnique).
         */
        "x-oneuptime-table": modelName,
        /*
         * A drag-ordered list (@ListOrderColumn): which column numbers a
         * row, which end is the top, what holds the list and where a row
         * created without a number goes - a write of the number places the
         * row and moves no other (issue #9609). The Terraform provider
         * writes the Order section of the resource's page from it.
         */
        ...(listOrderFacts
          ? { "x-oneuptime-list-order": listOrderFactsToJSON(listOrderFacts) }
          : {}),
      });

      // register the model schema
      OpenAPIUtil.registerModelSchemas(registry, model);

      this.generateListApiSpec({
        modelType: ModelClass,
        registry,
      });

      this.generateCountApiSpec({
        modelType: ModelClass,
        registry,
      });
      this.generateCountByGroupApiSpec({
        modelType: ModelClass,
        registry,
      });
      this.generateCreateApiSpec({
        modelType: ModelClass,
        registry,
      });
      this.generateGetApiSpec({
        modelType: ModelClass,
        registry,
      });
      this.generateUpdateApiSpec({
        modelType: ModelClass,
        registry,
      });
      this.generateDeleteApiSpec({
        modelType: ModelClass,
        registry,
      });
    }

    // Register schemas and paths for all Analytics models
    for (const AnalyticsModelClass of AnalyticsModels) {
      const analyticsModel: AnalyticsBaseModel = new AnalyticsModelClass();
      const modelName: string | null = analyticsModel.tableName;

      if (!modelName) {
        continue;
      }

      if (
        isScoped &&
        !doesTableMatchOpenApiGroups(modelName, requestedGroups)
      ) {
        continue;
      }

      if (!analyticsModel.crudApiPath) {
        continue;
      }

      // Add tag for this model
      const singularModelName: string =
        analyticsModel.singularName || modelName;
      tags.push({
        name: singularModelName,
        description: `API endpoints for ${singularModelName}`,
        "x-oneuptime-table": modelName,
        /*
         * Records the product keeps for a while (logs, spans, metrics...),
         * not configuration to manage: the Terraform provider reads them as
         * data sources and makes no resource of them.
         */
        "x-oneuptime-telemetry": true,
      });

      // register the analytics model schema
      OpenAPIUtil.registerAnalyticsModelSchemas(registry, analyticsModel);

      this.generateAnalyticsListApiSpec({
        modelType: AnalyticsModelClass,
        registry,
      });

      this.generateAnalyticsCountApiSpec({
        modelType: AnalyticsModelClass,
        registry,
      });

      this.generateAnalyticsCreateApiSpec({
        modelType: AnalyticsModelClass,
        registry,
      });

      this.generateAnalyticsGetApiSpec({
        modelType: AnalyticsModelClass,
        registry,
      });

      this.generateAnalyticsUpdateApiSpec({
        modelType: AnalyticsModelClass,
        registry,
      });

      this.generateAnalyticsDeleteApiSpec({
        modelType: AnalyticsModelClass,
        registry,
      });
    }

    const generator: OpenApiGeneratorV3 = new OpenApiGeneratorV3(
      registry.definitions,
    );

    const spec: JSONObject = generator.generateDocument({
      openapi: "3.0.0",
      info: {
        title: isScoped
          ? `OneUptime OpenAPI Specification (${requestedGroups.join(", ")})`
          : "OneUptime OpenAPI Specification",
        version: "1.0.0",
        description: isScoped
          ? `Scoped OpenAPI specification for OneUptime covering the ${requestedGroups.join(", ")} resource group(s). Pass ?group=<name> to filter or omit it for the complete specification.`
          : "OpenAPI specification for OneUptime. This document describes the API endpoints, request and response formats, and other details necessary for developers to interact with the OneUptime API.",
      },
      servers: [
        {
          url: options?.serverUrl ?? OpenAPIUtil.serverUrl(),
          description: "API Server",
        },
      ],
      tags: tags.sort(
        (
          a: { name: string; description: string },
          b: { name: string; description: string },
        ) => {
          return a.name.localeCompare(b.name);
        },
      ),
    }) as unknown as JSONObject;

    // Add security schemes and global security requirement
    if (!spec["components"]) {
      spec["components"] = {};
    }

    (spec["components"] as JSONObject)["securitySchemes"] = {
      ApiKey: {
        type: "apiKey",
        in: "header",
        name: "APIKey",
        description:
          "API key for authentication. Required for all API requests.",
      },
    };

    spec["security"] = [
      {
        ApiKey: [],
      },
    ];

    return spec;
  }

  public static generateListApiSpec(data: {
    modelType: new () => DatabaseBaseModel;
    registry: OpenAPIRegistry;
  }): void {
    const modelType: new () => DatabaseBaseModel = data.modelType;
    const model: DatabaseBaseModel = new modelType();
    const tableName: string = model.tableName || "UnknownModel";
    const singularModelName: string = getApiSingularName(model) || tableName;

    // Use schema names that are already registered
    const querySchemaName: string = `${tableName}QuerySchema`;
    const selectSchemaName: string = `${tableName}SelectSchema`;
    const sortSchemaName: string = `${tableName}SortSchema`;

    data.registry.registerPath({
      method: "post",
      path: `${model.crudApiPath}/get-list`,
      operationId: `list${tableName}`,
      summary: `List ${singularModelName}`,
      description: `Endpoint to list all ${singularModelName} items`,
      tags: [singularModelName],
      parameters: [...OpenAPIUtil.getDefaultApiHeaders()],
      requestBody: {
        required: false,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                query: { $ref: `#/components/schemas/${querySchemaName}` },
                select: { $ref: `#/components/schemas/${selectSchemaName}` },
                sort: { $ref: `#/components/schemas/${sortSchemaName}` },
                // Each described once (SHARED_FIELD_SCHEMAS).
                limit: sharedField(LIST_LIMIT_SCHEMA_NAME),
                skip: sharedField(LIST_SKIP_SCHEMA_NAME),
                countUpTo: sharedField(LIST_COUNT_UP_TO_SCHEMA_NAME),
                readableColumnsOnly: sharedField(
                  READABLE_COLUMNS_ONLY_SCHEMA_NAME,
                ),
              },
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Successful response",
          content: {
            "application/json": {
              schema: {
                type: "object",
                properties: {
                  data: {
                    type: "array",
                    items: {
                      $ref: `#/components/schemas/${tableName}`,
                    },
                  },
                  count: { type: "number" },
                  isCountCapped: sharedField(LIST_IS_COUNT_CAPPED_SCHEMA_NAME),
                },
              },
            },
          },
        },
        ...this.getGenericStatusResponseSchema(),
      },
    });
  }

  public static generateCountApiSpec(data: {
    modelType: new () => DatabaseBaseModel;
    registry: OpenAPIRegistry;
  }): void {
    const modelType: new () => DatabaseBaseModel = data.modelType;
    const model: DatabaseBaseModel = new modelType();
    const tableName: string = model.tableName || "UnknownModel";
    const singularModelName: string = getApiSingularName(model) || tableName;

    // Use schema name that is already registered
    const querySchemaName: string = `${tableName}QuerySchema`;

    data.registry.registerPath({
      method: "post",
      path: `${model.crudApiPath}/count`,
      operationId: `count${tableName}`,
      summary: `Count ${singularModelName}`,
      description: `Endpoint to count ${singularModelName} items`,
      tags: [singularModelName],
      parameters: [...OpenAPIUtil.getDefaultApiHeaders()],
      requestBody: {
        required: false,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                query: { $ref: `#/components/schemas/${querySchemaName}` },
              },
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Successful response",
          content: {
            "application/json": {
              schema: {
                type: "object",
                properties: {
                  count: { type: "number" },
                },
              },
            },
          },
        },
        ...this.getGenericStatusResponseSchema(),
      },
    });
  }

  /*
   * POST <path>/count-by-group (#12670): how many of the records a query
   * matches have each value of one to three fields, in one request - for a
   * model an API key may read, that has a field to group by, and whose
   * service answers a grouped count (DeveloperDocs/CountByGroupFacts). What
   * it groups by is the model's <Table>GroupBySchema (registerQuerySchemas,
   * registered for these models alone); its answer is the shared
   * CountByGroupAnswer.
   */
  public static generateCountByGroupApiSpec(data: {
    modelType: new () => DatabaseBaseModel;
    registry: OpenAPIRegistry;
  }): void {
    const modelType: new () => DatabaseBaseModel = data.modelType;
    const model: DatabaseBaseModel = new modelType();
    const tableName: string = model.tableName || "UnknownModel";
    const singularModelName: string = getApiSingularName(model) || tableName;

    if (getCountByGroupColumns(model).length === 0) {
      return;
    }

    data.registry.registerPath({
      method: "post",
      path: `${model.crudApiPath}${COUNT_BY_GROUP_ROUTE}`,
      operationId: `countByGroup${tableName}`,
      summary: `Count ${singularModelName} by group`,
      description: `How many of the ${singularModelName} items the query matches have each value of the fields named in groupBy: from 1 to ${COUNT_BY_GROUP_MAX_COLUMNS} of them, each once. A field you may not read is refused.`,
      tags: [singularModelName],
      parameters: [...OpenAPIUtil.getDefaultApiHeaders()],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              required: ["groupBy"],
              properties: {
                query: { $ref: `#/components/schemas/${tableName}QuerySchema` },
                groupBy: {
                  $ref: `#/components/schemas/${tableName}GroupBySchema`,
                },
              },
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Successful response",
          content: {
            "application/json": {
              schema: sharedField(COUNT_BY_GROUP_ANSWER_SCHEMA_NAME),
            },
          },
        },
        ...this.getGenericStatusResponseSchema(),
      },
    });
  }

  public static generateCreateApiSpec(data: {
    modelType: new () => DatabaseBaseModel;
    registry: OpenAPIRegistry;
  }): void {
    const modelType: new () => DatabaseBaseModel = data.modelType;
    const model: DatabaseBaseModel = new modelType();
    const tableName: string = model.tableName || "UnknownModel";
    const singularModelName: string = getApiSingularName(model) || tableName;

    // Skip generating create API if model has no create permissions or contains Public/CurrentUser permissions
    if (this.shouldExcludeApiForPermissions(model.createRecordPermissions)) {
      return;
    }

    // Use schema names that are already registered
    const createSchemaName: string = `${tableName}CreateSchema`;
    /*
     * A model with a column its create answers once (a project's API key)
     * answers with that column too, in <Table>CreatedSchema: nothing else
     * ever holds it (ModelSchema.getCreatedModelSchema).
     */
    const shownOnceColumns: Array<string> =
      ModelSchema.getShownOnceColumns(modelType);
    const readSchemaName: string =
      shownOnceColumns.length > 0
        ? `${tableName}CreatedSchema`
        : `${tableName}ReadSchema`;

    data.registry.registerPath({
      method: "post",
      path: `${model.crudApiPath}`,
      operationId: `create${tableName}`,
      summary: `Create ${singularModelName}`,
      description:
        shownOnceColumns.length > 0
          ? `Endpoint to create a new ${singularModelName}. Its answer is the only one that holds ${shownOnceColumns.join(", ")}: keep it from there. OneUptime keeps only its hash.`
          : `Endpoint to create a new ${singularModelName}`,
      tags: [singularModelName],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                data: {
                  $ref: `#/components/schemas/${createSchemaName}`,
                },
              },
              required: ["data"],
            },
          },
        },
      },
      responses: {
        "201": {
          description: "Created successfully",
          headers: OpenAPIUtil.getFieldsLeftOutHeaderSchema(),
          content: {
            "application/json": {
              schema: {
                type: "object",
                properties: {
                  data: {
                    $ref: `#/components/schemas/${readSchemaName}`,
                  },
                },
              },
            },
          },
        },
        ...this.getGenericStatusResponseSchema(),
      },
    });
  }

  /*
   * A request that names one record by its id - read, change or delete it -
   * answers 404 when the record does not exist, is in another project, or
   * is one the caller may not read: the same answer for each.
   */
  /*
   * The header a create answers with the fields it left out because only
   * OneUptime writes them (Types/API/FieldsLeftOut, #10136).
   */
  public static getFieldsLeftOutHeaderSchema(): HeadersObject {
    return {
      [FIELDS_LEFT_OUT_HEADER]: {
        description:
          "The fields of the request the create left out because only OneUptime writes them, each by the name it was sent under, joined by a comma: the new record has OneUptime's value of each. Sent only when the create left one out.",
        schema: {
          type: "string",
          example: "createdByUserId, lastRollupAt",
        },
      },
    };
  }

  // The 404 (NOT_FOUND_RESPONSE), described once.
  public static getNotFoundResponseSchema(): JSONObject {
    return sharedErrorResponses([NOT_FOUND_RESPONSE]);
  }

  // The error answers every endpoint has (GENERIC_ERROR_RESPONSES), described once.
  public static getGenericStatusResponseSchema(): JSONObject {
    return sharedErrorResponses(GENERIC_ERROR_RESPONSES);
  }

  public static generateGetApiSpec(data: {
    modelType: new () => DatabaseBaseModel;
    registry: OpenAPIRegistry;
  }): void {
    const modelType: new () => DatabaseBaseModel = data.modelType;
    const model: DatabaseBaseModel = new modelType();
    const tableName: string = model.tableName || "UnknownModel";
    const singularModelName: string = getApiSingularName(model) || tableName;

    // Skip generating get API if model has no read permissions or contains Public/CurrentUser permissions
    if (this.shouldExcludeApiForPermissions(model.readRecordPermissions)) {
      return;
    }

    // Use schema name that is already registered
    const selectSchemaName: string = `${tableName}SelectSchema`;

    data.registry.registerPath({
      method: "post",
      path: `${model.crudApiPath}/{id}/get-item`,
      operationId: `get${tableName}`,
      summary: `Get ${singularModelName}`,
      description: `Endpoint to retrieve a single ${singularModelName} by ID`,
      tags: [singularModelName],
      parameters: [
        ...OpenAPIUtil.getDefaultApiHeaders(),
        {
          name: "id",
          in: "path",
          required: true,
          schema: {
            type: "string",
            format: "uuid",
          },
          description: `ID of the ${singularModelName} to retrieve`,
        },
      ],
      requestBody: {
        required: false,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                select: { $ref: `#/components/schemas/${selectSchemaName}` },
                // Described once (SHARED_FIELD_SCHEMAS).
                readableColumnsOnly: sharedField(
                  READABLE_COLUMNS_ONLY_SCHEMA_NAME,
                ),
              },
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Successful response",
          content: {
            "application/json": {
              schema: {
                type: "object",
                properties: {
                  data: {
                    $ref: `#/components/schemas/${tableName}`,
                  },
                },
              },
            },
          },
        },
        ...this.getGenericStatusResponseSchema(),
        ...this.getNotFoundResponseSchema(),
      },
    });
  }

  public static getDefaultApiHeaders(): Array<
    ParameterObject | ReferenceObject
  > {
    return [];
  }

  public static generateUpdateApiSpec(data: {
    modelType: new () => DatabaseBaseModel;
    registry: OpenAPIRegistry;
  }): void {
    const modelType: new () => DatabaseBaseModel = data.modelType;
    const model: DatabaseBaseModel = new modelType();
    const tableName: string = model.tableName || "UnknownModel";
    const singularModelName: string = getApiSingularName(model) || tableName;

    // Skip generating update API if model has no update permissions or contains Public/CurrentUser permissions
    if (this.shouldExcludeApiForPermissions(model.updateRecordPermissions)) {
      return;
    }

    // Use schema names that are already registered
    const updateSchemaName: string = `${tableName}UpdateSchema`;
    const readSchemaName: string = `${tableName}ReadSchema`;

    /*
     * The lists an update can add single entries to and take them off,
     * beside `data` (Types/Database/ListChanges, #10135).
     */
    const lists: Array<string> =
      ModelSchema.getListsChangedEntryByEntry(modelType);

    data.registry.registerPath({
      method: "put",
      path: `${model.crudApiPath}/{id}`,
      operationId: `update${tableName}`,
      summary: `Update ${singularModelName}`,
      description:
        lists.length > 0
          ? `Endpoint to update an existing ${singularModelName}. To add single entries to a list of related records, or take them off, without sending the whole list, send them in ${ADD_TO_LIST_KEY} and ${REMOVE_FROM_LIST_KEY}, by the list's field: only those entries change, so one OneUptime adds at the same moment stays. A list is named in data or in these, not both.`
          : `Endpoint to update an existing ${singularModelName}`,
      tags: [singularModelName],
      parameters: [
        ...OpenAPIUtil.getDefaultApiHeaders(),
        {
          name: "id",
          in: "path",
          required: true,
          schema: {
            type: "string",
            format: "uuid",
          },
          description: `ID of the ${singularModelName} to update`,
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                data: {
                  $ref: `#/components/schemas/${updateSchemaName}`,
                },
                ...(lists.length > 0
                  ? {
                      [ADD_TO_LIST_KEY]: OpenAPIUtil.getListChangeSchema({
                        lists: lists,
                        description:
                          "The IDs of related records to add to each list, by the list's field. An entry the record has already changes nothing.",
                      }),
                      [REMOVE_FROM_LIST_KEY]: OpenAPIUtil.getListChangeSchema({
                        lists: lists,
                        description:
                          "The IDs of related records to take off each list, by the list's field. An entry the record does not have changes nothing.",
                      }),
                    }
                  : {}),
              },
              required: ["data"],
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Updated successfully",
          content: {
            "application/json": {
              schema: {
                type: "object",
                properties: {
                  data: {
                    $ref: `#/components/schemas/${readSchemaName}`,
                  },
                },
              },
            },
          },
        },
        ...this.getGenericStatusResponseSchema(),
        ...this.getNotFoundResponseSchema(),
      },
    });
  }

  /*
   * The schema of an update's addToList or removeFromList for a model whose
   * update can change `lists` entry by entry (#10135): each list's IDs, by
   * its field, and no other field.
   */
  public static getListChangeSchema(data: {
    lists: Array<string>;
    description: string;
  }): JSONObject {
    const properties: JSONObject = {};

    for (const list of data.lists) {
      properties[list] = {
        type: "array",
        items: { type: "string", format: "uuid" },
      };
    }

    return {
      type: "object",
      description: data.description,
      properties: properties,
      additionalProperties: false,
    };
  }

  public static generateDeleteApiSpec(data: {
    modelType: new () => DatabaseBaseModel;
    registry: OpenAPIRegistry;
  }): void {
    const modelType: new () => DatabaseBaseModel = data.modelType;
    const model: DatabaseBaseModel = new modelType();
    const tableName: string = model.tableName || "UnknownModel";
    const singularModelName: string = getApiSingularName(model) || tableName;

    // Skip generating delete API if model has no delete permissions or contains Public/CurrentUser permissions
    if (this.shouldExcludeApiForPermissions(model.deleteRecordPermissions)) {
      return;
    }

    /*
     * What a delete of it says besides the record (DeleteChoices): a custom
     * role that workflows run as says what they run as instead. Most
     * deletes take none, and document no body.
     */
    const deleteChoices: DeleteChoicesOfTable | null =
      getDeleteChoices(tableName);

    data.registry.registerPath({
      method: "delete",
      path: `${model.crudApiPath}/{id}`,
      operationId: `delete${tableName}`,
      summary: `Delete ${singularModelName}`,
      description: deleteChoices
        ? `Endpoint to delete a ${singularModelName}. ${deleteChoices.whenNeeded}`
        : `Endpoint to delete a ${singularModelName}`,
      tags: [singularModelName],
      ...(deleteChoices
        ? { requestBody: this.getDeleteRequestBody(deleteChoices) }
        : {}),
      parameters: [
        ...OpenAPIUtil.getDefaultApiHeaders(),
        {
          name: "id",
          in: "path",
          required: true,
          schema: {
            type: "string",
            format: "uuid",
          },
          description: `ID of the ${singularModelName} to delete`,
        },
      ],
      responses: {
        "200": {
          description: "Deleted successfully",
        },
        ...this.getGenericStatusResponseSchema(),
        ...this.getNotFoundResponseSchema(),
      },
    });
  }

  /*
   * The body of a DELETE that takes choices (DeleteChoices): miscDataProps,
   * each choice with its values or, for the ID of a record, its format.
   * Optional as a whole: a delete that needs none of them takes none. A
   * choice another one goes with says so (x-oneuptime-required-with), as
   * JSON Schema cannot.
   */
  public static getDeleteRequestBody(
    deleteChoices: DeleteChoicesOfTable,
  ): NonNullable<RouteConfig["requestBody"]> {
    const properties: Record<string, SchemaObject> = {};

    for (const choice of deleteChoices.choices) {
      // The record an ID names, as every other relation is marked.
      const related: DatabaseBaseModel | null = choice.relatedTableName
        ? this.getModelOfTable(choice.relatedTableName)
        : null;

      properties[choice.key] = {
        type: "string",
        description: choice.describe(getDeleteChoiceApiName),
        ...(choice.values ? { enum: [...choice.values] } : {}),
        ...(choice.relatedTableName ? { format: "uuid" } : {}),
        ...(related && choice.relatedTableName
          ? {
              "x-oneuptime-relation": {
                tag: getApiSingularName(related) || choice.relatedTableName,
                tableName: choice.relatedTableName,
              },
            }
          : {}),
        ...(choice.requiredWith
          ? {
              "x-oneuptime-required-with": {
                key: choice.requiredWith.key,
                value: choice.requiredWith.value,
              },
            }
          : {}),
      };
    }

    return {
      required: false,
      content: {
        "application/json": {
          schema: {
            type: "object",
            properties: {
              miscDataProps: {
                type: "object",
                description: deleteChoices.whenNeeded,
                properties: properties,
              },
            },
          },
        },
      },
    };
  }

  // A model of `tableName`, or null when no model has that table.
  private static getModelOfTable(tableName: string): DatabaseBaseModel | null {
    for (const ModelClass of Models) {
      const model: DatabaseBaseModel = new ModelClass();

      if (model.tableName === tableName) {
        return model;
      }
    }

    return null;
  }

  private static registerModelSchemas(
    registry: OpenAPIRegistry,
    model: DatabaseBaseModel,
  ): void {
    const tableName: string = model.tableName || "UnknownModel";
    const modelType: new () => DatabaseBaseModel =
      model.constructor as new () => DatabaseBaseModel;

    // Register the main model schema (for backwards compatibility)
    const modelSchema: ModelSchemaType = ModelSchema.getModelSchema({
      modelType: modelType,
    });
    registry.register(tableName, modelSchema);

    // Register operation-specific schemas based on permissions
    this.registerOperationSpecificSchemas(
      registry,
      tableName,
      modelType,
      model,
    );

    // Register query, select, and sort schemas
    this.registerQuerySchemas(registry, tableName, modelType);
  }

  private static registerOperationSpecificSchemas(
    registry: OpenAPIRegistry,
    tableName: string,
    modelType: new () => DatabaseBaseModel,
    model: DatabaseBaseModel,
  ): void {
    const canCreate: boolean = !this.shouldExcludeApiForPermissions(
      model.createRecordPermissions,
    );
    const canRead: boolean = !this.shouldExcludeApiForPermissions(
      model.readRecordPermissions,
    );
    const canUpdate: boolean = !this.shouldExcludeApiForPermissions(
      model.updateRecordPermissions,
    );
    const canDelete: boolean = !this.shouldExcludeApiForPermissions(
      model.deleteRecordPermissions,
    );

    if (canCreate) {
      const createSchema: ModelSchemaType = ModelSchema.getCreateModelSchema({
        modelType,
      });
      registry.register(`${tableName}CreateSchema`, createSchema);
    }

    // Register read schema whenever any operation might return it (create/update/read)
    if (canRead || canCreate || canUpdate) {
      const readSchema: ModelSchemaType = ModelSchema.getReadModelSchema({
        modelType,
      });
      registry.register(`${tableName}ReadSchema`, readSchema);
    }

    // And what a create answers, where it holds what it answers once.
    if (canCreate && ModelSchema.getShownOnceColumns(modelType).length > 0) {
      registry.register(
        `${tableName}CreatedSchema`,
        ModelSchema.getCreatedModelSchema({ modelType }),
      );
    }

    if (canUpdate) {
      const updateSchema: ModelSchemaType = ModelSchema.getUpdateModelSchema({
        modelType,
      });
      registry.register(`${tableName}UpdateSchema`, updateSchema);
    }

    if (canDelete) {
      const deleteSchema: ModelSchemaType = ModelSchema.getDeleteModelSchema({
        modelType,
      });
      registry.register(`${tableName}DeleteSchema`, deleteSchema);
    }
  }

  private static registerQuerySchemas(
    registry: OpenAPIRegistry,
    tableName: string,
    modelType: new () => DatabaseBaseModel,
  ): void {
    const querySchemaName: string = `${tableName}QuerySchema`;
    const selectSchemaName: string = `${tableName}SelectSchema`;
    const sortSchemaName: string = `${tableName}SortSchema`;
    const groupBySchemaName: string = `${tableName}GroupBySchema`;

    const querySchema: ModelSchemaType = ModelSchema.getQueryModelSchema({
      modelType: modelType,
    });
    const selectSchema: ModelSchemaType = ModelSchema.getSelectModelSchema({
      modelType: modelType,
    });
    const sortSchema: ModelSchemaType = ModelSchema.getSortModelSchema({
      modelType: modelType,
    });
    // What a grouped count groups by, for a model the spec documents one of.
    const groupBySchema: ReturnType<typeof ModelSchema.getGroupByModelSchema> =
      ModelSchema.getGroupByModelSchema({
        modelType: modelType,
      });

    registry.register(querySchemaName, querySchema);
    registry.register(selectSchemaName, selectSchema);
    registry.register(sortSchemaName, sortSchema);

    if (groupBySchema) {
      registry.register(groupBySchemaName, groupBySchema);
    }
  }

  // Analytics-specific methods

  private static registerAnalyticsModelSchemas(
    registry: OpenAPIRegistry,
    model: AnalyticsBaseModel,
  ): void {
    const tableName: string = model.tableName || "UnknownAnalyticsModel";
    const modelType: new () => AnalyticsBaseModel =
      model.constructor as new () => AnalyticsBaseModel;

    // Register the main analytics model schema
    const modelSchema: AnalyticsModelSchemaType =
      AnalyticsModelSchema.getModelSchema({
        modelType: modelType,
      });
    registry.register(tableName, modelSchema);

    // Register operation-specific schemas based on permissions
    this.registerAnalyticsOperationSpecificSchemas(
      registry,
      tableName,
      modelType,
      model,
    );

    // Register query, select, and sort schemas
    this.registerAnalyticsQuerySchemas(registry, tableName, modelType);
  }

  private static registerAnalyticsOperationSpecificSchemas(
    registry: OpenAPIRegistry,
    tableName: string,
    modelType: new () => AnalyticsBaseModel,
    model: AnalyticsBaseModel,
  ): void {
    const canCreate: boolean = !this.shouldExcludeApiForPermissions(
      model.getCreatePermissions(),
    );
    const canRead: boolean = !this.shouldExcludeApiForPermissions(
      model.getReadPermissions(),
    );
    const canUpdate: boolean = !this.shouldExcludeApiForPermissions(
      model.getUpdatePermissions(),
    );
    const canDelete: boolean = !this.shouldExcludeApiForPermissions(
      model.getDeletePermissions(),
    );

    if (canCreate) {
      const createSchema: AnalyticsModelSchemaType =
        AnalyticsModelSchema.getCreateModelSchema({
          modelType,
        });
      registry.register(`${tableName}CreateSchema`, createSchema);
    }

    if (canRead || canCreate || canUpdate) {
      const readSchema: AnalyticsModelSchemaType =
        AnalyticsModelSchema.getModelSchema({
          modelType,
        });
      registry.register(`${tableName}ReadSchema`, readSchema);
    }

    if (canUpdate) {
      const updateSchema: AnalyticsModelSchemaType =
        AnalyticsModelSchema.getUpdateModelSchema({
          modelType,
        });
      registry.register(`${tableName}UpdateSchema`, updateSchema);
    }

    if (canDelete) {
      const deleteSchema: AnalyticsModelSchemaType =
        AnalyticsModelSchema.getModelSchema({
          modelType,
        });
      registry.register(`${tableName}DeleteSchema`, deleteSchema);
    }
  }

  private static registerAnalyticsQuerySchemas(
    registry: OpenAPIRegistry,
    tableName: string,
    modelType: new () => AnalyticsBaseModel,
  ): void {
    const querySchemaName: string = `${tableName}QuerySchema`;
    const selectSchemaName: string = `${tableName}SelectSchema`;
    const sortSchemaName: string = `${tableName}SortSchema`;
    const groupBySchemaName: string = `${tableName}GroupBySchema`;

    const querySchema: AnalyticsModelSchemaType =
      AnalyticsModelSchema.getQueryModelSchema({
        modelType: modelType,
      });
    const selectSchema: AnalyticsModelSchemaType =
      AnalyticsModelSchema.getSelectModelSchema({
        modelType: modelType,
      });
    const sortSchema: AnalyticsModelSchemaType =
      AnalyticsModelSchema.getSortModelSchema({
        modelType: modelType,
      });
    const groupBySchema: AnalyticsModelSchemaType =
      AnalyticsModelSchema.getGroupByModelSchema({
        modelType: modelType,
      });

    registry.register(querySchemaName, querySchema);
    registry.register(selectSchemaName, selectSchema);
    registry.register(sortSchemaName, sortSchema);
    registry.register(groupBySchemaName, groupBySchema);
  }

  // Analytics API generation methods

  private static generateAnalyticsListApiSpec(data: {
    modelType: new () => AnalyticsBaseModel;
    registry: OpenAPIRegistry;
  }): void {
    const modelType: new () => AnalyticsBaseModel = data.modelType;
    const model: AnalyticsBaseModel = new modelType();
    const tableName: string = model.tableName || "UnknownAnalyticsModel";
    const singularModelName: string = getApiSingularName(model) || tableName;

    // Use schema names that are already registered
    const querySchemaName: string = `${tableName}QuerySchema`;
    const selectSchemaName: string = `${tableName}SelectSchema`;
    const sortSchemaName: string = `${tableName}SortSchema`;
    const groupBySchemaName: string = `${tableName}GroupBySchema`;

    data.registry.registerPath({
      method: "post",
      path: `${model.crudApiPath}/get-list`,
      operationId: `list${tableName}`,
      summary: `List ${singularModelName}`,
      description: `Endpoint to list all ${singularModelName} items`,
      tags: [singularModelName],
      parameters: [...OpenAPIUtil.getDefaultApiHeaders()],
      requestBody: {
        required: false,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                query: { $ref: `#/components/schemas/${querySchemaName}` },
                select: { $ref: `#/components/schemas/${selectSchemaName}` },
                sort: { $ref: `#/components/schemas/${sortSchemaName}` },
                groupBy: { $ref: `#/components/schemas/${groupBySchemaName}` },
                // Each described once (SHARED_FIELD_SCHEMAS).
                limit: sharedField(LIST_LIMIT_SCHEMA_NAME),
                skip: sharedField(LIST_SKIP_SCHEMA_NAME),
              },
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Successful response",
          content: {
            "application/json": {
              schema: {
                type: "object",
                properties: {
                  data: {
                    type: "array",
                    items: {
                      $ref: `#/components/schemas/${tableName}`,
                    },
                  },
                  count: { type: "number" },
                },
              },
            },
          },
        },
        ...this.getGenericStatusResponseSchema(),
      },
    });
  }

  private static generateAnalyticsCountApiSpec(data: {
    modelType: new () => AnalyticsBaseModel;
    registry: OpenAPIRegistry;
  }): void {
    const modelType: new () => AnalyticsBaseModel = data.modelType;
    const model: AnalyticsBaseModel = new modelType();
    const tableName: string = model.tableName || "UnknownAnalyticsModel";
    const singularModelName: string = getApiSingularName(model) || tableName;

    // Use schema name that is already registered
    const querySchemaName: string = `${tableName}QuerySchema`;

    data.registry.registerPath({
      method: "post",
      path: `${model.crudApiPath}/count`,
      operationId: `count${tableName}`,
      summary: `Count ${singularModelName}`,
      description: `Endpoint to count ${singularModelName} items`,
      tags: [singularModelName],
      parameters: [...OpenAPIUtil.getDefaultApiHeaders()],
      requestBody: {
        required: false,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                query: { $ref: `#/components/schemas/${querySchemaName}` },
              },
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Successful response",
          content: {
            "application/json": {
              schema: {
                type: "object",
                properties: {
                  count: { type: "number" },
                },
              },
            },
          },
        },
        ...this.getGenericStatusResponseSchema(),
      },
    });
  }

  private static generateAnalyticsCreateApiSpec(data: {
    modelType: new () => AnalyticsBaseModel;
    registry: OpenAPIRegistry;
  }): void {
    const modelType: new () => AnalyticsBaseModel = data.modelType;
    const model: AnalyticsBaseModel = new modelType();
    const tableName: string = model.tableName || "UnknownAnalyticsModel";
    const singularModelName: string = getApiSingularName(model) || tableName;

    // Skip generating create API if model has no create permissions or contains Public/CurrentUser permissions
    if (this.shouldExcludeApiForPermissions(model.getCreatePermissions())) {
      return;
    }

    // Use schema names that are already registered
    const createSchemaName: string = `${tableName}CreateSchema`;
    const readSchemaName: string = `${tableName}ReadSchema`;

    data.registry.registerPath({
      method: "post",
      path: `${model.crudApiPath}`,
      operationId: `create${tableName}`,
      summary: `Create ${singularModelName}`,
      description: `Endpoint to create a new ${singularModelName}`,
      tags: [singularModelName],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                data: {
                  $ref: `#/components/schemas/${createSchemaName}`,
                },
              },
              required: ["data"],
            },
          },
        },
      },
      responses: {
        "201": {
          description: "Created successfully",
          content: {
            "application/json": {
              schema: {
                type: "object",
                properties: {
                  data: {
                    $ref: `#/components/schemas/${readSchemaName}`,
                  },
                },
              },
            },
          },
        },
        ...this.getGenericStatusResponseSchema(),
      },
    });
  }

  private static generateAnalyticsGetApiSpec(data: {
    modelType: new () => AnalyticsBaseModel;
    registry: OpenAPIRegistry;
  }): void {
    const modelType: new () => AnalyticsBaseModel = data.modelType;
    const model: AnalyticsBaseModel = new modelType();
    const tableName: string = model.tableName || "UnknownAnalyticsModel";
    const singularModelName: string = getApiSingularName(model) || tableName;

    // Skip generating get API if model has no read permissions or contains Public/CurrentUser permissions
    if (this.shouldExcludeApiForPermissions(model.getReadPermissions())) {
      return;
    }

    // Use schema name that is already registered
    const selectSchemaName: string = `${tableName}SelectSchema`;

    data.registry.registerPath({
      method: "post",
      // BaseAnalyticsAPI routes get-item at /:id/get-item; a bare /:id POST does not exist.
      path: `${model.crudApiPath}/{id}/get-item`,
      operationId: `get${tableName}`,
      summary: `Get ${singularModelName}`,
      description: `Endpoint to retrieve a single ${singularModelName} by ID`,
      tags: [singularModelName],
      parameters: [
        ...OpenAPIUtil.getDefaultApiHeaders(),
        {
          name: "id",
          in: "path",
          required: true,
          schema: {
            type: "string",
            format: "uuid",
          },
          description: `ID of the ${singularModelName} to retrieve`,
        },
      ],
      requestBody: {
        required: false,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                select: { $ref: `#/components/schemas/${selectSchemaName}` },
              },
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Successful response",
          content: {
            "application/json": {
              schema: {
                type: "object",
                properties: {
                  data: {
                    $ref: `#/components/schemas/${tableName}`,
                  },
                },
              },
            },
          },
        },
        ...this.getGenericStatusResponseSchema(),
        ...this.getNotFoundResponseSchema(),
      },
    });
  }

  private static generateAnalyticsUpdateApiSpec(data: {
    modelType: new () => AnalyticsBaseModel;
    registry: OpenAPIRegistry;
  }): void {
    const modelType: new () => AnalyticsBaseModel = data.modelType;
    const model: AnalyticsBaseModel = new modelType();
    const tableName: string = model.tableName || "UnknownAnalyticsModel";
    const singularModelName: string = getApiSingularName(model) || tableName;

    // Skip generating update API if model has no update permissions or contains Public/CurrentUser permissions
    if (this.shouldExcludeApiForPermissions(model.getUpdatePermissions())) {
      return;
    }

    // Use schema names that are already registered
    const updateSchemaName: string = `${tableName}UpdateSchema`;
    const readSchemaName: string = `${tableName}ReadSchema`;

    data.registry.registerPath({
      method: "put",
      path: `${model.crudApiPath}/{id}`,
      operationId: `update${tableName}`,
      summary: `Update ${singularModelName}`,
      description: `Endpoint to update an existing ${singularModelName}`,
      tags: [singularModelName],
      parameters: [
        ...OpenAPIUtil.getDefaultApiHeaders(),
        {
          name: "id",
          in: "path",
          required: true,
          schema: {
            type: "string",
            format: "uuid",
          },
          description: `ID of the ${singularModelName} to update`,
        },
      ],
      requestBody: {
        required: true,
        content: {
          "application/json": {
            schema: {
              type: "object",
              properties: {
                data: {
                  $ref: `#/components/schemas/${updateSchemaName}`,
                },
              },
              required: ["data"],
            },
          },
        },
      },
      responses: {
        "200": {
          description: "Updated successfully",
          content: {
            "application/json": {
              schema: {
                type: "object",
                properties: {
                  data: {
                    $ref: `#/components/schemas/${readSchemaName}`,
                  },
                },
              },
            },
          },
        },
        ...this.getGenericStatusResponseSchema(),
        ...this.getNotFoundResponseSchema(),
      },
    });
  }

  private static generateAnalyticsDeleteApiSpec(data: {
    modelType: new () => AnalyticsBaseModel;
    registry: OpenAPIRegistry;
  }): void {
    const modelType: new () => AnalyticsBaseModel = data.modelType;
    const model: AnalyticsBaseModel = new modelType();
    const tableName: string = model.tableName || "UnknownAnalyticsModel";
    const singularModelName: string = getApiSingularName(model) || tableName;

    // Skip generating delete API if model has no delete permissions or contains Public/CurrentUser permissions
    if (this.shouldExcludeApiForPermissions(model.getDeletePermissions())) {
      return;
    }

    data.registry.registerPath({
      method: "delete",
      path: `${model.crudApiPath}/{id}`,
      operationId: `delete${tableName}`,
      summary: `Delete ${singularModelName}`,
      description: `Endpoint to delete a ${singularModelName}`,
      tags: [singularModelName],
      parameters: [
        ...OpenAPIUtil.getDefaultApiHeaders(),
        {
          name: "id",
          in: "path",
          required: true,
          schema: {
            type: "string",
            format: "uuid",
          },
          description: `ID of the ${singularModelName} to delete`,
        },
      ],
      responses: {
        "200": {
          description: "Deleted successfully",
        },
        ...this.getGenericStatusResponseSchema(),
        ...this.getNotFoundResponseSchema(),
      },
    });
  }
}
