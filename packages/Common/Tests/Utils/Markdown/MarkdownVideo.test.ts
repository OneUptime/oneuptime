import { describe, expect, test } from "@jest/globals";
import MimeType from "../../../Types/File/MimeType";
import {
  readImageTokens,
  readMarkdownImageReferences,
} from "../../../Types/File/MarkdownFiles";
import { withMarkdownImageSize } from "../../../Utils/Markdown/MarkdownImageSize";
import {
  MARKDOWN_UPLOADING_VIDEO_URL_PREFIX,
  hasVideoFileExtension,
  isMarkdownVideoUrl,
  isSupportedVideoFile,
  isUploadingMediaPlaceholderUrl,
  isUploadingVideoPlaceholderUrl,
  parseMarkdownVideoUrl,
  resolveVideoMimeType,
  withMarkdownVideoFragment,
} from "../../../Utils/Markdown/MarkdownVideo";

describe("MarkdownVideo", () => {
  describe("hasVideoFileExtension", () => {
    test("recognises supported browser-playable video extensions regardless of case, query, or hash", () => {
      for (const url of [
        "https://cdn.example.com/demo.mp4",
        "https://cdn.example.com/DEMO.MP4",
        "https://cdn.example.com/clip.webm?token=abc&v=2",
        "https://cdn.example.com/recording.mov#t=10,20",
        "https://cdn.example.com/stream.ogv?dl=1#width=480",
        "https://cdn.example.com/movie.m4v",
        "/assets/walkthrough.mp4",
      ]) {
        expect(hasVideoFileExtension(url)).toBe(true);
      }
    });

    test("returns false for images, non-video files, missing extensions, and empty values", () => {
      for (const url of [
        "https://cdn.example.com/photo.png",
        "https://cdn.example.com/animation.gif",
        "https://cdn.example.com/file/image/access-token/deadbeef",
        "https://cdn.example.com/mp4",
        "https://cdn.example.com/.mp4",
        "https://cdn.example.com/video.mp4/image.png",
        "https://cdn.example.com/file.avi",
        "",
        null,
        undefined,
      ]) {
        expect(hasVideoFileExtension(url)).toBe(false);
      }
    });
  });

  describe("parseMarkdownVideoUrl", () => {
    test("parses uploaded video URLs carrying #video and strips #video from playback src", () => {
      const url: string =
        "https://app.example/file/image/access-token/abcdef123456#video";

      expect(parseMarkdownVideoUrl(url)).toEqual({
        isVideo: true,
        src: "https://app.example/file/image/access-token/abcdef123456",
        canonicalUrl:
          "https://app.example/file/image/access-token/abcdef123456#video",
        width: null,
        hasVideoFragment: true,
      });
    });

    test("composes #video with #width in either order while preserving other fragments", () => {
      expect(
        parseMarkdownVideoUrl(
          "https://app.example/file/image/access-token/abc#video&width=520",
        ),
      ).toEqual({
        isVideo: true,
        src: "https://app.example/file/image/access-token/abc",
        canonicalUrl:
          "https://app.example/file/image/access-token/abc#video",
        width: 520,
        hasVideoFragment: true,
      });

      expect(
        parseMarkdownVideoUrl(
          "https://app.example/file/image/access-token/abc#width=480&video&t=12",
        ),
      ).toEqual({
        isVideo: true,
        src: "https://app.example/file/image/access-token/abc#t=12",
        canonicalUrl:
          "https://app.example/file/image/access-token/abc#video&t=12",
        width: 480,
        hasVideoFragment: true,
      });
    });

    test("recognises external video URLs by extension without needing #video", () => {
      expect(
        parseMarkdownVideoUrl(
          "https://cdn.example.com/walkthrough.webm?sig=1#width=640&t=5",
        ),
      ).toEqual({
        isVideo: true,
        src: "https://cdn.example.com/walkthrough.webm?sig=1#t=5",
        canonicalUrl: "https://cdn.example.com/walkthrough.webm?sig=1#t=5",
        width: 640,
        hasVideoFragment: false,
      });
    });

    test("recognises uploading video placeholders", () => {
      const placeholder: string = `${MARKDOWN_UPLOADING_VIDEO_URL_PREFIX}123-0`;

      expect(isUploadingVideoPlaceholderUrl(placeholder)).toBe(true);
      expect(isUploadingMediaPlaceholderUrl(placeholder)).toBe(true);
      expect(parseMarkdownVideoUrl(placeholder)).toEqual({
        isVideo: true,
        src: placeholder,
        canonicalUrl: placeholder,
        width: null,
        hasVideoFragment: false,
      });
      expect(isUploadingVideoPlaceholderUrl("oneuptime-uploading-123-0")).toBe(
        false,
      );
      expect(isUploadingMediaPlaceholderUrl("oneuptime-uploading-123-0")).toBe(
        true,
      );
    });

    test("leaves ordinary images and empty inputs as non-videos", () => {
      expect(
        parseMarkdownVideoUrl("https://cdn.example.com/chart.png#width=300"),
      ).toEqual({
        isVideo: false,
        src: "https://cdn.example.com/chart.png",
        canonicalUrl: "https://cdn.example.com/chart.png",
        width: 300,
        hasVideoFragment: false,
      });

      expect(isMarkdownVideoUrl("")).toBe(false);
      expect(isMarkdownVideoUrl(null)).toBe(false);
      expect(isMarkdownVideoUrl(undefined)).toBe(false);
    });
  });

  describe("withMarkdownVideoFragment", () => {
    test("appends #video without duplicating it and composes cleanly with width sizing", () => {
      const base: string =
        "https://app.example/file/image/access-token/deadbeef";
      const videoUrl: string = withMarkdownVideoFragment(base);

      expect(videoUrl).toBe(`${base}#video`);
      expect(withMarkdownVideoFragment(videoUrl)).toBe(`${base}#video`);

      const resized: string = withMarkdownImageSize(videoUrl, 440);
      expect(resized).toBe(`${base}#video&width=440`);
      expect(withMarkdownVideoFragment(resized)).toBe(resized);

      const reset: string = withMarkdownImageSize(resized, null);
      expect(reset).toBe(`${base}#video`);
    });

    test("preserves existing non-video fragments", () => {
      expect(
        withMarkdownVideoFragment("https://cdn.example.com/clip#t=15"),
      ).toBe("https://cdn.example.com/clip#t=15&video");
      expect(withMarkdownVideoFragment("https://cdn.example.com/clip#")).toBe(
        "https://cdn.example.com/clip#video",
      );
      expect(withMarkdownVideoFragment("")).toBe("");
    });
  });

  describe("resolveVideoMimeType and isSupportedVideoFile", () => {
    test("resolves standard MIME types, strips codec parameters, and maps video/x-m4v to mp4", () => {
      expect(resolveVideoMimeType({ type: "video/mp4" })).toBe(MimeType.mp4);
      expect(
        resolveVideoMimeType({ type: "video/webm; codecs=vp9,opus" }),
      ).toBe(MimeType.webm);
      expect(resolveVideoMimeType({ type: "video/quicktime" })).toBe(
        MimeType.mov,
      );
      expect(resolveVideoMimeType({ type: "video/ogg; codecs=theora" })).toBe(
        MimeType.ogv,
      );
      expect(resolveVideoMimeType({ type: "video/x-m4v" })).toBe(MimeType.mp4);
    });

    test("falls back to extension when browser supplies empty or octet-stream type", () => {
      expect(resolveVideoMimeType({ type: "", name: "Screen Recording.MOV" })).toBe(
        MimeType.mov,
      );
      expect(
        resolveVideoMimeType({
          type: "application/octet-stream",
          name: "demo.m4v",
        }),
      ).toBe(MimeType.mp4);
      expect(resolveVideoMimeType({ type: "", name: "clip.webm" })).toBe(
        MimeType.webm,
      );
    });

    test("rejects non-video and unplayable video MIME types even with .mp4 extension", () => {
      expect(
        resolveVideoMimeType({ type: "image/png", name: "not-a-video.mp4" }),
      ).toBeNull();
      expect(
        resolveVideoMimeType({
          type: "video/x-msvideo",
          name: "legacy.avi",
        }),
      ).toBeNull();
      expect(
        isSupportedVideoFile({ type: "application/pdf", name: "doc.pdf" }),
      ).toBe(false);
      expect(isSupportedVideoFile({ type: "", name: "notes.txt" })).toBe(false);
    });
  });

  describe("compatibility with MarkdownFiles access-token extraction", () => {
    test("extracts the exact file access token and clean URL from uploaded videos", () => {
      const md: string =
        "Watch the repro:\n\n![repro.mp4](https://oneuptime.example/file/image/access-token/abcdef0123456789#video&width=520)";

      expect(readImageTokens(md)).toEqual(["abcdef0123456789"]);
      expect(readMarkdownImageReferences(md)).toEqual([
        {
          token: "abcdef0123456789",
          url: "https://oneuptime.example/file/image/access-token/abcdef0123456789",
        },
      ]);
    });
  });
});
