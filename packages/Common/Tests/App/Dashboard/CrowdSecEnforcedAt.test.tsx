import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";
import { BlocklistDestination } from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/Blocklist/BlocklistApi";
import {
  BlockEnforcedAtCell,
  getCrowdSecHeldAsAt,
  writeEnforcementTooltip,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/Blocklist/BlocklistCells";
import SecurityBlock from "../../../Models/DatabaseModels/SecurityBlock";
import SecurityBlockEnforcement from "../../../Models/DatabaseModels/SecurityBlockEnforcement";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import {
  CROWDSEC_HELD_AS_TOOLTIPS,
  CrowdSecHeldAs,
} from "../../../Types/SecurityBlocklist/CrowdSecBlocking";
import {
  SecurityBlockAction,
  SecurityBlockIndicatorType,
  SecurityBlockState,
} from "../../../Types/SecurityBlocklist/SecurityBlock";
import {
  SecurityBlockDestinationProvider,
  SecurityBlockEnforcementState,
} from "../../../Types/SecurityBlocklist/SecurityBlockEnforcement";
import { getGlobalTranslator } from "../../../UI/Utils/TranslateTemplate";

/*
 * A BLOCK'S ENFORCED AT, WHERE CROWDSEC HOLDS IT (#11516, #11520): its chip
 * names the decision CrowdSec holds - a ban or a captcha, of an address or
 * of a network by its AS - and the bouncers that do not enforce it, by the
 * rule the reconciler hands CrowdSec the block by: a policy's challenge
 * that falls back to a block is a captcha only where the connection's
 * Challenge with a captcha is on, which only its destination says.
 */

const CONNECTION_ID: string = "cccccccc-cccc-4ccc-8ccc-000000000001";
const KEY: string = `CrowdSec:${CONNECTION_ID}`;
const NOW: Date = new Date("2026-11-28T10:00:00.000Z");

function block(overrides: Partial<SecurityBlock> = {}): SecurityBlock {
  const made: SecurityBlock = new SecurityBlock();
  made._id = "bbbbbbbb-bbbb-4bbb-8bbb-000000000001";
  made.value = "35.205.11.131";
  made.indicatorType = SecurityBlockIndicatorType.IpAddress;
  made.action = SecurityBlockAction.Block;
  made.state = SecurityBlockState.Active;
  made.challengeFallsBackToBlock = false;
  Object.assign(made, overrides);
  return made;
}

function crowdSecRow(
  overrides: Partial<SecurityBlockEnforcement> = {},
): SecurityBlockEnforcement {
  const row: SecurityBlockEnforcement = new SecurityBlockEnforcement();
  row._id = "eeeeeeee-eeee-4eee-8eee-000000000001";
  row.provider = SecurityBlockDestinationProvider.CrowdSec;
  row.destinationKey = KEY;
  row.destinationName = "CrowdSec";
  row.connectionId = new ObjectID(CONNECTION_ID);
  row.state = SecurityBlockEnforcementState.Applied;
  row.appliedAt = new Date(NOW.getTime() - 5 * 60 * 1000);
  row.lastConfirmedAt = new Date(NOW.getTime() - 60 * 1000);
  Object.assign(row, overrides);
  return row;
}

// When a row's CrowdSec decision was last read back, as its chip says it.
function confirmed(): string {
  return OneUptimeDate.fromNow(crowdSecRow().lastConfirmedAt!);
}

function destination(canChallenge: boolean): BlocklistDestination {
  return {
    key: KEY,
    name: "CrowdSec",
    provider: SecurityBlockDestinationProvider.CrowdSec,
    canChallenge,
  };
}

afterEach(() => {
  cleanup();
});

describe("what CrowdSec holds a block as", () => {
  test("a block of an address or a range is a ban, a challenge a captcha", () => {
    expect(
      getCrowdSecHeldAsAt({ block: block(), enforcement: crowdSecRow() }),
    ).toBe(CrowdSecHeldAs.Ban);
    expect(
      getCrowdSecHeldAsAt({
        block: block({
          value: "35.205.11.0/24",
          indicatorType: SecurityBlockIndicatorType.IpRange,
        }),
        enforcement: crowdSecRow(),
      }),
    ).toBe(CrowdSecHeldAs.Ban);
    // A person's Challenge Instead: CrowdSec holds it only as a captcha.
    expect(
      getCrowdSecHeldAsAt({
        block: block({ action: SecurityBlockAction.Challenge }),
        enforcement: crowdSecRow(),
      }),
    ).toBe(CrowdSecHeldAs.Captcha);
  });

  test("a network by its AS is a ban or a captcha of scope AS", () => {
    const network: Partial<SecurityBlock> = {
      value: "AS64500",
      indicatorType: SecurityBlockIndicatorType.Asn,
    };

    expect(
      getCrowdSecHeldAsAt({
        block: block(network),
        enforcement: crowdSecRow(),
      }),
    ).toBe(CrowdSecHeldAs.NetworkBan);
    expect(
      getCrowdSecHeldAsAt({
        block: block({ ...network, action: SecurityBlockAction.Challenge }),
        enforcement: crowdSecRow(),
      }),
    ).toBe(CrowdSecHeldAs.NetworkCaptcha);
  });

  test("a policy's challenge is banned where CrowdSec cannot challenge, a captcha where it can, and unsaid where nothing says", () => {
    const policy: SecurityBlock = block({
      action: SecurityBlockAction.Challenge,
      challengeFallsBackToBlock: true,
    });

    expect(
      getCrowdSecHeldAsAt({
        block: policy,
        enforcement: crowdSecRow(),
        destinations: [destination(false)],
      }),
    ).toBe(CrowdSecHeldAs.Ban);
    expect(
      getCrowdSecHeldAsAt({
        block: policy,
        enforcement: crowdSecRow(),
        destinations: [destination(true)],
      }),
    ).toBe(CrowdSecHeldAs.Captcha);
    expect(
      getCrowdSecHeldAsAt({ block: policy, enforcement: crowdSecRow() }),
    ).toBeNull();
  });

  test("another destination's row is none of CrowdSec's", () => {
    expect(
      getCrowdSecHeldAsAt({
        block: block(),
        enforcement: crowdSecRow({
          provider: SecurityBlockDestinationProvider.Cloudflare,
          destinationKey: "Cloudflare:x",
        }),
      }),
    ).toBeNull();
  });
});

describe("the chip of a block CrowdSec holds", () => {
  test("names its decision, and for a captcha the bouncer that lets the address through", () => {
    expect(
      writeEnforcementTooltip(
        getGlobalTranslator(),
        crowdSecRow(),
        NOW,
        undefined,
        {
          heldAs: CrowdSecHeldAs.Ban,
          value: "35.205.11.131",
        },
      ),
    ).toBe(
      `CrowdSec holds this block as a ban decision. Last confirmed ${confirmed()}.`,
    );

    expect(
      writeEnforcementTooltip(
        getGlobalTranslator(),
        crowdSecRow(),
        NOW,
        undefined,
        {
          heldAs: CrowdSecHeldAs.Captcha,
          value: "35.205.11.131",
        },
      ),
    ).toBe(
      `CrowdSec holds this block as a captcha decision. Last confirmed ${confirmed()}. Its nginx, OpenResty, Traefik and Cloudflare Worker bouncers show a captcha; its firewall bouncer cannot, and lets the address through.`,
    );
  });

  test("of a network, says only a bouncer that reads AS decisions enforces it", () => {
    expect(
      writeEnforcementTooltip(
        getGlobalTranslator(),
        crowdSecRow(),
        NOW,
        undefined,
        {
          heldAs: CrowdSecHeldAs.NetworkBan,
          value: "AS64500",
        },
      ),
    ).toBe(
      `CrowdSec holds this block as a ban of AS64500. Last confirmed ${confirmed()}. Only a bouncer that reads AS decisions enforces it, such as the Cloudflare Worker bouncer; the firewall, nginx, OpenResty and Traefik bouncers do not.`,
    );
  });

  test("is the usual words while CrowdSec does not hold it yet", () => {
    const pending: SecurityBlockEnforcement = crowdSecRow({
      state: SecurityBlockEnforcementState.Pending,
      lastConfirmedAt: undefined,
    });

    expect(
      writeEnforcementTooltip(getGlobalTranslator(), pending, NOW, undefined, {
        heldAs: CrowdSecHeldAs.Captcha,
        value: "35.205.11.131",
      }),
    ).toBe("Waiting for CrowdSec to hold this block.");
  });

  test("every held decision has words, each naming the destination and when it was confirmed", () => {
    for (const heldAs of Object.values(CrowdSecHeldAs)) {
      expect(CROWDSEC_HELD_AS_TOOLTIPS[heldAs]).toContain("{{destination}}");
      expect(CROWDSEC_HELD_AS_TOOLTIPS[heldAs]).toContain("{{time}}");
    }
  });

  test("the Enforced At cell hands the chip what CrowdSec holds, with the page's destinations", () => {
    render(
      <BlockEnforcedAtCell
        block={block({
          value: "AS64500",
          indicatorType: SecurityBlockIndicatorType.Asn,
        })}
        enforcements={[crowdSecRow()]}
        now={NOW}
        destinations={[destination(false)]}
      />,
    );

    expect(screen.getByText("CrowdSec")).toBeInTheDocument();
  });
});
