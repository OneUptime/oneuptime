import { ProbeExpressRequest } from "../Types/Request";
import { ExpressResponse, NextFunction } from "Common/Server/Utils/Express";
import RequestBodyJson from "Common/Server/Utils/RequestBodyJson";
import Response from "Common/Server/Utils/Response";
import BadDataException from "Common/Types/Exception/BadDataException";

/*
 * A PROBE'S BATCH, GZIP-COMPRESSED OR NOT (#12304).
 *
 * A probe sends its check results, device polls, syslog, flows and SNMP
 * traps gzip-compressed once a batch's JSON reaches 8 KB (Probe/Utils/
 * ProbeUploadBody): they compress five to ten times. StartServer inflates
 * a gzip body before routing - held to the route's limit on both sides,
 * and a JSON body's values counted as it inflates (GzipRequestBody) - and
 * hands it on as its bytes, so each route that takes such a batch reads
 * them as the JSON they are here, counted before JSON.parse sees them, on
 * the same limit, before anything reads the body: the probe's id and key
 * are in it. A body StartServer parsed - an uncompressed batch, as every
 * probe sent before - goes on as it is.
 *
 * A OneUptime from before this handed the route the bytes, which the key
 * check read as a body without a key: 400. That is what a probe reads as a
 * OneUptime older than itself, and sends the batch again uncompressed.
 */
export const PROBE_BATCH_NOT_JSON_MESSAGE: string =
  "The probe's batch is not JSON.";

export function readProbeBatchBody(
  req: ProbeExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
): void {
  const body: unknown = req.body;

  if (!Buffer.isBuffer(body) && !(body instanceof Uint8Array)) {
    return next();
  }

  try {
    req.body = RequestBodyJson.parse(body, RequestBodyJson.getLimit(req));
  } catch (err) {
    if (RequestBodyJson.isTooManyValuesError(err)) {
      return next(err);
    }

    return Response.sendErrorResponse(
      req,
      res,
      new BadDataException(PROBE_BATCH_NOT_JSON_MESSAGE),
    );
  }

  return next();
}
