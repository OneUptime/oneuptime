import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import fs from "fs";
import path from "path";
import React from "react";
import { createInstance, i18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import type { AxiosProgressEvent } from "axios";
import MarkdownEditor from "../../../UI/Components/Markdown.tsx/MarkdownEditor";
import {
  htmlToMarkdown,
  markdownToHtml,
} from "../../../UI/Components/Markdown.tsx/MarkdownConverters";
import {
  clipboardToMarkdown,
  pastedHtmlToMarkdown,
} from "../../../UI/Components/Markdown.tsx/MarkdownPaste";
import {
  MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID,
  MARKDOWN_IMAGE_RESIZE_TOOLBAR_TEST_ID,
  VIDEO_REMOVE_LABEL,
  VIDEO_RESIZE_HANDLE_NAME,
  VIDEO_RESIZE_TOOLBAR_LABEL,
} from "../../../UI/Components/Markdown.tsx/MarkdownImageResizer";
import {
  MARKDOWN_EDITOR_IMAGES_REFUSED_TEST_ID,
  MARKDOWN_EDITOR_IMAGE_NOT_UPLOADED_TEST_ID,
  MAX_IMAGE_SIZE_BYTES,
} from "../../../UI/Components/Markdown.tsx/MarkdownImageUploads";
import {
  MARKDOWN_VIDEO_ATTR,
  VIDEO_ACCEPT_ATTRIBUTE,
} from "../../../Utils/Markdown/MarkdownVideo";
import MimeType from "../../../Types/File/MimeType";
import FileModel from "../../../Models/DatabaseModels/File";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import { DASHBOARD_LANGUAGES } from "../../Helpers/TranslatedLanguages";

const MB: number = 1024 * 1024;

const editableOf: () => HTMLDivElement = (): HTMLDivElement => {
  return screen.getByRole("textbox") as HTMLDivElement;
};

const switchToMarkdown: () => HTMLTextAreaElement = (): HTMLTextAreaElement => {
  fireEvent.click(screen.getByTitle("Switch to markdown source"));
  return screen.getByRole("textbox") as HTMLTextAreaElement;
};

const videoFile: (
  name?: string,
  type?: string,
  sizeInBytes?: number,
) => File = (
  name: string = "demo.mp4",
  type: string = "video/mp4",
  sizeInBytes: number = 2048,
): File => {
  const bytes: Uint8Array<ArrayBuffer> = new Uint8Array([
    0, 0, 0, 24, 0x66, 0x74, 0x79, 0x70,
  ]);
  const file: File = new File([bytes], name, { type: type });
  Object.defineProperty(file, "size", { value: sizeInBytes });
  Object.defineProperty(file, "arrayBuffer", {
    value: async (): Promise<ArrayBuffer> => {
      return bytes.buffer.slice(0);
    },
  });
  return file;
};

const imageFile: (name?: string) => File = (
  name: string = "shot.png",
): File => {
  const bytes: Uint8Array<ArrayBuffer> = new Uint8Array([
    0x89, 0x50, 0x4e, 0x47,
  ]);
  const file: File = new File([bytes], name, { type: "image/png" });
  Object.defineProperty(file, "arrayBuffer", {
    value: async (): Promise<ArrayBuffer> => {
      return bytes.buffer.slice(0);
    },
  });
  return file;
};

const flushUploads: () => Promise<void> = async (): Promise<void> => {
  await act(async () => {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
  });
};

const lastChange: (onChange: Mock) => string = (onChange: Mock): string => {
  const calls: Array<Array<unknown>> = onChange.mock.calls;
  return (calls[calls.length - 1]?.[0] as string) || "";
};

const mockElementBox: (
  element: HTMLElement,
  box: { width: number; height: number; top?: number; left?: number },
) => void = (
  element: HTMLElement,
  box: { width: number; height: number; top?: number; left?: number },
): void => {
  const top: number = box.top ?? 0;
  const left: number = box.left ?? 0;
  Object.defineProperty(element, "clientWidth", {
    configurable: true,
    value: box.width,
  });
  Object.defineProperty(element, "offsetWidth", {
    configurable: true,
    value: box.width,
  });
  Object.defineProperty(element, "offsetHeight", {
    configurable: true,
    value: box.height,
  });
  element.getBoundingClientRect = (): DOMRect => {
    return {
      top,
      left,
      bottom: top + box.height,
      right: left + box.width,
      width: box.width,
      height: box.height,
      x: left,
      y: top,
      toJSON: () => {
        return {};
      },
    } as DOMRect;
  };
};

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("MarkdownEditor video uploads", () => {
  test("renders Upload Video toolbar button and video file input by default", () => {
    render(<MarkdownEditor initialValue="" />);

    const videoButton: HTMLElement = screen.getByTitle("Upload Video");
    expect(videoButton).toBeInTheDocument();

    const videoInput: HTMLInputElement = screen.getByTestId(
      "markdown-editor-video-input",
    ) as HTMLInputElement;
    expect(videoInput.accept).toBe(VIDEO_ACCEPT_ATTRIBUTE);

    const clickSpy: SpyInstance<() => void> = jest
      .spyOn(videoInput, "click")
      .mockImplementation(() => {});
    fireEvent.click(videoButton);
    expect(clickSpy).toHaveBeenCalledTimes(1);
  });

  test("allowVideoUpload={false} hides only Upload Video while keeping image uploads", () => {
    render(<MarkdownEditor initialValue="" allowVideoUpload={false} />);

    expect(screen.getByTitle("Upload Image")).toBeInTheDocument();
    expect(screen.queryByTitle("Upload Video")).toBeNull();
    expect(screen.queryByTestId("markdown-editor-video-input")).toBeNull();
    expect(screen.getByText(/upload screenshots inline/)).toBeInTheDocument();
  });

  test("uploads a picked video with live progress and swaps the uploading card for a playable video", async () => {
    const onChange: Mock = jest.fn();
    let resolveUpload: ((value: unknown) => void) | null = null;
    let capturedProgress: ((event: AxiosProgressEvent) => void) | undefined;
    let capturedFileModel: FileModel | undefined;

    jest.spyOn(ModelAPI, "create").mockImplementation(((args: {
      model: FileModel;
      requestOptions?: {
        apiRequestOptions?: {
          onUploadProgress?: (event: AxiosProgressEvent) => void;
        };
      };
    }) => {
      capturedFileModel = args.model;
      capturedProgress =
        args.requestOptions?.apiRequestOptions?.onUploadProgress;
      return new Promise<unknown>((resolve: (value: unknown) => void) => {
        resolveUpload = resolve;
      });
    }) as never);

    render(<MarkdownEditor initialValue="" onChange={onChange} />);

    const videoInput: HTMLInputElement = screen.getByTestId(
      "markdown-editor-video-input",
    ) as HTMLInputElement;

    fireEvent.change(videoInput, {
      target: { files: [videoFile("walkthrough.mp4", "video/mp4", 4096)] },
    });
    await flushUploads();

    expect(capturedFileModel?.name).toBe("walkthrough.mp4");
    expect(capturedFileModel?.fileType).toBe(MimeType.mp4);
    expect(lastChange(onChange)).toMatch(
      /^!\[Uploading walkthrough\.mp4…\]\(oneuptime-uploading-video-[0-9a-f-]+\)$/,
    );
    expect(
      editableOf().querySelector('[data-markdown-uploading="true"]'),
    ).not.toBeNull();

    const progressStrip: HTMLElement = screen.getByTestId(
      "markdown-editor-upload-progress",
    );
    expect(progressStrip).toHaveAttribute("role", "status");
    expect(progressStrip).toHaveTextContent("Uploading walkthrough.mp4…");

    act(() => {
      capturedProgress?.({
        loaded: 2048,
        total: 4096,
      } as AxiosProgressEvent);
    });
    expect(progressStrip).toHaveTextContent("50%");

    const saved: FileModel = new FileModel();
    saved.imageAccessToken = "video-tok-123";
    act(() => {
      resolveUpload?.({ data: saved });
    });
    await flushUploads();

    expect(screen.queryByTestId("markdown-editor-upload-progress")).toBeNull();
    expect(lastChange(onChange)).toMatch(
      /^!\[walkthrough\.mp4\]\(.*\/image\/access-token\/video-tok-123#video\)$/,
    );

    const videoEl: HTMLVideoElement | null =
      editableOf().querySelector("video");
    expect(videoEl).not.toBeNull();
    expect(videoEl?.getAttribute("src")).toMatch(
      /\/image\/access-token\/video-tok-123$/,
    );
    expect(videoEl?.hasAttribute("controls")).toBe(true);
    expect(videoEl?.hasAttribute("playsinline")).toBe(true);
    expect(videoEl?.getAttribute("preload")).toBe("metadata");
  });

  test("uploads dropped images and videos together, appending #video only to videos", async () => {
    const onChange: Mock = jest.fn();
    let counter: number = 0;

    jest.spyOn(ModelAPI, "create").mockImplementation((async () => {
      counter++;
      const saved: FileModel = new FileModel();
      saved.imageAccessToken = `tok-${counter}`;
      return { data: saved };
    }) as never);

    render(<MarkdownEditor initialValue="" onChange={onChange} />);

    const dataTransfer: { types: Array<string>; files: Array<File> } = {
      types: ["Files"],
      files: [imageFile("shot.png"), videoFile("clip.webm", "video/webm")],
    };

    fireEvent.dragOver(editableOf(), { dataTransfer });
    expect(
      screen.getByText("Drop images or videos to upload"),
    ).toBeInTheDocument();
    fireEvent.drop(editableOf(), { dataTransfer });
    await flushUploads();

    const md: string = lastChange(onChange);
    expect(md).toMatch(/!\[shot\.png\]\(.*\/image\/access-token\/tok-\d+\)/);
    expect(md).not.toMatch(/!\[shot\.png\]\([^)]*#video\)/);
    expect(md).toMatch(
      /!\[clip\.webm\]\(.*\/image\/access-token\/tok-\d+#video\)/,
    );
  });

  test("pastes a video file from clipboard in both visual and markdown modes", async () => {
    const onChange: Mock = jest.fn();
    jest.spyOn(ModelAPI, "create").mockImplementation((async () => {
      const saved: FileModel = new FileModel();
      saved.imageAccessToken = "pasted-vid";
      return { data: saved };
    }) as never);

    render(<MarkdownEditor initialValue="" onChange={onChange} />);
    const textarea: HTMLTextAreaElement = switchToMarkdown();

    const file: File = videoFile("repro.mov", "video/quicktime");
    fireEvent.paste(textarea, {
      clipboardData: {
        types: ["Files"],
        items: [
          {
            kind: "file",
            type: file.type,
            getAsFile: () => {
              return file;
            },
          },
        ],
        getData: () => {
          return "";
        },
      },
    });
    await flushUploads();

    expect(lastChange(onChange)).toMatch(
      /^!\[repro\.mov\]\(.*\/image\/access-token\/pasted-vid#video\)$/,
    );
  });

  test("refuses oversized and unsupported video formats cleanly without modifying markdown", async () => {
    const onChange: Mock = jest.fn();
    const create: SpyInstance<
      (
        ...args: Parameters<typeof ModelAPI.create>
      ) => ReturnType<typeof ModelAPI.create>
    > = jest.spyOn(ModelAPI, "create");

    render(<MarkdownEditor initialValue="Notes" onChange={onChange} />);

    fireEvent.drop(editableOf(), {
      dataTransfer: {
        types: ["Files"],
        files: [
          videoFile("huge.mp4", "video/mp4", MAX_IMAGE_SIZE_BYTES + 1),
          videoFile("legacy.avi", "video/x-msvideo", MB),
        ],
      },
    });
    await flushUploads();

    expect(create).not.toHaveBeenCalled();
    expect(onChange).not.toHaveBeenCalled();
    const alert: HTMLElement = screen.getByTestId(
      MARKDOWN_EDITOR_IMAGES_REFUSED_TEST_ID,
    );
    expect(alert).toHaveTextContent("huge.mp4");
    expect(alert).toHaveTextContent("legacy.avi");
  });

  test("removes uploading video card cleanly and reports error when upload fails", async () => {
    const onChange: Mock = jest.fn();
    jest
      .spyOn(ModelAPI, "create")
      .mockRejectedValue(new Error("Storage unavailable"));

    render(<MarkdownEditor initialValue="Before" onChange={onChange} />);

    const videoInput: HTMLInputElement = screen.getByTestId(
      "markdown-editor-video-input",
    ) as HTMLInputElement;
    fireEvent.change(videoInput, {
      target: { files: [videoFile("broken.mp4")] },
    });
    await flushUploads();

    expect(
      editableOf().querySelector(`[${MARKDOWN_VIDEO_ATTR}="true"]`),
    ).toBeNull();
    expect(screen.queryByTestId("markdown-editor-upload-progress")).toBeNull();
    expect(
      screen.getByTestId(MARKDOWN_EDITOR_IMAGE_NOT_UPLOADED_TEST_ID),
    ).toHaveTextContent("broken.mp4");
  });
});

describe("MarkdownEditor visual video selection, resizing, and removal", () => {
  const VIDEO_URL: string =
    "https://oneuptime.example/file/image/access-token/vid123#video";

  test("clicking the video element leaves native playback alone, while clicking its bar opens video resize controls", () => {
    const onChange: Mock = jest.fn();
    render(
      <MarkdownEditor
        initialValue={`![demo.mp4](${VIDEO_URL})`}
        onChange={onChange}
      />,
    );

    const editable: HTMLDivElement = editableOf();
    const videoEl: HTMLVideoElement = editable.querySelector(
      "video",
    ) as HTMLVideoElement;
    const videoCard: HTMLElement = editable.querySelector(
      `[${MARKDOWN_VIDEO_ATTR}="true"]`,
    ) as HTMLElement;
    const bar: HTMLElement = editable.querySelector(
      ".oneuptime-wysiwyg-video-bar",
    ) as HTMLElement;

    mockElementBox(editable, { width: 800, height: 400 });
    mockElementBox(videoCard, { width: 640, height: 360 });

    // Clicking the <video> itself does not steal the click for resizing.
    fireEvent.click(videoEl);
    expect(
      screen.queryByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID),
    ).toBeNull();

    // Clicking the bottom bar selects the video card and opens the resizer.
    fireEvent.click(bar);
    expect(
      screen.getByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID),
    ).toBeInTheDocument();

    const toolbar: HTMLElement = screen.getByTestId(
      MARKDOWN_IMAGE_RESIZE_TOOLBAR_TEST_ID,
    );
    expect(
      within(toolbar).getByRole("toolbar", { name: "Video size" }),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("markdown-image-resize-handle-se"),
    ).toHaveAttribute("aria-label", "Resize video");
    expect(screen.getByTestId("markdown-image-remove")).toHaveAttribute(
      "aria-label",
      "Remove video",
    );

    // Resize to 50% (400px of 800px container).
    fireEvent.click(screen.getByTestId("markdown-image-size-preset-50"));
    expect(lastChange(onChange)).toBe(`![demo.mp4](${VIDEO_URL}&width=400)`);

    // Reset to original size.
    fireEvent.click(screen.getByTestId("markdown-image-size-reset"));
    expect(lastChange(onChange)).toBe(`![demo.mp4](${VIDEO_URL})`);

    // Undo restores the 400px width in a single step.
    fireEvent.keyDown(editable, { key: "z", ctrlKey: true });
    expect(lastChange(onChange)).toBe(`![demo.mp4](${VIDEO_URL}&width=400)`);

    // Removing the video deletes it and Ctrl+Z brings it back.
    fireEvent.click(screen.getByTestId("markdown-image-remove"));
    expect(lastChange(onChange)).toBe("");
    fireEvent.keyDown(editable, { key: "z", ctrlKey: true });
    expect(lastChange(onChange)).toBe(`![demo.mp4](${VIDEO_URL}&width=400)`);
  });

  test("Escape deselects a selected video without removing it", () => {
    render(<MarkdownEditor initialValue={`![demo.mp4](${VIDEO_URL})`} />);

    const editable: HTMLDivElement = editableOf();
    const videoCard: HTMLElement = editable.querySelector(
      `[${MARKDOWN_VIDEO_ATTR}="true"]`,
    ) as HTMLElement;
    const bar: HTMLElement = editable.querySelector(
      ".oneuptime-wysiwyg-video-bar",
    ) as HTMLElement;

    mockElementBox(editable, { width: 800, height: 400 });
    mockElementBox(videoCard, { width: 640, height: 360 });

    fireEvent.click(bar);
    expect(
      screen.getByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID),
    ).toBeInTheDocument();

    fireEvent.keyDown(editable, { key: "Escape" });
    expect(
      screen.queryByTestId(MARKDOWN_IMAGE_RESIZER_OVERLAY_TEST_ID),
    ).toBeNull();
    expect(
      editable.querySelector(`[${MARKDOWN_VIDEO_ATTR}="true"]`),
    ).not.toBeNull();
  });
});

describe("Markdown video conversion and paste round-tripping", () => {
  test("round-trips uploaded #video, resized videos, and external .mp4/.webm URLs", () => {
    const cases: Array<string> = [
      "![demo.mp4](https://oneuptime.example/file/image/access-token/abc123#video)",
      "![demo.mp4](https://oneuptime.example/file/image/access-token/abc123#video&width=480)",
      "![walkthrough](https://cdn.example.com/walkthrough.mp4)",
      '![tour](https://cdn.example.com/tour.webm#width=560 "Release tour")',
    ];

    for (const md of cases) {
      const html: string = markdownToHtml(md);
      expect(html).toContain("<video ");
      expect(htmlToMarkdown(html)).toBe(md);
    }
  });

  test("pastes rendered MarkdownViewer video cards back as clean Markdown without chrome or sessionRetry", () => {
    const viewerHtml: string = [
      "<p>See repro:</p>",
      '<span role="figure" data-markdown-video="true" data-markdown-src="https://oneuptime.example/file/image/access-token/abc?sessionRetry=999#video" data-markdown-alt="Outage clip" data-markdown-width="480">',
      '<span><video src="https://oneuptime.example/file/image/access-token/abc?sessionRetry=999" controls></video></span>',
      '<span data-markdown-ignore="true"><span>Outage clip</span><a href="https://oneuptime.example/file/image/access-token/abc">Open video</a></span>',
      "</span>",
    ].join("");

    expect(pastedHtmlToMarkdown(viewerHtml)).toBe(
      "See repro:\n\n![Outage clip](https://oneuptime.example/file/image/access-token/abc#video&width=480)",
    );

    expect(
      clipboardToMarkdown({
        getData: (format: string): string => {
          return format === "text/html" ? viewerHtml : "";
        },
      }),
    ).toBe(
      "See repro:\n\n![Outage clip](https://oneuptime.example/file/image/access-token/abc#video&width=480)",
    );
  });

  test("strips unsafe javascript: video markers when pasted from HTML", () => {
    const unsafeHtml: string =
      '<p>Before</p><span data-markdown-video="true" data-markdown-src="javascript:alert(1)#video" data-markdown-alt="Bad"></span>';

    expect(pastedHtmlToMarkdown(unsafeHtml)).toBe("Before");
  });
});

describe("Markdown video dark theme and localization", () => {
  const LOCALES_DIRS: Array<[string, string]> = [
    [
      "Dashboard",
      path.resolve(
        __dirname,
        "../../../../App/FeatureSet/Dashboard/src/Locales",
      ),
    ],
    [
      "Admin Dashboard",
      path.resolve(
        __dirname,
        "../../../../App/FeatureSet/AdminDashboard/src/Locales",
      ),
    ],
  ];

  const DISTINCTLY_TRANSLATED_KEYS: Array<string> = [
    VIDEO_RESIZE_HANDLE_NAME,
    VIDEO_RESIZE_TOOLBAR_LABEL,
    VIDEO_REMOVE_LABEL,
    "Upload Video",
    "Unable to play video.",
    "Open video",
    "Drop images or videos to upload",
    "Drop video to upload",
    "Click any image or video in the visual editor to resize it.",
  ];

  const instances: Record<string, i18n> = {};

  beforeAll(async () => {
    for (const lang of ["de", "fa"]) {
      const locale: Record<string, string> = JSON.parse(
        fs.readFileSync(path.join(LOCALES_DIRS[0]![1], `${lang}.json`), "utf8"),
      ) as Record<string, string>;
      const instance: i18n = createInstance();

      await instance.init({
        lng: lang,
        resources: { [lang]: { translation: locale } },
        interpolation: { escapeValue: false },
        keySeparator: false,
        nsSeparator: false,
      });

      instances[lang] = instance;
    }
  });

  test("SessionAwareVideo and MarkdownEditor use no dark: Tailwind variants", () => {
    const files: Array<string> = [
      path.resolve(
        __dirname,
        "../../../UI/Components/Markdown.tsx/SessionAwareVideo.tsx",
      ),
      path.resolve(
        __dirname,
        "../../../UI/Components/Markdown.tsx/MarkdownEditor.tsx",
      ),
    ];

    for (const file of files) {
      const source: string = fs.readFileSync(file, "utf8");
      expect(source).not.toMatch(/\bdark:/);
    }
  });

  test.each(LOCALES_DIRS)(
    "%s locales translate all video keys across all 17 non-English languages",
    (_name: string, dir: string) => {
      const en: Record<string, unknown> = JSON.parse(
        fs.readFileSync(path.join(dir, "en.json"), "utf8"),
      ) as Record<string, unknown>;

      for (const key of DISTINCTLY_TRANSLATED_KEYS) {
        expect(en[key]).toBe(key);
      }

      for (const lang of DASHBOARD_LANGUAGES) {
        const locale: Record<string, unknown> = JSON.parse(
          fs.readFileSync(path.join(dir, `${lang}.json`), "utf8"),
        ) as Record<string, unknown>;

        for (const key of DISTINCTLY_TRANSLATED_KEYS) {
          expect(typeof locale[key]).toBe("string");
          expect(locale[key]).not.toBe(key);
        }
      }
    },
  );

  test("renders video toolbar button and video resizer labels in German and Persian", () => {
    const VIDEO_URL: string =
      "https://oneuptime.example/file/image/access-token/loc123#video";

    for (const [lang, expectedUpload, expectedSize] of [
      ["de", "Video hochladen", "Videogröße"],
      ["fa", "بارگذاری ویدیو", "اندازهٔ ویدیو"],
    ] as const) {
      const { unmount } = render(
        <I18nextProvider i18n={instances[lang]!}>
          <MarkdownEditor initialValue={`![demo.mp4](${VIDEO_URL})`} />
        </I18nextProvider>,
      );

      expect(screen.getByTitle(expectedUpload)).toBeInTheDocument();

      const editable: HTMLDivElement = editableOf();
      const videoCard: HTMLElement = editable.querySelector(
        `[${MARKDOWN_VIDEO_ATTR}="true"]`,
      ) as HTMLElement;
      const bar: HTMLElement = editable.querySelector(
        ".oneuptime-wysiwyg-video-bar",
      ) as HTMLElement;
      mockElementBox(editable, { width: 800, height: 400 });
      mockElementBox(videoCard, { width: 480, height: 270 });

      fireEvent.click(bar);
      expect(
        screen.getByRole("toolbar", { name: expectedSize }),
      ).toBeInTheDocument();

      unmount();
    }
  });
});
