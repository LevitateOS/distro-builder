// The installed-system policy, and the init backend it shares with the live
// overlay (`live-overlay.rhai` imports this module). The policy states each
// feature once; the backend functions, keyed on the init system ("systemd" or
// "openrc"), supply only the on-disk mechanism. This tree is also what
// recstrap installs and recab deploys.

// ---------------------------------------------------------------------------
// Files. Every mode is recorded in Recipe's target metadata. `put` is the
// engine's. link, directory and shadow_line have copies in `system-files.rhai` (the
// package-effects step's); change both together.
// ---------------------------------------------------------------------------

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
// `shadow` (the file's text) with root's password replaced.
fn root_password(shadow, password) {
    let result = "";
    let found = false;
    for line in shadow.split("\n") {
        if line.starts_with("root:") { result += shadow_line("root", password); found = true; }
        else if line != "" { result += line + "\n"; }
    }
    if !found { throw "the rootfs has no root shadow entry"; }
    result
}

// ---------------------------------------------------------------------------
// Init backend.
// ---------------------------------------------------------------------------

fn check_init(init) {
    if init != "systemd" && init != "openrc" { throw "unsupported init system: " + init; }
}

// The OpenRC runlevel a service belongs in: sysinit mounts /dev, /dev/pts
// and /dev/shm, then udev initializes devices for the services after it. The boot
// runlevel sets up the system, and shutdown stops it cleanly.
// Every other service goes in default.
fn openrc_runlevel(service) {
    let levels = #{
        devfs: "sysinit", dmesg: "sysinit", udev: "sysinit", "udev-trigger": "sysinit",
        "udev-settle": "sysinit", "dm-change": "sysinit",
        modules: "boot", sysctl: "boot", hostname: "boot", bootmisc: "boot", loopback: "boot", syslog: "boot",
        klogd: "boot", swap: "boot", "zram-swap": "boot", rfkill: "boot", "backlight-state": "boot",
        hwclock: "boot", seedrng: "boot", loadkeys: "boot",
        "recipe-system-setup": "boot",
        "ca-anchors": "boot", "mount-ro": "shutdown", killprocs: "shutdown", savecache: "shutdown", "unmount-settings": "shutdown"
    };
    let level = levels[service];
    if type_of(level) == "()" { "default" } else { level }
}

// Where the init keeps a service's definition, relative to the root.
fn service_file(init, service) {
    check_init(init);
    if init == "systemd" {
        if service.ends_with(".service") { "usr/lib/systemd/system/" + service }
        else { "usr/lib/systemd/system/" + service + ".service" }
    } else { "etc/init.d/" + service }
}

// Start `service` at boot.
fn enable(root, init, service) {
    let file = "/" + service_file(init, service);
    if init == "systemd" {
        link(root, "etc/systemd/system/multi-user.target.wants/" + basename(file), file);
    } else {
        link(root, "etc/runlevels/" + openrc_runlevel(service) + "/" + service, file);
    }
}

// The init system's own boot services. systemd brings up `lo` itself; OpenRC's
// `loopback` does (NetworkManager, when the `network` group is installed, leaves
// lo alone), so it owns loopback there. `swap` turns on the swap in fstab and
// `rfkill` keeps a radio off that was switched off; systemd does both itself.
fn base_services(init) {
    check_init(init);
    if init == "systemd" { [] }
    else { ["devfs", "dmesg", "udev", "udev-trigger", "modules", "sysctl", "hostname", "bootmisc", "loopback",
            "syslog", "klogd", "hwclock", "seedrng", "swap", "rfkill", "mount-ro", "killprocs"] }
}

// What every system runs, by its service names: time sync (chrony), the
// audit daemon, the D-Bus system bus and smartd, which puts a failing disk in
// the log. systemd starts D-Bus from its socket, which the RPM backend links.
// `-q never` keeps smartd running where no disk has SMART: the RPM packages
// pass it, and `fast_boot_shutdown` sets it for Alpine's init script. On
// OpenRC also BusyBox's crond, which runs root's crontab and with it
// /etc/periodic (the daily release notice, `recupdate-notice`, and the weekly
// TRIM are periodic jobs there; systemd runs them from timers).
// sshd is installed but starts only when the user enables it.
fn capability_services(init) {
    check_init(init);
    if init == "systemd" { ["chronyd", "auditd", "smartd"] } else { ["chronyd", "auditd", "smartd", "dbus", "crond"] }
}

// BusyBox's syslogd (OpenRC only; the journal's settings are below) keeps
// /var/log/messages and 5 older files of 10 MB each, and klogd, a boot
// service, puts the kernel's messages there.
fn syslog_size(root, init) {
    check_init(init);
    if init != "openrc" { return; }
    put(root, "etc/conf.d/syslog", "SYSLOGD_OPTS=\"-t -s 10240 -b 5\"\n", 0o644);
}

// The boot target: a desktop variant gets systemd's graphical.target
// (a desktop group recipe adds its display manager's display-manager.service
// alias, which graphical.target wants); a headless variant
// (`REC_DESKTOP=none`, EmberOS) gets multi-user.target, so no display
// manager is ever wanted. Busybox init's inittab (written by `consoles`)
// names OpenRC's runlevels itself.
fn boot_target(root, init) {
    check_init(init);
    if init == "systemd" {
        let target = if os_release_field("REC_DESKTOP") == "none" {
            "/usr/lib/systemd/system/multi-user.target"
        } else {
            "/usr/lib/systemd/system/graphical.target"
        };
        link(root, "etc/systemd/system/default.target", target);
    } else {
        // OpenRC's settings, each in place of its commented default: services
        // start in parallel; what they print at boot is kept in
        // /var/log/rc.log; and they, so every login too, may raise their
        // limit of open files as far as under systemd (the soft limit stays).
        let rc_conf = join_path(root, "etc/rc.conf");
        let text = if is_file(rc_conf) { read_file(rc_conf) } else { "" };
        for setting in [["#rc_parallel=\"NO\"", "rc_parallel=\"YES\""],
                        ["#rc_logger=\"NO\"", "rc_logger=\"YES\""],
                        ["#rc_ulimit=\"-u 30\"", "rc_ulimit=\"-Hn 524288\""]] {
            if ("\n" + text).contains("\n" + setting[1]) { continue; }
            text = if text.contains(setting[0]) { text.replace(setting[0], setting[1]) }
                else { text + "\n" + setting[1] + "\n" };
        }
        write_file(rc_conf, text);
    }
}

// The seat and session services any login needs: systemd's logind is part of
// systemd and polkit starts on D-Bus demand; OpenRC runs elogind (seats and
// sessions) and polkit as services.
fn seat_services(init) {
    check_init(init);
    if init == "systemd" { [] } else { ["elogind", "polkit"] }
}

// The login on each console. `gettys` is a list of [console, login]: login ""
// is a login prompt, "root" logs root in without asking, and a path runs that
// program as root in place of login. A serial login prompt runs only when
// the boot names the port as a console: systemd's getty generator starts it
// then; busybox init's line runs `serial-login`, which checks the same. No
// login starts on a serial port the kernel found no hardware behind (its
// /sys/class/tty type is 0); a port without that file keeps its login.
fn consoles(root, init, gettys) {
    check_init(init);
    if init == "systemd" {
        for getty in gettys { systemd_getty(root, getty[0], getty[1]); }
        put(root, "usr/lib/systemd/system/serial-getty@.service.d/50-port.conf",
            "[Service]\nExecCondition=/bin/sh -c '! grep -qx 0 /sys/class/tty/%I/type 2>/dev/null'\n", 0o644);
    } else {
        openrc_inittab(root, gettys);
    }
}
fn systemd_getty(root, console, login) {
    let serial = console.starts_with("ttyS");
    if serial && login == "" { return; }
    // Without autologin, systemd-logind spawns getty@tty2..6 on demand
    // (NAutoVTs=6); only tty1 needs an eager link at boot.
    if !serial && login == "" && console != "tty1" { return; }
    let unit = if serial { "serial-getty@" } else { "getty@" };
    let instance = "etc/systemd/system/" + unit + console + ".service";
    link(root, "etc/systemd/system/getty.target.wants/" + unit + console + ".service",
        "/usr/lib/systemd/system/" + unit + ".service");
    if login == "" { return; }
    let agetty = "-/sbin/agetty --autologin root";
    if login != "root" { agetty += " --login-program " + login; }
    if serial { agetty += " --keep-baud 115200,57600,38400,9600 %I vt100"; }
    else { agetty += " --noclear %I $TERM"; }
    put(root, instance + ".d/zz-autologin.conf", "[Service]\nExecStart=\nExecStart=" + agetty + "\n", 0o644);
}
// Busybox init's inittab: OpenRC's runlevels in order, and one getty per
// console. For installed systems (no autologin/launcher program), manage
// gettys through OpenRC instead of BusyBox `::respawn:` so `rec-power` +
// `openrc shutdown` stop them cleanly without BusyBox respawning them mid-shutdown
// (a new getty is one more process `killprocs` waits for).
fn openrc_inittab(root, gettys) {
    let all_plain = true;
    for getty in gettys {
        if getty[1] != "" { all_plain = false; }
    }
    let inittab = "::sysinit:/sbin/openrc sysinit\n::sysinit:/sbin/openrc boot\n";
    let root_login = "usr/local/libexec/root-login";
    let serial_login = "usr/local/libexec/serial-login";
    if all_plain {
        inittab += "::once:/sbin/openrc default\n::ctrlaltdel:/sbin/reboot\n::shutdown:/sbin/openrc shutdown\n";
        put(root, "etc/inittab", inittab, 0o644);
        let getty_init = "#!/sbin/openrc-run\ndescription=\"Getty login prompt\"\n\nport=\"${RC_SVCNAME#*.}\"\nsupervisor=\"supervise-daemon\"\ncommand=\"/sbin/getty\"\ncommand_args=\"38400 ${port} linux\"\n# A new prompt after every logout, without end; a shell ends on HUP, not on TERM.\nrespawn_delay=1\nrespawn_max=0\nrespawn_period=60\nretry=\"HUP/2/TERM/1/KILL/1\"\n\ndepend() {\n    after local\n    keyword -prefix\n}\n";
        put(root, "etc/init.d/getty", getty_init, 0o755);
        for getty in gettys {
            let console = getty[0];
            if console.starts_with("ttyS") {
                let sgetty = "#!/sbin/openrc-run\ndescription=\"Getty on a serial port the kernel line names as a console\"\n\nport=\"${RC_SVCNAME#*.}\"\nsupervisor=\"supervise-daemon\"\ncommand=\"/sbin/getty\"\ncommand_args=\"-L 115200 ${port} vt100\"\npidfile=\"/run/${RC_SVCNAME}.pid\"\nrespawn_delay=1\nrespawn_max=0\nrespawn_period=60\nretry=\"HUP/2/TERM/1/KILL/1\"\n\ndepend() {\n    after local\n    keyword -prefix\n}\n\nstart() {\n    grep -qx 0 \"/sys/class/tty/${port}/type\" 2>/dev/null && return 0\n    for arg in $(cat /proc/cmdline); do\n        case \"$arg\" in\n            console=\"${port}\"|console=\"${port}\",*) default_start; return ;;\n        esac\n    done\n    return 0\n}\n\nstop() {\n    [ -e \"$pidfile\" ] || return 0\n    default_stop\n}\n";
                put(root, "etc/init.d/serial-getty", sgetty, 0o755);
                link(root, "etc/init.d/serial-getty." + console, "serial-getty");
                link(root, "etc/runlevels/default/serial-getty." + console, "/etc/init.d/serial-getty." + console);
            } else {
                link(root, "etc/init.d/getty." + console, "getty");
                link(root, "etc/runlevels/default/getty." + console, "/etc/init.d/getty." + console);
            }
        }
        return;
    }
    for getty in gettys {
        let console = getty[0];
        let program = getty[1];
        if program == "root" { program = "/" + root_login; }
        if console.starts_with("ttyS") {
            inittab += console + "::respawn:/" + serial_login + " " + console;
            if program != "" { inittab += " " + program; }
            inittab += "\n";
            continue;
        }
        let line = console + "::respawn:/sbin/getty ";
        if program != "" { line += "-n -l " + program + " "; }
        line += "38400 " + console + " linux\n";
        inittab += line;
    }
    // The live system: the installer on a console starts after the services.
    inittab += "::wait:/sbin/openrc default\n::ctrlaltdel:/sbin/reboot\n::shutdown:/sbin/openrc shutdown\n";
    put(root, "etc/inittab", inittab, 0o644);
    if inittab.contains("/" + root_login) {
        put(root, root_login,
            "#!/bin/sh\n# getty runs this in place of login where root logs in without asking.\nexec /bin/login -f root\n",
            0o755);
    }
    if inittab.contains("/" + serial_login + " ") {
        let script = "#!/bin/sh\n# The login on serial port $1: program $2 where one is given, else a prompt\n";
        script += "# when the boot names the port as a console. Neither on a port of type 0.\n";
        script += "if ! grep -qx 0 \"/sys/class/tty/$1/type\" 2>/dev/null; then\n";
        script += "    [ -z \"${2:-}\" ] || exec /sbin/getty -L -n -l \"$2\" 115200 \"$1\" vt100\n";
        script += "    for arg in $(cat /proc/cmdline); do\n";
        script += "        case \"$arg\" in console=\"$1\"|console=\"$1\",*) exec /sbin/getty -L 115200 \"$1\" vt100 ;; esac\n";
        script += "    done\n";
        script += "fi\ntrap 'kill \"$p\" 2>/dev/null; exit 0' TERM INT HUP\nsleep 2147483647 & p=$!\nwait \"$p\"\n";
        put(root, serial_login, script, 0o755);
    }
}

// Login shells get LANG and the formats (LC_*) from etc/locale.conf. systemd reads
// the file itself. A name the file does not set stays out of the environment.
fn locale_env(root, init) {
    check_init(init);
    if init == "openrc" {
        put(root, "etc/profile.d/locale.sh",
            "[ -r /etc/locale.conf ] && . /etc/locale.conf && export LANG LC_TIME LC_NUMERIC LC_MONETARY LC_MEASUREMENT LC_PAPER LC_ADDRESS LC_NAME LC_TELEPHONE\n", 0o644);
    }
}

// /home is a link to var/home (homes below), and a terminal starts in the
// resolved folder, where bash does not show "~". An interactive shell there goes
// to the same folder by its name under $HOME. Alpine's non-login bash reads
// etc/bash, not profile.d.
fn home_prompt(root, init) {
    check_init(init);
    let script = "case $- in *i*)\n";
    script += "    case \"${PWD:-}\" in /var/home|/var/home/*)\n";
    script += "        if home_real=$(cd -P -- \"${HOME:-/nonexistent}\" 2>/dev/null && pwd -P) && [ \"$home_real\" != \"$HOME\" ]; then\n";
    script += "            case ${PWD:-} in \"$home_real\"|\"$home_real\"/*)\n";
    script += "                home_there=$HOME${PWD#\"$home_real\"}\n";
    script += "                if [ \"$home_there\" -ef \"$PWD\" ]; then cd -- \"$home_there\" 2>/dev/null || :; fi ;;\n";
    script += "            esac\n";
    script += "        fi\n";
    script += "        unset home_real home_there ;;\n";
    script += "    esac ;;\n";
    script += "esac\n";
    put(root, "etc/profile.d/home-prompt.sh", script, 0o644);
    if init == "openrc" { put(root, "etc/bash/home-prompt.sh", script, 0o644); }
}

// sshd's runtime directory /run/sshd. OpenRC's sshd service creates it.
fn sshd_runtime_dir(root, init) {
    check_init(init);
    if init == "systemd" {
        put(root, "etc/tmpfiles.d/sshd-local.conf", "d /run/sshd 0755 root root -\n", 0o644);
    }
}

// Installed systemd systems keep the system journal across restarts: a
// journald drop-in makes it persistent under /var/log/journal, the shared
// /var on A/B systems, so both roots see one log. The limits suit a small
// disk. The directory is owned root:systemd-journal with mode 2755, as
// systemd wants it, and a tmpfiles.d line keeps it so at boot; the live
// medium mounts tmpfs on /var/log and its overlay sets Storage=volatile.
fn persistent_journal(root, init) {
    check_init(init);
    if init != "systemd" { return; }
    let found = false;
    for line in read_file(join_path(root, "etc/group")).split("\n") {
        if line.starts_with("systemd-journal:") { found = true; }
    }
    if !found { throw "the installed system lacks the systemd-journal group"; }
    put(root, "usr/lib/systemd/journald.conf.d/50-keep.conf",
        "[Journal]\nStorage=persistent\nSystemMaxUse=500M\nSystemKeepFree=1G\n", 0o644);
    put(root, "usr/lib/tmpfiles.d/journald-keep.conf",
        "d /var/log/journal 2755 root systemd-journal -\n", 0o644);
    directory(root, "var/log/journal", 0o2755);
    target_owner(root, "var/log/journal", "root", "systemd-journal");
}

// Run `script` (the text of a shell script) at shutdown, before the init
// unmounts filesystems and before `mount` (a mount point) is unmounted.
fn shutdown_hook(root, init, name, script, mount) {
    check_init(init);
    if init == "systemd" {
        let program = "usr/local/sbin/" + name;
        put(root, program, script, 0o755);
        // The mount's unit name: the path with "-" escaped and "/" as "-".
        let mount_unit = mount.sub_string(1).replace("-", "\\x2d").replace("/", "-") + ".mount";
        // Stopping runs in reverse order: after the mount in start order is
        // before it at shutdown.
        let unit = "[Unit]\nDescription=" + name + "\nDefaultDependencies=no\n";
        unit += "After=multi-user.target " + mount_unit + "\n";
        unit += "Before=umount.target shutdown.target\nConflicts=shutdown.target umount.target\n\n";
        unit += "[Service]\nType=oneshot\nRemainAfterExit=yes\nExecStart=/bin/true\n";
        unit += "ExecStop=/" + program + "\n";
        put(root, "etc/systemd/system/" + name + ".service", unit, 0o644);
        link(root, "etc/systemd/system/multi-user.target.wants/" + name + ".service",
            "/etc/systemd/system/" + name + ".service");
    } else {
        // The local service runs local.d's *.stop scripts when it stops, which
        // is first at shutdown (it starts after every other service).
        put(root, "etc/local.d/" + name + ".stop", script, 0o755);
        enable(root, init, "local");
    }
}

// ---------------------------------------------------------------------------
// Installed-system policy: the base system. What a group recipe installs
// (recipes/, through Recipe) carries its own configuration; nothing here
// configures software above the base.
// ---------------------------------------------------------------------------

// Every console the system has: six virtual consoles and the serial console.
// Each has a login, on every system: a display manager a desktop group
// installs starts on a virtual console of its own.
fn all_consoles() { ["tty1", "tty2", "tty3", "tty4", "tty5", "tty6", "ttyS0"] }

// The value of `field` in the builder's `os_release` input (the REC_* fields
// are unquoted words).
fn os_release_field(field) {
    for line in read_file(INPUTS.os_release).split("\n") {
        if line.starts_with(field + "=") { return trim(line.sub_string(field.len() + 1)); }
    }
    throw "the os_release input has no " + field;
}

// The system's identity and distro profile (the REC_* fields the install
// tools read), from the contract: the builder's `os_release` input. The text
// goes to usr/lib/os-release and etc/os-release links to it, as os-release(5)
// lays out. LevitateOS has no packaged os-release (system-release is
// provided_elsewhere); AcornOS's packaged one has this same shape.
fn identity(root) {
    put(root, "usr/lib/os-release", read_file(INPUTS.os_release), 0o644);
    link(root, "etc/os-release", "../usr/lib/os-release");
}

// The OS's PRETTY_NAME from the builder's `os_release` input, for the login banner.
fn pretty_name() {
    for line in read_file(INPUTS.os_release).split("\n") {
        if line.starts_with("PRETTY_NAME=") {
            let name = line.sub_string(12);
            name = name.replace("\"", "");
            return name;
        }
    }
    throw "the os_release input has no PRETTY_NAME";
}

// What the image says about the licences of its software and where its source
// is: the builder's `licenses` input (src/source_offer.rs), the same written
// offer as the release's SOURCES.txt. The licence files the builder harvested
// (its `licence_files` input, src/licence_files.rs) are copied under
// usr/share/licenses byte for byte, and the texts it generated (its
// `license_texts` input, INDEX.txt: records "@@@ <path>" and the file's text,
// each ending in a newline and joined by one more) are written there. Both
// are empty on LevitateOS, whose packages carry their own licence files.
fn licenses(root) {
    for path in ["usr/share/doc", "usr/share/doc/levitate"] { directory(root, path, 0o755); }
    put(root, "usr/share/doc/levitate/LICENSES.txt", read_file(INPUTS.licenses), 0o644);
    let records = ("\n" + read_file(INPUTS.license_texts)).split("\n@@@ ");
    records.remove(0);
    if records.len() == 0 { return; }
    directory(root, "usr/share/licenses", 0o755);
    copy_tree_contents(INPUTS.licence_files, join_path(root, "usr/share/licenses"));
    for record in records {
        let end = record.index_of("\n");
        let path = record.sub_string(0, end);
        if path.contains("/") { directory(root, "usr/share/licenses/" + dirname(path), 0o755); }
        put(root, "usr/share/licenses/" + path, record.sub_string(end + 1), 0o644);
    }
}

// The setup program reads the distro profile from /etc/os-release, so it is
// installed as the builder rendered it (its `system_setup` input).
fn setup_program(root) {
    put(root, "usr/libexec/recipe-system-setup", read_file(INPUTS.system_setup), 0o755);
}

// The root effects recipe (the builder's `root_effects` input,
// os-recipes/root-effects.rhai): Recipe runs it after every system change to
// this root and writes what it makes as the reserved package system-effects
// (the whole-root caches package scripts would have rebuilt).
fn root_effects(root) {
    put(root, "usr/lib/recipe/effects.rhai", read_file(INPUTS.root_effects), 0o644);
}

// The wheel administrators' password-authenticated privilege rule, in the file
// the distro profile names (the builder's `admin_rule_file` and `admin_rule`
// inputs).
fn admin_rule(root) {
    let file = read_file(INPUTS.admin_rule_file).trim();
    let rule = read_file(INPUTS.admin_rule).trim() + "\n";
    // AcornOS's doas reads this file and then /etc/doas.d/*.conf, which starts
    // empty. Recipe's guard has no rule here: Recipe runs it through sudo,
    // which tells it who called.
    if file == "etc/doas.conf" { directory(root, "etc/doas.d", 0o750); }
    put(root, file, rule, 0o440);
}

// Root's login shell is bash, which recsetup also gives new users, and
// /etc/shells lists it (package scripts that would add it do not run).
fn bash_login(root) {
    let passwd = "";
    for line in read_file(join_path(root, "etc/passwd")).split("\n") {
        if line == "" { continue; }
        if line.starts_with("root:") {
            let fields = line.split(":");
            if fields.len() != 7 { throw "malformed root passwd entry: " + line; }
            fields[6] = "/bin/bash";
            line = fields[0];
            for i in 1..7 { line += ":" + fields[i]; }
        }
        passwd += line + "\n";
    }
    put(root, "etc/passwd", passwd, 0o644);
    let shells = read_file_or_empty(join_path(root, "etc/shells"));
    if !shells.split("\n").contains("/bin/bash") {
        if shells != "" && !shells.ends_with("\n") { shells += "\n"; }
        put(root, "etc/shells", shells + "/bin/bash\n", 0o644);
    }
}

// Home directories live under /var, which A/B installs mount from the shared
// STATE partition, so a change made in the other root (which replaces the
// root, not /var) keeps them. The image's /home is a symlink to var/home; accounts keep /home/<name>
// as their home, which resolves through it. /var/home is created here for
// mutable installs (/var on the root) and by recsetup for A/B installs.
fn homes(root) {
    rm(join_path(root, "home"));
    // Drop the package's directory metadata before replacing it with a link.
    target_finalize(root);
    link(root, "home", "var/home");
    directory(root, "var/home", 0o755);
}

// Release images have no machine password (personalization supplies it) and
// no machine identity (the first boot or recsetup makes one). Alpine's shadow
// is root:shadow 0640: its setgid unix_chkpwd checks a screen locker's
// password through the group. The RPM systems keep it to root.
fn lock_root(root, init) {
    check_init(init);
    let mode = if init == "openrc" { 0o640 } else { 0o600 };
    put(root, "etc/shadow", root_password(read_file(join_path(root, "etc/shadow")), "!"), mode);
    put(root, "etc/machine-id", "", 0o444);
}

// No hibernation: recinit's initramfs does not resume from a hibernation
// image, so logind (systemd) or elogind (OpenRC) does not offer it, and the
// desktops hide it. Suspend and lid close keep their defaults (suspend).
fn no_hibernation(root, init) {
    check_init(init);
    let dir = if init == "systemd" { "etc/systemd/sleep.conf.d/" } else { "etc/elogind/sleep.conf.d/" };
    put(root, dir + "10-no-hibernation.conf",
        "[Sleep]\nAllowHibernation=no\nAllowSuspendThenHibernate=no\nAllowHybridSleep=no\n", 0o644);
}

// No watchdog over a restart or shutdown on a desktop. systemd arms one for
// ten minutes and leaves it running, so the kernel's last words on the screen
// were "watchdog: watchdog0: watchdog did not stop!", which reads as a fault.
// A server (`REC_DESKTOP=none`) keeps it: nobody sits there to press reset.
// OpenRC arms none. The live medium starts from this system, so it has it too.
fn no_shutdown_watchdog(root, init) {
    check_init(init);
    if init != "systemd" || os_release_field("REC_DESKTOP") == "none" { return; }
    put(root, "usr/lib/systemd/system.conf.d/10-no-shutdown-watchdog.conf",
        "[Manager]\nRebootWatchdogSec=off\n", 0o644);
}

// Our QEMU guest agent, recguest (a rootfs tool the builder adds to every
// system), starts only when the machine has its virtio port: a systemd unit
// that udev starts when the port appears, and on OpenRC the `vm-guest-agents` wrapper, so real
// hardware shows no failed service. (spice-vdagent is the vm-guest group's.)
fn guest_agent(root, init) {
    check_init(init);
    if init == "openrc" {
        let agents = "#!/sbin/openrc-run\ndescription=\"Start the VM guest agent when the machine is a VM with its port\"\n\n";
        agents += "depend() {\n    need localmount\n    after udev-trigger reclogin\n}\n\nstart() {\n";
        // The port's link is udev's work, which nothing before this waits for.
        agents += "    [ -d /sys/class/virtio-ports ] && udevadm settle --timeout=10 --exit-if-exists=/dev/virtio-ports/org.qemu.guest_agent.0\n";
        agents += "    [ -e /dev/virtio-ports/org.qemu.guest_agent.0 ] || return 0\n";
        agents += "    start-stop-daemon --start --background --make-pidfile --pidfile /run/recguest.pid --stderr-logger \"logger -t recguest -p daemon.info\" --exec /usr/bin/recguest\n";
        agents += "}\n\nstop() {\n";
        agents += "    [ -f /run/recguest.pid ] && start-stop-daemon --stop --quiet --pidfile /run/recguest.pid\n";
        agents += "    return 0\n}\n";
        put(root, "etc/init.d/vm-guest-agents", agents, 0o755);
        enable(root, init, "vm-guest-agents");
        return;
    }
    put(root, "usr/lib/systemd/system/recguest.service",
        "[Unit]\nDescription=QEMU guest agent (recguest)\nConditionPathExists=/dev/virtio-ports/org.qemu.guest_agent.0\n\n[Service]\nExecStart=/usr/bin/recguest\n", 0o644);
    put(root, "usr/lib/udev/rules.d/60-recguest.rules",
        "SUBSYSTEM==\"virtio-ports\", ATTR{name}==\"org.qemu.guest_agent.0\", TAG+=\"systemd\", ENV{SYSTEMD_WANTS}+=\"recguest.service\"\n", 0o644);
}

// The user's own CAs. LevitateOS's trust store,
// /etc/pki/ca-trust/extracted, is generated from the release's bundle and the
// anchors, and an A/B boot starts again from the store the root ships: the
// installed initramfs removes the store from the stored settings, so a later
// release's bundle (a distrusted CA removed, a new one added) always takes
// effect. The anchors in /etc/pki/ca-trust/source/anchors are a setting and
// stay. This unit runs update-ca-trust early at every boot when that folder is
// not empty, so the store holds the user's CAs on top of the release's bundle
// before any service (the network, anything that makes a TLS connection)
// starts. The installed initramfs also removes the store's hash links in
// /etc/pki/tls/certs from the stored settings. When /etc is read-only (the
// settings are locked at this boot) the unit does not run: update-ca-trust
// could not write, and the root's own store is used.
//
// In AcornOS's /etc/ssl/certs the installed initramfs removes only what
// update-ca-certificates makes (ca-certificates.crt, the ca-cert-*.pem,
// ca-local-*.pem and hash links) from the stored settings; a person's own files
// there stay. Alpine's folder for local CAs, /usr/local/share/ca-certificates,
// is on the locked root, so ours is /etc/ca-certificates/local, and an
// update.d hook makes update-ca-certificates (from the desktop-libs group) take
// it in. The `ca-anchors` service runs that at boot.
fn ca_anchors(root, init) {
    check_init(init);
    if init == "openrc" { openrc_ca_anchors(root, init); return; }
    if !is_file(join_path(root, "usr/bin/update-ca-trust")) {
        throw "the installed system lacks /usr/bin/update-ca-trust, which adds the user's CA anchors at boot";
    }
    let unit = "[Unit]\nDescription=Add the local CA anchors to the trust store\n";
    unit += "ConditionDirectoryNotEmpty=/etc/pki/ca-trust/source/anchors\nConditionPathIsReadWrite=/etc\n";
    unit += "DefaultDependencies=no\nAfter=local-fs.target\n";
    unit += "Before=sysinit.target network-pre.target network-online.target shutdown.target\nConflicts=shutdown.target\n\n";
    unit += "[Service]\nType=oneshot\nRemainAfterExit=yes\nExecStart=/usr/bin/update-ca-trust extract\n\n";
    unit += "[Install]\nWantedBy=sysinit.target\n";
    put(root, "usr/lib/systemd/system/ca-trust-anchors.service", unit, 0o644);
    link(root, "etc/systemd/system/sysinit.target.wants/ca-trust-anchors.service",
        "/usr/lib/systemd/system/ca-trust-anchors.service");
}

fn openrc_ca_anchors(root, init) {
    directory(root, "etc/ca-certificates/local", 0o755);
    // Runs after the bundle is written and, by its name, before `certhash`
    // makes the hash links.
    let hook = "#!/bin/sh\n# Add the CAs in /etc/ca-certificates/local to the trust store.\n";
    hook += "rm -f /etc/ssl/certs/ca-local-*.pem\n";
    hook += "for crt in /etc/ca-certificates/local/*.crt; do\n";
    hook += "    [ -f \"$crt\" ] || continue\n";
    hook += "    if ! grep -q 'BEGIN CERTIFICATE' \"$crt\"; then echo \"$crt is not a PEM certificate, skipped\" >&2; continue; fi\n";
    hook += "    cat \"$crt\" >>/etc/ssl/certs/ca-certificates.crt\n";
    hook += "    [ -z \"$(tail -c 1 \"$crt\")\" ] || echo >>/etc/ssl/certs/ca-certificates.crt\n";
    hook += "    name=${crt##*/}\n    ln -sf \"$crt\" \"/etc/ssl/certs/ca-local-${name%.crt}.pem\"\ndone\n";
    put(root, "etc/ca-certificates/update.d/00-local", hook, 0o755);
    let service = "#!/sbin/openrc-run\ndescription=\"Add the local CA anchors to the trust store\"\n\n";
    service += "depend() {\n    need localmount\n    before net\n}\n\n";
    // Nothing to do without a certificate, without the program (no
    // desktop-libs group) or with the settings locked (/etc read-only; `touch`
    // finds that out, as busybox's `[ -w ]` says yes to root all the same).
    service += "start() {\n    set -- /etc/ca-certificates/local/*.crt\n";
    service += "    [ -e \"$1\" ] && [ -x /usr/sbin/update-ca-certificates ] || return 0\n";
    service += "    touch /etc/ssl/certs 2>/dev/null || return 0\n";
    service += "    ebegin \"Adding the local CA anchors\"\n    /usr/sbin/update-ca-certificates\n    eend $?\n}\n";
    put(root, "etc/init.d/ca-anchors", service, 0o755);
    enable(root, init, "ca-anchors");
}

// Time sync does not poll Fedora's NTP pool: chrony's shipped configuration
// names it, which would tell Fedora's pool operators every installed
// system's address and clock. Our own pool name asks the upstream pool
// instead. systemd only: the RPM chrony ships this configuration.
fn chrony_pools(root, init) {
    check_init(init);
    if init != "systemd" { return; }
    let path = join_path(root, "etc/chrony.conf");
    if !is_file(path) { return; }
    let text = read_file(path);
    if text.contains("fedora.pool.ntp.org") {
        put(root, "etc/chrony.conf", text.replace("fedora.pool.ntp.org", "pool.ntp.org"), 0o644);
    }
}

// Compressed RAM swap: a zstd zram device, sized at the smaller of RAM and
// 8 GiB and used before any disk swap (priority 100). On systemd
// zram-generator makes it from this configuration at every boot, so the file
// alone enables it; nothing links a unit. OpenRC has our own service.
// Hibernation stays off, so swap is only memory pressure relief, never resume.
fn zram_swap(root, init) {
    check_init(init);
    if init == "openrc" {
        let service = "#!/sbin/openrc-run\n";
        service += "description=\"Compressed swap in RAM\"\n";
        service += "\n";
        service += "depend() {\n";
        service += "    after modules\n";
        service += "    keyword -lxc -docker -podman\n";
        service += "}\n";
        service += "\n";
        service += "start() {\n";
        service += "    ebegin \"Turning on compressed swap in RAM\"\n";
        service += "    size=$(awk '/^MemTotal:/ { print ($2 < 8388608 ? $2 : 8388608) }' /proc/meminfo)\n";
        service += "    if dev=$(zramctl --find --size \"${size}KiB\" --algorithm zstd); then\n";
        service += "        if mkswap \"$dev\" >/dev/null && swapon -p 100 \"$dev\"; then\n";
        service += "            echo \"$dev\" >/run/zram-swap\n";
        service += "        else\n";
        service += "            zramctl --reset \"$dev\"\n";
        service += "        fi\n";
        service += "    fi\n";
        service += "    [ -s /run/zram-swap ] || ewarn \"There is no compressed swap\"\n";
        service += "    eend 0\n";
        service += "}\n";
        service += "\n";
        service += "stop() {\n";
        service += "    [ -s /run/zram-swap ] || return 0\n";
        service += "    read -r dev </run/zram-swap\n";
        service += "    # The swap service may have turned it off already.\n";
        service += "    swapoff \"$dev\" 2>/dev/null\n";
        service += "    zramctl --reset \"$dev\" && rm -f /run/zram-swap\n";
        service += "    return 0\n";
        service += "}\n";
        put(root, "etc/init.d/zram-swap", service, 0o755);
        enable(root, init, "zram-swap");
        return;
    }
    if !is_file(join_path(root, "usr/lib/systemd/system-generators/zram-generator")) {
        throw "the installed system lacks zram-generator, which provides the zram swap device";
    }
    put(root, "usr/lib/systemd/zram-generator.conf",
        "[zram0]\nzram-size = min(ram, 8192)\ncompression-algorithm = zstd\nswap-priority = 100\n",
        0o644);
}

// Weekly TRIM of every mounted filesystem that supports it: on systemd
// util-linux's own timer, enabled the way recupdate-notice's timer is; on
// OpenRC a job of BusyBox's crond, which never makes up for a missed time.
fn trim_timer(root, init) {
    check_init(init);
    if init == "openrc" {
        let job = "#!/bin/sh\n";
        job += "# Weekly TRIM. An hourly job, so that a computer that is off at night gets it too.\n";
        job += "[ -z \"$(find /var/lib/fstrim.stamp -mtime -7 2>/dev/null)\" ] || exit 0\n";
        job += "/sbin/fstrim -a\n";
        job += "touch /var/lib/fstrim.stamp\n";
        put(root, "etc/periodic/hourly/fstrim", job, 0o755);
        return;
    }
    if !is_file(join_path(root, "usr/lib/systemd/system/fstrim.timer")) {
        throw "the installed system lacks fstrim.timer, which trims mounted filesystems weekly";
    }
    let wants = join_path(root, "etc/systemd/system/timers.target.wants/fstrim.timer");
    mkdir(dirname(wants));
    ln_force("/usr/lib/systemd/system/fstrim.timer", wants);
}

// What systemd brings to the other systems by itself, for OpenRC.
fn openrc_parity(root, init) {
    check_init(init);
    if init != "openrc" { return; }
    // The kernel settings systemd ships that Alpine's 00-alpine.conf lacks.
    // Magic SysRq may only sync: the kernel's default lets anyone at the
    // keyboard kill every program, from the locked screen too.
    put(root, "usr/lib/sysctl.d/50-default.conf",
        "kernel.sysrq = 16\nkernel.kptr_restrict = 1\nfs.protected_fifos = 1\nfs.protected_regular = 1\nvm.max_map_count = 1048576\n", 0o644);
    // systemd-backlight. Alpine's own `backlight` service leaves the keyboard
    // out and fails on a computer without a backlight. As with systemd, a
    // screen gets at least 5%: 0 turns some panels off.
    let backlight = "#!/sbin/openrc-run\n";
    backlight += "description=\"Keep the brightness of the screen and the keyboard over a restart\"\n";
    backlight += "\n";
    backlight += "depend() {\n";
    backlight += "    need localmount\n";
    backlight += "    after udev-settle\n";
    backlight += "}\n";
    backlight += "\n";
    backlight += "start() {\n";
    backlight += "    for dev in /sys/class/backlight/* /sys/class/leds/*kbd_backlight*; do\n";
    backlight += "        saved=/var/lib/backlight/${dev##*/}\n";
    backlight += "        [ -e \"$dev/brightness\" ] && [ -s \"$saved\" ] || continue\n";
    backlight += "        read -r level <\"$saved\"\n";
    backlight += "        read -r max <\"$dev/max_brightness\"\n";
    backlight += "        [ \"$level\" -le \"$max\" ] || continue\n";
    backlight += "        case \"$dev\" in /sys/class/backlight/*)\n";
    backlight += "            min=$((max / 20))\n";
    backlight += "            [ \"$min\" -ge 1 ] || min=1\n";
    backlight += "            [ \"$level\" -ge \"$min\" ] || level=$min ;;\n";
    backlight += "        esac\n";
    backlight += "        echo \"$level\" >\"$dev/brightness\"\n";
    backlight += "    done 2>/dev/null\n";
    backlight += "    return 0\n";
    backlight += "}\n";
    backlight += "\n";
    backlight += "stop() {\n";
    backlight += "    for dev in /sys/class/backlight/* /sys/class/leds/*kbd_backlight*; do\n";
    backlight += "        [ -e \"$dev/brightness\" ] || continue\n";
    backlight += "        mkdir -p /var/lib/backlight && cat \"$dev/brightness\" >\"/var/lib/backlight/${dev##*/}\"\n";
    backlight += "    done\n";
    backlight += "    return 0\n";
    backlight += "}\n";
    put(root, "etc/init.d/backlight-state", backlight, 0o755);
    enable(root, init, "backlight-state");
    // systemd-pstore.
    let pstore = "#!/sbin/openrc-run\n";
    pstore += "description=\"Save the kernel's crash records from the firmware\"\n";
    pstore += "\n";
    pstore += "depend() {\n";
    pstore += "    need localmount\n";
    pstore += "    after udev-settle\n";
    pstore += "}\n";
    pstore += "\n";
    pstore += "start() {\n";
    pstore += "    set -- /sys/fs/pstore/*\n";
    pstore += "    [ -e \"$1\" ] || return 0\n";
    pstore += "    dir=/var/lib/pstore/$(date -u +%Y-%m-%dT%H%M%SZ)\n";
    pstore += "    ebegin \"Saving the kernel's crash records in $dir\"\n";
    pstore += "    mkdir -p -m 0700 \"$dir\"\n";
    pstore += "    # Removing a record frees its firmware variable, so only after its copy.\n";
    pstore += "    for record; do\n";
    pstore += "        cp \"$record\" \"$dir/\" && rm -f \"$record\"\n";
    pstore += "    done\n";
    pstore += "    eend 0\n";
    pstore += "}\n";
    put(root, "etc/init.d/pstore-save", pstore, 0o755);
    enable(root, init, "pstore-save");
    // systemd-coredump, with the kernel settings it ships: the kernel starts
    // crash-record (guest/installed/crash-record.sh, the builder's
    // `crash_record` input) for every program that crashes, also one with more
    // rights than the user who started it. It holds at most 16 crashed programs
    // at a time until they are recorded; the script itself stores one core at a
    // time.
    put(root, "usr/libexec/crash-record", read_file(INPUTS.crash_record), 0o755);
    put(root, "usr/lib/sysctl.d/50-coredump.conf",
        "kernel.core_pattern = |/usr/libexec/crash-record %P %u %g %s %t %d %e\nkernel.core_pipe_limit = 16\nfs.suid_dumpable = 2\n", 0o644);
    put(root, "etc/periodic/hourly/crash-record",
        "#!/bin/sh\n# Old crash records also go without a new crash.\nexec /usr/libexec/crash-record\n", 0o755);
}

// The variant's mark (the builder's `logo_*` inputs) as the icon
// distributor-logo-<os id> (os-release LOGO) of the fallback icon theme, in
// the tone of the mode the system starts in (REC_APPEARANCE: the ink mark on
// light, the paper mark on dark), and its wallpapers (`wallpaper_light`,
// `wallpaper_dark`, 3840x2160 JPEGs) as a wallpaper package under the OS's
// name. A desktop group recipe points its start button, About page, desktop
// and login screen at them.
fn branding(root) {
    let mode = os_release_field("REC_APPEARANCE");
    if mode != "light" && mode != "dark" { throw "unknown appearance " + mode + " (light or dark)"; }
    let tone = if mode == "dark" { "paper" } else { "ink" };
    let icons = "usr/share/icons/hicolor/";
    let name = "distributor-logo-" + os_release_field("ID");
    let files = [
        [icons + "scalable/apps/" + name + ".svg", "logo_" + tone],
        [icons + "16x16/apps/" + name + ".svg", "logo_micro_" + tone],
    ];
    // Plasma reads an image's size from its file name, and shows the
    // images_dark one under a dark colour scheme, the images one under a
    // light one. Headless variants omit wallpapers.
    let has_wallpapers = INPUTS["wallpaper_light"] != () && INPUTS["wallpaper_dark"] != ();
    let wallpapers = "usr/share/wallpapers/" + pretty_name();
    if has_wallpapers {
        files.push([wallpapers + "/contents/images/3840x2160.jpg", "wallpaper_light"]);
        files.push([wallpapers + "/contents/images_dark/3840x2160.jpg", "wallpaper_dark"]);
    }
    for file in files {
        mkdir(dirname(join_path(root, file[0])));
        copy_file(INPUTS[file[1]], join_path(root, file[0]));
        target_mode(root, file[0], 0o644);
    }
    if has_wallpapers {
        put(root, wallpapers + "/metadata.json",
            "{\"KPlugin\": {\"Id\": \"" + pretty_name() + "\", \"Name\": \"" + pretty_name() + "\"}}\n", 0o644);
    }
}

// The boot services own the hardware's early devices. A device-mapper device
// the installed initramfs opened (an encrypted root, /var or other root)
// has no udev database entry yet: the coldplug `add` went to `dm_disable`
// (10-dm.rules), so no DM_NAME, no /dev/mapper link refresh and no by-uuid
// links, and systemd never activates the device unit that var.mount and
// run-recab-other.mount wait for. One synthetic `change` event per dm device
// after the coldplug fixes the database; fstab names /dev/mapper paths, so
// mounts work either way. The guard is a /sys/block/dm-* entry: the kernel has
// device-mapper built in, so /dev/mapper/control exists on every disk. On a
// plain disk there is no dm device and trigger and settle both run nothing.
fn dm_change(root, init) {
    check_init(init);
    if init == "systemd" {
        let unit = "[Unit]\nDescription=Tell udev about device-mapper devices opened before it ran\nDefaultDependencies=no\nConditionPathExistsGlob=/sys/block/dm-*\nAfter=systemd-udev-trigger.service\nBefore=local-fs-pre.target\n\n[Service]\nType=oneshot\nExecStart=-/usr/bin/udevadm trigger --settle --action=change --subsystem-match=block --sysname-match=dm-*\n\n[Install]\nWantedBy=sysinit.target\n";
        put(root, "usr/lib/systemd/system/dm-change.service", unit, 0o644);
        link(root, "etc/systemd/system/sysinit.target.wants/dm-change.service", "/usr/lib/systemd/system/dm-change.service");
        return;
    }
    let service = "#!/sbin/openrc-run\ndescription=\"Tell udev about device-mapper devices opened before it ran\"\n\ndepend() {\n    need udev\n    after udev-trigger\n    before localmount\n}\n\nstart() {\n    set -- /sys/block/dm-*\n    [ -e \"$1\" ] || return 0\n    udevadm trigger --settle --action=change --subsystem-match=block --sysname-match='dm-*'\n}\n";
    put(root, "etc/init.d/dm-change", service, 0o755);
    enable(root, init, "dm-change");
}

// Unmount /etc at the end of a shutdown. On an A/B root /etc is an overlay
// whose upper is on /var, and an overlay keeps /var's filesystem in use after
// /var is unmounted, so /var would stay unclean at every shutdown. No init
// unmounts it: systemd-shutdown tries, but from glibc 2.44 on every process,
// itself included, keeps /etc/ld.so.cache mapped; OpenRC's localmount leaves
// /etc out, and its mount-ro only sees the overlay. This service detaches the
// overlay after every other service stopped; the overlay and /var's
// filesystem then go with the last process that uses them. A soft reboot
// keeps /etc.
fn unmount_settings(root, init) {
    check_init(init);
    if init == "openrc" {
        let service = "#!/sbin/openrc-run\ndescription=\"Unmount the settings from /etc\"\n\n";
        service += "depend() {\n    after killprocs savecache\n    before mount-ro\n}\n\n";
        service += "start() {\n    mountinfo -q /etc || return 0\n    ebegin \"Unmounting the settings from /etc\"\n";
        service += "    umount -l /etc\n    eend $?\n}\n";
        put(root, "etc/init.d/unmount-settings", service, 0o755);
        enable(root, init, "unmount-settings");
        return;
    }
    // Enabled from /usr/lib, a base path: every update carries the links.
    let name = "unmount-settings.service";
    let units = "usr/lib/systemd/system/";
    let unit = "[Unit]\nDescription=Unmount the settings from /etc\nDefaultDependencies=no\n";
    unit += "ConditionPathIsMountPoint=/etc\nAfter=shutdown.target umount.target\n";
    unit += "Before=final.target systemd-reboot.service systemd-poweroff.service systemd-halt.service systemd-kexec.service\n\n";
    unit += "[Service]\nType=oneshot\nExecStart=/usr/bin/umount --lazy /etc\n";
    put(root, units + name, unit, 0o644);
    for target in ["reboot", "poweroff", "halt", "kexec"] {
        link(root, units + target + ".target.wants/" + name, "/" + units + name);
    }
}

// OpenRC's killprocs sleeps kill_delay after TERM and once more before KILL,
// also when nothing is left to end: 4 s of every shutdown. This start() waits
// once, at most kill_delay, and only while a program is left. The rest of the
// package's file stays; one with another start() stops the build.
//
// kill_all stops and continues every process each time it runs, so it runs
// twice, as before, and nothing_left reads /proc itself. It leaves out what
// kill_all leaves out (process 1, kernel threads, killprocs's own session and
// the pids after -o), and zombies, which have ended already. A zombie with
// more than one thread still runs. Two looks in a row must find nothing: a
// program can start another one behind the first look and end. A look that
// fails (no awk) counts as "something is left". What gets KILL is still
// kill_all's own choice, so a wrong look changes the wait and nothing else.
fn killprocs_wait(root) {
    let path = "etc/init.d/killprocs";
    let text = read_file(join_path(root, path));
    let sleeps = "start()\n{\n\tebegin \"Terminating remaining processes\"\n\tkill_all 15 ${killall5_opts}\n\tsleep ${kill_delay:-0}\n\teend 0\n";
    sleeps += "\tebegin \"Killing remaining processes\"\n\tsleep ${kill_delay:-0}\n\tkill_all 9 ${killall5_opts}\n\teend 0\n}\n";
    if text.split(sleeps).len() != 2 { throw "/" + path + " no longer has the start() this recipe replaces"; }
    let waits = "# Changed from OpenRC's: goes on as soon as no process is left.\n";
    waits += "nothing_left()\n{\n\tlocal self\n\tread -r self < /proc/self/stat\n";
    waits += "\tcat /proc/[0-9]*/stat 2>/dev/null | awk -v self=\"$self\" -v omit=\"$killall5_opts\" '\n";
    waits += "\t\tBEGIN {\n\t\t\tsub(/.*\\) /, \"\", self); split(self, own, \" \")\n";
    waits += "\t\t\tn = split(omit, pids, /[^0-9]+/); for (i = 1; i <= n; i++) skip[pids[i]]\n";
    waits += "\t\t\tskip[1]; skip[2]\n\t\t}\n";
    waits += "\t\t# pid (name) state parent group session ... threads (the 18th after the name)\n";
    waits += "\t\t!/\\) / { next }\n";
    waits += "\t\t{ pid = $1; sub(/.*\\) /, \"\") }\n";
    waits += "\t\tpid in skip || $2 == 2 || $4 == own[4] { next }\n";
    waits += "\t\t$1 == \"X\" || ($1 == \"Z\" && $18 < 2) { next }\n";
    waits += "\t\t{ left = 1 }\n\t\tEND { exit left }'\n}\n\n";
    waits += "start()\n{\n\tebegin \"Terminating remaining processes\"\n\tkill_all 15 ${killall5_opts}\n";
    waits += "\tsleep ${kill_delay:-0} &\n";
    waits += "\twhile kill -0 $! 2>/dev/null && ! { nothing_left && nothing_left; }; do\n\t\tsleep 0.05\n\tdone\n";
    waits += "\tkill $! 2>/dev/null\n\teend 0\n";
    waits += "\tebegin \"Killing remaining processes\"\n\tkill_all 9 ${killall5_opts}\n\teend 0\n}\n";
    put(root, path, text.replace(sleeps, waits), 0o755);
}

// Startup and shutdown policy for both init systems. systemd's own time
// limits stay (90 s): on a slow disk a shorter one turns a late device into
// the emergency shell, and at shutdown it kills a database that is writing.
//
// smartd starts after everything else (on OpenRC after the login screen),
// because it wakes every disk.
//
// OpenRC (AcornOS): killprocs gives a program 4 s to end, what two sleeps of
// 2 s gave it before, and goes on as soon as none is left (`killprocs_wait`),
// chronyd starts with
// FAST_STARTUP, bootmisc empties /tmp (a tmpfs on the RPM systems and on A/B),
// and poweroff, reboot, halt and shutdown are links to /usr/bin/rec-power,
// which runs `/sbin/openrc shutdown` without the fixed 2 s sleep of BusyBox
// init.
fn fast_boot_shutdown(root, init) {
    check_init(init);
    if init == "systemd" {
        put(root, "usr/lib/systemd/system/smartd.service.d/50-late.conf",
            "[Unit]\nAfter=multi-user.target\n", 0o644);
        return;
    }
    put(root, "etc/conf.d/killprocs", "killall5_opts=\"$( [ -r /run/rec-power.pid ] && printf -- '-o %s' \"$(cat /run/rec-power.pid)\" )\"\nkill_delay=4\n", 0o644);
    killprocs_wait(root);
    put(root, "etc/conf.d/chronyd", "FAST_STARTUP=\"yes\"\n", 0o644);
    put(root, "etc/conf.d/smartd", "SMARTD_OPTS=\"-q never\"\nrc_after=\"reclogin\"\n", 0o644);
    put(root, "etc/conf.d/bootmisc", "clean_tmp_dirs=\"/tmp\"\nwipe_tmp=\"YES\"\nlog_dmesg=\"YES\"\n", 0o644);
    // Without a saved radio, Alpine's restore prints errors at every boot.
    put(root, "etc/conf.d/rfkill", "RESTORE_ON_START=\"yes\"\nSAVE_ON_STOP=\"yes\"\n[ -n \"$(ls -A /var/lib/rfkill 2>/dev/null)\" ] || RESTORE_ON_START=\"no\"\n", 0o644);
    // CONFIG_RTC_HCTOSYS=y already loads UTC from /dev/rtc0 before PID 1.
    put(root, "etc/conf.d/hwclock", "clock=\"UTC\"\nclock_hctosys=\"NO\"\n", 0o644);
    // A swap file under /var is there once localmount has mounted it.
    put(root, "etc/conf.d/swap", "rc_before=\"!localmount\"\nrc_need=\"localmount\"\n", 0o644);
    for cmd in ["poweroff", "reboot", "halt", "shutdown"] {
        let p = join_path(root, "sbin/" + cmd);
        if exists(p) || shell_status("[ -L '" + p + "' ]") == 0 { rm(p); }
    }
    target_finalize(root);
    for cmd in ["poweroff", "reboot", "halt", "shutdown"] {
        link(root, "sbin/" + cmd, "/usr/bin/rec-power");
    }
}

// Apply the installed-system policy to the tree at `root`, whose init is `init`.
fn apply(root, init) {
    check_init(init);
    identity(root);
    licenses(root);
    put(root, "etc/issue", pretty_name() + " \\l\n", 0o644);
    // A package's own message of the day (Alpine's names its wiki and
    // setup-alpine) is not this system's.
    if is_file(join_path(root, "etc/motd")) { put(root, "etc/motd", "Welcome to " + pretty_name() + ".\n", 0o644); }
    put(root, "etc/locale.conf", "LANG=C.UTF-8\n", 0o644);
    locale_env(root, init);
    home_prompt(root, init);
    persistent_journal(root, init);
    syslog_size(root, init);
    // sshd's privilege-separation directories and its runtime directory, so
    // sshd starts wherever it is enabled or started by hand.
    for path in ["var/empty/sshd", "usr/share/empty.sshd"] { directory(root, path, 0o755); }
    sshd_runtime_dir(root, init);
    let gettys = [];
    for console in all_consoles() { gettys.push([console, ""]); }
    consoles(root, init, gettys);
    boot_target(root, init);
    for service in base_services(init) + capability_services(init) + seat_services(init) {
        if !is_file(join_path(root, service_file(init, service))) {
            throw "installed system lacks the " + init + " service " + service;
        }
        enable(root, init, service);
    }
    bash_login(root);
    homes(root);
    lock_root(root, init);
    setup_program(root);
    root_effects(root);
    admin_rule(root);
    no_hibernation(root, init);
    no_shutdown_watchdog(root, init);
    guest_agent(root, init);
    ca_anchors(root, init);
    chrony_pools(root, init);
    zram_swap(root, init);
    trim_timer(root, init);
    openrc_parity(root, init);
    dm_change(root, init);
    unmount_settings(root, init);
    fast_boot_shutdown(root, init);
    branding(root);
    if init == "openrc" {
        // OpenRC's `networking` service (which chronyd's `need net` starts on
        // demand) reads /etc/network/interfaces; Alpine's base packages install
        // ifupdown-ng but no interfaces file, so the service failed and chronyd
        // with it. Loopback only: the default software set brings NetworkManager.
        let interfaces = join_path(root, "etc/network/interfaces");
        if !is_file(interfaces) {
            put(root, "etc/network/interfaces", "auto lo\niface lo inet loopback\n", 0o644);
        }
        // D-Bus cannot initialize an existing empty machine-id, and /var/log
        // may be a fresh live tmpfs or the installed system's shared state.
        put(root, "etc/init.d/recipe-system-setup",
            "#!/sbin/openrc-run\ndescription=\"Initialize machine identity and runtime directories\"\n\ndepend() {\n    need localmount\n    after bootmisc\n    before dbus auditd\n}\n\nstart() {\n    if [ -s /etc/machine-id ] && read -r _id < /etc/machine-id && [ ${#_id} -eq 32 ] && [ -d /var/log/audit ]; then\n        return 0\n    fi\n    /usr/libexec/recipe-system-setup machine-id || return 1\n    checkpath -d -m 0700 -o root:root /var/log/audit\n}\n", 0o755);
        enable(root, init, "recipe-system-setup");
    }
}
