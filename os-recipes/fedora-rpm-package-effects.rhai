//! extends: package-effects.rhai
const RECIPE_API = 1;
// The RPM backend of the package-effects step: the composed tree of the
// base lock's Fedora RPMs, whose install scripts never ran, so
// `package_effects` does what they would have done, from the packages' own
// data where they ship it (`rpm-effects.rhai`). The system recipe
// (`fedora-rpm-source-rootfs.rhai`) configures the tree this publishes.
const NEEDS = #{ inputs: #{ composed: "directory" }, outputs: #{ tree: "file" }, memory_mib: 8192, storage_max_objects: 262144, timeout_secs: 14400 };
const PACKAGE = #{ name: "fedora-rpm-package-effects", description: "The locked Fedora 45 RPM set with its packages' effects" };
import "sources/levitate-rpm-lock.rhai" as lock;
import "rpm-effects.rhai" as rpm;

fn verify_inputs() {
    verify_composed(lock::packages());
}

fn unpack(root) {
    log("Copying the composed Fedora " + lock::release() + " RPM set into the tree...");
    copy_composed(root);
}

fn package_effects(root) {
    rpm::package_effects(root);
}
