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
// administrator enables it, without disabling password login (a fresh server
// may have no authorised key yet). `more` is the base distribution's own lines.
fn sshd_hardening(root, more) {
    let ssh = join_path(root, "etc/ssh");
    if !is_dir(ssh) { return; }
    let dir = join_path(ssh, "sshd_config.d");
    if !is_dir(dir) { directory(root, "etc/ssh/sshd_config.d", 0o755); }
    // sshd keeps the first value it reads, and the distro drop-ins start at 40;
    // this file must sort before them so X11Forwarding no wins over 50-redhat.conf.
    put(root, "etc/ssh/sshd_config.d/10-hardening.conf",
        "# LevitateOS SSH hardening. sshd_config includes this directory; this file is read first.\n" +
        "PermitRootLogin prohibit-password\n" +
        "PasswordAuthentication yes\n" +
        "KbdInteractiveAuthentication no\n" +
        "PermitEmptyPasswords no\n" +
        "X11Forwarding no\n" +
        "MaxAuthTries 4\n" +
        "LoginGraceTime 30\n" +
        "ClientAliveInterval 300\n" +
        "ClientAliveCountMax 2\n" + more, 0o600);
}
