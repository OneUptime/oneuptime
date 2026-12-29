-- The labels an alert state and an incident state are only for (#13775): the steps of a certificate's
-- renewal are offered on the alerts and incidents that carry one of them, and on no other. A state
-- without a row here is offered on all of them, as every state was before. Both tables are new and
-- empty, so their keys and indexes are made at once.
CREATE TABLE IF NOT EXISTS public."AlertStateOnlyForLabel" (
    "alertStateId" uuid NOT NULL
        REFERENCES public."AlertState" ("_id") ON UPDATE CASCADE ON DELETE CASCADE,
    "labelId" uuid NOT NULL
        REFERENCES public."Label" ("_id") ON UPDATE CASCADE ON DELETE CASCADE,
    PRIMARY KEY ("alertStateId", "labelId")
);

CREATE INDEX IF NOT EXISTS "IDX_ou_alert_state_only_for_label"
    ON public."AlertStateOnlyForLabel" ("labelId");

CREATE TABLE IF NOT EXISTS public."IncidentStateOnlyForLabel" (
    "incidentStateId" uuid NOT NULL
        REFERENCES public."IncidentState" ("_id") ON UPDATE CASCADE ON DELETE CASCADE,
    "labelId" uuid NOT NULL
        REFERENCES public."Label" ("_id") ON UPDATE CASCADE ON DELETE CASCADE,
    PRIMARY KEY ("incidentStateId", "labelId")
);

CREATE INDEX IF NOT EXISTS "IDX_ou_incident_state_only_for_label"
    ON public."IncidentStateOnlyForLabel" ("labelId");
