import { describe, expect, test } from "@jest/globals";
import { JSONObject } from "Common/Types/JSON";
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
 * rust/crates/ou-domain-core/tests/fixtures/network_pages.json, which are
 * those the Node.js server gave about one project. This reads the same
 * answers with the parsers of the pages. They never fail: a field under
 * another name is a map without links or a site with 0 of 0 devices, and no
 * error anywhere.
 */

const FIXTURE_FILE: string = path.resolve(
  __dirname,
  "../../../..",
  "rust/crates/ou-domain-core/tests/fixtures/network_pages.json",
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
  const pages: Array<Page> = JSON.parse(
    fs.readFileSync(FIXTURE_FILE, "utf8"),
  ) as Array<Page>;

  test.each(Object.keys(READERS))("%s is read as it says", (route: string) => {
    const reader: Reader = READERS[route]!;
    const answers: Array<JSONObject> = pages
      .filter((page: Page): boolean => {
        return page.route === route && page.status === 200;
      })
      .map((page: Page): JSONObject => {
        return withNamedLinks(page.answer);
      });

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
});
