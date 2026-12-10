//! A real build of a tiny three-card plan with the real route. Not part of the normal run: it
//! spends money. `PRISM_SMOKE_WS=<project with .prism> cargo test -p prism-core --test build_smoke -- --ignored --nocapture`
use prism_core::build::{self, Ctl, RealRunner};
use prism_core::plan::{Plan, Ticket};
use prism_core::workspace::Workspace;

#[test]
#[ignore]
fn three_cards_build_for_real() {
    let root = std::env::var("PRISM_SMOKE_WS").expect("PRISM_SMOKE_WS");
    let ws = Workspace::at(root);
    let mut p = Plan::new("greeting helpers");
    let t = |id: &str, title: &str, spec: &str, acc: &str, deps: &[&str]| Ticket {
        id: id.into(),
        title: title.into(),
        spec: spec.into(),
        acceptance: acc.into(),
        depends: deps.iter().map(|s| s.to_string()).collect(),
        ..Ticket::default()
    };
    p.tickets = vec![
        t(
            "T01",
            "greet function",
            "In greet.py add greet(name) returning 'Hello, <name>!'.",
            "greet('Ann') == 'Hello, Ann!'",
            &[],
        ),
        t(
            "T02",
            "farewell function",
            "In greet.py add farewell(name) returning 'Goodbye, <name>!'.",
            "farewell('Ann') == 'Goodbye, Ann!'",
            &["T01"],
        ),
        t(
            "T03",
            "shout function",
            "In greet.py add shout(name) returning greet(name) in upper case.",
            "shout('Ann') == 'HELLO, ANN!'",
            &["T01"],
        ),
    ];
    p.save(&ws).unwrap();
    let (id, ws2) = (p.id.clone(), ws.clone());
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let d2 = done.clone();
    let watcher = std::thread::spawn(move || {
        let mut last = String::new();
        while !d2.load(std::sync::atomic::Ordering::SeqCst) {
            if let Some(p) = Plan::load(&ws2, &id) {
                let now = p
                    .tickets
                    .iter()
                    .map(|t| format!("{}={:?}", t.id, p.card(&t.id).status))
                    .collect::<Vec<_>>()
                    .join(" ");
                if now != last {
                    println!("STATE {now}");
                    last = now;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    });
    let mut r = RealRunner::new(&ws).unwrap();
    let end = build::build(&ws, &p.id, &mut r, &Ctl::quiet(), 300).unwrap();
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    watcher.join().unwrap();
    let p = Plan::load(&ws, &p.id).unwrap();
    for t in &p.tickets {
        let c = p.card(&t.id);
        println!(
            "{} {:?} commit={} reason={} evidence={}",
            t.id, c.status, c.commit, c.reason, c.evidence
        );
    }
    println!("END {end:?} cost={}", p.cost);
    assert!(
        p.card("T00").status == prism_core::cards::Status::Done,
        "tests set up"
    );
    assert!(ws.root.join("prism-check.sh").is_file());
}

/// A project whose check runs no tests: the card must not go green.
/// `PRISM_SMOKE_WS2=<project with .prism and a check that finds nothing>`
#[test]
#[ignore]
fn a_check_that_runs_no_tests_turns_the_card_red() {
    let root = std::env::var("PRISM_SMOKE_WS2").expect("PRISM_SMOKE_WS2");
    let ws = Workspace::at(root);
    let mut p = Plan::new("one helper");
    p.tickets = vec![Ticket {
        id: "T01".into(),
        title: "greet function".into(),
        spec: "In greet.py add greet(name) returning 'Hello, <name>!'. Create no other file. Do not try to run or change the project's check; finish with SIGNAL: done.".into(),
        acceptance: "greet('Ann') == 'Hello, Ann!'".into(),
        ..Ticket::default()
    }];
    p.save(&ws).unwrap();
    // The first card (the tests) is held, so the card runs against the check as the project has it.
    prism_core::build::edit(&ws, &p.id, |p| {
        p.ensure_tests_card(&ws);
        p.hold("T00", true);
    })
    .unwrap();
    let mut r = RealRunner::new(&ws).unwrap();
    let end = build::build(&ws, &p.id, &mut r, &Ctl::quiet(), 300).unwrap();
    let p = Plan::load(&ws, &p.id).unwrap();
    let c = p.card("T01");
    println!(
        "END {end:?} status={:?} reason={} detail={} cost={}",
        c.status, c.reason, c.detail, p.cost
    );
    // Red whichever way the agent ends: it stops (it will not call it done without a test), or
    // finishes and the check shows no test ran. Never green.
    assert_eq!(c.status, prism_core::cards::Status::NeedsAttention);
    assert!(!c.reason.is_empty() && !c.reason.contains('/'));
}

/// The run itself, with nothing that runs tests: the agent says done, and Prism does not
/// believe it. `PRISM_SMOKE_WS2` is any project with a `.prism`.
#[test]
#[ignore]
fn an_agent_that_says_done_with_no_tests_run_is_not_believed() {
    use prism_core::run::{run, Opts, Outcome, Tests};
    let ws = Workspace::at(std::env::var("PRISM_SMOKE_WS2").expect("PRISM_SMOKE_WS2"));
    let setup = prism_core::setup::Setup::load(&ws).unwrap();
    let opts = Opts {
        request: "/test:run \"echo No tests are set up yet\" Create greet.py with greet(name) returning 'Hello, <name>!'. Nothing else; then say SIGNAL: done.".into(),
        tests: Tests::Card,
        ..Opts::default()
    };
    let out = run(&ws, &setup, &opts, &mut |l| println!("LOG {l}")).unwrap();
    println!("OUTCOME {out:?}");
    // Not done: the check's exit 0 was not believed (the log says it failed, and the size went up).
    // The bigger model then either added a test or said it could not.
    assert!(!matches!(out, Outcome::Done), "{out:?}");
}

/// A Python project whose tests live in `tests/` (the check writes `__pycache__`), `.prism` tracked
/// by git, and a card that cannot pass: the cards before it stay done and are not run again, and
/// nothing goes red for the cache files. `PRISM_SMOKE_WS=<project>`
#[test]
#[ignore]
fn a_red_card_leaves_done_cards_alone_and_pycache_is_not_a_changed_test() {
    use prism_core::cards::Status;
    let ws = Workspace::at(std::env::var("PRISM_SMOKE_WS").expect("PRISM_SMOKE_WS"));
    let mut p = Plan::new("greeting helpers");
    let t = |id: &str, title: &str, spec: &str, acc: &str, deps: &[&str]| Ticket {
        id: id.into(),
        title: title.into(),
        spec: spec.into(),
        acceptance: acc.into(),
        depends: deps.iter().map(|s| s.to_string()).collect(),
        ..Ticket::default()
    };
    p.tickets = vec![
        t("T01", "greet function", "In greet.py add greet(name) returning 'Hello, <name>!'.", "greet('Ann') == 'Hello, Ann!'", &[]),
        t("T02", "impossible", "In greet.py add both() so that both('x') == 1 and both('x') == 2 at the same time, from the same call. Do not change the acceptance.", "both('x') == 1 and both('x') == 2", &["T01"]),
        t("T03", "shout function", "In greet.py add shout(name) returning greet(name) in upper case.", "shout('Ann') == 'HELLO, ANN!'", &["T01"]),
    ];
    p.save(&ws).unwrap();
    let (id, ws2) = (p.id.clone(), ws.clone());
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let d2 = done.clone();
    // Once a card is done it must never be seen as anything else.
    let watcher = std::thread::spawn(move || {
        let mut seen_done: Vec<String> = Vec::new();
        let mut last = String::new();
        while !d2.load(std::sync::atomic::Ordering::SeqCst) {
            if let Some(p) = Plan::load(&ws2, &id) {
                let now = p
                    .tickets
                    .iter()
                    .map(|t| format!("{}={:?}", t.id, p.card(&t.id).status))
                    .collect::<Vec<_>>()
                    .join(" ");
                if now != last {
                    println!("STATE {now}");
                    last = now;
                }
                for t in &p.tickets {
                    let s = p.card(&t.id).status;
                    if s == Status::Done && !seen_done.contains(&t.id) {
                        seen_done.push(t.id.clone());
                    }
                    assert!(
                        !(seen_done.contains(&t.id) && s != Status::Done),
                        "{} lost its Done",
                        t.id
                    );
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    });
    let mut r = RealRunner::new(&ws).unwrap();
    let end = build::build(&ws, &p.id, &mut r, &Ctl::quiet(), 300).unwrap();
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    watcher.join().unwrap();
    let p = Plan::load(&ws, &p.id).unwrap();
    for t in &p.tickets {
        let c = p.card(&t.id);
        println!(
            "{} {:?} commit={} reason={} evidence={}",
            t.id, c.status, c.commit, c.reason, c.evidence
        );
    }
    println!("END {end:?} planning={} building={}", p.cost, p.build_cost);
    assert_eq!(p.card("T00").status, Status::Done);
    assert_eq!(p.card("T01").status, Status::Done);
    assert_eq!(p.card("T03").status, Status::Done);
    assert_eq!(p.card("T02").status, Status::NeedsAttention);
    for c in ["T00", "T01", "T03"] {
        assert!(!p.card(c).reason.contains("changed tests"), "{c}");
    }
    assert!(p.build_cost > 0.0);
}

/// Python project, tests in `tests/`, one file per card named for its id: each card un-skips its
/// own test and the build goes green with no "changed tests". `PRISM_SMOKE_WS=<project>`
#[test]
#[ignore]
fn a_card_unskips_its_own_test_file_and_stays_green() {
    use prism_core::cards::Status;
    let ws = Workspace::at(std::env::var("PRISM_SMOKE_WS").expect("PRISM_SMOKE_WS"));
    let mut p = Plan::new("greeting helpers");
    let t = |id: &str, title: &str, spec: &str, acc: &str, deps: &[&str]| Ticket {
        id: id.into(),
        title: title.into(),
        spec: spec.into(),
        acceptance: acc.into(),
        depends: deps.iter().map(|s| s.to_string()).collect(),
        ..Ticket::default()
    };
    p.tickets = vec![
        t(
            "T01",
            "greet function",
            "In greet.py add greet(name) returning 'Hello, <name>!'.",
            "greet('Ann') == 'Hello, Ann!'",
            &[],
        ),
        t(
            "T02",
            "shout function",
            "In greet.py add shout(name) returning greet(name) in upper case.",
            "shout('Ann') == 'HELLO, ANN!'",
            &["T01"],
        ),
    ];
    p.save(&ws).unwrap();
    let mut r = RealRunner::new(&ws).unwrap();
    let end = build::build(&ws, &p.id, &mut r, &Ctl::quiet(), 300).unwrap();
    let p = Plan::load(&ws, &p.id).unwrap();
    for t in &p.tickets {
        let c = p.card(&t.id);
        println!(
            "{} {:?} reason={} evidence={}",
            t.id, c.status, c.reason, c.evidence
        );
    }
    println!("END {end:?} building={}", p.build_cost);
    for c in ["T00", "T01", "T02"] {
        assert_eq!(p.card(c).status, Status::Done, "{c}");
    }
    let files: Vec<_> = std::fs::read_dir(ws.root.join("tests"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    println!("TESTS {files:?}");
}
