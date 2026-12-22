import { describe, expect, test } from "@jest/globals";
import ProbeImage, {
  PROBE_IMAGE_REPOSITORY,
  PROBE_NEWEST_RELEASE_TAG,
} from "../../../Types/Probe/ProbeImage";

/*
 * The image every way to start a custom probe names (#12960): the release
 * the OneUptime it reports to runs, so a probe is as old as its server.
 * `oneuptime/probe:release`, the newest release, is newer than a
 * self-hosted OneUptime that has not upgraded yet, and is named only when
 * OneUptime runs no release of its own.
 */

describe("ProbeImage", () => {
  test("names the release OneUptime runs, as its images are tagged", () => {
    expect(ProbeImage.getTag("18.3.0")).toBe("18.3.0");
    expect(ProbeImage.getImage("18.3.0")).toBe("oneuptime/probe:18.3.0");
    expect(PROBE_IMAGE_REPOSITORY).toBe("oneuptime/probe");
  });

  test("writes the release as the VERSION file does, without a v or build", () => {
    expect(ProbeImage.getTag("v18.3.0")).toBe("18.3.0");
    expect(ProbeImage.getTag(" 18.3.0 ")).toBe("18.3.0");
    expect(ProbeImage.getTag("18.3.0+build.42")).toBe("18.3.0");
  });

  test.each([
    ["a development build", "1.0.0"],
    ["a test build", "18.3.0-test"],
    ["a release candidate", "18.4.0-rc.1"],
    ["no version", ""],
    ["a version it does not know", "unknown"],
    ["a version that is no release", "18.3"],
    ["nothing at all", null],
    ["something that is no version", 18],
  ])(
    "names the newest release when OneUptime runs %s",
    (_label: string, serverVersion: unknown) => {
      expect(ProbeImage.getTag(serverVersion)).toBe(PROBE_NEWEST_RELEASE_TAG);
      expect(ProbeImage.getImage(serverVersion)).toBe(
        "oneuptime/probe:release",
      );
      expect(ProbeImage.isRelease(serverVersion)).toBe(false);
    },
  );

  test("says a OneUptime that runs a release runs one", () => {
    expect(ProbeImage.isRelease("18.3.0")).toBe(true);
    expect(ProbeImage.isRelease("1.0.1")).toBe(true);
  });
});
