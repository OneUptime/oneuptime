import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #12209) after the
 * decorators below came off the models. Each is a single-column index -
 * "projectId" on most of these tables, a parent's id on the rest - whose
 * column leads a composite or a unique key of the same table (and two of
 * InventoryItem's composites, which lead its longer ones): Postgres reads the
 * longer index for that column equal to a value - the app's reads, a sort by
 * it, and the delete of a project or of the parent (ON DELETE CASCADE) - so
 * each cost an index entry on every insert and every update that is not HOT,
 * and its own vacuum and memory, for nothing. Where the longer index is one a
 * migration owns or names by hand, which may be partial, the shorter one
 * stays (IncomingCallPolicy's "routingPhoneNumber").
 *
 * Dropped online (DROP INDEX CONCURRENTLY), outside a transaction: a plain
 * DROP INDEX takes ACCESS EXCLUSIVE on its table and queues every read and
 * write behind it. Safe to run again after a stop part way: an index already
 * gone is left gone. DropRedundantIndexesPostgres plans each read these
 * served, on Postgres, before and after; RedundantIndexesGuard keeps new
 * ones out of the models.
 */
export class DropIndexesLeadingAnotherIndex1809188780000
  implements MigrationInterface
{
  public name: string = "DropIndexesLeadingAnotherIndex1809188780000";

  // DROP INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_9282bdc00276db13fd8598f91b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_00d2f503174bf201abc6e77afd"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5ae5bbb0c93c048b0b76b1d426"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_bf4e9cce4fbc4f0ecafd55ff16"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_55b86a79c8d0a83f0f5310af10"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0ba6ae746a1497c4206e0fe43e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fcc7f4bc83564a8c7885233f6e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ae65515f6441c05aa0ed907ddf"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_60b5313c39ef5130dadda1a24e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_20216ec3277986d5ae08fd97bb"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fd63bd3b519ced2c486cf543e0"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8e656f0acdfb4d6c1b9ba6e8cf"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e22ae9b0a967fb6543ff8c301f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_800ec09eb585cdb5e4c643ef51"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d1afd6e851e572876c3c9f0814"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ebde3cca51a976cf8f2945f587"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_db5c8abce7bd56eddd57902020"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_31508550a088ba2cc843a6c90c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ff1320357cbe3d5a1dc7f1e268"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_520d345965957dcf8e57197827"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_da881ec7c4c22ca15813941e8d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_7085ca5bd6759244658ae92c61"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3571be7455fdedb73e9f506bc5"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_db1783158a23bd20dbebaae56e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d7680ac82b732f9cae73354ec5"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a031dd77eae1f84dbb90bd116a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0e83f8e1b994bf8c4b40a93de0"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c9e37f1b2bef23b32728bfdb3c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_029d4cde201042e86c02d2456d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e1a95cac5e223bc87f6ddd3442"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8659f71bad567d47b495dd4c6f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_423b6adb0bf7889d961a342178"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6076e48ca00897ca66fdde326b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_08650232584ce028fd78402ec6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c16558ff995b841f3874414c1c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_57fa259840e528dbfd0e8bff28"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2cae9e63c4b51091f8c6ac5b13"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f0d9fa0c6d7aee91c12d604ff7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_9f09c434d86234d067aacdbebb"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c13d3b043b6ff5b1f6b3875e7c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_55b908ff54796e52649bc674db"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b48e3f4f68d1e87a11e80288e8"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0bb390eced5f2ad83ebe9e3f89"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_658398f4f8df74f7e7e52da917"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5c0e3f7e33ecb7bfe48a931f56"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a67f679e596c546d6f8d4e2152"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_1dc3a5608c83a04069eae15968"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c6b3b8eb0f50b6b75084d6a847"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e1a1ba85edda82690ecc0119e3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_85a3903c05939d0e6faf7dc30e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_9621e9bcc51de9020a80cbc2a3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6cd03329fe875288a708b233b4"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_7e634b27917c3b9e8097825843"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_235da136e89f602c2f8e85704b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_491a7d288d0f1654c45bd3e6b4"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_066bde27ba1bd36d84c76a90a3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e57b7bc99f03f67c8ad7a1eec2"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_591eb5cdcff159dcb1a9114022"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_50bf8a8181ba511f8ed271ef99"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3979506b4c309d926591592b4d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_46e791b3b6a3b0aa95d5ed6cc1"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_56df06c8c9d57cab4b6f1dd8c2"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8d4fa944839a3ac0132d947985"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_1f1d1701fa0de59e432d97c035"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_34a4c35e0d7afe6f023825a68c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b90372080d960faef31825d386"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6ef1ad0d078ae9f9056686bd78"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8fcc617a6fc021aa036f629d09"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0d9a66f2450af828abeec03911"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_616e525fa781071484551fd1c9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_374a1cdf32244bee064804e772"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2956e682707ccc12e39a84a105"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f61243d7350fdf08ff36fa1e99"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_cad804611b20c69d1f0a787712"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8be4ae9090dcd46257fb7f08c6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d3f5ad66411f709c48aff79cfd"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_77e070ebdb26594aa4c603d97b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_93ae9705b1227da14af5186927"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8f84da69ccc64e41449a5e5820"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0a04c55b9d10342eb173584517"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3ad5964291f8d910e5cbf9e89e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_923a7fcd4e3f818309d1bbfeaf"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3acf46cc10b9ad9b765096cc72"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3304f6727fda9ac02b1cf2bf85"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fee43e1ac4ff94f40b34e3e57c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_cfd5c58b1da0f125d89e18e0bc"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_548d344a8aacbfcfe9c7e976d2"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b16b7affeb5793ecd3dc58c4a6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_41fd8c9c97f80d05bae045482d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_1d4da971fa85b01185a764f9d8"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f0218b0032b7103d501980fbfa"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4997c60171c1555d40567ce84d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_dc0715c0c733c0805a4ed7e494"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_902a621ef1760445751bdcecbc"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6197a0aa9b95cd273c3d948a35"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3e4497f3092a3fdf141cd73fe2"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_bd531d8a2f001c574356f38ed9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_82ee3b6363b0299cc2dee56db3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_bd424d8c3f20608b2f26de6b49"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_1501f8e5250b307428b4c04b2b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b728d6bd1261520f23327aa5ec"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_eff6289e3c5a0fbfe1cba7d139"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4a91e85b9a0d3a2fd0b730421a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a327d17c8135514737bd703755"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2e58512f72e3cc5b73b376f73a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_cd51acf68bb52fabfc94a8a74f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c74b4e122cc1ea60e61c36facf"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5e2fab18f49233aebff2f5f11d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f978c1f474e6e6ab22349f4457"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_463e6e1a286ee2613f3b1a2422"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6a690e73b1eacbf97169b0ab32"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3d279e530067f599f3186e3821"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a29b8b2b7a64698950c4834be4"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_067ab123dfc4a8eeccacce3b01"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c46e7cd584085573c357955389"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_28e610fcf770d3cc268b8a8197"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_153e1d32a4e87698b683c38d2f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_57304bde1da0266fc24f840768"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_32bad121c94b4024f2b42c56e6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_29af133735101b0ac1675735d9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_663c6648b4a890365e43123643"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3b7a4758f708f63c79362e1ff7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_57a31fb2a5e4caa223d2506a4e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4059dd569d6a482062352bf266"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5e9c5a7393ac9aa477d625de67"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_59e7f6a43dbc5ee54e1a1aaaaf"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_108bc892d2286530777950f9b6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b1c3db1872450405237eb18097"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c7d31905a3916c8bf3ccdfdae7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e1311a9a949eaa4d6ee8b7323d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_408324d3635a826538a792422f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6aa9a6b46f8e044d722da8f5a7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_652e181523fa7ba5c037c4eb8d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_77a31f9315d4bc8b9d3b47f7ff"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_623c7daa692134c601105665df"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a895b946fccb109dedd55b85f6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_876dd05e0dfc64219ef5df241c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6e077edf69e56cf94c70ef3be7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_845615b7a78b902f6182a1903f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b2f765ef1b178c3570d34805bb"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b5a553b85f0ba27c772cd526aa"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b5ee8dde39cc07c8835ce9dfba"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b50cbc86765a0ba89132442430"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_09e5dc09556f7abf35215ab71c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_9a821b820d94deb172f93a506c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3121fc1c68842c4a441afdeed7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_11fd871444fb770c0121dd83d2"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d2c537c48f568d5d65f5ce9089"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_9ab9491b47f5670e412bda3bf7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_7148656e949c5a849392512eed"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_956d9a8eedd44e1199541f7c07"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_11fd7883c4620ced021c6a2d01"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_04c185859f826b7ebed95856d4"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_aa63a88400669a8862180c81d6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a7cca3198dddafded2adfdc85b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fa8e481d65cefd8a92ce04a576"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_658112b6de186062f4d191faee"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_629dc8071197ba50e4f8742ea6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_893a91b9d9cabd31e405359aef"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0987180e2095390dd8733ba9a9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5016e0f279409add622d2d481b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_30326e8c66d3263545da0ffdcb"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5ded479a4e1d523c0a0373a3fd"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_729bbd1df03a802af9d3136bf9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d76fe1fcf854d9f0de25203b32"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_53677404a91008b1c31f9761e4"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_08c74ffb60882b70370e62c8b9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d1e5cf3917508be5862caa432a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2f81321f05ae2fc1cce7e55eb5"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_adfbda40ca0bd3cf0ec2901626"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_895894a59da020039789524600"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_68013570ecc001a84b85011663"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_085717f1cebeca81bd6591e6b9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d70153071a021b9bbc5eda290b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_da49f8a61373d6a959338d63b6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a38014b2088f0924a4e4c662cd"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_7e21fb8952b9490fabc6916666"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fe388425e208479e78bfd9424c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_427a1aa3299db01aef8f6f67f7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ecffb189613e545106d672202d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_9e0acd212aacbf12d23e33d951"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a91b4d1fe8ec7f32f0f5845c6f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_981bd6fb0e9a8913097e66f479"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_7dd500f0809402bba84dd0980a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_7ab6f0fd1e8bd5f14197d5bd0b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_66c83bcabc2cb611eff1535324"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f23ea7e7c28066d8c783459541"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3a886ce7cfd86035a09cf93719"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f757dffa1b5d554189af385c9f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e6b52a9b00112194b1c22ad6fa"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d8a4d63af86e165f335684da69"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_62f1efa2c0fa2192d5fb721498"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_88551e4286492ab169737af89a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_472d0ef94e7e1b93c088453f60"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_ede02ca0e8e78b514bd5dd98bb"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0220ebb73c526d0a1925acda64"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_cfa825ed6eb0d0980ba25780ef"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_618bcd9015c257b0727df36fd1"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6a4095ee3d04454071816a5bad"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_1d5265d1f3ca2f8b8e461e4998"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a65ce9b11b2d7bde123aa7633f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5517a8f733ab84dbccf2365db1"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e0c45b9ba88d7f61cf3dbb527e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_70e8807aa1d4903997dd15c6ea"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c13ffb9268e57ed7843ecb46a2"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_939eb20c04210645d0efe1201e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0090a8e02f4b93969881c8cab0"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3c718041c4ce139655e1247255"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2cd0448bd761614d9fa16bc672"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_121cbf49517f79210f86208b1a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0a065bd2b37aa1faecba0ca73b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d8c4476e7f18b58ae724bc43c7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d9a4b1d48b2eaefefb8f5dceb7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5d293a0a28ae8b189814761e9b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0723d49dfb7b29c8f787755673"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_27d84c74c31e7653fc77cab8cc"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c475b10e05707e6fd023ce837d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_743f3cfb5c7170f50de2159c3f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b9b04eb32e1e2b49131fdf3dd6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_1251fb7d4a4bf8586f2bd1528e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_967c33f7bce5de522c1d1a80e7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e9a1186a29ab1b4c23a3927470"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_961199ad1e45039ed116b7c642"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_15c0896cd115d3fc0fbaf49717"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6a98e42d8df3ba84bd0f79da55"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_69b1659abafe656563259784d0"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_217b295d5882faa6cf3418ed81"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c91667a9460ccd2fa64a429999"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5064c0bdc8ff238952f9a2acf4"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_5670be95a9496b9380b7c0d793"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a87518833c744b2df4324b61a6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6c3dc31b09a96d81982a472e22"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_759c911e8d0c7d3a3b700602da"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2df87085cb6c05a5c1b85161e0"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_921ac246c65ba87c849ca8a475"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a7bbd5c2931e3c184188f27933"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c2b47a48249c76e26d7dc0f047"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2f21bd83a4fc7441102a280ab6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8bff5303b7047212ee6e668336"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_3310c3a807a7e8bca9d1bd8e0e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_e10130843e508e58d565f11d2f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d4b13528fcc7918ea8b96e224b"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_31c667da9702b73b9b14dde9f8"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_be7667908537bf39191c74efa6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_aaa6f86f8051e665c5f89e2d50"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f6f33a193e706fd33bf73a082d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_30e45da79b4fbdc37c1024dd1c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4645cc7f80367417846c0e7b3f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_331aa5398b81014cf1b3e294ff"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_800af5b4ac2180cc4ade32718c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_818a93df19196a047511267990"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_6b1211cc61e48756cefba68cf3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2d4a3bf23423c3d5935001b4b6"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_dd0b26675d2627a874fde6c922"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_f38346a69539fb7a363ee39e69"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_298c9f71f35578ee46e7ec83d5"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_b3aeaf55267197414c6ed72cc1"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_606609de82e5bd853742350453"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4ef87ccb23f969b55dea705745"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_143b024cdbebffa620fc21b54f"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_0f213abd1cc56b8b3b1dd18a11"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4bb2eeba1479a85aaec28352d7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_24dbe2aac2f22edb6fa1e3ea8a"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4780aa79cfcb70140d25685ead"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_59ea9279ec8500b77e649a2e8e"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c066bdc7849e2d4d73d5f11be7"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_1a56522d2f40a8a975f868364d"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_1c9ef53c1d22b58d602fa32b81"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4994cd04a5e4794b3d61b2e6e5"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_d338133d1cae58344006229440"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_7f0fc9402b8d4151c46e3015a3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_53aece038f89715e4993a0b5cb"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c34de34210a7892aab888c4358"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_fa05afba2fc95a53f9f9a700e9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_4b041d805a5d1143fbcd43b363"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_759981eca0cf5671ff6f3bba80"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_22145664f23a7b74a79869114c"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_c438c3c1b3fd25893f905db6b3"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_a801450828b245c04caa1903bb"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_2ae4bc5b89abee188172985d93"`,
    );
  }

  /*
   * TypeORM reverts a migration inside a transaction whatever its
   * `transaction` says, where an index cannot be built online, so each
   * build is a plain one, as generated.
   */
  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE INDEX "IDX_2ae4bc5b89abee188172985d93" ON "UserNotificationEmailRollupBatch" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a801450828b245c04caa1903bb" ON "UserNotificationEmailRollupItem" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c438c3c1b3fd25893f905db6b3" ON "VercelMarketplaceConnection" ("marketplaceSubscriptionId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_22145664f23a7b74a79869114c" ON "WorkspaceUserGroup" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_759981eca0cf5671ff6f3bba80" ON "AlertVideoCall" ("alertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4b041d805a5d1143fbcd43b363" ON "IncidentVideoCall" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_fa05afba2fc95a53f9f9a700e9" ON "WorkspaceNotificationRuleOwningTeam" ("workspaceNotificationRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c34de34210a7892aab888c4358" ON "DashboardOwnerUser" ("dashboardId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_53aece038f89715e4993a0b5cb" ON "DashboardOwnerTeam" ("dashboardId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_7f0fc9402b8d4151c46e3015a3" ON "Dashboard" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d338133d1cae58344006229440" ON "ServiceLevelObjectiveOwnerTeam" ("serviceLevelObjectiveId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4994cd04a5e4794b3d61b2e6e5" ON "ServiceLevelObjectiveOwnerUser" ("serviceLevelObjectiveId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_1c9ef53c1d22b58d602fa32b81" ON "ServiceLevelObjectiveErrorBudgetPolicyTier" ("serviceLevelObjectiveId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_1a56522d2f40a8a975f868364d" ON "ScheduledMaintenanceMeasurementValue" ("scheduledMaintenanceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c066bdc7849e2d4d73d5f11be7" ON "ScheduledMaintenanceMeasurement" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_59ea9279ec8500b77e649a2e8e" ON "AlertMeasurementValue" ("alertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4780aa79cfcb70140d25685ead" ON "AlertMeasurement" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_24dbe2aac2f22edb6fa1e3ea8a" ON "IncidentMeasurementValue" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4bb2eeba1479a85aaec28352d7" ON "IncidentMeasurement" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0f213abd1cc56b8b3b1dd18a11" ON "IncidentEpisodeOnCallRuleOwningTeam" ("incidentEpisodeOnCallRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_143b024cdbebffa620fc21b54f" ON "IncidentOwnerRuleOwningTeam" ("incidentOwnerRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4ef87ccb23f969b55dea705745" ON "IncidentOnCallRuleOwningTeam" ("incidentOnCallRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_606609de82e5bd853742350453" ON "IncidentEpisodeOwnerTeam" ("incidentEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b3aeaf55267197414c6ed72cc1" ON "IncidentEpisodeOwnerUser" ("incidentEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_298c9f71f35578ee46e7ec83d5" ON "IncidentEpisodeRoleMember" ("incidentEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f38346a69539fb7a363ee39e69" ON "IncidentAlert" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_dd0b26675d2627a874fde6c922" ON "IncidentEpisodeMember" ("incidentEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2d4a3bf23423c3d5935001b4b6" ON "AlertEpisodeOnCallRuleOwningTeam" ("alertEpisodeOnCallRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6b1211cc61e48756cefba68cf3" ON "AlertOnCallRuleOwningTeam" ("alertOnCallRuleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_818a93df19196a047511267990" ON "AlertEpisodeOwnerTeam" ("alertEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_800af5b4ac2180cc4ade32718c" ON "AlertEpisodeOwnerUser" ("alertEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_331aa5398b81014cf1b3e294ff" ON "AlertEpisodeMember" ("alertEpisodeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4645cc7f80367417846c0e7b3f" ON "AlertOwnerUser" ("alertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_30e45da79b4fbdc37c1024dd1c" ON "AlertOwnerTeam" ("alertId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f6f33a193e706fd33bf73a082d" ON "ScheduledMaintenanceTemplateOwnerUser" ("scheduledMaintenanceTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_aaa6f86f8051e665c5f89e2d50" ON "ScheduledMaintenanceTemplateOwnerTeam" ("scheduledMaintenanceTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_be7667908537bf39191c74efa6" ON "InventoryItemRelationship" ("projectId", "fromEntityKey") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_31c667da9702b73b9b14dde9f8" ON "InventoryItemRelationship" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d4b13528fcc7918ea8b96e224b" ON "TelemetryDsym" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e10130843e508e58d565f11d2f" ON "TelemetrySourceMap" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3310c3a807a7e8bca9d1bd8e0e" ON "TelemetryException" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8bff5303b7047212ee6e668336" ON "TelemetryIngestionTeamLabelBudget" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2f21bd83a4fc7441102a280ab6" ON "TelemetryIngestionKeyRefusal" ("telemetryIngestionKeyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c2b47a48249c76e26d7dc0f047" ON "RunbookOwnerUser" ("runbookId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a7bbd5c2931e3c184188f27933" ON "RunbookOwnerTeam" ("runbookId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_921ac246c65ba87c849ca8a475" ON "WorkflowOwnerUser" ("workflowId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2df87085cb6c05a5c1b85161e0" ON "WorkflowOwnerTeam" ("workflowId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_759c911e8d0c7d3a3b700602da" ON "WorkflowVersion" ("workflowId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6c3dc31b09a96d81982a472e22" ON "WorkflowLog" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a87518833c744b2df4324b61a6" ON "Workflow" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5670be95a9496b9380b7c0d793" ON "TelemetryUsageBilling" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5064c0bdc8ff238952f9a2acf4" ON "TeamPermission" ("teamId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c91667a9460ccd2fa64a429999" ON "TeamCustomRole" ("teamId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_217b295d5882faa6cf3418ed81" ON "StatusPageSubscriber" ("statusPageId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_69b1659abafe656563259784d0" ON "StatusPageOwnerUser" ("statusPageId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6a98e42d8df3ba84bd0f79da55" ON "StatusPageOwnerTeam" ("statusPageId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_15c0896cd115d3fc0fbaf49717" ON "WorkspaceHomeChoice" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_961199ad1e45039ed116b7c642" ON "ServiceOwnerUser" ("serviceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e9a1186a29ab1b4c23a3927470" ON "ServiceOwnerTeam" ("serviceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_967c33f7bce5de522c1d1a80e7" ON "ScheduledMaintenanceOwnerUser" ("scheduledMaintenanceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_1251fb7d4a4bf8586f2bd1528e" ON "ScheduledMaintenanceOwnerTeam" ("scheduledMaintenanceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b9b04eb32e1e2b49131fdf3dd6" ON "RecommendationDismissal" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_743f3cfb5c7170f50de2159c3f" ON "EnterpriseLicenseInstance" ("enterpriseLicenseId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c475b10e05707e6fd023ce837d" ON "AIInsight" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_27d84c74c31e7653fc77cab8cc" ON "AIAgentOwnerUser" ("aiAgentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0723d49dfb7b29c8f787755673" ON "AIAgentOwnerTeam" ("aiAgentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5d293a0a28ae8b189814761e9b" ON "ProbeOwnerUser" ("probeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d9a4b1d48b2eaefefb8f5dceb7" ON "ProbeOwnerTeam" ("probeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d8c4476e7f18b58ae724bc43c7" ON "IncomingCallPolicyPhoneNumber" ("incomingCallPolicyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0a065bd2b37aa1faecba0ca73b" ON "IncomingCallPolicyOwnerUser" ("incomingCallPolicyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_121cbf49517f79210f86208b1a" ON "IncomingCallPolicyOwnerTeam" ("incomingCallPolicyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2cd0448bd761614d9fa16bc672" ON "UserOnCallShiftReminderLog" ("userId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3c718041c4ce139655e1247255" ON "UserOnCallShiftReminder" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0090a8e02f4b93969881c8cab0" ON "ScheduledMaintenanceExternalCalendar" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_939eb20c04210645d0efe1201e" ON "UserOnCallCalendarFeed" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c13ffb9268e57ed7843ecb46a2" ON "OnCallDutyPolicyScheduleOwnerUser" ("onCallDutyPolicyScheduleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_70e8807aa1d4903997dd15c6ea" ON "OnCallDutyPolicyScheduleOwnerTeam" ("onCallDutyPolicyScheduleId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e0c45b9ba88d7f61cf3dbb527e" ON "OnCallDutyPolicyOwnerUser" ("onCallDutyPolicyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5517a8f733ab84dbccf2365db1" ON "OnCallDutyPolicyOwnerTeam" ("onCallDutyPolicyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a65ce9b11b2d7bde123aa7633f" ON "MonitorOwnerUser" ("monitorId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_1d5265d1f3ca2f8b8e461e4998" ON "MonitorOwnerTeam" ("monitorId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6a4095ee3d04454071816a5bad" ON "MonitorGroupOwnerUser" ("monitorGroupId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_618bcd9015c257b0727df36fd1" ON "MonitorGroupOwnerTeam" ("monitorGroupId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_cfa825ed6eb0d0980ba25780ef" ON "SecurityEntityRisk" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0220ebb73c526d0a1925acda64" ON "SecurityAutomaticResponseAction" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ede02ca0e8e78b514bd5dd98bb" ON "SecurityBlockEnforcement" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_472d0ef94e7e1b93c088453f60" ON "SecurityBlock" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_88551e4286492ab169737af89a" ON "SecurityUserErasureRequest" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_62f1efa2c0fa2192d5fb721498" ON "SecurityProtectedEntity" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d8a4d63af86e165f335684da69" ON "DataAlert" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e6b52a9b00112194b1c22ad6fa" ON "DataAssetLineage" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f757dffa1b5d554189af385c9f" ON "DataPipelineOwnerTeam" ("dataPipelineId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3a886ce7cfd86035a09cf93719" ON "DataPipelineOwnerUser" ("dataPipelineId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f23ea7e7c28066d8c783459541" ON "DataAssetOwnerTeam" ("dataAssetId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_66c83bcabc2cb611eff1535324" ON "DataAssetOwnerUser" ("dataAssetId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_7ab6f0fd1e8bd5f14197d5bd0b" ON "DataReconciliation" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_7dd500f0809402bba84dd0980a" ON "DataWarehouseJob" ("dataStoreId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_981bd6fb0e9a8913097e66f479" ON "DataDashboard" ("dataBiConnectionId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a91b4d1fe8ec7f32f0f5845c6f" ON "DataBiConnection" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_9e0acd212aacbf12d23e33d951" ON "DataProduct" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ecffb189613e545106d672202d" ON "DataPipelineRun" ("dataPipelineId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_427a1aa3299db01aef8f6f67f7" ON "DataPipeline" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_fe388425e208479e78bfd9424c" ON "DataCheck" ("dataAssetId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_7e21fb8952b9490fabc6916666" ON "DataAssetUsage" ("dataAssetId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a38014b2088f0924a4e4c662cd" ON "DataAssetUsage" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_da49f8a61373d6a959338d63b6" ON "DataAsset" ("dataStoreId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d70153071a021b9bbc5eda290b" ON "DataAsset" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_085717f1cebeca81bd6591e6b9" ON "DataSecurityResidencyRule" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_68013570ecc001a84b85011663" ON "DataSecurityComplianceSetting" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_895894a59da020039789524600" ON "DataSecurityCheckSetting" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_adfbda40ca0bd3cf0ec2901626" ON "DataSecurityCustomDataType" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2f81321f05ae2fc1cce7e55eb5" ON "DataSecurityAiDecision" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d1e5cf3917508be5862caa432a" ON "DataSecurityAiProposal" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_08c74ffb60882b70370e62c8b9" ON "DataSecurityIssuePullRequest" ("dataSecurityIssueId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_53677404a91008b1c31f9761e4" ON "DataSecurityIssue" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d76fe1fcf854d9f0de25203b32" ON "DataSecurityFlow" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_729bbd1df03a802af9d3136bf9" ON "DataStoreOwnerTeam" ("dataStoreId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5ded479a4e1d523c0a0373a3fd" ON "DataStoreOwnerUser" ("dataStoreId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_30326e8c66d3263545da0ffdcb" ON "DataSecurityIdentity" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5016e0f279409add622d2d481b" ON "DataStoreAccess" ("dataStoreId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0987180e2095390dd8733ba9a9" ON "DataStoreAccess" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_893a91b9d9cabd31e405359aef" ON "DataStoreFinding" ("dataStoreId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_629dc8071197ba50e4f8742ea6" ON "DataStoreFinding" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_658112b6de186062f4d191faee" ON "DataSecurityScan" ("dataStoreId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_fa8e481d65cefd8a92ce04a576" ON "DataSecurityScan" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a7cca3198dddafded2adfdc85b" ON "DataStore" ("scanProbeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_aa63a88400669a8862180c81d6" ON "DataStore" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_04c185859f826b7ebed95856d4" ON "SecurityPlaybookRun" ("securityCaseId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_11fd7883c4620ced021c6a2d01" ON "SecurityPlaybook" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_956d9a8eedd44e1199541f7c07" ON "SecurityDetection" ("securityCaseId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_7148656e949c5a849392512eed" ON "SecurityDetection" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_9ab9491b47f5670e412bda3bf7" ON "SecurityCaseEvidence" ("securityCaseId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d2c537c48f568d5d65f5ce9089" ON "SecurityCasePullRequest" ("securityCaseId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_11fd871444fb770c0121dd83d2" ON "SecurityCaseStepCheck" ("securityCaseId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3121fc1c68842c4a441afdeed7" ON "SecurityCaseTask" ("securityCaseId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_9a821b820d94deb172f93a506c" ON "SecurityCaseNote" ("securityCaseId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_09e5dc09556f7abf35215ab71c" ON "SecurityCase" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b50cbc86765a0ba89132442430" ON "SecurityCaseStatus" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b5ee8dde39cc07c8835ce9dfba" ON "SecurityCasePriority" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b5a553b85f0ba27c772cd526aa" ON "ToolImportRun" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b2f765ef1b178c3570d34805bb" ON "SecurityEventConnectionRun" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_845615b7a78b902f6182a1903f" ON "SecurityWatchlistItem" ("securityWatchlistId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6e077edf69e56cf94c70ef3be7" ON "DetectionRuleException" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_876dd05e0dfc64219ef5df241c" ON "IncidentTemplateOwnerUser" ("incidentTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a895b946fccb109dedd55b85f6" ON "IncidentTemplateOwnerTeam" ("incidentTemplateId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_623c7daa692134c601105665df" ON "FormSubmissionMessage" ("formSubmissionId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_77a31f9315d4bc8b9d3b47f7ff" ON "FormSubmissionFollower" ("formSubmissionId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_652e181523fa7ba5c037c4eb8d" ON "IncidentMember" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6aa9a6b46f8e044d722da8f5a7" ON "IncidentOwnerUser" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_408324d3635a826538a792422f" ON "IncidentOwnerTeam" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e1311a9a949eaa4d6ee8b7323d" ON "IncidentPostmortemVersion" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c7d31905a3916c8bf3ccdfdae7" ON "IncidentPostmortemComment" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b1c3db1872450405237eb18097" ON "IncidentPostmortemActionItem" ("incidentId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_108bc892d2286530777950f9b6" ON "IncidentPostmortemActionItem" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_59e7f6a43dbc5ee54e1a1aaaaf" ON "IncidentCustomField" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5e9c5a7393ac9aa477d625de67" ON "StatusPageAnnouncement" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4059dd569d6a482062352bf266" ON "ScheduledMaintenance" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_57a31fb2a5e4caa223d2506a4e" ON "ScheduledMaintenanceState" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3b7a4758f708f63c79362e1ff7" ON "ApiKeyCustomRole" ("apiKeyId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_663c6648b4a890365e43123643" ON "RumProductAnalyticsSavedView" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_29af133735101b0ac1675735d9" ON "RumSessionPin" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_32bad121c94b4024f2b42c56e6" ON "AlertEpisode" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_57304bde1da0266fc24f840768" ON "AlertState" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_153e1d32a4e87698b683c38d2f" ON "RumSessionErasureRequest" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_28e610fcf770d3cc268b8a8197" ON "RumSessionReplayView" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c46e7cd584085573c357955389" ON "ServiceLevelObjective" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_067ab123dfc4a8eeccacce3b01" ON "IncidentPostmortemStatus" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a29b8b2b7a64698950c4834be4" ON "IncidentEpisode" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3d279e530067f599f3186e3821" ON "IncidentState" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6a690e73b1eacbf97169b0ab32" ON "RumApplicationClient" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_463e6e1a286ee2613f3b1a2422" ON "CloudAppRevision" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f978c1f474e6e6ab22349f4457" ON "CloudResourceInstance" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5e2fab18f49233aebff2f5f11d" ON "CloudApp" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c74b4e122cc1ea60e61c36facf" ON "ServerlessFunctionInstance" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_cd51acf68bb52fabfc94a8a74f" ON "RumApplicationOwnerTeam" ("rumApplicationId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2e58512f72e3cc5b73b376f73a" ON "RumApplication" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a327d17c8135514737bd703755" ON "MessageQueueOwnerUser" ("messageQueueId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4a91e85b9a0d3a2fd0b730421a" ON "MessageQueueOwnerTeam" ("messageQueueId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_eff6289e3c5a0fbfe1cba7d139" ON "MessageQueue" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b728d6bd1261520f23327aa5ec" ON "DatabaseServerOwnerUser" ("databaseServerId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_1501f8e5250b307428b4c04b2b" ON "DatabaseServerOwnerTeam" ("databaseServerId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_bd424d8c3f20608b2f26de6b49" ON "DatabaseServerEndpoint" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_82ee3b6363b0299cc2dee56db3" ON "CloudResourceOwnerUser" ("cloudResourceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_bd531d8a2f001c574356f38ed9" ON "CloudResourceOwnerTeam" ("cloudResourceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3e4497f3092a3fdf141cd73fe2" ON "CloudSavingsAction" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6197a0aa9b95cd273c3d948a35" ON "CloudCostRecommendation" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_902a621ef1760445751bdcecbc" ON "CloudTagFinding" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_dc0715c0c733c0805a4ed7e494" ON "CloudCommitment" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_4997c60171c1555d40567ce84d" ON "CloudCostGroup" ("cloudCostViewId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f0218b0032b7103d501980fbfa" ON "CloudAccount" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_1d4da971fa85b01185a764f9d8" ON "ServerlessFunctionOwnerUser" ("serverlessFunctionId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_41fd8c9c97f80d05bae045482d" ON "ServerlessFunctionOwnerTeam" ("serverlessFunctionId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b16b7affeb5793ecd3dc58c4a6" ON "ServerlessFunction" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_548d344a8aacbfcfe9c7e976d2" ON "HostOwnerUser" ("hostId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_cfd5c58b1da0f125d89e18e0bc" ON "HostOwnerTeam" ("hostId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_fee43e1ac4ff94f40b34e3e57c" ON "VMwareResource" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3304f6727fda9ac02b1cf2bf85" ON "VMwareVCenterOwnerUser" ("vmwareVCenterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3acf46cc10b9ad9b765096cc72" ON "VMwareVCenterOwnerTeam" ("vmwareVCenterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_923a7fcd4e3f818309d1bbfeaf" ON "XcpNgResource" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3ad5964291f8d910e5cbf9e89e" ON "XcpNgPoolOwnerUser" ("xcpNgPoolId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0a04c55b9d10342eb173584517" ON "XcpNgPoolOwnerTeam" ("xcpNgPoolId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8f84da69ccc64e41449a5e5820" ON "StorageArrayConnection" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_93ae9705b1227da14af5186927" ON "StorageArrayResource" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_77e070ebdb26594aa4c603d97b" ON "StorageArrayOwnerUser" ("storageArrayId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d3f5ad66411f709c48aff79cfd" ON "StorageArrayOwnerTeam" ("storageArrayId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8be4ae9090dcd46257fb7f08c6" ON "CephResource" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_cad804611b20c69d1f0a787712" ON "CephClusterOwnerUser" ("cephClusterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f61243d7350fdf08ff36fa1e99" ON "CephClusterOwnerTeam" ("cephClusterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2956e682707ccc12e39a84a105" ON "IoTDeviceCredential" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_374a1cdf32244bee064804e772" ON "IoTDevice" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_616e525fa781071484551fd1c9" ON "IoTFleetOwnerUser" ("iotFleetId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0d9a66f2450af828abeec03911" ON "IoTFleetOwnerTeam" ("iotFleetId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8fcc617a6fc021aa036f629d09" ON "DockerSwarmResource" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6ef1ad0d078ae9f9056686bd78" ON "OpenStackProjectNoticeDelivery" ("status") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b90372080d960faef31825d386" ON "OpenStackProjectNoticeDelivery" ("openStackProjectNoticeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_34a4c35e0d7afe6f023825a68c" ON "StatusPage" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_1f1d1701fa0de59e432d97c035" ON "OpenStackProjectUsage" ("openStackCloudId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8d4fa944839a3ac0132d947985" ON "OpenStackProjectUsage" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_56df06c8c9d57cab4b6f1dd8c2" ON "OpenStackResource" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_46e791b3b6a3b0aa95d5ed6cc1" ON "ProxmoxResource" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3979506b4c309d926591592b4d" ON "DockerSwarmClusterOwnerUser" ("dockerSwarmClusterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_50bf8a8181ba511f8ed271ef99" ON "OpenStackCloudOwnerUser" ("openStackCloudId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_591eb5cdcff159dcb1a9114022" ON "ProxmoxClusterOwnerUser" ("proxmoxClusterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e57b7bc99f03f67c8ad7a1eec2" ON "DockerSwarmClusterOwnerTeam" ("dockerSwarmClusterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_066bde27ba1bd36d84c76a90a3" ON "OpenStackCloudOwnerTeam" ("openStackCloudId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_491a7d288d0f1654c45bd3e6b4" ON "ProxmoxClusterOwnerTeam" ("proxmoxClusterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_235da136e89f602c2f8e85704b" ON "OpenStackCloudCheck" ("probeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_7e634b27917c3b9e8097825843" ON "PodmanResource" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6cd03329fe875288a708b233b4" ON "PodmanHostOwnerUser" ("podmanHostId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_9621e9bcc51de9020a80cbc2a3" ON "PodmanHostOwnerTeam" ("podmanHostId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_85a3903c05939d0e6faf7dc30e" ON "DockerResource" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e1a1ba85edda82690ecc0119e3" ON "DockerHostOwnerUser" ("dockerHostId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c6b3b8eb0f50b6b75084d6a847" ON "DockerHostOwnerTeam" ("dockerHostId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_1dc3a5608c83a04069eae15968" ON "NetworkAddressName" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a67f679e596c546d6f8d4e2152" ON "ManagedDevice" ("connectionId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5c0e3f7e33ecb7bfe48a931f56" ON "ManagedDevice" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_658398f4f8df74f7e7e52da917" ON "InventoryItem" ("projectId", "entityType") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0bb390eced5f2ad83ebe9e3f89" ON "InventoryItem" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_b48e3f4f68d1e87a11e80288e8" ON "NetworkSiteAssignmentRule" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_55b908ff54796e52649bc674db" ON "NetworkTopologySuppression" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c13d3b043b6ff5b1f6b3875e7c" ON "NetworkDeviceLink" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_9f09c434d86234d067aacdbebb" ON "NetworkSiteLink" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_f0d9fa0c6d7aee91c12d604ff7" ON "NetworkEndpoint" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_2cae9e63c4b51091f8c6ac5b13" ON "NetworkSiteOwnerUser" ("networkSiteId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_57fa259840e528dbfd0e8bff28" ON "NetworkSiteOwnerTeam" ("networkSiteId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c16558ff995b841f3874414c1c" ON "NetworkInterface" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_08650232584ce028fd78402ec6" ON "PacketCapture" ("probeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6076e48ca00897ca66fdde326b" ON "PacketCapture" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_423b6adb0bf7889d961a342178" ON "NetworkDeviceDiagnostic" ("probeId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8659f71bad567d47b495dd4c6f" ON "NetworkDeviceDiagnostic" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e1a95cac5e223bc87f6ddd3442" ON "MonitorTemplateChange" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_029d4cde201042e86c02d2456d" ON "NetworkDeviceDiscoveryImport" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_c9e37f1b2bef23b32728bfdb3c" ON "NetworkDeviceOwnerUser" ("networkDeviceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0e83f8e1b994bf8c4b40a93de0" ON "NetworkDeviceOwnerTeam" ("networkDeviceId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_a031dd77eae1f84dbb90bd116a" ON "NetworkSite" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d7680ac82b732f9cae73354ec5" ON "NetworkSiteType" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_db1783158a23bd20dbebaae56e" ON "MonitorStatus" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_3571be7455fdedb73e9f506bc5" ON "DatabaseServer" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_7085ca5bd6759244658ae92c61" ON "IoTFleet" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_da881ec7c4c22ca15813941e8d" ON "DockerSwarmCluster" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_520d345965957dcf8e57197827" ON "CloudResource" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ff1320357cbe3d5a1dc7f1e268" ON "Service" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_31508550a088ba2cc843a6c90c" ON "OnCallDutyPolicy" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_db5c8abce7bd56eddd57902020" ON "StorageArray" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ebde3cca51a976cf8f2945f587" ON "VMwareVCenter" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_d1afd6e851e572876c3c9f0814" ON "XcpNgPool" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_800ec09eb585cdb5e4c643ef51" ON "PodmanHost" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e22ae9b0a967fb6543ff8c301f" ON "Host" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_8e656f0acdfb4d6c1b9ba6e8cf" ON "OpenStackCloud" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_fd63bd3b519ced2c486cf543e0" ON "ProxmoxCluster" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_20216ec3277986d5ae08fd97bb" ON "CephCluster" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_60b5313c39ef5130dadda1a24e" ON "HostCollectorConfigVersion" ("hostCollectorConfigId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_ae65515f6441c05aa0ed907ddf" ON "DockerHost" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_fcc7f4bc83564a8c7885233f6e" ON "KubernetesContainer" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_0ba6ae746a1497c4206e0fe43e" ON "KubernetesResource" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_55b86a79c8d0a83f0f5310af10" ON "KubernetesClusterOwnerUser" ("kubernetesClusterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_bf4e9cce4fbc4f0ecafd55ff16" ON "KubernetesClusterOwnerTeam" ("kubernetesClusterId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_5ae5bbb0c93c048b0b76b1d426" ON "KubernetesCluster" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_00d2f503174bf201abc6e77afd" ON "IncidentSeverity" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_9282bdc00276db13fd8598f91b" ON "AlertSeverity" ("projectId") `,
    );
  }
}
