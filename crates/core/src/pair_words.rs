//! The words the host's surfaces use for a device waiting to pair: the
//! CLI, the TUI's Devices screen and the notice. The page has the same
//! words in `crates/web/ui/src/views/Devices.tsx`. The code is the only
//! defence against a QR someone else scanned, so each prompt says the
//! device in the user's hand must show it (docs/architecture.md,
//! "Pairing is user-only and confirmed").

/// The device in the user's hand must show the code.
pub const MUST_MATCH: &str = "Your device must show the same code.";

/// What to do when it doesn't.
pub const OR_NO: &str =
    "If it shows another code or none, answer no: a different device scanned this.";

/// A six-digit code as two groups of three, as the device shows it.
pub fn spaced(code: &str) -> String {
    if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) {
        format!("{} {}", &code[..3], &code[3..])
    } else {
        code.to_string()
    }
}

/// The line for earlier tries on this code that failed (the pending
/// device's `failed`), or None for none.
pub fn failed(n: u64) -> Option<String> {
    match n {
        0 => None,
        1 => Some("1 earlier try with this code failed.".into()),
        n => Some(format!("{n} earlier tries with this code failed.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_and_the_failed_tries_read_plainly() {
        assert_eq!(spaced("123456"), "123 456");
        assert_eq!(spaced("12345"), "12345");
        assert_eq!(spaced("12345x"), "12345x");
        assert_eq!(failed(0), None);
        assert_eq!(
            failed(1).as_deref(),
            Some("1 earlier try with this code failed.")
        );
        assert_eq!(
            failed(2).as_deref(),
            Some("2 earlier tries with this code failed.")
        );
    }
}
