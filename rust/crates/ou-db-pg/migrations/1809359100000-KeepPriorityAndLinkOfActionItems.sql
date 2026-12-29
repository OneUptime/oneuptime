-- How much a postmortem's action item matters (IncidentPostmortemActionItem.priority: High, Medium or
-- Low) and where its work is tracked (IncidentPostmortemActionItem.link: the http or https address of
-- its issue or task in a tracker such as Jira or ServiceNow), for #16786. Both are empty for the action
-- items there are.
-- A nullable column with no default is added without rewriting the table.
ALTER TABLE public."IncidentPostmortemActionItem"
    ADD COLUMN IF NOT EXISTS "priority" character varying(100),
    ADD COLUMN IF NOT EXISTS "link" text;
