export default class EmailPreheaderUtil {
  public static readonly MAX_LENGTH: number = 160;

  public static build(
    parts: Array<string | null | undefined>,
    maxLength: number = EmailPreheaderUtil.MAX_LENGTH,
  ): string {
    const cleaned: Array<string> = [];

    for (const part of parts) {
      if (!part) {
        continue;
      }

      const normalized: string = part.replace(/\s+/g, " ").trim();

      if (!normalized || normalized === "-" || cleaned.includes(normalized)) {
        continue;
      }

      cleaned.push(normalized);
    }

    const joined: string = cleaned.join(" · ");

    if (joined.length <= maxLength) {
      return joined;
    }

    if (maxLength <= 1) {
      return joined.slice(0, Math.max(0, maxLength));
    }

    return `${joined.slice(0, maxLength - 1).trimEnd()}…`;
  }
}
