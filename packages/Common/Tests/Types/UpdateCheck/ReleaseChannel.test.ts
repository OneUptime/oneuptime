import ReleaseChannelUtil, {
  ReleaseChannel,
  STABLE_RELEASE_LABEL,
} from "../../../Types/UpdateCheck/ReleaseChannel";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The release channel an installation follows (#12895): which setting names
 * which channel, which release notes mark a stable release, and when a
 * stored latest release is the channel's own.
 */

const REPO_DIR: string = path.resolve(__dirname, "../../../../..");

describe("the channel a setting names", () => {
  test("stable and enterprise-stable are the stable channel's, however written", () => {
    for (const value of ["stable", "enterprise-stable", " Stable ", "STABLE"]) {
      expect(ReleaseChannelUtil.fromSetting(value)).toBe(ReleaseChannel.Stable);
    }
  });

  test("anything else is the release channel's: release, a pinned version, nothing", () => {
    for (const value of [
      "release",
      "enterprise-release",
      "18.2.1",
      "enterprise-18.2.1",
      "latest",
      "",
      undefined,
      null,
      7,
    ]) {
      expect(ReleaseChannelUtil.fromSetting(value)).toBe(
        ReleaseChannel.Release,
      );
    }
  });

  test("the check follows it on a self-hosted installation; OneUptime Cloud reads the newest release", () => {
    expect(
      ReleaseChannelUtil.getFollowed({
        setting: ReleaseChannel.Stable,
        isSelfHosted: true,
      }),
    ).toBe(ReleaseChannel.Stable);
    expect(
      ReleaseChannelUtil.getFollowed({
        setting: ReleaseChannel.Stable,
        isSelfHosted: false,
      }),
    ).toBe(ReleaseChannel.Release);
    expect(
      ReleaseChannelUtil.getFollowed({
        setting: undefined,
        isSelfHosted: true,
      }),
    ).toBe(ReleaseChannel.Release);
  });
});

describe("a stored latest release", () => {
  test("is the channel's when it was read for it; a release read before there were channels is the release channel's", () => {
    expect(
      ReleaseChannelUtil.getLatestVersion({
        followed: ReleaseChannel.Release,
        storedChannel: null,
        storedVersion: "18.4.0",
      }),
    ).toBe("18.4.0");
    expect(
      ReleaseChannelUtil.getLatestVersion({
        followed: ReleaseChannel.Stable,
        storedChannel: "stable",
        storedVersion: "18.3.2",
      }),
    ).toBe("18.3.2");
  });

  test("read for the other channel - the channel changed since - is none", () => {
    expect(
      ReleaseChannelUtil.getLatestVersion({
        followed: ReleaseChannel.Stable,
        storedChannel: null,
        storedVersion: "18.4.0",
      }),
    ).toBeNull();
    expect(
      ReleaseChannelUtil.getLatestVersion({
        followed: ReleaseChannel.Release,
        storedChannel: "stable",
        storedVersion: "18.3.2",
      }),
    ).toBeNull();
    expect(
      ReleaseChannelUtil.getLatestVersion({
        followed: ReleaseChannel.Stable,
        storedChannel: "stable",
        storedVersion: undefined,
      }),
    ).toBeNull();
  });
});

describe("a stable release's notes", () => {
  test("carry the label the promotion puts on top of them", () => {
    expect(
      ReleaseChannelUtil.isStableRelease(
        `${STABLE_RELEASE_LABEL}\n> **Stable channel** since 2026-11-27.\n\n## Features\n`,
      ),
    ).toBe(true);
    expect(ReleaseChannelUtil.isStableRelease("## Features\n")).toBe(false);
    expect(ReleaseChannelUtil.isStableRelease(null)).toBe(false);
  });

  test("the label is the one Scripts/Release/StableChannel.js puts there", () => {
    const script: string = fs.readFileSync(
      path.join(REPO_DIR, "Scripts", "Release", "StableChannel.js"),
      "utf8",
    );

    expect(script).toContain(
      `const STABLE_LABEL_MARKER = "${STABLE_RELEASE_LABEL}";`,
    );
  });
});
