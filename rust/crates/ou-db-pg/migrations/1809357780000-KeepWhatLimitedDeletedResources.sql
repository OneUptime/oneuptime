-- What kept the telemetry of a deleted service, host or monitor from somebody: whether it had an
-- owner, and the labels it carried (ou_db_pg::deleted_resource_limits, #18735). The telemetry is
-- kept longer than the row of the resource, and its owners and labels go with that row. So a line
-- here refers to neither the resource nor a label by a foreign key. It goes with its project, and
-- once no telemetry of the resource can be left.
CREATE TABLE IF NOT EXISTS public."ou_deleted_resources" (
    "resource_id" uuid PRIMARY KEY,
    "project_id" uuid NOT NULL REFERENCES public."Project" ("_id") ON DELETE CASCADE,
    -- The table the resource was in.
    "kind" text NOT NULL,
    "was_owned" boolean NOT NULL,
    "deleted_at" timestamptz NOT NULL DEFAULT now(),
    UNIQUE ("project_id", "resource_id")
);

CREATE TABLE IF NOT EXISTS public."ou_deleted_resource_labels" (
    "resource_id" uuid NOT NULL
        REFERENCES public."ou_deleted_resources" ("resource_id") ON DELETE CASCADE,
    "label_id" uuid NOT NULL,
    PRIMARY KEY ("resource_id", "label_id")
);
