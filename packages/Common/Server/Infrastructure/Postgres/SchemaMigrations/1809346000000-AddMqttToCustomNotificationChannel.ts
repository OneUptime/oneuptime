import { MigrationInterface, QueryRunner } from "typeorm";

export class AddMqttToCustomNotificationChannel1809346000000
  implements MigrationInterface
{
  public name: string = "AddMqttToCustomNotificationChannel1809346000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" ADD "transport" character varying(100) NOT NULL DEFAULT 'http'`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" ADD "mqttBrokerUrl" text`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" ADD "mqttTopicTemplate" character varying(500)`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" ADD "mqttQos" integer DEFAULT '1'`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" ADD "mqttRetain" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" ADD "mqttClientIdPrefix" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" ADD "mqttUsername" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" ADD "mqttPassword" text`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" ADD "mqttClientCertPem" text`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" ADD "mqttClientKeyPem" text`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" ADD "mqttCaCertPem" text`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" ALTER COLUMN "webhookUrl" DROP NOT NULL`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" ALTER COLUMN "webhookUrl" SET NOT NULL`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" DROP COLUMN "mqttCaCertPem"`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" DROP COLUMN "mqttClientKeyPem"`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" DROP COLUMN "mqttClientCertPem"`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" DROP COLUMN "mqttPassword"`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" DROP COLUMN "mqttUsername"`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" DROP COLUMN "mqttClientIdPrefix"`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" DROP COLUMN "mqttRetain"`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" DROP COLUMN "mqttQos"`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" DROP COLUMN "mqttTopicTemplate"`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" DROP COLUMN "mqttBrokerUrl"`,
    );
    await queryRunner.query(
      `ALTER TABLE "CustomNotificationChannel" DROP COLUMN "transport"`,
    );
  }
}
