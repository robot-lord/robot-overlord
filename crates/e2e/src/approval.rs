//! The bytes the host's approval key signs (`docs/working/pairing-approval.md`,
//! "The approval key"; the layouts in `docs/working/e2e-protocol.md`,
//! "Signed transcripts and labels").
//!
//! Bytes only: no P-256 here. The plugin signs and verifies these with
//! `rlord_relay_proto::auth` (ECDSA P-256 over SHA-256, 64 bytes `r || s`).
//!
//! A grant admits one device: the approval key's signature over
//! [`Grant::signed_bytes`]. Its typing is a commitment ([`input_commit`]):
//! the device may type only while the host also holds the opening, so
//! deleting the opening switches typing off without a signature, and no
//! edit can switch it back on.

use crate::{sha256, transcript, Error, Result};

/// Label of a grant's signed bytes.
pub const GRANT_LABEL: &[u8] = b"rlord-approval/1 device";
/// Label of [`input_commit`].
pub const INPUT_LABEL: &[u8] = b"rlord-approval/1 input";

/// A SEC1 uncompressed P-256 public key's length.
pub const P256_PUBLIC_LEN: usize = 65;

/// Flag bit 0: the device declared its bound key is in hardware.
pub const FLAG_HARDWARE: u8 = 1;
/// Flag bit 1: the bound key needs the user's presence (B).
pub const FLAG_PRESENCE: u8 = 2;
/// Flag bit 2: an attestation (C) certified the bound key. Set by the host
/// alone, once it verified the attestation; never in a device's own flags
/// (`bound`).
pub const FLAG_ATTESTED: u8 = 4;
/// Every flag bit a grant may carry; the others are reserved and refused.
pub const GRANT_FLAGS: u8 = FLAG_HARDWARE | FLAG_PRESENCE | FLAG_ATTESTED;

/// The input commitment of a grant that can never type.
pub const NEVER_TYPES: [u8; 32] = [0; 32];

/// One device's grant: everything the approval key signs for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    /// The approval key's public key (SEC1 uncompressed).
    pub approval_public: [u8; 65],
    /// This host's X25519 static public key.
    pub host_static: [u8; 32],
    /// The host's relay pin: SHA-256 of the pinned relay's P-256 key.
    pub relay_pin: [u8; 32],
    /// The grant's serial (`devices.json`'s `next_serial` when it was made).
    pub serial: u64,
    /// The device's X25519 static public key.
    pub device_static: [u8; 32],
    /// SHA-256 of the device's P-256 relay key (`relay_fp`).
    pub device_relay_fp: [u8; 32],
    /// The device's bound key (SEC1 uncompressed); None: a software-key
    /// device.
    pub bound: Option<[u8; 65]>,
    /// `FLAG_*` bits. Any bit needs a bound key; `FLAG_ATTESTED` is set
    /// exactly when `attest` is.
    pub flags: u8,
    /// Unix seconds.
    pub paired_at: u64,
    /// Unix seconds its lifetime ends; None: never. `Some(0)` is refused
    /// (0 is how "never" is written).
    pub expires_at: Option<u64>,
    /// [`input_commit`] of the grant's opening, or [`NEVER_TYPES`].
    pub input_commit: [u8; 32],
    /// Digest of the attestation object (C); None before phase 7.
    pub attest: Option<[u8; 32]>,
    /// The device's name, as stored (already clipped by the host).
    pub name: String,
}

impl Grant {
    /// The bytes the approval key signs: [`GRANT_LABEL`], then each field
    /// as a `u16` big-endian length and its bytes, in the order of the
    /// struct. Refuses a grant no host should sign: reserved or
    /// inconsistent flags, `expires_at` of `Some(0)`, a key that is not
    /// SEC1 uncompressed, a name over 65 535 bytes.
    pub fn signed_bytes(&self) -> Result<Vec<u8>> {
        check_flags(self)?;
        check_sec1(&self.approval_public)?;
        if let Some(b) = &self.bound {
            check_sec1(b)?;
        }
        let expires = match self.expires_at {
            None => 0,
            Some(0) => return Err(Error::Format("grant expires_at 0 (0 means never)")),
            Some(t) => t,
        };
        let serial = self.serial.to_be_bytes();
        let paired_at = self.paired_at.to_be_bytes();
        let expires = expires.to_be_bytes();
        let bound: &[u8] = self.bound.as_ref().map_or(&[], |b| b.as_slice());
        let attest: &[u8] = self.attest.as_ref().map_or(&[], |a| a.as_slice());
        transcript(
            GRANT_LABEL,
            &[
                &self.approval_public,
                &self.host_static,
                &self.relay_pin,
                &serial,
                &self.device_static,
                &self.device_relay_fp,
                bound,
                &[self.flags],
                &paired_at,
                &expires,
                &self.input_commit,
                attest,
                self.name.as_bytes(),
            ],
        )
    }
}

fn check_flags(g: &Grant) -> Result<()> {
    if g.flags & !GRANT_FLAGS != 0 {
        return Err(Error::Format("grant flags: reserved bit"));
    }
    if g.flags != 0 && g.bound.is_none() {
        return Err(Error::Format("grant flags without a bound key"));
    }
    if (g.flags & FLAG_ATTESTED != 0) != g.attest.is_some() {
        return Err(Error::Format("grant attested flag and digest disagree"));
    }
    Ok(())
}

/// Only the encoding: the curve check is the verifier's
/// (`rlord_relay_proto::auth::check_public`).
pub(crate) fn check_sec1(key: &[u8; 65]) -> Result<()> {
    if key[0] != 4 {
        return Err(Error::Format("P-256 key: not SEC1 uncompressed"));
    }
    Ok(())
}

/// `SHA-256("rlord-approval/1 input" | serial (u64 big-endian) |
/// input_open)`: the commitment a grant signs; `input_open` (32 random
/// bytes, kept unsigned beside the grant) opens it.
pub fn input_commit(serial: u64, input_open: &[u8; 32]) -> [u8; 32] {
    sha256(&[INPUT_LABEL, &serial.to_be_bytes(), input_open])
}

/// Does `input_open` open this commitment? Never for [`NEVER_TYPES`].
pub fn input_opens(serial: u64, input_open: &[u8; 32], commit: &[u8; 32]) -> bool {
    *commit != NEVER_TYPES && input_commit(serial, input_open) == *commit
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(b: u8) -> [u8; 65] {
        let mut k = [b; 65];
        k[0] = 4;
        k
    }

    fn grant() -> Grant {
        Grant {
            approval_public: key(1),
            host_static: [2; 32],
            relay_pin: [3; 32],
            serial: 8,
            device_static: [4; 32],
            device_relay_fp: [5; 32],
            bound: Some(key(6)),
            flags: FLAG_HARDWARE | FLAG_PRESENCE | FLAG_ATTESTED,
            paired_at: 1_700_000_000,
            expires_at: Some(1_800_000_000),
            input_commit: input_commit(8, &[7; 32]),
            attest: Some([9; 32]),
            name: "phone".into(),
        }
    }

    #[test]
    fn layout_is_label_then_prefixed_fields() {
        let b = grant().signed_bytes().unwrap();
        assert!(b.starts_with(GRANT_LABEL));
        let mut rest = &b[GRANT_LABEL.len()..];
        let mut lens = Vec::new();
        while !rest.is_empty() {
            let n = u16::from_be_bytes([rest[0], rest[1]]) as usize;
            lens.push(n);
            rest = &rest[2 + n..];
        }
        assert_eq!(lens, [65, 32, 32, 8, 32, 32, 65, 1, 8, 8, 32, 32, 5]);
        let mut sw = grant();
        (sw.bound, sw.flags, sw.attest, sw.expires_at) = (None, 0, None, None);
        let b = sw.signed_bytes().unwrap();
        // Empty bound key and digest; "never" is eight zero bytes.
        let never = [0, 8, 0, 0, 0, 0, 0, 0, 0, 0];
        assert!(b.windows(never.len()).any(|w| w == never));
        assert_eq!(
            b.len(),
            GRANT_LABEL.len() + 13 * 2 + 65 + 32 * 5 + 8 * 3 + 1 + 5
        );
    }

    #[test]
    fn every_field_is_bound() {
        let base = grant().signed_bytes().unwrap();
        let edits: Vec<fn(&mut Grant)> = vec![
            |g| g.approval_public[64] ^= 1,
            |g| g.host_static[0] ^= 1,
            |g| g.relay_pin[0] ^= 1,
            |g| g.serial += 1,
            |g| g.device_static[0] ^= 1,
            |g| g.device_relay_fp[0] ^= 1,
            |g| g.bound.as_mut().unwrap()[64] ^= 1,
            |g| g.flags ^= FLAG_PRESENCE,
            |g| g.paired_at += 1,
            |g| g.expires_at = Some(1_800_000_001),
            |g| g.expires_at = None,
            |g| g.input_commit[0] ^= 1,
            |g| g.attest.as_mut().unwrap()[0] ^= 1,
            |g| g.name.push('!'),
        ];
        let mut seen = vec![base];
        for edit in edits {
            let mut g = grant();
            edit(&mut g);
            let b = g.signed_bytes().unwrap();
            assert!(!seen.contains(&b));
            seen.push(b);
        }
    }

    #[test]
    fn refuses_what_no_host_should_sign() {
        let bad: Vec<fn(&mut Grant)> = vec![
            |g| g.flags |= 8,
            |g| g.flags = 0x80 | FLAG_HARDWARE,
            |g| (g.bound, g.attest) = (None, None),
            |g| g.attest = None,
            |g| g.flags &= !FLAG_ATTESTED,
            |g| g.expires_at = Some(0),
            |g| g.approval_public[0] = 2,
            |g| g.bound.as_mut().unwrap()[0] = 3,
            |g| g.name = "x".repeat(65_536),
        ];
        for edit in bad {
            let mut g = grant();
            edit(&mut g);
            assert!(matches!(g.signed_bytes(), Err(Error::Format(_))), "{g:?}");
        }
        let mut g = grant();
        g.name = "x".repeat(65_535);
        assert!(g.signed_bytes().is_ok());
    }

    #[test]
    fn input_commitment() {
        let open = [7; 32];
        let c = input_commit(8, &open);
        assert!(input_opens(8, &open, &c));
        assert!(!input_opens(9, &open, &c));
        assert!(!input_opens(8, &[6; 32], &c));
        assert!(!input_opens(8, &open, &NEVER_TYPES));
        assert_ne!(c, input_commit(9, &open));
    }
}
