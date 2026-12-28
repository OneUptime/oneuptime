-- contract: unused since 17.0.0
-- Drops the unused ou_mcp_audit_log table created by earlier unreleased builds.
-- MCP tool invocations are tracked via metrics (oneuptime.mcp.tool.call) and mutations are recorded in the audit log.
DROP TABLE IF EXISTS public."ou_mcp_audit_log";
