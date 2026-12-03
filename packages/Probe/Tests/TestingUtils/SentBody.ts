import { JSONObject } from "Common/Types/JSON";
import zlib from "zlib";

/*
 * The JSON a probe's upload carried, as OneUptime reads it: the body
 * itself, or - for a batch of 8 KB and more, which a probe sends
 * gzip-compressed (ProbeUploadBody, #12304) - its bytes, inflated and read.
 */
export default function sentBody(data: unknown): JSONObject {
  if (Buffer.isBuffer(data)) {
    return JSON.parse(zlib.gunzipSync(data).toString("utf8")) as JSONObject;
  }

  return data as JSONObject;
}
