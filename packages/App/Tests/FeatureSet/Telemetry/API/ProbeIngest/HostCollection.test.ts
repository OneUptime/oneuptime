import {
  getHostCollectionClaimLimit,
  readRunningHostIds,
} from "../../../../../FeatureSet/Telemetry/API/ProbeIngest/HostCollection";
import { HOST_PROBE_COLLECTION_CONCURRENCY } from "Common/Types/HostCollection/HostProbeCollection";
import ObjectID from "Common/Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

describe("ProbeIngest HostCollection route helpers", () => {
  test("readRunningHostIds keeps only valid UUIDs and trims whitespace", () => {
    const valid1: string = ObjectID.generate().toString();
    const valid2: string = ObjectID.generate().toString();

    expect(
      readRunningHostIds([` ${valid1} `, "not-a-uuid", 123, null, valid2]),
    ).toEqual([valid1, valid2]);
    expect(readRunningHostIds("not-an-array")).toEqual([]);
  });

  test("getHostCollectionClaimLimit bounds claims to free probe concurrency slots", () => {
    expect(getHostCollectionClaimLimit(0)).toBe(
      HOST_PROBE_COLLECTION_CONCURRENCY,
    );
    expect(getHostCollectionClaimLimit(4)).toBe(
      HOST_PROBE_COLLECTION_CONCURRENCY - 4,
    );
    expect(
      getHostCollectionClaimLimit(HOST_PROBE_COLLECTION_CONCURRENCY + 5),
    ).toBe(0);
  });
});
