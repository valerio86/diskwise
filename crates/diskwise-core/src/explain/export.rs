//! "Export for AI analysis": the folders a local model would be asked about,
//! as a Markdown file for any model or agent people choose, and the way back
//! in for its answers, which get the same checks as a local model's.
//!
//! The file holds exactly what a local model would be shown (same location
//! rules: app and system data only, home folders as `~`, never contents),
//! and says so at the top: unlike a local model, it may leave the machine.

use serde_json::Value;

use super::{Explanation, INSTRUCTIONS, Request, answer_schema, parse_reply};

/// A folder's id in the file: short, stable for the same path, no path in it.
pub fn id_of(req: &Request) -> String {
    format!("f{}", &blake3::hash(req.path.as_bytes()).to_hex()[..8])
}

/// The Markdown file for `reqs`.
pub fn to_markdown(reqs: &[Request]) -> String {
    let mut md = String::new();
    md.push_str("# diskwise: folders to explain\n\n");
    md.push_str(
        "> **For you, before sharing this file:** it lists folders on your computer that \
         diskwise doesn't recognize: for each, its path (your home folder shown as `~`), its \
         size, when it last changed, and the names and sizes of its largest items. Nothing \
         else: no file contents, no user name. Only app and system folders are included, never \
         your own documents or photos. Read it through before giving it to anyone.\n\n",
    );
    md.push_str("## Instructions for the model\n\n");
    md.push_str(INSTRUCTIONS);
    md.push_str(
        "\n\nThere are several folders below, each with an `id`. Answer with one JSON array \
         holding one object per folder, each with the folder's `id` plus the fields above, \
         and nothing else. For example:\n\n",
    );
    md.push_str(
        "```json\n[\n  {\"id\": \"f1a2b3c4d\", \"what\": \"…\", \"owner\": \"…\", \
         \"category\": \"cache\", \"regenerable\": \"yes\", \"confidence\": \"medium\"}\n]\n```\n\n",
    );
    md.push_str("Each object must match this JSON Schema (plus `id`):\n\n```json\n");
    md.push_str(&serde_json::to_string_pretty(&answer_schema()).unwrap_or_default());
    md.push_str("\n```\n\n## Folders\n\n");
    for (i, r) in reqs.iter().enumerate() {
        let mut payload = r.payload();
        payload["id"] = Value::String(id_of(r));
        md.push_str(&format!(
            "### {}. `{}`\n\n```json\n{}\n```\n\n",
            i + 1,
            id_of(r),
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        ));
    }
    md.push_str(
        "---\n\nWhen you have the answer, save it as a file and run \
         `diskwise explain --import <file>` on the same computer: diskwise checks every answer \
         the same way it checks its own local model's.\n",
    );
    md
}

/// One imported answer.
#[derive(Debug)]
pub struct Imported {
    /// Index into the requests it answers.
    pub index: usize,
    pub answer: Result<Explanation, String>,
}

/// Read a model's reply (a JSON array, possibly in a code fence or with
/// words around it) and check each answer. Answers for folders that aren't
/// in `reqs` (another scan, a made-up id) are reported, never matched by
/// position. Returns the answers and the problems found.
pub fn from_reply(text: &str, reqs: &[Request]) -> (Vec<Imported>, Vec<String>) {
    let mut problems = Vec::new();
    let (Some(start), Some(end)) = (text.find('['), text.rfind(']')) else {
        return (Vec::new(), vec!["no JSON array in the answer".into()]);
    };
    let items: Vec<Value> = match serde_json::from_str(&text[start..=end.max(start)]) {
        Ok(Value::Array(a)) => a,
        _ => return (Vec::new(), vec!["the answer isn't a JSON array".into()]),
    };
    let ids: Vec<String> = reqs.iter().map(id_of).collect();
    let mut out: Vec<Imported> = Vec::new();
    for (n, mut item) in items.into_iter().enumerate() {
        let Some(id) = item
            .as_object_mut()
            .and_then(|o| o.remove("id"))
            .and_then(|v| v.as_str().map(str::to_string))
        else {
            problems.push(format!("answer {} has no id", n + 1));
            continue;
        };
        let Some(index) = ids.iter().position(|i| *i == id) else {
            problems.push(format!(
                "answer {} is for {id}, which isn't one of this scan's folders",
                n + 1
            ));
            continue;
        };
        if out.iter().any(|o| o.index == index) {
            problems.push(format!("{id} is answered twice; the first answer is kept"));
            continue;
        }
        let answer = parse_reply(&item.to_string()).map_err(|e| e.to_string());
        out.push(Imported { index, answer });
    }
    out.sort_by_key(|o| o.index);
    (out, problems)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explain::Child;

    fn req(path: &str, shown: &str) -> Request {
        Request {
            path: path.into(),
            shown: shown.into(),
            os: "macos".into(),
            bytes: 900_000_000,
            newest_mtime: 0,
            items: vec![Child {
                name: "Cache.db".into(),
                bytes: 500_000_000,
                is_dir: false,
            }],
        }
    }

    #[test]
    fn the_file_holds_what_a_local_model_sees_and_no_user_name() {
        let reqs = [req("/Users/alice/Library/Foo", "~/Library/Foo")];
        let md = to_markdown(&reqs);
        assert!(md.contains("For you, before sharing this file"));
        assert!(md.contains("\"path\": \"~/Library/Foo\""));
        assert!(md.contains("Cache.db"));
        assert!(md.contains(&id_of(&reqs[0])));
        assert!(!md.contains("alice"), "no user name in the file");
        assert!(md.contains("Don't give advice on deleting"));
    }

    #[test]
    fn answers_come_back_by_id_and_are_checked() {
        let reqs = [
            req("/Library/A", "/Library/A"),
            req("/Library/B", "/Library/B"),
        ];
        let (a, b) = (id_of(&reqs[0]), id_of(&reqs[1]));
        let reply = format!(
            r#"Here you go:
```json
[
  {{"id":"{b}","what":"B's data.","owner":"B","category":"cache","regenerable":"yes","confidence":"high"}},
  {{"id":"{a}","what":"A's data.","owner":"A","category":"system","regenerable":"no","confidence":"low","how_to_clear":"rm -rf it"}},
  {{"id":"fdeadbeef","what":"?","owner":"?","category":"unknown","regenerable":"unknown","confidence":"low"}},
  {{"what":"no id","owner":"?","category":"unknown","regenerable":"unknown","confidence":"low"}}
]
```"#
        );
        let (got, problems) = from_reply(&reply, &reqs);
        assert_eq!(got.len(), 2);
        // Matched by id, not by position.
        assert_eq!(got[1].index, 1);
        assert_eq!(got[1].answer.as_ref().unwrap().owner, "B");
        // Deletion advice is refused, from an outside model too.
        assert!(got[0].answer.is_err());
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(from_reply("no idea", &reqs).1[0].contains("no JSON array"));
    }
}
