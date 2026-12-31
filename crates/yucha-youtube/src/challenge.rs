// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Sandboxed JavaScript challenge solver for YouTube `sig` and `n` parameters.
//!
//! Uses a warm persistent embedded V8 worker thread for precompiled/cached players
//! and watch-page scanning, plus an isolated one-shot V8 isolate for cold AST
//! preprocessing of new YouTube `base.js` scripts (cached atomically on disk per channel).

use crate::player_version;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::Write as _,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    pin::pin,
    sync::{
        Arc, Condvar, LazyLock, Mutex, Once,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime},
};

pub const YTDLP_VERSION: &str = "2026.12.12";
pub const EJS_VERSION: &str = "0.9.0";

pub fn v8_version() -> &'static str {
    let raw = v8::V8::get_version();
    raw.split('-')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(raw)
}

const SOLVER_LIB: &str = include_str!("ejs/yt.solver.lib.min.js");
const SOLVER_CORE: &str = include_str!("ejs/yt.solver.core.min.js");
const PAGE_SCANNER: &str = include_str!("page.js");

const SHIM: &str = r#"
if (typeof globalThis.structuredClone !== "function") {
  globalThis.structuredClone = function structuredClone(val, seen) {
    if (val === null || typeof val !== "object") return val;
    if (!seen) seen = new WeakMap();
    if (seen.has(val)) return seen.get(val);
    if (val instanceof Date) return new Date(val.getTime());
    if (val instanceof RegExp) return new RegExp(val.source, val.flags);
    if (Array.isArray(val)) {
      const out = new Array(val.length);
      seen.set(val, out);
      for (let i = 0; i < val.length; i++) out[i] = structuredClone(val[i], seen);
      return out;
    }
    if (val instanceof Map) {
      const out = new Map();
      seen.set(val, out);
      val.forEach((v, k) => out.set(structuredClone(k, seen), structuredClone(v, seen)));
      return out;
    }
    if (val instanceof Set) {
      const out = new Set();
      seen.set(val, out);
      val.forEach((v) => out.add(structuredClone(v, seen)));
      return out;
    }
    const out = {};
    seen.set(val, out);
    for (const k of Object.keys(val)) out[k] = structuredClone(val[k], seen);
    return out;
  };
}
function require(name) {
  const root = (typeof lib !== "undefined" && lib) ? (lib.lib ?? lib) : null;
  const mod = root && root[name];
  if (!mod) throw new Error("Missing library: " + name);
  return mod;
}
"#;

const PREPROCESS_RUNNER: &str = r#"
globalThis.__yucha_preprocess = (inputJson) => {
  try {
    const input = JSON.parse(inputJson);
    const fn = (typeof jsc === "function") ? jsc : jsc.default;
    const output = fn(input);
    return JSON.stringify(output);
  } catch (err) {
    return JSON.stringify({
      type: "error",
      error: err instanceof Error ? (err.message + "\n" + (err.stack || "")) : String(err)
    });
  }
};
"#;

// Caches extracted {n, sig} closures per player key inside the warm V8 context,
// skipping Function(...) recompilation on every subsequent video with the same player.
const COMPILED_RUNNER: &str = r#"
globalThis.__yucha_runner = (() => {
  const compiled = new Map();
  function getCompiled(key, preprocessed) {
    let fns = compiled.get(key);
    if (fns) {
      compiled.delete(key);
      compiled.set(key, fns);
      return { fns, hit: true };
    }
    if (typeof preprocessed !== "string" || !preprocessed.length) {
      throw new Error("missing preprocessed player");
    }
    const out = { n: null, sig: null };
    Function("_result", preprocessed)(out);
    if (compiled.size >= 4) {
      compiled.delete(compiled.keys().next().value);
    }
    compiled.set(key, out);
    return { fns: out, hit: false };
  }
  return {
    precompile(key, preprocessed) {
      getCompiled(key, preprocessed);
      return "ok";
    },
    solve(key, preprocessed, requestsJson) {
      try {
        const requests = JSON.parse(requestsJson);
        const { fns, hit } = getCompiled(key, preprocessed);
        const responses = requests.map((req) => {
          if (req.type !== "n" && req.type !== "sig") {
            return { type: "error", error: "Unknown request type: " + req.type };
          }
          const fn = fns[req.type];
          if (typeof fn !== "function") {
            return { type: "error", error: "Failed to extract " + req.type + " function" };
          }
          try {
            const data = {};
            for (const ch of req.challenges) {
              data[ch] = fn(ch);
            }
            return { type: "result", data };
          } catch (err) {
            compiled.delete(key);
            return {
              type: "error",
              error: err instanceof Error ? (err.message + "\n" + (err.stack || "")) : String(err)
            };
          }
        });
        return JSON.stringify({ type: "result", compiled_hit: hit, responses });
      } catch (err) {
        compiled.delete(key);
        return JSON.stringify({
          type: "error",
          error: err instanceof Error ? (err.message + "\n" + (err.stack || "")) : String(err)
        });
      }
    }
  };
})();
"#;

const MAX_PLAYER_CACHE: usize = 4;
const MAX_DISK_PLAYERS: usize = 4;
const MAX_RESULT_CACHE: usize = 1024;
const MAX_DISK_BYTES: usize = 16 * 1024 * 1024;
const PREPROCESS_MEMORY_LIMIT: usize = 512 * 1024 * 1024;
const CACHED_MEMORY_LIMIT: usize = 192 * 1024 * 1024;
const PAGE_MEMORY_LIMIT: usize = 64 * 1024 * 1024;
const PREPROCESS_TIMEOUT: Duration = Duration::from_secs(30);
const CACHED_TIMEOUT: Duration = Duration::from_secs(15);
const PAGE_TIMEOUT: Duration = Duration::from_millis(1500);
const CACHE_HEADER_PREFIX: &str = "/* yucha-player ";
const CACHE_HEADER_SUFFIX: &str = " */\n";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
static WATCHDOG_ID: AtomicU64 = AtomicU64::new(1);

fn ensure_v8_initialized() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let platform = v8::new_default_platform(2, false).make_shared();
        v8::V8::initialize_platform(platform);
        v8::V8::initialize();
    });
}

struct WatchdogEntry {
    id: u64,
    deadline: Instant,
    handle: v8::IsolateHandle,
    timed_out: Arc<AtomicBool>,
}

struct Watchdog {
    state: Arc<(Mutex<Vec<WatchdogEntry>>, Condvar)>,
}

impl Watchdog {
    fn new() -> Self {
        let state: Arc<(Mutex<Vec<WatchdogEntry>>, Condvar)> = Arc::default();
        let bg = state.clone();
        let _ = std::thread::Builder::new()
            .name("yucha-v8-watchdog".into())
            .spawn(move || {
                let (lock, cvar) = &*bg;
                let mut entries = lock.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    while entries.is_empty() {
                        entries = cvar.wait(entries).unwrap_or_else(|e| e.into_inner());
                    }
                    let now = Instant::now();
                    let mut earliest = None;
                    let mut i = 0;
                    while i < entries.len() {
                        if entries[i].deadline <= now {
                            let expired = entries.swap_remove(i);
                            expired.timed_out.store(true, Ordering::Relaxed);
                            expired.handle.terminate_execution();
                        } else {
                            earliest = Some(match earliest {
                                Some(cur) if cur < entries[i].deadline => cur,
                                _ => entries[i].deadline,
                            });
                            i += 1;
                        }
                    }
                    if let Some(target) = earliest {
                        let wait = target.saturating_duration_since(Instant::now());
                        if !wait.is_zero() {
                            let (next, _) = cvar
                                .wait_timeout(entries, wait)
                                .unwrap_or_else(|e| e.into_inner());
                            entries = next;
                        }
                    }
                }
            });
        Self { state }
    }

    fn arm(&self, handle: v8::IsolateHandle, timeout: Duration) -> TimeoutGuard {
        let id = WATCHDOG_ID.fetch_add(1, Ordering::Relaxed);
        let timed_out = Arc::new(AtomicBool::new(false));
        let (lock, cvar) = &*self.state;
        if let Ok(mut entries) = lock.lock() {
            entries.push(WatchdogEntry {
                id,
                deadline: Instant::now() + timeout,
                handle,
                timed_out: timed_out.clone(),
            });
            cvar.notify_one();
        }
        TimeoutGuard {
            id,
            timed_out,
            state: self.state.clone(),
        }
    }
}

static WATCHDOG: LazyLock<Watchdog> = LazyLock::new(Watchdog::new);

struct TimeoutGuard {
    id: u64,
    timed_out: Arc<AtomicBool>,
    state: Arc<(Mutex<Vec<WatchdogEntry>>, Condvar)>,
}

impl TimeoutGuard {
    fn timed_out(&self) -> bool {
        self.timed_out.load(Ordering::Relaxed)
    }
}

impl Drop for TimeoutGuard {
    fn drop(&mut self) {
        if let Ok(mut entries) = self.state.0.lock()
            && let Some(pos) = entries.iter().position(|e| e.id == self.id)
        {
            entries.swap_remove(pos);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ChallengeKind {
    N,
    Sig,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SolveStage {
    ResultCache,
    CompiledCache,
    DiskCache,
    Preprocessed,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SolveMetrics {
    pub wall: Duration,
    pub cpu: Option<Duration>,
    pub stage: Option<SolveStage>,
    pub calls: usize,
}

impl SolveMetrics {
    pub(crate) fn merge(&mut self, other: Self) {
        self.wall += other.wall;
        self.cpu = match (self.cpu, other.cpu) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        };
        self.calls += other.calls;
        self.stage = match (self.stage, other.stage) {
            (Some(SolveStage::Preprocessed), _) | (_, Some(SolveStage::Preprocessed)) => {
                Some(SolveStage::Preprocessed)
            }
            (Some(SolveStage::DiskCache), _) | (_, Some(SolveStage::DiskCache)) => {
                Some(SolveStage::DiskCache)
            }
            (Some(SolveStage::CompiledCache), _) | (_, Some(SolveStage::CompiledCache)) => {
                Some(SolveStage::CompiledCache)
            }
            (a, b) => a.or(b),
        };
    }
}

#[derive(Clone, Debug, Default)]
pub struct SolvedChallenges {
    pub n: HashMap<String, String>,
    pub sig: HashMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SolverError {
    Runtime(String),
    Solver(String),
    Timeout,
}

impl std::fmt::Display for SolverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Runtime(msg) => write!(f, "JS sandbox error: {msg}"),
            Self::Solver(msg) => write!(f, "JS challenge solver failed: {msg}"),
            Self::Timeout => write!(f, "JS challenge solver timed out"),
        }
    }
}

impl std::error::Error for SolverError {}

#[derive(Deserialize)]
struct EjsOutput {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    preprocessed_player: Option<String>,
    #[serde(default)]
    compiled_hit: bool,
    #[serde(default)]
    responses: Vec<EjsResponse>,
}

#[derive(Deserialize)]
struct EjsResponse {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    data: HashMap<String, String>,
}

#[derive(Serialize)]
struct EjsRequest<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    challenges: &'a [String],
}

#[derive(Clone)]
struct CachedPlayer {
    code: Arc<String>,
    sts: Option<u32>,
}

#[derive(Default)]
struct CacheState {
    preprocessed: VecDeque<(String, CachedPlayer)>,
    results: HashMap<(String, ChallengeKind, String), String>,
    result_order: VecDeque<(String, ChallengeKind, String)>,
    disk_dir: Option<PathBuf>,
    in_flight: HashMap<String, Arc<(Mutex<bool>, Condvar)>>,
}

impl CacheState {
    fn get_preprocessed(&mut self, key: &str) -> Option<(CachedPlayer, bool)> {
        if let Some(pos) = self.preprocessed.iter().position(|(k, _)| k == key) {
            let entry = self.preprocessed.remove(pos)?;
            let value = entry.1.clone();
            self.preprocessed.push_back(entry);
            return Some((value, false));
        }
        if let Some(dir) = &self.disk_dir {
            let path = cache_file(dir, key);
            if let Some((_disk_key, player)) = read_disk_cache(&path) {
                self.insert_preprocessed_mem(key.to_owned(), player.clone());
                return Some((player, true));
            }
        }
        None
    }

    fn insert_preprocessed_mem(&mut self, key: String, player: CachedPlayer) {
        self.preprocessed.retain(|(k, _)| k != &key);
        while self.preprocessed.len() >= MAX_PLAYER_CACHE {
            self.preprocessed.pop_front();
        }
        self.preprocessed.push_back((key, player));
    }

    fn insert_preprocessed(&mut self, key: String, code: Arc<String>, sts: Option<u32>) {
        if let Some(dir) = &self.disk_dir {
            let _ = write_disk_cache(dir, &key, sts, &code);
        }
        self.insert_preprocessed_mem(key, CachedPlayer { code, sts });
    }

    fn latest_disk_player(&mut self) -> Option<(String, CachedPlayer)> {
        if let Some((key, player)) = self.preprocessed.back() {
            return Some((key.clone(), player.clone()));
        }
        let dir = self.disk_dir.as_ref()?;
        let entries = fs::read_dir(dir).ok()?;
        let mut files: Vec<(SystemTime, PathBuf)> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some("js") {
                    return None;
                }
                let meta = path.symlink_metadata().ok()?;
                if !meta.is_file() || meta.len() as usize > MAX_DISK_BYTES {
                    return None;
                }
                Some((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), path))
            })
            .collect();
        files.sort_by_key(|a| std::cmp::Reverse(a.0));
        for (_, path) in files {
            if let Some((Some(key), player)) = read_disk_cache(&path)
                && player_version::script(&key).is_some()
                && cache_file(dir, &key) == path
            {
                self.insert_preprocessed_mem(key.clone(), player.clone());
                return Some((key, player));
            }
        }
        None
    }

    fn get_result(&self, player_key: &str, kind: ChallengeKind, input: &str) -> Option<String> {
        self.results
            .get(&(player_key.to_owned(), kind, input.to_owned()))
            .cloned()
    }

    fn insert_result(
        &mut self,
        player_key: &str,
        kind: ChallengeKind,
        input: String,
        output: String,
    ) {
        let key = (player_key.to_owned(), kind, input);
        if self.results.contains_key(&key) {
            return;
        }
        while self.result_order.len() >= MAX_RESULT_CACHE {
            if let Some(old) = self.result_order.pop_front() {
                self.results.remove(&old);
            }
        }
        self.result_order.push_back(key.clone());
        self.results.insert(key, output);
    }
}

fn cache_file(dir: &Path, key: &str) -> PathBuf {
    use sha1::{Digest, Sha1};
    let mut hasher = Sha1::new();
    hasher.update(b"ejs-");
    hasher.update(EJS_VERSION.as_bytes());
    hasher.update(b":");
    hasher.update(key.as_bytes());
    let hex = format!("{:x}.js", hasher.finalize());
    dir.join(hex)
}

fn parse_cache_header(text: &str) -> (Option<String>, Option<u32>, &str) {
    let Some(rest) = text.strip_prefix(CACHE_HEADER_PREFIX) else {
        return (None, None, text);
    };
    let Some((header, body)) = rest.split_once(CACHE_HEADER_SUFFIX) else {
        return (None, None, text);
    };
    let mut sts = None;
    let mut key = None;
    for part in header.split_ascii_whitespace() {
        if let Some(raw) = part.strip_prefix("sts=") {
            sts = raw.parse::<u32>().ok().filter(|&n| n > 0);
        } else if let Some(raw) = part.strip_prefix("key=") {
            key = player_version::script(raw).map(|u| u.into());
        }
    }
    (key, sts, body)
}

fn read_disk_cache(path: &Path) -> Option<(Option<String>, CachedPlayer)> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() as usize > MAX_DISK_BYTES {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let (key, sts, body) = parse_cache_header(&text);
    if body.is_empty() {
        return None;
    }
    Some((
        key,
        CachedPlayer {
            code: Arc::new(body.to_owned()),
            sts,
        },
    ))
}

fn write_disk_cache(dir: &Path, key: &str, sts: Option<u32>, code: &str) -> std::io::Result<()> {
    if code.is_empty() || code.len() > MAX_DISK_BYTES {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    let dest = cache_file(dir, key);
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".tmp-{}-{seq}", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    if let Some(valid_key) = player_version::script(key) {
        write!(file, "{CACHE_HEADER_PREFIX}")?;
        if let Some(sts) = sts {
            write!(file, "sts={sts} ")?;
        }
        write!(file, "key={valid_key}{CACHE_HEADER_SUFFIX}")?;
    }
    file.write_all(code.as_bytes())?;
    file.flush()?;
    drop(file);
    if let Err(err) = fs::rename(&tmp, &dest) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    prune_disk_cache(dir);
    Ok(())
}

fn prune_disk_cache(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("js") {
                return None;
            }
            let meta = path.symlink_metadata().ok()?;
            meta.is_file()
                .then(|| (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), path))
        })
        .collect();
    if files.len() <= MAX_DISK_PLAYERS {
        return;
    }
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (_, stale) in files.into_iter().skip(MAX_DISK_PLAYERS) {
        let _ = fs::remove_file(stale);
    }
}

fn thread_cpu_time() -> Option<Duration> {
    let ts = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    if ts.tv_sec < 0 || ts.tv_nsec < 0 {
        return None;
    }
    Some(Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32))
}

fn new_context(isolate: &mut v8::OwnedIsolate) -> v8::Global<v8::Context> {
    let hs = pin!(v8::HandleScope::new(isolate));
    let hs = &hs.init();
    let ctx = v8::Context::new(hs, Default::default());
    v8::Global::new(hs, ctx)
}

fn eval_in_context(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    stage: &str,
    source: &str,
    timeout: Duration,
) -> Result<String, SolverError> {
    let guard = WATCHDOG.arm(isolate.thread_safe_handle(), timeout);
    let hs = pin!(v8::HandleScope::new(isolate));
    let mut hs = hs.init();
    let ctx = v8::Local::new(&hs, context);
    let scope = &mut v8::ContextScope::new(&mut hs, ctx);
    let tc = pin!(v8::TryCatch::new(scope));
    let tc = &tc.init();
    let Some(code) = v8::String::new(tc, source) else {
        return Err(SolverError::Runtime(format!("{stage}: string too large")));
    };
    let Some(script) = v8::Script::compile(tc, code, None) else {
        return Err(tc_error(tc, &guard, stage));
    };
    let Some(value) = script.run(tc) else {
        return Err(tc_error(tc, &guard, stage));
    };
    Ok(value.to_rust_string_lossy(tc))
}

fn call_in_context(
    isolate: &mut v8::OwnedIsolate,
    context: &v8::Global<v8::Context>,
    stage: &str,
    owner: Option<&str>,
    method: &str,
    args: &[Arg<'_>],
    timeout: Duration,
) -> Result<String, SolverError> {
    let guard = WATCHDOG.arm(isolate.thread_safe_handle(), timeout);
    let hs = pin!(v8::HandleScope::new(isolate));
    let mut hs = hs.init();
    let ctx = v8::Local::new(&hs, context);
    let scope = &mut v8::ContextScope::new(&mut hs, ctx);
    let tc = pin!(v8::TryCatch::new(scope));
    let tc = &tc.init();
    let global = ctx.global(tc);
    let receiver: v8::Local<v8::Object> = match owner {
        Some(name) => {
            let key = v8::String::new(tc, name)
                .ok_or_else(|| SolverError::Runtime(format!("{stage}: bad key")))?;
            let val = global
                .get(tc, key.into())
                .ok_or_else(|| tc_error(tc, &guard, stage))?;
            v8::Local::<v8::Object>::try_from(val)
                .map_err(|_| SolverError::Runtime(format!("{stage}: missing {name}")))?
        }
        None => global,
    };
    let fn_key = v8::String::new(tc, method)
        .ok_or_else(|| SolverError::Runtime(format!("{stage}: bad method")))?;
    let fn_val = receiver
        .get(tc, fn_key.into())
        .ok_or_else(|| tc_error(tc, &guard, stage))?;
    let func = v8::Local::<v8::Function>::try_from(fn_val)
        .map_err(|_| SolverError::Runtime(format!("{stage}: {method} is not a function")))?;
    let mut js_args: Vec<v8::Local<v8::Value>> = Vec::with_capacity(args.len());
    for arg in args {
        let val: v8::Local<v8::Value> = match *arg {
            Arg::Str(s) => v8::String::new(tc, s)
                .ok_or_else(|| SolverError::Runtime(format!("{stage}: arg too large")))?
                .into(),
            Arg::Bool(b) => v8::Boolean::new(tc, b).into(),
        };
        js_args.push(val);
    }
    let Some(result) = func.call(tc, receiver.into(), &js_args) else {
        return Err(tc_error(tc, &guard, stage));
    };
    Ok(result.to_rust_string_lossy(tc))
}

struct V8Slot {
    // Drop Global handles before OwnedIsolate.
    context: v8::Global<v8::Context>,
    isolate: v8::OwnedIsolate,
}

impl V8Slot {
    fn new(memory_limit: usize) -> Self {
        ensure_v8_initialized();
        let params = v8::CreateParams::default().heap_limits(0, memory_limit);
        let mut isolate = v8::Isolate::new(params);
        let context = new_context(&mut isolate);
        Self { context, isolate }
    }

    fn eval(
        &mut self,
        stage: &str,
        source: &str,
        timeout: Duration,
    ) -> Result<String, SolverError> {
        eval_in_context(&mut self.isolate, &self.context, stage, source, timeout)
    }

    fn call_method(
        &mut self,
        stage: &str,
        owner: Option<&str>,
        method: &str,
        args: &[Arg<'_>],
        timeout: Duration,
    ) -> Result<String, SolverError> {
        call_in_context(
            &mut self.isolate,
            &self.context,
            stage,
            owner,
            method,
            args,
            timeout,
        )
    }
}

/// One V8 isolate on the warm worker thread hosting two isolated JS contexts
/// (solver and page scanner) so the thread never enters overlapping isolates.
struct WarmIsolate {
    // Drop Global handles before OwnedIsolate.
    solver_ctx: Option<v8::Global<v8::Context>>,
    page_ctx: Option<v8::Global<v8::Context>>,
    isolate: v8::OwnedIsolate,
}

impl WarmIsolate {
    fn new() -> Self {
        ensure_v8_initialized();
        let params = v8::CreateParams::default().heap_limits(0, CACHED_MEMORY_LIMIT);
        let isolate = v8::Isolate::new(params);
        Self {
            solver_ctx: None,
            page_ctx: None,
            isolate,
        }
    }

    fn ensure_solver(&mut self) -> Result<(), SolverError> {
        if self.solver_ctx.is_some() {
            return Ok(());
        }
        let ctx = new_context(&mut self.isolate);
        eval_in_context(&mut self.isolate, &ctx, "shim", SHIM, CACHED_TIMEOUT)?;
        eval_in_context(
            &mut self.isolate,
            &ctx,
            "compiled_runner",
            COMPILED_RUNNER,
            CACHED_TIMEOUT,
        )?;
        self.solver_ctx = Some(ctx);
        Ok(())
    }

    fn ensure_page(&mut self) -> Result<(), SolverError> {
        if self.page_ctx.is_some() {
            return Ok(());
        }
        let ctx = new_context(&mut self.isolate);
        let init_src = format!(
            "globalThis.__yucha_page = (html, player) => JSON.stringify(({PAGE_SCANNER})(html, player));"
        );
        eval_in_context(
            &mut self.isolate,
            &ctx,
            "page_scanner",
            &init_src,
            PAGE_TIMEOUT,
        )?;
        self.page_ctx = Some(ctx);
        Ok(())
    }

    fn call_solver(
        &mut self,
        stage: &str,
        method: &str,
        args: &[Arg<'_>],
    ) -> Result<String, SolverError> {
        self.ensure_solver()?;
        let ctx = self
            .solver_ctx
            .as_ref()
            .ok_or_else(|| SolverError::Runtime("solver context missing".into()))?;
        call_in_context(
            &mut self.isolate,
            ctx,
            stage,
            Some("__yucha_runner"),
            method,
            args,
            CACHED_TIMEOUT,
        )
    }

    fn call_page(&mut self, page: &str, player: bool) -> Result<String, SolverError> {
        self.ensure_page()?;
        let ctx = self
            .page_ctx
            .as_ref()
            .ok_or_else(|| SolverError::Runtime("page context missing".into()))?;
        call_in_context(
            &mut self.isolate,
            ctx,
            "page_scan",
            None,
            "__yucha_page",
            &[Arg::Str(page), Arg::Bool(player)],
            PAGE_TIMEOUT,
        )
    }

    fn trim_memory(&mut self) {
        self.isolate.low_memory_notification();
    }
}

enum Arg<'a> {
    Str(&'a str),
    Bool(bool),
}

fn tc_error(
    tc: &v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>,
    guard: &TimeoutGuard,
    stage: &str,
) -> SolverError {
    if guard.timed_out() || tc.has_terminated() {
        return SolverError::Timeout;
    }
    if let Some(stack) = tc.stack_trace() {
        return SolverError::Runtime(format!("{stage}: {}", stack.to_rust_string_lossy(tc)));
    }
    if let Some(exc) = tc.exception() {
        return SolverError::Runtime(format!("{stage}: {}", exc.to_rust_string_lossy(tc)));
    }
    SolverError::Runtime(format!("{stage}: execution failed"))
}

type SolveReply = Result<(String, Duration, Option<Duration>), SolverError>;

enum WorkerCommand {
    Precompile {
        key: String,
        preprocessed: Arc<String>,
    },
    SolveCompiled {
        key: String,
        preprocessed: Arc<String>,
        requests_json: String,
        reply: mpsc::SyncSender<SolveReply>,
    },
    ScanPage {
        page: String,
        player: bool,
        reply: mpsc::SyncSender<Result<Vec<Vec<String>>, ()>>,
    },
}

struct WarmWorker {
    tx: mpsc::Sender<WorkerCommand>,
}

impl WarmWorker {
    fn spawn() -> Result<Self, SolverError> {
        let (tx, rx) = mpsc::channel::<WorkerCommand>();
        std::thread::Builder::new()
            .name("yucha-v8".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || worker_loop(rx))
            .map_err(|e| SolverError::Runtime(format!("spawn v8 worker failed: {e}")))?;
        Ok(Self { tx })
    }
}

pub(crate) fn scan_page_standalone(page: &str, player: bool) -> Result<Vec<Vec<String>>, ()> {
    let mut slot = V8Slot::new(PAGE_MEMORY_LIMIT);
    let init_src = format!(
        "globalThis.__yucha_page = (html, player) => JSON.stringify(({PAGE_SCANNER})(html, player));"
    );
    slot.eval("page_scanner", &init_src, PAGE_TIMEOUT)
        .map_err(|_| ())?;
    let json = slot
        .call_method(
            "page_scan",
            None,
            "__yucha_page",
            &[Arg::Str(page), Arg::Bool(player)],
            PAGE_TIMEOUT,
        )
        .map_err(|_| ())?;
    serde_json::from_str(&json).map_err(|_| ())
}

fn worker_loop(rx: mpsc::Receiver<WorkerCommand>) {
    let mut vm: Option<WarmIsolate> = None;

    while let Ok(cmd) = rx.recv() {
        match cmd {
            WorkerCommand::Precompile { key, preprocessed } => {
                let slot = vm.get_or_insert_with(WarmIsolate::new);
                let _ = slot.ensure_page();
                let ok = slot.call_solver(
                    "precompile",
                    "precompile",
                    &[Arg::Str(key.as_str()), Arg::Str(preprocessed.as_str())],
                );
                if ok.is_err() {
                    vm = None;
                } else {
                    slot.trim_memory();
                }
            }
            WorkerCommand::SolveCompiled {
                key,
                preprocessed,
                requests_json,
                reply,
            } => {
                let wall_start = Instant::now();
                let cpu_start = thread_cpu_time();
                let slot = vm.get_or_insert_with(WarmIsolate::new);
                let result = slot.call_solver(
                    "solve",
                    "solve",
                    &[
                        Arg::Str(key.as_str()),
                        Arg::Str(preprocessed.as_str()),
                        Arg::Str(requests_json.as_str()),
                    ],
                );
                let wall = wall_start.elapsed();
                let cpu = cpu_start
                    .zip(thread_cpu_time())
                    .map(|(a, b)| b.saturating_sub(a));
                match result {
                    Ok(out) => {
                        let _ = reply.send(Ok((out, wall, cpu)));
                    }
                    Err(err) => {
                        // Reset the isolate after any fault so bad state cannot linger.
                        vm = None;
                        let _ = reply.send(Err(err));
                    }
                }
            }
            WorkerCommand::ScanPage {
                page,
                player,
                reply,
            } => {
                let slot = vm.get_or_insert_with(WarmIsolate::new);
                let result = slot
                    .call_page(page.as_str(), player)
                    .ok()
                    .and_then(|json| serde_json::from_str::<Vec<Vec<String>>>(&json).ok());
                match result {
                    Some(entries) => {
                        let _ = reply.send(Ok(entries));
                    }
                    None => {
                        vm = None;
                        let _ = reply.send(Err(()));
                    }
                }
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct ChallengeSolver {
    cache: Arc<Mutex<CacheState>>,
    worker: Arc<Mutex<Option<WarmWorker>>>,
}

impl ChallengeSolver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_disk_cache(dir: PathBuf) -> Self {
        let state = CacheState {
            disk_dir: Some(dir),
            ..Default::default()
        };
        Self {
            cache: Arc::new(Mutex::new(state)),
            worker: Arc::new(Mutex::new(None)),
        }
    }

    fn worker_tx(&self) -> Result<mpsc::Sender<WorkerCommand>, SolverError> {
        let mut guard = self
            .worker
            .lock()
            .map_err(|_| SolverError::Runtime("worker lock poisoned".into()))?;
        if let Some(worker) = guard.as_ref() {
            return Ok(worker.tx.clone());
        }
        let worker = WarmWorker::spawn()?;
        let tx = worker.tx.clone();
        *guard = Some(worker);
        Ok(tx)
    }

    /// Pre-initialize the warm V8 worker and pre-compile the newest cached player
    /// from disk without performing any network request or reading cookies.
    pub fn warm(&self) {
        let Ok(tx) = self.worker_tx() else { return };
        let latest = self
            .cache
            .lock()
            .ok()
            .and_then(|mut c| c.latest_disk_player());
        if let Some((key, player)) = latest {
            let _ = tx.send(WorkerCommand::Precompile {
                key,
                preprocessed: player.code,
            });
        } else {
            let _ = tx.send(WorkerCommand::ScanPage {
                page: String::new(),
                player: true,
                reply: mpsc::sync_channel(1).0,
            });
        }
    }

    /// Pre-compile a specific already-cached player key asynchronously so it overlaps
    /// with in-flight network API requests without blocking `Watch::parse`.
    pub fn precompile_cached(&self, player_key: &str) {
        let player = self
            .cache
            .lock()
            .ok()
            .and_then(|mut c| c.get_preprocessed(player_key))
            .map(|(player, _)| player.code);
        if let Some(preprocessed) = player
            && let Ok(tx) = self.worker_tx()
        {
            let _ = tx.send(WorkerCommand::Precompile {
                key: player_key.to_owned(),
                preprocessed,
            });
        }
    }

    #[cfg(test)]
    pub(crate) fn seed_test_player(&self, key: &str, sts: Option<u32>, preprocessed: &str) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert_preprocessed(key.to_owned(), Arc::new(preprocessed.to_owned()), sts);
        }
    }

    pub fn has_preprocessed(&self, player_key: &str) -> bool {
        self.cache
            .lock()
            .ok()
            .and_then(|mut c| c.get_preprocessed(player_key))
            .is_some()
    }

    pub fn cached_sts(&self, player_key: &str) -> Option<u32> {
        self.cache
            .lock()
            .ok()
            .and_then(|mut c| c.get_preprocessed(player_key))
            .and_then(|(player, _)| player.sts)
    }

    pub(crate) fn scan_page(&self, page: &str, player: bool) -> Result<Vec<Vec<String>>, ()> {
        let tx = self.worker_tx().map_err(|_| ())?;
        let (reply, rx) = mpsc::sync_channel(1);
        tx.send(WorkerCommand::ScanPage {
            page: page.to_owned(),
            player,
            reply,
        })
        .map_err(|_| ())?;
        rx.recv().map_err(|_| ())?
    }

    /// Solve batches of `n` and `sig` challenges for a given YouTube player (`player_key`).
    /// Returns both the solved map and exact wall/CPU timings.
    pub fn solve_timed(
        &self,
        player_key: &str,
        player_source: Option<&str>,
        sts: Option<u32>,
        n_inputs: &[String],
        sig_inputs: &[String],
    ) -> Result<(SolvedChallenges, SolveMetrics), SolverError> {
        let mut solved = SolvedChallenges::default();
        let mut missing_n = Vec::new();
        let mut missing_sig = Vec::new();

        // Single-flight coordination for cold preprocessing of the exact same player_key.
        let (cached_preprocessed, from_disk) = loop {
            let wait_pair = {
                let mut cache = self
                    .cache
                    .lock()
                    .map_err(|_| SolverError::Runtime("cache poisoned".into()))?;
                missing_n.clear();
                missing_sig.clear();
                for input in n_inputs {
                    if let Some(out) = cache.get_result(player_key, ChallengeKind::N, input) {
                        solved.n.insert(input.clone(), out);
                    } else if !missing_n.contains(input) {
                        missing_n.push(input.clone());
                    }
                }
                for input in sig_inputs {
                    if let Some(out) = cache.get_result(player_key, ChallengeKind::Sig, input) {
                        solved.sig.insert(input.clone(), out);
                    } else if !missing_sig.contains(input) {
                        missing_sig.push(input.clone());
                    }
                }
                if missing_n.is_empty() && missing_sig.is_empty() {
                    return Ok((
                        solved,
                        SolveMetrics {
                            wall: Duration::ZERO,
                            cpu: Some(Duration::ZERO),
                            stage: Some(SolveStage::ResultCache),
                            calls: 0,
                        },
                    ));
                }
                if let Some((player, disk)) = cache.get_preprocessed(player_key) {
                    break (Some(player), disk);
                }
                if let Some(flight) = cache.in_flight.get(player_key).cloned() {
                    Some(flight)
                } else if player_source.is_some() {
                    let flight = Arc::new((Mutex::new(false), Condvar::new()));
                    cache.in_flight.insert(player_key.to_owned(), flight);
                    None
                } else {
                    return Err(SolverError::Solver("missing player JS source".into()));
                }
            };
            if let Some(flight) = wait_pair {
                let (lock, cvar) = &*flight;
                let mut done = lock
                    .lock()
                    .map_err(|_| SolverError::Runtime("flight lock poisoned".into()))?;
                while !*done {
                    done = cvar
                        .wait(done)
                        .map_err(|_| SolverError::Runtime("flight wait poisoned".into()))?;
                }
            } else {
                break (None, false);
            }
        };

        let _flight_guard = cached_preprocessed.is_none().then(|| FlightGuard {
            cache: self.cache.clone(),
            key: player_key.to_owned(),
        });

        let mut requests = Vec::new();
        let mut order = Vec::new();
        if !missing_n.is_empty() {
            requests.push(EjsRequest {
                kind: "n",
                challenges: &missing_n,
            });
            order.push(ChallengeKind::N);
        }
        if !missing_sig.is_empty() {
            requests.push(EjsRequest {
                kind: "sig",
                challenges: &missing_sig,
            });
            order.push(ChallengeKind::Sig);
        }

        let (parsed, metrics) = if let Some(preprocessed) = cached_preprocessed {
            let requests_json = serde_json::to_string(&requests)
                .map_err(|e| SolverError::Runtime(format!("serialize failed: {e}")))?;
            let tx = self.worker_tx()?;
            let (reply, rx) = mpsc::sync_channel(1);
            tx.send(WorkerCommand::SolveCompiled {
                key: player_key.to_owned(),
                preprocessed: preprocessed.code,
                requests_json,
                reply,
            })
            .map_err(|_| SolverError::Runtime("v8 worker closed".into()))?;
            let (raw_output, wall, cpu) = rx
                .recv()
                .map_err(|_| SolverError::Runtime("v8 worker exited".into()))??;
            let parsed: EjsOutput = serde_json::from_str(&raw_output)
                .map_err(|e| SolverError::Solver(format!("invalid solver JSON: {e}")))?;
            let stage = if parsed.compiled_hit {
                SolveStage::CompiledCache
            } else if from_disk {
                SolveStage::DiskCache
            } else {
                SolveStage::CompiledCache
            };
            (
                parsed,
                SolveMetrics {
                    wall,
                    cpu,
                    stage: Some(stage),
                    calls: 1,
                },
            )
        } else {
            let raw_player = player_source
                .ok_or_else(|| SolverError::Solver("missing player JS source".into()))?;
            let payload = json!({
                "type": "player",
                "player": raw_player,
                "output_preprocessed": true,
                "requests": requests,
            });
            let input_json = serde_json::to_string(&payload)
                .map_err(|e| SolverError::Runtime(format!("serialize failed: {e}")))?;
            let (raw_output, wall, cpu) = run_preprocess_sandbox(&input_json)?;
            let parsed: EjsOutput = serde_json::from_str(&raw_output)
                .map_err(|e| SolverError::Solver(format!("invalid solver JSON: {e}")))?;
            (
                parsed,
                SolveMetrics {
                    wall,
                    cpu,
                    stage: Some(SolveStage::Preprocessed),
                    calls: 1,
                },
            )
        };

        if parsed.kind != "result" {
            return Err(SolverError::Solver(
                parsed
                    .error
                    .unwrap_or_else(|| "unknown solver error".into()),
            ));
        }

        let new_preprocessed = parsed
            .preprocessed_player
            .filter(|p| !p.is_empty())
            .map(Arc::new);

        {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| SolverError::Runtime("cache poisoned".into()))?;
            if let Some(code) = &new_preprocessed {
                cache.insert_preprocessed(player_key.to_owned(), code.clone(), sts);
            }
            let mut any_error: Option<String> = None;
            for (kind, resp) in order.into_iter().zip(parsed.responses) {
                if resp.kind == "result" {
                    for (k, v) in resp.data {
                        cache.insert_result(player_key, kind, k.clone(), v.clone());
                        match kind {
                            ChallengeKind::N => {
                                solved.n.insert(k, v);
                            }
                            ChallengeKind::Sig => {
                                solved.sig.insert(k, v);
                            }
                        }
                    }
                } else {
                    let err = resp.error.unwrap_or_else(|| "challenge failed".into());
                    any_error.get_or_insert(err);
                }
            }
            if solved.n.is_empty()
                && solved.sig.is_empty()
                && let Some(err) = any_error
            {
                return Err(SolverError::Solver(err));
            }
        }

        // Precompile the freshly preprocessed player asynchronously in the warm worker
        // so the very next video hits the in-JS compiled function map immediately.
        if let Some(code) = new_preprocessed
            && let Ok(tx) = self.worker_tx()
        {
            let _ = tx.send(WorkerCommand::Precompile {
                key: player_key.to_owned(),
                preprocessed: code,
            });
        }

        Ok((solved, metrics))
    }

    pub fn solve(
        &self,
        player_key: &str,
        player_source: Option<&str>,
        n_inputs: &[String],
        sig_inputs: &[String],
    ) -> Result<SolvedChallenges, SolverError> {
        self.solve_timed(player_key, player_source, None, n_inputs, sig_inputs)
            .map(|(solved, _)| solved)
    }
}

struct FlightGuard {
    cache: Arc<Mutex<CacheState>>,
    key: String,
}

impl Drop for FlightGuard {
    fn drop(&mut self) {
        if let Ok(mut cache) = self.cache.lock()
            && let Some(flight) = cache.in_flight.remove(&self.key)
            && let Ok(mut done) = flight.0.lock()
        {
            *done = true;
            flight.1.notify_all();
        }
    }
}

fn run_preprocess_sandbox(
    input_json: &str,
) -> Result<(String, Duration, Option<Duration>), SolverError> {
    let payload = input_json.to_owned();
    let handle = std::thread::Builder::new()
        .name("yucha-v8-preprocess".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || run_preprocess_on_thread(&payload))
        .map_err(|e| SolverError::Runtime(format!("spawn preprocess thread failed: {e}")))?;
    handle
        .join()
        .map_err(|_| SolverError::Runtime("preprocess sandbox panicked".into()))?
}

fn run_preprocess_on_thread(
    input_json: &str,
) -> Result<(String, Duration, Option<Duration>), SolverError> {
    let wall_start = Instant::now();
    let cpu_start = thread_cpu_time();
    let mut slot = V8Slot::new(PREPROCESS_MEMORY_LIMIT);
    let result = (|| -> Result<String, SolverError> {
        slot.eval("shim", SHIM, PREPROCESS_TIMEOUT)?;
        slot.eval("lib", SOLVER_LIB, PREPROCESS_TIMEOUT)?;
        slot.eval("core", SOLVER_CORE, PREPROCESS_TIMEOUT)?;
        slot.eval("runner", PREPROCESS_RUNNER, PREPROCESS_TIMEOUT)?;
        slot.call_method(
            "preprocess",
            None,
            "__yucha_preprocess",
            &[Arg::Str(input_json)],
            PREPROCESS_TIMEOUT,
        )
    })();
    let wall = wall_start.elapsed();
    let cpu = cpu_start
        .zip(thread_cpu_time())
        .map(|(a, b)| b.saturating_sub(a));
    result.map(|out| (out, wall, cpu))
}

/// Verify embedded V8, the compiled runner, the page scanner, and the EJS solver bundle load.
pub(crate) fn self_test() -> bool {
    let mut slot = V8Slot::new(CACHED_MEMORY_LIMIT);
    let timeout = Duration::from_secs(10);
    let init_page = format!(
        "globalThis.__yucha_page = (html, player) => JSON.stringify(({PAGE_SCANNER})(html, player));"
    );
    slot.eval("shim", SHIM, timeout).is_ok()
        && slot.eval("lib", SOLVER_LIB, timeout).is_ok()
        && slot.eval("core", SOLVER_CORE, timeout).is_ok()
        && slot.eval("compiled_runner", COMPILED_RUNNER, timeout).is_ok()
        && slot.eval("page_scanner", &init_page, timeout).is_ok()
        && slot
            .eval(
                "check",
                "typeof (typeof jsc === 'function' ? jsc : jsc.default) === 'function' && typeof __yucha_runner.solve === 'function' && typeof __yucha_page === 'function'",
                timeout,
            )
            .is_ok_and(|v| v == "true")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOCK_PREPROCESSED: &str = r#"
_result.n = (input) => "n_" + input.split("").reverse().join("");
_result.sig = (input) => "sig_" + input.toUpperCase();
"#;

    #[test]
    fn self_test_verifies_embedded_v8_and_ejs() {
        assert!(self_test());
        assert!(
            v8_version()
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
        );
    }

    #[test]
    fn sandbox_terminates_infinite_loops_on_timeout() {
        let mut slot = V8Slot::new(PAGE_MEMORY_LIMIT);
        let err = slot
            .eval("loop", "while (true) {}", Duration::from_millis(60))
            .unwrap_err();
        assert_eq!(err, SolverError::Timeout);
    }

    #[test]
    fn sandbox_loads_ejs_and_rejects_empty_player_cleanly() {
        let solver = ChallengeSolver::new();
        let err = solver
            .solve(
                "https://www.youtube.com/s/player/00000000/base.js",
                Some("var _yt_player={};"),
                &["abc".into()],
                &[],
            )
            .unwrap_err();
        assert!(matches!(err, SolverError::Solver(_)));
    }

    #[test]
    fn warm_compiled_cache_and_disk_cache_reuse_player_and_sts() {
        let dir = tempfile::tempdir().unwrap();
        let key = "https://www.youtube.com/s/player/12345678/player_ias.vflset/en_US/base.js";
        write_disk_cache(dir.path(), key, Some(20123), MOCK_PREPROCESSED).unwrap();

        let solver = ChallengeSolver::with_disk_cache(dir.path().to_owned());
        assert_eq!(solver.cached_sts(key), Some(20123));
        solver.warm();

        let (res1, m1) = solver
            .solve_timed(key, None, None, &["abc".into()], &["xyz".into()])
            .unwrap();
        assert_eq!(res1.n.get("abc").map(String::as_str), Some("n_cba"));
        assert_eq!(res1.sig.get("xyz").map(String::as_str), Some("sig_XYZ"));
        assert_eq!(m1.calls, 1);
        assert!(m1.cpu.is_some());

        // Second video with a brand-new challenge hits CompiledCache directly.
        let (res2, m2) = solver
            .solve_timed(key, None, None, &["hello".into()], &[])
            .unwrap();
        assert_eq!(res2.n.get("hello").map(String::as_str), Some("n_olleh"));
        assert_eq!(m2.stage, Some(SolveStage::CompiledCache));
        assert_eq!(m2.calls, 1);

        // Repeated identical challenge hits ResultCache with zero JS calls.
        let (res3, m3) = solver
            .solve_timed(key, None, None, &["hello".into()], &[])
            .unwrap();
        assert_eq!(res3.n.get("hello").map(String::as_str), Some("n_olleh"));
        assert_eq!(m3.stage, Some(SolveStage::ResultCache));
        assert_eq!(m3.calls, 0);
    }

    #[test]
    fn disk_cache_prunes_stale_entries_and_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..6 {
            let key = format!("https://www.youtube.com/s/player/0000000{i}/base.js");
            write_disk_cache(dir.path(), &key, Some(20000 + i), MOCK_PREPROCESSED).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        let count = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("js"))
            .count();
        assert_eq!(count, MAX_DISK_PLAYERS);

        let link_key = "https://www.youtube.com/s/player/aaaaaaaa/base.js";
        let target = dir.path().join("target.txt");
        fs::write(&target, MOCK_PREPROCESSED).unwrap();
        std::os::unix::fs::symlink(&target, cache_file(dir.path(), link_key)).unwrap();
        let solver = ChallengeSolver::with_disk_cache(dir.path().to_owned());
        assert!(!solver.has_preprocessed(link_key));
    }

    #[test]
    #[ignore = "set YUCHA_TEST_PLAYER_JS to a local YouTube base.js file to benchmark live solving"]
    fn solves_real_player_js_and_benchmarks_warm_cache() {
        let path = std::env::var("YUCHA_TEST_PLAYER_JS").expect("YUCHA_TEST_PLAYER_JS");
        let source = fs::read_to_string(path).expect("read player js");
        let dir = tempfile::tempdir().unwrap();
        let key = "https://www.youtube.com/s/player/e03ac44d/player_es6_tcl.vflset/en_US/base.js";
        let solver = ChallengeSolver::with_disk_cache(dir.path().to_owned());

        let (res1, m1) = solver
            .solve_timed(
                key,
                Some(&source),
                Some(20123),
                &["abcdef123456".into()],
                &["abcdef1234567890abcdef1234567890abcdef1234567890".into()],
            )
            .expect("solve live player");
        assert!(
            res1.n
                .get("abcdef123456")
                .is_some_and(|v| v != "abcdef123456")
        );
        assert!(
            res1.sig
                .get("abcdef1234567890abcdef1234567890abcdef1234567890")
                .is_some_and(|v| v != "abcdef1234567890abcdef1234567890abcdef1234567890")
        );
        // Let background precompile finish before measuring warm hit.
        std::thread::sleep(Duration::from_millis(250));

        let (res2, m2) = solver
            .solve_timed(
                key,
                None,
                None,
                &["xyz987654321".into()],
                &["1234567890abcdef1234567890abcdef1234567890abcdef".into()],
            )
            .expect("warm compiled solve");
        assert_eq!(m2.stage, Some(SolveStage::CompiledCache));
        assert!(
            res2.n
                .get("xyz987654321")
                .is_some_and(|v| v != "xyz987654321")
        );

        // Simulated restart with disk cache + warm() on link dialog open.
        let solver2 = ChallengeSolver::with_disk_cache(dir.path().to_owned());
        let t_disk_cold = Instant::now();
        let (res3, m3) = solver2
            .solve_timed(key, None, None, &["diskcheck999".into()], &[])
            .expect("disk cache cold solve");
        let disk_cold_wall = t_disk_cold.elapsed();
        assert_eq!(m3.stage, Some(SolveStage::DiskCache));
        assert!(
            res3.n
                .get("diskcheck999")
                .is_some_and(|v| v != "diskcheck999")
        );

        let solver3 = ChallengeSolver::with_disk_cache(dir.path().to_owned());
        solver3.warm();
        std::thread::sleep(Duration::from_millis(400));
        let (res4, m4) = solver3
            .solve_timed(key, None, None, &["warmrestart1".into()], &[])
            .expect("warm restart solve");
        assert_eq!(m4.stage, Some(SolveStage::CompiledCache));
        assert!(
            res4.n
                .get("warmrestart1")
                .is_some_and(|v| v != "warmrestart1")
        );

        eprintln!(
            "V8 ({}):\n  cold_preprocess={:?} cpu={:?}\n  warm_compiled={:?} cpu={:?}\n  disk_cold={:?} (metrics={:?})\n  disk_prewarmed={:?} cpu={:?}\n  n1={:?} sig1={:?}\n  n2={:?}",
            v8_version(),
            m1.wall,
            m1.cpu,
            m2.wall,
            m2.cpu,
            disk_cold_wall,
            m3.wall,
            m4.wall,
            m4.cpu,
            res1.n,
            res1.sig,
            res2.n
        );
    }
}
