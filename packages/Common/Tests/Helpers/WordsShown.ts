/*
 * EVERY WORD A DRAWN PAGE SHOWS OR SAYS, in the order it stands in: its texts,
 * and the names, titles and placeholders a reader meets as well. For a test
 * that holds a page to its words, all of them: one more or one less is seen.
 */

const SPOKEN_ATTRIBUTES: ReadonlyArray<string> = [
  "aria-label",
  "aria-description",
  "aria-valuetext",
  "title",
  "placeholder",
  "alt",
];

const WHITESPACE: RegExp = /\s+/g;

export default function wordsShown(root: Element): Array<string> {
  const words: Array<string> = [];
  const say: (text: string | null) => void = (text: string | null): void => {
    const said: string = (text || "").replace(WHITESPACE, " ").trim();

    if (said) {
      words.push(said);
    }
  };

  const read: (node: Node) => void = (node: Node): void => {
    if (node instanceof Element) {
      for (const attribute of SPOKEN_ATTRIBUTES) {
        say(node.getAttribute(attribute));
      }
    } else if (node.nodeType === Node.TEXT_NODE) {
      say(node.textContent);
    }

    node.childNodes.forEach(read);
  };

  read(root);

  return words;
}
