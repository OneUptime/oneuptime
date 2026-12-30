// UX rule: Docs/ux/README.md#numbers-dates-and-plurals
import { afterEach, describe, expect, test } from "@jest/globals";
import { setDateDisplayLanguage } from "../../../Types/DateLanguage";
import { EMPTY_VALUE_MARK } from "../../../Types/EmptyValueMark";
import { TransceiverReadingKind } from "../../../Types/Monitor/SnmpMonitor/SnmpTransceiver";
import {
  formatContainerBytes,
  formatContainerCount,
  formatContainerPercent,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ContainerHost/ContainerHostFigures";
import { formatLogCount } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/LogChartData";
import { formatAxisRate } from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkTraffic/TrafficOverTimeChart";
import {
  formatBitsPerSecond,
  formatSharePercent,
  formatTrafficBytes,
} from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkTraffic/NetworkTrafficFormat";
import { formatReadingValue } from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/TransceiverViewModel";
import {
  formatCloudTopologyCount,
  formatCloudTopologyFigure,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceTopology/Builders/CloudAccountTopology";
import {
  formatTopologyBytes,
  formatTopologyPercent,
} from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceTopology/ResourceTopologyFormat";
import {
  formatLinkSpeed,
  formatMbps,
  formatUtilization,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Topology/NetworkTopologyMeta";
import {
  formatBytes as formatSwarmBytes,
  formatPercent as formatSwarmPercent,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/DockerSwarm/Utils/DockerSwarmResourceUtils";
import {
  formatBytes as formatIoTBytes,
  formatPercent as formatIoTPercent,
  formatSignalStrength,
  formatTemperature,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/IoT/Utils/IoTDeviceUtils";
import { formatOpenStackRatio } from "../../../../App/FeatureSet/Dashboard/src/Pages/OpenStack/Utils/OpenStackCapacityView";
import { formatOpenStackAllocationRatio } from "../../../../App/FeatureSet/Dashboard/src/Pages/OpenStack/Utils/OpenStackPartFacts";
import { formatVMwarePerSecond } from "../../../../App/FeatureSet/Dashboard/src/Pages/VMware/Utils/VMwareHostData";

const KIB: number = 1024;
const MIB: number = 1024 * KIB;
const GIB: number = 1024 * MIB;

type FigureCase = [string, () => string, string, string, string];

// The marks a language writes around its minus and percent signs.
const DIRECTION_MARKS: RegExp = /[\u200E\u200F]/g;
const ARABIC_INDIC_DIGIT: RegExp = /[\u0660-\u0669]/;

const CASES: Array<FigureCase> = [
  [
    "a container's CPU",
    () => {
      return formatContainerPercent(3.14);
    },
    "3.1%",
    "3,1\u00A0%",
    "۳٫۱٪",
  ],
  [
    "a container's memory",
    () => {
      return formatContainerBytes(24 * MIB);
    },
    "24.0\u00A0MB",
    "24,0\u00A0MB",
    "۲۴٫۰\u00A0MB",
  ],
  [
    "a container's memory, past a hundred",
    () => {
      return formatContainerBytes(512 * MIB);
    },
    "512\u00A0MB",
    "512\u00A0MB",
    "۵۱۲\u00A0MB",
  ],
  [
    "a container's few bytes",
    () => {
      return formatContainerBytes(1000);
    },
    "1000\u00A0B",
    "1.000\u00A0B",
    "۱٬۰۰۰\u00A0B",
  ],
  [
    "a container that sent nothing",
    () => {
      return formatContainerBytes(0);
    },
    "0\u00A0B",
    "0\u00A0B",
    "۰\u00A0B",
  ],
  [
    "a host's processes",
    () => {
      return formatContainerCount(1234);
    },
    "1234",
    "1.234",
    "۱٬۲۳۴",
  ],
  [
    "a device's signal",
    () => {
      return formatSignalStrength(-72.4);
    },
    "-72\u00A0dBm",
    "-72\u00A0dBm",
    "−۷۲\u00A0dBm",
  ],
  [
    "a device's temperature",
    () => {
      return formatTemperature(21.46);
    },
    "21.5\u00A0°C",
    "21,5\u00A0°C",
    "۲۱٫۵\u00A0°C",
  ],
  [
    "a log chart's tick",
    () => {
      return formatLogCount(1500);
    },
    "1.5K",
    "1,5K",
    "۱٫۵K",
  ],
  [
    "a log chart's tick in millions",
    () => {
      return formatLogCount(2_340_000);
    },
    "2.3M",
    "2,3M",
    "۲٫۳M",
  ],
  [
    "a swarm task's memory",
    () => {
      return formatSwarmBytes(1.5 * GIB);
    },
    "1.5\u00A0GiB",
    "1,5\u00A0GiB",
    "۱٫۵\u00A0GiB",
  ],
  [
    "a swarm task's memory, past a hundred",
    () => {
      return formatSwarmBytes(512 * MIB);
    },
    "512\u00A0MiB",
    "512\u00A0MiB",
    "۵۱۲\u00A0MiB",
  ],
  [
    "a swarm task's few bytes",
    () => {
      return formatSwarmBytes(1000);
    },
    "1000\u00A0B",
    "1.000\u00A0B",
    "۱٬۰۰۰\u00A0B",
  ],
  [
    "a swarm node's CPU",
    () => {
      return formatSwarmPercent(12.34);
    },
    "12.3%",
    "12,3\u00A0%",
    "۱۲٫۳٪",
  ],
  [
    "a device's memory",
    () => {
      return formatIoTBytes(1.5 * MIB);
    },
    "1.5\u00A0MiB",
    "1,5\u00A0MiB",
    "۱٫۵\u00A0MiB",
  ],
  [
    "a device's battery",
    () => {
      return formatIoTPercent(87.25);
    },
    "87.3%",
    "87,3\u00A0%",
    "۸۷٫۳٪",
  ],
  [
    "a map's CPU",
    () => {
      return formatTopologyPercent(45.4);
    },
    "45%",
    "45\u00A0%",
    "۴۵٪",
  ],
  [
    "a map's share, one decimal",
    () => {
      return formatTopologyPercent(92.14, 1);
    },
    "92.1%",
    "92,1\u00A0%",
    "۹۲٫۱٪",
  ],
  [
    "a map's size",
    () => {
      return formatTopologyBytes(1.5 * GIB);
    },
    "1.5\u00A0GiB",
    "1,5\u00A0GiB",
    "۱٫۵\u00A0GiB",
  ],
  [
    "a map's few bytes",
    () => {
      return formatTopologyBytes(12);
    },
    "12\u00A0B",
    "12\u00A0B",
    "۱۲\u00A0B",
  ],
  [
    "a cloud map's count",
    () => {
      return formatCloudTopologyCount(12_400);
    },
    "12.4k",
    "12,4k",
    "۱۲٫۴k",
  ],
  [
    "a cloud map's small count",
    () => {
      return formatCloudTopologyCount(2.5);
    },
    "2.5",
    "2,5",
    "۲٫۵",
  ],
  [
    "a cloud map's rate",
    () => {
      return formatCloudTopologyFigure({
        format: "bytesPerSecond",
        value: 1.5 * MIB,
        periodSeconds: 60,
      });
    },
    "1.5\u00A0MiB/s",
    "1,5\u00A0MiB/s",
    "۱٫۵\u00A0MiB/s",
  ],
  [
    "a link's rate in Gbps",
    () => {
      return formatMbps(1234);
    },
    "1.23\u00A0Gbps",
    "1,23\u00A0Gbps",
    "۱٫۲۳\u00A0Gbps",
  ],
  [
    "a link's rate in Mbps",
    () => {
      return formatMbps(3);
    },
    "3.0\u00A0Mbps",
    "3,0\u00A0Mbps",
    "۳٫۰\u00A0Mbps",
  ],
  [
    "a link's whole rate",
    () => {
      return formatMbps(12.4);
    },
    "12\u00A0Mbps",
    "12\u00A0Mbps",
    "۱۲\u00A0Mbps",
  ],
  [
    "a link's utilization",
    () => {
      return formatUtilization(83.6);
    },
    "84%",
    "84\u00A0%",
    "۸۴٪",
  ],
  [
    "a port's speed",
    () => {
      return formatLinkSpeed(2500) || "";
    },
    "2.5\u00A0Gbps",
    "2,5\u00A0Gbps",
    "۲٫۵\u00A0Gbps",
  ],
  [
    "a port's whole speed",
    () => {
      return formatLinkSpeed(100) || "";
    },
    "100\u00A0Mbps",
    "100\u00A0Mbps",
    "۱۰۰\u00A0Mbps",
  ],
  [
    "traffic in bytes",
    () => {
      return formatTrafficBytes(1_234_567);
    },
    "1.23\u00A0MB",
    "1,23\u00A0MB",
    "۱٫۲۳\u00A0MB",
  ],
  [
    "traffic's rate",
    () => {
      return formatBitsPerSecond(12_345_678);
    },
    "12.3\u00A0Mbps",
    "12,3\u00A0Mbps",
    "۱۲٫۳\u00A0Mbps",
  ],
  [
    "traffic's rate, whole",
    () => {
      return formatBitsPerSecond(123_456_789);
    },
    "123\u00A0Mbps",
    "123\u00A0Mbps",
    "۱۲۳\u00A0Mbps",
  ],
  [
    "traffic's few bits",
    () => {
      return formatBitsPerSecond(12);
    },
    "12\u00A0bps",
    "12\u00A0bps",
    "۱۲\u00A0bps",
  ],
  [
    "traffic's share",
    () => {
      return formatSharePercent(42, 100);
    },
    "42%",
    "42\u00A0%",
    "۴۲٪",
  ],
  [
    "a traffic chart's tick",
    () => {
      return formatAxisRate(12.34);
    },
    "12.3\u00A0Mbps",
    "12,3\u00A0Mbps",
    "۱۲٫۳\u00A0Mbps",
  ],
  [
    "a traffic chart's round tick",
    () => {
      return formatAxisRate(75);
    },
    "75\u00A0Mbps",
    "75\u00A0Mbps",
    "۷۵\u00A0Mbps",
  ],
  [
    "a traffic chart's tick in Gbps",
    () => {
      return formatAxisRate(1500);
    },
    "1.5\u00A0Gbps",
    "1,5\u00A0Gbps",
    "۱٫۵\u00A0Gbps",
  ],
  [
    "a transceiver's power",
    () => {
      return formatReadingValue(TransceiverReadingKind.RxPower, 4.7);
    },
    "4.70\u00A0dBm",
    "4,70\u00A0dBm",
    "۴٫۷۰\u00A0dBm",
  ],
  [
    "a transceiver's temperature",
    () => {
      return formatReadingValue(TransceiverReadingKind.Temperature, 34.56);
    },
    "34.6\u00A0°C",
    "34,6\u00A0°C",
    "۳۴٫۶\u00A0°C",
  ],
  [
    "a transceiver's voltage",
    () => {
      return formatReadingValue(TransceiverReadingKind.Voltage, 3.3);
    },
    "3.30\u00A0V",
    "3,30\u00A0V",
    "۳٫۳۰\u00A0V",
  ],
  [
    "a transceiver's bias current",
    () => {
      return formatReadingValue(TransceiverReadingKind.BiasCurrent, 6.25);
    },
    "6.25\u00A0mA",
    "6,25\u00A0mA",
    "۶٫۲۵\u00A0mA",
  ],
  [
    "an ESXi adapter's packets",
    () => {
      return formatVMwarePerSecond(12_345);
    },
    "12.3K/s",
    "12,3K/s",
    "۱۲٫۳K/s",
  ],
  [
    "an ESXi adapter's many packets",
    () => {
      return formatVMwarePerSecond(1_250_000);
    },
    "1.3M/s",
    "1,3M/s",
    "۱٫۳M/s",
  ],
  [
    "an ESXi adapter's few packets",
    () => {
      return formatVMwarePerSecond(0.256);
    },
    "0.26/s",
    "0,26/s",
    "۰٫۲۶/s",
  ],
  [
    "an ESXi adapter's packets, whole",
    () => {
      return formatVMwarePerSecond(42.4);
    },
    "42/s",
    "42/s",
    "۴۲/s",
  ],
  [
    "an ESXi adapter without packets",
    () => {
      return formatVMwarePerSecond(0);
    },
    "0/s",
    "0/s",
    "۰/s",
  ],
  [
    "next to no packets",
    () => {
      return formatVMwarePerSecond(0.001);
    },
    "<0.01/s",
    "<0,01/s",
    "<۰٫۰۱/s",
  ],
  [
    "a cloud's overcommit",
    () => {
      return formatOpenStackRatio(1.5);
    },
    "1.5:1",
    "1,5:1",
    "۱٫۵:۱",
  ],
  [
    "a cloud's whole overcommit",
    () => {
      return formatOpenStackRatio(16);
    },
    "16:1",
    "16:1",
    "۱۶:۱",
  ],
  [
    "a hypervisor's allocation ratio",
    () => {
      return formatOpenStackAllocationRatio(1.5);
    },
    "1.5:1",
    "1,5:1",
    "۱٫۵:۱",
  ],
];

afterEach(() => {
  setDateDisplayLanguage("en");
});

describe("English reads exactly as toFixed wrote it", () => {
  test.each(CASES)(
    "%s",
    (_name: string, write: () => string, english: string) => {
      for (const language of ["en", "en-GB"]) {
        setDateDisplayLanguage(language);
        expect(write()).toBe(english);
      }
    },
  );
});

describe("German and Persian in their own signs and digits", () => {
  test.each(CASES)(
    "%s",
    (
      _name: string,
      write: () => string,
      _english: string,
      german: string,
      persian: string,
    ) => {
      setDateDisplayLanguage("de");
      expect(write()).toBe(german);
      setDateDisplayLanguage("fa");
      expect(write().replace(DIRECTION_MARKS, "")).toBe(persian);
    },
  );
});

describe("Arabic writes Latin digits", () => {
  test.each(CASES)("%s", (_name: string, write: () => string) => {
    setDateDisplayLanguage("ar");
    expect(ARABIC_INDIC_DIGIT.test(write())).toBe(false);
  });
});

describe("a reading that is not there reads as a dash, in every language", () => {
  test.each(["en", "de", "fa"])("%s", (language: string) => {
    setDateDisplayLanguage(language);

    for (const write of [
      (): string => {
        return formatContainerPercent(null);
      },
      (): string => {
        return formatContainerBytes(null);
      },
      (): string => {
        return formatContainerCount(null);
      },
      (): string => {
        return formatContainerPercent(Number.NaN);
      },
      (): string => {
        return formatSignalStrength(null);
      },
      (): string => {
        return formatTemperature(undefined);
      },
    ]) {
      expect(write()).toBe(EMPTY_VALUE_MARK);
    }
  });
});
