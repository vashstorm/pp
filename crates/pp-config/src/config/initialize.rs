use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, DirBuilder},
    io::ErrorKind,
    os::unix::fs::DirBuilderExt,
    path::Path,
};

const DEFAULT_MODELS: &str = "\
providers: {}\n\
\n\
# Use /login in the TUI, or replace the mapping above with your own provider.\n\
# providers:\n\
#   openai:\n\
#     api_key: your-api-key\n\
#     base_url: https://api.openai.com/v1\n\
#     protocol: response\n\
#     models:\n\
#       main: { model: your-model-id }\n";

pub fn initialize_defaults(dir: &Path) -> Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .context("Creating the user configuration directory")?;
    ensure!(
        fs::symlink_metadata(dir)?.is_dir(),
        "User configuration directory is unavailable"
    );
    let new_config = ["models.yml", "models-sub.yml"].into_iter().all(|name| {
        fs::symlink_metadata(dir.join(name)).is_err_and(|error| error.kind() == ErrorKind::NotFound)
    });
    let settings = if new_config {
        "tui:\n  first_setting_pending: true\n"
    } else {
        "{}\n"
    };
    for (name, contents) in [("settings.yml", settings), ("models.yml", DEFAULT_MODELS)] {
        create_missing(dir, name, contents).with_context(|| format!("Initializing {name}"))?;
    }
    Ok(())
}

fn create_missing(dir: &Path, name: &str, contents: &str) -> Result<()> {
    let path = dir.join(name);
    match fs::symlink_metadata(&path) {
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    crate::atomic::atomic_write_private_noclobber(&path, contents.as_bytes())?;
    Ok(())
}
