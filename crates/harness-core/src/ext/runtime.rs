//! The QuickJS runtime. One worker thread owns the runtime and context (QuickJS values are not
//! `Send`); the rest of the core talks to it with JSON strings over a channel.

use super::host;
use super::LoadError;
use rquickjs::{
    CatchResultExt, CaughtError, Context, Ctx, Exception, Function, Module, Object, Runtime,
};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PRELUDE: &str = include_str!("prelude.js");
/// CPU time one hook (or one extension's load) may take; time spent inside `exec` is not counted.
pub(super) const TIME_LIMIT: Duration = Duration::from_secs(2);
const MEMORY_LIMIT: usize = 64 << 20;
const STACK_LIMIT: usize = 1 << 20;

struct Msg {
    kind: String,
    arg: String,
    reply: Sender<Result<String, String>>,
}

/// Handle to the worker thread. It ends when the last handle is dropped.
pub(super) struct Worker {
    tx: Mutex<Sender<Msg>>,
}

impl Worker {
    /// Run `__call(kind, arg)` and return its JSON answer.
    pub(super) fn call(&self, kind: &str, arg: &str) -> Result<String, String> {
        let (reply, rx) = mpsc::channel();
        let msg = Msg {
            kind: kind.into(),
            arg: arg.into(),
            reply,
        };
        self.tx
            .lock()
            .map_err(|_| "extension runtime is gone".to_string())?
            .send(msg)
            .map_err(|_| "extension runtime is gone".to_string())?;
        rx.recv()
            .map_err(|_| "extension runtime stopped".to_string())?
    }
}

pub(super) struct Loaded {
    pub worker: Worker,
    pub errors: Vec<LoadError>,
    /// The prelude's `__info()` JSON.
    pub info: String,
}

/// Start the worker, load every `(file name, source)` in order and report what registered.
pub(super) fn start(
    root: std::path::PathBuf,
    config_json: String,
    files: Vec<(String, Result<String, String>)>,
) -> Result<Loaded, String> {
    let (tx, rx) = mpsc::channel::<Msg>();
    let (ready_tx, ready_rx) = mpsc::channel();
    std::thread::spawn(move || run(root, config_json, files, ready_tx, rx));
    let (errors, info) = ready_rx
        .recv()
        .map_err(|_| "extension runtime failed to start".to_string())??;
    Ok(Loaded {
        worker: Worker { tx: Mutex::new(tx) },
        errors,
        info,
    })
}

type Ready = Result<(Vec<LoadError>, String), String>;
/// (CPU deadline, when the call started). Waiting in `exec` pushes the first back, but never
/// past the wall-clock cap of the call.
type Deadline = Arc<Mutex<(Instant, Instant)>>;

/// The most wall-clock time one hook call may take, `exec` waits included
/// (`$HARNESS_EXT_CALL_CAP_MS` overrides, for tests).
fn call_cap() -> Duration {
    std::env::var("HARNESS_EXT_CALL_CAP_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(CALL_CAP, Duration::from_millis)
}
const CALL_CAP: Duration = Duration::from_secs(30);

fn arm(deadline: &Deadline) {
    if let Ok(mut d) = deadline.lock() {
        let now = Instant::now();
        *d = (now + TIME_LIMIT, now);
    }
}

fn run(
    root: std::path::PathBuf,
    config_json: String,
    files: Vec<(String, Result<String, String>)>,
    ready: Sender<Ready>,
    rx: Receiver<Msg>,
) {
    let deadline: Deadline = Arc::new(Mutex::new((Instant::now(), Instant::now())));
    let setup = || -> Result<(Runtime, Context), String> {
        let rt = Runtime::new().map_err(|e| e.to_string())?;
        rt.set_memory_limit(MEMORY_LIMIT);
        rt.set_max_stack_size(STACK_LIMIT);
        let d = deadline.clone();
        rt.set_interrupt_handler(Some(Box::new(move || {
            d.lock().map_or(true, |d| Instant::now() > d.0)
        })));
        let ctx = Context::full(&rt).map_err(|e| e.to_string())?;
        Ok((rt, ctx))
    };
    let (rt, ctx) = match setup() {
        Ok(x) => x,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    arm(&deadline);
    let booted = ctx.with(|ctx| -> Result<(), String> {
        install(&ctx, &root, &config_json, &deadline).map_err(|e| e.to_string())?;
        ctx.eval::<(), _>(PRELUDE)
            .catch(&ctx)
            .map_err(|e| describe(&e, &deadline))
    });
    if let Err(e) = booted {
        let _ = ready.send(Err(e));
        return;
    }
    let mut errors = Vec::new();
    for (name, source) in files {
        let result = source.and_then(|src| {
            arm(&deadline);
            ctx.with(|ctx| load_one(&ctx, &name, &src).map_err(|e| describe(&e, &deadline)))
        });
        if let Err(message) = result {
            let _ = ctx.with(|ctx| {
                ctx.globals()
                    .get::<_, Function>("__rollback")
                    .and_then(|f| f.call::<_, ()>((name.as_str(),)))
            });
            errors.push(LoadError {
                file: name,
                message,
            });
        }
    }
    let info = ctx.with(|ctx| {
        ctx.globals()
            .get::<_, Function>("__info")
            .and_then(|f| f.call::<_, String>(()))
            .map_err(|e| e.to_string())
    });
    match info {
        Ok(info) => {
            let _ = ready.send(Ok((errors, info)));
        }
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    }
    for msg in rx {
        arm(&deadline);
        let answer = ctx.with(|ctx| {
            let call = ctx
                .globals()
                .get::<_, Function>("__call")
                .map_err(|e| e.to_string())?;
            call.call::<_, String>((msg.kind.as_str(), msg.arg.as_str()))
                .catch(&ctx)
                .map_err(|e| {
                    // `__at` names the extension whose handler was running.
                    let at = ctx.globals().get::<_, String>("__at").unwrap_or_default();
                    let why = describe(&e, &deadline);
                    if at.is_empty() {
                        why
                    } else {
                        format!("{at}: {why}")
                    }
                })
        });
        let _ = msg.reply.send(answer);
    }
    drop(ctx);
    drop(rt);
}

fn load_one<'js>(ctx: &Ctx<'js>, name: &str, source: &str) -> Result<(), CaughtError<'js>> {
    let h: Object = ctx
        .globals()
        .get::<_, Function>("__begin")
        .and_then(|f| f.call((name,)))
        .catch(ctx)?;
    let (module, promise) = Module::declare(ctx.clone(), name, source)
        .and_then(|m| m.eval())
        .catch(ctx)?;
    promise.finish::<()>().catch(ctx)?;
    let default: rquickjs::Value = module.get("default").catch(ctx)?;
    let Some(init) = default.into_function() else {
        return Err(CaughtError::Error(rquickjs::Error::new_from_js_message(
            "module",
            "function",
            "the default export must be a function",
        )));
    };
    init.call::<_, ()>((h,)).catch(ctx)
}

fn describe(e: &CaughtError, deadline: &Deadline) -> String {
    let late = deadline.lock().is_ok_and(|d| Instant::now() > d.0);
    match e {
        _ if late => format!("time limit of {:?} exceeded", TIME_LIMIT),
        CaughtError::Exception(ex) => ex.message().unwrap_or_else(|| ex.to_string()),
        CaughtError::Value(v) => format!("{v:?}"),
        CaughtError::Error(e) => e.to_string(),
    }
}

/// The native functions the prelude wraps.
fn install<'js>(
    ctx: &Ctx<'js>,
    root: &std::path::Path,
    config_json: &str,
    deadline: &Deadline,
) -> rquickjs::Result<()> {
    let g = ctx.globals();
    g.set("__config_json", config_json)?;
    g.set("__root", root.display().to_string())?;
    let r = root.to_path_buf();
    g.set(
        "__read",
        Function::new(ctx.clone(), move |c: Ctx<'js>, p: String| {
            host::read(&r, &p).map_err(|e| Exception::throw_message(&c, &e))
        })?,
    )?;
    let r = root.to_path_buf();
    g.set(
        "__write",
        Function::new(ctx.clone(), move |c: Ctx<'js>, p: String, t: String| {
            host::write(&r, &p, &t).map_err(|e| Exception::throw_message(&c, &e))
        })?,
    )?;
    g.set(
        "__log",
        Function::new(ctx.clone(), |ext: String, m: String| {
            eprintln!("[{ext}] {m}");
        })?,
    )?;
    let r = root.to_path_buf();
    let d = deadline.clone();
    g.set(
        "__exec",
        Function::new(
            ctx.clone(),
            move |c: Ctx<'js>, cmd: String, args: String, opts: String| {
                let args: Vec<String> = serde_json::from_str(&args)
                    .map_err(|_| Exception::throw_type(&c, "exec args must be an array of strings"))?;
                let ms = serde_json::from_str::<serde_json::Value>(&opts)
                    .ok()
                    .and_then(|o| o.get("timeout").and_then(serde_json::Value::as_u64))
                    .unwrap_or(host::DEFAULT_EXEC_MS)
                    .min(host::MAX_EXEC_MS);
                let cap = call_cap();
                let used = d.lock().map_or(cap, |dl| dl.1.elapsed());
                if used >= cap {
                    return Err(Exception::throw_message(
                        &c,
                        &format!("hook wall-clock cap of {cap:?} exceeded"),
                    ));
                }
                let started = Instant::now();
                let ms = Duration::from_millis(ms).min(cap - used);
                let out = host::exec(&r, &cmd, &args, ms);
                // Waiting for the process is not the extension's CPU time.
                if let Ok(mut dl) = d.lock() {
                    dl.0 += started.elapsed();
                }
                let out = out.map_err(|e| Exception::throw_message(&c, &e))?;
                Ok::<_, rquickjs::Error>(
                    serde_json::json!({"code": out.code, "stdout": out.stdout, "stderr": out.stderr})
                        .to_string(),
                )
            },
        )?,
    )?;
    Ok(())
}
