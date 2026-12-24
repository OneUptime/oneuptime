/*
 * What a port is called in a chart.
 *
 * A device sends the name of a port as octets, and probes used to write one
 * that is not plain ASCII in hex: "Büro 2" was 42:c3:bc:72:6f:20:32. They write
 * it as text now, so what is stored of such a port has both. A chart draws one
 * line for each title: with the hex read as the text it stands for, the line of
 * the port goes on.
 *
 * The rule is the server's (`readable_name`, ou-network-events/device_text.rs).
 */

const HEX_OCTETS: RegExp = /^[0-9a-f]{2}(?::[0-9a-f]{2})+$/i;

// Such a name was never written in hex.
const PLAIN_ASCII: RegExp = /^[\t\n\r\x20-\x7e]*$/;

// With any other control character the octets are no text, but an address.
const TEXT: RegExp = /^[\t\n\r\x20-\x7e\u{80}-\u{10ffff}]+$/u;

export function readablePortName(name: string): string {
  const written: string = name.trim();
  if (!HEX_OCTETS.test(written)) {
    return name;
  }

  let decoded: string;
  try {
    decoded = decodeURIComponent(`%${written.replace(/:/g, "%")}`);
  } catch {
    // Not UTF-8.
    return name;
  }

  // Some devices close a text with nulls.
  const text: string = decoded.replace(/\0+$/, "").replace(/^\uFEFF/, "");
  return !PLAIN_ASCII.test(decoded) && TEXT.test(text) ? text : name;
}
