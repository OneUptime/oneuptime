/*
 * V8'S OWN ANSWER ABOUT A WRITTEN PATTERN, WHERE V8 CAN GIVE ONE.
 *
 * The PromQL suites hold each label pattern to Prometheus' answer through
 * the linear-time matcher, and hold the JavaScript the pattern is written as
 * to V8's own RegExp too, so a pattern written wrong for JavaScript fails
 * twice. V8 has a bug with modifier groups (PatternFuzzing.ts, issue #8465):
 * in a jest process where LinearRegExpAgreesWithJavaScript.test.ts's random
 * patterns ran first, (?i:a|b) keeps its i for the first alternative only,
 * and does not match "B". Run alone, or in plain Node, V8 answers right.
 *
 * So V8 is asked about a source with a modifier group only where it reads
 * one right in this process; elsewhere its answer would be its bug's, and
 * the expected answer is given back for it. The matcher's own answer, held
 * to Prometheus', is checked either way.
 *
 * Both the probe and the question are compiled from a source V8 has not seen
 * in this process. V8 keeps a compiled RegExp by its source and flags and
 * hands the same one back, so a source compiled before the bug set in kept
 * answering right after it had: the probe said V8 reads modifier groups
 * while a pattern compiled afresh read them wrong, and ((?i)a|b)c failed in
 * the suites now and then, by the order jest ran them in.
 *
 * Not a test file itself (jest only collects *.test.ts).
 */

// A modifier group, (?i:, (?-i:, (?i-s:, but not (?: alone.
const MODIFIER_GROUP: RegExp = /\(\?(?:[ims]+(?:-[ims]+)?|-[ims]+):/;

let freshSources: number = 0;

/*
 * The source, written so that V8 has not compiled it before in this process.
 * (?:N){0} matches only the empty string and captures nothing, so the answer
 * is the source's own. The time keeps it apart from the sources the test
 * files before this one made, which run in the same process with a counter
 * of their own.
 */
export const freshSource: (source: string) => string = (
  source: string,
): string => {
  freshSources += 1;

  return `${source}(?:${process.hrtime.bigint()}_${freshSources}){0}`;
};

// The source as V8 compiles it now, never a copy compiled before.
const freshRegExp: (source: string, flags?: string) => RegExp = (
  source: string,
  flags?: string,
): RegExp => {
  return new RegExp(freshSource(source), flags);
};

// Whether V8, in this process, reads a modifier group's flag in each alternative.
export const v8ReadsModifierGroups: () => boolean = (): boolean => {
  return (
    freshRegExp("(?i:a|b)").test("B") &&
    freshRegExp("x(?i:a|b)").test("xB") &&
    freshRegExp("((?i:a|b))c").test("Bc")
  );
};

// Whether V8 cannot be asked about this source in this process.
const v8CannotRead: (source: string) => boolean = (source: string): boolean => {
  return MODIFIER_GROUP.test(source) && !v8ReadsModifierGroups();
};

/*
 * V8's answer to whether the source matches the text; the expected answer
 * where V8 cannot read the source in this process.
 */
export const v8Tests: (data: {
  source: string;
  flags: string;
  text: string;
  expected: boolean;
}) => boolean = (data: {
  source: string;
  flags: string;
  text: string;
  expected: boolean;
}): boolean => {
  if (v8CannotRead(data.source)) {
    return data.expected;
  }

  return freshRegExp(data.source, data.flags).test(data.text);
};

/*
 * What each group captured in V8's match, undefined for no match; the
 * expected captures where V8 cannot read the source in this process.
 */
export const v8Captures: (data: {
  source: string;
  flags: string;
  text: string;
  expected: Array<string | undefined> | undefined;
}) => Array<string | undefined> | undefined = (data: {
  source: string;
  flags: string;
  text: string;
  expected: Array<string | undefined> | undefined;
}): Array<string | undefined> | undefined => {
  if (v8CannotRead(data.source)) {
    return data.expected;
  }

  return freshRegExp(data.source, data.flags).exec(data.text)?.slice(1);
};
