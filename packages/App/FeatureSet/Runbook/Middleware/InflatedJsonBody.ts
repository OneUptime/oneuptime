import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import BadDataException from "Common/Types/Exception/BadDataException";

/*
 * A gzipped body, as an AI agent's ingest route reads it. StartServer
 * inflates a Content-Encoding: gzip request into its bytes on req.body
 * (GzipRequestBodyMiddleware): the Resource AI agent's catalog reports
 * (#11752), and the result of either agent's job over 1 KB - up to a
 * megabyte of kubectl or CLI output, mostly JSON (#12466). Read here into
 * the JSON object it holds, before the agent's id and key are looked for in
 * it, so every route after reads it as any other body.
 *
 * False once a body that is not a JSON object has been answered with a 400.
 */
export default class InflatedJsonBody {
  public static read(req: ExpressRequest, res: ExpressResponse): boolean {
    if (!Buffer.isBuffer(req.body)) {
      return true;
    }

    let parsed: unknown;

    try {
      parsed = JSON.parse(req.body.toString("utf8"));
    } catch {
      Response.sendErrorResponse(
        req,
        res,
        new BadDataException("Invalid JSON payload."),
      );
      return false;
    }

    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      Response.sendErrorResponse(
        req,
        res,
        new BadDataException("Request body must be a JSON object."),
      );
      return false;
    }

    req.body = parsed;
    return true;
  }
}
