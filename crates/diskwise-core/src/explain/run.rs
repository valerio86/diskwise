//! Asking about a list of folders in the background, for the apps: one
//! loop the terminal UI and the desktop app share, reporting as it goes.

use std::path::Path;

use super::cache::Cache;
use super::{Backend, Error, Explanation, Request, connect, explain};

/// What happened, in order: `Connected` once (or `Stopped` instead), then
/// for each folder `Asking` (unless its answer was saved) and `Answer`, then
/// `Done` (or `Stopped` if the model went away midway).
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    /// The model that answers, e.g. `apple` or `ollama:qwen2.5:7b`.
    Connected(String),
    /// Asking about the folder at this index of the list.
    Asking(usize),
    /// Its answer (`Err`: this folder got none, the others still will).
    Answer {
        index: usize,
        answer: Result<Explanation, String>,
        cached: bool,
    },
    /// No model to ask (or it went away): why, in words people can act on.
    Stopped(String),
    Done,
}

/// Ask `backend` about each of `reqs`, telling `send` as it goes. Saved
/// answers are reused (unless `fresh`), new ones saved at once, so stopping
/// early loses nothing. Returns when done, when the model goes away, or as
/// soon as `send` returns false (nobody is listening any more).
pub fn ask_all(
    backend: Backend,
    model: Option<&str>,
    reqs: &[Request],
    cache_path: Option<&Path>,
    now: i64,
    fresh: bool,
    mut send: impl FnMut(Update) -> bool,
) {
    let explainer = match connect(backend, model) {
        Ok(e) => e,
        Err(e) => {
            send(Update::Stopped(words(&e)));
            return;
        }
    };
    ask_with(explainer.as_ref(), reqs, cache_path, now, fresh, &mut send);
}

/// `ask_all` with a back end already connected (tests use a stand-in).
pub fn ask_with(
    explainer: &dyn super::Explainer,
    reqs: &[Request],
    cache_path: Option<&Path>,
    now: i64,
    fresh: bool,
    send: &mut dyn FnMut(Update) -> bool,
) {
    let id = explainer.id();
    if !send(Update::Connected(id.clone())) {
        return;
    }
    let mut cache = cache_path.map(|p| Cache::load(p, now)).unwrap_or_default();
    for (index, req) in reqs.iter().enumerate() {
        let saved = if fresh { None } else { cache.get(&id, req) };
        if let Some(e) = saved {
            let answer = Ok(e.explanation.clone());
            if !send(Update::Answer {
                index,
                answer,
                cached: true,
            }) {
                return;
            }
            continue;
        }
        if !send(Update::Asking(index)) {
            return;
        }
        let answer = match explain(explainer, req) {
            Ok(e) => {
                cache.put(&id, req, e.clone(), now);
                if let Some(p) = cache_path {
                    // Add to what's on disk now, not to the copy read at the
                    // start: another run may have saved answers since.
                    // (Losing the cache only means asking again next time.)
                    let mut disk = Cache::load(p, now);
                    disk.put(&id, req, e.clone(), now);
                    let _ = disk.save(p);
                }
                Ok(e)
            }
            Err(Error::Unavailable(why)) => {
                send(Update::Stopped(why));
                return;
            }
            Err(e) => Err(words(&e)),
        };
        if !send(Update::Answer {
            index,
            answer,
            cached: false,
        }) {
            return;
        }
    }
    send(Update::Done);
}

fn words(e: &Error) -> String {
    match e {
        Error::Unavailable(m) | Error::Failed(m) | Error::Invalid(m) => m.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explain::Scripted;

    fn req(path: &str) -> Request {
        Request {
            path: path.into(),
            shown: path.into(),
            os: "macos".into(),
            bytes: 600_000_000,
            newest_mtime: 0,
            items: vec![],
        }
    }

    const ANSWER: &str = r#"{"what":"Foo's data.","owner":"Foo","category":"app_managed",
        "regenerable":"no","confidence":"medium"}"#;

    #[test]
    fn reports_in_order_and_reuses_saved_answers() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("explain-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = dir.join("explanations.json");
        let asked = std::cell::Cell::new(0);
        let model = Scripted {
            id: "mock".into(),
            answer: |p: &str| {
                asked.set(asked.get() + 1);
                if p.contains("/Bad") {
                    Ok("not json".into())
                } else {
                    Ok(ANSWER.into())
                }
            },
        };
        let reqs = [req("/Library/A"), req("/Library/Bad")];
        let mut got = Vec::new();
        ask_with(
            &model,
            &reqs,
            Some(&cache),
            1_800_000_000,
            false,
            &mut |u| {
                got.push(u);
                true
            },
        );
        assert_eq!(got.len(), 6, "{got:?}");
        assert_eq!(got[0], Update::Connected("mock".into()));
        assert_eq!(got[1], Update::Asking(0));
        assert!(matches!(
            &got[2],
            Update::Answer {
                index: 0,
                answer: Ok(_),
                cached: false
            }
        ));
        assert!(matches!(
            &got[4],
            Update::Answer {
                index: 1,
                answer: Err(_),
                cached: false
            }
        ));
        assert_eq!(got[5], Update::Done);

        // Again: the good answer comes from the cache, the failed one is asked again.
        let mut again = Vec::new();
        ask_with(
            &model,
            &reqs,
            Some(&cache),
            1_800_000_100,
            false,
            &mut |u| {
                again.push(u);
                true
            },
        );
        assert!(matches!(
            &again[1],
            Update::Answer {
                index: 0,
                cached: true,
                ..
            }
        ));
        assert_eq!(again[2], Update::Asking(1));
        assert_eq!(asked.get(), 3);

        // Nobody listening any more: stop asking.
        let mut n = 0;
        ask_with(&model, &reqs, None, 1_800_000_200, true, &mut |_| {
            n += 1;
            n < 2
        });
        assert_eq!(asked.get(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
