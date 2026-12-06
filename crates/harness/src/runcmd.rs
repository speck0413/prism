//! `harness run`: one session with the user's words unchanged, judged by a check the agent did
//! not write.

use anyhow::Result;
use harness_core::run::{self, Opts, Outcome};
use harness_core::setup::Setup;

pub fn run(
    request: &str,
    model: Option<String>,
    blind: bool,
    cont: bool,
    unfrozen: bool,
) -> Result<()> {
    let ws = crate::commands::workspace()?;
    let setup = Setup::load(&ws)?;
    harness_core::context::expose_binary_on_path()?;
    harness_core::stop::install();
    let opts = Opts {
        request: request.into(),
        model,
        blind,
        cont,
        unfrozen,
    };
    let mut log = |l: &str| println!("{l}");
    match run::run(&ws, &setup, &opts, &mut log)? {
        Outcome::Done => {
            println!("done");
            Ok(())
        }
        Outcome::NeedsYou { why } => {
            println!("needs you: {why}");
            std::process::exit(2);
        }
    }
}
