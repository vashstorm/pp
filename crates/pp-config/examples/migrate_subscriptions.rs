use anyhow::{Result, ensure};
use pp_config::{agent_store::import_subscription_models, config::global_dir};

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let dir = match args.next() {
        Some(path) => path.into(),
        None => global_dir()?,
    };
    ensure!(
        args.next().is_none(),
        "Usage: migrate-subscriptions.sh [agent-directory]"
    );
    let (providers, models) = import_subscription_models(&dir)?;
    println!("Imported {models} models from {providers} providers. Source file preserved.");
    Ok(())
}
