//! extends: package-effects.rhai
const RECIPE_API = 1;
// The RPM backend of the package-effects step: the composed tree of the
// base lock's Fedora RPMs, whose install scripts never ran, so
// `package_effects` does what they would have done, from the packages' own
// data where they ship it (`rpm-effects.rhai`). The Rust core utilities
// (`coreutils`, the output of `uutils-coreutils.rhai`) then take the place of
// the GNU ones (`core-utilities.rhai`), and sudo-rs (`sudo`, the output of
// `sudo-rs.rhai`) the place of C sudo (`sudo.rhai`). The system recipe
// (`fedora-rpm-source-rootfs.rhai`) configures the tree this publishes.
const NEEDS = #{ inputs: #{ composed: "directory", coreutils: "directory", coreutils_notice: "file", sudo: "directory", sudo_notice: "file", sudo_agent_mark: "file" }, outputs: #{ tree: "file" }, memory_mib: 8192, storage_max_objects: 262144, timeout_secs: 14400 };
const PACKAGE = #{ name: "fedora-rpm-package-effects", description: "The locked Fedora 45 RPM set with its packages' effects" };
import "sources/levitate-rpm-lock.rhai" as lock;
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
    utilities::make_default(root, INPUTS.coreutils, INPUTS.coreutils_notice, utilities::rpm_paths(read_file(composed_file("owners.txt"))));
    progress(0, 0, "package effects: sudo");
    sudo::make_default(root, INPUTS.sudo, INPUTS.sudo_notice, read_file(composed_file("owners.txt")), lock::packages(), INPUTS.sudo_agent_mark);
}
