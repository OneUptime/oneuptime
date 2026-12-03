import OpenAPIUtil from "./OpenAPI";
import { PREBUILT_OPENAPI_SPEC_PATH } from "./OpenAPISpecPrebuilt";
import fs from "fs";
import path from "path";

/*
 * Builds the whole OpenAPI spec the App image serves and writes it where the
 * App reads it: PREBUILT_OPENAPI_SPEC_PATH (OpenAPISpecPrebuilt.ts, #12497).
 *
 * packages/App/Dockerfile.tpl runs it in each edition's build, after
 * TsNode/Precompile.js, on the JavaScript that compiled:
 *
 *   node /usr/src/Common/Server/Utils/OpenAPISpecPrebuild.js
 *
 * Each edition builds its own, from the models its image carries.
 *
 * It refuses to write into a git checkout. A dev server runs the checkout's
 * TypeScript, so it would serve the written spec while the code that spec
 * describes changes under it. To look at one, write it elsewhere:
 *
 *   --out <file>
 */

export interface PrebuiltOpenAPISpecFile {
  filePath: string;
  // The gzipped JSON's size in bytes.
  bytes: number;
}

// The git checkout a folder is in (a .git file or folder at or above it), or null.
function gitCheckoutOf(folder: string): string | null {
  let current: string = path.resolve(folder);

  for (;;) {
    if (fs.existsSync(path.join(current, ".git"))) {
      return current;
    }

    const parent: string = path.dirname(current);

    if (parent === current) {
      return null;
    }

    current = parent;
  }
}

export function writePrebuiltOpenAPISpec(
  filePath: string,
): PrebuiltOpenAPISpecFile {
  const prebuilt: Buffer = OpenAPIUtil.buildPrebuiltOpenAPISpec();

  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, prebuilt);

  return { filePath: filePath, bytes: prebuilt.length };
}

/*
 * The file to write for these arguments: --out's, or where the App reads it
 * if that is not in a git checkout.
 */
export function prebuiltOpenAPISpecPathFor(
  args: ReadonlyArray<string>,
): string {
  const outAt: number = args.indexOf("--out");
  const out: string | undefined = outAt >= 0 ? args[outAt + 1] : undefined;

  if (outAt >= 0 && !out) {
    throw new Error("--out needs the file to write.");
  }

  if (out) {
    return path.resolve(out);
  }

  const checkout: string | null = gitCheckoutOf(
    path.dirname(PREBUILT_OPENAPI_SPEC_PATH),
  );

  if (checkout !== null) {
    throw new Error(
      `${PREBUILT_OPENAPI_SPEC_PATH} is in a git checkout (${checkout}). A dev server there would serve this spec while the code it describes changes. It is for an image's build stage. To look at one, pass --out <file> outside the checkout.`,
    );
  }

  return PREBUILT_OPENAPI_SPEC_PATH;
}

function main(args: ReadonlyArray<string>): void {
  const written: PrebuiltOpenAPISpecFile = writePrebuiltOpenAPISpec(
    prebuiltOpenAPISpecPathFor(args),
  );

  // eslint-disable-next-line no-console
  console.log(
    `Wrote the OpenAPI spec to ${written.filePath} (${written.bytes} bytes, gzipped).`,
  );
}

if (require.main === module) {
  main(process.argv.slice(2));
}
