use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StatsStyle {
    #[default]
    Default,
    Modern,
    Folio,
    Cyberpunk,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct StatsSettings {
    #[serde(default)]
    pub style: StatsStyle,
}

impl StatsStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Modern => "modern",
            Self::Folio => "folio",
            Self::Cyberpunk => "cyberpunk",
        }
    }

    /// Reuses the configuration's strict validation and atomic update, changing only the stats page preference.
    pub fn save(self, path: &Path) -> Result<()> {
        super::update_settings(path, |mut settings| {
            settings.stats.style = self;
            Ok((
                "stats",
                serde_yaml::to_value(settings.stats)
                    .context("Failed to serialize stats settings")?,
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::read_settings;

    #[test]
    fn stats_style_save_persists_and_rejects_invalid_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent/settings.yml");
        assert_eq!(
            read_settings(&path).unwrap().stats.style,
            StatsStyle::Default
        );
        assert!(!path.exists());
        for style in [StatsStyle::Modern, StatsStyle::Folio, StatsStyle::Cyberpunk] {
            style.save(&path).unwrap();
            assert_eq!(read_settings(&path).unwrap().stats.style, style);
        }
        std::fs::write(
            &path,
            "# preserved note\ndebug: true # debug\nextra: {value: 1}\nstats:\n  style: modern\n  extra: true\n",
        )
        .unwrap();
        StatsStyle::Default.save(&path).unwrap();
        assert_eq!(
            read_settings(&path).unwrap().stats.style,
            StatsStyle::Default
        );
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .starts_with("# preserved note\ndebug: true # debug\nextra: {value: 1}\n")
        );

        // Invalid settings are reported without being overwritten.
        let path = dir.path().join("settings.yml");
        for text in [
            "stats: {style: unknown}",
            "stats: {style: Modern}",
            "stats: {style: null}",
            "stats: {style: 1}",
            "stats: null",
            "stats: []",
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(read_settings(&path).is_err());
            let error = StatsStyle::Modern.save(&path).unwrap_err();
            assert!(!format!("{error:#}").contains("secret-marker"));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(StatsStyle::Modern.save(&path).is_err());
    }
}
