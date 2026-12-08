import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  CheckOn,
  CriteriaFilterUtil,
} from "Common/Types/Monitor/CriteriaFilter";
import MonitorMetricType from "Common/Types/Monitor/MonitorMetricType";
import NetworkDeviceAlertPackUtil, {
  NetworkDeviceAlertPackItem,
} from "Common/Types/Monitor/SnmpMonitor/NetworkDeviceAlertPack";
import {
  TRANSCEIVER_READING_KINDS,
  TRANSCEIVER_READING_METRIC_NAMES,
  TransceiverMibSource,
  TransceiverReadingKind,
} from "Common/Types/Monitor/SnmpMonitor/SnmpTransceiver";
import {
  TRANSCEIVER_MISSING_CONFIRMATION_POLLS,
  TRANSCEIVER_RX_BASELINE_DAYS,
  TRANSCEIVER_RX_DROP_ALERT_DB,
} from "Common/Utils/NetworkDevice/TransceiverHealthUtil";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { drawnDashboardLabel } from "./DocsDashboardLabels";
import { NETWORK_DEVICE_PAGE, anchorInLanguage } from "./NetworkDocsLabels";

/*
 * The Network Device guide documents transceiver health as the product
 * builds it. Markdown is not compiled, so this reads the product's own
 * definitions - the CheckOns, the alert pack, the MIBs the probe reads, the
 * metric names, the rule's numbers - and checks the guide, in every docs
 * language, says the same.
 */

const CONTENT_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Content",
);

const PROBE_WALKER: string = path.resolve(
  __dirname,
  "../../../../Probe/Utils/Snmp/TransceiverWalker.ts",
);

const BUDGET_LINE: RegExp = /TRANSCEIVER_WALK_BUDGET_MS: number = (\d+);/;

function readGuide(language: string): string {
  return fs.readFileSync(
    path.join(CONTENT_DIR, language, "monitor/network-device-monitor.md"),
    "utf8",
  );
}

const TRANSCEIVER_CHECK_ONS: Array<CheckOn> = Object.values(CheckOn).filter(
  (checkOn: CheckOn) => {
    return CriteriaFilterUtil.isTransceiverCheckOn(checkOn);
  },
);

const TRANSCEIVER_PACK_ITEMS: Array<NetworkDeviceAlertPackItem> =
  NetworkDeviceAlertPackUtil.getPackItems().filter(
    (item: NetworkDeviceAlertPackItem) => {
      return item.filters.some((filter: { checkOn: CheckOn }) => {
        return CriteriaFilterUtil.isTransceiverCheckOn(filter.checkOn);
      });
    },
  );

describe.each([...SUPPORTED_DOCS_LANGUAGE_CODES])(
  "the %s Network Device guide",
  (language: string) => {
    const guide: string = readGuide(language);

    /*
     * Each by its name as this language's Dashboard draws it, as the
     * Traditional Chinese guide names the Filter Type options (#12743), or
     * by its English name on a guide that keeps them in English.
     */
    test("lists every transceiver criteria in the filter table", () => {
      expect(TRANSCEIVER_CHECK_ONS).toHaveLength(5);

      for (const checkOn of TRANSCEIVER_CHECK_ONS) {
        const named: Array<string> = [
          checkOn,
          drawnDashboardLabel(language, checkOn),
        ].filter((name: string): boolean => {
          return guide.includes(`| ${name} |`);
        });

        expect({ checkOn, named: named.length > 0 }).toEqual({
          checkOn,
          named: true,
        });
      }
    });

    test("lists every transceiver item of the recommended alert pack", () => {
      expect(TRANSCEIVER_PACK_ITEMS).toHaveLength(3);

      for (const item of TRANSCEIVER_PACK_ITEMS) {
        expect(guide).toContain(`| ${item.name}`);
      }
    });

    test("names every MIB the probe reads optics from", () => {
      for (const source of Object.values(TransceiverMibSource)) {
        expect(guide).toContain(source);
      }
    });

    test("names every transceiver metric series", () => {
      for (const kind of TRANSCEIVER_READING_KINDS) {
        const metricName: MonitorMetricType =
          TRANSCEIVER_READING_METRIC_NAMES[kind as TransceiverReadingKind];
        expect(guide).toContain(`\`${metricName}\``);
      }
    });

    test("links to its own transceivers section", () => {
      const anchor: string | null = anchorInLanguage(
        language,
        NETWORK_DEVICE_PAGE,
        "transceivers",
      );

      expect(anchor).not.toBeNull();
      expect(guide).toContain(`](#${anchor})`);
    });
  },
);

describe("the English guide states the rules as the product applies them", () => {
  const guide: string = readGuide("en");

  test("the section exists, with the troubleshooting entry", () => {
    expect(guide).toContain("\n### Transceivers\n");
    expect(guide).toContain(":::details The Transceivers card does not appear");
  });

  test("the drop the recommended alert fires at, and the baseline window", () => {
    expect(TRANSCEIVER_RX_DROP_ALERT_DB).toBe(2);
    expect(TRANSCEIVER_RX_BASELINE_DAYS).toBe(30);
    expect(guide).toContain(
      `at least ${TRANSCEIVER_RX_DROP_ALERT_DB} dB less light than on its best day of the last ${TRANSCEIVER_RX_BASELINE_DAYS}`,
    );
    expect(guide).toContain(
      `the weakest lane over the last ${TRANSCEIVER_RX_BASELINE_DAYS} days`,
    );
  });

  test("an optic counts as missing after the polls the product waits for", () => {
    expect(TRANSCEIVER_MISSING_CONFIRMATION_POLLS).toBe(2);
    expect(guide).toContain("after two polls in a row");
  });

  test("the read's own budget is the probe's", () => {
    const match: RegExpMatchArray | null = fs
      .readFileSync(PROBE_WALKER, "utf8")
      .match(BUDGET_LINE);

    expect(match).not.toBeNull();
    expect(guide).toContain(
      `its own ${Number(match![1]) / 1000}-second budget`,
    );
  });
});
