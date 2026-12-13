//! pi probes rg --version on PATH, then consumes just match and context
//! events from rg --json. Leave installed copies ahead of this fallback.
use anyhow::{bail, Context, Result};
use ignore::{overrides::OverrideBuilder, WalkBuilder};
use regex_automata::{meta::Regex, util::syntax};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

pub(super) fn install(tmp: &Path) -> Result<PathBuf> {
    let dir = tmp.join("search");
    fs::create_dir(&dir)?;
    let exe = std::env::current_exe()?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(exe, dir.join("rg"))?;
    // No symlink privileges required. Never hard-link a writable sandbox
    // file to the installed executable.
    #[cfg(windows)]
    fs::copy(exe, dir.join("rg.exe"))?;
    Ok(dir)
}

pub fn run_if_asked() {
    let mut args = std::env::args_os();
    let Some(bin) = args.next() else { return };
    if Path::new(&bin).file_stem().is_none_or(|s| s != "rg") {
        return;
    }
    let args: Vec<_> = args.map(|s| s.to_string_lossy().into_owned()).collect();
    if args == ["--version"] {
        println!("Prism search {}", env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
    }
    let code = match search(&args, &mut io::stdout().lock()) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(e) => {
            eprintln!("rg: {e:#}");
            2
        }
    };
    std::process::exit(code)
}

fn search(args: &[String], out: &mut impl Write) -> Result<bool> {
    let mut args = args.iter().map(String::as_str);
    let mut literal = false;
    let mut insensitive = false;
    let mut glob = None;
    let mut context = 0;
    loop {
        match args.next().context("missing --")? {
            "--no-config" | "--json" | "--line-number" | "--color=never" | "--hidden" => (),
            "--ignore-case" => insensitive = true,
            "--fixed-strings" => literal = true,
            "--glob" => glob = Some(args.next().context("missing glob")?),
            "--context" => context = args.next().context("missing context")?.parse()?,
            "--" => break,
            flag => bail!("unsupported option {flag}"),
        }
    }
    let pattern = args.next().context("missing pattern")?;
    let root = args.next().context("missing path")?;
    let pattern = if literal {
        regex_syntax::escape(pattern)
    } else {
        pattern.to_owned()
    };
    let re = Regex::builder()
        .syntax(syntax::Config::new().case_insensitive(insensitive))
        .build(&pattern)?;
    let mut walk = WalkBuilder::new(root);
    walk.hidden(false);
    if let Some(glob) = glob {
        walk.overrides(OverrideBuilder::new(root).add(glob)?.build()?);
    }
    let mut found = false;
    for entry in walk.build() {
        let entry = entry?;
        if entry.file_type().is_some_and(|t| t.is_file()) {
            found |= scan(entry.path(), &re, context, out)?;
        }
    }
    Ok(found)
}

fn scan(path: &Path, re: &Regex, context: usize, out: &mut impl Write) -> Result<bool> {
    let mut input = BufReader::new(File::open(path)?);
    if input.fill_buf()?.contains(&0) {
        return Ok(false);
    }
    let mut emit = |kind: &str, n: usize, line: &str| -> Result<()> {
        let event = serde_json::json!({"type":kind,"data":{
            "path":{"text":path.to_string_lossy()},"line_number":n,"lines":{"text":line}
        }});
        writeln!(out, "{event}")?;
        Ok(())
    };
    let mut before: VecDeque<(usize, String)> = VecDeque::new();
    let mut through = 0;
    for (i, line) in input.split(b'\n').enumerate() {
        let bytes = line?;
        if bytes.contains(&0) {
            break;
        }
        let n = i + 1;
        let line = String::from_utf8_lossy(&bytes);
        if re.is_match(line.as_bytes()) {
            for (number, text) in before.drain(..) {
                emit("context", number, &text)?;
            }
            emit("match", n, &line)?;
            through = n.saturating_add(context);
        } else if n <= through {
            emit("context", n, &line)?;
        } else if context > 0 {
            if before.len() == context {
                before.pop_front();
            }
            before.push_back((n, line.into_owned()));
        }
    }
    Ok(through > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_search_filters_files_and_emits_overlapping_context_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join(".ignore"), "skip/\n").unwrap();
        fs::create_dir(root.join("skip")).unwrap();
        for file in ["skip/test.md", "skip.txt", ".notes.md"] {
            fs::write(root.join(file), "before\na.b\nnear\na.b\nafter\naxb\n").unwrap();
        }
        fs::write(root.join("binary.md"), b"a.b\0").unwrap();
        let run = |pattern: &str| {
            let mut out = vec![];
            let args = [
                "--hidden",
                "--fixed-strings",
                "--glob",
                "*.md",
                "--context",
                "1",
                "--",
                pattern,
                root.to_str().unwrap(),
            ]
            .map(String::from);
            let found = search(&args, &mut out).unwrap();
            assert_eq!(found, !out.is_empty());
            String::from_utf8(out).unwrap()
        };
        let hits = run("a.b");
        let events: Vec<_> = hits
            .lines()
            .map(|line| {
                let v: serde_json::Value = serde_json::from_str(line).unwrap();
                assert!(v["data"]["path"]["text"]
                    .as_str()
                    .unwrap()
                    .ends_with(".notes.md"));
                (
                    v["type"].as_str().unwrap().to_string(),
                    v["data"]["line_number"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            events,
            [
                ("context", 1),
                ("match", 2),
                ("context", 3),
                ("match", 4),
                ("context", 5)
            ]
            .map(|(s, n)| (s.to_string(), n))
        );
        assert!(run("absent").is_empty());
    }
}
