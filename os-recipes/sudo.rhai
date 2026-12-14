// sudo-rs (Rust) as the sudo of a base tree. The package-effects steps of
// LevitateOS and EmberOS call `make_default` on the tree of the locked packages:
//
//   /usr/bin/sudo       the sudo-rs program itself, root:root 4111
//   /usr/bin/sudoedit   a link to it; the program edits when called by this name
//   visudo              the visudo of sudo-rs, where the package had its own
//                       (/usr/bin on LevitateOS, /usr/sbin on EmberOS)
//   sudo-rs, visudo-rs  links beside them, the names other systems use
//
// sudo is a regular file, not a link: the installation tests and the update
// path read the mode of /usr/bin/sudo. From the distribution's `sudo` package
// stay the files sudo-rs works with (/etc/sudoers, /etc/sudoers.d,
// /etc/pam.d/sudo and sudo-i, the tmpfiles rule) and its licence. C sudo's
// programs, plugins, manual pages, translations, documentation and the settings
// only it reads (/etc/sudo.conf, /etc/sudo-ldap.conf) leave the tree, so there
// is one set-user-ID sudo.
import "system-files.rhai" as system;

fn configuration() { ["etc/sudoers", "etc/pam.d/sudo", "etc/pam.d/sudo-i"] }
fn c_sudo_settings() { ["etc/sudo.conf", "etc/sudo-ldap.conf"] }
// The folders whose files of the `sudo` package belong to the C programs (the
// links in .build-id name those programs).
fn c_sudo_dirs() {
    ["usr/bin/", "usr/sbin/", "usr/libexec/sudo/", "usr/share/doc/sudo/", "usr/share/locale/",
     "usr/share/man/", "usr/lib/.build-id/"]
}
// The folders that only C sudo's files are in.
fn c_sudo_own_dirs() { ["usr/libexec/sudo", "usr/share/doc/sudo"] }
// Upstream's manual pages and their other names.
fn manuals() { ["man8/sudo.8", "man8/visudo.8", "man5/sudoers.5"] }
fn manual_names() { [["man8/sudoedit.8", "sudo.8"], ["man8/sudo-rs.8", "sudo.8"], ["man8/visudo-rs.8", "visudo.8"]] }
fn license_dir() { "usr/share/licenses/sudo-rs" }

// The paths in the tree of the package `name` of the lock's `rows`, from the
// composed tree's owners.txt (a `<package> <path>` line for each file).
fn paths_of(owners, rows, name) {
    let locked = rows.filter(|row| row[0] == name);
    if locked.is_empty() { throw "the base lock has no package " + name; }
    let records = ("\n" + owners).split("\n" + locked[0][1] + " ");
    records.remove(0);
    records.map(|record| record.split("\n")[0])
}

fn program(root, payload, name, path, mode) {
    copy_file(join_path(payload, name), join_path(root, path));
    target_mode(root, path, mode);
    system::link(root, path + "-rs", name);
}

// `payload` is the output of sudo-rs.rhai, `notice` the third-party notice of
// the crates in the programs, `owners` the text of owners.txt and `rows` the
// base lock's packages.
fn make_default(root, payload, notice, owners, rows) {
    let sudo = paths_of(owners, rows, "sudo");
    let visudo = sudo.filter(|path| path == "usr/bin/visudo" || path == "usr/sbin/visudo");
    for path in configuration() + ["usr/bin/sudo"] {
        if !sudo.contains(path) || !is_file(join_path(root, path)) {
            throw "sudo-rs cannot take the place of sudo: the sudo package no longer puts /" + path + " into the tree (sudo.rhai)";
        }
    }
    if visudo.len() != 1 { throw "sudo-rs cannot take the place of sudo: the sudo package puts visudo at " + visudo + " (sudo.rhai)"; }

    for path in sudo {
        if c_sudo_settings().contains(path) || c_sudo_dirs().some(|dir| path.starts_with(dir)) { rm(join_path(root, path)); }
    }
    for dir in c_sudo_own_dirs() {
        let others = owners.split(" " + dir + "/").len() - 1 - sudo.filter(|path| path.starts_with(dir + "/")).len();
        if others != 0 { throw "another package has files in /" + dir + ", which goes with C sudo (sudo.rhai)"; }
        if exists(join_path(root, dir)) { rm(join_path(root, dir)); }
    }

    program(root, payload, "sudo", "usr/bin/sudo", 0o4111);
    program(root, payload, "visudo", visudo[0], 0o755);
    system::link(root, "usr/bin/sudoedit", "sudo");

    for page in manuals() {
        system::put(root, "usr/share/man/" + page, read_file(join_path(payload, basename(page))), 0o644);
    }
    for name in manual_names() { system::link(root, "usr/share/man/" + name[0], name[1]); }
    system::directory(root, license_dir(), 0o755);
    for file in ["COPYRIGHT", "LICENSE-APACHE", "LICENSE-MIT"] {
        system::put(root, license_dir() + "/" + file, read_file(join_path(payload, file)), 0o644);
    }
    system::put(root, license_dir() + "/THIRD-PARTY-LICENSES.txt", read_file(notice), 0o644);
    log("sudo, sudoedit and visudo are sudo-rs");
}
