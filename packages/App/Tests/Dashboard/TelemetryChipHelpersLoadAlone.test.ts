import { describe, expect, jest, test } from "@jest/globals";

/*
 * THE CHIP HELPERS LOAD WITHOUT THE RESOLVER, MODELAPI OR PERMISSIONGATE
 * (#11576).
 *
 * The explorers' chip helpers draw a telemetry entity a chip names - its
 * type and name, gone or archived - from names already read. They took
 * them from TelemetryEntityNames, which also holds the resolver that reads
 * the names through ModelAPI and asks PermissionGate whether the reader may
 * read a table's archive switch. Both load Common/UI/Config, which reads
 * `window`, so every renderer-free suite of the helpers stubbed both.
 *
 * The display half is TelemetryEntityDisplay now, and the helpers take it
 * from there. Each module here is loaded in a registry of its own with
 * ModelAPI, PermissionGate and the resolver's module standing in: a stand-in
 * that is loaded at all says which one the import chain still reaches.
 */

const RESOLVER_MODULE: string =
  "Common/UI/Utils/Telemetry/TelemetryEntityNames";

const MODULES: Array<string> = [
  "Common/UI/Utils/Telemetry/TelemetryEntityDisplay",
  "../../FeatureSet/Dashboard/src/Utils/ExceptionsEntityChipDisplay",
  "../../FeatureSet/Dashboard/src/Utils/MetricsEntityChipDisplay",
  "../../FeatureSet/Dashboard/src/Utils/ProfilesEntityDisplay",
  "../../FeatureSet/Dashboard/src/Components/Traces/TracesEntityDisplay",
  "../../FeatureSet/Dashboard/src/Components/Logs/LogsEntityChipDisplay",
  "../../FeatureSet/Dashboard/src/Components/Logs/LogsResourceDisplay",
  "Common/UI/Components/LogsViewer/LogsEntityNames",
];

// What a module's import chain reached, of what the helpers must not need.
const loadedBy: (modulePath: string) => Array<string> = (
  modulePath: string,
): Array<string> => {
  const loaded: Array<string> = [];

  jest.isolateModules(() => {
    jest.doMock("Common/UI/Utils/ModelAPI/ModelAPI", () => {
      loaded.push("ModelAPI");
      return { __esModule: true, default: {} };
    });
    jest.doMock("Common/UI/Utils/PermissionGate", () => {
      loaded.push("PermissionGate");
      return { __esModule: true, default: {} };
    });
    /*
     * The resolver's module stands in, unless it is the one being loaded:
     * a stand-in registered for an earlier module outlives its registry.
     */
    if (modulePath === RESOLVER_MODULE) {
      jest.dontMock(RESOLVER_MODULE);
    } else {
      jest.doMock(RESOLVER_MODULE, () => {
        loaded.push("TelemetryEntityNames");
        return { __esModule: true, default: {} };
      });
    }
    jest.doMock("Common/UI/Config", () => {
      loaded.push("Common/UI/Config");
      return { __esModule: true };
    });

    // eslint-disable-next-line @typescript-eslint/no-require-imports
    require(modulePath);
  });

  return loaded;
};

describe("the chip helpers load on their own", () => {
  test.each(MODULES)(
    "%s loads without the resolver, ModelAPI, PermissionGate or the UI's config",
    (modulePath: string) => {
      expect(loadedBy(modulePath)).toEqual([]);
    },
  );

  test("the check sees a chain that reaches them: the resolver's own module reads through ModelAPI", () => {
    /*
     * Guard the guard: the stand-ins are where the chain reaches them, so a
     * module that does read through ModelAPI is caught.
     */
    expect(loadedBy(RESOLVER_MODULE)).toEqual(
      expect.arrayContaining(["ModelAPI", "PermissionGate"]),
    );
  });
});
