/*
 * Whether a text is base64, as a collaborative document's state and its
 * updates travel (#12071): the realtime cluster carries JSON only.
 *
 * A module of its own, which DocumentYjs exports as well: the messages a
 * page and the server say to each other about a postmortem being written
 * together (Types/Realtime/PostmortemDocumentMessages) are read with it,
 * and every page's realtime connection (UI/Utils/Realtime) reads those.
 * Imported from DocumentYjs, it brought Yjs and the Markdown reader and
 * writer into every page's first load, which only the postmortem editor
 * draws with. Import it from here.
 */

const BASE64_CHARACTERS: string =
  "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

// Whether the text is base64 (standard alphabet, padded), as the state is sent.
export const isBase64: (text: unknown) => text is string = (
  text: unknown,
): text is string => {
  if (typeof text !== "string" || text.length % 4 !== 0) {
    return false;
  }

  for (let index: number = 0; index < text.length; index++) {
    const character: string = text[index]!;

    if (character === "=") {
      // Padding only at the end, at most two.
      return (
        index >= text.length - 2 &&
        text
          .slice(index)
          .split("")
          .every((rest: string): boolean => {
            return rest === "=";
          })
      );
    }

    if (BASE64_CHARACTERS.indexOf(character) === -1) {
      return false;
    }
  }

  return true;
};
