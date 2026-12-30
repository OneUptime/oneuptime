import MasterPage, {
  ComponentProps,
} from "../../../UI/Components/MasterPage/MasterPage";
import { describe, expect, it } from "@jest/globals";
import "@testing-library/jest-dom";
import { render, screen } from "@testing-library/react";
import React from "react";

describe("MasterPage", () => {
  const defaultProps: ComponentProps = {
    children: <div>Children</div>,
    isLoading: false,
    error: "",
  };

  it("should render correctly", () => {
    render(<MasterPage {...defaultProps} />);

    const children: HTMLElement = screen.getByText("Children");
    expect(children).toBeInTheDocument();
  });

  it("should render correctly with isLoading", () => {
    render(<MasterPage {...defaultProps} isLoading />);

    const loader: HTMLElement = screen.getByTestId("page-skeleton");
    expect(loader).toBeInTheDocument();
  });

  it("should render correctly with error", () => {
    const error: string = "Your project was deleted.";
    render(<MasterPage {...defaultProps} error={error} />);

    const errorElement: HTMLElement = screen.getByText(error);
    expect(errorElement).toBeInTheDocument();
  });

  it("should render a bare server error as one the server did not explain, not as a network error (#6836)", () => {
    const error: string = "Server Error";
    render(<MasterPage {...defaultProps} error={error} />);

    expect(screen.getByText("Page Did Not Load")).toBeInTheDocument();
    expect(
      screen.getByText(/The server ran into a problem it could not explain\./),
    ).toBeInTheDocument();
    expect(screen.queryByText(/Network Error/)).toBeNull();
  });

  it("should render correctly with footer", () => {
    const footer: string = "footer";
    render(<MasterPage {...defaultProps} footer={<div>footer</div>} />);

    const footerElement: HTMLElement = screen.getByText(footer);
    expect(footerElement).toBeInTheDocument();
  });

  it("should render correctly with makeTopSectionUnstick", () => {
    render(
      <MasterPage
        {...defaultProps}
        header={<div>Header</div>}
        makeTopSectionUnstick
      />,
    );

    const topSection: HTMLElement = screen.getByRole("banner").parentElement!;
    expect(topSection).not.toHaveClass("sticky");
  });

  /*
   * What sticks as the page scrolls starts under the top section, however
   * tall that is (UI/Utils/PageTop).
   */
  it("should say how much of the window's top it covers, for as long as it does", () => {
    const covered: () => string = (): string => {
      return document.documentElement.style.getPropertyValue(
        "--app-header-height",
      );
    };
    // jsdom lays nothing out: every box is as tall as the header is drawn.
    const height: PropertyDescriptor = Object.getOwnPropertyDescriptor(
      HTMLElement.prototype,
      "offsetHeight",
    )!;
    Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
      configurable: true,
      get: (): number => {
        return 118;
      },
    });

    try {
      const { rerender, unmount } = render(
        <MasterPage {...defaultProps} header={<div>Header</div>} />,
      );
      expect(covered()).toBe("118px");

      // One that scrolls away with the page covers nothing of it.
      rerender(
        <MasterPage
          {...defaultProps}
          header={<div>Header</div>}
          makeTopSectionUnstick
        />,
      );
      expect(covered()).toBe("0px");

      rerender(<MasterPage {...defaultProps} header={<div>Header</div>} />);
      expect(covered()).toBe("118px");

      rerender(<MasterPage {...defaultProps} hideHeader />);
      expect(covered()).toBe("0px");

      unmount();
      expect(covered()).toBe("");
    } finally {
      Object.defineProperty(HTMLElement.prototype, "offsetHeight", height);
    }
  });

  it("should render the top section when it has a header or a navbar", () => {
    const { rerender } = render(
      <MasterPage {...defaultProps} header={<div>Header</div>} />,
    );
    expect(screen.getByRole("banner")).toBeInTheDocument();

    rerender(<MasterPage {...defaultProps} navBar={<div>NavBar</div>} />);
    expect(screen.getByRole("banner")).toBeInTheDocument();
  });

  /*
   * The status page renders its own header and navbar inside children and
   * passes neither prop. Rendering the top section anyway left an empty white
   * bar with a drop shadow above the content.
   */
  it("should not render an empty top section when it has neither", () => {
    render(<MasterPage {...defaultProps} />);

    expect(screen.queryByRole("banner")).not.toBeInTheDocument();
  });

  it("should not render the top section when its only header is hidden", () => {
    render(
      <MasterPage {...defaultProps} header={<div>Header</div>} hideHeader />,
    );

    expect(screen.queryByRole("banner")).not.toBeInTheDocument();
  });
});
