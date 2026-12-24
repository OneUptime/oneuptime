import "@testing-library/jest-dom";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import RedisHealth from "../../../AdminDashboard/Health/RedisHealth";

/*
 * ONEUPTIME HEALTH > VALKEY ON A SERVER THAT RUNS WITHOUT ONE.
 *
 * Docker Compose starts OneUptime without Valkey, and the server keeps its
 * cache itself. The page says so then; "Unreachable", in red, is for a
 * Valkey that is there and does not answer.
 */

const mockApiGet: jest.Mock = jest.fn();

jest.mock("Common/UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<unknown>): unknown => {
        return mockApiGet(...args);
      },
      getFriendlyMessage: (err: unknown): string => {
        return String(err);
      },
    },
  };
});

const answer: (data: JSONObject) => void = (data: JSONObject): void => {
  mockApiGet.mockResolvedValue(new HTTPResponse<JSONObject>(200, data, {}));
};

beforeEach(() => {
  mockApiGet.mockReset();
});

afterEach(() => {
  cleanup();
});

describe("Health > Valkey", () => {
  test("a server that runs without Valkey says so", async () => {
    answer({ connected: false, configured: false });
    render(<RedisHealth />);

    expect(
      await screen.findByText("This OneUptime runs without Valkey."),
    ).toBeInTheDocument();
    expect(screen.queryByText("Unreachable")).toBeNull();
  });

  test("a Valkey that does not answer is Unreachable", async () => {
    answer({ connected: false });
    render(<RedisHealth />);

    expect(await screen.findByText("Unreachable")).toBeInTheDocument();
    expect(
      screen.getByText("Valkey is not reachable from this instance."),
    ).toBeInTheDocument();
  });
});
