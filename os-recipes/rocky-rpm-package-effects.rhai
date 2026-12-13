//! extends: package-effects.rhai
const RECIPE_API = 1;
// The RPM backend of the package-effects step for EmberOS: the composed
// tree of the base lock's Rocky Linux 10 RPMs, whose install scripts never
// ran, so `package_effects` does what they would have done, from the
// packages' own data where they ship it (`rpm-effects.rhai`, shared with
// the Fedora backend). The differences Rocky's packages make are in that
// shared module: /usr/sbin is a real directory, not Fedora's ghost link to
// bin; systemd carries systemd-sysusers and its factory PAM stack; there
// is no augenrules, which the shared audit step tolerates. The system
// recipe (`fedora-rpm-source-rootfs.rhai`, the RPM backend both upstreams
// share) configures the tree this publishes.
const NEEDS = #{ inputs: #{ composed: "directory" }, outputs: #{ tree: "file" }, memory_mib: 8192, storage_max_objects: 262144, timeout_secs: 14400 };
const PACKAGE = #{ name: "rocky-rpm-package-effects", description: "The locked Rocky Linux 10 RPM set with its packages' effects" };
import "sources/ember-rpm-lock.rhai" as lock;
import "rpm-effects.rhai" as rpm;

fn verify_inputs() {
    verify_composed(lock::packages());
}

fn unpack(root) {
    log("Copying the composed Rocky Linux " + lock::release() + " RPM set into the tree...");
    copy_composed(root);
}

fn package_effects(root) {
    rpm::package_effects(root);
}
