import crypto from "crypto";
import fs from "fs";
import path from "path";

const HASH_LENGTH: number = 12;

const FileNamePattern: RegExp = new RegExp(
  `^tailwind\\.[0-9a-f]{${HASH_LENGTH}}\\.css$`,
);

export interface TailwindStylesheet {
  // tailwind.<hash>.css
  fileName: string;
  filePath: string;
  // What a page links, under the site's own path.
  href: string;
}

export const getTailwindStylesheetFileName: (css: string) => string = (
  css: string,
): string => {
  const hash: string = crypto
    .createHash("sha256")
    .update(css)
    .digest("hex")
    .slice(0, HASH_LENGTH);

  return `tailwind.${hash}.css`;
};

export const isTailwindStylesheetAddress: (data: {
  hrefPrefix: string;
  path: string;
}) => boolean = (data: { hrefPrefix: string; path: string }): boolean => {
  return (
    data.path.startsWith(data.hrefPrefix) &&
    FileNamePattern.test(data.path.slice(data.hrefPrefix.length))
  );
};

export const findTailwindStylesheet: (data: {
  directory: string;
  hrefPrefix: string;
}) => TailwindStylesheet | null = (data: {
  directory: string;
  hrefPrefix: string;
}): TailwindStylesheet | null => {
  let names: Array<string>;

  try {
    names = fs.readdirSync(data.directory);
  } catch {
    return null;
  }

  const builds: Array<string> = names.filter((name: string): boolean => {
    return FileNamePattern.test(name);
  });

  if (builds.length !== 1) {
    return null;
  }

  const fileName: string = builds[0]!;

  return {
    fileName,
    filePath: path.join(data.directory, fileName),
    href: `${data.hrefPrefix}${fileName}`,
  };
};
