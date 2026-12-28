const RECIPE_API = 1;
// The test tree: what a test live medium adds to its live session, and
// release media never carry. recinit packs this tree into a test initramfs
// (`TinyConfig::test_hooks`), whose /init copies it into the live root; a
// release initramfs has no tree and no code to copy one. The builder renders
// it once per variant and passes it only to live products other than
// `release` (src/release.rs).
const NEEDS = #{ inputs: #{ config: "file", serial_profile: "file" }, outputs: #{ hooks: "directory" }, runtime: "minimal" };
const PACKAGE = #{ name: "test-hooks" };
import "installed-system.rhai" as system;

fn build(src, out) {
    // The `config` input is distro_builder's `TestHooks` (pipeline/overlay.rs),
    // serialized: the init system ("systemd" or "openrc") and the services the
    // test session starts (`TEST_SERVICES`, sshd).
    let c = parse_json(read_file(INPUTS.config));
    // The serial test protocol (recqemu's guest profile): on ttyS0 it turns
    // echo off, empties the prompt and prints the readiness marker.
    put(out, "etc/profile.d/99-serial-test.sh", read_file(INPUTS.serial_profile), 0o644);
    // sshd, which the harness logs in to with the key it injects. Its runtime
    // directory is the installed system's (installed-system.rhai `apply`).
    for service in c.services { system::enable(out, c.init, service); }
}
