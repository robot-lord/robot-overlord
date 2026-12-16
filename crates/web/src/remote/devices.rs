//! The paired devices (`remote/devices.json`): who may reach this host.
//!
//! A device is stored only after the user confirmed it. Its record holds
//! its static key (content identity: what `KKpsk2` is run with) and its
//! relay key fingerprint (what the relay's allow-list holds). Revoking
//! deletes the record and its mailbox files.
//!
//! A device paired with a lifetime (`expires_at`, the user's choice when
//! pairing) is refused once it ends, as a revoked one is: `by_fp` no
//! longer finds it and `allow` leaves it off the relay's list. Its record
//! stays, shown as expired, until the user removes it or pairs it again.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use rlord_core::private;
use rlord_relay_proto::B64;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Device {
    /// `rlord_e2e::device_id` of its static key.
    pub id: String,
    pub name: String,
    /// X25519 static public key.
    #[serde(rename = "static")]
    pub static_key: B64,
    /// SHA-256 of its P-256 relay public key.
    pub relay_fp: B64,
    /// Unix seconds.
    pub paired_at: u64,
    /// Unix seconds of its last live session; None before the first.
    #[serde(default)]
    pub last_seen: Option<u64>,
    /// It may type into panes (false: view only, set by the user on the
    /// computer, `rlord relay input <device> off`).
    #[serde(default = "yes")]
    pub input: bool,
    /// Unix seconds its lifetime ends (set when the user paired it);
    /// None: never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
}

fn yes() -> bool {
    true
}

impl Device {
    pub fn static_key(&self) -> Option<[u8; 32]> {
        self.static_key.as_array()
    }

    pub fn relay_fp(&self) -> Option<[u8; 32]> {
        self.relay_fp.as_array()
    }

    /// Its lifetime has ended at `now` (Unix seconds).
    pub fn lapsed(&self, now: u64) -> bool {
        rlord_core::device_expiry::expired(self.expires_at, now)
    }

    /// Unused for `days` days at `now` (0 = never expires).
    pub fn unused(&self, now: u64, days: u32) -> bool {
        days > 0
            && now.saturating_sub(self.last_seen.unwrap_or(self.paired_at))
                > u64::from(days) * 86_400
    }
}

#[derive(Default)]
pub struct Devices {
    path: PathBuf,
    pub list: Vec<Device>,
}

impl Devices {
    pub fn load(dir: &Path) -> Result<Devices> {
        let path = dir.join("devices.json");
        let list = match std::fs::read(&path) {
            Ok(b) => {
                serde_json::from_slice(&b).with_context(|| format!("reading {}", path.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Ok(Devices { path, list })
    }

    pub fn save(&self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            private::dir(dir)?;
        }
        // Synced: a device confirmed, revoked or switched to view only
        // must stay so after a power cut.
        private::write_synced(&self.path, &serde_json::to_vec_pretty(&self.list)?)?;
        Ok(())
    }

    /// The device with this relay key, unless its lifetime has ended
    /// (an expired device is let in nowhere).
    pub fn by_fp(&self, fp: &[u8; 32]) -> Option<&Device> {
        let now = super::now();
        self.list
            .iter()
            .find(|d| d.relay_fp.0 == fp && !d.lapsed(now))
    }

    /// Any device whose lifetime hasn't ended.
    pub fn any_active(&self) -> bool {
        let now = super::now();
        self.list.iter().any(|d| !d.lapsed(now))
    }

    pub fn by_id(&self, id: &str) -> Option<&Device> {
        self.list.iter().find(|d| d.id == id)
    }

    /// Whether this device may type into panes. One we don't hold (revoked
    /// since it linked) may not: view-only fails closed.
    pub fn may_type(&self, id: &str) -> bool {
        self.by_id(id).is_some_and(|d| d.input)
    }

    /// Set a device's view-only switch and save. False: no such device.
    pub fn set_input(&mut self, id: &str, on: bool) -> Result<bool> {
        let Some(d) = self.list.iter_mut().find(|d| d.id == id) else {
            return Ok(false);
        };
        d.input = on;
        self.save()?;
        Ok(true)
    }

    /// The relay allow-list: every device's relay key fingerprint, but
    /// for those whose lifetime has ended.
    pub fn allow(&self) -> Vec<B64> {
        let now = super::now();
        self.list
            .iter()
            .filter(|d| !d.lapsed(now))
            .map(|d| d.relay_fp.clone())
            .collect()
    }

    /// Adds or replaces (the same static key pairing again). If it can't
    /// be saved, the list stays as it was.
    pub fn add(&mut self, d: Device) -> Result<()> {
        let before = self.list.clone();
        self.list
            .retain(|x| x.id != d.id && x.relay_fp != d.relay_fp);
        self.list.push(d);
        let r = self.save();
        if r.is_err() {
            self.list = before;
        }
        r
    }

    /// Removes a device; its record, if it was there.
    pub fn remove(&mut self, id: &str) -> Result<Option<Device>> {
        let Some(i) = self.list.iter().position(|d| d.id == id) else {
            return Ok(None);
        };
        let d = self.list.remove(i);
        self.save()?;
        Ok(Some(d))
    }

    pub fn seen(&mut self, id: &str, now: u64) -> Result<()> {
        if let Some(d) = self.list.iter_mut().find(|d| d.id == id) {
            d.last_seen = Some(now);
            self.save()?;
        }
        Ok(())
    }
}

/// Clips a device's name: at most 40 characters, control and invisible
/// characters removed (`hidden`), trimmed. Empty becomes "device".
pub fn clean_name(name: &str) -> String {
    let s: String = name
        .chars()
        .filter(|&c| !c.is_control() && !hidden(c))
        .take(40)
        .collect();
    let s = s.trim();
    if s.is_empty() {
        "device".into()
    } else {
        s.to_string()
    }
}

/// Characters a name may not carry because they reorder, hide or fake
/// text where the name is shown (the confirm prompt, the Devices screens,
/// the audit log): Unicode format characters (general category Cf: the
/// bidi embeddings, overrides, isolates and marks, zero-width characters,
/// the soft hyphen, the BOM, tag characters, …), the line and paragraph
/// separators, private use, and noncharacters. An explicit table, so no
/// dependency; it is the Cf list of Unicode 16.
///
/// Dropping U+200D (zero-width joiner) splits an emoji ZWJ sequence into
/// its parts (a family emoji becomes its people), and dropping U+200C
/// (zero-width non-joiner) joins letters some Persian and Indic spellings
/// keep apart: both still readable, acceptable for a name.
fn hidden(c: char) -> bool {
    const RANGES: &[(u32, u32)] = &[
        // Cf.
        (0x00AD, 0x00AD),
        (0x0600, 0x0605),
        (0x061C, 0x061C),
        (0x06DD, 0x06DD),
        (0x070F, 0x070F),
        (0x0890, 0x0891),
        (0x08E2, 0x08E2),
        (0x180E, 0x180E),
        (0x200B, 0x200F),
        (0x202A, 0x202E),
        (0x2060, 0x2064),
        (0x2066, 0x206F),
        (0xFEFF, 0xFEFF),
        (0xFFF9, 0xFFFB),
        (0x110BD, 0x110BD),
        (0x110CD, 0x110CD),
        (0x13430, 0x1343F),
        (0x1BCA0, 0x1BCA3),
        (0x1D173, 0x1D17A),
        (0xE0001, 0xE0001),
        (0xE0020, 0xE007F),
        // Line and paragraph separators (Zl, Zp).
        (0x2028, 0x2029),
        // Private use (Co).
        (0xE000, 0xF8FF),
        (0xF0000, 0xFFFFD),
        (0x100000, 0x10FFFD),
        // Noncharacters in the BMP's Arabic block.
        (0xFDD0, 0xFDEF),
    ];
    let n = u32::from(c);
    // The last two code points of every plane are noncharacters.
    n & 0xFFFE == 0xFFFE || RANGES.iter().any(|&(lo, hi)| (lo..=hi).contains(&n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str, fp: u8) -> Device {
        Device {
            id: id.into(),
            name: id.into(),
            static_key: B64(vec![1; 32]),
            relay_fp: B64(vec![fp; 32]),
            paired_at: 100,
            last_seen: None,
            input: true,
            expires_at: None,
        }
    }

    #[test]
    fn an_old_record_may_type_and_the_switch_persists() {
        let old = r#"[{"id":"a","name":"a","static":"AQ","relay_fp":"Ag","paired_at":1}]"#;
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("devices.json"), old).unwrap();
        let mut d = Devices::load(tmp.path()).unwrap();
        assert!(d.list[0].input);
        assert!(d.set_input("a", false).unwrap());
        assert!(!d.set_input("zz", false).unwrap());
        assert!(!Devices::load(tmp.path()).unwrap().list[0].input);
    }

    /// A device may type only if we hold it and its switch is on: one we
    /// don't hold is view-only.
    #[test]
    fn an_unknown_device_may_not_type() {
        let tmp = tempfile::tempdir().unwrap();
        let mut d = Devices::load(tmp.path()).unwrap();
        assert!(!d.may_type("a"));
        d.add(dev("a", 1)).unwrap();
        assert!(d.may_type("a"));
        d.set_input("a", false).unwrap();
        assert!(!d.may_type("a"));
        d.set_input("a", true).unwrap();
        d.remove("a").unwrap();
        assert!(!d.may_type("a"));
    }

    #[test]
    fn devices_persist_and_replace() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("remote");
        let mut d = Devices::load(&dir).unwrap();
        assert!(d.list.is_empty());
        d.add(dev("a", 1)).unwrap();
        d.add(dev("b", 2)).unwrap();
        d.add(dev("a", 3)).unwrap();
        let d2 = Devices::load(&dir).unwrap();
        assert_eq!(d2.list.len(), 2);
        assert_eq!(d2.by_id("a").unwrap().relay_fp, B64(vec![3; 32]));
        assert!(d2.by_fp(&[1; 32]).is_none());
        assert_eq!(d2.allow().len(), 2);
        let mut d2 = d2;
        assert!(d2.remove("a").unwrap().is_some());
        assert!(d2.remove("a").unwrap().is_none());
        assert_eq!(Devices::load(&dir).unwrap().list.len(), 1);
    }

    #[test]
    fn a_device_that_cant_be_saved_isnt_added() {
        let tmp = tempfile::tempdir().unwrap();
        // The folder can't be made: a file is in the way.
        std::fs::write(tmp.path().join("remote"), b"").unwrap();
        let mut d = Devices {
            path: tmp.path().join("remote").join("devices.json"),
            list: Vec::new(),
        };
        assert!(d.add(dev("a", 1)).is_err());
        assert!(d.list.is_empty());
    }

    /// A device whose lifetime ended is let in nowhere (not found by its
    /// relay key, off the allow-list) but stays listed; one without a
    /// lifetime, or an old record, never expires.
    #[test]
    fn an_expired_device_is_refused_but_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let mut d = Devices::load(tmp.path()).unwrap();
        let now = super::super::now();
        let mut gone = dev("gone", 1);
        gone.expires_at = Some(now - 1);
        let mut soon = dev("soon", 2);
        soon.expires_at = Some(now + 3600);
        d.add(gone).unwrap();
        d.add(soon).unwrap();
        assert!(d.by_fp(&[1; 32]).is_none());
        assert_eq!(d.by_fp(&[2; 32]).unwrap().id, "soon");
        assert_eq!(d.allow(), vec![B64(vec![2; 32])]);
        assert!(d.any_active());
        let back = Devices::load(tmp.path()).unwrap();
        assert_eq!(back.list.len(), 2);
        assert_eq!(back.by_id("gone").unwrap().expires_at, Some(now - 1));
        assert!(back.by_id("gone").unwrap().lapsed(now));
        d.remove("soon").unwrap();
        assert!(!d.any_active());
        // Never: not written at all, and an old record reads as never.
        let text = serde_json::to_string(&dev("a", 3)).unwrap();
        assert!(!text.contains("expires_at"), "{text}");
        assert!(!dev("a", 3).lapsed(u64::MAX));
    }

    #[test]
    fn expiry_and_names() {
        let mut d = dev("a", 1);
        assert!(!d.unused(100 + 90 * 86_400, 90));
        assert!(d.unused(101 + 90 * 86_400, 90));
        assert!(!d.unused(u64::MAX, 0));
        d.last_seen = Some(200 + 90 * 86_400);
        assert!(!d.unused(150 + 90 * 86_400, 90));
        assert_eq!(clean_name("  my\u{7}phone\n "), "myphone");
        assert_eq!(clean_name(&"x".repeat(60)).len(), 40);
        assert_eq!(clean_name("\n"), "device");
    }

    /// Bidi controls, zero-width and other format characters, separators,
    /// private use and noncharacters are dropped; ordinary names in any
    /// script, with punctuation and emoji, are kept as they are.
    #[test]
    fn names_lose_invisible_characters() {
        for (raw, want) in [
            ("Brandon\u{202E}s iPhone", "Brandons iPhone"),
            ("a\u{2066}b\u{2069}c\u{200B}d\u{200F}e\u{061C}f", "abcdef"),
            ("\u{FEFF}pad\u{00AD}\u{2028}\u{2029}", "pad"),
            ("tag\u{E0041}\u{E007F}s", "tags"),
            ("pua\u{E000}\u{F8FF}\u{F0000}\u{10FFFD}", "pua"),
            ("non\u{FDD0}\u{FFFE}\u{1FFFF}char", "nonchar"),
            ("\u{202E}\u{200B}", "device"),
        ] {
            assert_eq!(clean_name(raw), want, "{raw:?}");
        }
        for kept in [
            "Brandon's iPhone 15 (work)",
            "Ünïcødé — naïve café",
            "東京のiPad",
            "Телефон Анны",
            "هاتف أحمد",
            "फ़ोन",
            "📱 phone 🚀",
            "a-b_c.d,e!f?g@h#i&j",
        ] {
            assert_eq!(clean_name(kept), kept);
        }
        // A ZWJ sequence keeps its parts.
        assert_eq!(
            clean_name("\u{1F468}\u{200D}\u{1F469}"),
            "\u{1F468}\u{1F469}"
        );
        // Clipping counts what is kept.
        let long = format!("{}{}", "\u{200B}".repeat(50), "x".repeat(50));
        assert_eq!(clean_name(&long), "x".repeat(40));
    }
}
