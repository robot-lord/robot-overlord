//! `cargo xtask app model`: the phone's on-device dictation model, NVIDIA's
//! Parakeet TDT 0.6B v3 compiled for Core ML (FluidInference's conversion,
//! CC-BY-4.0), fetched on the Mac at a pinned revision with every file's
//! SHA-256 checked, and bundled into the app at build time
//! (`apps/ios/Generated/dictation/`). The app never downloads it: it loads
//! the bundled copy only. Fetched once into `target/dictation-model/`;
//! later runs check the files' sizes and the stamp the full check wrote.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

use crate::cmd;

const REPO: &str = "FluidInference/parakeet-tdt-0.6b-v3-coreml";
const REVISION: &str = "7dd20fe6b1797d35f5e3307e8b1732d9a178edfe";
/// The folder's name in the cache and in the app (`DictationModel.folder`).
pub const NAME: &str = "parakeet-tdt-0.6b-v3";
/// Written once every file's SHA-256 has been checked.
const STAMP: &str = ".verified";

/// (path in the repo, bytes, SHA-256): the v3 model with its default
/// encoder (6-bit palettized), what FluidAudio's `AsrModels.loadLocal`
/// reads, and the model card (its licence).
const FILES: &[(&str, u64, &str)] = &[
    (
        "Preprocessor.mlmodelc/analytics/coremldata.bin",
        243,
        "c9beeb989c8d66f8be11df59bc6df277ec76cee404f6865b46243835ef562f6d",
    ),
    (
        "Preprocessor.mlmodelc/coremldata.bin",
        486,
        "dbde3f2300842c1fd51ef3ff948a0bcffe65ffd2dca10707f2509f32c1d65b1d",
    ),
    (
        "Preprocessor.mlmodelc/metadata.json",
        2841,
        "2a98699e22d279dd37fa1d238aeb1c6db1df0d6fad687775324157689d8f3acf",
    ),
    (
        "Preprocessor.mlmodelc/model.mil",
        28181,
        "4b8518a956450fec57f06c2a21bdffc26973f7f1fa6842fb38fe917f896b6b93",
    ),
    (
        "Preprocessor.mlmodelc/weights/weight.bin",
        491072,
        "129b76e3aeafa8afa3ea76d995b964b145fe83700d579f6ff42c4c38fa0968ea",
    ),
    (
        "Encoder.mlmodelc/analytics/coremldata.bin",
        243,
        "42e638870d73f26b332918a3496ce36793fbb413a81cbd3d16ba01328637a105",
    ),
    (
        "Encoder.mlmodelc/coremldata.bin",
        485,
        "d48034a167a82e88fc3df64f60af963ab3983538271175b8319e7d5720a0fb86",
    ),
    (
        "Encoder.mlmodelc/metadata.json",
        2921,
        "da24da9cca943fb29d7fa8e376d57fca7cb3aa08ca51b956b0b0e56813f087e9",
    ),
    (
        "Encoder.mlmodelc/model.mil",
        959769,
        "ed7b19156ca29fa7dfd6891deb9fda4b0e8893f68597c985d135736546a43808",
    ),
    (
        "Encoder.mlmodelc/weights/weight.bin",
        445187200,
        "e2020f323703477a5b21d7c2d282c403e371afb5962e79877e3033e73ba6f421",
    ),
    (
        "Decoder.mlmodelc/analytics/coremldata.bin",
        243,
        "4238c4e81ecd0dc94bd7dfbb60f7e2cc824107c1ffe0387b8607b72833dba350",
    ),
    (
        "Decoder.mlmodelc/coremldata.bin",
        554,
        "18647af085d87bd8f3121c8a9b4d4564c1ede038dab63d295b4e745cf2d7fb99",
    ),
    (
        "Decoder.mlmodelc/metadata.json",
        3427,
        "a39e93cd8371b8ded92635c7804fcd0590f0d1dd9415c6d19a0484be073077d9",
    ),
    (
        "Decoder.mlmodelc/model.mil",
        13110,
        "ef2a0a281695398a62fde86ac269c68f73d5b578d7ed3b31f2ba91a2d1ea1f35",
    ),
    (
        "Decoder.mlmodelc/weights/weight.bin",
        23604992,
        "48adf0f0d47c406c8253d4f7fef967436a39da14f5a65e66d5a4b407be355d41",
    ),
    (
        "JointDecisionv3.mlmodelc/analytics/coremldata.bin",
        243,
        "26def4bf73dd56d29dee21c8ef97cb8969e62f6120ed1adc91e46828e2737b6c",
    ),
    (
        "JointDecisionv3.mlmodelc/coremldata.bin",
        521,
        "f5fc08b741400f0088492c9e839418b1e18522f19cba28d361dd030c5f398342",
    ),
    (
        "JointDecisionv3.mlmodelc/metadata.json",
        3453,
        "d9307211b9a37e0f0ac260c7660b1571a3de25841035cfdf9b58fd40425f890f",
    ),
    (
        "JointDecisionv3.mlmodelc/model.mil",
        11775,
        "be60732943389a047175111a83f8839f3eb39d4803adafa828a0871b2f39818d",
    ),
    (
        "JointDecisionv3.mlmodelc/weights/weight.bin",
        12642764,
        "4e0e63d840032f7f07ddb1d64446051166281e5491bf22da8a945c41f6eedb3e",
    ),
    (
        "parakeet_vocab.json",
        151122,
        "7ec60e05f1b24480736ec0eed40900f4626bce1fa9a60fd700ec7e2a59198735",
    ),
    (
        "README.md",
        4285,
        "4155baa7d7d6f0ada748e1db3c1b91d18c9f7eb7155efc1abfbbe9d4a6507712",
    ),
];

/// A file's pinned URL.
fn url(path: &str) -> String {
    format!("https://huggingface.co/{REPO}/resolve/{REVISION}/{path}")
}

/// The model's total size in bytes.
pub fn total_bytes() -> u64 {
    FILES.iter().map(|(_, n, _)| n).sum()
}

fn cache_dir(root: &Path) -> PathBuf {
    root.join("target/dictation-model")
        .join(format!("{NAME}-{}", &REVISION[..12]))
}

/// The bundled copy, inside the app's generated folder.
fn bundle_dir(root: &Path) -> PathBuf {
    crate::app::ios_dir(root)
        .join("Generated/dictation")
        .join(NAME)
}

/// The files whose size isn't the pinned one (missing ones too), given
/// each path's size on disk.
fn missing(size_of: impl Fn(&str) -> Option<u64>) -> Vec<&'static str> {
    FILES
        .iter()
        .filter(|(p, n, _)| size_of(p) != Some(*n))
        .map(|(p, _, _)| *p)
        .collect()
}

fn size_in(dir: &Path) -> impl Fn(&str) -> Option<u64> + '_ {
    move |p| std::fs::metadata(dir.join(p)).ok().map(|m| m.len())
}

/// Whether the cache holds the whole checked model.
fn cached(dir: &Path) -> bool {
    missing(size_in(dir)).is_empty()
        && std::fs::read_to_string(dir.join(STAMP)).is_ok_and(|s| s.trim() == REVISION)
}

/// Fetch what the cache lacks, check every file's SHA-256, and stamp it.
pub fn ensure(root: &Path) -> Result<PathBuf> {
    let dir = cache_dir(root);
    if cached(&dir) {
        return Ok(dir);
    }
    let _ = std::fs::remove_file(dir.join(STAMP));
    let need = missing(size_in(&dir));
    if !need.is_empty() {
        println!(
            "fetching the dictation model ({} files, {} MB in all) from {REPO}@{}",
            need.len(),
            total_bytes() / 1_000_000,
            &REVISION[..12]
        );
    }
    for p in need {
        let to = dir.join(p);
        std::fs::create_dir_all(to.parent().context("a file in a folder")?)?;
        let part = to.with_extension("part");
        cmd::run(
            Command::new("curl")
                .args(["-fsSL", "--retry", "3", "-o"])
                .arg(&part)
                .arg(url(p)),
        )?;
        std::fs::rename(&part, &to)?;
    }
    for (p, _, want) in FILES {
        let got = crate::tools::sha256(&dir.join(p))?;
        if got != *want {
            let _ = std::fs::remove_file(dir.join(p));
            bail!("{p}: SHA-256 is {got}, expected {want} (removed; run again)");
        }
    }
    std::fs::write(dir.join(STAMP), REVISION)?;
    println!("dictation model checked in {}", dir.display());
    Ok(dir)
}

/// Put the model into the app's generated folder (hard links to the
/// cache). `fetch`: fetch it if it isn't cached; otherwise a build without
/// it gets an empty folder, and the app hides its microphone.
pub fn bundle(root: &Path, fetch: bool) -> Result<()> {
    let to = bundle_dir(root);
    if to.exists() {
        std::fs::remove_dir_all(&to)?;
    }
    std::fs::create_dir_all(&to)?;
    let from = cache_dir(root);
    if !fetch && !cached(&from) {
        println!("no dictation model cached: this build has none (`cargo xtask app model`)");
        return Ok(());
    }
    let from = ensure(root)?;
    for (p, _, _) in FILES {
        let dest = to.join(p);
        std::fs::create_dir_all(dest.parent().context("a file in a folder")?)?;
        if std::fs::hard_link(from.join(p), &dest).is_err() {
            std::fs::copy(from.join(p), &dest)?;
        }
    }
    println!("bundled the dictation model into {}", to.display());
    Ok(())
}

/// `cargo xtask app model`: fetch and check it, and bundle it.
pub fn main(root: &Path) -> Result<()> {
    bundle(root, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_well_formed() {
        let mut paths: Vec<_> = FILES.iter().map(|(p, _, _)| *p).collect();
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), FILES.len(), "no path twice");
        for (p, n, sha) in FILES {
            assert!(*n > 0, "{p}");
            assert_eq!(sha.len(), 64, "{p}");
            assert!(
                sha.chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                "{p}"
            );
            assert!(!p.starts_with('/') && !p.contains(".."), "{p}");
        }
        // What the app's loader needs (Transcriber.requiredFiles).
        for need in [
            "Preprocessor.mlmodelc/",
            "Encoder.mlmodelc/",
            "Decoder.mlmodelc/",
            "JointDecisionv3.mlmodelc/",
        ] {
            for f in ["coremldata.bin", "model.mil", "weights/weight.bin"] {
                let want = format!("{need}{f}");
                assert!(paths.contains(&want.as_str()), "{want}");
            }
        }
        assert!(paths.contains(&"parakeet_vocab.json"));
        // About half a gigabyte.
        assert!((400_000_000..600_000_000).contains(&total_bytes()));
    }

    #[test]
    fn urls_are_pinned_to_the_revision() {
        assert_eq!(
            url("parakeet_vocab.json"),
            format!("https://huggingface.co/{REPO}/resolve/{REVISION}/parakeet_vocab.json")
        );
        assert_eq!(REVISION.len(), 40);
    }

    #[test]
    fn missing_files_are_those_of_the_wrong_size() {
        assert_eq!(missing(|_| None).len(), FILES.len());
        let all = |p: &str| FILES.iter().find(|f| f.0 == p).map(|f| f.1);
        assert!(missing(all).is_empty());
        let short = |p: &str| {
            if p == "parakeet_vocab.json" {
                Some(1)
            } else {
                all(p)
            }
        };
        assert_eq!(missing(short), vec!["parakeet_vocab.json"]);
    }
}
