const RECIPE_API = 1;
// The live-system policy: what the live session adds over the installed system
// (the rootfs below this overlay, which it never modifies). Each feature is
// stated once; the init backend in installed-system.rhai supplies the on-disk
// mechanism. Every live medium is the base system with no display manager;
// the builder adds the `network` group's tree (recipes/network.rhai and its
// deps, NetworkManager enabled by its own configuration) to this overlay
// beside what this recipe writes, so the live session brings up every
// interface.
const NEEDS = #{ inputs: #{ config: "file", shadow: "file", shell_ux: "file", live_help: "file", shutdown_cleanup: "file" }, outputs: #{ overlay: "directory" }, runtime: "minimal" };
const PACKAGE = #{ name: "live-overlay" };
import "installed-system.rhai" as system;

// The rendered guest file the builder passed as input `name`.
fn input(name) { read_file(INPUTS[name]) }

fn build(src, out) {
    // The `config` input is distro_builder's `LiveSession` (pipeline/overlay.rs),
    // serialized; the builder's types guarantee its values (init is "systemd" or
    // "openrc"). The guest files arrive rendered, each as its own input.
    let c = parse_json(read_file(INPUTS.config));
    // Consoles: the install screen on each console the variant lists, and
    // root logged in without asking on every other one.
    for console in c.consoles {
        if !system::all_consoles().contains(console) { throw "unsupported install console " + console; }
    }
    let gettys = [];
    for console in system::all_consoles() {
        let login = if c.consoles.contains(console) { c.launcher } else { "root" };
        gettys.push([console, login]);
    }
    system::consoles(out, c.init, gettys);
    // Root has no password; the issue text says so under its banner, and
    // that SSH is off and how to start it.
    put(out, "etc/issue",
        "\n" + c.os_name + " " + c.label + " - \\l\n\n" + c.hint + "\n" + c.ssh_hint + "\n\n", 0o644);
    put(out, "etc/shadow", system::root_password(input("shadow"), ""), 0o600);
    // The shell and its help.
    put(out, "etc/profile.d/20-live-shell.sh", input("shell_ux"), 0o644);
    put(out, "usr/local/bin/live-help", input("live_help"), 0o755);
    // Magic SysRq, and logs in RAM with a size cap.
    put(out, "etc/sysctl.d/50-live-sysrq.conf", "kernel.sysrq = 1\n", 0o644);
    put(out, "etc/fstab",
        "tmpfs /var/log tmpfs nosuid,nodev,noexec,size=64M,mode=0755 0 0\n", 0o644);
    // The live medium's log stays in memory: replace the installed system's
    // persistent journal drop-in with a volatile one.
    if c.init == "systemd" {
        put(out, "usr/lib/systemd/journald.conf.d/50-keep.conf",
            "[Journal]\nStorage=volatile\n", 0o644);
        // The live system has no /etc/ld.so.cache, so every start would open
        // all libraries on the medium to make one, with everything else waiting.
        // The loader finds libraries in /usr/lib64 without it; only folders
        // named in /etc/ld.so.conf.d need the cache.
        put(out, "usr/lib/systemd/system/ldconfig.service.d/50-live.conf",
            "[Unit]\nConditionDirectoryNotEmpty=/etc/ld.so.conf.d\n", 0o644);
    }
    // OpenRC's syslogd keeps its small packaged log here, not the installed
    // system's larger one, which would not fit.
    if c.init == "openrc" {
        put(out, "etc/conf.d/syslog", "SYSLOGD_OPTS=\"-t\"\n", 0o644);
    }
    // No services of its own: sshd is installed but off (live-help says how to
    // start it). Test media enable it through their test tree
    // (test-hooks.rhai), which only a test initramfs copies in.
    // Release the boot medium and its loop devices at shutdown.
    system::shutdown_hook(out, c.init, "live-shutdown-cleanup",
        input("shutdown_cleanup"), c.live_media_dir);
}
