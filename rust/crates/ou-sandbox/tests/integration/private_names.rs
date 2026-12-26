//! The private names of classes (`#count`) and functions that call themselves by their own name:
//! each expected value is what Node.js answers (#16972).

use ou_sandbox::{SandboxOptions, SandboxRunner};
use serde_json::{json, Value};

async fn returns(code: &str, expected: Value) {
    let result = SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await;
    assert_eq!(result.script_error, None, "{code}");
    assert_eq!(result.return_value, expected, "{code}");
}

async fn fails(code: &str, expected: &str) {
    let result = SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await;
    let error = result.script_error.unwrap_or_default();
    assert!(error.contains(expected), "{code}: {error:?}");
}

#[tokio::test]
async fn a_private_field_never_leaves_its_object() {
    returns(
        "class Client { #token = 's3cret'; name = 'a'; static #count = 1; static made = 2;
                        static #make() {} static open() {} #sign() {} get #age() { return 1; } }
         const client = new Client(), seen = [];
         for (const key in client) seen.push(key);
         const {name, ...rest} = client;
         return [JSON.stringify(client), Object.keys(client), Object.entries(client),
                 Object.getOwnPropertyNames(client), Object.getOwnPropertySymbols(client).length,
                 Reflect.ownKeys(client), {...client}, Object.assign({}, client), seen, rest,
                 Object.keys(Object.getOwnPropertyDescriptors(client)),
                 Object.keys(Client), client['#token'] === undefined, '#token' in client,
                 Object.hasOwn(client, '#token')];",
        json!([
            "{\"name\":\"a\"}",
            ["name"],
            [["name", "a"]],
            ["name"],
            0,
            ["name"],
            {"name": "a"},
            {"name": "a"},
            ["name"],
            {},
            ["name"],
            ["made"],
            true,
            false,
            false
        ]),
    )
    .await;
    returns(
        "class Client { #token = 's3cret'; name = 'a'; } return {client: new Client()};",
        json!({"client": {"name": "a"}}),
    )
    .await;
}

#[tokio::test]
async fn the_code_of_its_class_uses_a_private_name() {
    returns(
        "class Counter { #n = 1; static #made = 0; #step() { return 2; }
           get #double() { return this.#n * 2; } set #start(n) { this.#n = n; }
           constructor() { Counter.#made++; Object.freeze(this); }
           next() { this.#n += this.#step(); return `${this.#n} ${this.#double}`; }
           from(n) { this.#start = n; return this.#n; }
           static isOne(value) { return #n in value; }
           static get made() { return this.#made; }
           nameOfStep() { return this.#step.name; }
           maybe(other) { return other?.#n; } }
         const counter = new Counter();
         return [counter.next(), counter.next(), counter.from(9), Counter.isOne(counter),
                 Counter.isOne({'#n': 1}), Counter.made, counter.nameOfStep(),
                 counter.maybe(undefined) === undefined, JSON.stringify({'#n': 3})];",
        json!([
            "3 6",
            "5 10",
            9,
            true,
            false,
            1,
            "#step",
            true,
            "{\"#n\":3}"
        ]),
    )
    .await;
}

#[tokio::test]
async fn two_classes_may_use_the_same_private_name() {
    returns(
        "class Base { #id = 'base'; id() { return this.#id; } }
         class Child extends Base { #id = 'child'; both() { return [this.id(), this.#id]; } }
         const other = new (class { #id = 1; read(value) { return value.#id; } })();
         let error; try { other.read(new Base()); } catch (e) { error = `${e.name}: ${e.message}`; }
         return [new Child().both(), error];",
        json!([
            ["base", "child"],
            "TypeError: Cannot read private member #id from an object whose class did not declare it"
        ]),
    )
    .await;
}

#[tokio::test]
async fn what_may_not_be_done_with_a_private_name_fails_and_says_so() {
    returns(
        "class A { #p = 1; #m() {} get #g() { return 1; } set #s(v) {}
           read(o) { return o.#p; } write(o) { o.#p = 1; } has(o) { return #p in o; }
           method() { this.#m = 1; } getter() { this.#g = 1; } setter() { return this.#s; } }
         const a = new A();
         const tell = (work) => { try { return work(); } catch (e) { return `${e.name}: ${e.message}`; } };
         return [() => a.read({}), () => a.read(undefined), () => a.read(5), () => a.write({}),
                 () => a.write(null), () => a.has(5), () => a.method(), () => a.getter(),
                 () => a.setter()].map(tell);",
        json!([
            "TypeError: Cannot read private member #p from an object whose class did not declare it",
            "TypeError: Cannot read properties of undefined (reading '#p')",
            "TypeError: Cannot read private member #p from an object whose class did not declare it",
            "TypeError: Cannot write private member #p to an object whose class did not declare it",
            "TypeError: Cannot set properties of null (setting '#p')",
            "TypeError: Cannot use 'in' operator to search for '#p' in 5",
            "TypeError: Private method '#m' is not writable",
            "TypeError: '#g' was defined without a setter",
            "TypeError: '#s' was defined without a getter"
        ]),
    )
    .await;
    for code in [
        "class A { read() { return this.#x; } } return 1;",
        "const o = {}; return o.#x;",
        "class A { #y; read(o) { return `${o.#x}`; } } return 1;",
    ] {
        fails(
            code,
            "Private field '#x' must be declared in an enclosing class",
        )
        .await;
    }
}

#[tokio::test]
async fn a_function_calls_itself_by_its_own_name() {
    returns(
        "const factorial = function self(n) { return n <= 1 ? 1 : n * self(n - 1); };
         const walk = (tree) => (function go(node) { return [node.n, ...(node.kids ?? []).flatMap(go)]; })(tree);
         const later = async function wait(n) { return n === 0 ? 'done' : wait(n - 1); };
         const same = function me() { return me; };
         const shadowed = function f(f) { return f; };
         const bound = function b(n) { return n === 0 ? this.end : b.call(this, n - 1); }.bind({end: 'end'});
         return [factorial(5), walk({n: 1, kids: [{n: 2, kids: [{n: 3}]}, {n: 4}]}), await later(3),
                 same() === same, shadowed(7), bound(2), typeof self, factorial.name];",
        json!([120, [1, 2, 3, 4], "done", true, 7, "end", "undefined", "self"]),
    )
    .await;
}

#[tokio::test]
async fn named_functions_made_in_a_loop_do_not_add_up() {
    let options = SandboxOptions {
        memory_limit_bytes: 8 * 1024 * 1024,
        ..SandboxOptions::default()
    };
    let code = "let sum = 0;
        for (let i = 0; i < 20000; i++) sum += (function add(n) { return n === 0 ? 1 : add(n - 1); })(1);
        return sum;";
    let result = SandboxRunner::new().run_code(code, options).await;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!(20000));
}
