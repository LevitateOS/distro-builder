// Writing the system tree's files with their target metadata: the four file
// helpers the package-effects step uses. They are the same as the ones of
// the same name in `installed-system.rhai`, kept here so the package-effects
// step does not import the installed-system policy: its Recipe identity then
// covers the packages and the effects only, and an edit to the system
// configuration never reruns it. Change both copies together. sshd's settings
// (`sshd_hardening`) are here too, for both package backends.

fn put(root, path, content, mode) {
    let dest = join_path(root, path);
    mkdir(dirname(dest));
    write_file(dest, content);
    target_mode(root, path, mode);
}
fn link(root, path, target) {
    let dest = join_path(root, path);
    mkdir(dirname(dest));
    ln_force(target, dest);
}
fn directory(root, path, mode) {
    mkdir(join_path(root, path));
    target_mode(root, path, mode);
}
// One account's shadow line; the aging fields are the same for every account.
fn shadow_line(name, password) { name + ":" + password + ":20000:0:99999:7:::\n" }

// SSH is installed but off by default; these settings apply as soon as an
// administrator enables it. Password login is left at sshd's default, on (a
// fresh server may have no authorised key yet), so every setting of the
// administrator for it takes effect. `more` is the base distribution's own lines.
fn sshd_hardening(root, more) {
    let ssh = join_path(root, "etc/ssh");
    if !is_dir(ssh) { return; }
    let dir = join_path(ssh, "sshd_config.d");
    if !is_dir(dir) { directory(root, "etc/ssh/sshd_config.d", 0o755); }
    // sshd keeps the first value it reads, and files are read in the order of
    // their names: 45 sorts before 50-redhat.conf, so X11Forwarding no wins over
    // it, and after the 10- to 44- files an administrator adds, so theirs win.
    put(root, "etc/ssh/sshd_config.d/45-levitateos.conf",
        "# LevitateOS SSH hardening. sshd keeps the first value it reads, so a file of\n" +
        "# this directory that sorts before this one wins.\n" +
        "PermitRootLogin prohibit-password\n" +
        "KbdInteractiveAuthentication no\n" +
        "PermitEmptyPasswords no\n" +
        "X11Forwarding no\n" +
        "MaxAuthTries 4\n" +
        "LoginGraceTime 30\n" +
        "ClientAliveInterval 300\n" +
        "ClientAliveCountMax 2\n" + more, 0o600);
}
