import {
  STORAGE_ARRAY_COMPONENT_STATUSES,
  StorageArrayPlatform,
} from "../../../Types/StorageArray/StorageArrayPlatform";
import StorageArrayPlatformRegistry from "../../../Types/StorageArray/StorageArrayPlatformRegistry";
import StorageArrayStatusUtil from "../../../Types/StorageArray/StorageArrayStatusUtil";
import { ACME_PLATFORM } from "../../Helpers/StorageArray/AcmePlatform";
import { describe, expect, it } from "@jest/globals";

/*
 * StorageArrayStatusUtil decides what a storage part's status word means on
 * every page that draws it (a status badge, a list's state, Needs
 * attention), merging the words of every registered platform. A regression
 * here shows a failed disk as healthy, or a healthy one as critical, so the
 * merge rules are pinned here: shared and platform words, case and spacing,
 * one list per word, and a refresh when the registry changes.
 */

const ACME_STATUS_SYSTEM: string = "acme-status-test";

function acmePlatformWithWords(): StorageArrayPlatform {
  return {
    ...ACME_PLATFORM,
    storageSystem: ACME_STATUS_SYSTEM,
    componentStatuses: {
      critical: [...STORAGE_ARRAY_COMPONENT_STATUSES.critical, "acme-melted"],
      warning: [...STORAGE_ARRAY_COMPONENT_STATUSES.warning, "acme-wobbly"],
      healthy: ["acme-humming"],
    },
  };
}

describe("StorageArrayStatusUtil shared words", () => {
  it("treats every shared critical word as critical", () => {
    for (const word of STORAGE_ARRAY_COMPONENT_STATUSES.critical) {
      expect(StorageArrayStatusUtil.isCritical(word)).toBe(true);
      expect(StorageArrayStatusUtil.isWarning(word)).toBe(false);
      expect(StorageArrayStatusUtil.isHealthy(word)).toBe(false);
    }
  });

  it("treats every shared warning word as a warning", () => {
    for (const word of STORAGE_ARRAY_COMPONENT_STATUSES.warning) {
      expect(StorageArrayStatusUtil.isWarning(word)).toBe(true);
      expect(StorageArrayStatusUtil.isCritical(word)).toBe(false);
      expect(StorageArrayStatusUtil.isHealthy(word)).toBe(false);
    }
  });

  it("treats the shared healthy words as healthy", () => {
    for (const word of [
      "ok",
      "healthy",
      "ready",
      "enabled",
      "online",
      "replicating",
    ]) {
      expect(StorageArrayStatusUtil.isHealthy(word)).toBe(true);
      expect(StorageArrayStatusUtil.isCritical(word)).toBe(false);
      expect(StorageArrayStatusUtil.isWarning(word)).toBe(false);
    }
  });
});

describe("StorageArrayStatusUtil platform words", () => {
  it("reads the words of the built-in platforms", () => {
    // NetApp ONTAP and Dell PowerMax both call an offline part critical.
    expect(StorageArrayStatusUtil.isCritical("offline")).toBe(true);
    // ONTAP's own words.
    expect(StorageArrayStatusUtil.isCritical("broken")).toBe(true);
    expect(StorageArrayStatusUtil.isWarning("restricted")).toBe(true);
    // PowerMax's own words.
    expect(StorageArrayStatusUtil.isCritical("dead")).toBe(true);
    expect(StorageArrayStatusUtil.isWarning("pending")).toBe(true);
  });

  it("puts every word a registered platform reports into a list", () => {
    for (const platform of StorageArrayPlatformRegistry.getPlatforms()) {
      for (const word of platform.componentStatuses.critical) {
        expect(StorageArrayStatusUtil.isCritical(word)).toBe(true);
      }
      for (const word of platform.componentStatuses.warning) {
        expect(
          StorageArrayStatusUtil.isCritical(word) ||
            StorageArrayStatusUtil.isWarning(word),
        ).toBe(true);
      }
    }
  });
});

describe("StorageArrayStatusUtil lists", () => {
  it("never puts a word in more than one list", () => {
    const critical: ReadonlyArray<string> =
      StorageArrayStatusUtil.getCriticalStatuses();
    const warning: ReadonlyArray<string> =
      StorageArrayStatusUtil.getWarningStatuses();
    const healthy: ReadonlyArray<string> =
      StorageArrayStatusUtil.getHealthyStatuses();

    for (const word of warning) {
      expect(critical).not.toContain(word);
    }
    for (const word of healthy) {
      expect(critical).not.toContain(word);
      expect(warning).not.toContain(word);
    }
  });

  it("has no duplicate words in a list", () => {
    for (const list of [
      StorageArrayStatusUtil.getCriticalStatuses(),
      StorageArrayStatusUtil.getWarningStatuses(),
      StorageArrayStatusUtil.getHealthyStatuses(),
    ]) {
      expect(new Set<string>(list).size).toBe(list.length);
    }
  });
});

describe("StorageArrayStatusUtil status input", () => {
  it("ignores case and surrounding whitespace", () => {
    expect(StorageArrayStatusUtil.isCritical("FAILED")).toBe(true);
    expect(StorageArrayStatusUtil.isCritical("  Failed  ")).toBe(true);
    expect(StorageArrayStatusUtil.isWarning("Not Ready")).toBe(true);
    expect(StorageArrayStatusUtil.isHealthy(" OK ")).toBe(true);
  });

  it("treats a missing or blank status as none of the three", () => {
    for (const status of [null, undefined, "", "   "]) {
      expect(StorageArrayStatusUtil.isCritical(status)).toBe(false);
      expect(StorageArrayStatusUtil.isWarning(status)).toBe(false);
      expect(StorageArrayStatusUtil.isHealthy(status)).toBe(false);
    }
  });

  it("treats a word no platform knows as none of the three", () => {
    expect(StorageArrayStatusUtil.isCritical("sparkly")).toBe(false);
    expect(StorageArrayStatusUtil.isWarning("sparkly")).toBe(false);
    expect(StorageArrayStatusUtil.isHealthy("sparkly")).toBe(false);
  });
});

describe("StorageArrayStatusUtil registry changes", () => {
  it("reads a platform's words once it registers, and drops them when it unregisters", () => {
    expect(StorageArrayStatusUtil.isCritical("acme-melted")).toBe(false);

    StorageArrayPlatformRegistry.register(acmePlatformWithWords());
    try {
      expect(StorageArrayStatusUtil.isCritical("acme-melted")).toBe(true);
      expect(StorageArrayStatusUtil.isWarning("acme-wobbly")).toBe(true);
      expect(StorageArrayStatusUtil.isHealthy("acme-humming")).toBe(true);
    } finally {
      StorageArrayPlatformRegistry.unregister(ACME_STATUS_SYSTEM);
    }

    expect(StorageArrayStatusUtil.isCritical("acme-melted")).toBe(false);
    expect(StorageArrayStatusUtil.isWarning("acme-wobbly")).toBe(false);
    expect(StorageArrayStatusUtil.isHealthy("acme-humming")).toBe(false);
  });
});
