import "@testing-library/jest-dom";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React from "react";
import { afterEach, describe, expect, test } from "@jest/globals";
import BuiltInRolesCard, {
  BUILT_IN_ROLES_CARD_TEST_ID,
  BUILT_IN_ROLES_LIST_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/CustomRole/BuiltInRolesCard";

describe("BuiltInRolesCard", () => {
  afterEach(() => {
    cleanup();
  });

  test("accounts for all 118 built-in roles (4 whole-project + 36 area + 78 product-level) and supports filtering", () => {
    render(<BuiltInRolesCard />);

    const card: HTMLElement = screen.getByTestId(BUILT_IN_ROLES_CARD_TEST_ID);

    expect(card).toHaveTextContent("118 roles");
    expect(screen.queryByTestId(BUILT_IN_ROLES_LIST_TEST_ID)).toBeNull();

    fireEvent.click(
      screen.getByRole("button", { name: "Show Built-in Roles" }),
    );

    const list: HTMLElement = screen.getByTestId(BUILT_IN_ROLES_LIST_TEST_ID);

    expect(list.querySelectorAll("li")).toHaveLength(118);
    expect(list).toHaveTextContent("Project Owner");
    expect(list).toHaveTextContent("Incident Member");
    expect(list).toHaveTextContent("Cloud Admin");
    expect(list).toHaveTextContent("Kubernetes Viewer");

    const search: HTMLElement = screen.getByTestId("built-in-roles-search");
    fireEvent.change(search, { target: { value: "Cloud Admin" } });

    expect(list).toHaveTextContent("Cloud Admin");
    expect(list).not.toHaveTextContent("Incident Member");
  });
});
