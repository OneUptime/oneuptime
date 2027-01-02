/*
 * RULES THAT ARE ON AND LEFT OUT.
 *
 * OneUptime reads so many of the rules telemetry goes through as it arrives,
 * and no more. One past that cannot be saved, but a project may have had
 * more before that was so: its newest rules are left out, and where a scrub
 * rule is, the telemetry it is for is not accepted. The list's page asks
 * how many, by the list's table.
 */

export const RULES_LEFT_OUT_API_PATH: string = "/telemetry/rules-left-out";

// The answer's count, read defensively: none where it says nothing.
export function readRulesLeftOutAnswer(value: unknown): number {
  const leftOut: unknown =
    value && typeof value === "object"
      ? (value as Record<string, unknown>)["leftOut"]
      : undefined;

  return typeof leftOut === "number" && leftOut > 0 ? Math.floor(leftOut) : 0;
}
