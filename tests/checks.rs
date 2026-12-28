//! Each test runs the signed binary in its own process, because a process can own only one VM.

use std::{process::Command, sync::Once};

const BINARY: &str = env!("CARGO_BIN_EXE_forkable-microvm");

/// Signs the binary once and runs it. Returns whether it succeeded, and what it printed.
fn run(args: &[&str]) -> (bool, String) {
    static SIGN: Once = Once::new();
    SIGN.call_once(|| {
        let entitlements = concat!(env!("CARGO_MANIFEST_DIR"), "/hypervisor.entitlements");
        let status = Command::new("codesign").args(["-s", "-", "-f", "--entitlements", entitlements, BINARY]).status();
        assert!(status.unwrap().success(), "codesign failed");
    });
    let out = Command::new(BINARY).args(args).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    print!("{text}");
    (out.status.success(), text)
}

/// Hosted CI runners are VMs themselves and may refuse to create one. Only there
/// may a VM test be skipped. On a real Mac a refusal is a failure.
fn no_vm() -> bool {
    let skip = std::env::var_os("CI").is_some() && !run(&["probe"]).0;
    if skip {
        eprintln!("SKIPPED: this machine cannot create a VM");
    }
    skip
}

fn passes(args: &[&str]) {
    let (ok, text) = run(args);
    assert!(ok && text.contains("PASS") && !text.contains("FAIL"), "{text}");
}

/// The planted bug: the fork hands out the memory itself, not a copy-on-write view.
fn leak_is_caught(args: &[&str]) {
    let (ok, text) = run(args);
    assert!(!ok, "the leak went unnoticed");
    for line in
        ["FAIL original does not see the write of actor 1", "FAIL copy 1 does not see the write of actor 0", "FAIL copy 1 does not see the write of actor 2"]
    {
        assert!(text.contains(line), "missing: {line}");
    }
}

#[test]
fn memory_and_registers_are_equal_right_after_a_fork() {
    if !no_vm() {
        passes(&["check"]);
    }
}

#[test]
fn guest_writes_stay_private() {
    if !no_vm() {
        passes(&["isolate"]);
    }
}

#[test]
fn a_planted_leak_is_caught_with_guest_writes() {
    if !no_vm() {
        leak_is_caught(&["isolate", "--leak"]);
    }
}

#[test]
fn copies_repeat_random_numbers_until_they_get_a_new_generation_id() {
    if !no_vm() {
        passes(&["rng"]);
    }
}

// The same memory hand-over without a VM. The host does the writes. This runs anywhere.

#[test]
fn memory_is_equal_after_a_hand_over_without_a_vm() {
    passes(&["check", "--no-vm"]);
}

#[test]
fn host_writes_stay_private_without_a_vm() {
    passes(&["isolate", "--no-vm"]);
}

#[test]
fn a_planted_leak_is_caught_without_a_vm() {
    leak_is_caught(&["isolate", "--no-vm", "--leak"]);
}
