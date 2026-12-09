import DashboardDomainService from "../../Services/DashboardDomainService";
import FormDomainService from "../../Services/FormDomainService";
import StatusPageDomainService from "../../Services/StatusPageDomainService";
import { NetworkPageCustomDomainCounts } from "../../../Types/InstallationHealth/NetworkPage";
import PositiveNumber from "../../../Types/PositiveNumber";

/*
 * EVERY PROJECT'S CUSTOM DOMAINS, COUNTED (#12982).
 *
 * Admin > Health > Network & domains counts the custom domains of every
 * status page, dashboard and form: all of them, those whose CNAME record
 * was found pointing here, those served with a free certificate OneUptime
 * got, and those served with one their owner uploaded. The certificates
 * that fail or expire are counted from the certificates themselves
 * (AdminHealth's readCustomDomainCertificateCounts). Counts only: each
 * domain is its project's, whose Setup health says what is wrong with it
 * (#13012). Four counts a kind of page, at once.
 */

// What each count asks of a domain's row.
const QUERIES: Readonly<
  Record<keyof NetworkPageCustomDomainCounts, Record<string, boolean>>
> = {
  total: {},
  verified: { isCnameVerified: true },
  issued: { isSslProvisioned: true, isCustomCertificate: false },
  uploaded: { isCustomCertificate: true },
};

// The services of the domains of each kind of page, as countBy takes them.
interface DomainCounter {
  countBy(data: {
    query: never;
    props: { isRoot: boolean };
  }): Promise<PositiveNumber>;
}

const COUNTERS: ReadonlyArray<DomainCounter> = [
  StatusPageDomainService as unknown as DomainCounter,
  DashboardDomainService as unknown as DomainCounter,
  FormDomainService as unknown as DomainCounter,
];

export default class CustomDomainCounts {
  public static async read(): Promise<NetworkPageCustomDomainCounts> {
    const keys: Array<keyof NetworkPageCustomDomainCounts> = Object.keys(
      QUERIES,
    ) as Array<keyof NetworkPageCustomDomainCounts>;

    const counts: Array<number> = await Promise.all(
      keys.map(
        async (key: keyof NetworkPageCustomDomainCounts): Promise<number> => {
          const perKind: Array<PositiveNumber> = await Promise.all(
            COUNTERS.map((counter: DomainCounter): Promise<PositiveNumber> => {
              return counter.countBy({
                query: QUERIES[key] as never,
                props: { isRoot: true },
              });
            }),
          );

          return perKind.reduce(
            (sum: number, count: PositiveNumber): number => {
              return sum + count.toNumber();
            },
            0,
          );
        },
      ),
    );

    return {
      total: counts[keys.indexOf("total")] || 0,
      verified: counts[keys.indexOf("verified")] || 0,
      issued: counts[keys.indexOf("issued")] || 0,
      uploaded: counts[keys.indexOf("uploaded")] || 0,
    };
  }
}
