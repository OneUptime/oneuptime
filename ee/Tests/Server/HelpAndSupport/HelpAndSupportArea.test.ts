import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { EnterpriseServerModuleShape } from "Common/Server/Enterprise/EnterpriseServerModule";
import {
  HelpAndSupportSettings,
  HelpChoice,
  HelpItem,
  getDefaultHelpAndSupportSettings,
} from "Common/Types/HelpAndSupport/HelpAndSupport";
import HelpAndSupportArea, {
  forgetHelpAndSupportSettings,
  getHelpAndSupportSettings,
  seedHelpAndSupportFromConfiguration,
} from "../../../Server/HelpAndSupport/Index";
import helpAndSupportProvider from "../../../Server/HelpAndSupport/HelpAndSupportProvider";
import helpAndSupportSeeding, {
  HelpAndSupportSeedOutcome,
} from "../../../Server/HelpAndSupport/HelpAndSupportSeeding";

afterEach(() => {
  jest.restoreAllMocks();
});

describe("HelpAndSupportArea", () => {
  test("is named HelpAndSupport and exposes one route-only API router", () => {
    expect(HelpAndSupportArea.name).toBe("HelpAndSupport");

    const routers: ReturnType<
      NonNullable<typeof HelpAndSupportArea.getApiRouters>
    > = HelpAndSupportArea.getApiRouters?.() || [];

    expect(routers).toHaveLength(1);
    expect(
      EnterpriseServerModuleShape.findLayersWithoutRoute(routers[0]!),
    ).toEqual([]);
  });

  test("init refreshes the provider cache", async () => {
    const refresh: ReturnType<typeof jest.spyOn> = jest
      .spyOn(helpAndSupportProvider, "refresh")
      .mockResolvedValue(undefined);

    await HelpAndSupportArea.init?.();

    expect(refresh).toHaveBeenCalledTimes(1);
  });

  test("module hooks delegate to the provider and seeder", async () => {
    const custom: HelpAndSupportSettings = {
      ...getDefaultHelpAndSupportSettings(),
      [HelpItem.SupportEmail]: {
        choice: HelpChoice.Email,
        value: "help@acme.example",
      },
    };

    const getSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(helpAndSupportProvider, "getSettings")
      .mockResolvedValue(custom);
    const forgetSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(helpAndSupportProvider, "forget")
      .mockImplementation(() => {});
    const seedSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(helpAndSupportSeeding, "seed")
      .mockResolvedValue(HelpAndSupportSeedOutcome.Seeded);

    expect(await getHelpAndSupportSettings()).toEqual(custom);
    expect(getSpy).toHaveBeenCalledTimes(1);

    forgetHelpAndSupportSettings();
    expect(forgetSpy).toHaveBeenCalledTimes(1);

    await seedHelpAndSupportFromConfiguration();
    expect(seedSpy).toHaveBeenCalledTimes(1);
  });
});
