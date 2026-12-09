import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with TypeORM migration:generate, and numbered after the last
 * registered migration.
 *
 * ExternalMcpServer.toolCallTimeoutInSeconds (issue #13148): optional
 * per-server timeout (in seconds, 1-3600) for one External MCP tools/call
 * request. Null leaves the server on the deployment's
 * EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS default (5 minutes out of the box).
 *
 * Adding a nullable integer column with no default rewrites no rows and holds
 * the table lock for an instant (Docs/migrations/README.md).
 */
export class AddExternalMcpServerToolCallTimeout1809189530000
  implements MigrationInterface
{
  public name: string = "AddExternalMcpServerToolCallTimeout1809189530000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "ExternalMcpServer" ADD "toolCallTimeoutInSeconds" integer`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "ExternalMcpServer" DROP COLUMN "toolCallTimeoutInSeconds"`,
    );
  }
}
