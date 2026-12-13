//! Feeds arbitrary bytes to the OpenPGP key parser (#525, ADR 0010), checks
//! the file's unlock cost as an import does before any key derivation (#2030),
//! then reads each parsed key's info, exports it, and merges it with itself.
//! Nothing is unlocked: no seed's passphrase is tried. Any panic or hang is a
//! finding; a refused key is a correct answer.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(keys) = mailcrane_pgp::parse_keys(data) else {
        return;
    };
    let _ = mailcrane_pgp::check_unlock_cost(&keys);
    for key in keys {
        let _ = key.info();
        if let Ok(public) = key.public_key_bytes() {
            let _ = mailcrane_pgp::public_key_info(&public);
            let _ = mailcrane_pgp::public_armored(&public);
            let _ = mailcrane_pgp::merge_public(&public, &public);
        }
    }
});
