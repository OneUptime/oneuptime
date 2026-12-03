import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";
import zlib from "zlib";
import type OpenAPIUtilClass from "../../../Server/Utils/OpenAPI";
import type OpenAPISpecThreadClass from "../../../Server/Utils/OpenAPISpecThread";
import type { OpenAPISpecResponse } from "../../../Server/Utils/OpenAPISpecThread";
import type * as PrebuiltModule from "../../../Server/Utils/OpenAPISpecPrebuilt";
import type * as PrebuildModule from "../../../Server/Utils/OpenAPISpecPrebuild";
import type LoggerClass from "../../../Server/Utils/Logger";
import { JSONObject } from "../../../Types/JSON";

/*
 * THE OPENAPI SPEC THE APP IMAGE BUILDS (#12497).
 *
 * Every API pod used to build the whole spec at each start, in a thread
 * (OpenAPISpecThread): 7 to 10 s of a core, and up to 700 MB more RSS. Now
 * the image builds it once, when it is built (OpenAPISpecPrebuild.ts), with a
 * placeholder for the server URL. A pod reads that file and puts in its own
 * URL (OpenAPISpecPrebuilt.ts). These tests build the real prebuilt spec and
 * check that:
 * - read back with a deployment's server URL, it is the document and ETag
 *   the thread builds for that deployment, byte for byte;
 * - it names the deployment nowhere else, so that one URL is all that
 *   differs from one deployment to the next;
 * - the App serves it, and starts no thread for it. A ?group= spec is still
 *   the thread's, and so is the whole spec when there is no prebuilt one, or
 *   when the prebuilt one can't be read.
 *
 * The modules are loaded with HOST set to a host no description could name,
 * so it can be found if the document names it anywhere.
 */

const HOST: string = "openapi-prebuilt-spec.invalid";
const SERVER_URL: string = `https://${HOST}/api`;

// Loading the models through ts-node, then building the spec twice.
const BUILD_TIME_LIMIT_IN_MS: number = 600000;

interface Loaded {
  OpenAPIUtil: typeof OpenAPIUtilClass;
  OpenAPISpecThread: typeof OpenAPISpecThreadClass;
  logger: typeof LoggerClass;
  prebuilt: typeof PrebuiltModule;
  prebuild: typeof PrebuildModule;
}

// The modules, loaded afresh where HOST and HTTP_PROTOCOL make SERVER_URL.
function loadForTheDeployment(): Loaded {
  const before: Record<string, string | undefined> = {
    HOST: process.env["HOST"],
    HTTP_PROTOCOL: process.env["HTTP_PROTOCOL"],
  };
  let loaded: Loaded | null = null;

  process.env["HOST"] = HOST;
  process.env["HTTP_PROTOCOL"] = "https";

  try {
    jest.isolateModules(() => {
      /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
      loaded = {
        OpenAPIUtil: require("../../../Server/Utils/OpenAPI").default,
        OpenAPISpecThread: require("../../../Server/Utils/OpenAPISpecThread")
          .default,
        logger: require("../../../Server/Utils/Logger").default,
        prebuilt: require("../../../Server/Utils/OpenAPISpecPrebuilt"),
        prebuild: require("../../../Server/Utils/OpenAPISpecPrebuild"),
      };
      /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    });
  } finally {
    for (const [name, value] of Object.entries(before)) {
      if (value === undefined) {
        delete process.env[name];
      } else {
        process.env[name] = value;
      }
    }
  }

  return loaded!;
}

function gunzipped(gzipped: Buffer): Buffer {
  return zlib.gunzipSync(gzipped);
}

function response(name: string): OpenAPISpecResponse {
  return { gzip: Buffer.from(name), etag: `W/"${name}"`, bytes: name.length };
}

let folder: string;
let the: Loaded;

beforeAll(() => {
  folder = fs.mkdtempSync(path.join(os.tmpdir(), "openapi-prebuilt-"));
  the = loadForTheDeployment();
});

afterAll(() => {
  fs.rmSync(folder, { recursive: true, force: true });
});

afterEach(() => {
  jest.restoreAllMocks();
  // Nothing kept from the test before.
  Reflect.set(the.OpenAPIUtil, "specResponse", null);
  (
    Reflect.get(the.OpenAPIUtil, "scopedSpecResponses") as Map<string, unknown>
  ).clear();
  the.OpenAPIUtil.setPrebuiltSpecPath(the.prebuilt.PREBUILT_OPENAPI_SPEC_PATH);
});

describe("the whole OpenAPI spec, built when the image is", () => {
  let prebuiltFile: string;
  let threadBuilt: OpenAPISpecResponse;

  beforeAll(() => {
    prebuiltFile = the.prebuild.writePrebuiltOpenAPISpec(
      path.join(folder, "openapi-spec", "spec.json.gz"),
    ).filePath;
    // What the thread builds (OpenAPISpecWorker.cjs) for this deployment.
    threadBuilt = the.OpenAPIUtil.buildOpenAPISpecResponse();
  }, BUILD_TIME_LIMIT_IN_MS);

  test("read back with the deployment's server URL, is the document and ETag the thread builds", async () => {
    const served: OpenAPISpecResponse | null =
      await the.prebuilt.readPrebuiltOpenAPISpec({
        filePath: prebuiltFile,
        serverUrl: SERVER_URL,
      });

    expect(served).not.toBeNull();
    expect(served!.etag).toBe(threadBuilt.etag);
    expect(served!.bytes).toBe(threadBuilt.bytes);
    expect(gunzipped(served!.gzip).equals(gunzipped(threadBuilt.gzip))).toBe(
      true,
    );

    const spec: JSONObject = JSON.parse(
      gunzipped(served!.gzip).toString("utf8"),
    );
    expect(spec["servers"]).toEqual([
      { url: SERVER_URL, description: "API Server" },
    ]);
    expect(Object.keys(spec["paths"] as JSONObject).length).toBeGreaterThan(
      2000,
    );
  });

  test("names the deployment nowhere but its server URL, which is the placeholder", () => {
    const json: string = gunzipped(fs.readFileSync(prebuiltFile)).toString(
      "utf8",
    );

    expect(json).not.toContain(HOST);
    expect(JSON.parse(json).servers).toEqual([
      {
        url: the.prebuilt.OPENAPI_SPEC_SERVER_URL_PLACEHOLDER,
        description: "API Server",
      },
    ]);
  });

  test("is what the App serves, read once for every caller, and no thread starts for it", async () => {
    the.OpenAPIUtil.setPrebuiltSpecPath(prebuiltFile);
    const build: ReturnType<typeof jest.fn> = jest
      .spyOn(the.OpenAPISpecThread, "build")
      .mockResolvedValue(response("scoped")) as unknown as ReturnType<
      typeof jest.fn
    >;

    const [first, second] = await Promise.all([
      the.OpenAPIUtil.getOpenAPISpecResponse(),
      the.OpenAPIUtil.getScopedOpenAPISpecResponse([]),
    ]);

    expect(build).not.toHaveBeenCalled();
    expect(the.OpenAPISpecThread.isRunning()).toBe(false);
    expect(first.etag).toBe(threadBuilt.etag);
    expect(second).toBe(first);
    expect(await the.OpenAPIUtil.getOpenAPISpecResponse()).toBe(first);

    // A ?group= spec is built in the thread, as before.
    expect(
      await the.OpenAPIUtil.getScopedOpenAPISpecResponse(["monitors"]),
    ).toEqual(response("scoped"));
    expect(build).toHaveBeenCalledTimes(1);
    expect(build).toHaveBeenCalledWith(["monitors"]);
  });
});

describe("where the App has no prebuilt spec it can read", () => {
  test("with none (the App run from its sources), the thread builds it, asked at once", async () => {
    the.OpenAPIUtil.setPrebuiltSpecPath(path.join(folder, "none.json.gz"));
    const build: ReturnType<typeof jest.fn> = jest
      .spyOn(the.OpenAPISpecThread, "build")
      .mockResolvedValue(response("whole")) as unknown as ReturnType<
      typeof jest.fn
    >;

    const asking: Promise<OpenAPISpecResponse> =
      the.OpenAPIUtil.getOpenAPISpecResponse();

    expect(build).toHaveBeenCalledWith([]);
    expect(await asking).toEqual(response("whole"));
  });

  test("with one that can't be read, it says so, and the thread builds it", async () => {
    const broken: string = path.join(folder, "broken.json.gz");
    fs.writeFileSync(broken, "not gzip");
    the.OpenAPIUtil.setPrebuiltSpecPath(broken);
    const build: ReturnType<typeof jest.fn> = jest
      .spyOn(the.OpenAPISpecThread, "build")
      .mockResolvedValue(response("whole")) as unknown as ReturnType<
      typeof jest.fn
    >;
    const error: ReturnType<typeof jest.fn> = jest
      .spyOn(the.logger, "error")
      .mockImplementation((): void => {}) as unknown as ReturnType<
      typeof jest.fn
    >;

    expect(await the.OpenAPIUtil.getOpenAPISpecResponse()).toEqual(
      response("whole"),
    );
    expect(build).toHaveBeenCalledWith([]);
    expect(String(error.mock.calls[0]?.[0])).toContain(broken);
  });
});

describe("a prebuilt spec's file", () => {
  const PLACEHOLDER: () => string = (): string => {
    return the.prebuilt.OPENAPI_SPEC_SERVER_URL_PLACEHOLDER;
  };

  function documentWith(url: string): JSONObject {
    return {
      openapi: "3.0.0",
      info: { description: 'Says "spec" and \\ and ü.' },
      servers: [{ url: url, description: "API Server" }],
      paths: {},
    };
  }

  function write(name: string, json: Buffer): string {
    const filePath: string = path.join(folder, name);
    fs.writeFileSync(filePath, the.prebuilt.prebuiltOpenAPISpecOf(json));
    return filePath;
  }

  test.each([
    "https://status.example.com/api",
    "http://ünïcode.example.com:8080/api",
  ])(
    "takes the server URL %s as JSON.stringify writes it, and so the ETag of that document",
    async (url: string) => {
      const filePath: string = write(
        "small.json.gz",
        Buffer.from(JSON.stringify(documentWith(PLACEHOLDER())), "utf8"),
      );
      const expected: Buffer = Buffer.from(
        JSON.stringify(documentWith(url)),
        "utf8",
      );

      const served: OpenAPISpecResponse | null =
        await the.prebuilt.readPrebuiltOpenAPISpec({
          filePath: filePath,
          serverUrl: url,
        });

      expect(gunzipped(served!.gzip).equals(expected)).toBe(true);
      expect(served!.etag).toBe(
        the.prebuilt.openAPISpecResponseOf(expected, zlib.gzipSync(expected))
          .etag,
      );
      expect(served!.bytes).toBe(expected.length);
    },
  );

  test("must name the placeholder exactly once", async () => {
    const none: Buffer = Buffer.from(
      JSON.stringify(documentWith(SERVER_URL)),
      "utf8",
    );
    const twice: Buffer = Buffer.from(
      JSON.stringify({
        ...documentWith(PLACEHOLDER()),
        externalDocs: { url: PLACEHOLDER() },
      }),
      "utf8",
    );

    expect(() => {
      return the.prebuilt.prebuiltOpenAPISpecOf(none);
    }).toThrow(/nowhere/);
    expect(() => {
      return the.prebuilt.prebuiltOpenAPISpecOf(twice);
    }).toThrow(/more than once/);

    const filePath: string = path.join(folder, "twice.json.gz");
    fs.writeFileSync(filePath, zlib.gzipSync(twice));
    await expect(
      the.prebuilt.readPrebuiltOpenAPISpec({
        filePath: filePath,
        serverUrl: SERVER_URL,
      }),
    ).rejects.toThrow(/more than once/);
  });

  test("is not there: no prebuilt spec", async () => {
    expect(
      await the.prebuilt.readPrebuiltOpenAPISpec({
        filePath: path.join(folder, "missing.json.gz"),
        serverUrl: SERVER_URL,
      }),
    ).toBeNull();
  });

  // Whether these tests run in a git checkout, as a dev server does.
  function inGitCheckout(): boolean {
    for (
      let current: string = __dirname;
      path.dirname(current) !== current;
      current = path.dirname(current)
    ) {
      if (fs.existsSync(path.join(current, ".git"))) {
        return true;
      }
    }
    return false;
  }

  (inGitCheckout() ? test : test.skip)(
    "is written where the App reads it only outside a git checkout: elsewhere with --out",
    () => {
      expect(() => {
        return the.prebuild.prebuiltOpenAPISpecPathFor([]);
      }).toThrow(/git checkout/);
      expect(the.prebuild.prebuiltOpenAPISpecPathFor(["--out", folder])).toBe(
        path.resolve(folder),
      );
      expect(() => {
        return the.prebuild.prebuiltOpenAPISpecPathFor(["--out"]);
      }).toThrow(/--out needs the file/);
    },
  );
});
