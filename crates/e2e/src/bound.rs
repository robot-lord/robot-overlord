//! The bytes a device's bound key signs, and the attestation's client data
//! hash (`docs/working/pairing-approval.md`, "Hardware-bound device
//! identity"; the layouts in `docs/working/e2e-protocol.md`, "Signed
//! transcripts and labels").
//!
//! Bytes only: no P-256 here. The bound key is a P-256 key the device's
//! hardware holds (one per paired host); it signs only these three
//! transcripts, each a label then each field as a `u16` big-endian length
//! and its bytes, under ECDSA P-256 over SHA-256.
//!
//! A device's own flags (in `pair_bound`, the pair transcript and the
//! attestation hash) carry `FLAG_HARDWARE` and `FLAG_PRESENCE` only:
//! `FLAG_ATTESTED` is the host's to set in the grant once it verified the
//! attestation.

use crate::approval::{check_sec1, FLAG_HARDWARE, FLAG_PRESENCE};
use crate::{sha256, transcript, Error, Result};

/// Label of the pairing proof (`pair_bound.sig`).
pub const PAIR_LABEL: &[u8] = b"rlord-e2e/1 bound pair";
/// Label of the live-session proof (`hello.bound_sig`).
pub const LIVE_LABEL: &[u8] = b"rlord-e2e/1 bound live";
/// Label of a mailbox request's envelope signature.
pub const REQUEST_LABEL: &[u8] = b"rlord-e2e/1 bound request";
/// Label of the App Attest client data hash.
pub const ATTEST_LABEL: &[u8] = b"rlord-e2e/1 attest";

/// The flag bits a device may declare for its own bound key.
pub const DEVICE_FLAGS: u8 = FLAG_HARDWARE | FLAG_PRESENCE;

fn check_device_flags(flags: u8) -> Result<()> {
    if flags & !DEVICE_FLAGS != 0 {
        return Err(Error::Format("bound key flags: not the device's to set"));
    }
    Ok(())
}

/// What the bound key signs at pairing (`pair_bound`): the pairing
/// handshake's hash, the bound key, the device's relay key (SEC1
/// uncompressed, the one its `pair` frame named) and the device's flags.
pub fn pair_transcript(
    handshake_hash: &[u8; 32],
    bound: &[u8; 65],
    device_relay_key: &[u8; 65],
    flags: u8,
) -> Result<Vec<u8>> {
    check_device_flags(flags)?;
    check_sec1(bound)?;
    check_sec1(device_relay_key)?;
    transcript(
        PAIR_LABEL,
        &[handshake_hash, bound, device_relay_key, &[flags]],
    )
}

/// What the bound key signs in a live session's first frame
/// (`hello.bound_sig`): the reconnect handshake's hash and the bound key.
pub fn live_transcript(handshake_hash: &[u8; 32], bound: &[u8; 65]) -> Result<Vec<u8>> {
    check_sec1(bound)?;
    transcript(LIVE_LABEL, &[handshake_hash, bound])
}

/// What the bound key signs for a mailbox request's envelope: the
/// channel id and SHA-256 of the request's JSON bytes (`request`, exactly
/// the bytes the envelope carries in `signed`).
pub fn request_transcript(channel_id: &[u8; 16], request: &[u8]) -> Result<Vec<u8>> {
    transcript(REQUEST_LABEL, &[channel_id, &sha256(&[request])])
}

/// App Attest's `clientDataHash`: `SHA-256("rlord-e2e/1 attest" |
/// handshake hash | bound public key | flags)`, the pairing handshake's
/// hash and the device's own flags (as in [`pair_transcript`]). Every
/// part has a fixed length, so they are concatenated as they are.
pub fn attest_client_data_hash(
    handshake_hash: &[u8; 32],
    bound: &[u8; 65],
    flags: u8,
) -> Result<[u8; 32]> {
    check_device_flags(flags)?;
    check_sec1(bound)?;
    Ok(sha256(&[ATTEST_LABEL, handshake_hash, bound, &[flags]]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::FLAG_ATTESTED;

    fn key(b: u8) -> [u8; 65] {
        let mut k = [b; 65];
        k[0] = 4;
        k
    }

    #[test]
    fn layouts() {
        let hh = [1; 32];
        let p = pair_transcript(&hh, &key(2), &key(3), FLAG_HARDWARE).unwrap();
        let mut want = PAIR_LABEL.to_vec();
        for f in [&hh[..], &key(2), &key(3), &[FLAG_HARDWARE]] {
            want.extend_from_slice(&(f.len() as u16).to_be_bytes());
            want.extend_from_slice(f);
        }
        assert_eq!(p, want);
        let l = live_transcript(&hh, &key(2)).unwrap();
        assert_eq!(l.len(), LIVE_LABEL.len() + 2 + 32 + 2 + 65);
        let r = request_transcript(&[4; 16], b"{}").unwrap();
        assert_eq!(r.len(), REQUEST_LABEL.len() + 2 + 16 + 2 + 32);
        assert!(r.ends_with(&sha256(&[b"{}"])));
        let a = attest_client_data_hash(&hh, &key(2), FLAG_HARDWARE).unwrap();
        assert_eq!(a, sha256(&[ATTEST_LABEL, &hh, &key(2), &[FLAG_HARDWARE]]));
    }

    #[test]
    fn every_field_is_bound() {
        let (hh, hh2) = ([1; 32], [9; 32]);
        let f = FLAG_HARDWARE | FLAG_PRESENCE;
        let all = [
            pair_transcript(&hh, &key(2), &key(3), f).unwrap(),
            pair_transcript(&hh2, &key(2), &key(3), f).unwrap(),
            pair_transcript(&hh, &key(5), &key(3), f).unwrap(),
            pair_transcript(&hh, &key(2), &key(5), f).unwrap(),
            pair_transcript(&hh, &key(2), &key(3), FLAG_HARDWARE).unwrap(),
            live_transcript(&hh, &key(2)).unwrap(),
            live_transcript(&hh2, &key(2)).unwrap(),
            live_transcript(&hh, &key(5)).unwrap(),
            request_transcript(&[4; 16], b"{}").unwrap(),
            request_transcript(&[5; 16], b"{}").unwrap(),
            request_transcript(&[4; 16], b"{ }").unwrap(),
        ];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
        let a = attest_client_data_hash(&hh, &key(2), f).unwrap();
        assert_ne!(a, attest_client_data_hash(&hh2, &key(2), f).unwrap());
        assert_ne!(a, attest_client_data_hash(&hh, &key(5), f).unwrap());
        assert_ne!(a, attest_client_data_hash(&hh, &key(2), 0).unwrap());
    }

    #[test]
    fn refuses_flags_and_keys_that_are_not_the_devices() {
        let hh = [1; 32];
        for flags in [FLAG_ATTESTED, 8, 0x80] {
            assert!(pair_transcript(&hh, &key(2), &key(3), flags).is_err());
            assert!(attest_client_data_hash(&hh, &key(2), flags).is_err());
        }
        let mut bad = key(2);
        bad[0] = 3;
        assert!(pair_transcript(&hh, &bad, &key(3), 0).is_err());
        assert!(pair_transcript(&hh, &key(2), &bad, 0).is_err());
        assert!(live_transcript(&hh, &bad).is_err());
        assert!(attest_client_data_hash(&hh, &bad, 0).is_err());
    }
}
