//! extends: package-effects.rhai
const RECIPE_API = 1;
// The RPM backend of the package-effects step for BLOODLOSS: the composed tree
// of BLOODLOSS's base lock Fedora RPMs, with their scripts' effects, Rust core
// utilities, and sudo-rs.
const NEEDS = #{ inputs: #{ composed: "directory", coreutils: "directory", coreutils_notice: "file", sudo: "directory", sudo_notice: "file", sudo_agent_mark: "file" }, outputs: #{ tree: "file" }, memory_mib: 8192, storage_max_objects: 262144, timeout_secs: 14400 };
const PACKAGE = #{ name: "bloodloss-rpm-package-effects", description: "BLOODLOSS's locked Fedora 45 RPM set with its packages' effects" };
import "sources/bloodloss-rpm-lock.rhai" as lock;
import "rpm-effects.rhai" as rpm;
import "core-utilities.rhai" as utilities;
import "sudo.rhai" as sudo;

fn verify_inputs() {
    verify_composed(lock::packages());
}

fn unpack(root) {
    log("Copying the composed Fedora " + lock::release() + " RPM set into the tree...");
    copy_composed(root);
}

fn package_effects(root) {
    rpm::package_effects(root);
    progress(0, 0, "package effects: core utilities");
    utilities::make_only(root, INPUTS.coreutils, INPUTS.coreutils_notice, read_file(composed_file("owners.txt")));
    progress(0, 0, "package effects: sudo");
    sudo::make_default(root, INPUTS.sudo, INPUTS.sudo_notice, read_file(composed_file("owners.txt")), lock::packages(), INPUTS.sudo_agent_mark);
}
