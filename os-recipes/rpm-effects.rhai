// The RPM package effects both RPM upstreams share (Fedora for LevitateOS,
// Rocky Linux for EmberOS): what the locked packages' install scripts would
// have done, from the packages' own data. A backend recipe
// (`fedora-rpm-package-effects.rhai`, `rocky-rpm-package-effects.rhai`)
// adds only its lock verification and its name; the effects are upstream-
// agnostic, down to the two filesystem layouts they accept.
import "system-files.rhai" as system;
import "audit-rules.rhai" as audit;

fn package_effects(root) {
    progress(0, 0, "package effects");
    // `filesystem` lists /usr/sbin as a ghost that its script makes a link to
    // bin; the merged-/usr links at the root are in its payload.
    let sbin = join_path(root, "usr/sbin");
    if !exists(sbin) { ln_force("bin", sbin); }
    // Fedora's filesystem package ships /usr/sbin as a ghost link to bin;
    // Rocky Linux's ships it as a real directory (/sbin links to it). Either
    // is the merged-/usr layout this producer checks below.
    if shell_status("[ \"$(readlink '" + sbin + "')\" = bin ]") != 0 && !is_dir(sbin) {
        throw "the locked filesystem package ships neither /usr/sbin -> bin nor a /usr/sbin directory";
    }
    for link in [["bin", "usr/bin"], ["sbin", "usr/sbin"], ["lib", "usr/lib"], ["lib64", "usr/lib64"]] {
        if shell_status("[ \"$(readlink '" + join_path(root, link[0]) + "')\" = " + link[1] + " ]") != 0 {
            throw "the locked filesystem package lacks the merged-/usr link /" + link[0];
        }
    }
    // The kernel filesystems' mount points. systemd's switch-root moves /proc
    // and /sys into the new root and gives up without them, so a slot recab
    // stages from this image must carry them.
    for dir in ["proc", "sys"] { system::directory(root, dir, 0o555); }
    runtime_links(root);
    // The packaged pkg-config asks the rpm program for the platform's name, and the base has no rpm.
    let pkg_config = "x86_64-redhat-linux-gnu-pkg-config";
    if is_file(join_path(root, "usr/bin/" + pkg_config)) && !exists(join_path(root, "usr/bin/rpm")) {
        target_remove(root, "usr/bin/pkg-config");
        system::link(root, "usr/bin/pkg-config", pkg_config);
    }
    progress(0, 0, "package effects: accounts (sysusers)");
    // The group of the person's AI mark, without members (sudo.rhai). In the
    // tree's /etc/group an update adds it to an installed system.
    system::put(root, "usr/lib/sysusers.d/recagent.conf", "g agentmark -\n", 0o644);
    sysusers(root);
    // dbus-broker's preset: it is the system bus, started from its socket.
    system::link(root, "etc/systemd/system/dbus.service", "/usr/lib/systemd/system/dbus-broker.service");
    system::link(root, "etc/systemd/system/sockets.target.wants/dbus.socket", "/usr/lib/systemd/system/dbus.socket");
    presets(root);
    // The PAM stack authselect would generate: systemd's factory system-auth
    // (pam_stack), and password-auth and postlogin over it.
    system::put(root, "etc/pam.d/system-auth", pam_stack(root), 0o644);
    system::put(root, "etc/pam.d/password-auth",
        "#%PAM-1.0\nauth        include      system-auth\naccount     include      system-auth\n" +
        "password    include      system-auth\nsession     include      system-auth\n", 0o644);
    system::put(root, "etc/pam.d/postlogin", "#%PAM-1.0\nsession     optional     pam_keyinit.so force revoke\n", 0o644);
    // Wire recsecret into console login and passwd only (never sudo, su or polkit-1).
    replace_once(root, "etc/pam.d/login",
        "auth       substack     system-auth\n",
        "auth       substack     system-auth\n-auth      optional     pam_recsecret.so\n");
    replace_once(root, "etc/pam.d/login",
        "session    include      system-auth\n",
        "session    include      system-auth\n-session   optional     pam_recsecret.so\n");
    replace_once(root, "etc/pam.d/passwd",
        "-password   optional\tpam_gnome_keyring.so use_authtok\n",
        "-password   optional\tpam_recsecret.so\n");
    // The lock screen's PAM services kde-fingerprint and kde-smartcard include
    // these two. Without the profile's fingerprint and smart card features
    // authselect writes "not available" into them.
    for name in ["fingerprint-auth", "smartcard-auth"] {
        system::put(root, "etc/pam.d/" + name, "#%PAM-1.0\nauth required pam_debug.so auth=authinfo_unavail\n", 0o644);
    }
    name_services(root);
    login_shells(root);
    system::sshd_hardening(root, "GSSAPIAuthentication no\n");
    progress(0, 0, "package effects: CA trust (update-ca-trust)");
    ca_trust(root);
    trust_module(root);
    crypto_policies(root);
    progress(0, 0, "package effects: hardware database (systemd-hwdb)");
    hardware_database(root);
    progress(0, 0, "package effects: locale archive (glibc-all-langpacks)");
    locale_archive(root);
    progress(0, 0, "package effects: Python's compiled modules");
    python_modules(root);
    progress(0, 0, "package effects: audit rules (augenrules)");
    audit_rules(root);
}

// The filesystem package's %pretrans script makes /var/run -> ../run and
// /var/lock -> ../run/lock. The package payload does not carry those links,
// and the packages whose members sit below /var/run (pam's faillock and
// sepermit directories) make a real /var/run directory when composed. Move
// those entries to /run and put the links back, as a real RPM install has
// them: systemd and auditd write /run/auditd.pid through /var/run.
fn runtime_links(root) {
    let run = join_path(root, "run");
    let var_run = join_path(root, "var/run");
    if exists(var_run) && shell_status("[ -L '" + var_run + "' ]") != 0 && is_dir(var_run) {
        shell("set -e; mkdir -p '" + run + "'; for entry in '" + var_run + "'/* '" + var_run + "'/.[!.]* '" + var_run + "'/..?*; do [ -e \"$entry\" ] || continue; name=${entry##*/}; if [ -e '" + run + "/'\"$name\" ]; then echo \"/run/$name and /var/run/$name both exist\" >&2; exit 1; fi; mv \"$entry\" '" + run + "/'\"$name\"; done");
        rm(var_run);
    }
    if !exists(var_run) { ln_force("../run", var_run); }
    if !exists(join_path(root, "var/lock")) { ln_force("../run/lock", join_path(root, "var/lock")); }
}

// The units Fedora's and systemd's presets enable (`systemctl preset-all` in
// systemd's scriptlet) that a user would miss; the services every system runs
// are the installed-system policy's (installed-system.rhai), and a group
// recipe enables its own.
fn presets(root) {
    let units = "usr/lib/systemd/";
    for entry in [
        // Every user's session bus, /run/user/<uid>/bus, started from its
        // socket by the user's own systemd: D-Bus services with a systemd
        // unit and Plasma's systemd start need this one.
        ["user", "sockets.target.wants/dbus.socket", "dbus.socket"],
        ["user", "dbus.service", "dbus-broker.service"],
        // What mounts (and unlocks) the fstab and crypttab entries marked
        // _netdev at boot: network shares.
        ["system", "multi-user.target.wants/remote-fs.target", "remote-fs.target"],
        ["system", "multi-user.target.wants/remote-cryptsetup.target", "remote-cryptsetup.target"],
        // Moves a kernel crash record out of the firmware's small variable
        // store into /var/lib/systemd/pstore; runs only when there is one.
        ["system", "sysinit.target.wants/systemd-pstore.service", "systemd-pstore.service"],
    ] {
        let unit = units + entry[0] + "/" + entry[2];
        if !is_file(join_path(root, unit)) { throw "the locked packages lack /" + unit; }
        system::link(root, "etc/systemd/" + entry[0] + "/" + entry[1], "/" + unit);
    }
}

// systemd's factory system-auth with the modules authselect's local profile
// adds: pam_env (/etc/environment), pam_limits (/etc/security/limits.conf and
// limits.d), pam_faillock (failed-login lockout) and pam_pwquality (password
// quality for local password changes).
fn pam_stack(root) {
    let factory = join_path(root, "usr/share/factory/etc/pam.d/system-auth");
    if !is_file(factory) { throw "the locked systemd lacks its factory PAM system-auth"; }
    for name in ["pam_env.so", "pam_limits.so", "pam_debug.so", "pam_faillock.so", "pam_pwquality.so"] {
        if !is_file(join_path(root, "usr/lib64/security/" + name)) { throw "the locked pam lacks " + name; }
    }
    let text = "";
    let auth = false;
    let session = false;
    for line in read_file(factory).split("\n") {
        if !auth && (line.starts_with("auth ") || line.starts_with("-auth ")) {
            text += "auth      required   pam_env.so\n";
            auth = true;
        }
        if !session && (line.starts_with("session ") || line.starts_with("-session ")) {
            text += "session   required   pam_limits.so\n";
            session = true;
        }
        text += line + "\n";
    }
    if !auth || !session { throw "systemd's factory PAM system-auth has no auth or no session lines"; }
    while text.ends_with("\n\n") { text = text.sub_string(0, text.len() - 1); }
    let env = "auth      required   pam_env.so\n";
    if !text.contains(env) { throw "systemd's factory PAM system-auth no longer starts with pam_env"; }
    text = text.replace(env,
        env + "auth      required   pam_faillock.so preauth silent deny=5 unlock_time=900\n");
    let deny = "auth      required   pam_deny.so\n";
    if !text.contains(deny) { throw "systemd's factory PAM system-auth has no pam_deny auth line"; }
    text = text.replace(deny,
        "auth      [default=die] pam_faillock.so authfail deny=5 unlock_time=900\n" +
        "auth      sufficient pam_faillock.so authsucc deny=5 unlock_time=900\n" + deny);
    let nologin = "account   required   pam_nologin.so\n";
    if !text.contains(nologin) { throw "systemd's factory PAM system-auth has no pam_nologin account line"; }
    text = text.replace(nologin, "account   required   pam_faillock.so\n" + nologin);
    let home_pw = "-password sufficient pam_systemd_home.so\n";
    if !text.contains(home_pw) { throw "systemd's factory PAM system-auth has no pam_systemd_home password line"; }
    text = text.replace(home_pw,
        home_pw + "password  requisite  pam_pwquality.so try_first_pass local_users_only retry=3 authtok_type=\n");
    // Fedora's factory file has pam_unix's account line as `required`, Rocky
    // Linux's as `sufficient`. Both systems get `required`.
    let unix = "account   required   pam_unix.so\n";
    text = text.replace("account   sufficient pam_unix.so\n", unix);
    if !text.contains(unix) { throw "systemd's factory PAM system-auth has no pam_unix account line"; }
    text
}

// /etc/nsswitch.conf as authselect's scriptlet makes it from its default
// profile (`local`), with the change nss-mdns' scriptlet makes
// (`authselect enable-feature with-mdns4`): mdns4_minimal resolves printers'
// and other machines' .local names. Its module comes with the desktop groups;
// glibc passes over a module that is not installed, so one file serves every
// system. Without this file systemd's tmpfiles.d would copy its factory one
// into /etc at the first boot, which has no mdns; and where it cannot (a
// read-only /etc, a chroot that never booted) glibc's built-in default would
// apply, which knows neither systemd's accounts nor the machine's own name.
fn name_services(root) {
    for service in ["systemd", "myhostname"] {
        if !is_file(join_path(root, "usr/lib64/libnss_" + service + ".so.2")) { throw "the locked systemd-libs lacks the name service module " + service; }
    }
    system::put(root, "etc/nsswitch.conf",
        "# The name services, in the order they are asked; see nsswitch.conf(5).\n" +
        "passwd:     files systemd\nshadow:     files systemd\ngroup:      files systemd\n" +
        "hosts:      files myhostname mdns4_minimal [NOTFOUND=return] resolve [!UNAVAIL=return] dns\n" +
        "services:   files\nnetgroup:   files\nautomount:  files\n\n" +
        "aliases:    files\nethers:     files\ngshadow:    files systemd\nnetworks:   files dns\n" +
        "protocols:  files\npublickey:  files\nrpc:        files\n", 0o644);
}

// The file `path` with `changed` in the one place where it has the line `old`.
fn replace_once(root, path, old, changed) {
    let text = read_file(join_path(root, path));
    if text.split(old).len() != 2 { throw "/" + path + " no longer has the line `" + old + "`"; }
    system::put(root, path, text.replace(old, changed), 0o644);
}
// A login shell reads /etc/profile and /etc/profile.d. AI agents start one for
// each command (`bash -lc`), so what those files start counts every time. Three
// changes:
//   - the computer's name comes from the kernel. hostnamectl asks a service for
//     the same name, and systemd starts it anew when it was idle for 30 seconds;
//   - the aliases of grep and which are for interactive shells alone, and each file
//     starts two programs first. bash uses no alias in the others; started as `sh`
//     it does, so there `which` and `grep` are the plain programs now. The files
//     return 0: a script with `set -e` that reads /etc/profile ends on any other
//     status;
//   - `locale` is not asked whether the settings are right when they are the
//     locales glibc has built in.
fn login_shells(root) {
    let name = "HOSTNAME=$(/usr/bin/hostnamectl --transient 2>/dev/null) || \\\n";
    replace_once(root, "etc/profile", name, "{ read -r HOSTNAME < /proc/sys/kernel/hostname; } 2>/dev/null || \\\n" + name);
    for alias in ["colorgrep", "colorzgrep", "colorxzgrep", "which2"] {
        let path = "etc/profile.d/" + alias + ".sh";
        if !is_file(join_path(root, path)) { continue; }
        system::put(root, path, "case $- in *i*) ;; *) return 0 ;; esac\n" + read_file(join_path(root, path)), 0o644);
    }
    let check = "if [ -n \"$(/usr/bin/locale 2>&1 1>/dev/null)\" ]; then\n";
    replace_once(root, "etc/profile.d/lang.sh", check,
        "if case \"$LANG:$LC_ALL$LC_CTYPE$LC_NUMERIC$LC_TIME$LC_COLLATE$LC_MONETARY$LC_MESSAGES$LC_PAPER$LC_NAME$LC_ADDRESS$LC_TELEPHONE$LC_MEASUREMENT$LC_IDENTIFICATION\" in\n" +
        "    :|C:|POSIX:|C.UTF-8:) false ;;\n" +
        "    *) [ -n \"$(/usr/bin/locale 2>&1 1>/dev/null)\" ] ;;\n" +
        "esac; then\n");
}

// p11-kit-trust's scriptlet makes libnssckbi.so, the module NSS programs
// (Firefox, Chromium) load their CAs from, an alternative for p11-kit's trust
// module, which reads the system's trust store and so the CAs the user added.
// Without it they know only the list built into the program. Nothing else
// provides the name here, so it is a plain link.
fn trust_module(root) {
    if !is_file(join_path(root, "usr/lib64/pkcs11/p11-kit-trust.so")) { throw "the locked p11-kit-trust lacks its trust module"; }
    system::link(root, "usr/lib64/libnssckbi.so", "pkcs11/p11-kit-trust.so");
}

// What crypto-policies' scriptlet does on a new install (without FIPS): the
// policy DEFAULT, named in `config` and `state/current`, and one
// back-ends/<program>.config link to each of its files. OpenSSL's, GnuTLS',
// NSS', Kerberos' and OpenSSH's own configuration includes these; without
// them node does not start and GnuTLS programs (wget) refuse every https
// address.
fn crypto_policies(root) {
    let policy = "DEFAULT";
    let etc = "etc/crypto-policies/";
    let source = "usr/share/crypto-policies/" + policy;
    if !is_dir(join_path(root, source)) { throw "the locked crypto-policies lacks /" + source; }
    system::put(root, etc + "config", policy + "\n", 0o644);
    system::put(root, etc + "state/current", policy + "\n", 0o644);
    let made = [];
    for file in shell_output("ls '" + join_path(root, source) + "'").split("\n") {
        let file = trim(file);
        if file == "" { continue; }
        let program = file.split(".")[0];
        system::link(root, etc + "back-ends/" + program + ".config", "/" + source + "/" + file);
        made.push(program);
    }
    for program in ["opensslcnf", "gnutls", "nss", "krb5", "openssh", "opensshserver"] {
        if !made.contains(program) { throw "the crypto policy " + policy + " has no file for " + program; }
    }
}

// What systemd-udev's scriptlet and file trigger do: `systemd-hwdb update`,
// which compiles usr/lib/udev/hwdb.d into the database udev looks devices up
// in (laptop keys, touchpads, mice, rotation sensors, device names). A locked
// A/B root never runs systemd-hwdb-update.service, so without this it had no
// database at all. `--usr` writes it as usr/lib/udev/hwdb.bin; the root
// effects recipe writes the one that also has the groups' entries to
// usr/lib/systemd/hwdb/hwdb.bin, which systemd reads first.
fn hardware_database(root) {
    let tool = join_path(root, "usr/bin/systemd-hwdb");
    if !is_file(tool) { throw "the locked systemd-udev lacks /usr/bin/systemd-hwdb"; }
    let loader = join_path(root, "usr/lib64/ld-linux-x86-64.so.2");
    chmod(loader, 0o755);
    exec_checked(loader, ["--library-path", join_path(root, "usr/lib64") + ":" + join_path(root, "usr/lib64/systemd"),
        tool, "update", "--usr", "--root=" + root]);
    let database = "usr/lib/udev/hwdb.bin";
    if !is_file(join_path(root, database)) { throw "systemd-hwdb made no /" + database; }
    target_mode(root, database, 0o444);
}

// glibc-all-langpacks ships its locales as one archive file plus a hard link
// to the same data (locale-archive.real), which only glibc's own
// build-locale-archive reads, from the package's scriptlet; scriptlets never
// run in this builder (see package_effects). Without this the archive's bytes
// land in two inodes (composed tree, EROFS, recab copy) once the link is
// split. The step then checks the archive itself is there, a regular file.
// Both RPM upstreams ship the same pair (Fedora 45 and Rocky Linux 10).
fn locale_archive(root) {
    let real = join_path(root, "usr/lib/locale/locale-archive.real");
    if exists(real) { rm(real); }
    if !is_file(join_path(root, "usr/lib/locale/locale-archive")) {
        throw "the locked glibc-all-langpacks lacks /usr/lib/locale/locale-archive";
    }
}

// Python's compiled modules (.pyc) name the module they were made from by its
// modification time. The image gives every file one time (IMAGE_TIMESTAMP), so
// Python found all of them out of date, could not write new ones into the
// locked root, and compiled every module it imports again at each start. Here
// each names its module by a hash of the source (PEP 552, "checked"), which
// holds whatever the time, and Python still compiles a module somebody changed.
// Only the 16-byte header changes, and only where compiling the source gives
// the same code: the time that would tell an old module is gone by now, and
// Python trusts the hash. The tree's own Python does it. A name Python itself
// cannot trace to a source (ValueError: gdb's libpython3.15.so.1.0-gdb) is left
// alone.
fn python_modules(root) {
    let python = join_path(root, "usr/bin/python3");
    if !is_file(python) { return; }
    let script = `
import importlib.util, marshal, os, struct, sys
done = 0
for folder, _, names in os.walk(os.path.join(sys.argv[1], "usr")):
    if os.path.basename(folder) != "__pycache__":
        continue
    for name in names:
        path = os.path.join(folder, name)
        if os.path.islink(path) or not name.endswith(".pyc"):
            continue
        with open(path, "r+b") as compiled:
            header = compiled.read(16)
            if len(header) != 16 or header[:8] != importlib.util.MAGIC_NUMBER + bytes(4):
                continue
            try:
                with open(importlib.util.source_from_cache(path), "rb") as module:
                    source = module.read()
            except (FileNotFoundError, ValueError):
                continue
            if struct.unpack("<I", header[12:])[0] != len(source):
                continue
            code = marshal.load(compiled)
            level = int(name.split(".opt-")[1][0]) if ".opt-" in name else 0
            if code != compile(source, code.co_filename, "exec", dont_inherit=True, optimize=level):
                continue
            compiled.seek(4)
            compiled.write(struct.pack("<I", 3) + importlib.util.source_hash(source))
            done += 1
print(done)
`;
    let loader = join_path(root, "usr/lib64/ld-linux-x86-64.so.2");
    chmod(loader, 0o755);
    let done = trim(exec_output(loader, ["--library-path", join_path(root, "usr/lib64"), python, "-B", "-s", "-c", script, root],
        #{ env: #{ PYTHONHOME: join_path(root, "usr") } }));
    if done == "0" { throw "the locked python3 has no compiled modules that name their module by its time; rewrite python_modules"; }
    log("  " + done + " compiled modules");
}

// What audit's scriptlet does on a new install and what the
// `augenrules --load` of audit-rules.service would then write (see
// audit-rules.rhai). The installed root is read-only, so
// that service cannot create the file at boot and fails (on a mutable root it
// would write these same bytes). The tree therefore ships the file already
// generated: augenrules writes nothing when its output equals the file, so the
// service then only loads the rules. This is done here and not in the root
// effects recipe, because that recipe runs as an unprivileged user and could
// not read the rule files, which audit keeps at mode 0640.
fn audit_rules(root) {
    let conf = join_path(root, "etc/audit/auditd.conf");
    let dir = join_path(root, "etc/audit/rules.d");
    // Fedora's merged /usr has /usr/sbin -> bin; Rocky keeps /usr/sbin a
    // directory and installs augenrules there.
    let tool = if is_file(join_path(root, "usr/bin/augenrules")) {
        join_path(root, "usr/bin/augenrules")
    } else {
        join_path(root, "usr/sbin/augenrules")
    };
    if !is_file(conf) || !is_file(tool) { return; }
    if !is_dir(dir) { system::directory(root, "etc/audit/rules.d", 0o750); }
    // The generation below follows this script; it must still do what it
    // was written from.
    let script = read_file(tool);
    for part in ["## This file is automatically generated from $SourceRulesDir", "sort -zV",
                 "printf \"%s\\n%s\\n%s\\n\", minus_D, minus_b, minus_f;",
                 "printf \"%s\\n\", minus_e;", "chmod 0640 ${DestinationFile}"] {
        if !script.contains(part) { throw "the locked augenrules no longer does `" + part + "`; rewrite audit_rules"; }
    }
    audit::audit_rules_file(root, "systemd");
}

// What ca-certificates' scriptlet and file trigger do: `update-ca-trust
// extract`, which turns the package's p11-kit trust source
// (usr/share/pki/ca-trust-source) into everything under
// etc/pki/ca-trust/extracted (the PEM bundles /etc/ssl/certs/* point at, the
// OpenSSL trust bundle, the EDK2 and Java stores, the directory-hash set) and
// the hash links in etc/pki/tls/certs. The RPM payload holds only the source
// and the tool, so without this every native-TLS client (Recipe's rustls
// included) finds a dangling /etc/ssl/certs/ca-certificates.crt.
//
// The tree's own `trust` runs through the tree's own loader and libraries
// (as `tree_run` in installed-system.rhai does), and issues the calls of the
// tree's update-ca-trust script. p11-kit reads its module configuration and
// trust source from absolute paths, which in the build domain are the
// image's, not the tree's; the one documented redirect is a user module
// config (XDG_CONFIG_HOME/pkcs11/modules/p11-kit-trust.module replaces the
// system module of that name, with `paths=` for the source). p11-kit ignores
// user configuration for uid 0, so `trust` runs as the recipe's own
// unprivileged uid, which is what honors the user config and can write the
// scratch directory. SOURCE_DATE_EPOCH pins the one non-deterministic part of
// the output (the creation dates in the Java keystore).

fn ca_trust(root) {
    let source = "usr/share/pki/ca-trust-source";
    let sources = join_path(root, "etc/pki/ca-trust/source") + ":" + join_path(root, source);
    for file in [source + "/ca-bundle.trust.p11-kit", "usr/bin/trust", "usr/bin/update-ca-trust",
                 "usr/lib64/pkcs11/p11-kit-trust.so", "usr/lib64/ld-linux-x86-64.so.2"] {
        if !is_file(join_path(root, file)) { throw "the locked ca-certificates and p11-kit-trust lack /" + file; }
    }
    // The calls update-ca-trust makes (destination names are under
    // extracted/); the script must still make exactly these.
    let calls = [
        ["--format=openssl-bundle", "--filter=certificates", "--overwrite", "--comment", "openssl/ca-bundle.trust.crt"],
        ["--format=pem-bundle", "--filter=ca-anchors", "--overwrite", "--comment", "--purpose", "server-auth", "pem/tls-ca-bundle.pem"],
        ["--format=pem-bundle", "--filter=ca-anchors", "--overwrite", "--comment", "--purpose", "email", "pem/email-ca-bundle.pem"],
        ["--format=pem-bundle", "--filter=ca-anchors", "--overwrite", "--comment", "--purpose", "code-signing", "pem/objsign-ca-bundle.pem"],
        ["--format=java-cacerts", "--filter=ca-anchors", "--overwrite", "--purpose", "server-auth", "java/cacerts"],
        ["--format=edk2-cacerts", "--filter=ca-anchors", "--overwrite", "--purpose=server-auth", "edk2/cacerts.bin"],
        ["--format=pem-directory-hash", "--filter=ca-anchors", "--overwrite", "--purpose", "server-auth", "pem/directory-hash"],
    ];
    let script = read_file(join_path(root, "usr/bin/update-ca-trust"));
    for entry in calls {
        let line = "/usr/bin/trust extract";
        for i in 0..entry.len() - 1 { line += " " + entry[i]; }
        line += " \"$DEST/" + entry[entry.len() - 1] + "\"";
        if !script.contains(line) { throw "the locked update-ca-trust no longer runs `" + line + "`"; }
    }
    // A scratch directory the unprivileged uid can write, and the user
    // module config that points p11-kit at the tree.
    let work = join_path(WORK, "ca-trust.work");
    if exists(work) { rm(work); }
    mkdir(work);
    chmod(work, 0o777);
    let cfg = join_path(work, "config/pkcs11/modules");
    mkdir(join_path(work, "config"));
    mkdir(join_path(work, "config/pkcs11"));
    mkdir(cfg);
    write_file(join_path(cfg, "p11-kit-trust.module"),
        "module: " + join_path(root, "usr/lib64/pkcs11/p11-kit-trust.so") + "\npriority: 1\ntrust-policy: yes\n" +
        "x-trust-lookup: pkcs11:library-description=PKCS%2311%20Kit%20Trust%20Module\ndisable-in: p11-kit-proxy\n" +
        "x-init-reserved: paths=" + sources + "\n");
    chmod(join_path(work, "config"), 0o755);
    let out = join_path(work, "out");
    for dir in ["", "/openssl", "/pem", "/java", "/edk2"] { mkdir(out + dir); chmod(out + dir, 0o777); }
    let loader = join_path(root, "usr/lib64/ld-linux-x86-64.so.2");
    chmod(loader, 0o755);
    for entry in calls {
        let name = entry[entry.len() - 1];
        let args = ["--library-path", join_path(root, "usr/lib64"), join_path(root, "usr/bin/trust"), "extract"];
        for i in 0..entry.len() - 1 { args.push(entry[i]); }
        args.push(join_path(out, name));
        exec_checked(loader, args,
            #{ env: #{ XDG_CONFIG_HOME: join_path(work, "config"), HOME: work, SOURCE_DATE_EPOCH: "1" } });
    }
    // What the script does with the results: the files into extracted/, the
    // hash links (made absolute, as `readlink -f` makes them) into
    // etc/pki/tls/certs.
    let extracted = join_path(root, "etc/pki/ca-trust/extracted");
    for entry in calls {
        let name = entry[entry.len() - 1];
        let dest = join_path(extracted, name);
        if !exists(join_path(out, name)) { throw "trust extract made no " + name; }
        if is_dir(join_path(out, name)) {
            // The package already carries this directory, and its target
            // metadata (not the staging inode) may give it a mode the recipe
            // uid cannot write. Keep the entry and clear it in place instead
            // of unlinking it; tar then extracts over it.
            if exists(dest) && (shell_status("[ -L '" + dest + "' ]") == 0 || !is_dir(dest)) { rm(dest); }
            mkdir(dest);
            chmod(dest, 0o755);
            shell("find '" + dest + "' -mindepth 1 -delete");
            // Extract the contents rather than `cp -R`, whose directory-mode
            // step (chmod after making the copy) fails as an unprivileged uid
            // on the tree. tar preserves the symlinks of pem/directory-hash.
            let from = join_path(out, name);
            shell("tar -C '" + from + "' -cf - . | tar -C '" + dest + "' -xf - --no-same-permissions --no-same-owner --mode='u+rwX,go+rX,ug-s'");
        } else {
            // A regular file is overwritten in place by `copy_file`; only a
            // link or a directory needs its name replaced.
            if exists(dest) && (shell_status("[ -L '" + dest + "' ]") == 0 || is_dir(dest)) { rm(dest); }
            copy_file(join_path(out, name), dest);
        }
    }
    let hashes = join_path(extracted, "pem/directory-hash");
    let certs = join_path(root, "etc/pki/tls/certs");
    shell("find '" + certs + "' -maxdepth 1 -type l -regextype posix-extended -regex '.*/[0-9a-f]{8}\\.[0-9]+' -delete");
    shell("cd '" + hashes + "' && for l in $(find . -maxdepth 1 -type l -regextype posix-extended -regex '.*/[0-9a-f]{8}\\.[0-9]+' | sort); do " +
          "ln -s \"/etc/pki/ca-trust/extracted/pem/directory-hash/$(readlink \"$l\")\" '" + certs + "'/$(basename \"$l\"); done");
    // `trust` writes pem/directory-hash with mode 0555, the RPM's target
    // mode; recursive removal cannot unlink inside such a directory. Give
    // the scratch tree's directories owner write first (following no link).
    shell("find '" + work + "' -type d -exec chmod u+rwx {} +");
    rm(work);
    let bundle = join_path(extracted, "pem/tls-ca-bundle.pem");
    if shell_status("grep -q 'BEGIN CERTIFICATE' '" + bundle + "'") != 0 {
        throw "trust extract made an empty TLS bundle: the trust source holds no server-auth roots";
    }
    if trim(shell_output("ls '" + certs + "'")) == "" { throw "trust extract made no hash links in /etc/pki/tls/certs"; }
}

// The words of a sysusers.d line; '…' and "…" quote one word.
fn words(line) {
    let out = [];
    let word = "";
    let quote = "";
    let open = false;
    for ch in line.chars() {
        let c = "" + ch;
        if quote != "" {
            if c == quote { quote = ""; } else { word += c; }
        } else if c == "\"" || c == "'" {
            quote = c; open = true;
        } else if c == " " || c == "\t" {
            if open || word != "" { out.push(word); word = ""; open = false; }
        } else {
            word += c; open = true;
        }
    }
    if open || word != "" { out.push(word); }
    out
}

// The ids in a passwd or group file, by name.
fn ids(text) {
    let map = #{};
    for line in text.split("\n") {
        let fields = line.split(":");
        if fields.len() >= 3 { map[fields[0]] = parse_int(fields[2]); }
    }
    map
}

// The accounts the packages declare in usr/lib/sysusers.d, made as
// systemd-sysusers makes them (accounts already there are kept; an id of "-"
// is the highest free system id). target_finalize resolves the packages' file
// owners against them, and sshd and dbus need theirs before the first boot.
fn sysusers(root) {
    let text = |file| {
        let t = read_file_or_empty(join_path(root, file));
        if t != "" && !t.ends_with("\n") { t += "\n"; }
        t
    };
    let passwd = text.call("etc/passwd");
    let group = text.call("etc/group");
    let shadow = text.call("etc/shadow");
    let gshadow = text.call("etc/gshadow");
    let users = ids(passwd);
    let groups = ids(group);
    let free = |used| { let id = 999; while used.contains(id) { id -= 1; } id };
    let dir = join_path(root, "usr/lib/sysusers.d");
    let lines = [];
    for file in shell_output("ls '" + dir + "'").split("\n") {
        if file.ends_with(".conf") { lines += read_file(join_path(dir, file)).split("\n"); }
    }
    for kind in ["g", "u"] {
        for line in lines {
            let w = words(trim(line));
            if w.len() < 2 || w[0] != kind { continue; }
            let name = w[1];
            let id = if w.len() > 2 { w[2] } else { "-" };
            if kind == "g" {
                if name in groups { continue; }
                let gid = if id == "-" { free.call(groups.values()) } else { parse_int(id) };
                groups[name] = gid;
                group += name + ":x:" + gid + ":\n";
                gshadow += name + ":!::\n";
                continue;
            }
            if name in users { continue; }
            let uid = 0;
            let gid = 0;
            if id.contains(":") {
                let parts = id.split(":");
                uid = parse_int(parts[0]);
                gid = if parts[1] in groups { groups[parts[1]] } else { parse_int(parts[1]) };
            } else {
                uid = if id == "-" { free.call(users.values() + groups.values()) } else { parse_int(id) };
                if name in groups { gid = groups[name]; }
                else {
                    gid = if groups.values().contains(uid) { free.call(groups.values()) } else { uid };
                    groups[name] = gid;
                    group += name + ":x:" + gid + ":\n";
                    gshadow += name + ":!::\n";
                }
            }
            let gecos = if w.len() > 3 && w[3] != "-" { w[3] } else { "" };
            let home = if w.len() > 4 && w[4] != "-" { w[4] } else { "/" };
            let shell = if w.len() > 5 && w[5] != "-" { w[5] } else { "/usr/sbin/nologin" };
            users[name] = uid;
            passwd += name + ":x:" + uid + ":" + gid + ":" + gecos + ":" + home + ":" + shell + "\n";
            shadow += system::shadow_line(name, "!*");
        }
    }
    system::put(root, "etc/passwd", passwd, 0o644);
    system::put(root, "etc/group", group, 0o644);
    system::put(root, "etc/shadow", shadow, 0o600);
    system::put(root, "etc/gshadow", gshadow, 0o600);
}
