import {
  AcknowledgeableRecord,
  Acknowledger,
  getAcknowledgedByFacet,
  getAcknowledger,
  isStateSayingAcknowledged,
} from "../../FeatureSet/Dashboard/src/Components/EventView/Acknowledger";
import {
  FacetColumnQuery,
  buildFacetColumnQuery,
} from "../../FeatureSet/Dashboard/src/Components/ResourceOwners/FacetColumnQuery";
import { FilterOperator } from "../../FeatureSet/Dashboard/src/Components/ResourceOwners/FilterChipDropdownTypes";
import { ResourceFacet } from "../../FeatureSet/Dashboard/src/Components/ResourceOwners/ResourceFacet";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertEpisode from "Common/Models/DatabaseModels/AlertEpisode";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import User from "Common/Models/DatabaseModels/User";
import IncludesNoneOrNull from "Common/Types/BaseDatabase/IncludesNoneOrNull";
import Includes from "Common/Types/BaseDatabase/Includes";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import RecordActorType from "Common/Types/Database/RecordActor";
import Email from "Common/Types/Email";
import Name from "Common/Types/Name";
import ObjectID from "Common/Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

/*
 * WHO ACKNOWLEDGED A RECORD, AS THE LISTS READ IT (#21627).
 *
 * The server keeps it on the incident, the alert or the episode
 * (acknowledgedAt, acknowledgedByUserId, acknowledgedByActorType) as its
 * state timeline says it (rust: who_acknowledged_pg). This is what a list
 * makes of those columns: a person, something that is no person, or nobody -
 * and never a guess.
 */

const GRACE: string = "1e5dac3f-7b40-4f2e-8c8b-3d6f9a2b4c71";
const ADA: string = "0d4c9b2e-6a3f-4e1d-9b7a-2c5e8f1a3b60";
const AT: Date = new Date("2026-10-16T03:14:00.000Z");

const grace: (data?: { hasName?: boolean; hasPicture?: boolean }) => User = (
  data: { hasName?: boolean; hasPicture?: boolean } = {},
): User => {
  const user: User = new User();
  user._id = GRACE;
  user.email = new Email("grace@acme-commerce.example");

  if (data.hasName !== false) {
    user.name = new Name("Grace Hopper");
  }

  if (data.hasPicture) {
    user.profilePictureId = new ObjectID(
      "7f1a4c55-2f0b-4c0c-9d35-6a7b8c9d0e1f",
    );
  }

  return user;
};

const RECORDS: Array<{ name: string; make: () => AcknowledgeableRecord }> = [
  {
    name: "an incident",
    make: (): Incident => {
      return new Incident();
    },
  },
  {
    name: "an alert",
    make: (): Alert => {
      return new Alert();
    },
  },
  {
    name: "an incident episode",
    make: (): IncidentEpisode => {
      return new IncidentEpisode();
    },
  },
  {
    name: "an alert episode",
    make: (): AlertEpisode => {
      return new AlertEpisode();
    },
  },
];

describe.each(RECORDS)(
  "who acknowledged $name",
  ({ make }: { make: () => AcknowledgeableRecord }) => {
    test("nobody, while it is open", () => {
      expect(getAcknowledger(make())).toBeNull();
    });

    test("a person: their name, when, and whose picture", () => {
      const record: AcknowledgeableRecord = make();
      record.acknowledgedAt = AT;
      record.acknowledgedByActorType = RecordActorType.User;
      record.acknowledgedByUserId = new ObjectID(GRACE);
      record.acknowledgedByUser = grace({ hasPicture: true });

      expect(getAcknowledger(record)).toEqual({
        by: { type: RecordActorType.User, personName: "Grace Hopper" },
        at: AT,
        userId: GRACE,
        hasProfilePicture: true,
      });
    });

    test("a person with no name goes by their address", () => {
      const record: AcknowledgeableRecord = make();
      record.acknowledgedAt = AT;
      record.acknowledgedByActorType = RecordActorType.User;
      record.acknowledgedByUserId = new ObjectID(GRACE);
      record.acknowledgedByUser = grace({ hasName: false });

      const acknowledger: Acknowledger | null = getAcknowledger(record);

      expect(acknowledger?.by.personName).toBe("grace@acme-commerce.example");
      expect(acknowledger?.hasProfilePicture).toBe(false);
    });

    test("a person named by an older OneUptime, which kept no kind", () => {
      const record: AcknowledgeableRecord = make();
      record.acknowledgedAt = AT;
      record.acknowledgedByUserId = new ObjectID(GRACE);
      record.acknowledgedByUser = grace();

      expect(getAcknowledger(record)?.by).toEqual({
        type: RecordActorType.User,
        personName: "Grace Hopper",
      });
    });

    test("a person whose account is gone is still a person, with no name", () => {
      const record: AcknowledgeableRecord = make();
      record.acknowledgedAt = AT;
      record.acknowledgedByActorType = RecordActorType.User;
      record.acknowledgedByUserId = new ObjectID(GRACE);

      expect(getAcknowledger(record)?.by).toEqual({
        type: RecordActorType.User,
        personName: undefined,
      });
    });

    test.each([
      RecordActorType.ApiKey,
      RecordActorType.Workflow,
      RecordActorType.System,
    ])("%s is what it is, and nobody's name", (type: RecordActorType) => {
      const record: AcknowledgeableRecord = make();
      record.acknowledgedAt = AT;
      record.acknowledgedByActorType = type;

      expect(getAcknowledger(record)).toEqual({
        by: { type: type, personName: undefined },
        at: AT,
        userId: undefined,
        hasProfilePicture: false,
      });
    });

    test("acknowledged by nobody knows whom - from before OneUptime kept it - names nobody", () => {
      const record: AcknowledgeableRecord = make();
      record.acknowledgedAt = AT;

      expect(getAcknowledger(record)).toBeNull();
    });
  },
);

describe("whether the state above a folded name says what the name is", () => {
  const alertIn: (state: Partial<AlertState>) => Alert = (
    state: Partial<AlertState>,
  ): Alert => {
    const alert: Alert = new Alert();
    alert.currentAlertState = Object.assign(new AlertState(), state);
    return alert;
  };

  test("the project's Acknowledged state does, whatever the project calls it", () => {
    expect(
      isStateSayingAcknowledged(alertIn({ isAcknowledgedState: true })),
    ).toBe(true);

    const incident: Incident = new Incident();
    incident.currentIncidentState = Object.assign(new IncidentState(), {
      name: "Being looked at",
      isAcknowledgedState: true,
    });

    expect(isStateSayingAcknowledged(incident)).toBe(true);
  });

  test("Resolved, and a state of the project's own after Acknowledged, do not", () => {
    expect(isStateSayingAcknowledged(alertIn({ isResolvedState: true }))).toBe(
      false,
    );
    expect(isStateSayingAcknowledged(alertIn({ name: "Stable" }))).toBe(false);
    expect(isStateSayingAcknowledged(new Alert())).toBe(false);
  });
});

describe("the Acknowledged By chip", () => {
  const facet: ResourceFacet = getAcknowledgedByFacet();

  const ask: (
    operator: FilterOperator,
    values: Array<string>,
  ) => FacetColumnQuery | null = (
    operator: FilterOperator,
    values: Array<string>,
  ): FacetColumnQuery | null => {
    return buildFacetColumnQuery({
      facet: facet,
      operator: operator,
      values: values,
      existingValue: undefined,
    });
  };

  test("finds what one of the people picked acknowledged", () => {
    const query: FacetColumnQuery | null = ask("is", [GRACE, ADA]);

    expect(query?.field).toBe("acknowledgedByUserId");
    expect(query?.value).toBeInstanceOf(Includes);
    expect(
      (query?.value as Includes).values.map((id: unknown): string => {
        return String(id);
      }),
    ).toEqual([GRACE, ADA]);
  });

  test("'is not' is what none of them did, what nobody did included", () => {
    const query: FacetColumnQuery | null = ask("is_not", [GRACE]);

    expect(query?.field).toBe("acknowledgedByUserId");
    expect(query?.value).toBeInstanceOf(IncludesNoneOrNull);
  });

  test("'is empty' is what nobody and nothing acknowledged: an API key's is not among them", () => {
    const empty: FacetColumnQuery | null = ask("is_empty", []);

    expect(empty?.field).toBe("acknowledgedAt");
    expect(empty?.value).toBeInstanceOf(IsNull);

    const notEmpty: FacetColumnQuery | null = ask("is_not_empty", []);

    expect(notEmpty?.field).toBe("acknowledgedAt");
    expect(notEmpty?.value).toBeInstanceOf(NotNull);
  });

  test("with nobody picked it filters nothing", () => {
    expect(ask("is", [])).toBeNull();
    expect(ask("is_not", [])).toBeNull();
  });
});
