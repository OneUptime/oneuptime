enum HostCollectionMethod {
  Collector = "Collector",
  Probe = "Probe",
}

const VALID_METHODS: ReadonlySet<string> = new Set<string>(
  Object.values(HostCollectionMethod),
);

export class HostCollectionMethodUtil {
  public static isValid(value: unknown): value is HostCollectionMethod {
    return typeof value === "string" && VALID_METHODS.has(value);
  }
}

export default HostCollectionMethod;
