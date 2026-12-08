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
        t("T01", "greet function", "In greet.py add greet(name) returning 'Hello, <name>!'.", "greet('Ann') == 'Hello, Ann!'", &[]),
        t("T02", "farewell function", "In greet.py add farewell(name) returning 'Goodbye, <name>!'.", "farewell('Ann') == 'Goodbye, Ann!'", &["T01"]),
        t("T03", "shout function", "In greet.py add shout(name) returning greet(name) in upper case.", "shout('Ann') == 'HELLO, ANN!'", &["T01"]),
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
        println!("{} {:?} commit={} reason={} evidence={}", t.id, c.status, c.commit, c.reason, c.evidence);
    }
    println!("END {end:?} cost={}", p.cost);
}
