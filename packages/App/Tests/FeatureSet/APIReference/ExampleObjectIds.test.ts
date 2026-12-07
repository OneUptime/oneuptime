import ModelServiceHandler from "../../../FeatureSet/APIReference/Service/Model";
import { getExampleObjectId } from "../../../FeatureSet/APIReference/Utils/ExampleObjectIds";
import ResourceUtil, {
  ModelDocumentation,
} from "../../../FeatureSet/APIReference/Utils/Resources";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import ObjectID from "Common/Types/ObjectID";
import { describe, expect, it, jest } from "@jest/globals";
import type * as Path from "path";

/*
 * A RESOURCE'S EXAMPLE IDS ARE THE SAME ON EVERY VIEW (#12397).
 *
 * They were drawn at random on every view - the record the examples get,
 * update and delete, and the list response's - so no two views of a page
 * were the same bytes, and no ETag could name it. Each is made from what it
 * is the id of: the resource's address, and its place in the list.
 */

jest.mock("../../../FeatureSet/APIReference/Utils/Config", () => {
  const path: typeof Path = jest.requireActual("path") as typeof Path;
  const root: string = path.resolve(
    __dirname,
    "../../../FeatureSet/APIReference",
  );
  return {
    ViewsPath: path.join(root, "views"),
    StaticPath: path.join(root, "Static"),
    CodeExamplesPath: path.join(root, "CodeExamples"),
  };
});

// A random (version 4) UUID, as the API hands out.
const UUID_V4: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

const RESOURCES: Array<ModelDocumentation> = ResourceUtil.getResources();

// What a resource's page is rendered with: the locals its service hands the view.
const pageOf: (
  resourcePath: string,
) => Promise<Record<string, unknown>> = async (
  resourcePath: string,
): Promise<Record<string, unknown>> => {
  let locals: Record<string, unknown> = {};

  const req: ExpressRequest = {
    params: { lang: "en", page: resourcePath },
    originalUrl: `/reference/en/${resourcePath}`,
    headers: {},
  } as unknown as ExpressRequest;

  const res: unknown = {
    status: (): unknown => {
      return res;
    },
    render: (_view: string, renderLocals: Record<string, unknown>): void => {
      locals = renderLocals;
    },
  };

  await ModelServiceHandler.executeResponse(req, res as ExpressResponse);

  return locals["pageData"] as Record<string, unknown>;
};

describe("an example id", () => {
  it("is a random (version 4) UUID to look at, as the API's ids are", () => {
    for (const resource of RESOURCES) {
      for (const index of [0, 1, 2]) {
        const id: string = getExampleObjectId(resource.path, index);

        expect([resource.path, index, id]).toEqual([
          resource.path,
          index,
          expect.stringMatching(UUID_V4),
        ]);
        expect(ObjectID.isValidUUID(id)).toBe(true);
      }
    }
  });

  it("is the same every time, in every process and every release", () => {
    expect(getExampleObjectId("monitor")).toBe(
      "5ad84209-aec7-46db-9963-98154574fac8",
    );
    expect(getExampleObjectId("monitor", 0)).toBe(
      getExampleObjectId("monitor"),
    );
    expect(getExampleObjectId("5ad84209-aec7-46db-9963-98154574fac8", 1)).toBe(
      "2e0ce188-b21f-4719-a251-715b0a529195",
    );
    expect(getExampleObjectId("5ad84209-aec7-46db-9963-98154574fac8", 2)).toBe(
      "c0c4070f-3630-4b16-8b19-7b02cd871e4e",
    );
  });

  it("is a resource's own: no two resources show the same", () => {
    const ids: Set<string> = new Set<string>(
      RESOURCES.map((resource: ModelDocumentation): string => {
        return getExampleObjectId(resource.path);
      }),
    );

    expect(RESOURCES.length).toBeGreaterThan(100);
    expect(ids.size).toBe(RESOURCES.length);
  });
});

describe("a resource's page", () => {
  it("is rendered with the same example ids and the same code examples on every view", async () => {
    const first: Record<string, unknown> = await pageOf("monitor");
    const second: Record<string, unknown> = await pageOf("monitor");

    expect(first["exampleObjectID"]).toBe(getExampleObjectId("monitor"));
    expect(second["exampleObjectID"]).toBe(first["exampleObjectID"]);
    expect(JSON.stringify(second["exampleObjects"])).toBe(
      JSON.stringify(first["exampleObjects"]),
    );
    expect(JSON.stringify(second["codeExamples"])).toBe(
      JSON.stringify(first["codeExamples"]),
    );
    expect(JSON.stringify(second["moreEndpoints"])).toBe(
      JSON.stringify(first["moreEndpoints"]),
    );
  });

  it("lists three records with ids of their own, the first the record the examples get", async () => {
    const page: Record<string, unknown> = await pageOf("incident");
    const exampleId: string = getExampleObjectId("incident");
    const list: Array<Record<string, unknown>> = (
      page["exampleObjects"] as Record<string, unknown>
    )["simpleListResponseExample"] as Array<Record<string, unknown>>;

    expect(
      list.map((item: Record<string, unknown>): unknown => {
        return item["_id"];
      }),
    ).toEqual([
      exampleId,
      getExampleObjectId(exampleId, 1),
      getExampleObjectId(exampleId, 2),
    ]);

    const getItem: Record<string, unknown> = (
      page["codeExamples"] as Record<string, Record<string, unknown>>
    )["getItem"] as Record<string, unknown>;

    expect(String(getItem["curl"])).toContain(
      `/api/incident/${exampleId}/get-item`,
    );
  });
});
