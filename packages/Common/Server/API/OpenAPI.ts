import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "../Utils/Express";
import Response from "../Utils/Response";
import BadDataException from "../../Types/Exception/BadDataException";
import TooManyRequestsException from "../../Types/Exception/TooManyRequestsException";
import OpenAPIUtil, { OpenAPISpecResponse } from "../Utils/OpenAPI";
import { OpenAPISpecBusyError } from "../Utils/OpenAPISpecThread";
import {
  OPENAPI_SPEC_GROUPS,
  OpenApiSpecGroupDefinition,
  parseOpenApiSpecGroups,
} from "../../Utils/ApiResourceCategories";

// When to ask again, in seconds, when the spec's thread has too much to build.
export const OPENAPI_SPEC_BUSY_RETRY_AFTER_IN_SECONDS: number = 10;

/*
 * The spec is JSON only: ?output-type=csv, which list requests take, is
 * refused here with a 400 (#12496).
 *
 * It used to be taken, as by every JSON response: the route gunzipped the
 * 24 MB JSON, then parsed it and turned it into a 26 MB CSV on the event
 * loop, 0.4 to 0.8 s of it at every request, for anyone (the route needs no
 * sign-in). That CSV was of no use as one: its 7 columns are the spec's
 * top-level keys, and each cell the JSON of one, quotes doubled
 * ("components" alone 18 MB), where a spreadsheet's cell holds 32,767
 * characters (Excel) or 50,000 (Google Sheets).
 */
export const OPENAPI_SPEC_CSV_REFUSAL: string =
  "The OpenAPI specification is served as JSON only. Ask for it without ?output-type=csv.";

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
          // Before anything is built or read (OPENAPI_SPEC_CSV_REFUSAL).
          if (req.query["output-type"] === "csv") {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(OPENAPI_SPEC_CSV_REFUSAL),
              { isClientRefusal: true },
            );
          }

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
