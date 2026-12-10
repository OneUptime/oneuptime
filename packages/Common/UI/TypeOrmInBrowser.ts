import "reflect-metadata";
import { Buffer } from "buffer";
import type * as TypeOrm from "typeorm";

/*
 * TYPEORM, AS A BROWSER BUILD HAS IT (#13475).
 *
 * Every model declares its table with typeorm's decorators (@Entity,
 * @Column, @ManyToOne ...), and every frontend draws models, so every page
 * of every frontend loaded typeorm's whole browser build before it could
 * draw: its query builders, repositories, drivers and migrations, and the
 * packages they bring (sha.js, dayjs, uuid, debug) - about 38 KiB of brotli
 * of each first load (packages/Common/Scripts/first-load-budgets.js), none
 * of which a browser ran. A browser has no database: a decorator of
 * typeorm's records the model's table in typeorm's own store
 * (getMetadataArgsStorage), which only a DataSource reads, and nothing in a
 * browser makes one or reads the store.
 *
 * So the frontends' builds answer an import of "typeorm" with this module
 * (Common/UI/esbuild-typeorm.js). It has what the code a browser runs takes
 * from typeorm, and does there what typeorm's browser build did:
 *
 *   - the decorators the models use, each recording nothing: a model's
 *     class, its fields and its methods are as typeorm's decorators left
 *     them. OneUptime's own decorators (TableColumn, ColumnAccessControl
 *     ...) keep their metadata with reflect-metadata, which this loads
 *     first, as typeorm's index does;
 *   - BaseEntity, the class every model extends (DatabaseBaseModel),
 *     without typeorm's members: each of them asks a DataSource, and threw
 *     in a browser, and no browser code calls one;
 *   - FindOperator, the class of a query's operators, for the instanceof a
 *     column's transformer asks (Types/Database/DatabaseProperty): a browser
 *     runs no query, so nothing there is one;
 *   - the global Buffer, which typeorm's browser build set as it loaded
 *     (platform/BrowserPlatformTools.js) and which code a browser runs
 *     reads without importing it: a file a form uploads (FilePicker,
 *     MarkdownEditor), a record's binary field read from JSON
 *     (JSONFunctions), rrweb's replay player.
 *
 * Node.js - the server, and every test - loads typeorm itself, and never
 * this.
 *
 * A model that uses another of typeorm's decorators fails every frontend's
 * build, where esbuild finds no such export here: add it below, recording
 * nothing as the others do. Anything else of typeorm's - an operator, a
 * repository, a DataSource - is the server's: keep it out of the code a
 * page loads (Tests/UI/TypeOrmInBrowser.test.ts).
 */

// What each decorator does in a browser: nothing, as nothing would read it.
const recordNothing: () => void = (): void => {
  return;
};

// A decorator factory whose decorators record nothing, whatever it is given.
const decorator: () => () => void = (): (() => void) => {
  return recordNothing;
};

export const BeforeInsert: typeof TypeOrm.BeforeInsert = decorator;
export const Check: typeof TypeOrm.Check = decorator;
export const Column: typeof TypeOrm.Column = decorator;
export const CreateDateColumn: typeof TypeOrm.CreateDateColumn = decorator;
export const DeleteDateColumn: typeof TypeOrm.DeleteDateColumn = decorator;
export const Entity: typeof TypeOrm.Entity = decorator;
export const Index: typeof TypeOrm.Index = decorator;
export const JoinColumn: typeof TypeOrm.JoinColumn = decorator;
export const JoinTable: typeof TypeOrm.JoinTable = decorator;
export const ManyToMany: typeof TypeOrm.ManyToMany = decorator;
export const ManyToOne: typeof TypeOrm.ManyToOne = decorator;
export const PrimaryGeneratedColumn: typeof TypeOrm.PrimaryGeneratedColumn =
  decorator;
export const UpdateDateColumn: typeof TypeOrm.UpdateDateColumn = decorator;
export const VersionColumn: typeof TypeOrm.VersionColumn = decorator;
export const VirtualColumn: typeof TypeOrm.VirtualColumn = decorator;

// What every model extends, with nothing of its own.
export class BaseEntity {}

// What a query's operators are made of: nothing in a browser is one.
export class FindOperator {}

/*
 * As typeorm's browser build did as it loaded: window is globalThis in a
 * page, and a worker has globalThis alone.
 */
globalThis.Buffer = Buffer;
