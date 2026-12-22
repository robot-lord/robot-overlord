//! `rlord app install`: the Mac app (`rlord.app`, apps/macos) for this
//! rlord's version, beside the Homebrew cask (`brew install --cask
//! robot-lord/tap/rlord-app`) for a Mac where rlord came another way.
//!
//! A download runs the compiled-in `app-install.sh` (curl or gh, as
//! `rlord update` does: this binary links no network client), which also
//! checks the image's build provenance when `gh` is there. Then, here: the
//! image against the release's SHA256SUMS and its own signature
//! (`IMAGE_REQUIREMENT`), mounted read-only; the app in it a real folder
//! (not a link out of the image), its code signature against
//! `REQUIREMENT` (an Apple-issued Developer ID certificate of the
//! project's team, and the app's identifier), its bundle id and version;
//! then copied next to its final place, the copy checked the same way
//! again (what is checked is what goes in), and swapped in with a rename. No hash is compiled into rlord for the app
//! (as there is for the web plugin): the app is built and notarized
//! apart from rlord (docs/working/mac-app.md, open question 8).
//!
//! Stable releases carry the app; a dev build of rlord installs one only
//! from a folder (`--from`, e.g. `cargo xtask app dmg`'s). `rlord update`
//! runs `rlord app install --if-installed` after installing a new rlord.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

use rlord_core::plugin;

/// The download glue, compiled in so installing needs no checkout.
const APP_INSTALL_SH: &str = include_str!("../app-install.sh");

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The app's bundle id and signing identifier.
pub const BUNDLE_ID: &str = "com.robot-lord.rlord.mac";

/// The code signature the app must meet: a Developer ID of the project's
/// team (PL2X8AJK8A), and the app's identifier. The same as the release
/// build checks (`xtask/src/app_dist.rs`, `requirement`; a test there
/// keeps them equal).
pub const REQUIREMENT: &str = "anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"PL2X8AJK8A\" and identifier \"com.robot-lord.rlord.mac\"";

/// The disk image's own signature: the team's Developer ID (the image
/// has no identifier of its own worth pinning). `REQUIREMENT` begins with
/// it.
pub const IMAGE_REQUIREMENT: &str = "anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"PL2X8AJK8A\"";

const APP: &str = "rlord.app";

/// Where Homebrew keeps the cask's record: an app it installed is
/// updated with `brew upgrade --cask rlord-app`, never by this.
const CASKROOMS: [&str; 2] = [
    "/opt/homebrew/Caskroom/rlord-app",
    "/usr/local/Caskroom/rlord-app",
];

/// The release's image for a version (`version.rs`'s `app_dmg` in xtask).
pub fn dmg_name(version: &str) -> String {
    format!("rlord-app-v{version}-aarch64-apple-darwin.dmg")
}

/// The versions the app's Info.plist carries for an rlord version:
/// `CFBundleShortVersionString` is numbers only, the build number carries
/// a dev build's `N` (xtask's `apple_versions`).
pub fn apple_versions(version: &str) -> (String, String) {
    match version.split_once("-dev.") {
        Some((base, n)) => (base.to_string(), n.to_string()),
        None => (version.to_string(), "1".to_string()),
    }
}

pub struct Install {
    pub yes: bool,
    pub if_installed: bool,
    pub from: Option<PathBuf>,
    /// The folder to install into (default: where it is, else /Applications).
    pub dir: Option<PathBuf>,
}

/// `rlord app install`.
pub fn install(opts: &Install) -> Result<()> {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        if opts.if_installed {
            return Ok(());
        }
        bail!("the Mac app is for Apple Silicon Macs (macOS 15 or newer)");
    }
    let dev = VERSION.contains('-');
    if dev && opts.from.is_none() {
        if opts.if_installed {
            // (update.sh, onto a dev build: they don't carry the app.)
            return Ok(());
        }
        bail!(
            "rlord {VERSION} is a dev build, and dev builds don't carry the Mac app: build it \
             from a checkout (`cargo xtask app mac`, or `cargo xtask app dmg` and `rlord app \
             install --from target/app-dist`), or install it from a stable release"
        );
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let found = installed_in(home.as_deref());
    if opts.if_installed && found.is_none() && opts.dir.is_none() {
        // Never installed: nothing to do, and nothing said.
        return Ok(());
    }
    if let Some(cask) = CASKROOMS.iter().find(|c| Path::new(c).exists()) {
        let why = format!(
            "rlord.app came from Homebrew ({cask}): update it with `brew upgrade --cask rlord-app`"
        );
        if opts.if_installed {
            println!("{why}");
            return Ok(());
        }
        bail!(why);
    }
    let dir = match (&opts.dir, &found) {
        (Some(d), _) => d.clone(),
        (None, Some(app)) => app.parent().context("the app's folder")?.to_path_buf(),
        (None, None) => PathBuf::from("/Applications"),
    };
    let dest = dir.join(APP);
    if opts.if_installed && !dest.exists() {
        return Ok(());
    }
    let want = apple_versions(VERSION);
    if dest.exists() {
        let info = bundle_info(&dest)?;
        if info.id != BUNDLE_ID {
            bail!(
                "{} isn't rlord's Mac app (its bundle id is {:?}): not replaced",
                dest.display(),
                info.id
            );
        }
        if (info.short.as_str(), info.build.as_str()) == (want.0.as_str(), want.1.as_str())
            && verify_signature(&dest).is_ok()
        {
            if !opts.if_installed {
                println!(
                    "rlord app: {} is already the one for rlord {VERSION}",
                    dest.display()
                );
            }
            return Ok(());
        }
    }
    let dmg = dmg_name(VERSION);
    if !opts.yes && !opts.if_installed && !confirm(&dmg, &dest, opts.from.as_deref())? {
        println!("not installed");
        return Ok(());
    }
    let work = Work::new()?;
    match &opts.from {
        Some(src) => {
            for f in [dmg.as_str(), "SHA256SUMS"] {
                std::fs::copy(src.join(f), work.0.join(f))
                    .with_context(|| format!("copying {} from {}", f, src.display()))?;
            }
        }
        None => {
            println!("downloading {dmg} (release v{VERSION})…");
            let st = Command::new("bash")
                .arg("-c")
                .arg(APP_INSTALL_SH)
                .arg("rlord-app-install")
                .arg(VERSION)
                .arg(&work.0)
                .status()
                .context("running bash")?;
            if !st.success() {
                bail!("downloading the Mac app failed");
            }
        }
    }
    crate::web_install::check_sums(&work.0, &dmg)?;
    let image = work.0.join(&dmg);
    verify(&image, IMAGE_REQUIREMENT).with_context(|| format!("{dmg}: not installed"))?;
    let mount = work.0.join("image");
    std::fs::create_dir(&mount)?;
    let attached = Attached::new(&image, &mount)?;
    let check = |app: &Path| -> Result<()> {
        check_app(app, &want).with_context(|| format!("{dmg}'s app: not installed"))
    };
    let app = attached.0.join(APP);
    check(&app)?;
    copy_into_place(&app, &dir, &check)?;
    drop(attached);
    println!("rlord app: installed {}", dest.display());
    if running(&dest) {
        println!("rlord.app is running the older version: quit it (Cmd-Q) and open it again");
    } else if !opts.if_installed {
        println!("open it from {} (or Spotlight: rlord)", dir.display());
    }
    Ok(())
}

/// An installed app, if any: /Applications, then ~/Applications.
fn installed_in(home: Option<&Path>) -> Option<PathBuf> {
    let mut dirs = vec![PathBuf::from("/Applications")];
    if let Some(h) = home {
        dirs.push(h.join("Applications"));
    }
    dirs.into_iter().map(|d| d.join(APP)).find(|a| a.exists())
}

/// Say what installing does and ask. Without a terminal: an error naming
/// `--yes`.
fn confirm(dmg: &str, dest: &Path, from: Option<&Path>) -> Result<bool> {
    if !std::io::stdin().is_terminal() {
        bail!("installing the Mac app needs a yes: run `rlord app install --yes`");
    }
    let source = match from {
        Some(d) => format!("copies {dmg} from {}", d.display()),
        None => format!(
            "downloads {dmg} from the GitHub release v{VERSION} \
             (github.com/robot-lord/robot-overlord)"
        ),
    };
    let replaces = if dest.exists() { " (replacing it)" } else { "" };
    println!(
        "rlord's Mac app shows this Mac's rlord, or a paired computer's, in a window of its own.\n\
         Installing it {source}, checks it against the release's SHA256SUMS and the app's\n\
         Developer ID signature, and puts it at {}{replaces}.",
        dest.display()
    );
    print!("Install it? [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

/// Everything an app to install must be: a real bundle folder (a link
/// would let what is checked differ from what is copied), signed as
/// `REQUIREMENT`, and rlord's app at the `want`ed versions.
fn check_app(app: &Path, want: &(String, String)) -> Result<()> {
    bundle_dir(app)?;
    verify_signature(app)?;
    let info = bundle_info(app)?;
    if info.id != BUNDLE_ID || (&info.short, &info.build) != (&want.0, &want.1) {
        bail!(
            "it is {} {} ({}), not rlord {VERSION}'s app",
            info.id,
            info.short,
            info.build
        );
    }
    Ok(())
}

/// The path is a folder itself, not a link to one.
fn bundle_dir(app: &Path) -> Result<()> {
    let meta =
        std::fs::symlink_metadata(app).with_context(|| format!("there is no {}", app.display()))?;
    if !meta.file_type().is_dir() {
        bail!("{} isn't an app folder (a link or a file)", app.display());
    }
    Ok(())
}

/// The app's code signature: valid, sealed, and `REQUIREMENT`.
fn verify_signature(app: &Path) -> Result<()> {
    verify(app, REQUIREMENT)
}

/// `codesign --verify --deep --strict` against `requirement`.
fn verify(path: &Path, requirement: &str) -> Result<()> {
    let out = Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(format!("-R={requirement}"))
        .arg(path)
        .output()
        .context("running codesign")?;
    if !out.status.success() {
        bail!(
            "its code signature isn't rlord's Developer ID: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// What an app bundle's Info.plist says it is.
struct BundleInfo {
    id: String,
    short: String,
    build: String,
}

fn bundle_info(app: &Path) -> Result<BundleInfo> {
    let plist = app.join("Contents/Info.plist");
    let key = |k: &str| -> Result<String> {
        let out = Command::new("plutil")
            .args(["-extract", k, "raw", "-o", "-"])
            .arg(&plist)
            .output()
            .context("running plutil")?;
        Ok(if out.status.success() {
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        } else {
            String::new()
        })
    };
    Ok(BundleInfo {
        id: key("CFBundleIdentifier")?,
        short: key("CFBundleShortVersionString")?,
        build: key("CFBundleVersion")?,
    })
}

/// Copy `app` into `dir` beside the old one, `check` the copy (the bytes
/// that will run, not the ones read before), then swap with renames, so
/// `dir/rlord.app` is always a whole app.
fn copy_into_place(app: &Path, dir: &Path, check: &dyn Fn(&Path) -> Result<()>) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tag = plugin::random_hex(4)?;
    let new = dir.join(format!(".rlord.app.new-{tag}"));
    let old = dir.join(format!(".rlord.app.old-{tag}"));
    let st = Command::new("ditto")
        .arg(app)
        .arg(&new)
        .status()
        .context("running ditto")?;
    if !st.success() {
        let _ = std::fs::remove_dir_all(&new);
        bail!(
            "copying the app into {} failed (is it writable? `--dir ~/Applications` installs \
             for you alone)",
            dir.display()
        );
    }
    if let Err(e) = check(&new) {
        let _ = std::fs::remove_dir_all(&new);
        return Err(e);
    }
    let dest = dir.join(APP);
    let had = dest.exists();
    if had {
        std::fs::rename(&dest, &old).with_context(|| format!("moving {} aside", dest.display()))?;
    }
    if let Err(e) = std::fs::rename(&new, &dest) {
        if had {
            let _ = std::fs::rename(&old, &dest);
        }
        let _ = std::fs::remove_dir_all(&new);
        return Err(e).with_context(|| format!("installing {}", dest.display()));
    }
    if had {
        let _ = std::fs::remove_dir_all(&old);
    }
    Ok(())
}

/// Whether the app at `dest` is running (its executable, by path).
fn running(dest: &Path) -> bool {
    let exe = dest.join("Contents/MacOS/rlord");
    Command::new("pgrep")
        .arg("-f")
        .arg(format!("^{}", exe.display()))
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A scratch folder for the download, removed when done.
struct Work(PathBuf);

impl Work {
    fn new() -> Result<Work> {
        let p = std::env::temp_dir().join(format!("rlord-app-install-{}", plugin::random_hex(6)?));
        rlord_core::private::dir(&p)?;
        Ok(Work(p))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A disk image mounted read-only (not shown in Finder), detached when done.
struct Attached(PathBuf);

impl Attached {
    fn new(dmg: &Path, at: &Path) -> Result<Attached> {
        let out = Command::new("hdiutil")
            .args([
                "attach",
                "-nobrowse",
                "-readonly",
                "-noautoopen",
                "-mountpoint",
            ])
            .arg(at)
            .arg(dmg)
            .output()
            .context("running hdiutil")?;
        if !out.status.success() {
            bail!(
                "mounting {} failed: {}",
                dmg.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(Attached(at.to_path_buf()))
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        let _ = Command::new("hdiutil")
            .args(["detach", "-quiet", "-force"])
            .arg(&self.0)
            .output();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_release_image() {
        assert_eq!(
            dmg_name("1.40.0"),
            "rlord-app-v1.40.0-aarch64-apple-darwin.dmg"
        );
        assert!(APP_INSTALL_SH.contains("asset=\"rlord-app-$tag-aarch64-apple-darwin.dmg\""));
    }

    #[test]
    fn versions_as_the_app_carries_them() {
        assert_eq!(apple_versions("1.40.0"), ("1.40.0".into(), "1".into()));
        assert_eq!(
            apple_versions("1.40.0-dev.3"),
            ("1.40.0".into(), "3".into())
        );
    }

    #[test]
    fn the_requirement_is_the_teams_developer_id_and_the_app() {
        assert!(REQUIREMENT.starts_with("anchor apple generic and "));
        assert!(REQUIREMENT.contains("leaf[subject.OU] = \"PL2X8AJK8A\""));
        assert!(REQUIREMENT.ends_with(&format!("identifier \"{BUNDLE_ID}\"")));
        assert!(REQUIREMENT.starts_with(&format!("{IMAGE_REQUIREMENT} and identifier ")));
    }

    #[test]
    fn refuses_a_linked_bundle() {
        let t = tempfile::tempdir().unwrap();
        let real = t.path().join("elsewhere/rlord.app");
        std::fs::create_dir_all(&real).unwrap();
        let mount = t.path().join("image");
        std::fs::create_dir(&mount).unwrap();
        let link = mount.join("rlord.app");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(bundle_dir(&real).is_ok());
        let err = bundle_dir(&link).unwrap_err().to_string();
        assert!(err.contains("isn't an app folder"), "{err}");
        // And so check_app, before any codesign.
        let want = ("1.0.0".to_string(), "1".to_string());
        assert!(check_app(&link, &want).is_err());
        let file = mount.join("file.app");
        std::fs::write(&file, "").unwrap();
        assert!(bundle_dir(&file).is_err());
        assert!(bundle_dir(&mount.join("missing.app")).is_err());
    }

    #[test]
    fn checks_the_copy_before_it_goes_in() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src/rlord.app");
        std::fs::create_dir_all(src.join("Contents")).unwrap();
        std::fs::write(src.join("Contents/new"), "new").unwrap();
        let dir = t.path().join("Applications");
        std::fs::create_dir_all(dir.join("rlord.app/Contents")).unwrap();
        std::fs::write(dir.join("rlord.app/Contents/old"), "old").unwrap();
        if !cfg!(target_os = "macos") {
            return;
        }
        let seen = std::cell::RefCell::new(Vec::new());
        let refuse = |p: &Path| -> Result<()> {
            seen.borrow_mut().push(p.to_path_buf());
            // The copy, whole, beside the old app.
            assert!(p.join("Contents/new").exists());
            bail!("not the app")
        };
        let err = copy_into_place(&src, &dir, &refuse).unwrap_err();
        assert_eq!(err.to_string(), "not the app");
        let seen = seen.into_inner();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].parent(), Some(dir.as_path()));
        assert!(seen[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".rlord.app.new-"));
        // The old app untouched, the copy gone.
        assert!(dir.join("rlord.app/Contents/old").exists());
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["rlord.app"]);
    }

    #[test]
    fn finds_an_installed_app_in_the_home_folder() {
        let home = tempfile::tempdir().unwrap();
        // (/Applications/rlord.app may exist on the machine running this.)
        if Path::new("/Applications/rlord.app").exists() {
            return;
        }
        assert_eq!(installed_in(Some(home.path())), None);
        std::fs::create_dir_all(home.path().join("Applications/rlord.app")).unwrap();
        assert_eq!(
            installed_in(Some(home.path())),
            Some(home.path().join("Applications/rlord.app"))
        );
    }

    #[test]
    fn swaps_a_whole_app_into_place() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src/rlord.app");
        std::fs::create_dir_all(src.join("Contents")).unwrap();
        std::fs::write(src.join("Contents/new"), "new").unwrap();
        let dir = t.path().join("Applications");
        std::fs::create_dir_all(dir.join("rlord.app/Contents")).unwrap();
        std::fs::write(dir.join("rlord.app/Contents/old"), "old").unwrap();
        if cfg!(target_os = "macos") {
            copy_into_place(&src, &dir, &|_| Ok(())).unwrap();
            assert!(dir.join("rlord.app/Contents/new").exists());
            assert!(!dir.join("rlord.app/Contents/old").exists());
            // Nothing left beside it.
            let names: Vec<String> = std::fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(names, ["rlord.app"]);
        }
    }
}
