import axios from "axios";
import { act, renderHook } from "@testing-library/react-native";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  ASK_SERVER_EVERY_MS,
  ASK_SILENT_SERVER_EVERY_MS,
  useServerAnswers,
} from "./useServerAnswers";
import { clearServerUrl, setServerUrl } from "../storage/serverUrl";

/*
 * On a network without the internet the OneUptime server itself is asked
 * whether it is there (#22236), for as long as the phone is on such a network.
 * To an iPhone every network is one.
 */

const get: jest.SpiedFunction<typeof axios.get> = jest.spyOn(axios, "get");

const OK: { data: { status: string } } = { data: { status: "ok" } };

type Hook = Awaited<
  ReturnType<typeof renderHook<boolean | null, { isAsked: boolean }>>
>;

async function ask(isAsked: boolean): Promise<Hook> {
  return await renderHook(
    (props: { isAsked: boolean }) => {
      return useServerAnswers(props.isAsked);
    },
    { initialProps: { isAsked } },
  );
}

async function later(ms: number): Promise<void> {
  await act(async () => {
    await jest.advanceTimersByTimeAsync(ms);
  });
}

beforeEach(async () => {
  jest.useFakeTimers();
  get.mockReset().mockResolvedValue(OK);
  await setServerUrl("https://oneuptime.internal.example");
});

afterEach(async () => {
  await clearServerUrl();
  jest.useRealTimers();
});

describe("useServerAnswers", () => {
  test("asks the server the app is signed in to every minute, and sooner while it does not answer", async () => {
    const hook: Hook = await ask(true);
    await later(0);
    expect(hook.result.current).toBe(true);
    expect(get.mock.calls[0]?.[0]).toBe(
      "https://oneuptime.internal.example/api/status",
    );

    get.mockRejectedValue(new Error("Network Error"));
    await later(ASK_SERVER_EVERY_MS);
    expect(hook.result.current).toBe(false);

    get.mockReset().mockResolvedValue(OK);
    await later(ASK_SILENT_SERVER_EVERY_MS);
    expect(hook.result.current).toBe(true);

    await later(ASK_SERVER_EVERY_MS - 1);
    expect(get).toHaveBeenCalledTimes(1);
    await later(1);
    expect(get).toHaveBeenCalledTimes(2);
  });

  test("one question that gets lost, as when the phone wakes up, does not count", async () => {
    get.mockRejectedValueOnce(new Error("Network Error"));
    const hook: Hook = await ask(true);
    await later(0);

    expect(hook.result.current).toBe(true);
    expect(get).toHaveBeenCalledTimes(2);
  });

  test("asks nothing on a network with the internet", async () => {
    const hook: Hook = await ask(false);
    await later(ASK_SERVER_EVERY_MS * 3);

    expect(hook.result.current).toBeNull();
    expect(get).not.toHaveBeenCalled();
  });

  test("forgets the answer, and asks no more, once the network changes", async () => {
    const hook: Hook = await ask(true);
    await later(0);
    expect(hook.result.current).toBe(true);

    await hook.rerender({ isAsked: false });
    expect(hook.result.current).toBeNull();

    await later(ASK_SERVER_EVERY_MS * 3);
    expect(get).toHaveBeenCalledTimes(1);
  });

  test("a new server is asked at once, and what the one before says no longer counts", async () => {
    let refuse: (reason: Error) => void = (): void => {
      return undefined;
    };
    get.mockReturnValueOnce(
      new Promise<never>(
        (_resolve: unknown, reject: (reason: Error) => void): void => {
          refuse = reject;
        },
      ),
    );
    const hook: Hook = await ask(true);
    await later(0);
    expect(hook.result.current).toBeNull();

    await act(async () => {
      await setServerUrl("https://other.internal.example");
    });
    await later(0);
    expect(get.mock.calls[1]?.[0]).toBe(
      "https://other.internal.example/api/status",
    );
    expect(hook.result.current).toBe(true);

    refuse(new Error("Network Error"));
    await later(0);
    expect(hook.result.current).toBe(true);
  });
});
