-- OneUptime Rust baseline PostgreSQL schema (`0000_baseline.sql`).
-- Auto-skipped on existing Node-era databases that already contain historical rows in `migrations`.
-- Matches core OneUptime tables plus the native PostgreSQL durable job queue (`ou_jobs`).

CREATE TABLE IF NOT EXISTS "migrations" (
    "id" SERIAL PRIMARY KEY NOT NULL,
    "timestamp" BIGINT NOT NULL,
    "name" VARCHAR NOT NULL
);

CREATE TABLE IF NOT EXISTS "DataMigrations" (
    "_id" UUID PRIMARY KEY NOT NULL,
    "createdAt" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    "updatedAt" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    "deletedAt" TIMESTAMPTZ NULL,
    "version" INT4 NOT NULL DEFAULT 1,
    "name" VARCHAR(100) NOT NULL,
    "executed" BOOLEAN NOT NULL DEFAULT FALSE,
    "executedAt" TIMESTAMPTZ NULL
);

CREATE TABLE IF NOT EXISTS "InstanceTokenSigningKey" (
    "_id" UUID PRIMARY KEY NOT NULL,
    "signingKey" VARCHAR(128) NOT NULL,
    "createdAt" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    "updatedAt" TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS "Project" (
    "_id" UUID PRIMARY KEY NOT NULL,
    "createdAt" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    "updatedAt" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    "deletedAt" TIMESTAMPTZ NULL,
    "version" INT4 NOT NULL DEFAULT 1,
    "name" VARCHAR(100) NOT NULL,
    "slug" VARCHAR(100) NOT NULL UNIQUE
);

CREATE TABLE IF NOT EXISTS "User" (
    "_id" UUID PRIMARY KEY NOT NULL,
    "createdAt" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    "updatedAt" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    "deletedAt" TIMESTAMPTZ NULL,
    "version" INT4 NOT NULL DEFAULT 1,
    "email" VARCHAR(100) NULL UNIQUE,
    "name" VARCHAR(100) NULL,
    "password" VARCHAR(500) NULL,
    "passwordSalt" VARCHAR(100) NULL,
    "isMasterAdmin" BOOLEAN NOT NULL DEFAULT FALSE
);

CREATE TABLE IF NOT EXISTS "ou_jobs" (
    "id" BIGSERIAL PRIMARY KEY NOT NULL,
    "queue" VARCHAR(100) NOT NULL,
    "payload" JSONB NOT NULL,
    "status" VARCHAR(32) NOT NULL DEFAULT 'queued',
    "priority" INT4 NOT NULL DEFAULT 0,
    "attempts" INT4 NOT NULL DEFAULT 0,
    "max_attempts" INT4 NOT NULL DEFAULT 5,
    "idempotency_key" VARCHAR(200) NULL,
    "available_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    "locked_by" VARCHAR(128) NULL,
    "lease_expires_at" TIMESTAMPTZ NULL,
    "last_error" TEXT NULL,
    "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS "ou_job_dead_letters" (
    "id" BIGSERIAL PRIMARY KEY NOT NULL,
    "original_job_id" BIGINT NOT NULL,
    "queue" VARCHAR(100) NOT NULL,
    "payload" JSONB NOT NULL,
    "attempts" INT4 NOT NULL,
    "last_error" TEXT NULL,
    "failed_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS "ou_cron_leases" (
    "job_name" VARCHAR(200) PRIMARY KEY NOT NULL,
    "owner_id" VARCHAR(128) NOT NULL,
    "lease_expires_at" TIMESTAMPTZ NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
