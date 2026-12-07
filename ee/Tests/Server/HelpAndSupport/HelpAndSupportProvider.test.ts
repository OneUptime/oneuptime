import {
  HelpAndSupportSettings,
  HelpChoice,
  HelpItem,
  getDefaultHelpAndSupportSettings,
} from "Common/Types/HelpAndSupport/HelpAndSupport";
import { JSONObject } from "Common/Types/JSON";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import { HelpAndSupportProvider } from "../../../Server/HelpAndSupport/HelpAndSupportProvider";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

/*
 * WHERE THE SERVER SENDS ITS PEOPLE FOR HELP, ON THE ENTERPRISE SERVER
 * (#10864-#10866, #13014).
 *
 * Every env.js, every invitation screen and every Give feedback asks, so
 * what an admin saved is kept a moment; a change made here takes effect at
 * once. A read that fails keeps the settings read before - a database blip
 * never puts a server's own links back to OneUptime's - and only a server
 * that never read them answers every default.
 */

class TestProvider extends HelpAndSupportProvider {
  public stored: unknown = null;
  public reads: number = 0;
  public writes: Array<JSONObject> = [];
  public failNextRead: boolean = false;
  public time: number = 1_000_000;

  public override now(): number {
    return this.time;
  }

  public override async readStored(): Promise<unknown> {
    this.reads++;

    if (this.failNextRead) {
      this.failNextRead = false;
      throw new Error("connection refused");
    }

    return this.stored;
  }

  public override async writeStored(settings: JSONObject): Promise<void> {
    this.writes.push(settings);
    this.stored = settings;
  }
}

let provider: TestProvider;

beforeEach(() => {
  provider = new TestProvider();
});

describe("reading", () => {
  test("nothing saved is every default", async () => {
    expect(await provider.getSettings()).toEqual(
      getDefaultHelpAndSupportSettings(),
    );
  });

  test("what an admin saved, read by the rules it was kept by", async () => {
    provider.stored = {
      supportEmail: { choice: "email", value: "it-help@example.com" },
      chat: { choice: "link", value: "javascript:alert(1)" },
    };

    const read: HelpAndSupportSettings = await provider.getSettings();

    expect(read[HelpItem.SupportEmail]).toEqual({
      choice: HelpChoice.Email,
      value: "it-help@example.com",
    });
    // A link written straight into the database that would be refused is never served.
    expect(read[HelpItem.Chat]).toEqual({
      choice: HelpChoice.Default,
      value: null,
    });
  });

  test("is kept for a moment: many asks, one read", async () => {
    await provider.getSettings();
    await provider.getSettings();
    provider.time += 29_000;
    await provider.getSettings();

    expect(provider.reads).toBe(1);

    provider.time += 2_000;
    await provider.getSettings();

    expect(provider.reads).toBe(2);
  });

  test("refresh drops the cached copy and reads fresh without throwing on failure", async () => {
    await provider.getSettings();
    expect(provider.reads).toBe(1);

    provider.stored = { requestDemo: { choice: "hidden" } };
    await provider.refresh();
    expect(provider.reads).toBe(2);
    expect((await provider.getSettings())[HelpItem.RequestDemo].choice).toBe(
      HelpChoice.Hidden,
    );

    provider.failNextRead = true;
    await expect(provider.refresh()).resolves.toBeUndefined();
  });

  test("a read that fails keeps the settings read before", async () => {
    provider.stored = { requestDemo: { choice: "hidden" } };
    await provider.getSettings();

    provider.time += 60_000;
    provider.failNextRead = true;

    const read: HelpAndSupportSettings = await provider.getSettings();

    expect(read[HelpItem.RequestDemo].choice).toBe(HelpChoice.Hidden);
  });

  test("a server that never read them answers every default when the read fails", async () => {
    provider.failNextRead = true;

    expect(await provider.getSettings()).toEqual(
      getDefaultHelpAndSupportSettings(),
    );
  });
});

describe("saving one place", () => {
  test("keeps only the places off their default, and takes effect at once", async () => {
    await provider.getSettings();

    const saved: HelpAndSupportSettings = await provider.save({
      item: HelpItem.GitHub,
      setting: { choice: HelpChoice.Hidden, value: null },
    });

    expect(provider.writes).toEqual([{ gitHub: { choice: "hidden" } }]);
    expect(saved[HelpItem.GitHub].choice).toBe(HelpChoice.Hidden);

    const readsBefore: number = provider.reads;

    expect((await provider.getSettings())[HelpItem.GitHub].choice).toBe(
      HelpChoice.Hidden,
    );
    // Served from what was just written, without a read.
    expect(provider.reads).toBe(readsBefore);
  });

  test("reads fresh first, so another admin's change is kept", async () => {
    provider.stored = { requestDemo: { choice: "hidden" } };

    await provider.save({
      item: HelpItem.SupportEmail,
      setting: { choice: HelpChoice.Email, value: "it-help@example.com" },
    });

    expect(provider.writes[0]).toEqual({
      supportEmail: { choice: "email", value: "it-help@example.com" },
      requestDemo: { choice: "hidden" },
    });
  });

  test("back to the default takes the place out of what is kept", async () => {
    provider.stored = { requestDemo: { choice: "hidden" } };

    await provider.save({
      item: HelpItem.RequestDemo,
      setting: { choice: HelpChoice.Default, value: null },
    });

    expect(provider.writes[0]).toEqual({});
  });

  test("a value that would be refused is never written, even if handed in", async () => {
    await provider.save({
      item: HelpItem.HelpLink,
      setting: { choice: HelpChoice.Link, value: "javascript:alert(1)" },
    });

    expect(provider.writes[0]).toEqual({});
  });
});
