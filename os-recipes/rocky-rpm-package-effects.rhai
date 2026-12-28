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

// The line `change[0]` of the tree's `path` becomes `change[1]`.
fn replace_line(root, path, mode, change) {
    let text = read_file(join_path(root, path));
    let line = "\n" + change[0] + "\n";
    if text.split(line).len() != 2 { throw "/" + path + " no longer has the line `" + change[0] + "`"; }
    system::put(root, path, text.replace(line, "\n" + change[1] + "\n"), mode);
}

// A server keeps more audit history than audit's 40 MB, here up to 1000 MB,
// and auditd reports a full or failing disk to syslog and is not suspended.
fn audit_log(root) {
    for change in [
        ["max_log_file = 8", "max_log_file = 100"],
        ["num_logs = 5", "num_logs = 10"],
        ["admin_space_left_action = SUSPEND", "admin_space_left_action = SYSLOG"],
        ["disk_full_action = SUSPEND", "disk_full_action = SYSLOG"],
        ["disk_error_action = SUSPEND", "disk_error_action = SYSLOG"],
    ] {
        replace_line(root, "etc/audit/auditd.conf", 0o640, change);
    }
}

// A changed password is hashed with yescrypt, as Rocky Linux's login.defs
// names it for new accounts; pam_unix still checks older sha512 hashes.
fn password_hash(root) {
    replace_line(root, "etc/pam.d/system-auth", 0o644,
        ["password  sufficient pam_unix.so sha512 shadow try_first_pass",
         "password  sufficient pam_unix.so yescrypt shadow try_first_pass"]);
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
    audit_log(root);
    password_hash(root);
    progress(0, 0, "package effects: core utilities");
    utilities::make_default(root, INPUTS.coreutils, INPUTS.coreutils_notice, utilities::rpm_paths(read_file(composed_file("owners.txt"))));
    progress(0, 0, "package effects: sudo");
    sudo::make_default(root, INPUTS.sudo, INPUTS.sudo_notice, read_file(composed_file("owners.txt")), lock::packages(), INPUTS.sudo_agent_mark);
}
