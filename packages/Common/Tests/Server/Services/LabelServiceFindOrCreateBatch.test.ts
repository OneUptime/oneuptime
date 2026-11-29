import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Label from "../../../Models/DatabaseModels/Label";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import LabelService from "../../../Server/Services/LabelService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import ObjectID from "../../../Types/ObjectID";

describe("LabelService.findOrCreateLabelsByNames batch pipelining", () => {
  const PROJECT_ID: ObjectID = ObjectID.generate();

  beforeEach(() => {
    jest.restoreAllMocks();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("reads all labels in one getStrings call and writes all cache misses in one setStrings call", async () => {
    const cachedId: ObjectID = ObjectID.generate();
    const createdByName: Map<string, ObjectID> = new Map();

    const getStringSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      GlobalCache,
      "getString",
    );
    const setStringSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      GlobalCache,
      "setString",
    );
    const getStringsSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(GlobalCache, "getStrings")
      .mockImplementation(
        async (
          _namespace: string,
          keys: Array<string>,
        ): Promise<Array<string | null>> => {
          return keys.map((key: string): string | null => {
            return key.endsWith(":env:prod") ? cachedId.toString() : null;
          });
        },
      );
    const setStringsSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(GlobalCache, "setStrings")
      .mockResolvedValue(undefined);

    jest.spyOn(LabelService, "findOneBy").mockResolvedValue(null);
    jest
      .spyOn(LabelService, "create")
      .mockImplementation(async (createBy: CreateBy<Label>) => {
        const label: Label = createBy.data;
        const id: ObjectID = ObjectID.generate();
        label._id = id.toString();
        createdByName.set(label.name!, id);
        return label;
      });

    const ids: Array<ObjectID> = await LabelService.findOrCreateLabelsByNames({
      projectId: PROJECT_ID,
      labelNames: [
        "  env:prod ",
        "region:us-east-1",
        "ENV:PROD",
        "",
        "tier:frontend",
      ],
    });

    expect(getStringSpy).not.toHaveBeenCalled();
    expect(setStringSpy).not.toHaveBeenCalled();
    expect(getStringsSpy).toHaveBeenCalledTimes(1);
    expect(getStringsSpy).toHaveBeenCalledWith("auto-label-id", [
      `${PROJECT_ID.toString()}:env:prod`,
      `${PROJECT_ID.toString()}:region:us-east-1`,
      `${PROJECT_ID.toString()}:tier:frontend`,
    ]);

    expect(setStringsSpy).toHaveBeenCalledTimes(1);
    expect(setStringsSpy).toHaveBeenCalledWith(
      "auto-label-id",
      [
        {
          key: `${PROJECT_ID.toString()}:region:us-east-1`,
          value: createdByName.get("region:us-east-1")!.toString(),
        },
        {
          key: `${PROJECT_ID.toString()}:tier:frontend`,
          value: createdByName.get("tier:frontend")!.toString(),
        },
      ],
      { expiresInSeconds: 24 * 60 * 60 },
    );

    expect(
      ids.map((id: ObjectID): string => {
        return id.toString();
      }),
    ).toEqual([
      cachedId.toString(),
      createdByName.get("region:us-east-1")!.toString(),
      createdByName.get("tier:frontend")!.toString(),
    ]);
  });

  test("skips setStrings when every label is already cached", async () => {
    const idA: ObjectID = ObjectID.generate();
    const idB: ObjectID = ObjectID.generate();

    jest
      .spyOn(GlobalCache, "getStrings")
      .mockResolvedValue([idA.toString(), idB.toString()]);
    const setStringsSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(GlobalCache, "setStrings")
      .mockResolvedValue(undefined);
    const findOneSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      LabelService,
      "findOneBy",
    );

    const ids: Array<ObjectID> = await LabelService.findOrCreateLabelsByNames({
      projectId: PROJECT_ID,
      labelNames: ["alpha", "beta"],
    });

    expect(
      ids.map((id: ObjectID): string => {
        return id.toString();
      }),
    ).toEqual([idA.toString(), idB.toString()]);
    expect(setStringsSpy).not.toHaveBeenCalled();
    expect(findOneSpy).not.toHaveBeenCalled();
  });
});
