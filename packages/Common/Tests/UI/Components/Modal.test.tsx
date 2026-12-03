import { ButtonStyleType } from "../../../UI/Components/Button/Button";
import ButtonType from "../../../UI/Components/Button/ButtonTypes";
import InfoTooltip from "../../../UI/Components/Tooltip/InfoTooltip";
import Modal, {
  isLinkThatLeaves,
  ModalWidth,
  pickInitialFocusElement,
} from "../../../UI/Components/Modal/Modal";
import { describe, expect, it, test } from "@jest/globals";
/*
 * The main entry, not "/extend-expect": the latter no longer ships type
 * declarations, so every jest-dom matcher in this file fails to typecheck and
 * the whole suite is skipped before a single assertion runs.
 */
import "@testing-library/jest-dom";
import { act, fireEvent, render, RenderResult } from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../../Tests/MockType";

/*
 * The panel mounts closed and opens on the next animation frame, so anything
 * asserting the settled look has to let that frame run first.
 */
type FlushEntranceFrameFunction = () => Promise<void>;

const flushEntranceFrame: FlushEntranceFrameFunction =
  async (): Promise<void> => {
    await act(async () => {
      await new Promise<void>((resolve: () => void) => {
        requestAnimationFrame(() => {
          resolve();
        });
      });
    });
  };

/*
 * The backdrop a user actually clicks is the layer the panel is centred in,
 * not the tinted sheet behind it, which is inert.
 */
type GetBackdropLayerFunction = (panel: HTMLElement) => HTMLElement;

const getBackdropLayer: GetBackdropLayerFunction = (
  panel: HTMLElement,
): HTMLElement => {
  return panel.parentElement!;
};

type GetHeaderFunction = (title: HTMLElement) => HTMLElement;

const getHeader: GetHeaderFunction = (title: HTMLElement): HTMLElement => {
  return title.parentElement!.parentElement!;
};

describe("Modal", () => {
  test("renders the modal with the title and description", () => {
    const onSubmit: MockFunction = getJestMockFunction();
    const { getByTestId, getByText } = render(
      <Modal
        title="Test Modal Title"
        description="Test modal description"
        onSubmit={onSubmit}
      >
        <div>Modal content</div>
      </Modal>,
    );

    expect(getByTestId("modal-title")).toHaveTextContent("Test Modal Title");
    expect(getByText("Test modal description")).toBeInTheDocument();
    expect(getByText("Modal content")).toBeInTheDocument();
  });

  it("renders an accessible elevated dialog shell", () => {
    const onCloseMock: MockFunction = getJestMockFunction();
    const { getByTestId } = render(
      <Modal
        title="Accessible Modal"
        description="A concise description"
        onClose={onCloseMock}
      >
        <div>Modal content</div>
      </Modal>,
    );

    const modal: HTMLElement = getByTestId("modal");
    const title: HTMLElement = getByTestId("modal-title");
    const description: HTMLElement = getByTestId("modal-description");
    const closeButton: HTMLElement = getByTestId("close-button");

    expect(modal).toHaveAttribute("role", "dialog");
    expect(modal).toHaveAttribute("aria-modal", "true");
    expect(modal).toHaveAttribute("aria-labelledby", title.id);
    expect(modal).toHaveAttribute("aria-describedby", description.id);
    expect(modal).toHaveClass("rounded-t-2xl", "shadow-2xl");
    expect(getByTestId("modal-backdrop")).toHaveClass(
      "bg-gray-950/45",
      "backdrop-blur-[2px]",
    );
    expect(closeButton).toHaveClass("inline-flex");
    expect(closeButton).not.toHaveClass("md:hidden");
  });

  it("breaks a two-line description so no word is left alone on its last line", () => {
    /*
     * "A project holds your monitors, incidents, status pages and" over a
     * lone "team." - the Create New Project dialog's description in the
     * narrow, self-hosted dialog (and "... und / Ihr Team." in German).
     * text-wrap: pretty takes a few words down with the last one.
     */
    const { getByTestId } = render(
      <Modal
        title="Create New Project"
        description="A project holds your monitors, incidents, status pages and team."
        onClose={getJestMockFunction()}
      >
        <div>Modal content</div>
      </Modal>,
    );

    expect(getByTestId("modal-description")).toHaveClass("text-pretty");
  });

  it("breaks a name that is one long word rather than running it under the close button", () => {
    /*
     * "Replace the value of PRODUCTION_EU_WEST_1_PRIMARY_DATABASE_..." -
     * a runbook variable's name has no spaces, and its end is often what
     * tells two apart, so the title wraps it inside the header.
     */
    const { getByTestId } = render(
      <Modal
        title="Replace the value of PRODUCTION_EU_WEST_1_PRIMARY_DATABASE_REPLICA_SSH_PRIVATE_KEY"
        description="https://internal-api.eu-west-1.prod.example.com/v2/admin/maintenance"
        onClose={getJestMockFunction()}
      >
        <div>Modal content</div>
      </Modal>,
    );

    expect(getByTestId("modal-title")).toHaveClass("[overflow-wrap:anywhere]");
    expect(getByTestId("modal-description")).toHaveClass(
      "[overflow-wrap:anywhere]",
    );
    // The title's box may shrink below its longest word, beside the close button.
    expect(getByTestId("modal-title").parentElement).toHaveClass(
      "min-w-0",
      "flex-1",
    );
  });

  it("keeps keyboard focus inside the modal", () => {
    const onCloseMock: MockFunction = getJestMockFunction();
    const onSubmitMock: MockFunction = getJestMockFunction();
    const { getByLabelText, getByTestId } = render(
      <Modal title="Focus Modal" onClose={onCloseMock} onSubmit={onSubmitMock}>
        <input aria-label="Modal input" />
      </Modal>,
    );

    const input: HTMLElement = getByLabelText("Modal input");
    const headerCloseButton: HTMLElement = getByTestId("close-button");
    const submitButton: HTMLElement = getByTestId("modal-footer-submit-button");

    expect(input).toHaveFocus();

    submitButton.focus();
    fireEvent.keyDown(document, { key: "Tab" });
    expect(headerCloseButton).toHaveFocus();

    fireEvent.keyDown(document, { key: "Tab", shiftKey: true });
    expect(submitButton).toHaveFocus();
  });

  it("closes only the topmost modal and restores focus to its opener", () => {
    const onParentCloseMock: MockFunction = getJestMockFunction();
    const onChildCloseMock: MockFunction = getJestMockFunction();
    const onChildSubmitMock: MockFunction = getJestMockFunction();

    const NestedModalFixture: React.FunctionComponent =
      (): React.ReactElement => {
        const [isChildOpen, setIsChildOpen] = React.useState<boolean>(false);

        return (
          <Modal title="Parent Modal" onClose={onParentCloseMock}>
            <>
              <button
                type="button"
                onClick={() => {
                  setIsChildOpen(true);
                }}
              >
                Open child
              </button>
              {isChildOpen && (
                <Modal
                  title="Child Modal"
                  onSubmit={onChildSubmitMock}
                  onClose={() => {
                    onChildCloseMock();
                    setIsChildOpen(false);
                  }}
                >
                  <div>Child content</div>
                </Modal>
              )}
            </>
          </Modal>
        );
      };

    const { getByRole } = render(<NestedModalFixture />);
    const childOpener: HTMLElement = getByRole("button", {
      name: "Open child",
    });

    fireEvent.click(childOpener);
    fireEvent.keyDown(document, { key: "Escape" });

    expect(onChildCloseMock).toHaveBeenCalledTimes(1);
    expect(onParentCloseMock).not.toHaveBeenCalled();
    expect(childOpener).toHaveFocus();
  });

  it("restores focus when a modal contains an auto-focused field", () => {
    const opener: HTMLButtonElement = document.createElement("button");
    document.body.appendChild(opener);
    opener.focus();

    const { getByLabelText, unmount } = render(
      <Modal title="Auto Focus Modal">
        <input aria-label="Auto-focused input" autoFocus />
      </Modal>,
    );

    expect(getByLabelText("Auto-focused input")).toHaveFocus();

    unmount();
    expect(opener).toHaveFocus();
    opener.remove();
  });

  it("renders the footer only when it has content", () => {
    const { queryByTestId, rerender } = render(
      <Modal title="No Actions Modal">
        <div>Modal content</div>
      </Modal>,
    );

    expect(queryByTestId("modal-footer")).not.toBeInTheDocument();

    rerender(
      <Modal
        title="Utility Action Modal"
        leftFooterElement={<button type="button">Utility action</button>}
      >
        <div>Modal content</div>
      </Modal>,
    );

    expect(queryByTestId("modal-footer")).toBeInTheDocument();
  });

  it("closes the modal when the close button is clicked", () => {
    const onCloseMock: MockFunction = getJestMockFunction();
    const onSubmit: MockFunction = getJestMockFunction();

    const { getByTestId } = render(
      <Modal title="Test Modal" onSubmit={onSubmit} onClose={onCloseMock}>
        <div>Modal content</div>
      </Modal>,
    );

    const closeButton: HTMLElement = getByTestId("close-button");

    fireEvent.click(closeButton);

    expect(onCloseMock).toHaveBeenCalled();
  });

  it("calls the onSubmit function when the submit button is clicked", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { getByTestId } = render(
      <Modal
        title="Test Modal"
        onSubmit={onSubmitMock}
        submitButtonText="Submit"
      >
        <div>Modal content</div>
      </Modal>,
    );

    const submitButton: HTMLElement = getByTestId("modal-footer-submit-button");

    fireEvent.click(submitButton);

    expect(onSubmitMock).toHaveBeenCalled();
  });

  it("displays the modal with the default width when modalWidth is not set", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { getByTestId } = render(
      <Modal title="Test Modal" onSubmit={onSubmitMock}>
        <div>Modal content</div>
      </Modal>,
    );

    expect(getByTestId("modal")).toHaveClass("sm:max-w-lg", "md:max-w-lg");
  });

  it("displays the modal with the correct width when modalWidth is set", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { getByTestId } = render(
      <Modal
        title="Test Modal"
        onSubmit={onSubmitMock}
        modalWidth={ModalWidth.Medium}
      >
        <div>Modal content</div>
      </Modal>,
    );

    expect(getByTestId("modal")).toHaveClass("sm:max-w-3xl", "md:max-w-3xl");
  });

  it("displays the children passed to the modal", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { getByText } = render(
      <Modal title="Test Modal" onSubmit={onSubmitMock}>
        <div>Modal content</div>
      </Modal>,
    );

    expect(getByText("Modal content")).toBeInTheDocument();
  });

  it("displays the loader when isBodyLoading is true", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { getByTestId } = render(
      <Modal title="Test Modal" onSubmit={onSubmitMock} isBodyLoading>
        <div>Modal content</div>
      </Modal>,
    );

    expect(getByTestId("bar-loader")).toBeInTheDocument();
  });

  it("does not display the loader when isBodyLoading is false", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { queryByTestId } = render(
      <Modal title="Test Modal" onSubmit={onSubmitMock}>
        <div>Modal content</div>
      </Modal>,
    );

    expect(queryByTestId("bar-loader")).not.toBeInTheDocument();
  });

  it("does not display the loader when isBodyLoading is undefined", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { queryByTestId } = render(
      <Modal title="Test Modal" onSubmit={onSubmitMock}>
        <div>Modal content</div>
      </Modal>,
    );

    expect(queryByTestId("bar-loader")).not.toBeInTheDocument();
  });

  it("disables the submit button when isLoading is true", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { getByTestId } = render(
      <Modal
        title="Test Modal"
        onSubmit={onSubmitMock}
        submitButtonText="Submit"
        isLoading={true}
      >
        <div>Modal content</div>
      </Modal>,
    );

    const submitButton: HTMLElement = getByTestId("modal-footer-submit-button");

    expect(submitButton).toBeDisabled();
  });

  it("disables the submit button when disableSubmitButton is true", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { getByTestId } = render(
      <Modal
        title="Test Modal"
        onSubmit={onSubmitMock}
        submitButtonText="Submit"
        disableSubmitButton={true}
      >
        <div>Modal content</div>
      </Modal>,
    );

    const submitButton: HTMLElement = getByTestId("modal-footer-submit-button");

    expect(submitButton).toBeDisabled();
  });

  it("disables the submit button when isBodyLoading is true", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { getByTestId } = render(
      <Modal
        title="Test Modal"
        onSubmit={onSubmitMock}
        submitButtonText="Submit"
        isBodyLoading={true}
      >
        <div>Modal content</div>
      </Modal>,
    );

    const submitButton: HTMLElement = getByTestId("modal-footer-submit-button");

    expect(submitButton).toBeDisabled();
  });

  /*
   * The header carries the title, the description and the close button, and
   * nothing else. A decorative icon beside the title said nothing the title did
   * not already say, so there is no longer anywhere for one to be rendered.
   */
  it("renders no decorative icon in the header", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { queryByTestId, getByTestId } = render(
      <Modal
        title="Test Modal"
        description="Test modal description"
        onSubmit={onSubmitMock}
        onClose={getJestMockFunction()}
      >
        <div>Modal content</div>
      </Modal>,
    );

    expect(queryByTestId("icon")).not.toBeInTheDocument();

    // The rest of the header is untouched.
    expect(getByTestId("modal-title")).toHaveTextContent("Test Modal");
    expect(getByTestId("modal-description")).toHaveTextContent(
      "Test modal description",
    );
    expect(getByTestId("close-button")).toBeInTheDocument();
  });

  it("keeps the title as the first thing inside the header", () => {
    const { getByTestId } = render(
      <Modal title="Test Modal" onSubmit={getJestMockFunction()}>
        <div>Modal content</div>
      </Modal>,
    );

    const title: HTMLElement = getByTestId("modal-title");
    const header: HTMLElement = title.parentElement!.parentElement!;

    /*
     * With the icon gone the title block is the header's first child. Anything
     * else in that slot would push the title out of line with the body.
     */
    expect(header.firstElementChild).toContainElement(title);
  });

  it("displays the submit button with the default style when submitButtonStyleType is not set", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { getByTestId } = render(
      <Modal title="Test Modal" onSubmit={onSubmitMock}>
        <div>Modal content</div>
      </Modal>,
    );

    const submitButton: HTMLElement = getByTestId("modal-footer-submit-button");

    expect(submitButton).toHaveAttribute("type", "button");
  });

  it("displays the submit button with the correct style when submitButtonStyleType is set", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { getByTestId } = render(
      <Modal
        title="Test Modal"
        onSubmit={onSubmitMock}
        submitButtonType={ButtonType.Reset}
      >
        <div>Modal content</div>
      </Modal>,
    );

    const submitButton: HTMLElement = getByTestId("modal-footer-submit-button");

    expect(submitButton).toHaveAttribute("type", "reset");
  });

  it("displays the submit button with the default style when submitButtonStyleType is set", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { getByTestId } = render(
      <Modal
        title="Test Modal"
        onSubmit={onSubmitMock}
        submitButtonStyleType={ButtonStyleType.DANGER}
      >
        <div>Modal content</div>
      </Modal>,
    );

    const submitButton: HTMLElement = getByTestId("modal-footer-submit-button");

    expect(submitButton).toHaveClass("bg-red-600");
  });

  it("displays the right element when rightElement is set", () => {
    const onSubmitMock: MockFunction = getJestMockFunction();

    const { getByTestId } = render(
      <Modal
        title="Test Modal"
        onSubmit={onSubmitMock}
        rightElement={<div>Right element</div>}
      >
        <div>Modal content</div>
      </Modal>,
    );

    expect(getByTestId("right-element")).toBeInTheDocument();
  });

  it("fades and lifts the panel in from a closed state", async () => {
    const { getByTestId } = render(
      <Modal title="Entrance Modal">
        <div>Modal content</div>
      </Modal>,
    );

    const panel: HTMLElement = getByTestId("modal");
    const backdrop: HTMLElement = getByTestId("modal-backdrop");

    expect(panel).toHaveClass("opacity-0", "translate-y-6", "sm:scale-95");
    expect(backdrop).toHaveClass("opacity-0");

    await flushEntranceFrame();

    expect(panel).toHaveClass("opacity-100");
    expect(backdrop).toHaveClass("opacity-100");
  });

  /*
   * A `scale-100` left behind after the entrance would make the panel the
   * containing block for `position: fixed`, and a modal opened from inside
   * this one would then be laid out against the panel instead of the viewport.
   */
  it("leaves no transform on the panel once it has settled", async () => {
    const { getByTestId } = render(
      <Modal title="Settled Modal">
        <div>Modal content</div>
      </Modal>,
    );

    await flushEntranceFrame();

    expect(getByTestId("modal").className).not.toMatch(
      /(^|\s)(sm:)?(scale|translate)-/,
    );
  });

  it("closes on a click that both starts and ends on the backdrop", () => {
    const onCloseMock: MockFunction = getJestMockFunction();
    const { getByTestId } = render(
      <Modal title="Dismissable Modal" onClose={onCloseMock}>
        <div>Modal content</div>
      </Modal>,
    );

    const backdropLayer: HTMLElement = getBackdropLayer(getByTestId("modal"));

    fireEvent.mouseDown(backdropLayer);
    fireEvent.click(backdropLayer);

    expect(onCloseMock).toHaveBeenCalledTimes(1);
  });

  /*
   * Selecting text in the body and releasing past the edge of the panel is a
   * drag, not a dismissal. Closing on it is the fastest way to lose a
   * half-filled form.
   */
  it("stays open when a drag that started inside the panel ends on the backdrop", () => {
    const onCloseMock: MockFunction = getJestMockFunction();
    const { getByText, getByTestId } = render(
      <Modal title="Drag Modal" onClose={onCloseMock}>
        <div>Modal content</div>
      </Modal>,
    );

    fireEvent.mouseDown(getByText("Modal content"));
    fireEvent.click(getBackdropLayer(getByTestId("modal")));

    expect(onCloseMock).not.toHaveBeenCalled();
  });

  it("stays open on a backdrop click when backdrop dismissal is disabled", () => {
    const onCloseMock: MockFunction = getJestMockFunction();
    const { getByTestId } = render(
      <Modal
        title="Sticky Modal"
        onClose={onCloseMock}
        disableCloseOnBackdropClick={true}
      >
        <div>Modal content</div>
      </Modal>,
    );

    const backdropLayer: HTMLElement = getBackdropLayer(getByTestId("modal"));

    fireEvent.mouseDown(backdropLayer);
    fireEvent.click(backdropLayer);

    expect(onCloseMock).not.toHaveBeenCalled();
    // The close button is still the way out.
    fireEvent.click(getByTestId("close-button"));
    expect(onCloseMock).toHaveBeenCalledTimes(1);
  });

  it("ignores a backdrop click on a modal that is not the topmost one", () => {
    const onParentCloseMock: MockFunction = getJestMockFunction();
    const onChildCloseMock: MockFunction = getJestMockFunction();

    const NestedModalFixture: React.FunctionComponent =
      (): React.ReactElement => {
        const [isChildOpen, setIsChildOpen] = React.useState<boolean>(false);

        return (
          <Modal title="Parent Modal" onClose={onParentCloseMock}>
            <>
              <button
                type="button"
                onClick={() => {
                  setIsChildOpen(true);
                }}
              >
                Open child
              </button>
              {isChildOpen && (
                <Modal title="Child Modal" onClose={onChildCloseMock}>
                  <div>Child content</div>
                </Modal>
              )}
            </>
          </Modal>
        );
      };

    const { getAllByTestId, getByRole } = render(<NestedModalFixture />);

    fireEvent.click(getByRole("button", { name: "Open child" }));

    const [parentPanel, childPanel] = getAllByTestId("modal") as [
      HTMLElement,
      HTMLElement,
    ];
    const parentBackdropLayer: HTMLElement = getBackdropLayer(parentPanel);

    fireEvent.mouseDown(parentBackdropLayer);
    fireEvent.click(parentBackdropLayer);

    expect(onParentCloseMock).not.toHaveBeenCalled();
    expect(onChildCloseMock).not.toHaveBeenCalled();

    const childBackdropLayer: HTMLElement = getBackdropLayer(childPanel);

    fireEvent.mouseDown(childBackdropLayer);
    fireEvent.click(childBackdropLayer);

    expect(onChildCloseMock).toHaveBeenCalledTimes(1);
    expect(onParentCloseMock).not.toHaveBeenCalled();
  });

  it("locks page scrolling for as long as any modal is open", () => {
    document.body.style.overflow = "auto";

    const parent: RenderResult = render(
      <Modal title="First Modal">
        <div>Modal content</div>
      </Modal>,
    );

    expect(document.body.style.overflow).toBe("hidden");

    const child: RenderResult = render(
      <Modal title="Second Modal">
        <div>Modal content</div>
      </Modal>,
    );

    child.unmount();

    // The first modal is still up, so scrolling must not come back yet.
    expect(document.body.style.overflow).toBe("hidden");

    parent.unmount();

    expect(document.body.style.overflow).toBe("auto");

    document.body.style.overflow = "";
  });

  it("shows a scroll shadow only on the side that content is hidden", () => {
    const { getByTestId } = render(
      <Modal title="Tall Modal" onSubmit={getJestMockFunction()}>
        <div>Modal content</div>
      </Modal>,
    );

    const content: HTMLElement = getByTestId("modal-content");
    const header: HTMLElement = getHeader(getByTestId("modal-title"));
    const footer: HTMLElement = getByTestId("modal-footer");

    /*
     * jsdom lays nothing out, so the body is given a size that overflows its
     * container by hand.
     */
    Object.defineProperty(content, "scrollHeight", {
      configurable: true,
      value: 600,
    });
    Object.defineProperty(content, "clientHeight", {
      configurable: true,
      value: 200,
    });
    Object.defineProperty(content, "scrollTop", {
      configurable: true,
      value: 0,
    });

    fireEvent.scroll(content);

    expect(header.className).not.toMatch(/shadow-\[/);
    expect(footer.className).toMatch(/shadow-\[0_-6px/);

    Object.defineProperty(content, "scrollTop", {
      configurable: true,
      value: 400,
    });

    fireEvent.scroll(content);

    expect(header.className).toMatch(/shadow-\[0_6px/);
    expect(footer.className).not.toMatch(/shadow-\[/);
  });

  /*
   * The close button used to be positioned over the header, so a title long
   * enough to reach the right edge ran underneath it.
   */
  it("lays the close button out beside the title rather than over it", () => {
    const { getByTestId } = render(
      <Modal
        title="A title long enough to reach the right edge of the header"
        onClose={getJestMockFunction()}
      >
        <div>Modal content</div>
      </Modal>,
    );

    const title: HTMLElement = getByTestId("modal-title");
    const closeButton: HTMLElement = getByTestId("close-button");

    expect(closeButton).not.toHaveClass("absolute");
    expect(closeButton.parentElement).toBe(getHeader(title));
    expect(title.parentElement).not.toHaveClass("pr-9");
  });
});

/*
 * Where focus lands when a dialog opens. A confirmation used to open with its
 * focus ring on Cancel - the first button in the footer - so the one thing the
 * user came to do sat beside a highlighted Cancel ("Run this step now?" in the
 * workflow builder). A dialog with nothing to fill in now starts on the action
 * it is for, except a destructive one, which starts on Cancel so a stray Enter
 * never deletes anything.
 */
describe("Modal initial focus", () => {
  it("starts a confirmation on its affirmative action, not on Cancel", () => {
    const { getByTestId } = render(
      <Modal
        title="Run this step now?"
        onClose={getJestMockFunction()}
        onSubmit={getJestMockFunction()}
        submitButtonText="Run this step"
      >
        <p>This runs the step for real.</p>
      </Modal>,
    );

    expect(getByTestId("modal-footer-submit-button")).toHaveFocus();
    expect(getByTestId("modal-footer-close-button")).not.toHaveFocus();
  });

  /*
   * A link in the body is no field (#7360): the Kubernetes AI agent's
   * "Turn on automatic investigation?" opened on its "Incident AI settings"
   * link, and Enter left the page instead of turning it on.
   */
  it("starts a confirmation whose body holds links on its action, not on a link", () => {
    const { getByTestId, getByRole } = render(
      <Modal
        title="Turn on automatic investigation?"
        onClose={getJestMockFunction()}
        onSubmit={getJestMockFunction()}
        submitButtonText="Turn on"
      >
        <p>This applies to every new incident in the project.</p>
        <a href="/dashboard/incidents/ai/settings">Incident AI settings</a>
        <a href="/dashboard/alerts/ai/settings">Alert AI settings</a>
      </Modal>,
    );

    expect(getByTestId("modal-footer-submit-button")).toHaveFocus();
    expect(
      getByRole("link", { name: "Incident AI settings" }),
    ).not.toHaveFocus();
  });

  it("starts a destructive confirmation whose body holds a link on Cancel", () => {
    const { getByTestId } = render(
      <Modal
        title="Delete Nightly Backup?"
        onClose={getJestMockFunction()}
        onSubmit={getJestMockFunction()}
        submitButtonText="Delete"
        submitButtonStyleType={ButtonStyleType.DANGER}
      >
        <a href="/dashboard/backups">What a backup keeps</a>
      </Modal>,
    );

    expect(getByTestId("modal-footer-close-button")).toHaveFocus();
    expect(getByTestId("modal-footer-submit-button")).not.toHaveFocus();
  });

  it("starts a form whose body opens with a link on its first field", () => {
    const { getByLabelText } = render(
      <Modal
        title="Add Note"
        onClose={getJestMockFunction()}
        onSubmit={getJestMockFunction()}
        submitButtonText="Add Note"
      >
        <a href="/docs/notes">How notes work</a>
        <label>
          Note
          <textarea />
        </label>
      </Modal>,
    );

    expect(getByLabelText("Note")).toHaveFocus();
  });

  it("starts a form on its field, not on the help (i) or the defined word in its title", () => {
    const { getByLabelText } = render(
      <Modal
        title="Add Monitor to Group"
        onClose={getJestMockFunction()}
        onSubmit={getJestMockFunction()}
        submitButtonText="Add"
      >
        <div>
          <button
            type="button"
            data-testid="defined-term"
            data-dialog-aside="true"
          >
            Probe
          </button>
          <InfoTooltip text="Where the monitor checks from." label="Probe" />
          <label>
            Probe name
            <input />
          </label>
        </div>
      </Modal>,
    );

    expect(getByLabelText("Probe name")).toHaveFocus();
  });

  it("starts a picker with no submit on its first choice", () => {
    const { getByRole } = render(
      <Modal title="Pick a widget" onClose={getJestMockFunction()}>
        <a href="/docs/widgets">About widgets</a>
        <button type="button">Chart</button>
        <button type="button">Table</button>
      </Modal>,
    );

    expect(getByRole("button", { name: "Chart" })).toHaveFocus();
  });

  /*
   * The Dashboard draws its Tailwind as classes first appear, so the first
   * dialog a page opens can take its focus before its overlay is styled as
   * fixed - for that moment the panel sits at the foot of the page, and a
   * plain focus() scrolled the page down to it (the Rule Library's Add 17
   * Recommended Rules left the reader 4,500px down the list). The first
   * focus never scrolls the page.
   */
  it("takes its first focus without scrolling the page behind it", () => {
    interface FocusCall {
      element: HTMLElement;
      options: FocusOptions | undefined;
    }

    const calls: Array<FocusCall> = [];
    const originalFocus: (options?: FocusOptions) => void =
      HTMLElement.prototype.focus;

    HTMLElement.prototype.focus = function (
      this: HTMLElement,
      options?: FocusOptions,
    ): void {
      calls.push({ element: this, options });
      originalFocus.call(this, options);
    };

    try {
      const { getByTestId } = render(
        <Modal
          title="Add 17 recommended rules?"
          onClose={getJestMockFunction()}
          onSubmit={getJestMockFunction()}
          submitButtonText="Add Rules"
        >
          <p>They start on and open a security case when they match.</p>
        </Modal>,
      );

      const submit: HTMLElement = getByTestId("modal-footer-submit-button");

      expect(submit).toHaveFocus();
      expect(
        calls
          .filter((call: FocusCall): boolean => {
            return call.element === submit;
          })
          .map((call: FocusCall): FocusOptions | undefined => {
            return call.options;
          }),
      ).toEqual([{ preventScroll: true }]);
    } finally {
      HTMLElement.prototype.focus = originalFocus;
    }
  });

  it("starts a destructive confirmation on Cancel", () => {
    const { getByTestId } = render(
      <Modal
        title="Delete this step?"
        onClose={getJestMockFunction()}
        onSubmit={getJestMockFunction()}
        submitButtonText="Delete"
        submitButtonStyleType={ButtonStyleType.DANGER}
      >
        <p>This cannot be undone.</p>
      </Modal>,
    );

    expect(getByTestId("modal-footer-close-button")).toHaveFocus();
    expect(getByTestId("modal-footer-submit-button")).not.toHaveFocus();
  });

  /*
   * A dialog whose one button stops something already running - a bulk
   * action's Stop (#5299) - starts on the dialog itself: the Enter that
   * confirmed the action, held a moment too long, must not press it. The
   * button is still one Tab away.
   */
  it("starts on the dialog itself when asked, never on its button", () => {
    const onSubmit: MockFunction = getJestMockFunction();
    const { getByTestId, getByRole } = render(
      <Modal
        title="In Progress"
        onSubmit={onSubmit}
        submitButtonText="Stop"
        submitButtonStyleType={ButtonStyleType.NORMAL}
        isInitialFocusOnDialog={true}
      >
        <p>12 of 4,594 Alerts</p>
      </Modal>,
    );

    const stop: HTMLElement = getByTestId("modal-footer-submit-button");

    expect(stop).not.toHaveFocus();
    expect(getByRole("dialog")).toHaveFocus();

    // Still in the tab order: the next Tab reaches it.
    expect(stop).not.toBeDisabled();
    expect(stop).not.toHaveAttribute("tabindex", "-1");
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("starts the same dialog on its button when not asked", () => {
    const { getByTestId } = render(
      <Modal
        title="In Progress"
        onSubmit={getJestMockFunction()}
        submitButtonText="Stop"
        submitButtonStyleType={ButtonStyleType.NORMAL}
      >
        <p>12 of 4,594 Alerts</p>
      </Modal>,
    );

    expect(getByTestId("modal-footer-submit-button")).toHaveFocus();
  });

  it("starts a DANGER_OUTLINE confirmation on Cancel too", () => {
    const { getByTestId } = render(
      <Modal
        title="Remove this?"
        onClose={getJestMockFunction()}
        onSubmit={getJestMockFunction()}
        submitButtonText="Remove"
        submitButtonStyleType={ButtonStyleType.DANGER_OUTLINE}
      >
        <p>It goes away.</p>
      </Modal>,
    );

    expect(getByTestId("modal-footer-close-button")).toHaveFocus();
  });

  it("starts a form on its first field, whatever the footer says", () => {
    const { getByLabelText } = render(
      <Modal
        title="Delete with a reason"
        onClose={getJestMockFunction()}
        onSubmit={getJestMockFunction()}
        submitButtonStyleType={ButtonStyleType.DANGER}
      >
        <input aria-label="Reason" />
      </Modal>,
    );

    expect(getByLabelText("Reason")).toHaveFocus();
  });

  /*
   * A control in a disabled fieldset - a workflow step's dropdown on a view -
   * has no disabled attribute, and a react-select input carries tabindex 0,
   * but a browser focuses neither: starting there left the focus outside the
   * dialog. jsdom lets such a control take the focus, so this fails here too.
   */
  it("never starts on a control its disabled fieldset holds still", () => {
    const { getByLabelText } = render(
      <Modal
        title="Step settings"
        onClose={getJestMockFunction()}
        onSubmit={getJestMockFunction()}
        submitButtonText="Save"
      >
        <fieldset disabled={true}>
          <input aria-label="Operator" tabIndex={0} />
        </fieldset>
        <input aria-label="Message" />
      </Modal>,
    );

    expect(getByLabelText("Message")).toHaveFocus();
    expect(getByLabelText("Operator")).not.toHaveFocus();
  });

  it("starts a notice on its only button, never on the header's X", () => {
    const { getByTestId } = render(
      <Modal
        title="Code sent"
        onClose={getJestMockFunction()}
        closeButtonText="Close"
      >
        <p>Check your inbox.</p>
      </Modal>,
    );

    expect(getByTestId("modal-footer-close-button")).toHaveFocus();
    expect(getByTestId("close-button")).not.toHaveFocus();
  });

  it("falls back to Cancel while the action is disabled", () => {
    const { getByTestId } = render(
      <Modal
        title="Run this step now?"
        onClose={getJestMockFunction()}
        onSubmit={getJestMockFunction()}
        disableSubmitButton={true}
      >
        <p>Waiting.</p>
      </Modal>,
    );

    expect(getByTestId("modal-footer-close-button")).toHaveFocus();
  });

  /*
   * A control in the header - the workflow step dialog's "How to use", which
   * jumps to the help at the bottom - comes before the body in the DOM. It is
   * an aside, so it must not take the focus from the field the dialog is for.
   */
  it("starts on the first field, not on a control in the header", () => {
    const { getByLabelText, getByRole } = render(
      <Modal
        title="Step settings"
        onClose={getJestMockFunction()}
        onSubmit={getJestMockFunction()}
        submitButtonText="Save"
        rightElement={<button type="button">How to use</button>}
      >
        <input aria-label="Message" />
      </Modal>,
    );

    expect(getByLabelText("Message")).toHaveFocus();
    expect(getByRole("button", { name: "How to use" })).not.toHaveFocus();
  });

  it("starts on the footer's action when the header holds the only other control", () => {
    const { getByTestId, getByRole } = render(
      <Modal
        title="Code sent"
        onClose={getJestMockFunction()}
        onSubmit={getJestMockFunction()}
        submitButtonText="Done"
        rightElement={<button type="button">How to use</button>}
      >
        <p>Check your inbox.</p>
      </Modal>,
    );

    expect(getByTestId("modal-footer-submit-button")).toHaveFocus();
    expect(getByRole("button", { name: "How to use" })).not.toHaveFocus();
  });

  it("keeps a control in the header in the tab order", () => {
    const { getByRole } = render(
      <Modal
        title="Step settings"
        onClose={getJestMockFunction()}
        onSubmit={getJestMockFunction()}
        submitButtonText="Save"
        rightElement={<button type="button">How to use</button>}
      >
        <input aria-label="Message" />
      </Modal>,
    );

    const headerButton: HTMLElement = getByRole("button", {
      name: "How to use",
    });

    // Not the starting point, but still a stop for the keyboard.
    expect(headerButton).not.toHaveAttribute("tabindex", "-1");
    headerButton.focus();
    expect(headerButton).toHaveFocus();
  });

  it("puts a nested confirmation's focus on its own action, not on its parent's", () => {
    const NestedConfirmationFixture: React.FunctionComponent =
      (): React.ReactElement => {
        const [isConfirmOpen, setIsConfirmOpen] =
          React.useState<boolean>(false);

        return (
          <Modal
            title="Step settings"
            onClose={getJestMockFunction()}
            onSubmit={getJestMockFunction()}
            submitButtonText="Save"
            leftFooterElement={
              <button
                type="button"
                onClick={() => {
                  setIsConfirmOpen(true);
                }}
              >
                Run just this step
              </button>
            }
          >
            <>
              <input aria-label="Message" />
              {isConfirmOpen ? (
                <Modal
                  title="Run this step now?"
                  onClose={() => {
                    setIsConfirmOpen(false);
                  }}
                  onSubmit={getJestMockFunction()}
                  submitButtonText="Run this step"
                >
                  <p>This runs the step for real.</p>
                </Modal>
              ) : (
                <></>
              )}
            </>
          </Modal>
        );
      };

    const { getByLabelText, getByRole, getAllByTestId } = render(
      <NestedConfirmationFixture />,
    );

    // The parent is a form: it starts on its field.
    expect(getByLabelText("Message")).toHaveFocus();

    fireEvent.click(getByRole("button", { name: "Run just this step" }));

    expect(getByRole("button", { name: "Run this step" })).toHaveFocus();
    // Both dialogs' footers are on the page; the child picked its own.
    expect(getAllByTestId("modal-footer-submit-button")).toHaveLength(2);
  });
});

describe("Modal footer styles", () => {
  it("draws the submit as the one PRIMARY button and Cancel plain by default", () => {
    const { getByTestId } = render(
      <Modal
        title="Save"
        onClose={getJestMockFunction()}
        onSubmit={getJestMockFunction()}
      >
        <p>Body</p>
      </Modal>,
    );

    expect(getByTestId("modal-footer-submit-button")).toHaveClass(
      "bg-indigo-600",
    );
    expect(getByTestId("modal-footer-close-button")).toHaveClass("bg-white");
    expect(getByTestId("modal-footer-close-button")).not.toHaveClass(
      "bg-indigo-600",
    );
  });

  /*
   * ButtonStyleType.PRIMARY is the enum's first member, 0. The footer used to
   * test its style props for truthiness, so an explicit PRIMARY was read as
   * "not given" and quietly replaced by the default.
   */
  it("honours an explicit PRIMARY (enum value 0) on the close button", () => {
    const { getByTestId } = render(
      <Modal
        title="Pick one"
        onClose={getJestMockFunction()}
        closeButtonText="Done"
        closeButtonStyleType={ButtonStyleType.PRIMARY}
      >
        <p>Body</p>
      </Modal>,
    );

    expect(getByTestId("modal-footer-close-button")).toHaveClass(
      "bg-indigo-600",
    );
  });

  it("honours an explicit NORMAL submit", () => {
    const { getByTestId } = render(
      <Modal
        title="Viewer"
        onSubmit={getJestMockFunction()}
        submitButtonText="Close"
        submitButtonStyleType={ButtonStyleType.NORMAL}
      >
        <p>Body</p>
      </Modal>,
    );

    expect(getByTestId("modal-footer-submit-button")).toHaveClass("bg-white");
    expect(getByTestId("modal-footer-submit-button")).not.toHaveClass(
      "bg-indigo-600",
    );
  });
});

describe("pickInitialFocusElement", () => {
  type MakeButtonFunction = (testId?: string) => HTMLElement;

  const makeButton: MakeButtonFunction = (testId?: string): HTMLElement => {
    const button: HTMLButtonElement = document.createElement("button");

    if (testId) {
      button.setAttribute("data-testid", testId);
    }

    return button;
  };

  interface DialogParts {
    header: HTMLElement;
    headerClose: HTMLElement;
    headerButton: HTMLElement;
    bodyLink: HTMLElement;
    footer: HTMLElement;
    leftFooterButton: HTMLElement;
    cancel: HTMLElement;
    submit: HTMLElement;
  }

  type MakeDialogFunction = () => DialogParts;

  // A link, as a dialog's body draws one: to another page.
  const makeLink: () => HTMLElement = (): HTMLElement => {
    const link: HTMLAnchorElement = document.createElement("a");

    link.href = "/dashboard/settings";

    return link;
  };

  const makeDialog: MakeDialogFunction = (): DialogParts => {
    const footer: HTMLElement = document.createElement("div");
    const leftFooterButton: HTMLElement = makeButton();
    const cancel: HTMLElement = makeButton("modal-footer-close-button");
    const submit: HTMLElement = makeButton("modal-footer-submit-button");

    footer.append(leftFooterButton, cancel, submit);

    const header: HTMLElement = document.createElement("div");
    const headerClose: HTMLElement = makeButton("close-button");
    const headerButton: HTMLElement = makeButton();

    header.append(headerButton, headerClose);

    return {
      header,
      headerClose,
      headerButton,
      bodyLink: makeLink(),
      footer,
      leftFooterButton,
      cancel,
      submit,
    };
  };

  /*
   * A link in the body is no field: Enter on it left the page instead of
   * doing what the dialog asks (#7360). The submit comes first.
   */
  it("passes a link in the body over for the submit, the header's X aside", () => {
    const parts: DialogParts = makeDialog();

    expect(
      pickInitialFocusElement({
        focusableElements: [
          parts.headerClose,
          parts.bodyLink,
          parts.cancel,
          parts.submit,
        ],
        footer: parts.footer,
        isSubmitDestructive: false,
      }),
    ).toBe(parts.submit);
  });

  it("picks the submit over Cancel and over left-footer extras", () => {
    const parts: DialogParts = makeDialog();

    expect(
      pickInitialFocusElement({
        focusableElements: [
          parts.headerClose,
          parts.leftFooterButton,
          parts.cancel,
          parts.submit,
        ],
        footer: parts.footer,
        isSubmitDestructive: false,
      }),
    ).toBe(parts.submit);
  });

  it("picks Cancel when the submit destroys something", () => {
    const parts: DialogParts = makeDialog();

    expect(
      pickInitialFocusElement({
        focusableElements: [parts.headerClose, parts.cancel, parts.submit],
        footer: parts.footer,
        isSubmitDestructive: true,
      }),
    ).toBe(parts.cancel);
  });

  it("falls back to whichever footer button is there", () => {
    const parts: DialogParts = makeDialog();

    expect(
      pickInitialFocusElement({
        focusableElements: [parts.headerClose, parts.submit],
        footer: parts.footer,
        isSubmitDestructive: true,
      }),
    ).toBe(parts.submit);

    expect(
      pickInitialFocusElement({
        focusableElements: [parts.headerClose, parts.leftFooterButton],
        footer: parts.footer,
        isSubmitDestructive: false,
      }),
    ).toBe(parts.leftFooterButton);
  });

  it("never picks the header's X, and picks nothing when that is all there is", () => {
    const parts: DialogParts = makeDialog();

    expect(
      pickInitialFocusElement({
        focusableElements: [parts.headerClose],
        footer: parts.footer,
        isSubmitDestructive: false,
      }),
    ).toBeUndefined();

    expect(
      pickInitialFocusElement({
        focusableElements: [parts.headerClose],
        footer: null,
        isSubmitDestructive: false,
      }),
    ).toBeUndefined();
  });

  it("never picks a control in the header, which comes first in the DOM", () => {
    const parts: DialogParts = makeDialog();

    expect(
      pickInitialFocusElement({
        focusableElements: [
          parts.headerButton,
          parts.headerClose,
          parts.bodyLink,
          parts.cancel,
          parts.submit,
        ],
        footer: parts.footer,
        isSubmitDestructive: false,
        header: parts.header,
      }),
    ).toBe(parts.submit);

    expect(
      pickInitialFocusElement({
        focusableElements: [
          parts.headerButton,
          parts.headerClose,
          parts.cancel,
          parts.submit,
        ],
        footer: parts.footer,
        isSubmitDestructive: false,
        header: parts.header,
      }),
    ).toBe(parts.submit);

    expect(
      pickInitialFocusElement({
        focusableElements: [parts.headerButton, parts.headerClose],
        footer: null,
        isSubmitDestructive: false,
        header: parts.header,
      }),
    ).toBeUndefined();
  });

  it("without a header to go by, a header control is just the first element", () => {
    const parts: DialogParts = makeDialog();

    expect(
      pickInitialFocusElement({
        focusableElements: [parts.headerButton, parts.bodyLink],
        footer: parts.footer,
        isSubmitDestructive: false,
      }),
    ).toBe(parts.headerButton);
  });

  it("takes the first element when there is no footer at all", () => {
    const parts: DialogParts = makeDialog();

    expect(
      pickInitialFocusElement({
        focusableElements: [parts.headerClose, parts.bodyLink],
        footer: null,
        isSubmitDestructive: false,
      }),
    ).toBe(parts.bodyLink);
  });

  /*
   * A link in the body is never where a dialog starts (#7360): it leads
   * away. A confirmation whose body holds one - the Kubernetes AI agent's
   * "Turn on automatic investigation?" - opened on the link, and Enter
   * left the page. Any other control in the body still comes first: the
   * dialog is opened for it (a webhook's Copy URL, Start from scratch).
   */
  describe("a link in the body is passed over (#7360)", () => {
    type MakeFunction = (
      tag: string,
      attributes?: Record<string, string>,
    ) => HTMLElement;

    const make: MakeFunction = (
      tag: string,
      attributes: Record<string, string> = {},
    ): HTMLElement => {
      const element: HTMLElement = document.createElement(tag);

      for (const [name, value] of Object.entries(attributes)) {
        element.setAttribute(name, value);
      }

      return element;
    };

    it("starts a confirmation with links in its body on its submit", () => {
      const parts: DialogParts = makeDialog();

      expect(
        pickInitialFocusElement({
          focusableElements: [
            parts.headerClose,
            parts.bodyLink,
            makeLink(),
            parts.cancel,
            parts.submit,
          ],
          footer: parts.footer,
          isSubmitDestructive: false,
          header: parts.header,
        }),
      ).toBe(parts.submit);
    });

    it("starts the same with a DANGER submit on Cancel, the least destructive choice", () => {
      const parts: DialogParts = makeDialog();

      expect(
        pickInitialFocusElement({
          focusableElements: [
            parts.headerClose,
            parts.bodyLink,
            parts.cancel,
            parts.submit,
          ],
          footer: parts.footer,
          isSubmitDestructive: true,
          header: parts.header,
        }),
      ).toBe(parts.cancel);
    });

    it("starts on Cancel when the dialog asks for its close button, a link in the body or not", () => {
      const parts: DialogParts = makeDialog();

      expect(
        pickInitialFocusElement({
          focusableElements: [parts.bodyLink, parts.cancel, parts.submit],
          footer: parts.footer,
          isSubmitDestructive: false,
          isCloseButtonPreferred: true,
        }),
      ).toBe(parts.cancel);
    });

    it("starts a body with a link and then a field on the field", () => {
      const parts: DialogParts = makeDialog();
      const name: HTMLElement = make("input");

      expect(
        pickInitialFocusElement({
          focusableElements: [parts.bodyLink, name, parts.cancel, parts.submit],
          footer: parts.footer,
          isSubmitDestructive: false,
        }),
      ).toBe(name);
    });

    it("still starts a body with only a field on it, a destructive one too", () => {
      const parts: DialogParts = makeDialog();
      const confirmName: HTMLElement = make("input");

      expect(
        pickInitialFocusElement({
          focusableElements: [confirmName, parts.cancel, parts.submit],
          footer: parts.footer,
          isSubmitDestructive: true,
        }),
      ).toBe(confirmName);
    });

    it("starts on a button the body holds, after a link: the dialog is opened for it", () => {
      const parts: DialogParts = makeDialog();
      const copyUrl: HTMLElement = makeButton();

      expect(
        pickInitialFocusElement({
          focusableElements: [
            parts.bodyLink,
            copyUrl,
            parts.cancel,
            parts.submit,
          ],
          footer: parts.footer,
          isSubmitDestructive: false,
        }),
      ).toBe(copyUrl);
    });

    it("passes over a link drawn as one with a role too", () => {
      const parts: DialogParts = makeDialog();
      const roleLink: HTMLElement = make("span", {
        role: "link",
        tabindex: "0",
      });

      expect(
        pickInitialFocusElement({
          focusableElements: [roleLink, parts.cancel, parts.submit],
          footer: parts.footer,
          isSubmitDestructive: false,
        }),
      ).toBe(parts.submit);
    });

    it("with no submit and only links in the body, starts on the first link: what it is opened for", () => {
      const parts: DialogParts = makeDialog();

      expect(
        pickInitialFocusElement({
          focusableElements: [parts.bodyLink, makeLink(), parts.cancel],
          footer: parts.footer,
          isSubmitDestructive: false,
        }),
      ).toBe(parts.bodyLink);
    });

    it("with no submit, starts on the body's first choice before a link", () => {
      const parts: DialogParts = makeDialog();
      const firstChoice: HTMLElement = makeButton();

      expect(
        pickInitialFocusElement({
          focusableElements: [
            parts.bodyLink,
            firstChoice,
            makeButton(),
            parts.cancel,
          ],
          footer: parts.footer,
          isSubmitDestructive: false,
        }),
      ).toBe(firstChoice);
    });

    it("with no submit and an empty body, starts on the way out", () => {
      const parts: DialogParts = makeDialog();

      expect(
        pickInitialFocusElement({
          focusableElements: [parts.headerClose, parts.cancel],
          footer: parts.footer,
          isSubmitDestructive: false,
        }),
      ).toBe(parts.cancel);
    });

    /*
     * A field's help (i) and a defined word in its title explain the field
     * (DialogAside): they stood a Tab before it, and the dialog started
     * there instead of on the field.
     */
    it("passes a field's help (i) and a defined word over for the field they explain", () => {
      const parts: DialogParts = makeDialog();
      const definedWord: HTMLElement = make("button", {
        "data-dialog-aside": "true",
      });
      const help: HTMLElement = make("button", {
        "data-dialog-aside": "true",
      });
      const probe: HTMLElement = make("input");

      expect(
        pickInitialFocusElement({
          focusableElements: [
            definedWord,
            help,
            probe,
            parts.cancel,
            parts.submit,
          ],
          footer: parts.footer,
          isSubmitDestructive: false,
        }),
      ).toBe(probe);
    });

    it("starts a body that only explains on its submit", () => {
      const parts: DialogParts = makeDialog();
      const help: HTMLElement = make("button", {
        "data-dialog-aside": "true",
      });

      expect(
        pickInitialFocusElement({
          focusableElements: [help, parts.bodyLink, parts.cancel, parts.submit],
          footer: parts.footer,
          isSubmitDestructive: false,
        }),
      ).toBe(parts.submit);
    });

    it("knows a link: an anchor with an address, or a link by its role", () => {
      expect(isLinkThatLeaves(makeLink())).toBe(true);
      expect(isLinkThatLeaves(make("span", { role: "link" }))).toBe(true);
      // An anchor with no address leads nowhere (Link draws a button then).
      expect(isLinkThatLeaves(make("a"))).toBe(false);
      expect(isLinkThatLeaves(make("a", { role: "button" }))).toBe(false);
      expect(isLinkThatLeaves(makeButton())).toBe(false);
      expect(isLinkThatLeaves(make("input"))).toBe(false);
    });
  });

  /*
   * An edit dialog shows some fields only to be read - a user override's
   * start once it has started, drawn read-only. A caret and a focus ring
   * there said "type here" on a field that takes nothing: the first field
   * that can be changed comes first.
   */
  describe("a field shown only to be read", () => {
    type MakeInputFunction = (data: {
      readOnly?: boolean;
      ariaReadOnly?: boolean;
      tag?: "input" | "textarea";
    }) => HTMLElement;

    const makeInput: MakeInputFunction = (data: {
      readOnly?: boolean;
      ariaReadOnly?: boolean;
      tag?: "input" | "textarea";
    }): HTMLElement => {
      const element: HTMLInputElement | HTMLTextAreaElement =
        document.createElement(data.tag || "input");

      element.readOnly = Boolean(data.readOnly);

      if (data.ariaReadOnly) {
        element.setAttribute("aria-readonly", "true");
      }

      return element;
    };

    it("is passed over for the first field that can be changed", () => {
      const parts: DialogParts = makeDialog();
      const starts: HTMLElement = makeInput({ readOnly: true });
      const ends: HTMLElement = makeInput({});

      expect(
        pickInitialFocusElement({
          focusableElements: [starts, ends, parts.cancel, parts.submit],
          footer: parts.footer,
          isSubmitDestructive: false,
        }),
      ).toBe(ends);
    });

    it("counts a read-only text area, and a field marked aria-readonly, as read-only too", () => {
      const parts: DialogParts = makeDialog();
      const notes: HTMLElement = makeInput({ readOnly: true, tag: "textarea" });
      const marked: HTMLElement = makeInput({ ariaReadOnly: true });
      const name: HTMLElement = makeInput({});

      expect(
        pickInitialFocusElement({
          focusableElements: [notes, marked, name, parts.submit],
          footer: parts.footer,
          isSubmitDestructive: false,
        }),
      ).toBe(name);
    });

    it("still takes the focus when the body has nothing else: it can be read and copied", () => {
      const parts: DialogParts = makeDialog();
      const token: HTMLElement = makeInput({ readOnly: true });

      expect(
        pickInitialFocusElement({
          focusableElements: [token, parts.cancel, parts.submit],
          footer: parts.footer,
          isSubmitDestructive: false,
        }),
      ).toBe(token);

      expect(
        pickInitialFocusElement({
          focusableElements: [token],
          footer: null,
          isSubmitDestructive: false,
        }),
      ).toBe(token);
    });

    it("never sends the focus into the footer while a read-only field is in the body", () => {
      const parts: DialogParts = makeDialog();
      const starts: HTMLElement = makeInput({ readOnly: true });

      expect(
        pickInitialFocusElement({
          focusableElements: [starts, parts.cancel, parts.submit],
          footer: parts.footer,
          isSubmitDestructive: false,
        }),
      ).not.toBe(parts.submit);
    });
  });
});

describe("Modal portal layering and mobile touch target", () => {
  it("portals out of ancestor stacking contexts to document.body", () => {
    const { getByTestId } = render(
      <div
        data-testid="transformed-ancestor"
        style={{ transform: "translateZ(0)", overflow: "hidden" }}
      >
        <Modal title="Portaled Modal" onClose={getJestMockFunction()}>
          <div>Escaped content</div>
        </Modal>
      </div>,
    );

    const ancestor: HTMLElement = getByTestId("transformed-ancestor");
    const modal: HTMLElement = getByTestId("modal");

    expect(ancestor.contains(modal)).toBe(false);
    expect(document.body.contains(modal)).toBe(true);
    // The portal wrapper is a direct child of document.body.
    expect(getByTestId("modal-portal-root").parentElement).toBe(document.body);
  });

  it("stacks nested portaled modals by nesting depth even when mounted together", () => {
    const onParentClose: MockFunction = getJestMockFunction();
    const onChildClose: MockFunction = getJestMockFunction();

    const { getAllByTestId } = render(
      <Modal title="Parent Modal" onClose={onParentClose}>
        <div>
          <Modal title="Child Modal" onClose={onChildClose}>
            <div>Child content</div>
          </Modal>
        </div>
      </Modal>,
    );

    const modals: Array<HTMLElement> = getAllByTestId("modal");
    const depths: Array<string | null> = modals.map((el: HTMLElement) => {
      return el.getAttribute("data-modal-depth");
    });

    expect(depths.sort()).toEqual(["0", "1"]);

    // Escape closes only the deeper (child) modal even though both mounted together.
    fireEvent.keyDown(document, { key: "Escape" });
    expect(onChildClose).toHaveBeenCalledTimes(1);
    expect(onParentClose).not.toHaveBeenCalled();
  });

  it("portals into document.fullscreenElement and follows fullscreenchange", () => {
    const fullscreenHost: HTMLDivElement = document.createElement("div");
    fullscreenHost.setAttribute("data-testid", "fullscreen-host");
    document.body.appendChild(fullscreenHost);

    let currentFullscreen: Element | null = fullscreenHost;
    Object.defineProperty(document, "fullscreenElement", {
      configurable: true,
      get: (): Element | null => {
        return currentFullscreen;
      },
    });

    try {
      const { getByTestId } = render(
        <Modal title="Fullscreen Modal" onClose={getJestMockFunction()}>
          <div>Inside fullscreen</div>
        </Modal>,
      );

      expect(fullscreenHost.contains(getByTestId("modal"))).toBe(true);

      // Exiting fullscreen moves the portal seamlessly back to document.body.
      currentFullscreen = null;
      act(() => {
        document.dispatchEvent(new Event("fullscreenchange"));
      });

      const modalAfterExit: HTMLElement = getByTestId("modal");
      expect(fullscreenHost.contains(modalAfterExit)).toBe(false);
      expect(document.body.contains(modalAfterExit)).toBe(true);
    } finally {
      Object.defineProperty(document, "fullscreenElement", {
        configurable: true,
        get: (): Element | null => {
          return null;
        },
      });
      fullscreenHost.remove();
    }
  });

  it("wraps the portaled modal root when portalWrapperTestId or portalWrapperClassName is provided", () => {
    const { getByTestId } = render(
      <div data-testid="inline-parent">
        <Modal
          title="Wrapped Portaled Modal"
          portalWrapperTestId="custom-portal-wrapper"
          portalWrapperClassName="text-align-left"
          onClose={getJestMockFunction()}
        >
          <div>Wrapped modal body</div>
        </Modal>
      </div>,
    );

    const wrapper: HTMLElement = getByTestId("custom-portal-wrapper");
    const modal: HTMLElement = getByTestId("modal");

    expect(wrapper.parentElement).toBe(document.body);
    expect(wrapper).toHaveClass("text-align-left");
    expect(wrapper).toContainElement(modal);
    expect(wrapper).toHaveTextContent("Wrapped modal body");
    expect(getByTestId("inline-parent")).not.toContainElement(wrapper);
  });

  it("keeps a 44px coarse-pointer touch target on the header close button", () => {
    const { getByTestId } = render(
      <Modal title="Touch Modal" onClose={getJestMockFunction()}>
        <div>Modal content</div>
      </Modal>,
    );

    expect(getByTestId("close-button")).toHaveClass(
      "[@media(pointer:coarse)]:min-h-11",
      "[@media(pointer:coarse)]:min-w-11",
    );
  });
});
