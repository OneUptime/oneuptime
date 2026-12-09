import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Whether the master admins are emailed the week of OneUptime Health on
 * Monday mornings (#12801): a switch on the one settings row, with no
 * default, which Postgres adds without rewriting the table. Null reads as
 * nobody chose yet: on for a self-hosted server, off on OneUptime Cloud.
 * The schema drift check holds it to the model.
 */
export class AddWeeklyHealthDigest1809212010000 implements MigrationInterface {
  public name: string = "AddWeeklyHealthDigest1809212010000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "isWeeklyHealthDigestOn" boolean`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "isWeeklyHealthDigestOn"`,
    );
  }
}
