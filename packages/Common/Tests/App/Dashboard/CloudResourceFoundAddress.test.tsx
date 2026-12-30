import CloudResourceFoundAddress from "../../../../App/FeatureSet/Dashboard/src/Components/Cloud/CloudResourceFoundAddress";
import {
  TableCellContext,
  TableSearchedTextContext,
} from "../../../UI/Components/Table/TableCellContext";
import "@testing-library/jest-dom";
import { render, RenderResult } from "@testing-library/react";
import React from "react";
import { describe, expect, test } from "@jest/globals";

/*
 * A search for an IP address or a host name lists the cloud resources that
 * answer on it, and each row says on which (#16313).
 */
const ENDPOINTS: Array<string> = [
  "10.0.1.23",
  "203.0.113.10",
  "ip-10-0-1-23.ec2.internal",
];

function draw(searchedText: string, name: string = "web-1"): RenderResult {
  return render(
    <TableSearchedTextContext.Provider value={searchedText}>
      <TableCellContext.Provider value={true}>
        <CloudResourceFoundAddress name={name} endpoints={ENDPOINTS} />
      </TableCellContext.Provider>
    </TableSearchedTextContext.Provider>,
  );
}

describe("the address a cloud resource was found by", () => {
  test("is said with what was typed marked in it", () => {
    const { getByTestId } = draw("0.113.");
    const line: HTMLElement = getByTestId("cloud-resource-found-address");

    expect(line).toHaveTextContent(/^203\.0\.113\.10$/);
    expect(line.querySelector("mark")).toHaveTextContent(/^0\.113\.$/);
  });

  test("of several, is the first, with how many more", () => {
    const { getByTestId } = draw("1", "web");
    const line: HTMLElement = getByTestId("cloud-resource-found-address");

    expect(line).toHaveTextContent(/^10\.0\.1\.23 \+2$/);
    expect(line).toHaveAttribute("title", ENDPOINTS.join("\n"));
  });

  test("breaks after its dots, so that what was typed stays in one piece", () => {
    const { getByTestId } = draw("ec2");
    const line: HTMLElement = getByTestId("cloud-resource-found-address");

    expect(line.querySelector("wbr")?.nextSibling).toBe(
      line.querySelector("mark"),
    );
    expect(line).toHaveTextContent(/^ip-10-0-1-23\.ec2\.internal$/);
  });

  test("reads left to right on a page that reads right to left", () => {
    const { getByText } = draw("EC2.internal");

    expect(getByText("ec2.internal").parentElement).toHaveAttribute(
      "dir",
      "ltr",
    );
  });

  test.each([
    ["a list that is not searched", "", "web-1"],
    ["a name that holds the words itself", "WEB", "web-1"],
    ["a name that is the address", "203.0.113", "ip-203.0.113.10"],
    ["words found elsewhere on the row", "storefront", "web-1"],
  ])("is left out for %s", (_case: string, text: string, name: string) => {
    expect(draw(text, name).container).toBeEmptyDOMElement();
  });
});
