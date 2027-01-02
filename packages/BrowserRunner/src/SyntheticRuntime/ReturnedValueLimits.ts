/*
 * The limits on what a script returns. The sandbox has them too
 * (sanitizeReturn in WorkerBootstrap), but the script shares its realm and can
 * change what it lets through. So the check's worker asks again, and so does
 * the supervisor, which every check shares, before it works on the value.
 */

// The sandbox takes a value and 30 levels below it, whose last may be a buffer.
const MAX_LEVELS: number = 31;
/*
 * The sandbox takes 20,000 values, and counts a screenshot or a buffer as one:
 * it comes out of it as an object of at most three fields.
 */
const MAX_VALUES: number = 80_000;

/*
 * Why a returned value is past the limits, or null when it is not. It is read
 * level by level, so no depth can use up the stack, and no further than the
 * limits, however often the value repeats a part of itself.
 */
export function getReturnedValueProblem(returnValue: unknown): string | null {
  let values: number = 1;
  let level: Array<unknown> = [returnValue];

  for (let depth: number = 0; level.length > 0; depth++) {
    const nextLevel: Array<unknown> = [];

    for (const value of level) {
      if (value === null || typeof value !== "object") {
        continue;
      }

      if (depth >= MAX_LEVELS) {
        return "Return value nesting is too deep.";
      }

      const entries: Array<unknown> = Object.values(value);
      values += entries.length;

      if (values > MAX_VALUES) {
        return "Return value is too complex.";
      }

      for (const entry of entries) {
        nextLevel.push(entry);
      }
    }

    level = nextLevel;
  }

  return null;
}
