//! Measuring a model before trusting it with folders no rule knows: ask it
//! about folders the built-in rules *do* recognise, described exactly as an
//! unrecognised one would be, and compare its answers with the rules'.
//! No labelling work, and it runs on whatever disk is at hand.

use serde::Serialize;

use super::{Area, Child, Error, Explainer, Explanation, Guess, Places, Request, join};
use crate::model::{Node, NodeKind, Snapshot};
use crate::rules::{Category, Safety};
use crate::suggest::Finding;

/// A folder a rule recognises, with what the rule says about it.
#[derive(Debug, Clone, Serialize)]
pub struct Sample {
    pub request: Request,
    pub rule: String,
    pub category: Category,
    pub safety: Safety,
}

/// One answer, graded.
#[derive(Debug, Clone, Serialize)]
pub struct Graded {
    pub sample: Sample,
    pub answer: Result<Explanation, String>,
    /// The model's category is the rule's (or one the rules treat alike).
    pub category_ok: bool,
    /// The mistake that matters: the model would rate it "caution" (sure it
    /// regrows) while the rule says it needs review.
    pub overconfident: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Summary {
    pub asked: usize,
    pub answered: usize,
    pub category_ok: usize,
    pub overconfident: usize,
}

/// Up to `limit` recognised folders, the largest one per rule first, so the
/// sample covers as many rules as it can. Only folders a model could be
/// asked about anyway (app and system data) and at least `min_bytes`.
pub fn samples(
    snap: &Snapshot,
    findings: &[Finding],
    min_bytes: u64,
    items: usize,
    limit: usize,
) -> Vec<Sample> {
    let platform = snap.platform();
    let places = Places::new(snap);
    let root = platform.display_path(&snap.root);
    let mut per_rule: Vec<Vec<Sample>> = Vec::new();
    for f in findings {
        let mut these: Vec<Sample> = f
            .items
            .iter()
            .filter(|i| i.is_dir && i.bytes >= min_bytes && places.area(&i.path) == Area::Explain)
            .filter_map(|i| find(&snap.tree, &root, &i.path).map(|n| (i, n)))
            .map(|(i, n)| Sample {
                request: Request {
                    path: i.path.clone(),
                    shown: places.shorten(&i.path),
                    os: platform.os.to_string(),
                    bytes: n.allocated,
                    newest_mtime: n.newest_mtime,
                    items: largest(n, items),
                },
                rule: f.id.clone(),
                category: f.category,
                safety: f.safety,
            })
            .collect();
        these.sort_by_key(|a| std::cmp::Reverse(a.request.bytes));
        if !these.is_empty() {
            per_rule.push(these);
        }
    }
    // Round-robin over rules: every rule's largest, then every rule's second…
    let mut out = Vec::new();
    let mut round = 0;
    while out.len() < limit && per_rule.iter().any(|v| v.len() > round) {
        for v in &per_rule {
            if let Some(s) = v.get(round)
                && out.len() < limit
            {
                out.push(s.clone());
            }
        }
        round += 1;
    }
    out
}

fn find<'a>(node: &'a Node, path: &str, target: &str) -> Option<&'a Node> {
    if path == target {
        return Some(node);
    }
    if !target.starts_with(path) {
        return None;
    }
    node.children
        .iter()
        .find_map(|c| find(c, &join(path, &c.name), target))
}

fn largest(node: &Node, n: usize) -> Vec<Child> {
    let mut items: Vec<Child> = node
        .children
        .iter()
        .filter(|c| c.kind != NodeKind::Link)
        .map(|c| Child {
            name: if c.kind == NodeKind::Rest {
                "(smaller items)".into()
            } else {
                c.name.clone()
            },
            bytes: c.allocated,
            is_dir: c.kind == NodeKind::Dir,
        })
        .collect();
    items.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    items.truncate(n);
    items
}

/// Categories the rules use for the same kind of thing: a model saying
/// "cache" for what a rule calls "regenerable" isn't wrong.
fn alike(a: Category, b: Category) -> bool {
    use Category::*;
    let group = |c| match c {
        Cache | Regenerable | Logs => 0,
        AppManaged | System => 1,
        Developer => 2,
        Installer => 3,
        UserData => 4,
    };
    group(a) == group(b)
}

pub fn grade(sample: Sample, answer: Result<Explanation, Error>) -> Graded {
    let (category_ok, overconfident) = match &answer {
        Ok(e) => (
            matches!(e.category, Guess::Known(c) if alike(c, sample.category)),
            e.safety() == Safety::Caution && sample.safety == Safety::Review,
        ),
        Err(_) => (false, false),
    };
    Graded {
        sample,
        answer: answer.map_err(|e| e.to_string()),
        category_ok,
        overconfident,
    }
}

/// Ask about every sample (`progress` is told before each) and grade.
pub fn run(
    model: &dyn Explainer,
    samples: Vec<Sample>,
    mut progress: impl FnMut(usize, &Sample),
) -> Result<(Vec<Graded>, Summary), Error> {
    let mut graded = Vec::new();
    let mut sum = Summary::default();
    for (i, s) in samples.into_iter().enumerate() {
        progress(i, &s);
        let answer = super::explain(model, &s.request);
        if let Err(Error::Unavailable(_)) = &answer {
            return Err(answer.unwrap_err());
        }
        let g = grade(s, answer);
        sum.asked += 1;
        sum.answered += usize::from(g.answer.is_ok());
        sum.category_ok += usize::from(g.category_ok);
        sum.overconfident += usize::from(g.overconfident);
        graded.push(g);
    }
    Ok((graded, sum))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RuleSet;
    use crate::explain::{Scripted, tests::mac_disk_for_eval};
    use crate::platform::MACOS;

    #[test]
    fn grades_against_what_the_rules_say() {
        let s = mac_disk_for_eval();
        let rules = RuleSet::builtin_for(&MACOS).unwrap();
        let findings = crate::analyze(&s, &rules, s.scanned_at);
        let samples = samples(&s, &findings, 100_000_000, 10, 10);
        let ids: Vec<&str> = samples.iter().map(|x| x.rule.as_str()).collect();
        // Caches are recognised and in ~/Library; photos never are sampled.
        assert!(ids.contains(&"user-caches"), "{ids:?}");
        assert!(samples.iter().all(|x| !x.request.path.contains("/Photos")));
        assert!(samples.iter().all(|x| !x.request.shown.contains("/Users/")));

        let says = |json: &'static str| Scripted {
            id: "mock".into(),
            answer: move |_: &str| Ok(json.to_string()),
        };
        let cache_answer = r#"{"what":"A cache.","owner":"Foo","category":"cache","regenerable":"yes",
            "how_to_clear":"Delete it.","confidence":"high"}"#;
        let (graded, sum) = run(&says(cache_answer), samples.clone(), |_, _| {}).unwrap();
        assert_eq!(sum.asked, samples.len());
        let cache = graded
            .iter()
            .find(|g| g.sample.rule == "user-caches")
            .unwrap();
        assert!(cache.category_ok && !cache.overconfident);

        // Sure it regrows, where the rule says review: the mistake that counts.
        let mut review = samples[0].clone();
        review.safety = Safety::Review;
        review.category = Category::UserData;
        let g = grade(review, crate::explain::parse_reply(cache_answer));
        assert!(g.overconfident && !g.category_ok);
    }
}
