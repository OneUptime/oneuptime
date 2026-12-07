import {
  CloudAccountEnvironment,
  getCloudAccountFacetOptions,
} from "./AppPlatformsAccountFacet";
import { FilterChipDropdownOption } from "../ResourceOwners/FilterChipDropdownTypes";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import { CloudResourceKind } from "Common/Types/Cloud/CloudResourceKind";
import {
  CountByGroupResult,
  CountByGroupRow,
  CountByGroupValue,
} from "Common/Types/Database/CountByGroup";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";

/*
 * The accounts App Platforms' Cloud Account chips offer - on All
 * Environments and on All Apps - the accounts its environments are in,
 * archived ones left out, read once when the list opens.
 *
 * Counted, never listed (#12685): one grouped count of the environments by
 * cloud and account answers each account once, however many environments
 * it holds. It read every environment's cloud and account, the first
 * 10,000, and an account whose environments were all past those was never
 * offered.
 *
 * A grouped count answers at most 1,000 groups, the largest first: past
 * 1,000 accounts, the chip offers the 1,000 with the most environments. A
 * link or a saved view still filters by any account; the list's filter is
 * the server's, whatever the chip offers.
 */
export async function fetchEnvironmentCloudAccountOptions(): Promise<
  Array<FilterChipDropdownOption>
> {
  const result: CountByGroupResult = await ModelAPI.countByGroup<CloudResource>(
    {
      modelType: CloudResource,
      query: {
        isArchived: false,
        cloudResourceKind: CloudResourceKind.Environment,
      },
      groupBy: ["cloudProvider", "cloudAccountId"],
    },
  );

  return getCloudAccountFacetOptions(
    result.groups.map((group: CountByGroupRow): CloudAccountEnvironment => {
      return {
        cloudProvider: textOf(group.values["cloudProvider"]),
        cloudAccountId: textOf(group.values["cloudAccountId"]),
      };
    }),
  );
}

// A grouped column's value as text: a column that holds nothing, none.
function textOf(value: CountByGroupValue | undefined): string | undefined {
  return typeof value === "string" ? value : undefined;
}
