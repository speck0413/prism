//! Code Mode for the library (`prism docs query`): the agent writes one small async function
//! against a read-only `lib` object and only its JSON result comes back. It runs on QuickJS with
//! the extension runtime's limits and no file system, network or environment.
//!
//! Benchmark arm `library-code` (docs/DESIGN.md, "Attachment arms"): this stays only while it
//! needs fewer tokens per correct answer than `library` without more wrong answers.
use super::library::{self, Find, OUTPUT_CAP};
use super::message;
use anyhow::{anyhow, Result};
use docmill_library::{Library, Read};
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Exception, Function, Promise, Runtime};
use serde_json::{json, Value};
use std::path::Path;
use std::time::{Duration, Instant};

const TIME_LIMIT: Duration = Duration::from_secs(10);
const MEMORY_LIMIT: usize = 64 << 20;
const STACK_LIMIT: usize = 1 << 20;
/// A table or a read inside a query may be larger than what is printed.
const READ_CAP: usize = 64 * 1024;

const PRELUDE: &str = r#"
const lib = Object.freeze({
  list: () => JSON.parse(__lib("list", "[]")),
  search: (q, opts) => JSON.parse(__lib("search", JSON.stringify([q, opts || {}]))),
  index: (doc) => JSON.parse(__lib("index", JSON.stringify([doc]))),
  table: (doc, id) => JSON.parse(__lib("table", JSON.stringify([doc, id]))),
  figure: (doc, id) => JSON.parse(__lib("figure", JSON.stringify([doc, id]))),
  read: (doc, at) => JSON.parse(__lib("read", JSON.stringify([doc, at || {}]))),
});
"#;

/// Run `source` (an async function of `lib`) against the library and return its JSON result,
/// cut at the output cap.
pub fn run(path: &Path, source: &str) -> Result<String> {
    let lib = library::open(path)?;
    let rt = Runtime::new()?;
    rt.set_memory_limit(MEMORY_LIMIT);
    rt.set_max_stack_size(STACK_LIMIT);
    let deadline = Instant::now() + TIME_LIMIT;
    rt.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));
    let ctx = Context::full(&rt)?;
    let out = ctx.with(|ctx| -> Result<String> {
        let host = lib.clone();
        ctx.globals().set(
            "__lib",
            Function::new(ctx.clone(), move |c: Ctx<'_>, op: String, args: String| {
                call(&host, &op, &args).map_err(|e| Exception::throw_message(&c, &e.to_string()))
            })?,
        )?;
        let program = format!(
            "{PRELUDE}\n(async () => {{ const r = await ({source})(lib); return JSON.stringify(r === undefined ? null : r); }})()"
        );
        let promise: Promise = ctx.eval(program).catch(&ctx).map_err(|e| why(&e))?;
        promise
            .finish::<String>()
            .catch(&ctx)
            .map_err(|e| why(&e))
    });
    let out = out.map_err(|e| {
        let reason = if Instant::now() > deadline {
            format!("time limit of {TIME_LIMIT:?} exceeded")
        } else {
            e.to_string()
        };
        anyhow!(message(None, "docs_query_failed", &[("reason", &reason)]))
    })?;
    Ok(cut(out))
}

fn why(e: &CaughtError) -> anyhow::Error {
    match e {
        CaughtError::Exception(ex) => anyhow!(ex.message().unwrap_or_else(|| ex.to_string())),
        CaughtError::Value(v) => anyhow!("{v:?}"),
        CaughtError::Error(e) => anyhow!(e.to_string()),
    }
}

fn cut(mut s: String) -> String {
    if s.len() > OUTPUT_CAP {
        let mut end = OUTPUT_CAP;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s.push('\n');
        s.push_str(&message(None, "docs_cut", &[]));
    }
    s
}

fn doc_arg(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn call(lib: &Library, op: &str, args: &str) -> Result<String> {
    let args: Vec<Value> = serde_json::from_str(args)?;
    let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
    let err = library::lib_error;
    let result = match op {
        "list" => Value::Array(
            lib.list()
                .map_err(err)?
                .into_iter()
                .map(|d| json!({"id": d.id, "name": d.name, "pages": d.pages}))
                .collect(),
        ),
        "search" => {
            let o = arg(1);
            let doc = o.get("doc").map(doc_arg);
            let pages = o.get("pages").and_then(Value::as_array).map(|p| {
                let n = |i: usize| p.get(i).and_then(Value::as_u64).unwrap_or(0);
                format!("{}-{}", n(0), n(1).max(n(0)))
            });
            let find = Find {
                doc: doc.as_deref(),
                pages: pages.as_deref(),
                kind: o.get("kind").and_then(Value::as_str),
                limit: o.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize,
            };
            let opts = library::search_options(lib, &find)?;
            let q = arg(0);
            let hits = lib
                .search(q.as_str().unwrap_or_default(), &opts)
                .map_err(err)?;
            Value::Array(
                hits.into_iter()
                    .map(|h| {
                        json!({"doc": h.doc_id, "name": h.name, "page": h.page,
                            "lines": [h.first_line, h.last_line], "kind": h.kind,
                            "item": h.item_id, "heading": h.heading_path.join(" > "),
                            "snippet": h.snippet})
                    })
                    .collect(),
            )
        }
        "index" => {
            let d = library::resolve(lib, &doc_arg(&arg(0)))?;
            let ix = lib.index(d.id).map_err(err)?;
            json!({
                "pages": ix.counts.pages,
                "headings": ix.headings.iter().map(|h| json!({"text": h.text, "page": h.page})).collect::<Vec<_>>(),
                "tables": ix.tables.iter().map(|t| json!({"id": t.id, "caption": t.caption,
                    "pages": t.pages, "header": t.header, "rows": t.row_count})).collect::<Vec<_>>(),
                "figures": ix.figures.iter().map(|f| json!({"id": f.id, "caption": f.caption,
                    "page": f.page, "labels": f.labels})).collect::<Vec<_>>(),
            })
        }
        "table" => {
            let d = library::resolve(lib, &doc_arg(&arg(0)))?;
            let id = doc_arg(&arg(1));
            let ix = lib.index(d.id).map_err(err)?;
            let t = ix
                .tables
                .iter()
                .find(|t| t.id == id || t.id.rsplit('/').next() == Some(id.as_str()))
                .ok_or_else(|| anyhow!(message(None, "docs_range", &[])))?;
            let part = lib
                .read(d.id, Read::Lines(t.first_line, t.last_line), READ_CAP)
                .map_err(err)?;
            let page_of = |line: usize| {
                ix.pages
                    .iter()
                    .find(|(_, r)| {
                        r.as_ref()
                            .is_some_and(|r| r.first_line <= line && line <= r.last_line)
                    })
                    .map_or(part.page, |(p, _)| *p)
            };
            let rows: Vec<Value> = part
                .text
                .lines()
                .enumerate()
                .skip(2)
                .filter(|(_, l)| l.trim_start().starts_with('|'))
                .map(|(i, l)| json!({"cells": cells(l), "page": page_of(part.first_line + i)}))
                .collect();
            json!({"id": t.id, "caption": t.caption, "header": t.header, "rows": rows})
        }
        "figure" => {
            let d = library::resolve(lib, &doc_arg(&arg(0)))?;
            let id = doc_arg(&arg(1));
            let ix = lib.index(d.id).map_err(err)?;
            let f = ix
                .figures
                .iter()
                .find(|f| f.id == id || f.id.rsplit('/').next() == Some(id.as_str()))
                .ok_or_else(|| anyhow!(message(None, "docs_range", &[])))?;
            json!({"id": f.id, "caption": f.caption, "page": f.page, "labels": f.labels})
        }
        "read" => {
            let d = library::resolve(lib, &doc_arg(&arg(0)))?;
            let at = arg(1);
            let selector = if let Some(p) = at.get("page").and_then(Value::as_u64) {
                Read::Page(p as usize)
            } else if let Some(l) = at.get("lines").and_then(Value::as_array) {
                let n = |i: usize| l.get(i).and_then(Value::as_u64).unwrap_or(0) as usize;
                Read::Lines(n(0), n(1))
            } else {
                return Err(anyhow!(message(None, "docs_range", &[])));
            };
            let p = lib.read(d.id, selector, READ_CAP).map_err(err)?;
            json!({"page": p.page, "lines": [p.first_line, p.last_line], "text": p.text,
                "truncated": p.truncated})
        }
        _ => return Err(anyhow!("unknown call {op}")),
    };
    Ok(result.to_string())
}

/// The cells of one Markdown table row (`| a | b |`).
fn cells(line: &str) -> Vec<String> {
    let inner = line.trim().trim_start_matches('|').trim_end_matches('|');
    inner
        .split('|')
        .map(|c| c.trim().replace("&#124;", "|"))
        .collect()
}
