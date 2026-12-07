import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import OpenAPIUtil, {
  OpenAPISpecResponse,
} from "../../../Server/Utils/OpenAPI";
import OpenAPISpecThread, {
  OpenAPISpecBuildError,
  OpenAPISpecBusyError,
} from "../../../Server/Utils/OpenAPISpecThread";
import {
  OPENAPI_SPEC_GROUPS,
  OpenApiSpecGroupDefinition,
  OpenApiSpecGroupKey,
} from "../../../Utils/ApiResourceCategories";

/*
 * What OpenAPIUtil keeps of the specs its thread builds (#12168): the whole
 * spec once, the last 64 scoped specs, and one build for callers who ask
 * for the same spec while it is built. The thread's build is a stand-in
 * here, finished when each test says; the App's
 * Tests/Utils/OpenAPISpecThread.test.ts tests the thread, and
 * OpenAPISpecResponse.test.ts beside it the real build in it (with the App's
 * ts-node, which the thread loads from the TypeScript sources).
 */

interface PendingBuild {
  groups: Array<OpenApiSpecGroupKey>;
  resolve: (response: OpenAPISpecResponse) => void;
  reject: (error: Error) => void;
}

let pending: Array<PendingBuild> = [];
let build: ReturnType<typeof jest.fn>;

function response(name: string): OpenAPISpecResponse {
  return { gzip: Buffer.from(name), etag: `W/"${name}"`, bytes: name.length };
}

// The groups of every build the thread was asked for, in order.
function asked(): Array<Array<OpenApiSpecGroupKey>> {
  return pending.map((item: PendingBuild): Array<OpenApiSpecGroupKey> => {
    return item.groups;
  });
}

const GROUP_KEYS: Array<OpenApiSpecGroupKey> = OPENAPI_SPEC_GROUPS.map(
  (group: OpenApiSpecGroupDefinition): OpenApiSpecGroupKey => {
    return group.key;
  },
);

// Distinct pairs of groups: more than the 64 scoped specs kept.
function pairsOfGroups(count: number): Array<Array<OpenApiSpecGroupKey>> {
  const pairs: Array<Array<OpenApiSpecGroupKey>> = [];

  for (let first: number = 0; first < GROUP_KEYS.length; first++) {
    for (let second: number = first + 1; second < GROUP_KEYS.length; second++) {
      pairs.push([GROUP_KEYS[first]!, GROUP_KEYS[second]!].sort());
    }
  }

  expect(pairs.length).toBeGreaterThanOrEqual(count);
  return pairs.slice(0, count);
}

beforeEach(() => {
  // Nothing kept from the test before.
  Reflect.set(OpenAPIUtil, "specResponse", null);
  (
    Reflect.get(OpenAPIUtil, "scopedSpecResponses") as Map<string, unknown>
  ).clear();
  (Reflect.get(OpenAPIUtil, "buildsInThread") as Map<string, unknown>).clear();

  pending = [];
  build = jest
    .spyOn(OpenAPISpecThread, "build")
    .mockImplementation(
      (
        groups: ReadonlyArray<OpenApiSpecGroupKey>,
      ): Promise<OpenAPISpecResponse> => {
        return new Promise<OpenAPISpecResponse>(
          (
            resolve: (value: OpenAPISpecResponse) => void,
            reject: (error: Error) => void,
          ) => {
            pending.push({ groups: [...groups], resolve, reject });
          },
        );
      },
    ) as unknown as ReturnType<typeof jest.fn>;
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the whole OpenAPI spec", () => {
  test("is built in the thread, once, and kept", async () => {
    const asking: Promise<OpenAPISpecResponse> =
      OpenAPIUtil.getOpenAPISpecResponse();

    expect(asked()).toEqual([[]]);
    pending[0]!.resolve(response("whole"));

    const whole: OpenAPISpecResponse = await asking;
    expect(whole).toEqual(response("whole"));

    expect(await OpenAPIUtil.getOpenAPISpecResponse()).toBe(whole);
    expect(build).toHaveBeenCalledTimes(1);
  });

  test("is one build for every caller who asks while it is built", async () => {
    const asking: Array<Promise<OpenAPISpecResponse>> = [
      OpenAPIUtil.getOpenAPISpecResponse(),
      OpenAPIUtil.getOpenAPISpecResponse(),
      OpenAPIUtil.getScopedOpenAPISpecResponse([]),
    ];

    expect(asked()).toEqual([[]]);
    pending[0]!.resolve(response("whole"));

    const answers: Array<OpenAPISpecResponse> = await Promise.all(asking);
    expect(answers[1]).toBe(answers[0]);
    expect(answers[2]).toBe(answers[0]);
  });

  test("is built again when its build failed: a failure is not kept", async () => {
    const failing: Promise<OpenAPISpecResponse> =
      OpenAPIUtil.getOpenAPISpecResponse();
    pending[0]!.reject(new OpenAPISpecBuildError("The thread ended."));
    await expect(failing).rejects.toThrow("The thread ended.");

    const again: Promise<OpenAPISpecResponse> =
      OpenAPIUtil.getOpenAPISpecResponse();
    expect(asked()).toEqual([[], []]);
    pending[1]!.resolve(response("whole"));

    expect(await again).toEqual(response("whole"));
  });
});

describe("a scoped OpenAPI spec (?group=)", () => {
  test("is built once for its groups, in whatever order and however often they are named", async () => {
    const asking: Promise<OpenAPISpecResponse> =
      OpenAPIUtil.getScopedOpenAPISpecResponse([
        "monitors",
        "core",
        "monitors",
      ]);

    expect(asked()).toEqual([["core", "monitors"]]);
    pending[0]!.resolve(response("core,monitors"));
    const scoped: OpenAPISpecResponse = await asking;

    expect(
      await OpenAPIUtil.getScopedOpenAPISpecResponse(["core", "monitors"]),
    ).toBe(scoped);
    expect(
      await OpenAPIUtil.getScopedOpenAPISpecResponse(["monitors", "core"]),
    ).toBe(scoped);
    expect(build).toHaveBeenCalledTimes(1);
  });

  test("with no groups is the whole spec, kept as the whole spec", async () => {
    const asking: Promise<OpenAPISpecResponse> =
      OpenAPIUtil.getScopedOpenAPISpecResponse([]);

    expect(asked()).toEqual([[]]);
    pending[0]!.resolve(response("whole"));
    const whole: OpenAPISpecResponse = await asking;

    expect(await OpenAPIUtil.getOpenAPISpecResponse()).toBe(whole);
    expect(build).toHaveBeenCalledTimes(1);
  });

  test("is one build for callers who ask for the same groups at once, and other groups have builds of their own", async () => {
    const asking: Array<Promise<OpenAPISpecResponse>> = [
      OpenAPIUtil.getScopedOpenAPISpecResponse(["core"]),
      OpenAPIUtil.getScopedOpenAPISpecResponse(["telemetry"]),
      OpenAPIUtil.getScopedOpenAPISpecResponse(["core"]),
    ];

    expect(asked()).toEqual([["core"], ["telemetry"]]);
    pending[1]!.resolve(response("telemetry"));
    pending[0]!.resolve(response("core"));

    const [core, telemetry, coreAgain] = await Promise.all(asking);
    expect(core).toEqual(response("core"));
    expect(coreAgain).toBe(core);
    expect(telemetry).toEqual(response("telemetry"));

    // Kept, both.
    expect(await OpenAPIUtil.getScopedOpenAPISpecResponse(["core"])).toBe(core);
    expect(await OpenAPIUtil.getScopedOpenAPISpecResponse(["telemetry"])).toBe(
      telemetry,
    );
    expect(build).toHaveBeenCalledTimes(2);
  });

  test("is kept for the last 64 asked: the oldest goes first", async () => {
    const pairs: Array<Array<OpenApiSpecGroupKey>> = pairsOfGroups(65);

    for (const pair of pairs) {
      const asking: Promise<OpenAPISpecResponse> =
        OpenAPIUtil.getScopedOpenAPISpecResponse(pair);
      pending[pending.length - 1]!.resolve(response(pair.join(",")));
      await asking;
    }
    expect(build).toHaveBeenCalledTimes(65);

    // The second is still kept; the first went when the 65th came.
    await OpenAPIUtil.getScopedOpenAPISpecResponse(pairs[1]!);
    expect(build).toHaveBeenCalledTimes(65);

    const first: Promise<OpenAPISpecResponse> =
      OpenAPIUtil.getScopedOpenAPISpecResponse(pairs[0]!);
    expect(build).toHaveBeenCalledTimes(66);
    expect(asked()[65]).toEqual(pairs[0]);
    pending[65]!.resolve(response("first again"));
    expect(await first).toEqual(response("first again"));
  });

  test("is refused, and not kept, while the thread has too many to build", async () => {
    const refused: Promise<OpenAPISpecResponse> =
      OpenAPIUtil.getScopedOpenAPISpecResponse(["core"]);
    pending[0]!.reject(
      new OpenAPISpecBusyError(
        "OneUptime is building other OpenAPI specifications. Try again in a few seconds.",
      ),
    );
    await expect(refused).rejects.toBeInstanceOf(OpenAPISpecBusyError);

    const again: Promise<OpenAPISpecResponse> =
      OpenAPIUtil.getScopedOpenAPISpecResponse(["core"]);
    expect(asked()).toEqual([["core"], ["core"]]);
    pending[1]!.resolve(response("core"));
    expect(await again).toEqual(response("core"));
  });
});
