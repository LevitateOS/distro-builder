// A module shared by the Fedora and Alpine package-effects recipes. It is kept out of
// system-files.rhai because it runs shell commands (shell_output), which would make every importer of system-files.rhai run in Ginux.

import "system-files.rhai" as system;

// The baseline rules written into a fresh /etc/audit/rules.d. The distro
// packages seed their own "audit off" sample there; that leaves auditd running
// without useful records. These rules watch authentication/configuration
// changes, module loads, clock changes, mounts and privileged executions without turning auditd into
// an unbounded syscall logger. `init` names the service files to watch: auditctl
// stops at the first rule it cannot load, and a watch in a folder that is not
// there is one.
fn baseline_rules(init) {
    let services = if init == "openrc" {
        "-w /etc/doas.conf -p wa -k scope\n" +
        "-w /etc/doas.d -p wa -k scope\n" +
        "-w /etc/init.d -p wa -k openrc\n" +
        "-w /etc/runlevels -p wa -k openrc\n" +
        "-w /etc/conf.d -p wa -k openrc\n" +
        "-w /etc/crontabs -p wa -k cron\n" +
        "-w /etc/periodic -p wa -k cron\n"
    } else {
        "-w /etc/gshadow -p wa -k identity\n" +
        "-w /etc/systemd/system -p wa -k systemd\n" +
        "-w /etc/systemd/user -p wa -k systemd\n"
    };
    // Setting the clock; adjtimex, which chronyd calls all the time, is not
    // recorded. Then mounts by a logged-in person as root; services mount at
    // every start. A string of its own: Rhai bounds the size of one expression.
    let clock_and_mounts =
        "-a always,exit -F arch=b64 -S settimeofday -k time-change\n" +
        "-a always,exit -F arch=b32 -S settimeofday,stime -k time-change\n" +
        "-a always,exit -F arch=b64 -S clock_settime -F a0=0x0 -k time-change\n" +
        "-a always,exit -F arch=b32 -S clock_settime,clock_settime64 -F a0=0x0 -k time-change\n" +
        "-a always,exit -F arch=b64 -S mount,umount2,move_mount,mount_setattr -F euid=0 -F auid>=1000 -F auid!=unset -k mounts\n" +
        "-a always,exit -F arch=b32 -S mount,umount,umount2,move_mount,mount_setattr -F euid=0 -F auid>=1000 -F auid!=unset -k mounts\n";
    "## LevitateOS baseline audit rules. See auditctl(8) and audit.rules(7).\n" +
    "-D\n" +
    "-b 8192\n" +
    "-f 1\n" +
    "--backlog_wait_time 60000\n" +
    "--loginuid-immutable\n" +
    "-w /etc/passwd -p wa -k identity\n" +
    "-w /etc/group -p wa -k identity\n" +
    "-w /etc/shadow -p wa -k identity\n" +
    "-w /etc/sudoers -p wa -k scope\n" +
    "-w /etc/sudoers.d -p wa -k scope\n" +
    "-w /etc/pam.d -p wa -k pam\n" +
    "-w /etc/security -p wa -k security\n" +
    "-w /etc/ssh/sshd_config -p wa -k sshd\n" +
    "-w /etc/ssh/sshd_config.d -p wa -k sshd\n" +
    services +
    "-w /etc/sysctl.d -p wa -k sysctl\n" +
    "-w /etc/modprobe.d -p wa -k modprobe\n" +
    "-w /etc/audit -p wa -k audit\n" +
    "-w /var/log/audit -p wa -k audit-log\n" +
    "-a always,exit -F arch=b64 -S init_module,finit_module,delete_module -F key=module-load\n" +
    "-a always,exit -F arch=b32 -S init_module,finit_module,delete_module -F key=module-load\n" +
    "-a always,exit -F arch=b64 -S execve,execveat -F euid=0 -F auid>=1000 -F auid!=unset -k root_exec\n" +
    "-a always,exit -F arch=b32 -S execve,execveat -F euid=0 -F auid>=1000 -F auid!=unset -k root_exec\n" +
    clock_and_mounts
}

// What audit's scriptlet does on a new install (it seeds the rules directory
// with the package's "audit off" sample when it is empty), and what augenrules
// would then write: the concatenated /etc/audit/audit.rules.
fn audit_rules_file(root, init) {
    let conf = join_path(root, "etc/audit/auditd.conf");
    let dir = join_path(root, "etc/audit/rules.d");
    if !is_file(conf) { return; }
    if !is_dir(dir) { system::directory(root, "etc/audit/rules.d", 0o750); }
    // The scriptlet's test (`ls` of the directory is empty): seed our baseline
    // rules instead of the package's "audit off" sample.
    if trim(shell_output("ls '" + dir + "'")) == "" {
        system::put(root, "etc/audit/rules.d/10-base.rules", baseline_rules(init), 0o640);
    }
    // The *.rules files in version order (sort -V), their contents joined as
    // cat joins them, with no newline added between files.
    let names = shell_output("cd '" + dir + "' && for f in *.rules; do [ -e \"$f\" ] && printf '%s\\n' \"$f\"; done | sort -V; true");
    let text = "";
    for name in names.split("\n") {
        if name != "" { text += read_file(join_path(dir, name)); }
    }
    // The awk of augenrules: empty and comment lines are dropped, the last
    // -D (alone on its line), -b and -f go first, the last -e goes last, and
    // every other line stays in order. A line is matched after its leading
    // white space but kept whole.
    let d = "";
    let b = "";
    let f = "";
    let e = "";
    let rest = [];
    for line in text.split("\n") {
        if line.ends_with("\r") { line = line.sub_string(0, line.len() - 1); }
        if line == "" { continue; }
        let at = 0;
        while at < line.len() && " \t\x0b\x0c\r".contains(line.sub_string(at, 1)) { at += 1; }
        let head = line.sub_string(at);
        if head.starts_with("#") { continue; }
        if head.starts_with("-e") { e = line; continue; }
        if head.starts_with("-D") && trim(head.sub_string(2)) == "" { d = line; continue; }
        if head.starts_with("-f") { f = line; continue; }
        if head.starts_with("-b") { b = line; continue; }
        rest.push(line);
    }
    let out = "## This file is automatically generated from /etc/audit/rules.d\n" + d + "\n" + b + "\n" + f + "\n";
    for line in rest { out += line + "\n"; }
    out += e + "\n";
    system::put(root, "etc/audit/audit.rules", out, 0o640);
}
