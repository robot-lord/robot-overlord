//! `cargo xtask notarize FILE`: send a signed `.dmg` to Apple's notary
//! service, wait for its verdict, staple the ticket, and check the result
//! as Gatekeeper sees it. The Mac app's release build (`app_dist.rs`) runs
//! the same steps; this task finishes one that stopped partway.
//!
//! Credentials, from the environment (never arguments, so they stay out
//! of logs):
//!
//! - `RLORD_NOTARY_PROFILE`: a keychain profile made once with `xcrun
//!   notarytool store-credentials` (the maintainer's Mac);
//! - or `RLORD_NOTARY_KEY` (the path of an App Store Connect API key's
//!   `.p8`), `RLORD_NOTARY_KEY_ID` and `RLORD_NOTARY_ISSUER` (the release
//!   workflow, from the `MACOS_NOTARY_*` secrets).
//!
//! Resuming: the upload and the wait are separate steps, and the
//! submission's id is kept in `target/notary/<file>.json` with the file's
//! SHA-256, so running this again on the same file waits on that
//! submission instead of uploading again. A file that is already stapled
//! is only checked. Stapling changes the file, so a SHA256SUMS beside it
//! (`cargo xtask app dmg`'s) gets the file's new sum; none is created.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::cmd;

const USAGE: &str = "usage: cargo xtask notarize FILE.dmg";

/// Where submissions are remembered, under the repository root.
const RECORDS: &str = "target/notary";

/// How long one wait for Apple's verdict may take before this stops (it
/// can be resumed).
const WAIT: &str = "2h";

pub fn main(args: &[String], invoked_from: &Path) -> Result<()> {
    let [file] = args else {
        return cmd::usage(USAGE);
    };
    let file = invoked_from.join(file);
    if !file.is_file() {
        bail!("{} isn't a file", file.display());
    }
    let creds = from_env()?.context(NO_CREDENTIALS)?;
    notarize(&file, &creds)
}

/// What to say when there are no credentials.
pub const NO_CREDENTIALS: &str = "no notary credentials: set RLORD_NOTARY_PROFILE to a \
     keychain profile (made once with `xcrun notarytool store-credentials NAME --apple-id \
     ID --team-id PL2X8AJK8A`), or RLORD_NOTARY_KEY, RLORD_NOTARY_KEY_ID and \
     RLORD_NOTARY_ISSUER (an App Store Connect API key)";

/// How notarytool signs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Creds {
    /// A keychain profile's name.
    Profile(String),
    /// An App Store Connect API key: the `.p8`'s path, its id, the issuer.
    Key {
        path: PathBuf,
        id: String,
        issuer: String,
    },
}

/// The credentials the environment names, if any.
pub fn from_env() -> Result<Option<Creds>> {
    creds(&|k| std::env::var(k).ok())
}

/// The credentials `get` (an environment) names: a profile, or all three
/// of the key's variables. Some of them only is an error, never a silent
/// skip.
fn creds(get: &dyn Fn(&str) -> Option<String>) -> Result<Option<Creds>> {
    let get = |k: &str| {
        get(k)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    if let Some(p) = get("RLORD_NOTARY_PROFILE") {
        return Ok(Some(Creds::Profile(p)));
    }
    let names = [
        "RLORD_NOTARY_KEY",
        "RLORD_NOTARY_KEY_ID",
        "RLORD_NOTARY_ISSUER",
    ];
    match names.map(get) {
        [None, None, None] => Ok(None),
        [Some(path), Some(id), Some(issuer)] => Ok(Some(Creds::Key {
            path: PathBuf::from(path),
            id,
            issuer,
        })),
        set => {
            let missing: Vec<&str> = names
                .iter()
                .zip(&set)
                .filter(|(_, v)| v.is_none())
                .map(|(n, _)| *n)
                .collect();
            bail!(
                "notary credentials are incomplete: {} not set",
                missing.join(", ")
            )
        }
    }
}

/// notarytool's sign-in arguments.
fn cred_args(c: &Creds) -> Vec<String> {
    match c {
        Creds::Profile(p) => vec!["--keychain-profile".into(), p.clone()],
        Creds::Key { path, id, issuer } => vec![
            "--key".into(),
            path.display().to_string(),
            "--key-id".into(),
            id.clone(),
            "--issuer".into(),
            issuer.clone(),
        ],
    }
}

/// `xcrun notarytool <words> <sign-in>`.
fn notarytool(words: &[&str], c: &Creds) -> Command {
    let mut cmd = crate::app::xcode("xcrun");
    cmd.arg("notarytool").args(words).args(cred_args(c));
    cmd
}

/// Notarize `file` (upload or resume, wait), staple it, check it.
pub fn notarize(file: &Path, creds: &Creds) -> Result<()> {
    let name = file
        .file_name()
        .context("the file has no name")?
        .to_string_lossy()
        .into_owned();
    if stapled(file)? {
        println!("{name} already carries a notarization ticket");
        update_sums(file, &name)?;
        return assess(file);
    }
    let sum = crate::build::sha256(file)?;
    let record = Path::new(RECORDS).join(format!("{name}.json"));
    let kept = std::fs::read_to_string(&record)
        .ok()
        .and_then(|t| kept_submission(&t, &sum));
    let id = match kept {
        Some(id) => {
            println!("waiting on the earlier submission {id} for {name} (not uploading again)");
            id
        }
        None => {
            println!("uploading {name} to Apple's notary service…");
            let said = cmd::output(notarytool(&["submit"], creds).arg(file).args([
                "--output-format",
                "json",
                "--no-progress",
            ]))
            .context("notarytool couldn't upload it")?;
            let id = submitted_id(&said)?;
            std::fs::create_dir_all(RECORDS)?;
            std::fs::write(&record, json!({"id": id, "sha256": sum}).to_string())?;
            println!("submitted: {id}");
            id
        }
    };
    // `wait` fails on a timeout and on a verdict other than Accepted;
    // `info` then says which.
    let _ = cmd::status(&mut notarytool(&["wait", &id, "--timeout", WAIT], creds));
    let info = cmd::output(notarytool(&["info", &id], creds).args(["--output-format", "json"]))
        .context("notarytool couldn't say how the submission went")?;
    match verdict(&info)? {
        Verdict::Accepted => {}
        Verdict::Pending => bail!(
            "Apple hasn't finished with submission {id} for {name}: run `cargo xtask notarize \
             {}` again to keep waiting (it doesn't upload again)",
            file.display()
        ),
        Verdict::Refused(status) => {
            let log = cmd::output(&mut notarytool(&["log", &id], creds))
                .unwrap_or_else(|e| format!("(no log: {e:#})"));
            let _ = std::fs::remove_file(&record);
            bail!("Apple's notary service said {status} for {name} (submission {id}):\n{log}");
        }
    }
    println!("notarized; stapling the ticket to {name}");
    cmd::run(
        crate::app::xcode("xcrun")
            .args(["stapler", "staple"])
            .arg(file),
    )?;
    if !stapled(file)? {
        bail!("{name} was stapled but `stapler validate` doesn't accept it");
    }
    let _ = std::fs::remove_file(&record);
    update_sums(file, &name)?;
    assess(file)
}

/// Bring the file's line in a SHA256SUMS beside it up to date, if there
/// is one.
fn update_sums(file: &Path, name: &str) -> Result<()> {
    let sums = file.with_file_name("SHA256SUMS");
    let Ok(text) = std::fs::read_to_string(&sums) else {
        return Ok(());
    };
    let sum = crate::build::sha256(file)?;
    std::fs::write(&sums, with_sum(&text, name, &sum))
        .with_context(|| format!("writing {}", sums.display()))?;
    println!("{} now has {name}'s stapled sum", sums.display());
    Ok(())
}

/// `text` (shasum's format) with `name`'s line set to `sum`, added if
/// missing; every other line kept.
fn with_sum(text: &str, name: &str, sum: &str) -> String {
    let line = format!("{sum}  {name}");
    let mut found = false;
    let mut out: Vec<String> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let listed = l.split_once(char::is_whitespace).map(|(_, n)| {
                let n = n.trim_start();
                n.strip_prefix('*').unwrap_or(n)
            });
            if listed == Some(name) {
                found = true;
                line.clone()
            } else {
                l.to_string()
            }
        })
        .collect();
    if !found {
        out.push(line);
    }
    out.join("\n") + "\n"
}

/// Whether the file carries a valid stapled ticket.
pub fn stapled(file: &Path) -> Result<bool> {
    cmd::succeeds(
        crate::app::xcode("xcrun")
            .args(["stapler", "validate", "-q"])
            .arg(file),
    )
}

/// Gatekeeper's verdict on a disk image, as a downloaded one is opened:
/// accepted, and notarized.
pub fn assess(file: &Path) -> Result<()> {
    let out = Command::new("spctl")
        .args(["--assess", "--type", "open", "--context"])
        .arg("context:primary-signature")
        .arg("-v")
        .arg(file)
        .output()
        .context("running spctl")?;
    // spctl says it on stderr.
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() || !gatekeeper_accepts(&said) {
        bail!(
            "Gatekeeper doesn't accept {} as notarized: {}",
            file.display(),
            said.trim()
        );
    }
    println!("{}", said.trim());
    Ok(())
}

/// `spctl -v` accepted it, from a notarized Developer ID.
fn gatekeeper_accepts(said: &str) -> bool {
    said.contains(": accepted") && said.contains("source=Notarized Developer ID")
}

/// The submission a record keeps, if it was for these bytes.
fn kept_submission(record: &str, sha256: &str) -> Option<String> {
    let v: Value = serde_json::from_str(record).ok()?;
    (v["sha256"].as_str()? == sha256).then(|| v["id"].as_str().map(str::to_string))?
}

/// The id `notarytool submit --output-format json` printed.
fn submitted_id(said: &str) -> Result<String> {
    let v: Value = serde_json::from_str(said)
        .with_context(|| format!("notarytool submit printed no JSON: {said}"))?;
    let id = v["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .with_context(|| format!("notarytool submit gave no id: {said}"))?;
    Ok(id.to_string())
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Accepted,
    /// Still "In Progress" (the wait timed out).
    Pending,
    /// Invalid, Rejected: with the status as notarytool said it.
    Refused(String),
}

/// The verdict `notarytool info --output-format json` gives.
fn verdict(said: &str) -> Result<Verdict> {
    let v: Value = serde_json::from_str(said)
        .with_context(|| format!("notarytool info printed no JSON: {said}"))?;
    let status = v["status"]
        .as_str()
        .with_context(|| format!("notarytool info gave no status: {said}"))?;
    Ok(match status {
        "Accepted" => Verdict::Accepted,
        "In Progress" => Verdict::Pending,
        other => Verdict::Refused(other.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stapling_updates_the_sums_beside_it() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let c = "c".repeat(64);
        // The image's line replaced, the others kept.
        assert_eq!(
            with_sum(&format!("{a}  x.dmg\n{b}  other.tar.gz\n"), "x.dmg", &c),
            format!("{c}  x.dmg\n{b}  other.tar.gz\n")
        );
        // shasum's binary marker.
        assert_eq!(
            with_sum(&format!("{a} *x.dmg\n"), "x.dmg", &c),
            format!("{c}  x.dmg\n")
        );
        // Not listed: added.
        assert_eq!(
            with_sum(&format!("{b}  other.tar.gz\n"), "x.dmg", &c),
            format!("{b}  other.tar.gz\n{c}  x.dmg\n")
        );
        // A name that only starts the same is another file.
        assert_eq!(
            with_sum(&format!("{a}  x.dmg.old\n"), "x.dmg", &c),
            format!("{a}  x.dmg.old\n{c}  x.dmg\n")
        );
    }

    #[test]
    fn makes_no_sums_where_there_were_none() {
        let t = cmd::TempDir::new_in(&std::env::temp_dir(), "notarize-sums").unwrap();
        let f = t.path().join("x.dmg");
        std::fs::write(&f, "image").unwrap();
        update_sums(&f, "x.dmg").unwrap();
        assert!(!t.path().join("SHA256SUMS").exists());
        std::fs::write(
            t.path().join("SHA256SUMS"),
            format!("{}  x.dmg\n", "0".repeat(64)),
        )
        .unwrap();
        update_sums(&f, "x.dmg").unwrap();
        let sum = crate::build::sha256(&f).unwrap();
        assert_eq!(
            std::fs::read_to_string(t.path().join("SHA256SUMS")).unwrap(),
            format!("{sum}  x.dmg\n")
        );
    }

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn credentials_come_from_a_profile_or_a_whole_key() {
        assert_eq!(creds(&env(&[])).unwrap(), None);
        assert_eq!(
            creds(&env(&[("RLORD_NOTARY_PROFILE", "rlord-notary")])).unwrap(),
            Some(Creds::Profile("rlord-notary".into()))
        );
        // Empty counts as unset.
        assert_eq!(creds(&env(&[("RLORD_NOTARY_PROFILE", " ")])).unwrap(), None);
        let key = creds(&env(&[
            ("RLORD_NOTARY_KEY", "/tmp/k.p8"),
            ("RLORD_NOTARY_KEY_ID", "ABC123"),
            ("RLORD_NOTARY_ISSUER", "uuid"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(
            cred_args(&key),
            [
                "--key",
                "/tmp/k.p8",
                "--key-id",
                "ABC123",
                "--issuer",
                "uuid"
            ]
        );
        assert_eq!(
            cred_args(&Creds::Profile("p".into())),
            ["--keychain-profile", "p"]
        );
        let half = creds(&env(&[("RLORD_NOTARY_KEY", "/tmp/k.p8")]))
            .unwrap_err()
            .to_string();
        assert!(
            half.contains("RLORD_NOTARY_KEY_ID, RLORD_NOTARY_ISSUER"),
            "{half}"
        );
    }

    #[test]
    fn reads_what_notarytool_says() {
        let submit = r#"{"id":"2efe2717-52ef-43a5-96dc-0797e4ca1041","path":"/x/rlord.dmg","message":"Successfully uploaded file"}"#;
        assert_eq!(
            submitted_id(submit).unwrap(),
            "2efe2717-52ef-43a5-96dc-0797e4ca1041"
        );
        assert!(submitted_id(r#"{"message":"no"}"#).is_err());
        assert!(submitted_id("Error: HTTP status code: 401").is_err());
        let info = |s: &str| format!(r#"{{"id":"x","status":"{s}","name":"rlord.dmg"}}"#);
        assert_eq!(verdict(&info("Accepted")).unwrap(), Verdict::Accepted);
        assert_eq!(verdict(&info("In Progress")).unwrap(), Verdict::Pending);
        assert_eq!(
            verdict(&info("Invalid")).unwrap(),
            Verdict::Refused("Invalid".into())
        );
        assert!(verdict("{}").is_err());
    }

    #[test]
    fn a_record_resumes_only_the_same_bytes() {
        let r = json!({"id": "abc", "sha256": "1234"}).to_string();
        assert_eq!(kept_submission(&r, "1234").as_deref(), Some("abc"));
        assert_eq!(kept_submission(&r, "5678"), None);
        assert_eq!(kept_submission("not json", "1234"), None);
    }

    #[test]
    fn gatekeeper_must_say_notarized() {
        assert!(gatekeeper_accepts(
            "rlord.dmg: accepted\nsource=Notarized Developer ID\norigin=Developer ID Application: B A (PL2X8AJK8A)"
        ));
        assert!(!gatekeeper_accepts(
            "rlord.dmg: accepted\nsource=Developer ID\n"
        ));
        assert!(!gatekeeper_accepts(
            "rlord.dmg: rejected\nsource=Unnotarized Developer ID\n"
        ));
    }
}
