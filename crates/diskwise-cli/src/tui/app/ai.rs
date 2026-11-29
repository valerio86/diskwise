//! Unrecognized folders and what a local model guesses they are: shown at
//! the end of the Suggestions tab when the local model is on in Settings.
//!
//! Guesses are never suggestions: no Trash, no actions, only what a folder
//! may be and who probably made it (the model isn't asked how to clear
//! anything). The model is asked in a background thread, one folder at a
//! time, so the TUI stays responsive; answers are cached.

use std::sync::mpsc;

use diskwise_core::explain::run::{Update, ask_all};
use diskwise_core::explain::{Explanation, Request, cache::Cache};

use super::App;

/// One unrecognized folder and, once asked, the model's guess.
#[derive(Debug, Clone)]
pub struct AiRow {
    pub request: Request,
    /// None until answered; `Err` if this folder got no usable answer.
    pub answer: Option<Result<Explanation, String>>,
}

#[derive(Debug)]
pub enum AiState {
    /// The local model is off in Settings.
    Off,
    /// Nothing worth asking about.
    Nothing,
    Asking {
        rx: mpsc::Receiver<Update>,
        /// Which folder is being asked about now.
        current: Option<usize>,
    },
    Done,
    /// No model could be used: why.
    Unavailable(String),
}

/// The fixed line every guess is shown with: ours, not the model's.
pub const NOT_A_SUGGESTION: &str = "Not a suggestion: diskwise doesn't know this folder and this guess isn't checked. Ask whoever made the app before removing anything.";

impl App {
    /// Ask about the unrecognized folders, if the local model is on.
    pub fn start_ai(&mut self) {
        self.ai_rows = self
            .ai_candidates
            .iter()
            .cloned()
            .map(|request| AiRow {
                request,
                answer: None,
            })
            .collect();
        self.ai_model = None;
        if !self.settings.llm.enabled {
            self.ai_rows.clear();
            self.ai_state = AiState::Off;
            self.clamp_suggestion();
            return;
        }
        if self.ai_rows.is_empty() {
            self.ai_state = AiState::Nothing;
            return;
        }
        if cfg!(test) {
            // Tests feed answers with `ai_update`; no model, no thread.
            let (_tx, rx) = mpsc::channel();
            self.ai_state = AiState::Asking { rx, current: None };
            return;
        }
        let (tx, rx) = mpsc::channel();
        let reqs: Vec<Request> = self.ai_candidates.clone();
        let backend = self.settings.llm.backend;
        let model = self.settings.llm.model.clone();
        std::thread::spawn(move || {
            ask_all(
                backend,
                model.as_deref(),
                &reqs,
                Cache::default_path().as_deref(),
                crate::now(),
                false,
                |u| tx.send(u).is_ok(),
            );
        });
        self.ai_state = AiState::Asking { rx, current: None };
    }

    pub fn ai_asking(&self) -> bool {
        matches!(self.ai_state, AiState::Asking { .. })
    }

    /// Take whatever the background thread has said. True if anything changed.
    pub fn poll_ai(&mut self) -> bool {
        let mut updates = Vec::new();
        if let AiState::Asking { rx, .. } = &self.ai_state {
            loop {
                match rx.try_recv() {
                    Ok(u) => updates.push(u),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        if !cfg!(test) && updates.is_empty() {
                            updates.push(Update::Stopped(
                                "Asking the local model stopped unexpectedly.".into(),
                            ));
                        }
                        break;
                    }
                }
            }
        }
        let changed = !updates.is_empty();
        for u in updates {
            self.ai_update(u);
        }
        changed
    }

    pub fn ai_update(&mut self, u: Update) {
        match u {
            Update::Connected(id) => self.ai_model = Some(id),
            Update::Asking(i) => {
                if let AiState::Asking { current, .. } = &mut self.ai_state {
                    *current = Some(i);
                }
            }
            Update::Answer { index, answer, .. } => {
                if let Some(row) = self.ai_rows.get_mut(index) {
                    row.answer = Some(answer);
                }
            }
            Update::Stopped(why) => self.ai_state = AiState::Unavailable(why),
            Update::Done => self.ai_state = AiState::Done,
        }
    }

    /// Which folder the model is working on, if any.
    pub fn ai_current(&self) -> Option<usize> {
        match &self.ai_state {
            AiState::Asking { current, .. } => *current,
            _ => None,
        }
    }

    /// Rows on the Suggestions tab: findings, then unrecognized folders.
    pub fn suggestion_count(&self) -> usize {
        self.findings.len() + self.ai_rows.len()
    }

    pub fn selected_ai_row(&self) -> Option<&AiRow> {
        self.suggestion
            .checked_sub(self.findings.len())
            .and_then(|i| self.ai_rows.get(i))
    }

    pub fn clamp_suggestion(&mut self) {
        if self.suggestion >= self.suggestion_count() {
            self.suggestion = self.suggestion_count().saturating_sub(1);
        }
    }

    /// The heading above the unrecognized folders: a title, and where the
    /// local model is up to.
    pub fn ai_heading(&self) -> (String, String) {
        let model = self.ai_model.as_deref().unwrap_or("local model");
        let status = match &self.ai_state {
            AiState::Asking { current, .. } => match (current, &self.ai_model) {
                (_, None) => "connecting to the local model…".into(),
                (Some(i), _) => format!("asking the {model}: {} of {}…", i + 1, self.ai_rows.len()),
                (None, _) => format!("asking the {model}…"),
            },
            AiState::Unavailable(_) => "no local model available (see Details)".into(),
            _ => format!("guesses by the {model}, not suggestions"),
        };
        ("Unrecognized folders".into(), status)
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::disk_app_for_ai;
    use super::*;

    const ANSWER: &str = r#"{"what":"Data of the Foo app.","owner":"Foo","category":"app_managed","regenerable":"no","confidence":"medium"}"#;

    #[test]
    fn guesses_follow_the_findings_and_never_offer_actions() {
        let mut app = disk_app_for_ai();
        let findings = app.findings.len();
        app.settings.llm.enabled = false;
        app.start_ai();
        assert!(matches!(app.ai_state, AiState::Off));
        assert_eq!(app.suggestion_count(), findings);

        app.settings.llm.enabled = true;
        app.start_ai();
        assert!(app.ai_asking());
        assert_eq!(app.suggestion_count(), findings + 1);
        app.ai_update(Update::Connected("mock".into()));
        app.ai_update(Update::Asking(0));
        assert!(app.ai_heading().1.contains("1 of 1"));
        let answer = diskwise_core::explain::parse_reply(ANSWER).map_err(|e| e.to_string());
        app.ai_update(Update::Answer {
            index: 0,
            answer,
            cached: false,
        });
        app.ai_update(Update::Done);
        assert!(app.ai_heading().1.contains("not suggestions"));

        app.suggestion = findings;
        let row = app.selected_ai_row().expect("the guess is selectable");
        assert_eq!(row.answer.as_ref().unwrap().as_ref().unwrap().owner, "Foo");
        assert!(app.selected_finding().is_none());
        // Trashing from a guess does nothing: there's no finding to act on.
        app.live = true;
        app.request_trash();
        assert!(
            app.modal.is_none(),
            "a guess never opens a Trash confirmation"
        );

        // Turning the model off drops the guesses.
        app.settings.llm.enabled = false;
        app.start_ai();
        assert_eq!(app.suggestion_count(), findings);
        assert!(app.suggestion < findings.max(1));
    }
}
