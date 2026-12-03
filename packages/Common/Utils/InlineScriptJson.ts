/*
 * A value as JSON that a page's HTML can carry inside a <script> element,
 * where the HTML parser - not the JavaScript one - decides where the element
 * ends: "</script>" anywhere in it would end it there, and "<!--" could hide
 * the rest of the page from the parser. Each "<", ">" and "&" is written as
 * its \u escape, which is the same character to JSON and to JavaScript, and
 * so are the line and paragraph separators, which older engines do not take
 * in a string literal. What the script reads is the value itself.
 */
export const toInlineScriptJson: (value: unknown) => string = (
  value: unknown,
): string => {
  return JSON.stringify(value)
    .replace(/</g, "\\u003c")
    .replace(/>/g, "\\u003e")
    .replace(/&/g, "\\u0026")
    .replace(/\u2028/g, "\\u2028")
    .replace(/\u2029/g, "\\u2029");
};

export default toInlineScriptJson;
