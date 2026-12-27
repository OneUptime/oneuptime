import { FILE_URL } from "../../Config";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import FileModel from "../../../Models/DatabaseModels/File";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import URL from "../../../Types/API/URL";
import MimeType from "../../../Types/File/MimeType";
import {
  resolveVideoMimeType,
  withMarkdownVideoFragment,
} from "../../../Utils/Markdown/MarkdownVideo";
import type { AxiosProgressEvent } from "axios";

/*
 * A PICTURE OR A VIDEO UPLOADED INTO A TEXT, the same way by every editor
 * that takes one: the Markdown editor, and the one a postmortem is written
 * together in (#12108).
 *
 * Every upload starts private (the server decides it): it opens for its
 * uploader and, once a record's text shows it, for whoever may read that
 * record. It opens for everyone only while that text is shown to everyone:
 * a public note, an announcement, a published postmortem.
 */

export type MediaKind = "image" | "video";

const IMAGE_MIME_BY_EXTENSION: Map<string, MimeType> = new Map<
  string,
  MimeType
>([
  ["png", MimeType.png],
  ["jpg", MimeType.jpg],
  ["jpeg", MimeType.jpeg],
  ["svg", MimeType.svg],
  ["gif", MimeType.gif],
  ["webp", MimeType.webp],
]);

const getImageMimeTypeByName: (file: File) => MimeType | undefined = (
  file: File,
): MimeType | undefined => {
  return IMAGE_MIME_BY_EXTENSION.get(
    file.name.split(".").pop()?.toLowerCase() || "",
  );
};

const resolveImageMimeType: (file: File) => MimeType = (
  file: File,
): MimeType => {
  if (Object.values(MimeType).includes(file.type as MimeType)) {
    return file.type as MimeType;
  }

  return getImageMimeTypeByName(file) || MimeType.png;
};

export const isImageFile: (file: File) => boolean = (file: File): boolean => {
  return (
    file.type.startsWith("image/") || Boolean(getImageMimeTypeByName(file))
  );
};

// What the file is called in the text: a picture off the clipboard may have no name.
export const getMediaFileName: (file: File, kind: MediaKind) => string = (
  file: File,
  kind: MediaKind,
): string => {
  return (
    file.name ||
    (kind === "video" ? `video-${Date.now()}.mp4` : `image-${Date.now()}.png`)
  );
};

/*
 * Uploads the file, and answers the address the text shows it by. Throws
 * when it was not kept, with what to tell the person (API.getFriendlyMessage).
 */
export const uploadMedia: (data: {
  file: File;
  fileName: string;
  kind: MediaKind;
  // How much of it is on its way, in percent: 99 at most, until it is kept.
  onProgress?: ((percent: number) => void) | undefined;
}) => Promise<string> = async (data: {
  file: File;
  fileName: string;
  kind: MediaKind;
  onProgress?: ((percent: number) => void) | undefined;
}): Promise<string> => {
  const isVideo: boolean = data.kind === "video";
  const fileModel: FileModel = new FileModel();
  fileModel.name = data.fileName;
  fileModel.file = Buffer.from(new Uint8Array(await data.file.arrayBuffer()));
  fileModel.fileType = isVideo
    ? resolveVideoMimeType(data.file) || MimeType.mp4
    : resolveImageMimeType(data.file);

  const result: HTTPResponse<FileModel> = (await ModelAPI.create<FileModel>({
    model: fileModel,
    modelType: FileModel,
    requestOptions: {
      overrideRequestUrl: URL.fromURL(FILE_URL),
      apiRequestOptions: {
        onUploadProgress: (progress: AxiosProgressEvent): void => {
          if (!progress.total || progress.total <= 0) {
            return;
          }

          const percent: number = Math.round(
            (progress.loaded * 100) / progress.total,
          );
          data.onProgress?.(Math.min(99, Math.max(0, percent)));
        },
      },
    },
  })) as HTTPResponse<FileModel>;

  const accessToken: string | undefined = (result.data as FileModel | undefined)
    ?.imageAccessToken;

  if (!accessToken) {
    throw new Error(
      "Upload succeeded but no access token was returned for this file.",
    );
  }

  const url: string = URL.fromURL(FILE_URL)
    .addRoute("/image/access-token/" + accessToken)
    .toString();

  return isVideo ? withMarkdownVideoFragment(url) : url;
};
