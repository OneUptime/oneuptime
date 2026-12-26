//! What a batch is held to, and what it counts, in one step each: the budgets' two scripts, in
//! Lua as Valkey runs them (Node's, to the byte), and in Rust as a server without Valkey does.

use fred::types::Value;
use ou_cache::{CacheError, CacheScript, OwnKeys, ScriptInput};
use std::time::Duration;

/// Holds a batch to each budget and rate, and counts it in all of them or in none. Keys: for
/// each scope its day and its rate, then the day's set of scopes. Arguments: now, the batch's
/// bytes, the mode, how many scopes, and the days' time to live; then per scope its daily
/// budget, warning line, rate, burst and member of the day's set. It answers what it decided
/// (0 taken, 1 the day is used up, 2 too fast), the scope that did, the seconds to wait, and
/// which scopes crossed their warning line, or whether the day was used up just now.
pub(super) static ADMIT: CacheScript = CacheScript::new(
    r#"
local now = tonumber(ARGV[1])
local bytes = tonumber(ARGV[2])
local mode = ARGV[3]
local n = tonumber(ARGV[4])
local ttl = tonumber(ARGV[5])
local active = KEYS[2 * n + 1]
local nowUs = now * 1000

local function arg(i, k)
  return ARGV[5 + (i - 1) * 5 + k]
end

local function num(i, k)
  return tonumber(arg(i, k)) or 0
end

local function touch(i)
  local day = KEYS[2 * i - 1]
  if redis.call('HSETNX', day, 'createdAt', now) == 1 then
    redis.call('EXPIRE', day, ttl)
    if redis.call('SADD', active, arg(i, 5)) == 1 then
      redis.call('EXPIRE', active, ttl)
    end
  end
end

local function readTat(i)
  local tat = tonumber(redis.call('GET', KEYS[2 * i]) or '0') or 0
  if tat < nowUs then
    tat = nowUs
  end
  return tat
end

if mode ~= 'charge' then
  for i = 1, n do
    local daily = num(i, 1)
    if daily > 0 then
      local day = KEYS[2 * i - 1]
      local used = tonumber(redis.call('HGET', day, 'used') or '0') or 0
      if used >= daily then
        touch(i)
        if bytes > 0 then
          redis.call('HINCRBY', day, 'dropped', bytes)
        end
        redis.call('HINCRBY', day, 'droppedRequests', 1)
        local first = redis.call('HSETNX', day, 'exhaustedAt', now)
        return {1, i, 0, first}
      end
    end
  end
end

if mode == 'refuse' or mode == 'check' then
  for i = 1, n do
    local rate = num(i, 3)
    if rate > 0 then
      local tat = readTat(i)
      local burstUs = num(i, 4) / rate * 1000000
      if tat - nowUs > burstUs then
        touch(i)
        redis.call('HINCRBY', KEYS[2 * i - 1], 'throttledRequests', 1)
        local wait = math.ceil((tat - nowUs - burstUs) / 1000000)
        if wait < 1 then
          wait = 1
        end
        return {2, i, wait, 0}
      end
    end
  end
end

if mode == 'check' then
  return {0, 0, 0, 0}
end

local crossed = 0
for i = 1, n do
  local day = KEYS[2 * i - 1]
  touch(i)
  local after = redis.call('HINCRBY', day, 'used', bytes)
  local warn = num(i, 2)
  if warn > 0 and after >= warn then
    if redis.call('HSETNX', day, 'warnedAt', now) == 1 then
      crossed = crossed + 2 ^ (i - 1)
    end
  end
  local rate = num(i, 3)
  if rate > 0 and mode ~= 'drop' then
    local tat = readTat(i) + bytes / rate * 1000000
    redis.call('SET', KEYS[2 * i], string.format('%.0f', tat), 'PX', math.ceil((tat - nowUs) / 1000) + 1000)
  end
end

return {0, 0, 0, crossed}
"#,
    admit,
);

fn admit(own: &mut OwnKeys<'_>, input: ScriptInput<'_>) -> Result<Value, CacheError> {
    let now = input.arg(1);
    let now_us = input.number(1).saturating_mul(1000);
    let bytes = input.number(2);
    let mode = input.arg(3);
    let scopes = usize::try_from(input.number(4)).unwrap_or(0);
    let ttl = input.seconds(5);
    let active = input.key(2 * scopes + 1);
    let day = |scope: usize| input.key(2 * scope - 1);
    let place = |scope: usize, of_scope: usize| 5 + (scope - 1) * 5 + of_scope;
    let num = |scope: usize, of_scope: usize| input.number(place(scope, of_scope));
    let touch = |own: &mut OwnKeys<'_>, scope: usize| {
        if own.hsetnx(day(scope), "createdAt", now)? {
            own.expire(day(scope), ttl);
            if own.sadd(active, input.arg(place(scope, 5)))? {
                own.expire(active, ttl);
            }
        }
        Ok::<_, CacheError>(())
    };
    let read_tat = |own: &OwnKeys<'_>, scope: usize| {
        let tat = own.get(input.key(2 * scope))?;
        let tat = tat.and_then(|tat| tat.parse().ok()).unwrap_or(0);
        Ok::<_, CacheError>(now_us.max(tat))
    };

    for scope in 1..=scopes {
        let daily = num(scope, 1);
        if mode != "charge" && daily > 0 && own.hget_number(day(scope), "used")? >= daily {
            touch(own, scope)?;
            if bytes > 0 {
                own.hincrby(day(scope), "dropped", bytes)?;
            }
            own.hincrby(day(scope), "droppedRequests", 1)?;
            let is_first = own.hsetnx(day(scope), "exhaustedAt", now)?;
            return Ok(decided(1, scope, 0, i64::from(is_first)));
        }
    }
    for scope in 1..=scopes {
        let rate = num(scope, 3);
        if (mode == "refuse" || mode == "check") && rate > 0 {
            let ahead_us = read_tat(own, scope)? - now_us - micros_at(num(scope, 4), rate);
            if ahead_us > 0 {
                touch(own, scope)?;
                own.hincrby(day(scope), "throttledRequests", 1)?;
                return Ok(decided(2, scope, rounded_up(ahead_us, 1_000_000), 0));
            }
        }
    }
    if mode == "check" {
        return Ok(decided(0, 0, 0, 0));
    }
    let mut crossed = 0;
    for scope in 1..=scopes {
        touch(own, scope)?;
        let after = own.hincrby(day(scope), "used", bytes)?;
        let warn = num(scope, 2);
        if warn > 0 && after >= warn && own.hsetnx(day(scope), "warnedAt", now)? {
            crossed |= 1 << (scope - 1);
        }
        let rate = num(scope, 3);
        if rate > 0 && mode != "drop" {
            let tat = read_tat(own, scope)?.saturating_add(micros_at(bytes, rate));
            let ahead_ms = rounded_up(tat - now_us, 1000) + 1000;
            let ttl = Duration::from_millis(u64::try_from(ahead_ms).unwrap_or(0));
            own.set(input.key(2 * scope), tat.to_string(), ttl);
        }
    }
    Ok(decided(0, 0, 0, crossed))
}

fn decided(code: i64, scope: usize, wait_seconds: i64, flags: i64) -> Value {
    let scope = i64::try_from(scope).unwrap_or(0);
    Value::Array(
        [code, scope, wait_seconds, flags]
            .map(Value::Integer)
            .to_vec(),
    )
}

/// How many microseconds `bytes` take at `rate` bytes a second.
fn micros_at(bytes: i64, rate: i64) -> i64 {
    let micros = i128::from(bytes) * 1_000_000 / i128::from(rate.max(1));
    i64::try_from(micros).unwrap_or(i64::MAX)
}

/// How many `of` it takes for `amount`, which is not below 0.
fn rounded_up(amount: i64, of: i64) -> i64 {
    amount / of + i64::from(amount % of > 0)
}

/// Settles what a batch was counted at in the days `KEYS` to what it came to: `ARGV[1]` more
/// bytes, or fewer, at `ARGV[2]`, with each day's warning line after them. A day that is gone
/// is left alone.
pub(super) static RECONCILE: CacheScript = CacheScript::new(
    r#"
local delta = tonumber(ARGV[1])
local now = ARGV[2]
for i = 1, #KEYS do
  if redis.call('EXISTS', KEYS[i]) == 1 then
    local after = redis.call('HINCRBY', KEYS[i], 'used', delta)
    if after < 0 then
      redis.call('HSET', KEYS[i], 'used', 0)
      after = 0
    end
    local warn = tonumber(ARGV[2 + i]) or 0
    if warn > 0 and after >= warn then
      redis.call('HSETNX', KEYS[i], 'warnedAt', now)
    end
  end
end
return 1
"#,
    reconcile,
);

fn reconcile(own: &mut OwnKeys<'_>, input: ScriptInput<'_>) -> Result<Value, CacheError> {
    for scope in 1..=input.keys() {
        let day = input.key(scope);
        if !own.exists(day) {
            continue;
        }
        let mut after = own.hincrby(day, "used", input.number(1))?;
        if after < 0 {
            own.hset(day, "used", "0")?;
            after = 0;
        }
        let warn = input.number(2 + scope);
        if warn > 0 && after >= warn {
            own.hsetnx(day, "warnedAt", input.arg(2))?;
        }
    }
    Ok(Value::Integer(1))
}
