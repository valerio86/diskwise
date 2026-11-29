//! The Settings window: the shared settings file and daily snapshots.

use diskwise_core::schedule;
use diskwise_core::settings::Settings;
use serde::Serialize;

use super::Session;

#[derive(Serialize)]
pub struct SettingsView {
    pub settings: Settings,
    pub schedule: schedule::Status,
    /// The settings file exists but couldn't be read: nothing is saved over it.
    pub problem: Option<String>,
    /// Folder choices for snapshots: (label, folders).
    pub folder_choices: Vec<(String, Vec<String>)>,
    pub os: String,
    pub remembered: usize,
}

/// What changed, so the caller knows what to check again.
pub struct Changed {
    pub duplicates: bool,
    pub over_time: bool,
    pub time: bool,
    /// The local model was turned on or off, or another one chosen.
    pub llm: bool,
}

impl Session {
    pub fn settings_view(&self) -> SettingsView {
        let mut choices = vec![("The whole disk".to_string(), Vec::new())];
        if let Ok(h) = std::env::var("HOME") {
            let h = h.trim_end_matches('/').to_string();
            choices.push(("Your home folder".into(), vec![h.clone()]));
            choices.push((
                "The whole disk and your home folder".into(),
                vec!["/".into(), h.clone()],
            ));
            let root = self.snap.display_root();
            if root != "/" && root != h {
                choices.push((format!("This scan's folder ({root})"), vec![root]));
            }
        }
        // Whatever is saved is always one of the choices.
        let saved = &self.settings.snapshots.folders;
        if !choices.iter().any(|(_, f)| f == saved) {
            choices.push((saved.join(", "), saved.clone()));
        }
        SettingsView {
            settings: self.settings.clone(),
            schedule: if cfg!(test) {
                Default::default()
            } else {
                schedule::status()
            },
            problem: self.settings_problem.clone(),
            folder_choices: choices,
            os: self.snap.platform().os.to_string(),
            remembered: self.prefs.remembered().len(),
        }
    }

    /// Save new settings (brought into range). Says what changed.
    pub fn set_settings(&mut self, next: Settings) -> Result<Changed, String> {
        if let Some(problem) = &self.settings_problem {
            return Err(problem.clone());
        }
        let next = next.sane();
        if let Some(path) = &self.settings_path {
            next.save(path)
                .map_err(|e| format!("Couldn't save the settings: {e}"))?;
        }
        let old = std::mem::replace(&mut self.settings, next);
        let s = &self.settings;
        Ok(Changed {
            duplicates: old.checks.duplicates != s.checks.duplicates,
            over_time: old.checks != s.checks || old.cold != s.cold || old.growth != s.growth,
            time: old.snapshots.time != s.snapshots.time,
            llm: old.llm != s.llm,
        })
    }
}

/// Where settings are saved (none in tests, so they never touch the real file).
pub fn settings_location() -> Option<std::path::PathBuf> {
    if cfg!(test) {
        None
    } else {
        Settings::default_path()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::session;

    #[test]
    fn changes_are_saved_in_range_and_reported() {
        let mut s = session("/srv/x");
        let mut next = s.settings_view().settings;
        next.checks.duplicates = false;
        next.cold.years = 900.0;
        let c = s.set_settings(next).unwrap();
        assert!(c.duplicates && c.over_time && !c.time);
        assert_eq!(s.settings.cold.years, 50.0);
        assert!(s.settings_view().folder_choices.len() >= 2);
        s.settings_problem = Some("broken".into());
        assert!(s.set_settings(Default::default()).is_err());
    }
}
