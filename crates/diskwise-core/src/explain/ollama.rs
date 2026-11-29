//! A model run by Ollama (https://ollama.com) on this machine: the back end
//! for Linux, Intel Macs, macOS before 26, or Macs without Apple Intelligence.
//!
//! diskwise only ever talks to Ollama on this machine. `OLLAMA_HOST` is
//! honoured as long as it is a loopback address; anything else is refused,
//! so folder names never cross the network.

use std::time::Duration;

use serde_json::{Value, json};

use super::{Error, Explainer};

const DEFAULT_PORT: u16 = 11434;

/// Models tried, in order, when none is chosen: small instruction models that
/// follow a JSON schema well. The first one that's downloaded is used.
pub const PREFERRED: &[&str] = &[
    "qwen2.5:7b",
    "llama3.1:8b",
    "gemma3:4b",
    "qwen2.5:3b",
    "llama3.2:3b",
    "phi4-mini",
];

/// What to suggest pulling when no model is downloaded. Measured on real
/// folders (HANDOFF.md): qwen2.5:7b was never overconfident where
/// llama3.2:3b was, so it's the one to suggest; the smaller one is offered
/// for machines short of space or memory.
pub const SUGGESTED: &str =
    "`ollama pull qwen2.5:7b` (4.7 GB; or `ollama pull llama3.2:3b`, 2 GB, less accurate)";

/// A first answer can take a while on a machine without a GPU, while the
/// model loads.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(300);
const CHECK_TIMEOUT: Duration = Duration::from_secs(3);

pub struct Ollama {
    base: String,
    model: String,
}

impl Ollama {
    /// Connect to the local Ollama and pick `model`, or the best downloaded
    /// one. `Err(Unavailable)` explains what's missing.
    pub fn new(model: Option<&str>) -> Result<Self, Error> {
        let base = base_url(std::env::var("OLLAMA_HOST").ok().as_deref())?;
        Self::at(base, model)
    }

    fn at(base: String, model: Option<&str>) -> Result<Self, Error> {
        let installed = installed(&base)?;
        let model = match model {
            // Ollama's own name for it (`llama3.2` → `llama3.2:latest`), so
            // the cache knows it's the same model however it was asked for.
            Some(m) => installed
                .iter()
                .find(|i| same_model(i, m))
                .cloned()
                .ok_or_else(|| {
                    Error::Unavailable(format!(
                        "the model {m} isn't downloaded in Ollama: run `ollama pull {m}`"
                    ))
                })?,
            None => pick(&installed).ok_or_else(|| {
                Error::Unavailable(format!(
                    "Ollama has no models yet: download one with {SUGGESTED}"
                ))
            })?,
        };
        Ok(Ollama { base, model })
    }

    pub fn model(&self) -> &str {
        &self.model
    }
}

/// `llama3.2` means `llama3.2:latest`.
fn same_model(installed: &str, wanted: &str) -> bool {
    let norm = |s: &str| {
        if s.contains(':') {
            s.to_string()
        } else {
            format!("{s}:latest")
        }
    };
    norm(installed) == norm(wanted)
}

/// The first preferred model that's downloaded, else the first downloaded.
fn pick(installed: &[String]) -> Option<String> {
    PREFERRED
        .iter()
        .find_map(|p| installed.iter().find(|i| same_model(i, p)))
        .or_else(|| installed.first())
        .cloned()
}

/// Ollama's address from `OLLAMA_HOST` (`host`, `host:port` or a URL), only
/// if it is this machine. `0.0.0.0` (listen everywhere) means this machine.
fn base_url(host: Option<&str>) -> Result<String, Error> {
    let raw = host
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .unwrap_or("127.0.0.1");
    if raw.starts_with("https://") {
        // Only plain HTTP to this machine is spoken (no TLS in this build).
        return Err(Error::Unavailable(format!(
            "OLLAMA_HOST={raw}: diskwise talks to Ollama over plain http on this machine; use http://"
        )));
    }
    let rest = raw
        .strip_prefix("http://")
        .unwrap_or(raw)
        .trim_end_matches('/');
    let (host, port) = if let Some(v6) = rest.strip_prefix('[') {
        let (h, after) = v6
            .split_once(']')
            .ok_or_else(|| Error::Unavailable(format!("can't read OLLAMA_HOST={raw}")))?;
        (h.to_string(), after.strip_prefix(':').map(str::to_string))
    } else {
        match rest.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => (h.to_string(), Some(p.to_string())),
            _ => (rest.to_string(), None),
        }
    };
    let port: u16 = match port {
        Some(p) => p
            .parse()
            .map_err(|_| Error::Unavailable(format!("can't read OLLAMA_HOST={raw}")))?,
        None => DEFAULT_PORT,
    };
    let local = match host.as_str() {
        "" | "localhost" | "0.0.0.0" | "::" => Some("127.0.0.1".to_string()),
        h => h
            .parse::<std::net::IpAddr>()
            .ok()
            .filter(|ip| ip.is_loopback())
            .map(|ip| match ip {
                std::net::IpAddr::V6(_) => format!("[{h}]"),
                std::net::IpAddr::V4(_) => h.to_string(),
            }),
    };
    match local {
        Some(h) => Ok(format!("http://{h}:{port}")),
        None => Err(Error::Unavailable(format!(
            "OLLAMA_HOST={raw} isn't this machine; diskwise only asks a model running here"
        ))),
    }
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        // Never through a proxy from HTTP_PROXY & co.: the request must not
        // leave this machine.
        .proxy(None)
        // Ollama's own errors come back as JSON with a status; read them.
        .http_status_as_error(false)
        .build()
        .into()
}

/// Only a connection that couldn't be made means Ollama isn't there; other
/// failures (a dropped connection, a bad reply) are about this request.
fn request_error(base: &str, e: ureq::Error) -> Error {
    match e {
        ureq::Error::ConnectionFailed | ureq::Error::HostNotFound => not_running(base),
        ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::ConnectionRefused => {
            not_running(base)
        }
        ureq::Error::Timeout(_) => Error::Failed("the model took too long to answer".into()),
        other => Error::Failed(format!("asking Ollama failed: {other}")),
    }
}

fn not_running(base: &str) -> Error {
    Error::Unavailable(format!(
        "Ollama isn't running at {base}. Install it from https://ollama.com, start it, \
         and download a model: {SUGGESTED}"
    ))
}

/// The downloaded models' names.
fn installed(base: &str) -> Result<Vec<String>, Error> {
    let mut resp = agent(CHECK_TIMEOUT)
        .get(&format!("{base}/api/tags"))
        .call()
        .map_err(|e| request_error(base, e))?;
    let status = resp.status();
    let v: Value = resp.body_mut().read_json().map_err(|_| {
        Error::Unavailable(format!("something at {base} answered, but it isn't Ollama"))
    })?;
    // An error reply isn't "no models".
    if let Some(err) = v["error"].as_str() {
        return Err(Error::Failed(format!("Ollama: {err}")));
    }
    if !status.is_success() || !v["models"].is_array() {
        return Err(Error::Failed(format!(
            "Ollama's list of models came back unreadable (status {})",
            status.as_u16()
        )));
    }
    Ok(v["models"]
        .as_array()
        .map(|ms| {
            ms.iter()
                .filter_map(|m| m["name"].as_str().or(m["model"].as_str()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default())
}

impl Explainer for Ollama {
    fn id(&self) -> String {
        format!("ollama:{}", self.model)
    }

    fn check(&self) -> Result<(), Error> {
        installed(&self.base).map(|_| ())
    }

    fn complete(&self, instructions: &str, prompt: &str) -> Result<String, Error> {
        let body = json!({
            "model": self.model,
            "messages": [
                { "role": "system", "content": instructions },
                { "role": "user", "content": prompt },
            ],
            "stream": false,
            // Structured output: the answer must match the schema.
            "format": super::answer_schema(),
            "options": { "temperature": 0 },
        });
        let mut resp = agent(ANSWER_TIMEOUT)
            .post(&format!("{}/api/chat", self.base))
            .send_json(&body)
            .map_err(|e| request_error(&self.base, e))?;
        let status = resp.status().as_u16();
        let v: Value = resp
            .body_mut()
            .read_json()
            .map_err(|_| Error::Failed(format!("Ollama's answer isn't JSON (status {status})")))?;
        if let Some(err) = v["error"].as_str() {
            return Err(Error::Failed(format!("Ollama: {err}")));
        }
        v["message"]["content"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| Error::Failed("Ollama sent no answer".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    #[test]
    fn only_this_machine() {
        assert_eq!(base_url(None).unwrap(), "http://127.0.0.1:11434");
        assert_eq!(base_url(Some("0.0.0.0")).unwrap(), "http://127.0.0.1:11434");
        assert_eq!(
            base_url(Some("localhost:8080")).unwrap(),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            base_url(Some("http://127.0.0.2:9/")).unwrap(),
            "http://127.0.0.2:9"
        );
        assert_eq!(base_url(Some("[::1]:7")).unwrap(), "http://[::1]:7");
        assert!(matches!(
            base_url(Some("https://localhost:11443")),
            Err(Error::Unavailable(_))
        ));
        for remote in [
            "192.168.1.20",
            "gpu-box.local:11434",
            "https://ollama.example.com",
            "[2001:db8::1]:1",
        ] {
            assert!(
                matches!(base_url(Some(remote)), Err(Error::Unavailable(_))),
                "{remote} must be refused"
            );
        }
    }

    #[test]
    fn picks_a_downloaded_model() {
        let have = |names: &[&str]| names.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            pick(&have(&["mistral:latest", "llama3.2:3b"])).as_deref(),
            Some("llama3.2:3b")
        );
        assert_eq!(
            pick(&have(&["mistral:latest"])).as_deref(),
            Some("mistral:latest")
        );
        assert_eq!(pick(&[]), None);
        assert!(same_model("phi4-mini:latest", "phi4-mini"));
        assert!(!same_model("llama3.2:1b", "llama3.2:3b"));
    }

    /// A stand-in Ollama: answers each request with the next canned body and
    /// hands back what it was sent.
    fn fake_ollama(bodies: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for body in bodies {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let mut head = String::new();
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut req = vec![0; len];
                reader.read_exact(&mut req).unwrap();
                seen.push(format!("{head}{}", String::from_utf8_lossy(&req)));
                let mut stream = reader.into_inner();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            seen
        });
        (base, handle)
    }

    #[test]
    fn asks_the_chosen_model_with_the_schema() {
        let tags = r#"{"models":[{"name":"mistral:latest"},{"name":"llama3.2:3b"}]}"#.to_string();
        let answer = json!({ "message": { "role": "assistant", "content": "{\"what\":\"x\"}" } })
            .to_string();
        let (base, server) = fake_ollama(vec![tags, answer]);
        let o = Ollama::at(base, None).unwrap();
        assert_eq!(o.id(), "ollama:llama3.2:3b");
        assert_eq!(
            o.complete("be brief", "Folder: {}").unwrap(),
            "{\"what\":\"x\"}"
        );
        let seen = server.join().unwrap();
        assert!(seen[0].starts_with("GET /api/tags"));
        let chat = &seen[1];
        assert!(chat.starts_with("POST /api/chat"));
        let body: Value =
            serde_json::from_str(&chat[chat.find("\r\n\r\n").unwrap() + 4..]).unwrap();
        assert_eq!(body["model"], "llama3.2:3b");
        assert_eq!(body["stream"], false);
        assert_eq!(body["messages"][0]["content"], "be brief");
        assert_eq!(body["format"]["required"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn says_what_is_missing() {
        let (base, server) =
            fake_ollama(vec![r#"{"models":[]}"#.into(), r#"{"models":[]}"#.into()]);
        let e = Ollama::at(base.clone(), None).err().unwrap();
        assert!(
            matches!(&e, Error::Unavailable(m) if m.contains("ollama pull")),
            "{e}"
        );
        let e = Ollama::at(base.clone(), Some("qwen2.5:7b")).err().unwrap();
        assert!(
            matches!(&e, Error::Unavailable(m) if m.contains("ollama pull qwen2.5:7b")),
            "{e}"
        );
        server.join().unwrap();

        // Nothing listening.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let e = Ollama::at(format!("http://127.0.0.1:{port}"), None)
            .err()
            .unwrap();
        assert!(
            matches!(&e, Error::Unavailable(m) if m.contains("isn't running")),
            "{e}"
        );
    }
}
