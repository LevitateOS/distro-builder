//! extends: package-effects.rhai
const RECIPE_API = 1;
// The RPM backend of the package-effects step for EmberOS: the composed
// tree of the base lock's Rocky Linux 10 RPMs, whose install scripts never
// ran, so `package_effects` does what they would have done, from the
// packages' own data where they ship it (`rpm-effects.rhai`, shared with
// the Fedora backend). The differences Rocky's packages make are in that
// shared module: /usr/sbin is a real directory, not Fedora's ghost link to
// bin; systemd carries systemd-sysusers and its factory PAM stack; there
// is no augenrules, which the shared audit step tolerates. The Rust core
// utilities (`coreutils`, the output of `uutils-coreutils-build.rhai`) then take
// the place of the GNU ones (`core-utilities.rhai`), and sudo-rs (`sudo`, the
// output of `sudo-rs.rhai`) the place of C sudo (`sudo.rhai`).
// The system recipe (`fedora-rpm-source-rootfs.rhai`, the RPM backend both
// upstreams share) configures the tree this publishes.
const NEEDS = #{ inputs: #{ composed: "directory", coreutils: "directory", coreutils_notice: "file", sudo: "directory", sudo_notice: "file", sudo_agent_mark: "file" }, outputs: #{ tree: "file" }, memory_mib: 8192, storage_max_objects: 262144, timeout_secs: 14400 };
const PACKAGE = #{ name: "rocky-rpm-package-effects", description: "The locked Rocky Linux 10 RPM set with its packages' effects" };
import "sources/ember-rpm-lock.rhai" as lock;
import "rpm-effects.rhai" as rpm;
import "system-files.rhai" as system;
import "core-utilities.rhai" as utilities;
import "sudo.rhai" as sudo;

// Rocky Linux accounts created by package scriptlets rather than sysusers.d:
// libutempter's preinstall creates group utempter (gid 35); systemd's creates
// the systemd-oom user and group. The build never runs scriptlets, so declare
// them in a temporary sysusers file for rpm-effects to install, then remove it
// so the tree carries only the real package files.
fn scriptlet_accounts(root) {
    let file = "usr/lib/sysusers.d/zz-rocky-scriptlet-accounts.conf";
    system::put(root, file,
        "g utempter 35 -\n" +
        "g systemd-oom - -\n" +
        "u systemd-oom - systemd-oom / /sbin/nologin\n", 0o644);
    file
}

fn verify_inputs() {
    verify_composed(lock::packages());
}

fn unpack(root) {
    log("Copying the composed Rocky Linux " + lock::release() + " RPM set into the tree...");
    copy_composed(root);
}

fn package_effects(root) {
    let accounts = scriptlet_accounts(root);
    rpm::package_effects(root);
    rm(join_path(root, accounts));
    progress(0, 0, "package effects: core utilities");
    utilities::make_default(root, INPUTS.coreutils, INPUTS.coreutils_notice, utilities::rpm_paths(read_file(composed_file("owners.txt"))));
    progress(0, 0, "package effects: sudo");
    sudo::make_default(root, INPUTS.sudo, INPUTS.sudo_notice, read_file(composed_file("owners.txt")), lock::packages(), INPUTS.sudo_agent_mark);
}
