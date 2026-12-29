//! extends: package-effects.rhai
const RECIPE_API = 1;
// The APK backend of the package-effects step. The composed input is the
// base tree (`alpine-apk-base-tree.rhai`: the base lock's APKs installed by
// the locked apk.static, without their scripts, and captured). The packages'
// scripts never ran, so `package_effects` does what they would have done.
// The Rust core utilities (`coreutils`, the output of `uutils-coreutils.rhai`)
// then take the place of the GNU ones (`core-utilities.rhai`).
// The system recipe (`alpine-live-source-rootfs.rhai`) configures the tree
// this publishes. The desktop lock (what the group recipes in recipes/ pin
// beyond the base) is read only for the commands it ships, which BusyBox
// leaves to them.
const NEEDS = #{ inputs: #{ composed: "directory", apks: "directory", coreutils: "directory", coreutils_notice: "file", sudo_agent_mark: "file" }, outputs: #{ tree: "file" }, memory_mib: 8192, storage_max_objects: 262144, timeout_secs: 14400, runtime: "minimal" };
const PACKAGE = #{ name: "alpine-apk-package-effects", description: "The locked Alpine APK set with its packages' effects" };
import "sources/acorn-apk-lock.rhai" as lock;
import "sources/acorn-apk-desktop-lock.rhai" as desktop_lock;
import "system-files.rhai" as system;
import "audit-rules.rhai" as audit;
import "core-utilities.rhai" as utilities;

fn apk_file(row) { join_path(INPUTS.apks, basename(row[2])) }

fn verify_inputs() {
    let apk_tools = lock::apk_tools();
    let files = [[apk_file(apk_tools), apk_tools]];
    for row in lock::packages() { files.push([apk_file(row), row]); }
    for entry in files {
        let file = entry[0];
        if !is_file(file) { throw "the apk inputs lack " + basename(file) + "; run the rootfs source preseed"; }
        verify_sha256(file, entry[1][3]);
    }
    // The composed input is the base tree: the base lock alone.
    verify_composed(lock::packages());
}

fn unpack(root) {
    copy_composed(root);
}

fn package_effects(root) {
    progress(0, 0, "package effects: busybox applets");
    busybox_applets(root, desktop_lock::commands());
    script_accounts(root);
    drop_stock_guest(root);
    pam_stack(root);
    agent_mark(root);
    // sshd.pam for the lockout and the session of an SSH login; port forwarding
    // as on the other systems (Alpine's own file, read later, turns it off).
    // BASH_ENV: a command sent over SSH runs in a bash that reads no profile,
    // so Recipe's profile.d script gives it the PATH of installed programs.
    system::sshd_hardening(root, "UsePAM yes\nAllowTcpForwarding yes\n" +
        "SetEnv BASH_ENV=/etc/profile.d/recipe.sh\n");
    // Marvell's firmware for switches and network processors, 72 of the
    // package's 78 MB; its WiFi and Bluetooth firmware stays.
    for path in ["prestera", "cpt*"] { rm(join_path(root, "lib/firmware/mrvl/" + path)); }
    progress(0, 0, "package effects: password dictionary (create-cracklib-dict)");
    password_dictionary(root);
    progress(0, 0, "package effects: hardware database (udevadm hwdb)");
    hardware_database(root);
    login_shells(root);
    progress(0, 0, "package effects: audit rules");
    audit_rules(root);
    progress(0, 0, "package effects: core utilities");
    utilities::make_default(root, INPUTS.coreutils, INPUTS.coreutils_notice, gnu_coreutils(root));
}

// Compile usr/lib/udev/hwdb.bin in the base image (matches rpm-effects.rhai)
// so the live ISO and base-only AcornOS have udev's hardware database before
// any Recipe system install runs root-effects.rhai.
fn hardware_database(root) {
    let tool = if is_file(join_path(root, "bin/udevadm")) { "bin/udevadm" }
               else if is_file(join_path(root, "sbin/udevadm")) { "sbin/udevadm" }
               else { return; };
    if !is_dir(join_path(root, "usr/lib/udev/hwdb.d")) { return; }
    let loader = join_path(root, "lib/ld-musl-x86_64.so.1");
    chmod(loader, 0o755);
    shell("'" + loader + "' --library-path '" + join_path(root, "lib") + ":" + join_path(root, "usr/lib") +
        "' '" + join_path(root, tool) + "' hwdb --update --usr --root='" + root + "'");
    if !is_file(join_path(root, "usr/lib/udev/hwdb.bin")) { throw "udevadm hwdb made no /usr/lib/udev/hwdb.bin"; }
    target_mode(root, "usr/lib/udev/hwdb.bin", 0o644);
}

// Speed and locale fixes for /etc/profile.d scripts:
// - debuginfod.sh (from libdebuginfod/elfutils) runs two find|xargs|cat|tr
//   pipelines on every `bash -lc` even when /etc/debuginfod does not exist.
// - 20locale.sh forces LC_COLLATE=C, overriding the user's /etc/locale.conf.
fn login_shells(root) {
    let dbg = join_path(root, "etc/profile.d/debuginfod.sh");
    if is_file(dbg) {
        let text = read_file(dbg);
        if !text.contains("[ -d /etc/debuginfod ]") {
            system::put(root, "etc/profile.d/debuginfod.sh", "[ -d /etc/debuginfod ] || return 0\n" + text, 0o644);
        }
    }
    let loc = join_path(root, "etc/profile.d/20locale.sh");
    if is_file(loc) {
        let text = read_file(loc);
        if text.contains("LC_COLLATE") {
            let out = "";
            for line in text.split("\n") {
                if line.contains("LC_COLLATE") { continue; }
                out += line + "\n";
            }
            system::put(root, "etc/profile.d/20locale.sh", out, 0o644);
        }
    }
}

// The paths of the GNU coreutils packages (coreutils, coreutils-env, ...),
// from apk's database in the tree: one paragraph for each package, in which an
// F: line names a folder and the R: lines after it the files in it.
fn gnu_coreutils(root) {
    let paths = [];
    for record in read_file(join_path(root, "lib/apk/db/installed")).split("\n\n") {
        if !record.contains("\nP:coreutils\n") && !record.contains("\nP:coreutils-") { continue; }
        let dir = "";
        for line in record.split("\n") {
            if line.starts_with("F:") { dir = line.sub_string(2); }
            else if line.starts_with("R:") { paths.push(join_path(dir, line.sub_string(2))); }
        }
    }
    paths
}

// The packages' PAM file `name` with the line `line` replaced by `lines`.
fn pam_edit(root, name, line, lines) {
    let path = "etc/pam.d/" + name;
    if !is_file(join_path(root, path)) { path = "usr/lib/pam.d/" + name; }
    if !is_file(join_path(root, path)) { throw "the locked packages lack /" + path; }
    let text = read_file(join_path(root, path));
    if text.split(line + "\n").len() != 2 { throw "/" + path + " no longer has the line `" + line + "`"; }
    // In /etc, which PAM reads before /usr/lib/pam.d, also for an include.
    system::put(root, "etc/pam.d/" + name, text.replace(line + "\n", lines), 0o644);
}

// Alpine's PAM stacks with what the RPM systems have (rpm-effects.rhai,
// pam_stack): five wrong passwords lock an account for 15 minutes, never root's;
// an empty password opens nothing; a new password has to pass pam_pwquality,
// which only warns root, and so the installer's chpasswd.
fn pam_stack(root) {
    for name in ["pam_faillock.so", "pam_pwquality.so", "pam_loginuid.so"] {
        if !is_file(join_path(root, "usr/lib/security/" + name)) { throw "the locked packages lack " + name; }
    }
    // Alpine's lines after pam_unix (pam_nologin, the desktop's keyrings) have to
    // run after a right password. So it jumps over the line that counts a wrong
    // one and ends the stack, and `sufficient`, which would end it too, is not used.
    let faillock = "deny=5 unlock_time=900\n";
    pam_edit(root, "base-auth", "auth required pam_unix.so nullok",
        "auth required pam_faillock.so preauth silent " + faillock +
        "auth [success=1 default=bad] pam_unix.so\n" +
        "auth [default=die] pam_faillock.so authfail " + faillock +
        "auth required pam_faillock.so authsucc " + faillock);
    pam_edit(root, "base-auth", "-auth optional pam_gnome_keyring.so",
        "-auth optional pam_recsecret.so\n");
    pam_edit(root, "base-account", "account required pam_unix.so",
        "account required pam_faillock.so\naccount required pam_unix.so\n");
    pam_edit(root, "base-password", "password required pam_unix.so nullok sha512 shadow",
        "password requisite pam_pwquality.so try_first_pass local_users_only retry=3 authtok_type=\n" +
        "password required pam_unix.so nullok sha512 shadow use_authtok\n");
    pam_edit(root, "base-password", "-password optional pam_gnome_keyring.so use_authtok",
        "-password optional pam_recsecret.so\n");
    pam_edit(root, "base-session", "-session optional pam_gnome_keyring.so auto_start",
        "-session optional pam_recsecret.so\n");
    // The audit login id and an isolated kernel session keyring (matching LevitateOS).
    let loginuid = "session   optional   pam_loginuid.so\n";
    let keyinit = "-session  optional   pam_keyinit.so force revoke\n";
    let include = "session   include    base-session";
    pam_edit(root, "login", include, loginuid + keyinit + include + "\n");
    include = "session   include   base-session";
    pam_edit(root, "sshd", include, loginuid + keyinit + include + "\n");
    // `su -` with the session of Alpine's su: base-session has pam_elogind, which
    // would take the root of an AI's `sudo su -` out of its mark (agent_mark).
    pam_edit(root, "su-l", "session  include    base-session", "session  include    base-session-noninteractive\n");
    // Explicit PAM file for passwd and fail-closed `other` (Alpine's packaged
    // /usr/lib/pam.d/other includes base-auth and allows unknown services).
    system::put(root, "etc/pam.d/passwd",
        "auth       include    base-auth\n" +
        "account    include    base-account\n" +
        "password   include    base-password\n", 0o644);
    system::put(root, "etc/pam.d/other",
        "auth       required   pam_deny.so\n" +
        "account    required   pam_deny.so\n" +
        "password   required   pam_deny.so\n" +
        "session    required   pam_deny.so\n", 0o644);
    // polkit's own file (in /usr/lib/pam.d) names pam_unix alone, so the
    // password window would neither count a wrong password nor honor a lock.
    system::put(root, "etc/pam.d/polkit-1",
        "auth       include    base-auth\n" +
        "account    include    base-account\n" +
        "password   include    base-password\n" +
        "session    include    base-session-noninteractive\n", 0o644);
    // OpenRC ignores polkit-tmpfiles.conf; pre-create /etc/polkit-1/rules.d
    // with the restrictive mode and owner polkit expects.
    if has_entry(root, "etc/group", "polkitd") {
        system::directory(root, "etc/polkit-1/rules.d", 0o750);
        target_owner(root, "etc/polkit-1/rules.d", "root", "polkitd");
    }
}

// What cracklib's trigger does: the dictionary pam_pwquality looks a new
// password up in, from the packages' word lists. Without it every new password
// of a person is refused. The pipeline is cracklib-format's.
fn password_dictionary(root) {
    let loader = join_path(root, "lib/ld-musl-x86_64.so.1");
    let words = join_path(root, "usr/share/cracklib");
    if !is_file(join_path(root, "usr/sbin/cracklib-packer")) || !is_file(join_path(words, "cracklib-words.gz")) {
        throw "the locked packages lack cracklib's packer or its word list";
    }
    chmod(loader, 0o755);
    let run = "'" + loader + "' --library-path '" + join_path(root, "lib") + ":" + join_path(root, "usr/lib") + "' '" + root;
    shell("set -o pipefail; export LC_ALL=C; " + run + "/bin/gzip' -cdf '" + words + "'/*.gz | grep -a -v '^#' | tr '[A-Z]' '[a-z]' | " +
        "tr -cd '\\n[:graph:]' | cut -c 1-1022 | grep -v '^$' | sort -u | " + run + "/usr/sbin/cracklib-packer' '" + words + "/pw_dict' >/dev/null");
    for part in ["hwm", "pwd", "pwi"] {
        let file = "usr/share/cracklib/pw_dict." + part;
        if !is_file(join_path(root, file)) { throw "cracklib-packer made no /" + file; }
        target_mode(root, file, 0o644);
    }
}

// The check of the person's AI mark in sudo-rs (docs/ai-accounts.md, section
// 15), and the accounts it needs. Alpine ships sudo-rs without a PAM file and
// with every rule commented out. The person's own sudo asks their password, as
// doas does. sudo.rhai has the same for the RPM systems and says what each line
// is for; here `base-session-noninteractive`, which Alpine's su has too, holds
// no pam_elogind that would take root out of the mark.
fn agent_mark(root) {
    let check = "/usr/libexec/recagent/recagent-check";
    let sudoers = read_file(join_path(root, "etc/sudoers"));
    for line in ["%wheel ALL=(ALL) ALL", "@includedir /etc/sudoers.d"] {
        if sudoers.split("\n# " + line + "\n").len() != 2 { throw "Alpine's /etc/sudoers no longer has the line `# " + line + "`"; }
        sudoers = sudoers.replace("\n# " + line + "\n", "\n" + line + "\n");
    }
    system::put(root, "etc/sudoers", sudoers, 0o440);
    // Match LevitateOS's execute-only setuid mode for sudo-rs (sudo.rhai).
    if is_file(join_path(root, "usr/bin/sudo")) { target_mode(root, "usr/bin/sudo", 0o4111); }
    for name in ["base-auth", "base-account", "base-password", "base-session-noninteractive"] {
        let file = join_path(root, "usr/lib/pam.d/" + name);
        if !is_file(file) { throw "linux-pam no longer has /usr/lib/pam.d/" + name; }
        if read_file(file).contains("elogind") { throw "/usr/lib/pam.d/" + name + " has pam_elogind, which would take the AI's root out of its mark"; }
    }
    let pam = "#%PAM-1.0\n" +
        "auth       sufficient   pam_exec.so quiet " + check + " auth\n" +
        "auth       include      base-auth\n" +
        "account    include      base-account\n" +
        "password   include      base-password\n" +
        "session    include      base-session-noninteractive\n" +
        "session    [default=ignore] pam_exec.so quiet type=open_session " + check + " opened\n" +
        "session    [default=ignore] pam_exec.so quiet type=close_session " + check + " closed\n";
    let login = "#%PAM-1.0\nauth       include      sudo\naccount    include      sudo\npassword   include      sudo\nsession    include      sudo\n";
    system::put(root, "etc/pam.d/sudo", pam, 0o644);
    system::put(root, "etc/pam.d/sudo-i", login, 0o644);
    system::directory(root, "etc/sudoers.d", 0o750);
    system::put(root, "etc/sudoers.d/agent-mark", read_file(INPUTS.sudo_agent_mark), 0o440);
    // recagent-launcher compares, and says when /etc has something else.
    system::directory(root, "usr/share/recagent", 0o755);
    system::put(root, "usr/share/recagent/sudo", pam, 0o644);
    system::put(root, "usr/share/recagent/agent-mark", read_file(INPUTS.sudo_agent_mark), 0o644);
    add_group(root, "agentmark", -1);
    // `recmcp events`, which recagent starts, runs as this and has no right.
    add_user(root, #{ name: "recagent-events", group: "", id: -1, gecos: "recmcp events", home: "/", shell: "/sbin/nologin" });
}

// Alpine has no augenrules, and its OpenRC script loads /etc/audit/audit.rules
// when that file exists. The tree therefore ships it generated from rules.d
// the same way as LevitateOS, giving the same "audit off" default. On
// AcornOS rules.d is not recompiled at boot.
fn audit_rules(root) {
    if !is_file(join_path(root, "usr/sbin/auditctl")) || !is_file(join_path(root, "etc/init.d/auditd")) { return; }
    audit::audit_rules_file(root, "openrc");
}

// Alpine's base layout (alpine-baselayout-data) ships a user `guest` (uid
// 405, group users, home /dev/null) that nothing in the base uses: no file is
// owned by it and no group lists it. The login screen's own `guest` account
// (recipes/login-screen.rhai ACCOUNTS: uid and gid 60600, home
// /run/reclogin/guest, as reclogind requires) is only made where no account of
// that name exists, so the stock one goes from the account files.
fn drop_stock_guest(root) {
    for file in [["etc/passwd", 0o644], ["etc/shadow", 0o640], ["etc/group", 0o644], ["etc/gshadow", 0o600]] {
        let path = join_path(root, file[0]);
        if !is_file(path) { continue; }
        let text = "";
        for line in read_file(path).split("\n") {
            if line == "" || line.starts_with("guest:") { continue; }
            let fields = line.split(":");
            // A group file's last field lists members; guest leaves every list.
            if file[0] == "etc/group" || file[0] == "etc/gshadow" {
                let last = fields.len() - 1;
                if last >= 3 && fields[last] != "" {
                    let kept = "";
                    for member in fields[last].split(",") {
                        if member == "guest" { continue; }
                        kept += if kept == "" { member } else { "," + member };
                    }
                    fields[last] = kept;
                    line = fields[0];
                    for i in 1..fields.len() { line += ":" + fields[i]; }
                }
            }
            text += line + "\n";
        }
        system::put(root, file[0], text, file[1]);
    }
}

// ---------------------------------------------------------------------------
// Accounts. apk keeps every installed package's scripts in
// lib/apk/db/scripts.tar.gz even when it runs none. The accounts their
// install scripts would add, with BusyBox's addgroup and adduser, are read
// from there and made in the tree's account files: every group first, then
// every user, then the memberships (`addgroup <user> <group>`). A command in
// a form this does not read stops the build, so no account is missed
// silently.
// ---------------------------------------------------------------------------

fn script_accounts(root) {
    let archive = join_path(root, "lib/apk/db/scripts.tar.gz");
    if !is_file(archive) { throw "apk left no scripts archive at /lib/apk/db/scripts.tar.gz"; }
    let dir = join_path(WORK, "apk-scripts");
    if is_dir(dir) { rm(dir); }
    mkdir(dir);
    extract_with_format(archive, dir, "tar.gz");
    let groups = [];
    let users = [];
    let members = [];
    let names = shell_output("ls '" + dir + "'").split("\n");
    let seen = 0;
    for name in names {
        seen += 1;
        progress(seen, names.len(), "package scripts read");
        let name = trim(name);
        if !(name.ends_with(".pre-install") || name.ends_with(".post-install")) { continue; }
        for command in account_commands(read_file(join_path(dir, name))) {
            let where = name + ": " + command;
            let words = command.split(" ");
            if words[0] == "addgroup" {
                let group = addgroup_args(words, where);
                if group.member != "" { members.push(group); } else { groups.push(group); }
            } else {
                let user = adduser_args(words, where);
                users.push(user);
                for group in user.groups { members.push(#{ member: user.name, name: group }); }
            }
        }
    }
    let accounts = groups.len() + users.len() + members.len();
    let made = 0;
    progress(0, accounts, "accounts");
    for group in groups { add_group(root, group.name, group.id); made += 1; progress(made, accounts, "accounts"); }
    for user in users { add_user(root, user); made += 1; progress(made, accounts, "accounts"); }
    for group in members { add_member(root, group.member, group.name); made += 1; progress(made, accounts, "accounts"); }
}

// The addgroup and adduser commands of a shell script's text, each as its
// words joined by single spaces: lines continued with a backslash are
// joined, comments are skipped, and a command ends at a redirection, `;`,
// `|`, `||` or `&&`.
fn account_commands(text) {
    let commands = [];
    let line = "";
    for part in text.split("\n") {
        if part.ends_with("\\") { line += part.sub_string(0, part.len() - 1) + " "; continue; }
        line += part;
        let words = shell_words(trim(line));
        line = "";
        if words.is_empty() || words[0].starts_with("#") { continue; }
        let start = -1;
        for i in 0..words.len() {
            if words[i] == "addgroup" || words[i] == "adduser" { start = i; break; }
        }
        if start < 0 { continue; }
        let command = "";
        for i in start..words.len() {
            let word = words[i];
            if word == ";" || word == "|" || word == "||" || word == "&&" || word.starts_with(">") || word.starts_with("2>") || word.starts_with("&>") { break; }
            if word.ends_with(";") {
                command += " " + word.sub_string(0, word.len() - 1);
                break;
            }
            command += " " + word;
        }
        commands.push(trim(command));
    }
    commands
}

// A shell line's words, with single and double quotes removed. A space
// inside quotes becomes "_" so the word stays whole (only a GECOS holds one;
// adduser_args turns it back).
fn shell_words(line) {
    let words = [];
    let word = "";
    let quote = "";
    let started = false;
    for c in line.chars() {
        let ch = "" + c;
        if quote != "" {
            if ch == quote { quote = ""; } else if ch == " " { word += "_"; } else { word += ch; }
        } else if ch == "\"" || ch == "'" {
            quote = ch;
            started = true;
        } else if ch == " " || ch == "\t" {
            if started { words.push(word); word = ""; started = false; }
        } else {
            word += ch;
            started = true;
        }
    }
    if started { words.push(word); }
    words
}

// `addgroup [-S] [-g GID] GROUP` (a group) or `addgroup USER GROUP` (a
// membership), as #{name, id, member}; id -1 is any free id.
fn addgroup_args(words, where) {
    let group = #{ name: "", id: -1, member: "" };
    let names = [];
    let i = 1;
    while i < words.len() {
        let word = words[i];
        if word == "-S" { }
        else if word == "-g" { i += 1; group.id = parse_int(words[i]); }
        else if word.starts_with("-") || word.contains("$") { throw "an addgroup this recipe does not read (" + where + ")"; }
        else { names.push(word); }
        i += 1;
    }
    if names.len() == 1 { group.name = names[0]; }
    else if names.len() == 2 { group.member = names[0]; group.name = names[1]; }
    else { throw "an addgroup this recipe does not read (" + where + ")"; }
    group
}

// `adduser -S [-D] [-H] [-h HOME] [-s SHELL] [-G GROUP] [-g GECOS] [-u UID]
// USER [GROUP]`, as #{name, id, group, home, shell, gecos, groups}. Without
// -G, BusyBox gives the user a group of its own name.
fn adduser_args(words, where) {
    let user = #{ name: "", id: -1, group: "", home: "", shell: "/sbin/nologin", gecos: "", groups: [] };
    let names = [];
    let i = 1;
    while i < words.len() {
        let word = words[i];
        let value = if i + 1 < words.len() { words[i + 1] } else { "" };
        if word == "-h" { user.home = value; i += 1; }
        else if word == "-s" { user.shell = value; i += 1; }
        else if word == "-G" { user.group = value; i += 1; }
        else if word == "-g" {
            // Recipe's replace returns the new string (it does not edit in place).
            user.gecos = value.replace("_", " ");
            i += 1;
        }
        else if word == "-u" { user.id = parse_int(value); i += 1; }
        else if boolean_flags(word, "SDH") { }
        else if word.starts_with("-") || word.contains("$") { throw "an adduser this recipe does not read (" + where + ")"; }
        else { names.push(word); }
        i += 1;
    }
    if names.is_empty() || names.len() > 2 { throw "an adduser this recipe does not read (" + where + ")"; }
    user.name = names[0];
    if names.len() == 2 { user.groups.push(names[1]); }
    if user.home == "" { user.home = "/home/" + user.name; }
    if user.gecos == "" { user.gecos = user.name; }
    user
}

// Whether `word` is one or more of the single-letter flags `letters`
// ("-S", "-SDH").
fn boolean_flags(word, letters) {
    if !word.starts_with("-") || word.len() < 2 { return false; }
    for c in word.sub_string(1).chars() {
        if !letters.contains(c) { return false; }
    }
    true
}

fn has_entry(root, file, name) {
    read_file(join_path(root, file)).split("\n").some(|line| line.starts_with(name + ":"))
}
// Whether `id` is taken in the account file `file` (etc/passwd or etc/group).
fn id_used(root, file, id) {
    read_file(join_path(root, file)).split("\n")
        .some(|line| line.split(":").len() >= 3 && parse_int(line.split(":")[2]) == id)
}
// The lowest id free in both account files (addgroup -S and adduser -S
// start at 100).
fn free_id(root) {
    let id = 100;
    while id_used(root, "etc/passwd", id) || id_used(root, "etc/group", id) { id += 1; }
    id
}
fn append(root, file, line, mode) {
    let text = read_file_or_empty(join_path(root, file));
    if text != "" && !text.ends_with("\n") { text += "\n"; }
    system::put(root, file, text + line + "\n", mode);
}
fn group_id(root, name) {
    for line in read_file(join_path(root, "etc/group")).split("\n") {
        if line.starts_with(name + ":") { return parse_int(line.split(":")[2]); }
    }
    throw "the rootfs has no group " + name;
}

// The group `name` with id `id` where it is free (-1: any free id).
fn add_group(root, name, id) {
    if has_entry(root, "etc/group", name) { return; }
    let gid = if id >= 0 && !id_used(root, "etc/group", id) { id } else { free_id(root) };
    append(root, "etc/group", name + ":x:" + gid + ":", 0o644);
}

// The user `user` (adduser_args), with a locked password; a user whose
// group has its own name takes the group's id where it is free.
fn add_user(root, user) {
    if has_entry(root, "etc/passwd", user.name) { return; }
    let group = user.group;
    if group == "" {
        group = user.name;
        add_group(root, group, user.id);
    }
    let gid = group_id(root, group);
    let uid = if user.id >= 0 && !id_used(root, "etc/passwd", user.id) { user.id }
        else if group == user.name && !id_used(root, "etc/passwd", gid) { gid }
        else { free_id(root) };
    append(root, "etc/passwd", user.name + ":x:" + uid + ":" + gid + ":" + user.gecos + ":" + user.home + ":" + user.shell, 0o644);
    append(root, "etc/shadow", trim(system::shadow_line(user.name, "!")), 0o640);
}

// `member` in the supplementary members of the group `name`.
fn add_member(root, member, name) {
    let text = "";
    let found = false;
    for line in read_file(join_path(root, "etc/group")).split("\n") {
        if line == "" { continue; }
        let fields = line.split(":");
        if fields.len() == 4 && fields[0] == name {
            found = true;
            let current = fields[3].split(",");
            if !current.contains(member) {
                line += if fields[3] == "" { member } else { "," + member };
            }
        }
        text += line + "\n";
    }
    if !found { throw "an install script adds " + member + " to the missing group " + name; }
    system::put(root, "etc/group", text, 0o644);
}

// BusyBox's applet links, from its own packaged inventory; files the
// full-size tools ship stay, and no link is made for a command in `taken`
// (what the desktop lock's packages ship, by their `cmd:` provides): a group
// recipe that installs the full-size tool (bc, unzip, partprobe, ...) must
// not find a base file in its place.
fn busybox_applets(root, taken) {
    let privileged = ["bin/mount", "bin/umount", "bin/su", "usr/bin/crontab",
        "usr/bin/passwd", "usr/bin/traceroute", "usr/bin/traceroute6", "usr/bin/vlock"];
    for path in read_file(join_path(root, "etc/busybox-paths.d/busybox")).split("\n") {
        path = trim(path);
        if path == "" { continue; }
        if !(path.starts_with("bin/") || path.starts_with("sbin/") ||
             path.starts_with("usr/bin/") || path.starts_with("usr/sbin/")) ||
             path.contains("..") {
            throw "invalid packaged BusyBox applet path: " + path;
        }
        let dest = join_path(root, path);
        if exists(dest) || taken.contains(basename(path)) { continue; }
        let program = if privileged.contains(path) { "bbsuid" } else { "busybox" };
        if !is_file(join_path(root, "bin/" + program)) { throw "missing BusyBox provider: " + program; }
        mkdir(dirname(dest));
        let prefix = if path.starts_with("usr/") { "../../bin/" }
                     else if path.starts_with("sbin/") { "../bin/" } else { "" };
        ln_force(prefix + program, dest);
    }
}
