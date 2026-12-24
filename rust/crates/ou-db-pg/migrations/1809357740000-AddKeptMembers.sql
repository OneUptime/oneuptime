-- On a server without Valkey, the sets that must outlive its process are kept here, such as the
-- recorded sessions that were erased (ou_db_pg::kept_values, #17582): each member until its time
-- is over.
CREATE TABLE IF NOT EXISTS public."ou_kept_members" (
    "key" text NOT NULL,
    "member" text NOT NULL,
    "expires_at" timestamp with time zone NOT NULL,
    PRIMARY KEY ("key", "member")
);
