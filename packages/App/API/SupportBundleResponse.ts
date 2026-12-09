import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import { JSONObject } from "Common/Types/JSON";
import { promisify } from "util";
import zlib from "zlib";

/*
 * THE SUPPORT BUNDLE, SENT GZIPPED AND NEVER KEPT BY A CACHE (#12796).
 *
 * A bundle runs to megabytes - the schemas, every process's warnings and
 * errors, failed jobs - and is mostly text, so a client that accepts gzip
 * (the Admin Dashboard's download, `curl --compressed`) gets it gzipped, a
 * fraction of the bytes; one that does not gets it as it is. It is
 * compressed off the event loop, so the app answers other requests
 * meanwhile. It holds what only a master admin may read, so nothing keeps
 * a copy of it (Cache-Control: no-store).
 */

const gzip: (buffer: zlib.InputType) => Promise<Buffer> = promisify(zlib.gzip);

export async function sendSupportBundle(
  req: ExpressRequest,
  res: ExpressResponse,
  bundle: JSONObject,
): Promise<void> {
  const raw: Buffer = Buffer.from(JSON.stringify(bundle), "utf8");

  Response.sendCachedJsonResponse(
    req,
    res,
    {
      jsonObject: bundle,
      raw,
      gzip: await gzip(raw),
      // Never cached, so never compared: no ETag goes with no-store.
      etag: "",
      bytes: raw.length,
    },
    { setNoCache: true },
  );
}
