import NetworkTopologyUtil, {
  TopologyDeviceInput,
  TopologyEndpointInput,
  TopologyInterfaceInput,
  TopologyManualLinkInput,
} from "../../../Utils/Monitor/NetworkTopologyUtil";
import {
  DeviceRoleSignals,
  EndpointRoleSignals,
  classifyDeviceRole,
  classifyEndpointRole,
  resolveDeviceRole,
} from "../../../Utils/Monitor/NetworkDeviceRoleUtil";
import NetworkDeviceLinkRuleUtil, {
  LinkRuleDeviceInput,
  LinkRuleInput,
  LinkRuleOutcome,
} from "../../../Utils/Monitor/NetworkDeviceLinkRuleUtil";
import {
  getCiscoPhoneMac,
  parseMerakiAdvertisedName,
} from "../../../Utils/Monitor/NeighborIdentityUtil";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE NETWORK MAP, AS THE RUST SERVER BUILDS IT, IS THE ONE THIS CODE BUILDS (#17105).
 *
 * The Rust server draws the map of a project's network devices. Its tests
 * hold it to the cases in
 * rust/crates/ou-domain-core/tests/fixtures/network_topology.json. This holds
 * the same file to the TypeScript the Dashboard's pages about a device share
 * with the map, so that the two cannot drift apart.
 *
 * After a change on purpose, UPDATE_RUST_NETWORK_TOPOLOGY=1 npx jest
 * RustNetworkTopologyGuard writes the answers again.
 */

const FIXTURE_FILE: string = path.resolve(
  __dirname,
  "../../../../..",
  "rust/crates/ou-domain-core/tests/fixtures/network_topology.json",
);

interface Case {
  name: string;
  given: unknown;
  answer: unknown;
}

interface GivenMap {
  now: Date;
  devices: Array<TopologyDeviceInput>;
  interfaces?: Array<TopologyInterfaceInput>;
  endpoints?: Array<TopologyEndpointInput>;
  links?: Array<TopologyManualLinkInput>;
  hidden?: Array<string>;
  roles?: Parameters<typeof NetworkTopologyUtil.buildTopology>[6];
}

interface GivenRule {
  rule: LinkRuleInput;
  devices: Array<LinkRuleDeviceInput>;
}

const ANSWERS: Record<string, (given: unknown) => unknown> = {
  buildTopology: (given: unknown): unknown => {
    const map: GivenMap = given as GivenMap;

    return NetworkTopologyUtil.buildTopology(
      map.devices,
      map.now,
      map.interfaces,
      map.endpoints,
      map.links,
      new Set<string>(map.hidden),
      map.roles,
    );
  },
  resolveRule: (given: unknown): unknown => {
    const { rule, devices } = given as GivenRule;
    const outcome: LinkRuleOutcome = NetworkDeviceLinkRuleUtil.resolveRule(
      rule,
      devices,
    );

    return {
      links: outcome.links,
      warning: NetworkDeviceLinkRuleUtil.getWarning(outcome),
    };
  },
  classifyDeviceRole: (given: unknown): unknown => {
    return classifyDeviceRole(given as DeviceRoleSignals);
  },
  resolveDeviceRole: (given: unknown): unknown => {
    const { role, signals } = given as {
      role: string | null;
      signals: DeviceRoleSignals;
    };

    return resolveDeviceRole(role, signals);
  },
  classifyEndpointRole: (given: unknown): unknown => {
    return classifyEndpointRole(given as EndpointRoleSignals);
  },
  parseMerakiAdvertisedName: (given: unknown): unknown => {
    return parseMerakiAdvertisedName(given as string);
  },
  getCiscoPhoneMac: (given: unknown): unknown => {
    return getCiscoPhoneMac(given as string);
  },
};

function withDates(text: string): Record<string, Array<Case>> {
  return JSON.parse(text, (key: string, value: unknown) => {
    return key === "now" || key.endsWith("At")
      ? new Date(value as string)
      : value;
  });
}

function asJson(value: unknown): unknown {
  return JSON.parse(JSON.stringify(value ?? null));
}

function oneCaseALine(cases: Record<string, Array<Case>>): string {
  const lists: Array<string> = Object.entries(cases).map(
    ([name, list]: [string, Array<Case>]): string => {
      const lines: Array<string> = list.map((one: Case): string => {
        return JSON.stringify(one);
      });

      return `${JSON.stringify(name)}: [\n${lines.join(",\n")}\n]`;
    },
  );

  return `{\n${lists.join(",\n")}\n}\n`;
}

describe("RustNetworkTopologyGuard", () => {
  const cases: Record<string, Array<Case>> = withDates(
    fs.readFileSync(FIXTURE_FILE, "utf8"),
  );

  if (process.env["UPDATE_RUST_NETWORK_TOPOLOGY"] === "1") {
    for (const [name, list] of Object.entries(cases)) {
      for (const one of list) {
        one.answer = asJson(ANSWERS[name]!(one.given));
      }
    }

    fs.writeFileSync(FIXTURE_FILE, oneCaseALine(cases));
  }

  test("the fixture has cases of every function", () => {
    expect(Object.keys(cases)).toEqual(Object.keys(ANSWERS));
  });

  test.each(Object.keys(ANSWERS))(
    "%s gives what the fixture says",
    (name: string) => {
      expect(cases[name]!.length).toBeGreaterThan(0);

      for (const one of cases[name]!) {
        expect({
          name: one.name,
          answer: asJson(ANSWERS[name]!(one.given)),
        }).toEqual({ name: one.name, answer: asJson(one.answer) });
      }
    },
  );
});
