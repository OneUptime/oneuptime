import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import BadDataException from "../../Types/Exception/BadDataException";
import TooManyRequestsException from "../../Types/Exception/TooManyRequestsException";
import { JSONObject } from "../../Types/JSON";
import OpenAPIUtil, { OpenAPISpecResponse } from "../Utils/OpenAPI";
import { OpenAPISpecBusyError } from "../Utils/OpenAPISpecThread";
import {
  OPENAPI_SPEC_GROUPS,
  OpenApiSpecGroupDefinition,
  parseOpenApiSpecGroups,
} from "../../Utils/ApiResourceCategories";
import { promisify } from "util";
import zlib from "zlib";

const gunzip: (buffer: Buffer) => Promise<Buffer> = promisify(zlib.gunzip);

// When to ask again, in seconds, when the spec's thread has too much to build.
export const OPENAPI_SPEC_BUSY_RETRY_AFTER_IN_SECONDS: number = 10;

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

    router.get(
      "/openapi/spec",
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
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

            spec = await OpenAPIUtil.getScopedOpenAPISpecResponse(groups);
          } else {
            /*
             * Built in the spec's own thread a few seconds after boot, and
             * kept gzipped (OpenAPIUtil.getOpenAPISpecResponse).
             */
            spec = await OpenAPIUtil.getOpenAPISpecResponse();
          }

          // ?output-type=csv, which every JSON response takes: the document as CSV.
          if (req.query["output-type"] === "csv") {
            return Response.sendJsonObjectResponse(
              req,
              res,
              JSON.parse(
                (await gunzip(spec.gzip)).toString("utf8"),
              ) as JSONObject,
            );
          }

          return Response.sendGzippedJsonResponse(req, res, spec);
        } catch (err) {
          /*
           * Too many other specs wait to be built (OpenAPISpecThread): this
           * one is built once they are, so the client asks again shortly.
           */
          if (err instanceof OpenAPISpecBusyError) {
            res.setHeader(
              "Retry-After",
              String(OPENAPI_SPEC_BUSY_RETRY_AFTER_IN_SECONDS),
            );

            return Response.sendErrorResponse(
              req,
              res,
              new TooManyRequestsException(err.message),
            );
          }

          return next(err);
        }
      },
    );

    return router;
  }
}
