use std::fs;

fn contains(binary: &[u8], needle: &[u8]) -> bool {
    binary.windows(needle.len()).any(|window| window == needle)
}

#[test]
fn actual_app_binary_contains_the_local_image_selector_only_in_debug() {
    let binary = fs::read(env!("CARGO_BIN_EXE_orka-bridge")).unwrap();
    // Cargo supplies the actual app target. Check its executable format, not
    // an unrelated message whose wording can change without changing this gate.
    #[cfg(windows)]
    assert!(binary.starts_with(b"MZ"));
    #[cfg(target_os = "macos")]
    assert!(binary.starts_with(&[0xcf, 0xfa, 0xed, 0xfe]));
    #[cfg(target_os = "linux")]
    assert!(binary.starts_with(b"\x7fELF"));
    assert_eq!(
        contains(&binary, b"BRIDGE_DEV_IMAGE_DIR"),
        cfg!(debug_assertions),
        "The local image selector must exist only in the debug app"
    );
    #[cfg(all(
        not(debug_assertions),
        any(
            all(windows, target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64")
        )
    ))]
    for hash in if cfg!(windows) {
        [
            "33b5308f425ea6f6c80396e928b1746789db5455460b9e327f01af92e1078634",
            "1959de8baae97c67c6a8cf6e2b25a1a024b00575a501816c07e264bc0db395e1",
            "4a44487bb3cfdc2be1d7697b8c71c97733d6ab2db62e6e6e8f1c6af9431ffd2e",
            "0a58477cda941a0e2336084344a61074bc359aa62a9b3d0f602b32286d11b59c",
        ]
    } else {
        [
            "2f01709baa76c4d008fba0afe67713c8a3fe36f28d339d2de0d05b66de9ccf0b",
            "61bab0bcf4b2b350fd4031ce90f46f7000c799dc6bb98891e498c9fa1a99dde8",
            "27f833e233753a0a601f3a6792dcd73e2f2c7c8bd30e00b837315c71c5996dcb",
            "257403b73004fa1105eacf8e4b08826f69550c863158eaac884063593dfab73a",
        ]
    } {
        let raw: Vec<u8> = (0..64)
            .step_by(2)
            .map(|index| u8::from_str_radix(&hash[index..index + 2], 16).unwrap())
            .collect();
        assert!(
            contains(&binary, hash.as_bytes()) || contains(&binary, &raw),
            "The supported release must carry its reviewed image/runtime pins"
        );
    }
}
