//! `cargo xtask check-deps`: keep network code out of the `rlord` binary,
//! content crypto out of the relay, and IO out of the crypto core.
//!
//! The web UI is an opt-in plugin (`rlord-web`, `crates/web`), so a user who
//! never opts in has nothing that can send a session over the network
//! (docs/working/web-ui-remote.md, "Crate layout and keeping the main binary
//! clean"). This fails when `rlord`'s dependency tree (normal and build,
//! every target) names an HTTP, websocket, TLS or network-client crate, or
//! the plugin itself, or when the four main crates' sources use a TCP or UDP
//! socket type. Run by CI's `check` job and by `build-release`.
//!
//! tokio's `net` feature is on in `rlord` for Unix sockets and compiles
//! tokio's TCP types too (tokio has no Unix-only feature): they stay unused,
//! which the source check enforces.
//!
//! The remote-access crates (docs/working/web-ui-remote.md, "Slice 3 plan",
//! `check-deps`) add three tree checks and two source checks:
//!
//! 1. `rlord` also names none of the end-to-end, relay and crypto crates
//!    (`qrcode` is allowed: it draws a string).
//! 2. `rlord-relay` holds no content crypto (the Noise, ML-KEM, X25519
//!    and ChaCha20-Poly1305 crates and their parts) and no rlord package
//!    but its own and `relay-proto`: it routes ciphertext and never needs
//!    to read it.
//! 3. `rlord_e2e` is sans-IO: no async runtime, sockets or TLS. It has no
//!    P-256 either: the approval and bound keys' bytes are built there,
//!    signed and checked by their callers (docs/working/pairing-approval.md).
//! 4. The web plugin's one listener stays the loopback one in `main.rs`:
//!    no other file under `crates/web/src/` names `TcpListener`.
//! 5. `crates/relay` is the only crate that may bind a non-loopback
//!    address.
//!
//! The phone app (docs/working/web-ui-remote.md, "Slice 4 plan") adds:
//!
//! 6. `rlord` names neither the device engine (`crates/e2e-client`), the
//!    app's FFI library nor UniFFI.
//! 7. The engine's own tree names no part of rlord and not the relay (it
//!    is the device's side only; the phone app links it).
//! 8. The app's own sources (`apps/`) name no network API: the engine's
//!    relay link is the app's only network path. Observing the network
//!    (`NWPathMonitor`, `ConnectivityManager`) is allowed.
//!
//! Every TLS link (relay, host, device) is TLS 1.3 only (docs/architecture.md,
//! "Remote access"), which adds:
//!
//! 9. No package that opens or serves one compiles rustls's TLS 1.2 (its
//!    `tls12` feature), so neither our configs nor one a websocket or HTTP
//!    crate builds by default can negotiate it.
//!
//! The Mac app's local mode loads the plugin's page from loopback
//! (docs/working/mac-app.md, "Rules to change"). Check 8 doesn't see a web
//! view's load, so:
//!
//! 10. A URL to load is named in one place. No source under `apps/` (test
//!     folders, `*Tests`, and SwiftPM's `Package.swift` manifests aside)
//!     names `http://`, `https://`, `ws://`, `wss://`, `127.0.0.1`,
//!     `localhost` or `::1`, except `apps/macos/rlord/LocalPage.swift`. In
//!     that file every `http://` and `ws://` names `127.0.0.1` or `[::1]`
//!     as its whole host (a port at most; no user info, no longer name),
//!     and `https://`, `wss://` and `localhost` don't appear.
//! 11. App Transport Security: the phone app's Info.plist has none; the Mac
//!     app's has exactly one key under it, `NSAllowsLocalNetworking` (true).
//! 12. The local page stays out of the phone app: `LocalPage.swift` exists
//!     only in `apps/macos/rlord/`, the phone app's project names neither it
//!     nor the Mac app's folder, and the Mac app's entitlements name no
//!     `com.apple.security.network.server`.
//!
//! The dependency trees are read twice, with each package's default
//! features and with all of them (`--all-features`), so a feature can't
//! bring in what the defaults keep out.

use std::path::Path;

use anyhow::{bail, Result};

use crate::cmd::{self, cargo};
use crate::version;

/// Crates `rlord` must never depend on.
pub const DENIED: &[&str] = &[
    "axum",
    "hyper",
    "h2",
    "http",
    "tungstenite",
    "tokio-tungstenite",
    "rustls",
    "native-tls",
    "reqwest",
    "ureq",
    "curl",
    "robot-overlord-web",
    // Remote access: the plugin and the relay hold it, never rlord.
    "robot-overlord-e2e",
    "robot-overlord-e2e-wasm",
    "robot-overlord-relay",
    "robot-overlord-relay-proto",
    "robot-overlord-e2e-device",
    "robot-overlord-e2e-client",
    "robot-overlord-e2e-ffi",
    "uniffi",
    "snow",
    "libcrux-ml-kem",
    "chacha20poly1305",
    "curve25519-dalek",
    "p256",
    "ecdsa",
    "ring",
    "aws-lc-rs",
    "tokio-rustls",
    "webpki-roots",
    // Not `wasm-bindgen`: `ulid` (through `web-time`) depends on it for
    // wasm32 targets only, which rlord is never built for. The WASM
    // crypto build is denied by name above.
];

/// The phone apps' sources, and the network APIs they must never name
/// (the engine's relay link is the app's one network path). Generated and
/// build folders aren't sources.
const APPS: &str = "apps";
const APP_SOURCE_EXTENSIONS: &[&str] = &["swift", "kt", "kts", "java", "m", "mm", "c", "h"];
const APP_SKIP_DIRS: &[&str] = &[
    "Generated",
    "Frameworks",
    "build",
    ".build",
    ".gradle",
    "xcuserdata",
];
const APP_DENIED: &[&str] = &[
    "URLSession",
    "NSURLConnection",
    "NWConnection",
    "NWListener",
    "NWBrowser",
    "CFNetwork",
    "CFSocket",
    "CFStream",
    "socket(",
    "java.net",
    "javax.net",
    "okhttp",
    "HttpURLConnection",
    "SocketChannel",
];

/// The one app source that may name a URL to load (check 10), and what it
/// may name: loopback over `http` and `ws`.
const LOCAL_PAGE: &str = "macos/rlord/LocalPage.swift";
const URL_LITERALS: &[&str] = &[
    "http://",
    "https://",
    "ws://",
    "wss://",
    "127.0.0.1",
    "localhost",
    "::1",
];
const LOOPBACK_HOSTS: &[&str] = &["127.0.0.1", "[::1]"];
/// App Transport Security keys that would widen what the Mac app loads.
const ATS_WIDE: &[&str] = &[
    "NSAllowsArbitraryLoads",
    "NSAllowsArbitraryLoadsInWebContent",
    "NSAllowsArbitraryLoadsForMedia",
    "NSExceptionDomains",
];

/// The relay's package, and what it must never depend on: content crypto
/// (it only forwards ciphertext) and rlord itself.
const RELAY: &str = "robot-overlord-relay";
pub const RELAY_DENIED: &[&str] = &[
    "robot-overlord-e2e",
    "snow",
    "libcrux-ml-kem",
    "libcrux-sha3",
    "libcrux-intrinsics",
    "libcrux-platform",
    "libcrux-secrets",
    "libcrux-traits",
    "ml-kem",
    "chacha20poly1305",
    "chacha20",
    "poly1305",
    "curve25519-dalek",
    "x25519-dalek",
    "robot-overlord",
    "robot-overlord-core",
    "robot-overlord-daemon",
    "robot-overlord-tui",
    "robot-overlord-web",
    "robot-overlord-e2e-client",
    "robot-overlord-e2e-device",
    "robot-overlord-e2e-ffi",
    "robot-overlord-e2e-wasm",
];

/// The crypto core's package, and what keeps it sans-IO and free of
/// P-256 (it builds the approval and bound keys' bytes only).
const E2E: &str = "robot-overlord-e2e";
pub const E2E_DENIED: &[&str] = &[
    "tokio",
    "mio",
    "axum",
    "hyper",
    "tungstenite",
    "rustls",
    "socket2",
    "p256",
];

/// The device engine's package, and what it must never depend on: rlord
/// itself and the relay.
const CLIENT: &str = "robot-overlord-e2e-client";
pub const CLIENT_DENIED: &[&str] = &[
    "robot-overlord-core",
    "robot-overlord-daemon",
    "robot-overlord-relay",
    "robot-overlord-web",
];

/// The packages that open or serve rlord's TLS links: the relay, the host
/// plugin, the device engine, the phone app's FFI library and the test
/// device. None may compile rustls's TLS 1.2.
const TLS_PACKAGES: &[&str] = &[
    "robot-overlord-relay",
    "robot-overlord-web",
    "robot-overlord-e2e-client",
    "robot-overlord-e2e-ffi",
    "robot-overlord-e2e-device",
];

/// The one file of the web plugin that may name a TCP listener.
const WEB_SRC: &str = "crates/web/src";
const WEB_LISTENER: &str = "main.rs";

/// Spellings of a bind to every interface. Only `crates/relay` may have
/// one (its configured `listen`).
const ANY_ADDRESS: &[&str] = &[
    "0.0.0.0",
    "Ipv4Addr::UNSPECIFIED",
    "Ipv6Addr::UNSPECIFIED",
    "\"[::]",
];
/// The crates (sources and tests) held to loopback binds.
const LOOPBACK_CRATES: &[&str] = &[
    "crates/core",
    "crates/daemon",
    "crates/tui",
    "crates/rlord",
    "crates/web",
    "crates/e2e",
    "crates/e2e-wasm",
    "crates/e2e-client",
    "crates/e2e-device",
    "crates/relay-proto",
];

/// Socket types the main crates' sources must not name.
const DENIED_TYPES: &[&str] = &["TcpListener", "TcpStream", "UdpSocket"];

/// Files allowed a socket type, and why. Keep this list short: each entry
/// is network code in the binary of a user who never opted in.
const ALLOWED_FILES: &[(&str, &str)] = &[(
    "crates/core/src/agents/opencode_service.rs",
    "the OpenCode adapter's client for OpenCode's own background server, \
     at the local address OpenCode's service.json names (predates the web UI)",
)];

/// The crates whose sources make up `rlord`.
const MAIN_CRATES: &[&str] = &["crates/core", "crates/daemon", "crates/tui", "crates/rlord"];

pub fn main(args: &[String]) -> Result<()> {
    if !args.is_empty() {
        return cmd::usage("usage: cargo xtask check-deps");
    }
    check()
}

/// Every check; an error lists everything found.
pub fn check() -> Result<()> {
    let mut found: Vec<String> = denied_in_tree(&tree(version::PACKAGE)?, DENIED)
        .into_iter()
        .map(|c| format!("rlord depends on {c}"))
        .collect();
    for dir in MAIN_CRATES {
        found.extend(denied_in_sources(&Path::new(dir).join("src"))?);
    }
    if !found.is_empty() {
        bail!(
            "network code in the rlord binary (it belongs in the rlord-web plugin):\n  {}",
            found.join("\n  ")
        );
    }
    let relay = denied_in_tree(&tree(RELAY)?, RELAY_DENIED);
    if !relay.is_empty() {
        bail!(
            "rlord-relay depends on {} (the relay forwards ciphertext and links no \
             content crypto and no part of rlord)",
            relay.join(", ")
        );
    }
    let e2e = denied_in_tree(&tree(E2E)?, E2E_DENIED);
    if !e2e.is_empty() {
        bail!(
            "rlord_e2e depends on {} (the crypto core is sans-IO and has no P-256)",
            e2e.join(", ")
        );
    }
    let client = denied_in_tree(&tree(CLIENT)?, CLIENT_DENIED);
    if !client.is_empty() {
        bail!(
            "the device engine (rlord_e2e_client) depends on {} (it is the device's \
             side only: no part of rlord, not the relay)",
            client.join(", ")
        );
    }
    let mut tls12 = Vec::new();
    for package in TLS_PACKAGES {
        if tls12_in_tree(&feature_tree(package)?) {
            tls12.push(*package);
        }
    }
    if !tls12.is_empty() {
        bail!(
            "TLS 1.2 is compiled into {} (rustls's `tls12` feature): rlord's TLS \
             links are TLS 1.3 only, so drop the feature or the dependency that turns it on",
            tls12.join(", ")
        );
    }
    let mut found = listeners_in_web(Path::new(WEB_SRC))?;
    for dir in LOOPBACK_CRATES {
        found.extend(any_address_binds(Path::new(dir))?);
    }
    if !found.is_empty() {
        bail!(
            "a listener outside its place (the plugin listens on loopback in main.rs \
             only; only crates/relay binds every interface):\n  {}",
            found.join("\n  ")
        );
    }
    let found = network_in_apps(Path::new(APPS))?;
    if !found.is_empty() {
        bail!(
            "a network API in the phone app (its only network path is the engine's \
             relay link):\n  {}",
            found.join("\n  ")
        );
    }
    let found = url_literals_in_apps(Path::new(APPS))?;
    if !found.is_empty() {
        bail!(
            "a URL in the app's sources (the phone app loads none; the Mac app's local \
             mode names loopback in LocalPage.swift only):\n  {}",
            found.join("\n  ")
        );
    }
    let found = loopback_rule_in_apps(Path::new(APPS))?;
    if !found.is_empty() {
        bail!(
            "the Mac app's loopback carve-out (App Transport Security, LocalPage.swift, \
             entitlements):\n  {}",
            found.join("\n  ")
        );
    }
    println!(
        "check-deps: rlord has no network dependency; rlord-relay no content crypto; \
         rlord_e2e no IO and no P-256; the device engine no rlord and no relay; no TLS 1.2; the \
         phone app no network API; the Mac app loopback only"
    );
    Ok(())
}

/// A package's normal and build dependencies with the features each has
/// on, every target, one `name vX.Y.Z` or `name feature "f"` per line
/// (default features, then all: [`trees`]).
fn feature_tree(package: &str) -> Result<String> {
    trees(package, "normal,build,features")
}

/// Whether a [`feature_tree`] turns on rustls's `tls12` feature.
pub fn tls12_in_tree(tree: &str) -> bool {
    tree.lines()
        .any(|l| l.trim().trim_end_matches(" (*)") == "rustls feature \"tls12\"")
}

/// A package's normal and build dependencies, every target, one
/// `name vX.Y.Z` per line (default features, then all: [`trees`]).
fn tree(package: &str) -> Result<String> {
    trees(package, "normal,build")
}

/// `cargo tree` over `edges`, with the package's default features and
/// again with all of them, one after the other.
fn trees(package: &str, edges: &str) -> Result<String> {
    let mut out = String::new();
    for all in [false, true] {
        let mut c = cargo();
        c.args([
            "tree", "--locked", "-p", package, "-e", edges, "--target", "all", "--prefix", "none",
            "--format", "{p}",
        ]);
        if all {
            c.arg("--all-features");
        }
        out.push_str(&cmd::output(&mut c)?);
        out.push('\n');
    }
    Ok(out)
}

/// Names from `denied` in `cargo tree --prefix none --format {p}` output
/// (`name vX.Y.Z (path)`, one per line, repeats marked `(*)`). Sorted, once
/// each.
pub fn denied_in_tree(tree: &str, denied: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = tree
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|name| denied.contains(name))
        .map(str::to_string)
        .collect();
    v.sort();
    v.dedup();
    v
}

/// The `.rs` files under `dir`, recursively.
fn rust_files(dir: &Path) -> Result<Vec<std::path::PathBuf>> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in rd {
            let p = entry?.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|e| e == "rs") {
                files.push(p);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// `path:line` for each `TcpListener` under the plugin's sources outside
/// `main.rs`.
fn listeners_in_web(dir: &Path) -> Result<Vec<String>> {
    let mut found = Vec::new();
    for p in rust_files(dir)? {
        if p.strip_prefix(dir)
            .is_ok_and(|r| r == Path::new(WEB_LISTENER))
        {
            continue;
        }
        let text = std::fs::read_to_string(&p)?;
        for (i, line) in text.lines().enumerate() {
            if line.contains("TcpListener") {
                found.push(format!("{}:{}: TcpListener", p.display(), i + 1));
            }
        }
    }
    Ok(found)
}

/// `path:line: spelling` for each bind-to-everything spelling in `text`.
fn any_address_in(text: &str) -> Vec<(usize, &'static str)> {
    let mut v = Vec::new();
    for (i, line) in text.lines().enumerate() {
        for a in ANY_ADDRESS {
            if line.contains(a) {
                v.push((i, *a));
            }
        }
    }
    v
}

fn any_address_binds(dir: &Path) -> Result<Vec<String>> {
    let mut found = Vec::new();
    for p in rust_files(dir)? {
        let text = std::fs::read_to_string(&p)?;
        for (i, a) in any_address_in(&text) {
            found.push(format!("{}:{}: {a}", p.display(), i + 1));
        }
    }
    Ok(found)
}

/// `path:line: Type` for each denied socket type in the `.rs` files under
/// `dir`.
fn denied_in_sources(dir: &Path) -> Result<Vec<String>> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d)? {
            let p = entry?.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|e| e == "rs") && !allowed(&p) {
                let text = std::fs::read_to_string(&p)?;
                for (i, t) in denied_in_source(&text) {
                    found.push(format!("{}:{}: {t}", p.display(), i + 1));
                }
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Whether `path` is on `ALLOWED_FILES` (compared by its ending, so the
/// root it was reached from doesn't matter).
fn allowed(path: &Path) -> bool {
    ALLOWED_FILES.iter().any(|(f, _)| path.ends_with(f))
}

/// (line index, type) for each denied socket type named in `text`.
fn denied_in_source(text: &str) -> Vec<(usize, &'static str)> {
    let mut v = Vec::new();
    for (i, line) in text.lines().enumerate() {
        for t in DENIED_TYPES {
            if line.contains(t) {
                v.push((i, *t));
            }
        }
    }
    v
}

/// `path:line: name` for each network API named in the app sources.
fn network_in_apps(dir: &Path) -> Result<Vec<String>> {
    let mut found = Vec::new();
    if !dir.exists() {
        return Ok(found);
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d)? {
            let p = entry?.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if p.is_dir() {
                if !APP_SKIP_DIRS.contains(&name) {
                    stack.push(p);
                }
            } else if p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| APP_SOURCE_EXTENSIONS.contains(&e))
            {
                let text = std::fs::read_to_string(&p)?;
                for (i, t) in network_in_app_source(&text) {
                    found.push(format!("{}:{}: {t}", p.display(), i + 1));
                }
            }
        }
    }
    found.sort();
    Ok(found)
}

/// (line index, name) for each network API named in `text`.
fn network_in_app_source(text: &str) -> Vec<(usize, &'static str)> {
    let mut v = Vec::new();
    for (i, line) in text.lines().enumerate() {
        for t in APP_DENIED {
            if line.contains(t) {
                v.push((i, *t));
            }
        }
    }
    v
}

/// The app sources under `dir` (check 8's extensions and skipped folders),
/// test folders (`*Tests`) and SwiftPM's `Package.swift` manifests aside.
fn app_sources(dir: &Path) -> Result<Vec<std::path::PathBuf>> {
    let mut files = Vec::new();
    if !dir.exists() {
        return Ok(files);
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d)? {
            let p = entry?.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if p.is_dir() {
                if !APP_SKIP_DIRS.contains(&name) && !name.ends_with("Tests") {
                    stack.push(p);
                }
            } else if p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| APP_SOURCE_EXTENSIONS.contains(&e))
                && name != "Package.swift"
            {
                files.push(p);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Check 10: `path:line: literal` for each URL literal in the app sources
/// outside `LocalPage.swift`, and each non-loopback one in it.
fn url_literals_in_apps(dir: &Path) -> Result<Vec<String>> {
    let mut found = Vec::new();
    for p in app_sources(dir)? {
        let text = std::fs::read_to_string(&p)?;
        let local = p
            .strip_prefix(dir)
            .is_ok_and(|r| r == Path::new(LOCAL_PAGE));
        let hits: Vec<(usize, String)> = if local {
            non_loopback_in(&text)
        } else {
            url_literals_in(&text)
                .into_iter()
                .map(|(i, t)| (i, t.to_string()))
                .collect()
        };
        for (i, t) in hits {
            found.push(format!("{}:{}: {t}", p.display(), i + 1));
        }
    }
    Ok(found)
}

/// (line index, literal) for each URL literal in `text`.
fn url_literals_in(text: &str) -> Vec<(usize, &'static str)> {
    let mut v = Vec::new();
    for (i, line) in text.lines().enumerate() {
        for t in URL_LITERALS {
            if line.contains(t) {
                v.push((i, *t));
            }
        }
    }
    v
}

/// (line index, what) for each URL in `LocalPage.swift`'s `text` that
/// isn't loopback over `http` or `ws`.
fn non_loopback_in(text: &str) -> Vec<(usize, String)> {
    let mut v = Vec::new();
    for (i, line) in text.lines().enumerate() {
        for bad in ["https://", "wss://", "localhost"] {
            if line.contains(bad) {
                v.push((i, bad.to_string()));
            }
        }
        for scheme in ["http://", "ws://"] {
            for (at, _) in line.match_indices(scheme) {
                // (`ws://` inside `wss://` is reported above.)
                if scheme == "ws://" && line[..at].ends_with('w') {
                    continue;
                }
                let rest = &line[at + scheme.len()..];
                if !is_loopback_authority(rest) {
                    let shown: String = rest.chars().take(24).collect();
                    v.push((i, format!("{scheme}{shown}")));
                }
            }
        }
    }
    v
}

/// Whether the URL text after `scheme://` names a loopback host and
/// nothing else: its authority (up to `/`, `?`, `#`, a quote, a space or
/// the line's end) is a `LOOPBACK_HOSTS` entry, alone or with a port
/// (`:7400`, `:\(port)`, `:<port>`, or none: a prefix to match against).
/// A prefix of the host isn't enough:
/// `127.0.0.1.nip.io` and `127.0.0.1@evil` (user info) name other hosts.
fn is_loopback_authority(rest: &str) -> bool {
    let end = rest
        .find(|c: char| matches!(c, '/' | '?' | '#' | '"' | '\'' | '`') || c.is_whitespace())
        .unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.contains('@') {
        return false;
    }
    LOOPBACK_HOSTS.iter().any(|h| {
        authority.strip_prefix(h).is_some_and(|after| {
            after.is_empty()
                || after.strip_prefix(':').is_some_and(|port| {
                    port.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_<>()\\".contains(c))
                })
        })
    })
}

/// An Info.plist's text without its comments (they may name keys).
fn without_comments(plist: &str) -> String {
    let mut text = String::new();
    let mut rest = plist;
    while let Some(a) = rest.find("<!--") {
        text.push_str(&rest[..a]);
        rest = rest[a..].find("-->").map_or("", |b| &rest[a + b + 3..]);
    }
    text.push_str(rest);
    text
}

/// The keys directly under `NSAppTransportSecurity` in an Info.plist,
/// each with its value's first tag (`<true/>`); None when it has none.
fn ats_keys(plist: &str) -> Option<Vec<(String, String)>> {
    let text = without_comments(plist);
    let at = text.find("<key>NSAppTransportSecurity</key>")?;
    let after = &text[at..];
    let open = after.find("<dict>")?;
    let body = &after[open + "<dict>".len()..];
    // The first `</dict>` closes it (a nested dict, an exception domain's,
    // is itself a finding).
    let body = &body[..body.find("</dict>").unwrap_or(body.len())];
    let mut keys = Vec::new();
    let mut rest = body;
    while let Some(k) = rest.find("<key>") {
        let r = &rest[k + "<key>".len()..];
        let Some(end) = r.find("</key>") else { break };
        let value = r[end + "</key>".len()..].trim_start();
        let tag: String = value.chars().take_while(|c| *c != '>').collect();
        keys.push((r[..end].trim().to_string(), format!("{tag}>")));
        rest = &r[end..];
    }
    Some(keys)
}

/// Check 11 on one Info.plist: what's wrong, if anything. `mac`: the Mac
/// app's (one key, `NSAllowsLocalNetworking`, true); else none at all.
fn ats_finding(plist: &str, mac: bool) -> Option<String> {
    let text = without_comments(plist);
    if let Some(wide) = ATS_WIDE
        .iter()
        .find(|w| text.contains(&format!("<key>{w}</key>")))
    {
        return Some(format!("App Transport Security names {wide}"));
    }
    match (ats_keys(plist), mac) {
        (None, false) => None,
        (Some(_), false) => Some("App Transport Security in the phone app".into()),
        (None, true) => Some("no NSAllowsLocalNetworking (local mode loads 127.0.0.1)".into()),
        (Some(keys), true) => {
            let ok =
                keys.len() == 1 && keys[0].0 == "NSAllowsLocalNetworking" && keys[0].1 == "<true/>";
            (!ok).then(|| {
                format!(
                    "App Transport Security must be NSAllowsLocalNetworking (true) alone, found {:?}",
                    keys.iter().map(|k| k.0.as_str()).collect::<Vec<_>>()
                )
            })
        }
    }
}

/// Checks 11 and 12 over `apps/`.
fn loopback_rule_in_apps(dir: &Path) -> Result<Vec<String>> {
    let mut found = Vec::new();
    if !dir.exists() {
        return Ok(found);
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d)? {
            let p = entry?.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let rel = p.strip_prefix(dir).unwrap_or(&p).to_path_buf();
            if p.is_dir() {
                if !APP_SKIP_DIRS.contains(&name) {
                    stack.push(p);
                }
                continue;
            }
            if name == "Info.plist" && rel.parent().is_some_and(|d| d.ends_with("Config")) {
                let mac = rel.starts_with("macos");
                if let Some(f) = ats_finding(&std::fs::read_to_string(&p)?, mac) {
                    found.push(format!("{}: {f}", p.display()));
                }
            }
            if name == "LocalPage.swift" && rel != Path::new(LOCAL_PAGE) {
                found.push(format!(
                    "{}: LocalPage.swift belongs in apps/macos/rlord only",
                    p.display()
                ));
            }
            if name == "project.pbxproj" && rel.starts_with("ios") {
                let text = std::fs::read_to_string(&p)?;
                for bad in ["LocalPage", "macos"] {
                    if text.contains(bad) {
                        found.push(format!(
                            "{}: the phone app's project names {bad}",
                            p.display()
                        ));
                    }
                }
            }
            if name.ends_with(".entitlements")
                && rel.starts_with("macos")
                && without_comments(&std::fs::read_to_string(&p)?)
                    .contains("com.apple.security.network.server")
            {
                found.push(format!(
                    "{}: com.apple.security.network.server (the app listens on nothing)",
                    p.display()
                ));
            }
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_outside_the_local_page_is_caught() {
        assert!(url_literals_in("let s = pageScheme + \"://page/\"\n").is_empty());
        for planted in [
            "let u = \"https://example.com\"",
            "let u = URL(string: \"http://127.0.0.1:7400/\")",
            "// see ws://relay",
            "let h = \"localhost\"",
            "let h = \"::1\"",
        ] {
            assert!(!url_literals_in(planted).is_empty(), "{planted}");
        }
    }

    #[test]
    fn the_local_page_names_loopback_only() {
        let ok = "case .v4: return \"http://127.0.0.1:\\(port)\"\n\
                  case .v6: return \"ws://[::1]:\\(port)\"\n\
                  guard h == \"127.0.0.1\" else {}\n";
        assert!(non_loopback_in(ok).is_empty(), "{:?}", non_loopback_in(ok));
        for planted in [
            "return \"http://\" + host",
            "return \"ws://relay.example.com\"",
            "return \"https://127.0.0.1\"",
            "return \"wss://127.0.0.1\"",
            "if h == \"localhost\" {}",
            "return \"http://127.0.0.2:1\"",
            "return \"http://127.0.0.1@evil.example\"",
            "return \"http://127.0.0.1:80@evil.example/\"",
            "return \"ws://127.0.0.1.nip.io\"",
            "return \"ws://127.0.0.1.nip.io:\\(port)\"",
            "return \"http://[::1].evil\"",
            "return \"http://127.0.0.10/\"",
        ] {
            assert!(!non_loopback_in(planted).is_empty(), "{planted}");
        }
    }

    #[test]
    fn a_loopback_authority_is_the_host_and_a_port_only() {
        for ok in [
            "127.0.0.1",
            "127.0.0.1\"",
            "127.0.0.1/",
            "127.0.0.1:7400/#t=ab",
            "127.0.0.1:\\(port)\"",
            "127.0.0.1:<port>/` and",
            "[::1]:\\(port)",
            "[::1]?q",
            "127.0.0.1:\", .v4)",
        ] {
            assert!(is_loopback_authority(ok), "{ok}");
        }
        for bad in [
            "127.0.0.1@evil",
            "127.0.0.1:1@evil/",
            "127.0.0.1.nip.io",
            "127.0.0.10",
            "127.0.0.1:80.evil",
            "[::1]x",
            "localhost:1",
        ] {
            assert!(!is_loopback_authority(bad), "{bad}");
        }
    }

    #[test]
    fn app_transport_security_is_local_networking_alone() {
        let mac = "<plist><dict>\n<!-- never <key>NSAllowsArbitraryLoads</key> -->\n\
                   <key>NSAppTransportSecurity</key>\n<dict>\n\
                   <key>NSAllowsLocalNetworking</key>\n<true/>\n</dict>\n</dict></plist>";
        assert_eq!(ats_finding(mac, true), None);
        assert!(ats_finding(mac, false).is_some(), "the phone app has none");
        let ios = "<plist><dict><key>UIBackgroundModes</key><array/></dict></plist>";
        assert_eq!(ats_finding(ios, false), None);
        assert!(ats_finding(ios, true).is_some(), "the Mac app needs it");
        let wide = mac.replace(
            "<true/>\n</dict>",
            "<true/>\n<key>NSAllowsArbitraryLoadsInWebContent</key><true/>\n</dict>",
        );
        assert!(ats_finding(&wide, true).is_some());
        let off = mac.replace("<true/>", "<false/>");
        assert!(ats_finding(&off, true).is_some());
        let two = mac.replace(
            "<true/>\n</dict>",
            "<true/>\n<key>NSAllowsLocalNetworkingToo</key><true/>\n</dict>",
        );
        assert!(ats_finding(&two, true).is_some());
        let domains = mac.replace(
            "<key>NSAllowsLocalNetworking</key>",
            "<key>NSExceptionDomains</key><dict><key>x</key></dict><key>NSAllowsLocalNetworking</key>",
        );
        assert!(ats_finding(&domains, true).is_some());
    }

    #[test]
    fn the_loopback_rule_is_checked_across_the_apps() {
        let tmp = std::env::temp_dir().join(format!("rlord-check-loopback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        for d in [
            "ios/rlord",
            "ios/rlordTests",
            "ios/Config",
            "ios/Dictation",
            "ios/rlord.xcodeproj",
            "macos/rlord",
            "macos/Config",
            "shared",
        ] {
            std::fs::create_dir_all(tmp.join(d)).unwrap();
        }
        let w = |p: &str, t: &str| std::fs::write(tmp.join(p), t).unwrap();
        w("ios/rlord/A.swift", "let x = 1\n");
        w("ios/rlordTests/T.swift", "fetch(\"https://example.com\")\n");
        w(
            "ios/Dictation/Package.swift",
            ".package(url: \"https://github.com/x\")\n",
        );
        w(
            "macos/rlord/LocalPage.swift",
            "\"http://127.0.0.1:\\(port)\"\n",
        );
        w("ios/Config/Info.plist", "<plist><dict/></plist>");
        w("ios/rlord.xcodeproj/project.pbxproj", "path = ../shared;");
        w(
            "macos/Config/Info.plist",
            "<key>NSAppTransportSecurity</key><dict><key>NSAllowsLocalNetworking</key><true/></dict>",
        );
        w("macos/Config/rlord.entitlements", "<dict/>");
        assert!(url_literals_in_apps(&tmp).unwrap().is_empty());
        assert!(loopback_rule_in_apps(&tmp).unwrap().is_empty());
        w("shared/LocalPage.swift", "\n");
        w("ios/rlord/B.swift", "\n\nlet u = \"http://127.0.0.1:1\"\n");
        w(
            "macos/Config/rlord.entitlements",
            "<key>com.apple.security.network.server</key>",
        );
        w(
            "ios/rlord.xcodeproj/project.pbxproj",
            "path = ../macos/rlord/LocalPage.swift;",
        );
        let urls = url_literals_in_apps(&tmp).unwrap();
        assert!(urls.iter().any(|f| f.contains("B.swift:3")), "{urls:?}");
        let rule = loopback_rule_in_apps(&tmp).unwrap();
        assert_eq!(rule.len(), 4, "{rule:?}");
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn the_apps_keep_the_loopback_rule_today() {
        let apps = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(APPS);
        let urls = url_literals_in_apps(&apps).unwrap();
        assert!(urls.is_empty(), "{urls:?}");
        let rule = loopback_rule_in_apps(&apps).unwrap();
        assert!(rule.is_empty(), "{rule:?}");
    }

    #[test]
    fn a_planted_network_api_in_the_app_is_caught() {
        let clean = "import Network\nlet m = NWPathMonitor()\nlet s = WKURLSchemeHandler.self\n";
        assert!(network_in_app_source(clean).is_empty());
        for planted in [
            "let s = URLSession.shared",
            "let c = NWConnection(host: h, port: p, using: .tcp)",
            "import java.net.URL",
            "val c = OkHttpClient() // okhttp",
            "val u = url.openConnection() as HttpURLConnection",
            "let fd = socket(AF_INET, SOCK_STREAM, 0)",
            "CFStreamCreatePairWithSocketToHost(nil, h, p, &r, &w)",
        ] {
            assert!(!network_in_app_source(planted).is_empty(), "{planted}");
        }
    }

    #[test]
    fn app_sources_are_found_and_generated_ones_skipped() {
        let tmp = std::env::temp_dir().join(format!("rlord-check-apps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("ios/rlord")).unwrap();
        std::fs::create_dir_all(tmp.join("ios/Generated/Swift")).unwrap();
        std::fs::write(tmp.join("ios/rlord/A.swift"), "let x = 1\n").unwrap();
        std::fs::write(tmp.join("ios/Generated/Swift/B.swift"), "URLSession\n").unwrap();
        std::fs::write(tmp.join("ios/rlord/notes.md"), "URLSession is not used\n").unwrap();
        assert!(network_in_apps(&tmp).unwrap().is_empty());
        std::fs::write(
            tmp.join("ios/rlord/C.swift"),
            "\nlet s = URLSession.shared\n",
        )
        .unwrap();
        let found = network_in_apps(&tmp).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].ends_with("C.swift:2: URLSession"), "{found:?}");
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn a_planted_network_crate_is_caught() {
        let clean = "robot-overlord v0.23.0 (/x/crates/rlord)\n\
                     tokio v1.48.0\n\
                     httparse v1.10.1\n\
                     http-body v1.0.1\n";
        assert!(denied_in_tree(clean, DENIED).is_empty());
        let planted = format!("{clean}axum v0.8.9\nhyper v1.12.0\naxum v0.8.9 (*)\n");
        assert_eq!(denied_in_tree(&planted, DENIED), ["axum", "hyper"]);
        let plugin = "robot-overlord-web v0.23.0 (/x/crates/web)\n";
        assert_eq!(denied_in_tree(plugin, DENIED), ["robot-overlord-web"]);
        let crypto = "snow v0.10.0\nqrcode v0.14.1\nring v0.17.14\n";
        assert_eq!(denied_in_tree(crypto, DENIED), ["ring", "snow"]);
    }

    #[test]
    fn content_crypto_planted_in_the_relay_is_caught() {
        let clean = "robot-overlord-relay v1.3.0 (/x/crates/relay)\n\
                     robot-overlord-relay-proto v1.3.0 (/x/crates/relay-proto)\n\
                     p256 v0.14.0\nrustls v0.23.46\nring v0.17.14\nrusqlite v0.42.0\n";
        assert!(denied_in_tree(clean, RELAY_DENIED).is_empty());
        let planted = format!("{clean}snow v0.10.0\nrobot-overlord-core v1.3.0 (/x)\n");
        assert_eq!(
            denied_in_tree(&planted, RELAY_DENIED),
            ["robot-overlord-core", "snow"]
        );
        // The primitives on their own, and the rest of rlord.
        let parts = format!(
            "{clean}chacha20 v0.10.0\npoly1305 v0.9.0\nlibcrux-sha3 v0.0.4\n\
             libcrux-intrinsics v0.0.4\nrobot-overlord v1.3.0 (/x)\n\
             robot-overlord-tui v1.3.0 (/x)\nrobot-overlord-e2e-client v1.3.0 (/x)\n\
             robot-overlord-e2e-device v1.3.0 (/x)\nrobot-overlord-e2e-ffi v1.3.0 (/x)\n\
             robot-overlord-e2e-wasm v1.3.0 (/x)\n"
        );
        assert_eq!(
            denied_in_tree(&parts, RELAY_DENIED),
            [
                "chacha20",
                "libcrux-intrinsics",
                "libcrux-sha3",
                "poly1305",
                "robot-overlord",
                "robot-overlord-e2e-client",
                "robot-overlord-e2e-device",
                "robot-overlord-e2e-ffi",
                "robot-overlord-e2e-wasm",
                "robot-overlord-tui",
            ]
        );
        // What the relay links on purpose stays allowed (`rand_chacha` is
        // not `chacha20`).
        let own = "sha2 v0.11.1\nhmac v0.13.0\necdsa v0.17.1\nrand_chacha v0.9.0\n\
                   rustls-webpki v0.103.4\nrobot-overlord-relay-proto v1.3.0 (/x)\n";
        assert!(denied_in_tree(own, RELAY_DENIED).is_empty());
    }

    #[test]
    fn io_planted_in_the_crypto_core_is_caught() {
        let clean = "robot-overlord-e2e v1.3.0 (/x/crates/e2e)\nsnow v0.10.0\nsha2 v0.10.9\n";
        assert!(denied_in_tree(clean, E2E_DENIED).is_empty());
        let planted = format!("{clean}tokio v1.48.0\nmio v1.0.0\n");
        assert_eq!(denied_in_tree(&planted, E2E_DENIED), ["mio", "tokio"]);
    }

    #[test]
    fn tls12_turned_on_is_caught() {
        let clean = "rustls v0.23.46\nrustls feature \"ring\"\nrustls feature \"std\" (*)\n\
                     tokio-rustls feature \"ring\"\n";
        assert!(!tls12_in_tree(clean));
        assert!(tls12_in_tree(&format!(
            "{clean}rustls feature \"tls12\" (*)\n"
        )));
    }

    #[test]
    fn rlord_or_the_relay_planted_in_the_device_engine_is_caught() {
        let clean = "robot-overlord-e2e-client v1.3.0 (/x/crates/e2e-client)\n\
                     robot-overlord-e2e v1.3.0 (/x/crates/e2e)\n\
                     robot-overlord-relay-proto v1.3.0 (/x/crates/relay-proto)\n\
                     tokio v1.48.0\nrustls v0.23.46\n";
        assert!(denied_in_tree(clean, CLIENT_DENIED).is_empty());
        let planted = format!(
            "{clean}robot-overlord-relay v1.3.0 (/x)\nrobot-overlord-core v1.3.0 (/x)\n\
             robot-overlord-daemon v1.3.0 (/x)\n"
        );
        assert_eq!(
            denied_in_tree(&planted, CLIENT_DENIED),
            [
                "robot-overlord-core",
                "robot-overlord-daemon",
                "robot-overlord-relay"
            ]
        );
        // And rlord never names the engine.
        let engine = "robot-overlord-e2e-client v1.3.0 (/x/crates/e2e-client)\n";
        assert_eq!(
            denied_in_tree(engine, DENIED),
            ["robot-overlord-e2e-client"]
        );
    }

    #[test]
    fn listeners_and_wide_binds_are_caught() {
        let tmp = std::env::temp_dir().join(format!("check-deps-{}", std::process::id()));
        let src = tmp.join("src");
        std::fs::create_dir_all(src.join("remote")).unwrap();
        std::fs::write(src.join("main.rs"), "TcpListener::bind(\"127.0.0.1:1\")").unwrap();
        assert!(listeners_in_web(&src).unwrap().is_empty());
        std::fs::write(src.join("remote/link.rs"), "let l = TcpListener::bind(a);").unwrap();
        let found = listeners_in_web(&src).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].ends_with("link.rs:1: TcpListener"));
        std::fs::write(
            src.join("x.rs"),
            "bind(\"0.0.0.0:80\")\nIpv6Addr::UNSPECIFIED",
        )
        .unwrap();
        assert_eq!(any_address_binds(&tmp).unwrap().len(), 2);
        assert!(any_address_in("bind(\"127.0.0.1:0\") // a::b").is_empty());
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn the_remote_crates_are_clean_today() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert!(listeners_in_web(&root.join(WEB_SRC)).unwrap().is_empty());
        for dir in LOOPBACK_CRATES {
            let found = any_address_binds(&root.join(dir)).unwrap();
            assert!(found.is_empty(), "{found:?}");
        }
    }

    #[test]
    fn a_tcp_socket_in_the_source_is_caught() {
        let src = "use tokio::net::UnixStream;\nlet l = std::net::TcpListener::bind(a);\n";
        assert_eq!(denied_in_source(src), [(1, "TcpListener")]);
        assert!(denied_in_source("use std::os::unix::net::UnixListener;").is_empty());
        assert!(allowed(Path::new(
            "./crates/core/src/agents/opencode_service.rs"
        )));
        assert!(!allowed(Path::new("crates/core/src/agents/opencode.rs")));
    }

    #[test]
    fn the_main_crates_are_clean_today() {
        // Run from the repository root by `cargo test` in xtask's folder.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for dir in MAIN_CRATES {
            let found = denied_in_sources(&root.join(dir).join("src")).unwrap();
            assert!(found.is_empty(), "{found:?}");
        }
    }
}
