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
//
// It also puts the check of the person's AI mark (docs/ai-accounts.md) into
// sudo's PAM stack and sudoers (`agent_mark`).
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

// recagent-check, which the builder adds to these systems
// (pipeline/live_tools.rs).
fn agent_check() { "/usr/libexec/recagent/recagent-check" }
// Where recagent-launcher looks for the files below as this release ships them.
fn release_copies() { "usr/share/recagent" }

// The lines of the file `path` in the tree.
fn lines_of(root, path) {
    if !is_file(join_path(root, path)) { throw "sudo cannot be set up for the AI mark: there is no /" + path + " (sudo.rhai)"; }
    let lines = read_file(join_path(root, path)).split("\n");
    if !lines.is_empty() && lines[lines.len() - 1] == "" { lines.pop(); }
    lines
}

// The check of the person's AI mark (docs/ai-accounts.md, sections 4 and 11).
// Only sudo's own PAM file changes, never system-auth, which login and sshd
// include too.
//
// Authentication: a caller in a mark of an administrator needs no password.
// Where the program is missing (an older root with the newer shared /etc)
// pam_exec fails, `sufficient` ignores that and the password is asked, so that
// is safe.
//
// Session: pam_systemd would move the root process of a marked sudo into a
// session of its own, out of the mark and its kill switch (hole 4). For a
// caller in a mark `success=1` jumps over its line; for everybody else, and
// where the program is missing, the line runs. `include` cannot be jumped
// into, so system-auth's other session lines come from sudo-session. That puts
// pam_systemd before them, not among them. They set the limits, the keyring
// and the audit login uid of sudo's own process, which holds on either side of
// it; systemd asks for pam_systemd_home first, which only matters for a
// systemd-homed account, whose home sudo never has the password to unlock.
// The last two lines have the check note what a sudo in a mark leaves with
// systemd, for `recagent stop` (hole 7): once when the session opens and once when
// it closes. Whatever becomes of them, sudo goes on.
//
// The settings for marked processes are `sudoers`, scoped to the group
// agentmark (rpm-effects.rhai makes it): the person's own terminals keep
// sudo's memory.
fn agent_mark(root, sudoers) {
    let session = "";
    let skipped = 0;
    for line in lines_of(root, "etc/pam.d/system-auth") {
        let fields = line.split();
        if fields.is_empty() || (fields[0] != "session" && fields[0] != "-session") { continue; }
        if !fields.contains("pam_systemd.so") {
            session += line + "\n";
        } else if fields.len() == 3 && fields[1] == "optional" && fields[2] == "pam_systemd.so" {
            skipped += 1;
        } else {
            throw "sudo cannot be set up for the AI mark: system-auth has a pam_systemd session line that is not `optional` without options: " + line + " (sudo.rhai)";
        }
    }
    if skipped != 1 { throw "sudo cannot be set up for the AI mark: system-auth has " + skipped + " pam_systemd session lines, not one (sudo.rhai)"; }

    let text = "";
    let authenticates = false;
    let included = 0;
    for line in lines_of(root, "etc/pam.d/sudo") {
        let fields = line.split();
        let kind = if fields.is_empty() { "" } else { fields[0] };
        if !authenticates && (kind == "auth" || kind == "-auth") {
            text += "auth       sufficient   pam_exec.so quiet " + agent_check() + " auth\n";
            authenticates = true;
        }
        if (kind == "session" || kind == "-session") && fields.len() == 3 && fields[1] == "include" && fields[2] == "system-auth" {
            text += "session    [success=1 default=ignore] pam_exec.so quiet " + agent_check() + " session\n" +
                "session    optional     pam_systemd.so\n" +
                "session    include      sudo-session\n" +
                "session    [default=ignore] pam_exec.so quiet type=open_session " + agent_check() + " opened\n" +
                "session    [default=ignore] pam_exec.so quiet type=close_session " + agent_check() + " closed\n";
            included += 1;
        } else {
            text += line + "\n";
        }
    }
    if !authenticates || included != 1 {
        throw "sudo cannot be set up for the AI mark: /etc/pam.d/sudo has no auth line, or not one `session include system-auth` (sudo.rhai)";
    }

    let session_file = "#%PAM-1.0\n# system-auth's session lines without pam_systemd (see sudo).\n" + session;
    system::put(root, "etc/pam.d/sudo-session", session_file, 0o644);
    system::put(root, "etc/pam.d/sudo", text, 0o644);
    system::put(root, "etc/sudoers.d/agent-mark", read_file(sudoers), 0o440);
    // The same text where an update replaces it: recagent-launcher compares, and
    // says when /etc has something else (hole 14).
    system::directory(root, release_copies(), 0o755);
    system::put(root, release_copies() + "/sudo-session", session_file, 0o644);
    system::put(root, release_copies() + "/sudo", text, 0o644);
    system::put(root, release_copies() + "/agent-mark", read_file(sudoers), 0o644);
}

fn program(root, payload, name, path, mode) {
    copy_file(join_path(payload, name), join_path(root, path));
    target_mode(root, path, mode);
    system::link(root, path + "-rs", name);
}

// `payload` is the output of sudo-rs.rhai, `notice` the third-party notice of
// the crates in the programs, `owners` the text of owners.txt, `rows` the
// base lock's packages and `sudoers` sudo-rs/agent-mark.sudoers.
fn make_default(root, payload, notice, owners, rows, sudoers) {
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
    agent_mark(root, sudoers);
    log("sudo, sudoedit and visudo are sudo-rs");
}
