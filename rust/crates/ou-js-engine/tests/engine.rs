//! What the engine keeps to whatever its host answers: values, words of errors, budgets, and that no
//! run sees anything of another.

use ou_js_engine::{
    Answer, Engine, Failure, Host, Refusal, RefusalKind, Run, Step, Stop, Stopped, Surroundings,
};
use std::error::Error;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn Error>>;

const MIB: usize = 1024 * 1024;
const PLENTY: u64 = 1_000_000_000;

/// What a script asked for, in its order.
#[derive(Debug, Default)]
struct Seen {
    calls: Vec<(String, Vec<Vec<u8>>)>,
    bytes: usize,
}

struct Tested {
    seen: Arc<Mutex<Seen>>,
    memory: usize,
    until: Instant,
}

impl Host for Tested {
    fn call(&mut self, name: &str, parts: &[&[u8]]) -> Result<Answer, Failure> {
        let mut seen = self.seen.lock().map_err(|_| Refusal::new("lost"))?;
        let given: Vec<Vec<u8>> = parts.iter().map(|part| part.to_vec()).collect();
        seen.calls.push((name.to_string(), given));
        match name {
            "log" | "sleep" | "request" | "wake" => Ok(Answer::nothing()),
            "date" => Ok(Answer::Number(86_400_000.0)),
            "utf-8" => Ok(Answer::Bytes(parts.concat())),
            "random uuid" => Ok(Answer::from("äöü".to_string())),
            "random bytes" => Err(Refusal::new("too many").into()),
            "random number" => Err(Refusal::of(RefusalKind::Range, "out of range").into()),
            "hash size" | "hash name" => Ok(Answer::nothing()),
            "hash" => Err(Refusal::of(RefusalKind::Type, "no such hash").into()),
            "no code" => Err(Failure::Stopped("the host ends it".into())),
            _ => Err(Refusal::new(format!("no {name} here")).into()),
        }
    }

    fn grow(&mut self, bytes: usize) -> Result<(), Stop> {
        let mut seen = self.seen.lock().map_err(|_| "lost")?;
        seen.bytes += bytes;
        if seen.bytes > self.memory {
            return Err("out of memory".into());
        }
        Ok(())
    }

    fn tick(&mut self) -> Result<(), Stop> {
        if Instant::now() > self.until {
            return Err("out of time".into());
        }
        Ok(())
    }
}

/// Runs `work` on a thread whose stack is as deep as the engine wants it.
fn deep<T: Send>(work: impl FnOnce() -> T + Send) -> Result<T, Box<dyn Error>> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(Engine::THREAD_STACK_BYTES)
            .spawn_scoped(scope, work)?
            .join()
            .map_err(|_| "the script's thread panicked".into())
    })
}

fn tested(memory: usize, time: Duration) -> (Tested, Arc<Mutex<Seen>>) {
    let seen = Arc::<Mutex<Seen>>::default();
    let host = Tested {
        seen: Arc::clone(&seen),
        memory,
        until: Instant::now() + time,
    };
    (host, seen)
}

/// Where a script gets by itself.
fn first_step(code: &str) -> Result<Step, Box<dyn Error>> {
    first_step_in(Surroundings::All, code)
}

fn first_step_in(surroundings: Surroundings, code: &str) -> Result<Step, Box<dyn Error>> {
    let step = deep(|| {
        let engine = Engine::shared().map_err(|error| error.to_string())?;
        let (host, _) = tested(64 * MIB, Duration::from_secs(60));
        Run::new(&engine, Box::new(host), surroundings, PLENTY)
            .and_then(|mut run| run.start(code, "{\"name\": \"Ada\"}"))
            .map_err(|stopped| stopped.to_string())
    })??;
    Ok(step)
}

fn returned(json: &str) -> Step {
    Step::Returned(json.to_string())
}

#[test]
fn a_script_returns_what_json_writes_of_its_value() -> TestResult {
    for (code, step) in [
        (
            "return {a: [1, null, 'ä'], b: args.name}",
            returned(r#"{"a":[1,null,"ä"],"b":"Ada"}"#),
        ),
        ("return await Promise.resolve(1n < 2)", returned("true")),
        ("const a = 1", Step::ReturnedNothing),
        ("return () => 1", Step::ReturnedNothing),
        ("return 1n", Step::ReturnedNothing),
        (
            "return [typeof http.Agent, typeof globalThis.http, typeof performance]",
            returned(r#"["function","undefined","undefined"]"#),
        ),
    ] {
        assert_eq!(first_step(code)?, step, "{code}");
    }
    Ok(())
}

#[test]
fn an_error_says_what_is_wrong_in_the_words_of_the_script() -> TestResult {
    for (code, words) in [
        (
            "const order = {}; order.items.forEach(x => x)",
            "Cannot read properties of undefined (reading 'forEach')",
        ),
        (
            "const order = {}; order.total()",
            "order.total is not a function",
        ),
        (
            "const order = {}; for (const item of order.items) {}",
            "order.items is not iterable",
        ),
        ("throw 'only a text'", "only a text"),
        (
            "throw {a: 1}",
            "The script threw an object that is not an Error: {\"a\":1}",
        ),
        ("throw null", "Sandbox script failed"),
        (
            "async function f() { throw new Error('nobody waits') } f(); return 1",
            "nobody waits",
        ),
    ] {
        assert_eq!(first_step(code)?, Step::Failed(words.to_string()), "{code}");
    }
    Ok(())
}

#[test]
fn a_script_that_does_not_parse_says_where_in_its_own_text() -> TestResult {
    for (code, message, line, column) in [
        ("const a = 1;\nreturn a +;", "Unexpected token ';'", 2, 11),
        ("if (a) {\n  return 1", "Unexpected end of input", 2, 11),
        ("const 😀 = 1", "Invalid or unexpected token", 1, 7),
        (
            "/* 😀 */ let let = 1",
            "let is disallowed as a lexically bound name",
            1,
            14,
        ),
        (
            "const a = 1;\r\n\r\nconst a = 2",
            "Identifier 'a' has already been declared",
            3,
            7,
        ),
    ] {
        let message = message.to_string();
        assert_eq!(
            first_step(code)?,
            Step::DoesNotParse {
                message,
                line,
                column
            },
            "{code}"
        );
    }
    Ok(())
}

#[test]
fn the_host_answers_texts_bytes_numbers_and_errors() -> TestResult {
    for (code, json) in [
        ("return crypto.randomUUID()", r#""äöü""#),
        ("return [...new TextEncoder().encode('ä\\ud800')]", "[195,164,239,191,189]"),
        ("return Date.parse('anything')", "86400000"),
        ("return new Date('anything').getTime()", "86400000"),
        ("try { crypto.randomInt(5) } catch (e) { return [e.name, e.message, e instanceof RangeError] }", r#"["RangeError","out of range",true]"#),
        ("try { String(crypto.randomBytes(5)) } catch (e) { return [e.name, e.message, e.constructor === Error] }", r#"["Error","too many",true]"#),
        ("try { crypto.createHash('x').digest() } catch (e) { return [e.name, e instanceof TypeError] }", r#"["TypeError",true]"#),
    ] {
        assert_eq!(first_step(code)?, returned(json), "{code}");
    }
    Ok(())
}

#[test]
fn a_script_waits_for_its_host_and_goes_on_with_the_answer() -> TestResult {
    let (steps, calls) = deep(|| -> Result<_, String> {
        let engine = Engine::shared().map_err(|error| error.to_string())?;
        let (host, seen) = tested(64 * MIB, Duration::from_secs(60));
        let run = || -> Result<Vec<Step>, Stopped> {
            let mut run = Run::new(&engine, Box::new(host), Surroundings::All, PLENTY)?;
            let code = "await sleep(5); try { await axios.get('https://example.com') } catch (e) { return e.message }";
            Ok(vec![
                run.start(code, "{}")?,
                // An answer nobody waits for changes nothing.
                run.settle(77, Ok(""))?,
                run.settle(1, Ok(""))?,
                run.settle(2, Err(&Refusal::new("no network")))?,
            ])
        };
        let steps = run().map_err(|stopped| stopped.to_string())?;
        let calls = std::mem::take(&mut seen.lock().map_err(|_| "lost")?.calls);
        Ok((steps, calls))
    })??;
    assert_eq!(
        steps,
        [
            Step::Waits,
            Step::Waits,
            Step::Waits,
            returned(r#""no network""#)
        ]
    );
    let calls: Vec<(String, Vec<String>)> = calls
        .into_iter()
        .map(|(name, parts)| {
            let parts = parts
                .iter()
                .map(|part| String::from_utf8_lossy(part).into_owned());
            (name, parts.collect())
        })
        .collect();
    let called = |name: &str, parts: &[&str]| {
        (
            name.to_string(),
            parts
                .iter()
                .map(|part| (*part).to_string())
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        calls,
        [
            called("sleep", &["1", "5"]),
            called(
                "request",
                &["2", "get", "string", "https://example.com", "", "", ""]
            ),
        ]
    );
    Ok(())
}

#[test]
fn the_budgets_of_a_run_end_it_and_the_script_cannot_catch_that() -> TestResult {
    let ended = |code: &'static str, steps: u64, memory: usize, time: Duration| {
        deep(move || -> Result<String, String> {
            let engine = Engine::shared().map_err(|error| error.to_string())?;
            let (host, _) = tested(memory, time);
            let answer = Run::new(&engine, Box::new(host), Surroundings::All, steps)
                .and_then(|mut run| run.start(code, "{}"));
            Ok(match answer {
                Ok(step) => format!("{step:?}"),
                Err(stopped) => stopped.to_string(),
            })
        })
    };
    let (long, short) = (Duration::from_secs(60), Duration::from_millis(50));
    for (code, steps, memory, time, end) in [
        ("try { while (true) {} } catch (e) { return 1 }", 100_000, 64 * MIB, long, "OutOfSteps"),
        ("return /^(a+)+$/.test('a'.repeat(50) + 'b')", 100_000, 64 * MIB, long, "OutOfSteps"),
        ("try { while (true) {} } catch (e) { return 1 }", PLENTY * 1_000, 64 * MIB, short, "out of time"),
        ("const all = []; try { while (true) all.push(new Array(1000).fill(1)) } catch (e) { return 1 }", PLENTY, 16 * MIB, long, "out of memory"),
        ("let text = 'x'; try { while (true) text += text } catch (e) { return e.message }", PLENTY, 1024 * MIB, long, "Returned(\"\\\"Invalid string length\\\"\")"),
        ("const deep = () => deep(); try { deep() } catch (e) { return e.message }", PLENTY, 64 * MIB, long, "Returned(\"\\\"Maximum call stack size exceeded\\\"\")"),
        ("const down = (n) => n ? 1 + down(n - 1) : 0; return down(9000)", PLENTY, 64 * MIB, long, "Returned(\"9000\")"),
        ("try { await oneuptime.getTotpCode('a') } catch (e) { return 1 }", PLENTY, 64 * MIB, long, "Returned(\"1\")"),
    ] {
        assert_eq!(ended(code, steps, memory, time)??, end, "{code}");
    }
    Ok(())
}

#[test]
fn steps_are_counted() -> TestResult {
    let taken = |code: &'static str| {
        deep(move || -> Result<u64, String> {
            let engine = Engine::shared().map_err(|error| error.to_string())?;
            let (host, _) = tested(64 * MIB, Duration::from_secs(60));
            let taken = || -> Result<u64, Stopped> {
                let mut run = Run::new(&engine, Box::new(host), Surroundings::All, PLENTY)?;
                run.start(code, "{}")?;
                run.steps_taken()
            };
            taken().map_err(|stopped| stopped.to_string())
        })
    };
    let nothing = taken("return 1")??;
    let some = taken("for (let i = 0; i < 25000; i++) {} return 1")??;
    assert!(nothing < 100, "{nothing}");
    assert!((25_000..50_200).contains(&some), "{some}");
    Ok(())
}

#[test]
fn no_run_sees_anything_of_another() -> TestResult {
    let changes = "globalThis.left = 1; Array.prototype.map = () => 'changed'; JSON.stringify = () => '\"changed\"'; Object.prototype.a = 1; RegExp.prototype.test = null; /(x)/.exec('x'); return 1";
    assert!(matches!(first_step(changes)?, Step::Returned(_)));
    let looks = "return [typeof left, [1].map(x => x + 1), {}.a, /b/.test('b'), RegExp.$1, Object.keys(globalThis)]";
    assert_eq!(
        first_step(looks)?,
        returned(r#"["undefined",[2],null,true,"",["global"]]"#)
    );
    // Each has random numbers of its own.
    let random = "return [Math.random(), Math.random()]";
    assert_ne!(first_step(random)?, first_step(random)?);
    Ok(())
}

#[test]
fn a_script_without_requests_has_nothing_to_make_them_with() -> TestResult {
    let looks =
        "return [typeof axios, typeof http, typeof https, typeof crypto, typeof Intl, typeof sleep]";
    let without = r#"["undefined","undefined","undefined","object","object","function"]"#;
    assert_eq!(
        first_step_in(Surroundings::WithoutRequests, looks)?,
        returned(without)
    );
    let with = r#"["function","object","object","object","object","function"]"#;
    assert_eq!(first_step(looks)?, returned(with));
    Ok(())
}

/// A Runner's JavaScript step runs in a process that may write no byte to any file, and files in
/// memory count as such.
#[cfg(unix)]
#[test]
fn it_runs_where_no_file_may_be_written() -> TestResult {
    let this = std::env::current_exe()?;
    let ended = std::process::Command::new("sh")
        .args(["-c", "ulimit -f 0 && exec \"$0\" \"$@\""])
        .arg(this)
        .args(["--exact", "a_script_returns_what_json_writes_of_its_value"])
        .env("LLVM_PROFILE_FILE", "/dev/null")
        .output()?;
    let said = String::from_utf8_lossy(&ended.stdout);
    assert!(ended.status.success(), "{}: {said}", ended.status);
    assert!(said.contains("1 passed"), "{said}");
    Ok(())
}
