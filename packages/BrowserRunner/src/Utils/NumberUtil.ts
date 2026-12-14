export default class NumberUtil {
  public static parseNumberWithDefault(data: {
    value: string | undefined;
    defaultValue: number;
    min?: number | undefined;
    max?: number | undefined;
  }): number {
    if (data.value === undefined || data.value === null || data.value === "") {
      return data.defaultValue;
    }

    const parsed: number = Number.parseInt(data.value, 10);

    if (!Number.isFinite(parsed)) {
      return data.defaultValue;
    }

    if (data.min !== undefined && parsed < data.min) {
      return data.defaultValue;
    }

    if (data.max !== undefined && parsed > data.max) {
      return data.defaultValue;
    }

    return parsed;
  }
}
