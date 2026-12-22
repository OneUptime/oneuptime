import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isLoggedIn: jest.fn(),
    },
  };
});

jest.mock("react-markdown", () => {
  return {
    __esModule: true,
    default: (props: { components?: MockComponents }): React.ReactElement => {
      return mockRenderTree(props.components || {});
    },
    defaultUrlTransform: (url: string): string => {
      return url;
    },
  };
});

import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import { enablePrivateImageSessionRefresh } from "../../../UI/Components/Markdown.tsx/SessionAwareImage";
import SessionAwareVideo from "../../../UI/Components/Markdown.tsx/SessionAwareVideo";
import MarkdownViewer from "../../../UI/Components/Markdown.tsx/MarkdownViewer";
import UserUtil from "../../../UI/Utils/User";

type MockComponents = Record<string, React.ElementType>;
type TreeBuilder = (components: MockComponents) => React.ReactElement;

const mockTreeState: { build: TreeBuilder | null } = { build: null };

function mockRenderTree(components: MockComponents): React.ReactElement {
  if (!mockTreeState.build) {
    return <div />;
  }
  return mockTreeState.build(components);
}

const PRIVATE_SRC: string =
  "https://oneuptime.example/api/file/image/access-token/6a1f1c1e-vid";
const PUBLIC_SRC: string = "https://cdn.example.com/walkthrough.mp4";
const NOW: number = 1767225600000;

type RefreshMock = Mock<() => Promise<boolean>>;
type BooleanMock = Mock<() => boolean>;

const flushPromises: () => Promise<void> = async (): Promise<void> => {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 0);
  });
};

describe("SessionAwareVideo", () => {
  let refreshSession: RefreshMock;
  let isSignedIn: BooleanMock;
  let dateNowSpy: SpyInstance<typeof Date.now>;

  beforeEach(() => {
    jest.clearAllMocks();
    refreshSession = jest.fn<() => Promise<boolean>>().mockResolvedValue(true);
    isSignedIn = jest.fn<() => boolean>().mockReturnValue(true);
    dateNowSpy = jest.spyOn(Date, "now").mockReturnValue(NOW);
  });

  afterEach(() => {
    cleanup();
    mockTreeState.build = null;
    enablePrivateImageSessionRefresh(null);
    dateNowSpy.mockRestore();
  });

  it("renders a video player card with controls, caption, open link, and copy metadata", () => {
    const { container } = render(
      <SessionAwareVideo
        src={PRIVATE_SRC}
        canonicalUrl={`${PRIVATE_SRC}#video`}
        alt="Incident walkthrough"
        width={480}
        refreshSession={refreshSession}
        isSignedIn={isSignedIn}
      />,
    );

    const figure: HTMLElement = screen.getByRole("figure", {
      name: "Incident walkthrough",
    });
    expect(figure).toHaveAttribute("data-markdown-video", "true");
    expect(figure).toHaveAttribute("data-markdown-src", `${PRIVATE_SRC}#video`);
    expect(figure).toHaveAttribute("data-markdown-alt", "Incident walkthrough");
    expect(figure).toHaveAttribute("data-markdown-width", "480");
    expect(figure).toHaveStyle({ width: "480px", maxWidth: "100%" });

    const video: HTMLVideoElement = container.querySelector(
      "video",
    ) as HTMLVideoElement;
    expect(video).not.toBeNull();
    expect(video).toHaveAttribute("src", PRIVATE_SRC);
    expect(video).toHaveAttribute("controls");
    expect(video).toHaveAttribute("preload", "metadata");

    const openLink: HTMLElement = screen.getByRole("link", {
      name: "Open video",
    });
    expect(openLink).toHaveAttribute("href", PRIVATE_SRC);
    expect(openLink).toHaveAttribute("target", "_blank");
    expect(openLink).toHaveAttribute("rel", "noopener noreferrer");

    const footer: HTMLElement | null = container.querySelector(
      "[data-markdown-ignore='true']",
    );
    expect(footer).not.toBeNull();
    expect(footer).toHaveClass("select-none");
  });

  it("hides the external link when showLinksAsText is enabled", () => {
    render(
      <SessionAwareVideo src={PUBLIC_SRC} alt="Demo" showLinksAsText={true} />,
    );

    expect(screen.queryByRole("link", { name: "Open video" })).toBeNull();
    expect(screen.getByText("Demo")).toBeInTheDocument();
  });

  it("refreshes the session once via app registration and reloads with a cache-buster", async () => {
    (UserUtil.isLoggedIn as unknown as BooleanMock).mockReturnValue(true);
    const appRefresh: RefreshMock = jest
      .fn<() => Promise<boolean>>()
      .mockResolvedValue(true);
    enablePrivateImageSessionRefresh(appRefresh);

    const { container } = render(
      <SessionAwareVideo
        src={PRIVATE_SRC}
        canonicalUrl={`${PRIVATE_SRC}#video`}
        alt="Repro clip"
      />,
    );

    const video: HTMLVideoElement = container.querySelector(
      "video",
    ) as HTMLVideoElement;
    fireEvent.error(video);

    await waitFor(() => {
      expect(container.querySelector("video")).toHaveAttribute(
        "src",
        `${PRIVATE_SRC}?sessionRetry=${NOW}`,
      );
    });

    expect(appRefresh).toHaveBeenCalledTimes(1);
    expect(screen.queryByText("Unable to play video.")).toBeNull();

    // A second failure after retry shows the graceful fallback card.
    fireEvent.error(container.querySelector("video") as HTMLVideoElement);
    await flushPromises();

    expect(appRefresh).toHaveBeenCalledTimes(1);
    expect(screen.getByText("Unable to play video.")).toBeInTheDocument();
    expect(container.querySelector("video")).toBeNull();
  });

  it("shows the fallback state immediately for non-private broken videos without refreshing", async () => {
    const { container } = render(
      <SessionAwareVideo
        src={PUBLIC_SRC}
        alt="Broken clip"
        refreshSession={refreshSession}
        isSignedIn={isSignedIn}
      />,
    );

    fireEvent.error(container.querySelector("video") as HTMLVideoElement);
    await flushPromises();

    expect(refreshSession).not.toHaveBeenCalled();
    expect(screen.getByText("Unable to play video.")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Open video" })).toHaveAttribute(
      "href",
      PUBLIC_SRC,
    );
  });

  it("never exposes unsafe javascript: URLs in the Open video link", () => {
    render(<SessionAwareVideo src="javascript:alert(1)" alt="Unsafe" />);

    expect(screen.queryByRole("link", { name: "Open video" })).toBeNull();
  });

  describe("MarkdownViewer video integration", () => {
    it("renders uploaded #video and direct .mp4 Markdown nodes as SessionAwareVideo", () => {
      mockTreeState.build = (
        components: MockComponents,
      ): React.ReactElement => {
        const Img: React.ElementType = components["img"] as React.ElementType;
        const P: React.ElementType = components["p"] as React.ElementType;
        return (
          <>
            <P>
              <Img
                src={`${PRIVATE_SRC}#video&width=420`}
                alt="Deploy recording"
              />
            </P>
            <P>
              <Img src={PUBLIC_SRC} alt="External mp4" />
            </P>
          </>
        );
      };

      const { container } = render(<MarkdownViewer text="(stand-in)" />);

      const videos: NodeListOf<HTMLVideoElement> =
        container.querySelectorAll("video");
      expect(videos).toHaveLength(2);
      expect(videos[0]).toHaveAttribute("src", PRIVATE_SRC);
      expect(videos[1]).toHaveAttribute("src", PUBLIC_SRC);

      const firstFigure: HTMLElement = screen.getByRole("figure", {
        name: "Deploy recording",
      });
      expect(firstFigure).toHaveAttribute("data-markdown-width", "420");
      expect(firstFigure).toHaveAttribute(
        "data-markdown-src",
        `${PRIVATE_SRC}#video`,
      );
    });

    it("never renders a <video> element in safeMode", () => {
      mockTreeState.build = (
        components: MockComponents,
      ): React.ReactElement => {
        const Img: React.ElementType = components["img"] as React.ElementType;
        return (
          <>
            <Img src={`${PRIVATE_SRC}#video`} alt="Repro clip" />
            <Img src={PUBLIC_SRC} alt="" />
          </>
        );
      };

      const { container } = render(
        <MarkdownViewer text="(stand-in)" safeMode={true} />,
      );

      expect(container.querySelector("video")).toBeNull();
      expect(screen.getByText("[video: Repro clip]")).toBeInTheDocument();
      expect(screen.getByText("[video]")).toBeInTheDocument();
    });
  });
});
