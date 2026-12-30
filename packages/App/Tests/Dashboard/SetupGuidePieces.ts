import fs from "fs";
import path from "path";

/*
 * What the setup guides say in a language, piece by piece.
 *
 * Each product's Help > Documentation guide holds, per language, each piece
 * of its English markdown beside the language's words for it
 * (Pages/<Product>/DocumentationTranslations/<language>.ts), or the whole
 * page where the English is a page of its own (Data Observability). Every
 * product's folder is read, so a guide is read the day it lands.
 */

export const DASHBOARD_PAGES: string = path.resolve(
  __dirname,
  "../../FeatureSet/Dashboard/src/Pages",
);

export interface SetupGuidePiece {
  // "IoT/DocumentationTranslations/nl.ts "The attributes OneUptime reads...""
  guide: string;
  // The piece in English; empty where the language's file is the whole page.
  english: string;
  // What it says in the language, without its fenced code.
  words: string;
}

const FENCED_BLOCK: RegExp = /```[\s\S]*?```/g;

export function setupGuideFiles(language: string): Array<string> {
  return fs
    .readdirSync(DASHBOARD_PAGES)
    .map((product: string): string => {
      return path.join(
        DASHBOARD_PAGES,
        product,
        "DocumentationTranslations",
        `${language}.ts`,
      );
    })
    .filter((file: string): boolean => {
      return fs.existsSync(file);
    });
}

// The pieces a language has words of its own for.
export async function setupGuidePiecesOf(
  language: string,
): Promise<Array<SetupGuidePiece>> {
  const found: Array<SetupGuidePiece> = [];

  for (const file of setupGuideFiles(language)) {
    const guide: string = path.relative(DASHBOARD_PAGES, file);
    const said: string | Record<string, string> = (
      (await import(file)) as { default: string | Record<string, string> }
    ).default;
    const pieces: Array<[string, string]> =
      typeof said === "string" ? [["", said]] : Object.entries(said);

    for (const [english, text] of pieces) {
      if (text !== english) {
        found.push({
          guide: `${guide} ${JSON.stringify(english.slice(0, 70))}`,
          english,
          words: text.replace(FENCED_BLOCK, " "),
        });
      }
    }
  }

  return found;
}
