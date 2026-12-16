// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether a destination is well formed for its network (`ERR-InvalidDestination`).
//!
//! The check is of form only. Whether the issuing network will accept a mint to it is never
//! checked (`REQ-IN-9`).

use bezent_core::canonical_account;

/// The longest destination taken, in bytes.
const MAX_LEN: usize = 256;

/// Whether `address` is well formed for a network whose address format is `format`.
///
/// `ss58` takes exactly what the rest of bezent takes as an account of that format
/// (`bezent_core::canonical_account`, and the store's `issuing_account`): an SS58 address of a
/// 32-byte account under a one- or two-byte prefix, checksum verified, or `0x` and 64 hex digits.
/// Before, the ingress alone refused the hex form, which the store and the core accept (#173).
pub fn well_formed(format: &str, address: &str) -> bool {
    match format {
        "evm" => evm(address),
        "ss58" => canonical_account("ss58", address).is_some(),
        "opaque" => opaque(address),
        _ => false,
    }
}

/// `0x` and 20 bytes in hexadecimal. A mixed-case address carries the EIP-55 checksum, and is
/// well formed only when the checksum holds; an all-lower or all-upper one carries none.
fn evm(address: &str) -> bool {
    let well_formed = address.len() == 42
        && address.starts_with("0x")
        && address[2..].bytes().all(|b| b.is_ascii_hexdigit());
    if !well_formed {
        return false;
    }
    let hex = &address[2..];
    let has_lower = hex.bytes().any(|b| b.is_ascii_lowercase());
    let has_upper = hex.bytes().any(|b| b.is_ascii_uppercase());
    !(has_lower && has_upper) || eip55(hex)
}

/// Whether each letter of `hex` is upper case exactly when the matching nibble of the Keccak-256
/// of the lower-case address is 8 or more (EIP-55).
fn eip55(hex: &str) -> bool {
    use sha3::{Digest, Keccak256};
    let lower = hex.to_ascii_lowercase();
    let hash = Keccak256::digest(lower.as_bytes());
    hex.bytes().enumerate().all(|(i, b)| {
        let nibble = (hash[i / 2] >> (if i % 2 == 0 { 4 } else { 0 })) & 0x0f;
        !b.is_ascii_alphabetic() || b.is_ascii_uppercase() == (nibble >= 8)
    })
}

/// Anything printable, without spaces, of bounded length.
fn opaque(address: &str) -> bool {
    !address.is_empty()
        && address.len() <= MAX_LEN
        && address
            .chars()
            .all(|c| !c.is_whitespace() && !c.is_control())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Alice's well-known development account, generic Substrate prefix 42.
    const ALICE: &str = "5GrwvaEF5zXb26Fz9rcQpDWS57CtERHpNehXCPcNoHGKutQY";

    #[test]
    fn err_invalid_destination_ss58() {
        assert!(well_formed("ss58", ALICE));
        let mut tampered = ALICE.to_owned();
        tampered.replace_range(10..11, "x");
        assert!(!well_formed("ss58", &tampered));
        assert!(!well_formed(
            "ss58",
            "0x0000000000000000000000000000000000000001"
        ));
    }

    /// #173: the ingress takes an account of an `ss58` network in exactly the forms the core's
    /// canonical account (and so the store's declared list and `issuing_account`) takes.
    #[test]
    fn err_invalid_destination_ss58_agrees_with_the_canonical_account() {
        // Alice's public key, the account behind ALICE.
        const ALICE_HEX: &str =
            "0xd43593c715fdd31c61141abd04a99fd6822c8558854ccde39a5684e7a56da27d";
        let table: &[(&str, bool)] = &[
            (ALICE, true),
            (ALICE_HEX, true),
            (
                &ALICE_HEX.to_ascii_uppercase().replacen("0X", "0x", 1),
                true,
            ),
            // 63 and 65 hex digits, an EVM address, no prefix, a non-hex digit, empty.
            (&ALICE_HEX[..65], false),
            (&format!("{ALICE_HEX}0"), false),
            ("0x52908400098527886e0f7030069857d2e4169ee7", false),
            (&ALICE_HEX[2..], false),
            (&ALICE_HEX.replacen('d', "g", 1), false),
            ("", false),
        ];
        for (address, expected) in table {
            assert_eq!(well_formed("ss58", address), *expected, "{address}");
            assert_eq!(
                canonical_account("ss58", address).is_some(),
                *expected,
                "the core disagrees on {address}"
            );
        }
        assert_eq!(
            canonical_account("ss58", ALICE),
            canonical_account("ss58", ALICE_HEX),
            "both forms name the same account"
        );
    }

    #[test]
    fn err_invalid_destination_evm() {
        assert!(well_formed(
            "evm",
            "0x52908400098527886E0F7030069857D2E4169EE7"
        ));
        assert!(!well_formed("evm", "0x1234"));
        assert!(!well_formed(
            "evm",
            "0xZZ908400098527886E0F7030069857D2E4169EE7"
        ));
        assert!(!well_formed("evm", ALICE));
        // EIP-55: a mixed-case address whose checksum is wrong is malformed (a one-letter typo);
        // one written in a single case carries no checksum.
        assert!(!well_formed(
            "evm",
            "0x52908400098527886E0F7030069857D2E4169Ee7"
        ));
        assert!(well_formed(
            "evm",
            "0x52908400098527886e0f7030069857d2e4169ee7"
        ));
        assert!(well_formed(
            "evm",
            "0xde709f2102306220921060314715629080e2fb77"
        ));
        assert!(well_formed(
            "evm",
            "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359"
        ));
    }

    #[test]
    fn err_invalid_destination_opaque_and_unknown_formats() {
        assert!(well_formed("opaque", "acct-123"));
        assert!(!well_formed("opaque", "has space"));
        assert!(!well_formed("opaque", ""));
        assert!(!well_formed("unknown", "acct-123"));
    }
}
