//! The Mac app's distribution build (docs/working/mac-app.md, round E):
//! a Release build of apps/macos, signed with the Developer ID and the
//! hardened runtime, in a `.dmg` that is itself signed, then notarized and
//! stapled.
//!
//! - `cargo xtask app dmg [--notarize] [--out DIR]`: by hand, on the
//!   maintainer's Mac. Without `--notarize` nothing leaves the Mac.
//! - `cargo xtask build-release mac-app DIST`: the release workflow's Mac
//!   app job, and `cargo xtask release --local`. Stable releases only
//!   (dev builds don't carry the app: the user's call 10); a dry run
//!   builds it for a dev version too, as the workflow's other jobs do.
//!
//! Signing, inside out: anything nested in the bundle (none today: the
//! engine is a static library), then the app, with `--options runtime`, a
//! secure timestamp and the entitlements below. The identity is the one
//! `build.rs` picks for `rlord` (`build::signer`). `rlord` and `rlord-web`
//! keep signing without the hardened runtime.
//!
//! Remote mode keeps its device keys in the app's keychain access group
//! (`MacKeys.swift`), a restricted entitlement: a Developer ID app may
//! carry it only with a Developer ID provisioning profile embedded, one
//! that names the app id `PL2X8AJK8A.com.robot-lord.rlord.mac`, the group
//! and the signing certificate. The profile is `RLORD_MAC_PROFILE` (a
//! path; CI writes the `MACOS_APP_PROFILE` secret there), else the first
//! that fits among Xcode's downloaded profiles. A build that publishes or
//! notarizes stops without one; any other build signs without the group
//! (remote mode then says it can't keep keys) and warns.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

use crate::build::{self, Signer};
use crate::cmd::{self, run, TempDir};
use crate::notarize;
use crate::version::{self, Version};

/// The project's team (apps/macos/Config/Base.xcconfig's
/// DEVELOPMENT_TEAM); `rlord app install` checks the same one.
pub const TEAM: &str = "PL2X8AJK8A";
/// The app's bundle id and signing identifier (the user's call 11).
pub const BUNDLE_ID: &str = "com.robot-lord.rlord.mac";
const APP: &str = "rlord.app";
/// The disk image's volume name, shown in Finder.
const VOLUME: &str = "rlord";

const USAGE: &str = "usage: cargo xtask app dmg [--notarize] [--out DIR]";

/// What the build is for, which decides what it may go without.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// A release that publishes: profile and notarization required.
    Publish,
    /// By hand with `--notarize`: the same, nothing published.
    Notarize,
    /// A dry run or a build by hand: no upload; a missing profile is a
    /// warning.
    Local,
}

impl Purpose {
    fn needs_profile(self) -> bool {
        self != Purpose::Local
    }

    fn notarizes(self) -> bool {
        self != Purpose::Local
    }
}

/// `app dmg [--notarize] [--out DIR]`.
pub fn dmg_task(root: &Path, args: &[String], invoked_from: &Path) -> Result<()> {
    let mut purpose = Purpose::Local;
    let mut out = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--notarize" => purpose = Purpose::Notarize,
            "--out" => out = Some(invoked_from.join(it.next().context("--out needs a folder")?)),
            other => return cmd::usage(format!("unknown option {other}\n{USAGE}")),
        }
    }
    let out = out.unwrap_or_else(|| root.join("target/app-dist"));
    std::fs::create_dir_all(&out)?;
    let ver = version::current()?;
    let dmg = build(root, &ver, &out.canonicalize()?, purpose, Sums::Write)?;
    println!(
        "built {}\n(rlord app install --from {} installs it)",
        dmg.display(),
        out.display()
    );
    Ok(())
}

/// `build-release mac-app DIST`: the `.dmg` of a stable release into
/// `dist`. Publishing when `RLORD_RELEASE=1` (the workflow's publishing
/// run) or when `cargo xtask release --local` says so.
pub fn release(dist: &Path, publish: bool) -> Result<()> {
    let ver = version::current()?;
    let purpose = release_purpose(&ver, publish)?;
    std::fs::create_dir_all(dist)?;
    let dist = dist.canonicalize()?;
    // The release's SHA256SUMS is written over all of `dist` afterwards.
    build(
        &crate::app::workspace_root(),
        &ver,
        &dist,
        purpose,
        Sums::Leave,
    )
    .map(|_| ())
}

/// A publishing release of a dev version is refused (dev builds don't
/// carry the app); a dry run builds it whatever the version, so a dry run
/// of a dev ref makes every file preflight lists (`workflow_assets`).
fn release_purpose(ver: &Version, publish: bool) -> Result<Purpose> {
    match (publish, ver.is_dev()) {
        (true, true) => {
            bail!("dev builds don't carry the Mac app (docs/working/mac-app.md, call 10)")
        }
        (true, false) => Ok(Purpose::Publish),
        (false, _) => Ok(Purpose::Local),
    }
}

/// Whether the build writes a SHA256SUMS beside the `.dmg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sums {
    /// One naming the `.dmg` alone, so `rlord app install --from DIR`
    /// takes it as it takes a release's. Written before notarizing, so a
    /// build that stops there leaves one for `cargo xtask notarize` to
    /// bring up to date once it staples.
    Write,
    /// None: a release's covers every file.
    Leave,
}

/// Build, sign, package, and (for `purpose`) notarize; the `.dmg`'s path.
fn build(root: &Path, ver: &Version, out: &Path, purpose: Purpose, sums: Sums) -> Result<PathBuf> {
    if !build::is_apple_silicon_mac() {
        bail!("the Mac app builds on an Apple Silicon Mac only");
    }
    let said = cmd::output(crate::app::xcode("xcodebuild").arg("-version"))?;
    crate::tools::check_xcode(&said)?;
    // Before the long build: everything this purpose can't go without.
    let creds = match purpose.notarizes() {
        true => Some(notarize::from_env()?.context(notarize::NO_CREDENTIALS)?),
        false => None,
    };
    let signer = build::signer("the Mac app", true)?;
    if purpose.needs_profile() && signer == Signer::AdHoc {
        bail!(
            "the Mac app can't be notarized or published signed ad-hoc: it needs the Developer ID"
        );
    }
    let profile = match &signer {
        Signer::Id { hash, name } => find_profile(hash, name, purpose)?,
        Signer::AdHoc => None,
    };

    crate::app::prepare_mac(root)?;
    let (marketing, build_number) = crate::app::apple_versions(&ver.to_string());
    let mac = crate::app_mac::mac_dir(root);
    let mut c = crate::app::xcode("xcodebuild");
    c.current_dir(&mac)
        .args(xcodebuild_args())
        .arg(format!("MARKETING_VERSION={marketing}"))
        .arg(format!("CURRENT_PROJECT_VERSION={build_number}"));
    run(&mut c).context("the Mac app's Release build failed")?;
    let built = mac.join("build/Build/Products/Release").join(APP);

    let stage = TempDir::new_in(&root.join("target"), "app-dist")?;
    let image = stage.path().join("image");
    std::fs::create_dir(&image)?;
    let app = image.join(APP);
    // ditto keeps the bundle as it is (links, modes).
    run(Command::new("ditto").arg(&built).arg(&app))?;
    sign_app(&app, &signer, profile.as_ref(), stage.path())?;
    check_app(&app, &signer)?;
    std::os::unix::fs::symlink("/Applications", image.join("Applications"))?;

    let dmg = out.join(ver.app_dmg());
    let _ = std::fs::remove_file(&dmg);
    run(Command::new("hdiutil")
        .args(["create", "-quiet", "-volname", VOLUME, "-srcfolder"])
        .arg(&image)
        .args(["-format", "UDZO", "-ov"])
        .arg(&dmg))
    .context("hdiutil couldn't make the disk image")?;
    if let Signer::Id { hash, .. } = &signer {
        run(Command::new("codesign")
            .args(["--force", "--sign", hash, "--timestamp"])
            .arg(&dmg))
        .context(build::SIGN_FAILED)?;
        run(Command::new("codesign")
            .args(["--verify", "--strict"])
            .arg(&dmg))?;
    }
    if sums == Sums::Write {
        std::fs::write(
            out.join("SHA256SUMS"),
            format!("{}  {}\n", build::sha256(&dmg)?, ver.app_dmg()),
        )?;
    }

    match creds {
        Some(creds) => notarize::notarize(&dmg, &creds)?,
        None => eprintln!(
            "note: {} is not notarized (a dry run or a local build); Gatekeeper refuses it on \
             another Mac until it is: cargo xtask notarize {}",
            ver.app_dmg(),
            dmg.display()
        ),
    }
    Ok(dmg)
}

/// The Release build, unsigned: the app is signed afterwards, by the
/// rules above (Xcode's automatic signing would want a development
/// profile).
fn xcodebuild_args() -> Vec<&'static str> {
    vec![
        "-project",
        "rlord.xcodeproj",
        "-scheme",
        "rlord",
        "-configuration",
        "Release",
        "-destination",
        "platform=macOS,arch=arm64",
        "-derivedDataPath",
        "build",
        "build",
        "CODE_SIGNING_ALLOWED=NO",
        "CODE_SIGN_IDENTITY=",
    ]
}

/// Sign the bundle inside out. With a profile: embedded, and the
/// entitlements it allows; without one, no entitlements.
fn sign_app(app: &Path, signer: &Signer, profile: Option<&Profile>, scratch: &Path) -> Result<()> {
    let contents = app.join("Contents");
    let mut nested = Vec::new();
    for dir in ["Frameworks", "PlugIns", "XPCServices", "Library/LoginItems"] {
        if let Ok(entries) = std::fs::read_dir(contents.join(dir)) {
            for e in entries {
                nested.push(e?.path());
            }
        }
    }
    nested.sort();
    for n in &nested {
        run(Command::new("codesign")
            .args(nested_sign_args(signer))
            .arg(n))
        .context(build::SIGN_FAILED)?;
    }
    let entitlements = match profile {
        Some(p) => {
            std::fs::copy(&p.path, contents.join("embedded.provisionprofile"))
                .context("embedding the provisioning profile")?;
            let file = scratch.join("rlord.entitlements");
            std::fs::write(&file, entitlements(TEAM, BUNDLE_ID))?;
            Some(file)
        }
        None => None,
    };
    let mut c = Command::new("codesign");
    c.args(app_sign_args(signer));
    if let Some(e) = &entitlements {
        c.arg("--entitlements").arg(e);
    }
    run(c.arg(app)).context(build::SIGN_FAILED)
}

/// A nested library or bundle: the same identity and runtime, no
/// entitlements of its own.
fn nested_sign_args(signer: &Signer) -> Vec<String> {
    let mut a = vec!["--force".to_string(), "--options".into(), "runtime".into()];
    match signer {
        Signer::Id { hash, .. } => a.extend(["--sign".into(), hash.clone(), "--timestamp".into()]),
        Signer::AdHoc => a.extend(["--sign".into(), "-".into()]),
    }
    a
}

/// The app: the hardened runtime, a secure timestamp, its bundle id as
/// the signing identifier.
fn app_sign_args(signer: &Signer) -> Vec<String> {
    let mut a = nested_sign_args(signer);
    a.extend(["--identifier".into(), BUNDLE_ID.into()]);
    a
}

/// The Developer ID app's entitlements: the app id and team that its
/// profile names, and the keychain access group remote mode's keys live
/// in (Config/rlord.entitlements resolved: Xcode adds the first two for
/// a development build). Nothing else: no hardened-runtime exception, no
/// sandbox, never `network.server`.
fn entitlements(team: &str, bundle: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>com.apple.application-identifier</key>
	<string>{team}.{bundle}</string>
	<key>com.apple.developer.team-identifier</key>
	<string>{team}</string>
	<key>keychain-access-groups</key>
	<array>
		<string>{team}.{bundle}</string>
	</array>
</dict>
</plist>
"#
    )
}

/// The designated requirement a Developer ID build of the app meets: an
/// Apple-issued Developer ID certificate of the project's team, and the
/// app's identifier. `rlord app install` checks the same
/// (`crates/rlord/src/app_install.rs`, `REQUIREMENT`; a test keeps them
/// equal).
pub fn requirement() -> String {
    format!(
        "anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and \
         certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate \
         leaf[subject.OU] = \"{TEAM}\" and identifier \"{BUNDLE_ID}\""
    )
}

/// The signed app as Gatekeeper and `rlord app install` will see it.
fn check_app(app: &Path, signer: &Signer) -> Result<()> {
    let mut c = Command::new("codesign");
    c.args(["--verify", "--deep", "--strict"]);
    if matches!(signer, Signer::Id { .. }) {
        c.arg(format!("-R={}", requirement()));
    }
    run(c.arg(app)).context("the signed app fails its own check")?;
    let out = Command::new("codesign")
        .args(["-d", "--verbose=2"])
        .arg(app)
        .output()?;
    let said = String::from_utf8_lossy(&out.stderr);
    if !has_runtime(&said) {
        bail!("the signed app has no hardened runtime:\n{said}");
    }
    Ok(())
}

/// `codesign -dv` says the hardened runtime is on (`flags=0x10000(runtime)`).
fn has_runtime(said: &str) -> bool {
    said.lines()
        .filter_map(|l| l.split_once("flags=").map(|(_, f)| f))
        .any(|f| f.contains("(runtime") || f.contains(",runtime"))
}

/// A provisioning profile, as far as the app's signing cares.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Profile {
    path: PathBuf,
    name: String,
    teams: Vec<String>,
    platforms: Vec<String>,
    /// Developer ID profiles provision every Mac.
    all_devices: bool,
    app_id: String,
    groups: Vec<String>,
    /// ISO 8601, UTC (`2027-12-11T02:55:32Z`).
    expires: String,
    /// The SHA-1 of each certificate it names (lowercase hex).
    certificates: Vec<String>,
}

/// Why `p` can't sign the app with `cert` (a Developer ID's SHA-1), or
/// None if it can.
fn unfit(p: &Profile, cert: &str, now: &str) -> Option<String> {
    let want_id = format!("{TEAM}.{BUNDLE_ID}");
    let covers = |pattern: &str| {
        pattern == want_id
            || pattern
                .strip_suffix('*')
                .is_some_and(|prefix| want_id.starts_with(prefix))
    };
    if !p.teams.iter().any(|t| t == TEAM) {
        return Some(format!("not the team {TEAM}"));
    }
    if !p.platforms.iter().any(|x| x == "OSX") {
        return Some("not a macOS profile".into());
    }
    if !p.all_devices {
        return Some("a development profile (it lists devices), not a Developer ID one".into());
    }
    if !covers(&p.app_id) {
        return Some(format!("its app id is {}, not {want_id}", p.app_id));
    }
    if !p.groups.iter().any(|g| covers(g)) {
        return Some(format!("it doesn't allow the keychain group {want_id}"));
    }
    if p.expires.as_str() <= now {
        return Some(format!("it expired {}", p.expires));
    }
    if !p.certificates.iter().any(|c| c.eq_ignore_ascii_case(cert)) {
        return Some("it doesn't name the signing certificate".into());
    }
    None
}

/// The profile to embed, for the identity `hash`.
fn find_profile(hash: &str, name: &str, purpose: Purpose) -> Result<Option<Profile>> {
    if !name.contains(&format!("({TEAM})")) {
        let why = format!("the signing identity ({name}) isn't the team {TEAM}'s");
        if purpose.needs_profile() {
            bail!(why);
        }
        eprintln!("warning: {why}: signing without the keychain group");
        return Ok(None);
    }
    let now = cmd::output(Command::new("date").args(["-u", "+%Y-%m-%dT%H:%M:%SZ"]))?;
    let named = std::env::var_os("RLORD_MAC_PROFILE").filter(|p| !p.is_empty());
    let candidates: Vec<PathBuf> = match &named {
        Some(p) => vec![PathBuf::from(p)],
        None => profile_dirs()
            .iter()
            .filter_map(|d| std::fs::read_dir(d).ok())
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "provisionprofile"))
            .collect(),
    };
    let mut why_not = Vec::new();
    for path in candidates {
        match read_profile(&path) {
            Ok(p) => match unfit(&p, hash, &now) {
                None => {
                    eprintln!("embedding the profile \"{}\" ({})", p.name, path.display());
                    return Ok(Some(p));
                }
                Some(why) => why_not.push(format!("{} (\"{}\"): {why}", path.display(), p.name)),
            },
            Err(e) => why_not.push(format!("{}: {e:#}", path.display())),
        }
    }
    let msg = format!(
        "no Developer ID provisioning profile for {TEAM}.{BUNDLE_ID} with the keychain group \
         and this certificate ({}). Make one in the developer portal (Profiles, Developer ID, \
         the app id, the Developer ID Application certificate), download it, and set \
         RLORD_MAC_PROFILE to its path.{}",
        if named.is_some() {
            "RLORD_MAC_PROFILE"
        } else {
            "searched Xcode's profiles"
        },
        if why_not.is_empty() {
            String::new()
        } else {
            format!("\n  {}", why_not.join("\n  "))
        }
    );
    if purpose.needs_profile() {
        bail!(msg);
    }
    eprintln!(
        "warning: {msg}\nsigning without the keychain group: this build's remote mode can't keep \
         keys (local mode works)"
    );
    Ok(None)
}

/// Where Xcode keeps downloaded profiles.
fn profile_dirs() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME") else {
        return Vec::new();
    };
    let home = PathBuf::from(home);
    vec![
        home.join("Library/Developer/Xcode/UserData/Provisioning Profiles"),
        home.join("Library/MobileDevice/Provisioning Profiles"),
    ]
}

/// A profile's fields: decoded with `security cms`, read with `plutil`.
fn read_profile(path: &Path) -> Result<Profile> {
    let scratch = TempDir::new_in(Path::new("target"), "profile")?;
    let plist = scratch.path().join("profile.plist");
    cmd::output(
        Command::new("security")
            .args(["cms", "-D", "-i"])
            .arg(path)
            .arg("-o")
            .arg(&plist),
    )
    .context("not a provisioning profile")?;
    let extract = |key: &str, fmt: &str| -> Option<String> {
        cmd::output(
            Command::new("plutil")
                .args(["-extract", key, fmt, "-o", "-"])
                .arg(&plist)
                .stderr(std::process::Stdio::null()),
        )
        .ok()
    };
    let strings = |key: &str| -> Vec<String> {
        extract(key, "json")
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default()
    };
    let entitlements: serde_json::Value = extract("Entitlements", "json")
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default();
    let count: usize = extract("DeveloperCertificates", "raw")
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    let mut certificates = Vec::new();
    for i in 0..count {
        let Some(b64) = extract(&format!("DeveloperCertificates.{i}"), "raw") else {
            continue;
        };
        use base64::Engine as _;
        let der = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .context("a certificate in the profile isn't base64")?;
        let file = scratch.path().join(format!("cert{i}.der"));
        std::fs::write(&file, der)?;
        let sum = cmd::output(Command::new("shasum").args(["-a", "1"]).arg(&file))?;
        certificates.push(sum.split_whitespace().next().unwrap_or("").to_lowercase());
    }
    Ok(Profile {
        path: path.to_path_buf(),
        name: extract("Name", "raw").unwrap_or_default(),
        teams: strings("TeamIdentifier"),
        platforms: strings("Platform"),
        all_devices: extract("ProvisionsAllDevices", "raw").as_deref() == Some("true"),
        app_id: entitlements["com.apple.application-identifier"]
            .as_str()
            .unwrap_or("")
            .to_string(),
        groups: entitlements["keychain-access-groups"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|g| g.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        expires: extract("ExpirationDate", "raw").unwrap_or_default(),
        certificates,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CERT: &str = "b3975ec4c306cd4aae9c5cff5739b5b258963a29";

    fn developer_id() -> Profile {
        Profile {
            path: PathBuf::from("/p/rlord.provisionprofile"),
            name: "rlord Mac Developer ID".into(),
            teams: vec![TEAM.into()],
            platforms: vec!["OSX".into()],
            all_devices: true,
            app_id: format!("{TEAM}.{BUNDLE_ID}"),
            groups: vec![format!("{TEAM}.{BUNDLE_ID}")],
            expires: "2031-01-01T00:00:00Z".into(),
            certificates: vec![CERT.to_uppercase()],
        }
    }

    const NOW: &str = "2026-12-22T12:00:00Z";

    #[test]
    fn a_developer_id_profile_for_the_app_fits() {
        assert_eq!(unfit(&developer_id(), CERT, NOW), None);
        // A wildcard that covers the app id and group also fits.
        let mut wild = developer_id();
        wild.app_id = format!("{TEAM}.*");
        wild.groups = vec![format!("{TEAM}.*")];
        assert_eq!(unfit(&wild, CERT, NOW), None);
    }

    #[test]
    fn every_other_profile_says_why_not() {
        let check = |f: &dyn Fn(&mut Profile), words: &str| {
            let mut p = developer_id();
            f(&mut p);
            let why = unfit(&p, CERT, NOW).expect(words);
            assert!(why.contains(words), "{why} / {words}");
        };
        check(&|p| p.teams = vec!["OTHER".into()], "team");
        check(&|p| p.platforms = vec!["iOS".into()], "macOS");
        // The team's Mac development profile (it lists devices).
        check(&|p| p.all_devices = false, "development profile");
        check(
            &|p| p.app_id = format!("{TEAM}.com.robot-lord.rlord"),
            "app id",
        );
        check(&|p| p.groups = vec![], "keychain group");
        check(&|p| p.expires = "2026-01-01T00:00:00Z".into(), "expired");
        check(&|p| p.certificates = vec!["00".into()], "certificate");
    }

    #[test]
    fn the_entitlements_are_the_group_and_its_app_id_only() {
        let e = entitlements(TEAM, BUNDLE_ID);
        assert!(e.contains(
            "<key>com.apple.application-identifier</key>\n\t<string>PL2X8AJK8A.com.robot-lord.rlord.mac</string>"
        ));
        assert!(e.contains(
            "<key>keychain-access-groups</key>\n\t<array>\n\t\t<string>PL2X8AJK8A.com.robot-lord.rlord.mac</string>"
        ));
        assert_eq!(e.matches("<key>").count(), 3);
        for never in ["network.server", "get-task-allow", "cs.allow", "cs.disable"] {
            assert!(!e.contains(never), "{never}");
        }
        // The project's own entitlements are the group alone: the release
        // build resolves the same one.
        let project = include_str!("../../apps/macos/Config/rlord.entitlements");
        assert_eq!(project.matches("<key>").count(), 1);
        assert!(project.contains("<key>keychain-access-groups</key>"));
        assert!(
            project.contains("<string>$(AppIdentifierPrefix)$(PRODUCT_BUNDLE_IDENTIFIER)</string>")
        );
    }

    #[test]
    fn team_and_bundle_match_the_project() {
        let base = include_str!("../../apps/macos/Config/Base.xcconfig");
        assert!(base.contains(&format!("\nDEVELOPMENT_TEAM = {TEAM}\n")));
        assert!(base.contains(&format!("\nPRODUCT_BUNDLE_IDENTIFIER = {BUNDLE_ID}\n")));
    }

    #[test]
    fn signs_with_the_hardened_runtime_and_a_timestamp() {
        let id = Signer::Id {
            hash: CERT.into(),
            name: "Developer ID Application: B A (PL2X8AJK8A)".into(),
        };
        assert_eq!(
            app_sign_args(&id),
            [
                "--force",
                "--options",
                "runtime",
                "--sign",
                CERT,
                "--timestamp",
                "--identifier",
                BUNDLE_ID
            ]
        );
        assert_eq!(
            nested_sign_args(&Signer::AdHoc),
            ["--force", "--options", "runtime", "--sign", "-"]
        );
        let a = xcodebuild_args();
        assert!(a.windows(2).any(|w| w == ["-configuration", "Release"]));
        assert!(a.contains(&"CODE_SIGNING_ALLOWED=NO"));
    }

    #[test]
    fn reads_the_runtime_flag() {
        assert!(has_runtime(
            "Identifier=com.robot-lord.rlord.mac\nCodeDirectory v=20500 size=1 flags=0x10000(runtime) hashes=1+7"
        ));
        assert!(has_runtime("CodeDirectory flags=0x10002(adhoc,runtime)"));
        assert!(!has_runtime(
            "CodeDirectory v=20400 flags=0x2(adhoc) hashes=1"
        ));
    }

    #[test]
    fn the_requirement_names_the_team_and_the_app() {
        let r = requirement();
        assert!(r.starts_with("anchor apple generic and "));
        assert!(r.contains("leaf[subject.OU] = \"PL2X8AJK8A\""));
        assert!(r.ends_with("identifier \"com.robot-lord.rlord.mac\""));
        // The Developer ID markers: the intermediate and the leaf.
        assert!(r.contains("1.2.840.113635.100.6.2.6"));
        assert!(r.contains("1.2.840.113635.100.6.1.13"));
    }

    #[test]
    fn rlord_app_install_checks_the_same_signature_and_image() {
        let src = include_str!("../../crates/rlord/src/app_install.rs");
        assert!(src.contains(&format!(
            "pub const REQUIREMENT: &str = {:?};",
            requirement()
        )));
        assert!(src.contains(&format!("pub const BUNDLE_ID: &str = {BUNDLE_ID:?};")));
        assert!(src.contains("format!(\"rlord-app-v{version}-aarch64-apple-darwin.dmg\")"));
        assert_eq!(
            Version::parse("1.40.0").unwrap().app_dmg(),
            "rlord-app-v1.40.0-aarch64-apple-darwin.dmg"
        );
    }

    #[test]
    fn purposes() {
        assert!(Purpose::Publish.needs_profile() && Purpose::Publish.notarizes());
        assert!(Purpose::Notarize.needs_profile() && Purpose::Notarize.notarizes());
        assert!(!Purpose::Local.needs_profile() && !Purpose::Local.notarizes());
    }

    #[test]
    fn a_dry_run_builds_the_app_for_any_version() {
        let stable = Version::parse("1.40.0").unwrap();
        let dev = Version::parse("1.40.0-dev.2").unwrap();
        assert_eq!(release_purpose(&stable, true).unwrap(), Purpose::Publish);
        assert_eq!(release_purpose(&stable, false).unwrap(), Purpose::Local);
        assert_eq!(release_purpose(&dev, false).unwrap(), Purpose::Local);
        assert!(release_purpose(&dev, true).is_err());
        // So a dev ref's dry run makes the .dmg preflight expects.
        assert!(dev.workflow_assets().contains(&dev.app_dmg()));
    }
}
