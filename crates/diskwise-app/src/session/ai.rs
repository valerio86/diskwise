//! Unrecognized folders and what a local model guesses they are, for the
//! Suggestions section. Guesses are never suggestions: no Trash, no actions,
//! only what a folder may be and who probably made it.

use diskwise_core::explain::run::Update;
use diskwise_core::explain::{self, Backend, Explanation, Request};
use serde::Serialize;

use super::Session;

/// The fixed line every guess is shown with: ours, not the model's.
pub const NOT_A_SUGGESTION: &str = "Not a suggestion: diskwise doesn't know this folder and this guess isn't checked. Ask whoever made the app before removing anything.";

#[derive(Debug, Clone, Default, Serialize)]
pub struct AiView {
    /// `off`, `nothing`, `asking`, `done` or `unavailable`.
    pub state: &'static str,
    /// The model answering, e.g. `ollama:qwen2.5:7b`.
    pub model: Option<String>,
    /// Why no model could be used.
    pub reason: Option<String>,
    /// Which row is being asked about.
    pub current: Option<usize>,
    pub rows: Vec<AiRowView>,
    pub not_a_suggestion: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct AiRowView {
    pub path: String,
    pub shown: String,
    pub bytes: u64,
    /// Exactly what the model is shown about the folder.
    pub sent: serde_json::Value,
    pub guess: Option<GuessView>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GuessView {
    pub what: String,
    pub owner: String,
    pub confidence: String,
}

impl From<&Explanation> for GuessView {
    fn from(e: &Explanation) -> Self {
        GuessView {
            what: e.what.clone(),
            owner: e.owner.clone(),
            confidence: e.confidence.to_string(),
        }
    }
}

/// What the background thread needs to ask about the folders.
pub struct AiJob {
    pub generation: u64,
    pub backend: Backend,
    pub model: Option<String>,
    pub requests: Vec<Request>,
}

impl Session {
    /// Start over: pick the folders and, if the local model is on, hand back
    /// the job to run. A newer start makes any older run's updates stale.
    pub fn begin_ai(&mut self) -> Option<AiJob> {
        self.ai_generation += 1;
        let off = |state| AiView {
            state,
            not_a_suggestion: NOT_A_SUGGESTION,
            ..Default::default()
        };
        if !self.settings.llm.enabled {
            self.ai = off("off");
            return None;
        }
        let requests = explain::candidates(
            &self.snap,
            &self.rules,
            &self.findings,
            &explain::Options::default(),
        );
        if requests.is_empty() {
            self.ai = off("nothing");
            return None;
        }
        self.ai = AiView {
            state: "asking",
            rows: requests
                .iter()
                .map(|r| AiRowView {
                    path: r.path.clone(),
                    shown: r.shown.clone(),
                    bytes: r.bytes,
                    sent: r.payload(),
                    guess: None,
                    error: None,
                })
                .collect(),
            not_a_suggestion: NOT_A_SUGGESTION,
            ..Default::default()
        };
        Some(AiJob {
            generation: self.ai_generation,
            backend: self.settings.llm.backend,
            model: self.settings.llm.model.clone(),
            requests,
        })
    }

    /// Apply an update from the run started as `generation`. False if that
    /// run is stale (a rescan or a settings change started another).
    pub fn ai_update(&mut self, generation: u64, u: Update) -> bool {
        if generation != self.ai_generation {
            return false;
        }
        let v = &mut self.ai;
        match u {
            Update::Connected(id) => v.model = Some(id),
            Update::Asking(i) => v.current = Some(i),
            Update::Answer { index, answer, .. } => {
                if let Some(row) = v.rows.get_mut(index) {
                    match answer {
                        Ok(e) => row.guess = Some(GuessView::from(&e)),
                        Err(why) => row.error = Some(why),
                    }
                }
            }
            Update::Stopped(why) => {
                v.state = "unavailable";
                v.reason = Some(why);
                v.current = None;
            }
            Update::Done => {
                v.state = "done";
                v.current = None;
            }
        }
        true
    }

    pub fn ai_view(&self) -> AiView {
        self.ai.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::session;
    use super::*;

    #[test]
    fn off_unless_turned_on_and_stale_runs_are_ignored() {
        let mut s = session("/r");
        s.settings.llm.enabled = false;
        assert!(s.begin_ai().is_none());
        assert_eq!(s.ai_view().state, "off");

        s.settings.llm.enabled = true;
        // The sample disk may have nothing worth asking about; either way
        // the view says so and a stale run can't touch it.
        let job = s.begin_ai();
        let first = s.ai_generation;
        assert!(
            !s.ai_update(first - 1, Update::Done),
            "an older run is ignored"
        );
        match job {
            None => assert_eq!(s.ai_view().state, "nothing"),
            Some(job) => {
                assert_eq!(s.ai_view().rows.len(), job.requests.len());
                assert!(s.ai_update(job.generation, Update::Stopped("no model".into())));
                assert_eq!(s.ai_view().state, "unavailable");
            }
        }
    }

    #[test]
    fn a_new_scan_never_takes_the_old_scans_answers() {
        let mut old = session("/r");
        old.settings.llm.enabled = true;
        let _ = old.begin_ai();
        let stale = old.ai_generation;
        let mut new = session("/r");
        new.carry_generations(&old);
        new.settings.llm.enabled = true;
        let _ = new.begin_ai();
        assert!(new.ai_generation > stale);
        assert!(
            !new.ai_update(stale, Update::Done),
            "the old scan's run is stale"
        );
    }

    #[test]
    fn answers_land_on_their_rows() {
        let mut s = session("/r");
        s.ai_generation = 7;
        s.ai = AiView {
            state: "asking",
            rows: vec![AiRowView {
                path: "/r/.foo".into(),
                shown: "~/.foo".into(),
                bytes: 1,
                sent: serde_json::json!({}),
                guess: None,
                error: None,
            }],
            not_a_suggestion: NOT_A_SUGGESTION,
            ..Default::default()
        };
        let e = explain::parse_reply(
            r#"{"what":"Foo's data.","owner":"Foo","category":"app_managed","regenerable":"no","confidence":"high"}"#,
        )
        .unwrap();
        assert!(s.ai_update(7, Update::Connected("mock".into())));
        assert!(s.ai_update(
            7,
            Update::Answer {
                index: 0,
                answer: Ok(e),
                cached: false
            }
        ));
        assert!(s.ai_update(7, Update::Done));
        let v = s.ai_view();
        assert_eq!((v.state, v.model.as_deref()), ("done", Some("mock")));
        let g = v.rows[0].guess.as_ref().unwrap();
        assert_eq!((g.owner.as_str(), g.confidence.as_str()), ("Foo", "high"));
    }
}
