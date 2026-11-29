import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
} from "../Utils/Express";
import Response from "../Utils/Response";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import OpenAPIUtil, { OpenAPISpecResponse } from "../Utils/OpenAPI";
import {
  OPENAPI_SPEC_GROUPS,
  OpenApiSpecGroupDefinition,
  parseOpenApiSpecGroups,
} from "../../Utils/ApiResourceCategories";
import zlib from "zlib";

export interface StatusAPIOptions {
  readyCheck: () => Promise<void>;
  liveCheck: () => Promise<void>;
  globalCacheCheck?: (() => Promise<void>) | undefined;
  analyticsDatabaseCheck?: (() => Promise<void>) | undefined;
  databaseCheck?: (() => Promise<void>) | undefined;
}

export default class OpenAPI {
  public static getRouter(): ExpressRouter {
    const router: ExpressRouter = Express.getRouter();

    router.get("/openapi/spec", (req: ExpressRequest, res: ExpressResponse) => {
      const rawGroupQuery: unknown = req.query["group"];
      const groupParam: string = Array.isArray(rawGroupQuery)
        ? rawGroupQuery.map(String).join(",")
        : typeof rawGroupQuery === "string"
          ? rawGroupQuery
          : "";

      let spec: OpenAPISpecResponse;

      if (groupParam.trim().length > 0) {
        const { groups, invalid } = parseOpenApiSpecGroups(groupParam);

        if (invalid.length > 0) {
          const validGroups: string = OPENAPI_SPEC_GROUPS.map(
            (group: OpenApiSpecGroupDefinition): string => {
              return group.key;
            },
          ).join(", ");

          return Response.sendErrorResponse(
            req,
            res,
            new BadDataException(
              `Unknown OpenAPI spec group: ${invalid.join(", ")}. Choose one or more of: ${validGroups}.`,
            ),
            { isClientRefusal: true },
          );
        }

        spec = OpenAPIUtil.getScopedOpenAPISpecResponse(groups);
      } else {
        // Built at boot and kept gzipped (OpenAPIUtil.getOpenAPISpecResponse).
        spec = OpenAPIUtil.getOpenAPISpecResponse();
      }

      // ?output-type=csv, which every JSON response takes: the document as CSV.
      if (req.query["output-type"] === "csv") {
        return Response.sendJsonObjectResponse(
          req,
          res,
          JSON.parse(zlib.gunzipSync(spec.gzip).toString("utf8")) as JSONObject,
        );
      }

      return Response.sendGzippedJsonResponse(req, res, spec);
    });

    return router;
  }
}
