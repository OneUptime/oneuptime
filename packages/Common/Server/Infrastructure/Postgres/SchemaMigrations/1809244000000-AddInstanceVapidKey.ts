import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered into
 * this change's block.
 *
 * The browser push key pair an installation makes for itself when neither
 * VAPID_PUBLIC_KEY nor VAPID_PRIVATE_KEY is set (#12843), in one row
 * (InstanceVapidKey). The table starts empty: the first OneUptime process to
 * start writes its row (InstanceVapidKeyService), and an installation whose
 * environment sets the keys never does.
 */
export class AddInstanceVapidKey1809244000000 implements MigrationInterface {
  public name: string = "AddInstanceVapidKey1809244000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "InstanceVapidKey" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "publicKey" text NOT NULL, "privateKey" text NOT NULL, CONSTRAINT "PK_2ab317d895fa41dc7110ad51b21" PRIMARY KEY ("_id"))`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(`DROP TABLE "InstanceVapidKey"`);
  }
}
