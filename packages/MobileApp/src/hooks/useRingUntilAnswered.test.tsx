import { act, renderHook, waitFor } from "@testing-library/react-native";
import {
  useRingUntilAnswered,
  type RingUntilAnswered,
} from "./useRingUntilAnswered";
import * as PageAlarm from "../notifications/pageAlarm";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * The choice to have critical pages ring until they are answered. The phone
 * keeps it natively, so what matters here is that the switch shows what the
 * phone holds - on, off, or no such choice - and never an "on" it refused.
 */

type Rendered = { result: { current: RingUntilAnswered } };

async function renderChoice(stored: boolean | null): Promise<Rendered> {
  jest.spyOn(PageAlarm, "readRingsUntilAnswered").mockResolvedValue(stored);

  const rendered: Rendered = (await renderHook(() => {
    return useRingUntilAnswered();
  })) as unknown as Rendered;

  await waitFor(() => {
    expect(PageAlarm.readRingsUntilAnswered).toHaveBeenCalled();
  });

  return rendered;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("useRingUntilAnswered", () => {
  test.each<[boolean | null]>([[true], [false], [null]])(
    "shows what the phone holds: %s",
    async (stored: boolean | null) => {
      const { result } = await renderChoice(stored);

      await waitFor(() => {
        expect(result.current.isOn).toBe(stored);
      });
    },
  );

  test.each<[boolean]>([[true], [false]])(
    "has the phone keep %s",
    async (next: boolean) => {
      const save: jest.SpyInstance = jest
        .spyOn(PageAlarm, "saveRingsUntilAnswered")
        .mockResolvedValue(undefined);
      const { result } = await renderChoice(!next);

      await waitFor(() => {
        expect(result.current.isOn).toBe(!next);
      });
      await act(async () => {
        await result.current.setIsOn(next);
      });

      expect(save).toHaveBeenCalledTimes(1);
      expect(save).toHaveBeenCalledWith(next);
      expect(result.current.isOn).toBe(next);
    },
  );

  test("goes back to what is in force when the phone could not keep it", async () => {
    jest
      .spyOn(PageAlarm, "saveRingsUntilAnswered")
      .mockRejectedValue(new Error("no module"));
    const { result } = await renderChoice(false);

    await waitFor(() => {
      expect(result.current.isOn).toBe(false);
    });
    await act(async () => {
      await result.current.setIsOn(true);
    });

    expect(result.current.isOn).toBe(false);
  });

  test("offers nothing when the phone could not be asked", async () => {
    jest
      .spyOn(PageAlarm, "readRingsUntilAnswered")
      .mockRejectedValue(new Error("no module"));

    const { result } = (await renderHook(() => {
      return useRingUntilAnswered();
    })) as unknown as Rendered;

    await act(async () => {
      await Promise.resolve();
    });

    expect(result.current.isOn).toBeNull();
  });
});
