import { describe, expect, test } from "@jest/globals";
import { JSONObject } from "Common/Types/JSON";
import {
  readDiscoveredDeviceIdsResponse,
  readDiscoveredDeviceListResponse,
  readDiscoveredDeviceMapChange,
} from "Common/Types/NetworkDevice/DiscoveredDevice";
import fs from "fs";
import path from "path";
import { parseLatencyMatrixResponse } from "../../FeatureSet/Dashboard/src/Components/NetworkDevice/LatencyMatrixResponse";
import {
  parseSiteChildrenResponse,
  parseSiteMapResponse,
  parseSiteSearchResponse,
} from "../../FeatureSet/Dashboard/src/Components/NetworkSite/SiteHierarchyTypes";
import { parseTopologyResponse } from "../../FeatureSet/Dashboard/src/Components/Topology/TopologyResponse";

/*
 * WHAT THE RUST SERVER ANSWERS THE NETWORK PAGES IS WHAT THE DASHBOARD READS (#17105).
 *
 * The Rust tests hold these pages, field by field, to the answers in
 * network_pages.json and discovered_devices.json of
 * rust/crates/ou-domain-core/tests/fixtures, which are those the Node.js
 * server gave about one project. This reads the same answers with the
 * parsers of the pages. They never fail: a field under another name is a map
 * without links, a site with 0 of 0 devices or an empty Discovered Devices
 * list, and no error anywhere.
 */

const FIXTURES: string = path.resolve(
  __dirname,
  "../../../..",
  "rust/crates/ou-domain-core/tests/fixtures",
);

interface Page {
  route: string;
  body: JSONObject;
  status: number;
  answer: JSONObject;
}

interface Reader {
  parse: (answer: JSONObject) => unknown;
  // The list that is empty when the page has nothing to show.
  list: string;
}

const READERS: Record<string, Reader> = {
  "/network-device/topology": { parse: parseTopologyResponse, list: "edges" },
  "/network-device/latency-matrix": {
    parse: parseLatencyMatrixResponse,
    list: "monitors",
  },
  "/network-site/children": {
    parse: parseSiteChildrenResponse,
    list: "children",
  },
  "/network-site/map": { parse: parseSiteMapResponse, list: "sites" },
  "/network-site/search": { parse: parseSiteSearchResponse, list: "results" },
};

const DISCOVERED_DEVICE_READERS: Record<
  string,
  (answer: JSONObject) => unknown
> = {
  "/network-discovered-device/list": readDiscoveredDeviceListResponse,
  "/network-discovered-device/ids": readDiscoveredDeviceIdsResponse,
  "/network-discovered-device/hide-from-map": readDiscoveredDeviceMapChange,
  "/network-discovered-device/show-on-map": readDiscoveredDeviceMapChange,
};

// What a fixture's pages of a route are answered.
function answersOf(fixture: string, route: string): Array<JSONObject> {
  const pages: Array<Page> = JSON.parse(
    fs.readFileSync(path.join(FIXTURES, fixture), "utf8"),
  ) as Array<Page>;

  return pages
    .filter((page: Page): boolean => {
      return page.route === route && page.status === 200;
    })
    .map((page: Page): JSONObject => {
      return page.answer;
    });
}

// A link nobody named is the one thing a parser finds a word for itself.
function withNamedLinks(answer: JSONObject): JSONObject {
  if (!answer["links"]) {
    return answer;
  }

  return {
    ...answer,
    links: (answer["links"] as Array<JSONObject>).map(
      (link: JSONObject): JSONObject => {
        return { ...link, name: link["name"] || "Unnamed link" };
      },
    ),
  };
}

describe("RustNetworkPagesGuard", () => {
  test.each(Object.keys(READERS))("%s is read as it says", (route: string) => {
    const reader: Reader = READERS[route]!;
    const answers: Array<JSONObject> = answersOf(
      "network_pages.json",
      route,
    ).map(withNamedLinks);

    for (const answer of answers) {
      // What the parser leaves undefined is not in the answer either.
      expect(answer).toMatchObject(
        JSON.parse(JSON.stringify(reader.parse(answer))),
      );
    }

    expect(
      answers.some((answer: JSONObject): boolean => {
        return (answer[reader.list] as Array<unknown>).length > 1;
      }),
    ).toBe(true);
  });

  test.each(Object.keys(DISCOVERED_DEVICE_READERS))(
    "%s is read whole",
    (route: string) => {
      const answers: Array<JSONObject> = answersOf(
        "discovered_devices.json",
        route,
      );

      expect(answers.length).toBeGreaterThan(0);

      // No field is missing, and there is none the page does not know.
      for (const answer of answers) {
        expect(
          JSON.parse(JSON.stringify(DISCOVERED_DEVICE_READERS[route]!(answer))),
        ).toEqual(answer);
      }
    },
  );
});
