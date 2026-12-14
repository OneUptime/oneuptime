import { describe, expect, test } from "@jest/globals";
import { ReflectionMetadataType } from "../../../Types/Reflection";
import {
  createMetadataDecorator,
  defineMetadata,
  getMetadata,
  getMetadataKeys,
} from "../../../Types/Database/MetadataStore";
import {
  getTableColumn,
  getTableColumns,
} from "../../../Types/Database/TableColumn";
import { getColumnAccessControl } from "../../../Types/Database/AccessControl/ColumnAccessControl";
import { getColumnBillingAccessControl } from "../../../Types/Database/AccessControl/ColumnBillingAccessControl";
import {
  getOwnerOnlyColumns,
  isOwnerOnlyColumn,
} from "../../../Types/Database/AccessControl/OwnerOnlyColumn";
import {
  getColorFieldColumns,
  isColorFieldColumn,
} from "../../../Types/Database/ColorField";
import { getUniqueColumnBy } from "../../../Types/Database/UniqueColumnBy";
import { getUniqueNameWhenRequiredColumn } from "../../../Types/Database/UniqueNameWhenRequired";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Label from "../../../Models/DatabaseModels/Label";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import UserEmail from "../../../Models/DatabaseModels/UserEmail";

describe("MetadataStore", () => {
  test("defines and retrieves own and inherited metadata along the prototype chain", () => {
    const key: symbol = Symbol("testKey");
    const falsyKey: symbol = Symbol("falsyKey");

    class Parent {
      public baseProp?: string = undefined;
    }

    class Child extends Parent {
      public childProp?: string = undefined;
    }

    defineMetadata(key, { source: "parent" }, Parent.prototype, "baseProp");
    defineMetadata(falsyKey, false, Parent.prototype, "baseProp");
    defineMetadata(key, { source: "child" }, Child.prototype, "childProp");

    const instance: Child = new Child();

    expect(getMetadata(key, instance, "baseProp")).toEqual({
      source: "parent",
    });
    expect(getMetadata(falsyKey, instance, "baseProp")).toBe(false);
    expect(getMetadata(key, instance, "childProp")).toEqual({
      source: "child",
    });
    expect(getMetadata(key, instance, "missing")).toBeUndefined();
    expect(getMetadata(key, null, "baseProp")).toBeUndefined();
    expect(getMetadata(key, undefined, "baseProp")).toBeUndefined();
  });

  test("child prototype overrides parent metadata without mutating parent", () => {
    const key: symbol = Symbol("overrideKey");

    class Base {
      public field?: string = undefined;
    }

    class Derived extends Base {}

    defineMetadata(key, "base-value", Base.prototype, "field");
    defineMetadata(key, "derived-value", Derived.prototype, "field");

    expect(getMetadata(key, new Base(), "field")).toBe("base-value");
    expect(getMetadata(key, new Derived(), "field")).toBe("derived-value");
  });

  test("getMetadataKeys collects unique own and inherited metadata keys", () => {
    const baseKey: symbol = Symbol("baseKey");
    const derivedKey: symbol = Symbol("derivedKey");

    class Base {
      public field?: string = undefined;
    }

    class Derived extends Base {}

    defineMetadata(baseKey, "from-base", Base.prototype, "field");
    defineMetadata(baseKey, "from-derived", Derived.prototype, "field");
    defineMetadata(derivedKey, "only-derived", Derived.prototype, "field");

    expect(getMetadataKeys(new Derived(), "field")).toEqual([
      baseKey,
      derivedKey,
    ]);
    expect(getMetadataKeys(new Base(), "field")).toEqual([baseKey]);
    expect(getMetadataKeys(null, "field")).toEqual([]);
    expect(getMetadataKeys(undefined, "field")).toEqual([]);
  });

  test("createMetadataDecorator attaches metadata to class prototypes", () => {
    const key: symbol = Symbol("decoratorKey");
    const Mark: (value: string) => ReflectionMetadataType = (
      value: string,
    ): ReflectionMetadataType => {
      return createMetadataDecorator(key, value);
    };

    class Sample {
      @Mark("hello")
      public title?: string = undefined;
    }

    expect(getMetadata(key, new Sample(), "title")).toBe("hello");
  });

  test("database model decorators resolve metadata via WeakMap without reflect-metadata", () => {
    const monitor: Monitor = new Monitor();
    expect(getTableColumn(monitor, "name")?.title).toBe("Name");
    expect(getTableColumn(monitor, "_id")?.title).toBe("ID");
    expect(getTableColumn(monitor, "createdAt")?.title).toBe("Created At");
    expect(Object.keys(getTableColumns(monitor))).toContain("name");
    expect(
      getColumnAccessControl(monitor, "name")?.read?.length,
    ).toBeGreaterThan(0);
    expect(getUniqueNameWhenRequiredColumn(monitor)).toBe("name");

    const label: Label = new Label();
    expect(isColorFieldColumn(label, "color")).toBe(true);
    expect(getColorFieldColumns(label)).toContain("color");
    expect(getUniqueColumnBy(label, "name")).toBe("projectId");

    const statusPage: StatusPage = new StatusPage();
    expect(
      getColumnBillingAccessControl(statusPage, "headerHTML"),
    ).toBeDefined();

    const userEmail: UserEmail = new UserEmail();
    expect(isOwnerOnlyColumn(userEmail, "email")).toBe(true);
    expect(getOwnerOnlyColumns(userEmail)).toContain("email");
  });
});
