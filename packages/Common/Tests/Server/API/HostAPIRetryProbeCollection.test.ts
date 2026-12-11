import Host from "../../../Models/DatabaseModels/Host";
import HostAPI from "../../../Server/API/HostAPI";
import HostService from "../../../Server/Services/HostService";
import { RETRY_PROBE_COLLECTION_ROUTE } from "../../../Types/HostCollector/HostCollectorRoutes";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

describe("HostAPI retry-probe-collection (#13575)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("registers POST /host/:id/retry-probe-collection on HostAPI router", () => {
    const api: HostAPI = new HostAPI();
    const expectedPath: string = `${new Host().getCrudApiPath()?.toString()}/:id/${RETRY_PROBE_COLLECTION_ROUTE}`;

    const stack: Array<{
      route?: { path?: string; methods?: Record<string, boolean> };
    }> =
      (
        api.getRouter() as unknown as {
          stack: Array<{
            route?: { path?: string; methods?: Record<string, boolean> };
          }>;
        }
      ).stack || [];

    const matched: boolean = stack.some(
      (layer: {
        route?: { path?: string; methods?: Record<string, boolean> };
      }): boolean => {
        return (
          layer.route?.path === expectedPath &&
          layer.route?.methods?.["post"] === true
        );
      },
    );

    expect(matched).toBe(true);
    expect(typeof HostService.retryProbeCollection).toBe("function");
    expect(ObjectID.generate().toString()).toHaveLength(36);
  });
});
