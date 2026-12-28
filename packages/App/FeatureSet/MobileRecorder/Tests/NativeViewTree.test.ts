import { NativeModules } from "react-native";
import {
  NativeViewTreeNode,
  ReactNativeViewTreeAdapter,
} from "../src/NativeViewTree";

type CaptureMethod = (rootTag: number) => Promise<unknown>;

/*
 * The adapter over the native module (#12459). Android's answers
 * { unchanged: true } for a screen that has not redrawn since it last
 * walked it; a module without that method - iOS, or an Android build from
 * before it running JavaScript an over-the-air update brought - is walked
 * in full every time, as before.
 */
describe("ReactNativeViewTreeAdapter.captureViewTreeIfChanged", () => {
  const modules: Record<string, unknown> = NativeModules as Record<
    string,
    unknown
  >;
  const tree: NativeViewTreeNode = {
    nativeId: 1,
    kind: "view",
    x: 0,
    y: 0,
    width: 390,
    height: 844,
    children: [],
  };

  afterEach((): void => {
    delete modules["OneUptimeReplayViewTree"];
  });

  test("walks the screen in full where the native module has no such method", async () => {
    const captureViewTree: jest.MockedFunction<CaptureMethod> = jest.fn(
      async (_rootTag: number): Promise<unknown> => {
        return tree;
      },
    );
    modules["OneUptimeReplayViewTree"] = { captureViewTree };

    const adapter: ReactNativeViewTreeAdapter =
      new ReactNativeViewTreeAdapter();
    await expect(adapter.captureViewTreeIfChanged(101)).resolves.toBe(tree);
    await expect(adapter.captureViewTreeIfChanged(101)).resolves.toBe(tree);
    expect(captureViewTree.mock.calls).toEqual([[101], [101]]);
  });

  test("answers null where the module says the screen has not redrawn, and the tree where it walked it", async () => {
    const captureViewTree: jest.MockedFunction<CaptureMethod> = jest.fn(
      async (_rootTag: number): Promise<unknown> => {
        return tree;
      },
    );
    const captureViewTreeIfChanged: jest.MockedFunction<CaptureMethod> =
      jest.fn<Promise<unknown>, [number]>();
    captureViewTreeIfChanged
      .mockResolvedValueOnce({ unchanged: true })
      .mockResolvedValueOnce(tree);
    modules["OneUptimeReplayViewTree"] = {
      captureViewTree,
      captureViewTreeIfChanged,
    };

    const adapter: ReactNativeViewTreeAdapter =
      new ReactNativeViewTreeAdapter();
    await expect(adapter.captureViewTreeIfChanged(101)).resolves.toBeNull();
    await expect(adapter.captureViewTreeIfChanged(101)).resolves.toBe(tree);
    expect(captureViewTreeIfChanged.mock.calls).toEqual([[101], [101]]);
    expect(captureViewTree).not.toHaveBeenCalled();
  });

  test("passes a native failure on, as captureViewTree does", async () => {
    modules["OneUptimeReplayViewTree"] = {
      captureViewTree: jest.fn(),
      captureViewTreeIfChanged: jest.fn(async (): Promise<unknown> => {
        throw new Error("Replay root view was not found.");
      }),
    };

    await expect(
      new ReactNativeViewTreeAdapter().captureViewTreeIfChanged(101),
    ).rejects.toThrow("Replay root view was not found.");
  });

  test("fails as captureViewTree does where there is no native module (Expo Go)", async () => {
    const adapter: ReactNativeViewTreeAdapter =
      new ReactNativeViewTreeAdapter();

    await expect(adapter.captureViewTreeIfChanged(101)).rejects.toThrow(
      "OneUptime replay native module is unavailable",
    );
    await expect(adapter.captureViewTree(101)).rejects.toThrow(
      "OneUptime replay native module is unavailable",
    );
  });
});
