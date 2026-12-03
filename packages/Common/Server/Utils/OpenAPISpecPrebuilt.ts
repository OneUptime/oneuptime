import { OpenAPISpecResponse } from "./OpenAPISpecThread";
import crypto from "crypto";
import fs from "fs";
import path from "path";
import { promisify } from "util";
import zlib from "zlib";

/*
 * THE OPENAPI SPEC THE APP IMAGE BUILDS (#12497).
 *
 * The whole spec GET /api/openapi/spec serves depends only on the code,
 * except for its server URL (servers[0].url, which comes from the
 * deployment's HTTP_PROTOCOL and HOST). So the image builds it once, when
 * the image itself is built (OpenAPISpecPrebuild.ts, run by
 * packages/App/Dockerfile.tpl), with a placeholder in place of that URL,
 * and keeps its JSON gzipped, about 1 MB.
 *
 * When an API pod first serves the spec, it reads that file and puts its own
 * URL in, then works out the ETag and gzips the result again. Measured on a
 * 23 MB document:
 * - gunzip and gzip: about 0.1 s each, in Node's thread pool;
 * - on the event loop: about 35 ms, finding the placeholder, splicing in the
 *   URL and taking the SHA-1.
 *
 * Before, every API pod built the spec at every start, in a thread of its own
 * (OpenAPISpecThread, #12168). That cost 7 to 10 s of a core and up to 700 MB
 * more RSS. The thread still builds:
 * - a ?group= spec;
 * - the whole spec wherever there is no prebuilt one: when the App runs from
 *   its TypeScript sources (development, tests), which no image build has
 *   compiled.
 */

/*
 * Where the image keeps it: Common/build/openapi-spec, beside Common's other
 * build output. A source checkout has none (.gitignore), so a dev server
 * builds the spec from the code it runs.
 */
export const PREBUILT_OPENAPI_SPEC_PATH: string = path.join(
  __dirname,
  "..",
  "..",
  "build",
  "openapi-spec",
  "spec.json.gz",
);

/*
 * The prebuilt spec's server URL, which the App replaces with its own. It is
 * not a URL, so a client can't mistake it for one. It is found as a whole JSON
 * string, so it can't match part of other text.
 */
export const OPENAPI_SPEC_SERVER_URL_PLACEHOLDER: string =
  "__ONEUPTIME_OPENAPI_SPEC_SERVER_URL__";

const PLACEHOLDER_AS_JSON: Buffer = Buffer.from(
  JSON.stringify(OPENAPI_SPEC_SERVER_URL_PLACEHOLDER),
  "utf8",
);

const gzip: (buffer: zlib.InputType) => Promise<Buffer> = promisify(zlib.gzip);
const gunzip: (buffer: zlib.InputType) => Promise<Buffer> = promisify(
  zlib.gunzip,
);

/*
 * What GET /api/openapi/spec serves for a spec's JSON: the JSON gzipped, and
 * an ETag of the JSON. The ETag is weak, because the gzipped and the plain
 * body are the same document. The thread's build and the prebuilt spec both
 * get theirs here, so both give the same ETag for the same document.
 */
export function openAPISpecResponseOf(
  json: Buffer,
  gzipped: Buffer,
): OpenAPISpecResponse {
  const hash: string = crypto
    .createHash("sha1")
    .update(json)
    .digest("base64")
    .slice(0, 27);

  return {
    gzip: gzipped,
    etag: `W/"${json.length.toString(16)}-${hash}"`,
    bytes: json.length,
  };
}

// Where the placeholder is in a prebuilt spec's JSON. It must be there exactly once.
function placeholderIn(json: Buffer): number {
  const at: number = json.indexOf(PLACEHOLDER_AS_JSON);

  if (at < 0 || json.indexOf(PLACEHOLDER_AS_JSON, at + 1) >= 0) {
    throw new Error(
      `A prebuilt OpenAPI spec names its server URL as ${OPENAPI_SPEC_SERVER_URL_PLACEHOLDER}, and nothing else does, but this one has it ${at < 0 ? "nowhere" : "more than once"}.`,
    );
  }

  return at;
}

/*
 * What the image keeps for the spec whose JSON this is, which was built with
 * OPENAPI_SPEC_SERVER_URL_PLACEHOLDER as its server URL: the JSON, gzipped.
 */
export function prebuiltOpenAPISpecOf(json: Buffer): Buffer {
  placeholderIn(json);
  return zlib.gzipSync(json);
}

/*
 * Serves the prebuilt spec at filePath with serverUrl as its server URL. That
 * gives the same document and ETag the thread builds where HTTP_PROTOCOL and
 * HOST make that URL. Returns null when there is no prebuilt spec.
 */
export async function readPrebuiltOpenAPISpec(data: {
  filePath: string;
  serverUrl: string;
}): Promise<OpenAPISpecResponse | null> {
  let gzipped: Buffer;

  try {
    gzipped = await fs.promises.readFile(data.filePath);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      return null;
    }
    throw error;
  }

  const prebuilt: Buffer = await gunzip(gzipped);
  const at: number = placeholderIn(prebuilt);
  const json: Buffer = Buffer.concat([
    prebuilt.subarray(0, at),
    // Written as JSON.stringify writes the rest of the document.
    Buffer.from(JSON.stringify(data.serverUrl), "utf8"),
    prebuilt.subarray(at + PLACEHOLDER_AS_JSON.length),
  ]);

  return openAPISpecResponseOf(json, await gzip(json));
}
