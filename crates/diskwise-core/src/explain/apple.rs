//! Apple's on-device model (Foundation Models, macOS 26 with Apple
//! Intelligence on), through a small Swift helper embedded in diskwise
//! (`apple/explain.swift`, built by build.rs). Nothing leaves the Mac.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::{Error, Explainer};

/// The helper, or empty when this build couldn't include it.
const HELPER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/diskwise-explain-apple"));

/// One answer takes a few seconds; a stuck model shouldn't hang diskwise.
const TIMEOUT: Duration = Duration::from_secs(90);

pub struct Apple {
    helper: PathBuf,
}

impl Apple {
    /// The back end, with its helper ready to run. `DISKWISE_APPLE_HELPER`
    /// points at another helper binary (for development).
    pub fn new() -> Result<Self, Error> {
        if let Some(p) = std::env::var_os("DISKWISE_APPLE_HELPER") {
            return Ok(Apple { helper: p.into() });
        }
        if !cfg!(target_os = "macos") {
            return Err(Error::Unavailable(
                "Apple's on-device model is only on macOS".into(),
            ));
        }
        if HELPER.is_empty() {
            return Err(Error::Unavailable(
                "this copy of diskwise was built without the helper for Apple's model \
                 (it needs a Mac with Apple silicon and the macOS 26 SDK)"
                    .into(),
            ));
        }
        let dir = crate::platform::cache_dir()
            .ok_or_else(|| Error::Unavailable("no cache folder to put the helper in".into()))?;
        let hash = blake3::hash(HELPER).to_hex();
        let helper = dir.join(format!("explain-apple-{}", &hash[..12]));
        if !helper.exists() {
            install(&helper)
                .map_err(|e| Error::Unavailable(format!("couldn't set up the helper: {e}")))?;
        }
        Ok(Apple { helper })
    }

    fn run(&self, args: &[&str], input: Option<&[u8]>) -> Result<serde_json::Value, Error> {
        let mut child = Command::new(&self.helper)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| Error::Unavailable(format!("couldn't start the helper: {e}")))?;
        // Taking stdin closes it once it's sent (or right away for `--check`):
        // the helper reads all of its input before answering.
        if let Some(mut stdin) = child.stdin.take()
            && let Some(input) = input
        {
            stdin
                .write_all(input)
                .map_err(|e| Error::Failed(format!("couldn't send the request: {e}")))?;
        }
        let mut stdout = child.stdout.take().expect("piped");
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        });
        let deadline = Instant::now() + TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Error::Failed("the model took too long to answer".into()));
                }
            }
        };
        let out = reader.join().unwrap_or_default();
        // The helper always answers with a line of JSON; dying silently means
        // it couldn't load (FoundationModels needs macOS 26).
        if out.is_empty() && !status.success() {
            return Err(Error::Unavailable(
                "Apple's on-device model needs macOS 26 or later on Apple silicon".into(),
            ));
        }
        let v: serde_json::Value = serde_json::from_slice(&out)
            .map_err(|_| Error::Failed("the helper's answer isn't JSON".into()))?;
        if v["ok"].as_bool() == Some(true) {
            return Ok(v);
        }
        if let Some(reason) = v["unavailable"].as_str() {
            return Err(Error::Unavailable(unavailable(reason)));
        }
        Err(Error::Failed(
            v["error"].as_str().unwrap_or("unknown error").to_string(),
        ))
    }
}

/// Write the helper where it can run: to a temporary name, then renamed, so
/// a half-written file is never executed.
fn install(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, HELPER)?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    std::fs::rename(&tmp, path)
}

/// Apple's reasons, in words people can act on.
fn unavailable(reason: &str) -> String {
    match reason {
        "appleIntelligenceNotEnabled" => {
            "Apple Intelligence is turned off. Turn it on in System Settings → \
             Apple Intelligence & Siri (macOS then downloads its models), and try again."
                .into()
        }
        "deviceNotEligible" => "this Mac can't run Apple Intelligence".into(),
        "modelNotReady" => "Apple's model is still downloading; try again later".into(),
        other => format!("Apple's model isn't available ({other})"),
    }
}

impl Explainer for Apple {
    fn id(&self) -> String {
        "apple".into()
    }

    fn check(&self) -> Result<(), Error> {
        self.run(&["--check"], None).map(|_| ())
    }

    fn complete(&self, instructions: &str, prompt: &str) -> Result<String, Error> {
        let req = serde_json::json!({ "instructions": instructions, "prompt": prompt });
        let v = self.run(&[], Some(req.to_string().as_bytes()))?;
        v["text"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| Error::Failed("the helper sent no text".into()))
    }
}
