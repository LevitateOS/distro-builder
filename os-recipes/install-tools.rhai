const RECIPE_API = 1;
// Build one install tool, a binary of the crate in an explicit offline source
// closure, as a static musl program: the same binary on every variant,
// whatever its rootfs's libc.
//   --input source=<standalone vendored tree of the tool's crate>
// BIN names the binary (default recstrap); INSTALL_PATH where it goes in the
// package tree (default usr/bin/<BIN>). recipe also packages the official source of recipes
// (the file that names it and a copy of it at the pinned commit), the five Ginux
// tools the builder runs (the CLI, helper, image tool, runtime and allocator), Recipe's
// guard (recipe-ginux-guard, the one program the sudoers rule names) with the
// sudoers rule that lets the wheel group run the guard, the pinned runtime image
// layout the builder selected, and the minimal runtime image layout for recipes
// with NEEDS.runtime "minimal", supplied as typed inputs.
// Input `program`, when given, is the already compiled binary: it is
// installed as it is and nothing compiles.
// recupdate (the release checker every installed system has) also installs its
// `dist` input (tools/recupdate/dist) for the init system the INIT define names:
// on systemd the daily notice's service and timer, the timer enabled; on OpenRC
// the notice as the periodic job /etc/periodic/hourly/recupdate-notice (BusyBox's
// crond runs it; it checks once a day); on both the per-user autostart entry, and the after-update check
// that runs once per release at boot (on systemd its service, enabled by a link
// under /usr/lib/systemd/system so the base carries it; on OpenRC its script in
// the default runlevel).
// recboot (the loader on the ESP, its fallback and the firmware boot entry, in
// every system's base) installs its `dist` input (tools/recboot/dist) for INIT:
// the recboot-refresh service, enabled from a base path (systemd: a link under
// /usr/lib/systemd/system; OpenRC: its script in the default runlevel). It runs
// once per boot and changes the ESP only after a proven boot.
// recguest (the guest agent) installs its `dist` input (tools/recguest/dist): the
// service and the device rule that starts it, or the OpenRC script, enabled.
// Every link that switches a service on is relative: these trees are what the
// programs' packages are made of, and Recipe refuses an absolute one.
// recagent (the command that starts a person's AI, on the systems with sudo and
// systemd) installs its `dist` input (tools/recagent/dist): the sockets of the
// launcher, of the stop switch and of the rules that start an AI by themselves, and
// the path unit of the rules' watcher (which runs only while there is a rule),
// enabled from a base path, their services and folders, and
// the notice of started AIs for login shells and desktops, and the polkit action
// that asks for the password when an AI is started from a menu. The desktop entry
// does nothing on a system without notify-send, nor the action without polkit. The launcher and the other programs of
// the crate come in trees of their own.
// recipe also installs its `licences` input under usr/share/licenses/: the
// builder's levitate-tools/ (the project's LICENSE-MIT and LICENSE-APACHE and
// THIRD-PARTY-LICENSES.txt, the notice of every workspace tool the live medium
// and the systems carry, recab and the install tools included) and ginux/
// (Ginux's LICENSE and NOTICE and the notice of the crates its programs link).
// recipe is in every base, so every update carries them.
// recipe also installs its manual pages from its `man` input (tools/recipe/docs/man)
// under usr/share/man/.
// The program output is published by Recipe for the consumer to install; the
// rootfs output is the tree it installs.
const NEEDS = #{
    inputs: #{ source: "directory", catalog: "directory?", recipe_guard: "file?", ginux_cli: "file?", ginux_helper: "file?",
               ginux_image: "file?", ginux_runtime: "file?", ginux_allocator: "file?",
               runtime_layout: "file?", runtime_reference: "file?", minimal_layout: "file?",
               minimal_reference: "file?", program: "file?", dist: "directory?",
               licences: "directory?", man: "directory?" },
    defines: #{ BIN: "recstrap", INSTALL_PATH: "", INIT: "", SYSTEM_NAME: "" },
    outputs: #{ program: "file", rootfs: "directory" },
    // Packaging Recipe retains compiler outputs while copying its selected
    // runtime image layout (the current compiler image is about 1.3 GiB).
    memory_mib: 8192,
    storage_max_bytes: 6442450944,
};
const PACKAGE = #{ name: "install-tools", description: "One install tool as a static musl program, and the tree it installs" };
const RUST_TARGET = "x86_64-unknown-linux-musl";

// The licence files recipe's tree installs under usr/share/licenses/.
const LICENCE_FILES = ["levitate-tools/LICENSE-MIT", "levitate-tools/LICENSE-APACHE",
    "levitate-tools/THIRD-PARTY-LICENSES.txt", "ginux/LICENSE", "ginux/NOTICE", "ginux/THIRD-PARTY-LICENSES.txt"];

// Recipe's manual pages: [name in the `man` input, section folder].
const MAN_PAGES = [["recipe.1", "man1"], ["recipe-recipe.5", "man5"], ["recipe-helpers.7", "man7"]];

// The inputs Recipe's runtime is staged from.
const RUNTIME_INPUTS = ["recipe_guard", "ginux_cli", "ginux_helper", "ginux_image", "ginux_runtime", "ginux_allocator",
    "runtime_layout", "runtime_reference", "minimal_layout", "minimal_reference"];

// What `runtime stage` writes that the installed system must own as root with
// these modes: the guard sudo runs, the helper and the tools it runs as root, and the
// sudoers rule (sudo ignores a rule file others can write).
const RUNTIME_MODES = [["usr/libexec/recipe/ginux", 0o755], ["usr/libexec/recipe", 0o755],
    ["usr/libexec/recipe/recipe-ginux-guard", 0o755], ["usr/libexec/ginux", 0o755],
    ["usr/libexec/ginux/ginux-helper", 0o755], ["usr/libexec/ginux/ginux-image", 0o755],
    ["usr/libexec/ginux/ginux-runtime", 0o755], ["usr/lib64/ginux", 0o755],
    ["usr/lib64/ginux/libginux_allocator.so", 0o755], ["etc/sudoers.d", 0o750],
    ["etc/sudoers.d/recipe-ginux", 0o440]];

fn build(src, out) {
    let bin = DEFINES.BIN;
    if bin == "recipe" { recipe_inputs(); }
    if INPUTS.program != () {
        // A program built elsewhere (tool-crate.rhai, one compile per crate) needs no compiling.
        copy_file(INPUTS.program, out.program);        // an input is read-only: copied
    } else {
        if !is_file(join_path(INPUTS.source, "Cargo.toml")) {
            throw "the source input has no Cargo.toml; import an offline standalone source tree with --input source=PATH";
        }
        mv(compile(bin), out.program);
    }
    chmod(out.program, 0o755);
    let installed = join_path(out.rootfs, install_path());
    mkdir(dirname(installed));
    copy_file(out.program, installed);
    chmod(installed, 0o755);
    if bin == "recipe" {
        recipe_state(out.rootfs);
        recipe_runtime(out);
        install_licences(out.rootfs);
        install_man(out.rootfs);
    }
    if bin == "recupdate" { install_recupdate(out.rootfs); }
    if bin == "recboot" { install_recboot(out.rootfs); }
    if bin == "recguest" { install_recguest(out.rootfs); }
    if bin == "recmcp" { install_recmcp(out.rootfs); }
    if bin == "recagent" { install_recagent(out.rootfs); }
}

// Where the program goes in the package tree.
fn install_path() {
    if DEFINES.INSTALL_PATH == "" { "usr/bin/" + DEFINES.BIN } else { DEFINES.INSTALL_PATH }
}

fn compile(bin) {
    let rustflags = "-C linker=/usr/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld -C linker-flavor=ld.lld";
    if bin == "recipe" { rustflags += " -C link-arg=" + renameat2_object(); }
    exec_checked("cargo", ["build", "--release", "--locked", "--offline", "--bin", bin,
        "--target", RUST_TARGET,
        "--manifest-path", join_path(INPUTS.source, "Cargo.toml"), "--target-dir", join_path(WORK, "target")], #{
        cwd: INPUTS.source,
        // The C parts of a dependency (recipe's compression and TLS crates)
        // compile with the image's gcc; Rust's musl target links them.
        env: #{CARGO_HOME: join_path(WORK, "cargo"), CARGO_BUILD_JOBS: JOBS.to_string(),
            RUSTFLAGS: rustflags, CC_x86_64_unknown_linux_musl: "gcc", AR_x86_64_unknown_linux_musl: "ar",
            LD_LIBRARY_PATH: "/usr/lib"},
    });
    let built = join_path(WORK, "target/" + RUST_TARGET + "/release/" + bin);
    // The program is the tool it is asked for: `<bin> --version` names it.
    let version = trim(exec_output(built, ["--version"]));
    if !version.starts_with(bin + " ") {
        throw "Unexpected " + bin + " executable: " + version;
    }
    built
}

// recipe calls libc's renameat2, which the musl that Rust's musl target links
// (1.2.5) lacks; musl 1.2.6 has it. This object is that wrapper, the plain
// system call. Drop it when recipe makes the call itself or Rust's musl is 1.2.6.
fn renameat2_object() {
    let source = join_path(WORK, "renameat2.c");
    let object = join_path(WORK, "renameat2.o");
    write_file(source, "#include <unistd.h>\n#include <sys/syscall.h>\n" +
        "int renameat2(int olddirfd, const char *oldpath, int newdirfd, const char *newpath, unsigned int flags)\n" +
        "{ return syscall(SYS_renameat2, olddirfd, oldpath, newdirfd, newpath, flags); }\n");
    exec_checked("gcc", ["-O2", "-fPIE", "-fno-stack-protector", "-c", source, "-o", object]);
    object
}

// Root's override catalog, retained state, active packages and image cache live
// on /var, shared by both A/B slots. Recipe's defaults point here from root's
// home, which the image replaces. Every
// directory of this tree replaces the rootfs's metadata when merged, so root's
// home keeps a private mode.
fn recipe_state(root) {
    for dir in [["var/lib/recipe", 0o755], ["var/lib/recipe/recipes", 0o755],
                ["var/lib/recipe/state", 0o700], ["var/cache/recipe", 0o700],
                ["root", 0o700], ["root/.local", 0o755], ["root/.local/share", 0o755],
                ["root/.local/state", 0o700], ["root/.cache", 0o700]] {
        mkdir(join_path(root, dir[0]));
        target_mode(root, dir[0], dir[1]);
    }
    ln_force("/var/lib/recipe", join_path(root, "root/.local/share/recipe"));
    ln_force("/var/lib/recipe/state", join_path(root, "root/.local/state/recipe"));
    ln_force("/var/cache/recipe", join_path(root, "root/.cache/recipe"));
}

fn recipe_inputs() {
    if INPUTS.catalog == () { throw "Recipe packaging requires the public catalog input"; }
    if INPUTS.licences == () {
        throw "Recipe packaging requires the licences input (the builder writes it: levitate-tools/ and ginux/)";
    }
    for file in LICENCE_FILES {
        if !is_file(join_path(INPUTS.licences, file)) { throw "the licences input lacks " + file; }
    }
    if !is_file(join_path(INPUTS.catalog, "index.json")) {
        throw "the public catalog has no index.json; run 'recipe index' in recipes/ and commit it";
    }
    if INPUTS.man == () { throw "Recipe packaging requires the man input (tools/recipe/docs/man)"; }
    for name in RUNTIME_INPUTS {
        if INPUTS[name] == () { throw "Recipe packaging requires input " + name; }
    }
}

fn recipe_runtime(out) {
    recipe_inputs();
    // Recipe's `runtime stage` owns the runtime's layout and checks each image layout
    // against its reference's manifest digest. The wheel group (the administrators
    // on both distros) may run Recipe's guard (which runs Ginux's helper for Recipe's
    // instance verbs only) on Recipe's roots without a password.
    exec_checked(out.program, ["runtime", "stage", "--root", out.rootfs,
        "--ginux-cli", INPUTS.ginux_cli,
        "--ginux-helper", INPUTS.ginux_helper,
        "--ginux-image", INPUTS.ginux_image,
        "--ginux-runtime", INPUTS.ginux_runtime,
        "--ginux-allocator", INPUTS.ginux_allocator,
        "--recipe-guard", INPUTS.recipe_guard,
        "--reference", trim(read_file(INPUTS.runtime_reference)),
        "--image", INPUTS.runtime_layout,
        "--minimal-reference", trim(read_file(INPUTS.minimal_reference)),
        "--minimal-image", INPUTS.minimal_layout,
        "--catalog", INPUTS.catalog,
        "--sudoers", "wheel"]);
    for entry in RUNTIME_MODES {
        target_mode(out.rootfs, entry[0], entry[1]);
    }
}

fn install_licences(root) {
    let dest = join_path(root, "usr/share/licenses");
    mkdir(dest);
    copy_tree_contents(INPUTS.licences, dest);
    for dir in ["usr/share/licenses", "usr/share/licenses/levitate-tools", "usr/share/licenses/ginux"] {
        target_mode(root, dir, 0o755);
    }
    for file in LICENCE_FILES {
        chmod(join_path(dest, file), 0o644);
        target_mode(root, "usr/share/licenses/" + file, 0o644);
    }
}

fn install_man(root) {
    for page in MAN_PAGES {
        let path = "usr/share/man/" + page[1] + "/" + page[0];
        let installed = join_path(root, path);
        mkdir(dirname(installed));
        copy_file(join_path(INPUTS.man, page[0]), installed);
        chmod(installed, 0o644);
        target_mode(root, "usr/share/man/" + page[1], 0o755);
        target_mode(root, path, 0o644);
    }
    target_mode(root, "usr/share/man", 0o755);
}

// Switches a service on: `link` is a link to `target`, both paths of `root`.
fn switch_on(root, target, link) {
    let up = "";
    for part in dirname(link).split("/") { up += "../"; }
    put_link(root, link, up + target);
}

// recupdate's service files for the INIT define, as [source, path, mode].
fn recupdate_files() {
    if INPUTS.dist == () { throw "recupdate packaging requires the dist input (tools/recupdate/dist)"; }
    let dist = INPUTS.dist;
    let init = DEFINES.INIT;
    let files = [[join_path(dist, "recupdate-notify.desktop"), "etc/xdg/autostart/recupdate-notify.desktop", 0o644]];
    if init == "systemd" {
        files.push([join_path(dist, "recupdate-notice.service"), "usr/lib/systemd/system/recupdate-notice.service", 0o644]);
        files.push([join_path(dist, "recupdate-notice.timer"), "usr/lib/systemd/system/recupdate-notice.timer", 0o644]);
        files.push([join_path(dist, "recupdate-after-update.service"), "usr/lib/systemd/system/recupdate-after-update.service", 0o644]);
    } else if init == "openrc" {
        files.push([join_path(dist, "recupdate-notice.periodic"), "etc/periodic/hourly/recupdate-notice", 0o755]);
        files.push([join_path(dist, "recupdate-after-update.openrc"), "etc/init.d/recupdate-after-update", 0o755]);
    } else {
        throw "recupdate packaging requires INIT (systemd or openrc), not '" + init + "'";
    }
    files
}

fn install_recupdate(root) {
    for file in recupdate_files() {
        let dest = join_path(root, file[1]);
        mkdir(dirname(dest));
        copy_file(file[0], dest);
        chmod(dest, file[2]);
        target_mode(root, file[1], file[2]);
    }
    if DEFINES.INIT == "systemd" {
        switch_on(root, "usr/lib/systemd/system/recupdate-notice.timer", "etc/systemd/system/timers.target.wants/recupdate-notice.timer");
        // Enabled from /usr/lib, a base path: every update carries the link.
        switch_on(root, "usr/lib/systemd/system/recupdate-after-update.service", "usr/lib/systemd/system/multi-user.target.wants/recupdate-after-update.service");
    } else if DEFINES.INIT == "openrc" {
        switch_on(root, "etc/init.d/recupdate-after-update", "etc/runlevels/default/recupdate-after-update");
    }
}

// recboot's service for the INIT define, as [source, path, mode].
fn recboot_files() {
    if INPUTS.dist == () { throw "recboot packaging requires the dist input (tools/recboot/dist)"; }
    let init = DEFINES.INIT;
    if init == "systemd" {
        [[join_path(INPUTS.dist, "recboot-refresh.service"), "usr/lib/systemd/system/recboot-refresh.service", 0o644]]
    } else if init == "openrc" {
        [[join_path(INPUTS.dist, "recboot-refresh.openrc"), "etc/init.d/recboot-refresh", 0o755]]
    } else {
        throw "recboot packaging requires INIT (systemd or openrc), not '" + init + "'";
    }
}

fn install_recboot(root) {
    for file in recboot_files() {
        let dest = join_path(root, file[1]);
        mkdir(dirname(dest));
        copy_file(file[0], dest);
        chmod(dest, file[2]);
        target_mode(root, file[1], file[2]);
    }
    if DEFINES.INIT == "systemd" {
        // Enabled from /usr/lib, a base path: every update carries the link.
        switch_on(root, "usr/lib/systemd/system/recboot-refresh.service", "usr/lib/systemd/system/multi-user.target.wants/recboot-refresh.service");
    } else {
        switch_on(root, "etc/init.d/recboot-refresh", "etc/runlevels/default/recboot-refresh");
    }
}

// recguest's service and device rule, or its OpenRC script, as [file of the dist input, path, mode].
fn recguest_files() {
    if INPUTS.dist == () { throw "recguest packaging requires the dist input (tools/recguest/dist)"; }
    if DEFINES.INIT == "openrc" { return [["recguest.openrc", "etc/init.d/vm-guest-agents", 0o755]]; }
    if DEFINES.INIT != "systemd" { throw "recguest packaging requires INIT (systemd or openrc), not '" + DEFINES.INIT + "'"; }
    [["recguest.service", "usr/lib/systemd/system/recguest.service", 0o644],
     ["60-recguest.rules", "usr/lib/udev/rules.d/60-recguest.rules", 0o644]]
}

fn install_recguest(root) {
    for file in recguest_files() { put(root, file[1], read_file(join_path(INPUTS.dist, file[0])), file[2]); }
    if DEFINES.INIT == "openrc" { switch_on(root, "etc/init.d/vm-guest-agents", "etc/runlevels/default/vm-guest-agents"); }
}

// recagent's units, or its OpenRC service, with the tmpfiles rule, the polkit action and the login notice, as [file of the dist input, path].
fn recagent_files() {
    if DEFINES.INIT == "openrc" {
        return [["recagent.openrc", "etc/init.d/recagent"],
            ["org.levitateos.recagent.policy", "usr/share/polkit-1/actions/org.levitateos.recagent.policy"],
            ["recagent-notice.sh", "etc/profile.d/recagent-notice.sh"],
            ["recagent-notice.desktop", "etc/xdg/autostart/recagent-notice.desktop"]];
    }
    if DEFINES.INIT != "systemd" { throw "recagent packaging requires INIT (systemd or openrc), not '" + DEFINES.INIT + "'"; }
    [["recagent.socket", "usr/lib/systemd/system/recagent.socket"],
     ["recagent@.service", "usr/lib/systemd/system/recagent@.service"],
     ["recagent-stop.socket", "usr/lib/systemd/system/recagent-stop.socket"],
     ["recagent-stop@.service", "usr/lib/systemd/system/recagent-stop@.service"],
     ["recagent-rules.socket", "usr/lib/systemd/system/recagent-rules.socket"],
     ["recagent-watch.path", "usr/lib/systemd/system/recagent-watch.path"],
     ["recagent-watch.service", "usr/lib/systemd/system/recagent-watch.service"],
     ["recagent.conf", "usr/lib/tmpfiles.d/recagent.conf"],
     ["org.levitateos.recagent.policy", "usr/share/polkit-1/actions/org.levitateos.recagent.policy"],
     ["recagent-notice.sh", "etc/profile.d/recagent-notice.sh"],
     ["recagent-notice.desktop", "etc/xdg/autostart/recagent-notice.desktop"]]
}
fn recagent_units() { if DEFINES.INIT == "openrc" { ["recagent"] } else { ["recagent.socket", "recagent-stop.socket", "recagent-rules.socket", "recagent-watch.path"] } }
// Alpine's non-login bash (a terminal window) reads etc/bash, not profile.d, so
// OpenRC systems have a profile.d script there too. A login shell reads both
// folders: the copy leaves it to profile.d.
fn terminal_copy(root, name) {
    put(root, "etc/bash/" + name,
        "shopt -q login_shell && return\n" + read_file(join_path(root, "etc/profile.d/" + name)), 0o644);
}
fn recagent_enabled(unit) {
    if DEFINES.INIT == "openrc" { return "etc/runlevels/default/" + unit; }
    let target = if unit.ends_with(".path") { "paths" } else { "sockets" };
    "usr/lib/systemd/system/" + target + ".target.wants/" + unit
}

fn install_recagent(root) {
    if INPUTS.dist == () { throw "recagent packaging requires the dist input (tools/recagent/dist)"; }
    for file in recagent_files() {
        put(root, file[1], read_file(join_path(INPUTS.dist, file[0])), if file[1].starts_with("etc/init.d/") { 0o755 } else { 0o644 });
    }
    if DEFINES.INIT == "openrc" { terminal_copy(root, "recagent-notice.sh"); }
    // Enabled from /usr/lib with systemd, a base path: every update carries the link.
    for unit in recagent_units() {
        switch_on(root, (if DEFINES.INIT == "openrc" { "etc/init.d/" } else { "usr/lib/systemd/system/" }) + unit, recagent_enabled(unit));
    }
}

// recmcp's system files for the INIT define, from recmcp's `system/` folder
// at the pinned commit (`dist` input): the user units and Codex's config on
// systemd systems (LevitateOS, EmberOS), the profile script (also for
// terminals) and Codex's config on OpenRC (AcornOS). Every file under the folder is copied by tree,
// so the unit files are not named here.
fn install_recmcp(root) {
    if INPUTS.dist == () { throw "recmcp packaging requires the dist input (tools/recmcp/system)"; }
    let dist = INPUTS.dist;
    if DEFINES.SYSTEM_NAME == "" { throw "recmcp packaging requires SYSTEM_NAME (levitate, ember or acorn)"; }
    let config = read_file(join_path(dist, "etc/codex/config.toml.in"));
    if !config.contains("@SYSTEM@") { throw "recmcp's etc/codex/config.toml.in does not name @SYSTEM@"; }
    put(root, "etc/codex/config.toml", config.replace("@SYSTEM@", DEFINES.SYSTEM_NAME), 0o644);
    if DEFINES.INIT == "systemd" {
        let usr = join_path(dist, "usr");
        if !is_dir(usr) { throw "recmcp's system/ folder lacks usr/"; }
        mkdir(join_path(root, "usr"));
        copy_tree_contents(usr, join_path(root, "usr"));
    } else if DEFINES.INIT == "openrc" {
        let profile = join_path(dist, "etc/profile.d");
        if !is_dir(profile) { throw "recmcp's system/ folder lacks etc/profile.d/"; }
        mkdir(join_path(root, "etc/profile.d"));
        copy_tree_contents(profile, join_path(root, "etc/profile.d"));
        terminal_copy(root, "recmcp-connect.sh");
    } else {
        throw "recmcp packaging requires INIT (systemd or openrc), not '" + DEFINES.INIT + "'";
    }
}

fn verify(out) {
    if !is_file(out.program) { throw DEFINES.BIN + " program is missing"; }
    if !is_file(join_path(out.rootfs, install_path())) { throw "the installed package tree lacks /" + install_path(); }
    if DEFINES.BIN == "recipe" {
        for path in ["usr/libexec/recipe/ginux", "usr/libexec/recipe/recipe-ginux-guard",
                     "usr/libexec/ginux/ginux-helper",
                     "usr/libexec/ginux/ginux-image", "usr/libexec/ginux/ginux-runtime",
                     "usr/lib64/ginux/libginux_allocator.so", "usr/share/recipe/runtime/compiler.oci.tar",
                     "usr/share/recipe/runtime/root-reference", "usr/share/recipe/runtime/minimal.oci.tar",
                     "usr/share/recipe/runtime/minimal-reference", "etc/profile.d/recipe.sh",
                     "etc/sudoers.d/recipe-ginux"] {
            if !is_file(join_path(out.rootfs, path)) { throw "Recipe runtime is missing " + path; }
        }
        for path in ["usr/share/recipe/sources/levitate.toml", "usr/share/recipe/sources/levitate/index.json"] {
            if !is_file(join_path(out.rootfs, path)) { throw "Recipe's official source is missing " + path; }
        }
        for file in LICENCE_FILES {
            if !is_file(join_path(out.rootfs, "usr/share/licenses/" + file)) { throw "/usr/share/licenses/" + file + " is not installed"; }
        }
        for page in MAN_PAGES {
            let path = "usr/share/man/" + page[1] + "/" + page[0];
            if !is_file(join_path(out.rootfs, path)) { throw "/" + path + " is not installed"; }
        }
    }
    if DEFINES.BIN == "recboot" {
        for file in recboot_files() {
            if !is_file(join_path(out.rootfs, file[1])) { throw "recboot is missing /" + file[1]; }
        }
    }
    if DEFINES.BIN == "recguest" {
        for file in recguest_files() {
            if !is_file(join_path(out.rootfs, file[1])) { throw "recguest is missing /" + file[1]; }
        }
    }
    if DEFINES.BIN == "recagent" {
        for file in recagent_files() {
            if !is_file(join_path(out.rootfs, file[1])) { throw "recagent is missing /" + file[1]; }
        }
        if DEFINES.INIT == "openrc" && !is_file(join_path(out.rootfs, "etc/bash/recagent-notice.sh")) {
            throw "recagent is missing /etc/bash/recagent-notice.sh";
        }
        for unit in recagent_units() {
            if !exists(join_path(out.rootfs, recagent_enabled(unit))) { throw unit + " is not enabled in /" + recagent_enabled(unit); }
        }
    }
    if DEFINES.BIN == "recupdate" {
        for file in recupdate_files() {
            if !is_file(join_path(out.rootfs, file[1])) { throw "recupdate is missing /" + file[1]; }
        }
    }
    if DEFINES.BIN == "recmcp" {
        let config = join_path(out.rootfs, "etc/codex/config.toml");
        if !is_file(config) { throw "recmcp is missing /etc/codex/config.toml"; }
        if read_file(config).contains("@SYSTEM@") { throw "recmcp's /etc/codex/config.toml still names @SYSTEM@"; }
        if DEFINES.INIT == "systemd" {
            if !is_dir(join_path(out.rootfs, "usr/lib/systemd/user")) {
                throw "recmcp is missing /usr/lib/systemd/user";
            }
            for unit in ["recmcp-connect.service", "recmcp-connect.path"] {
                if !is_file(join_path(out.rootfs, "usr/lib/systemd/user/" + unit)) {
                    throw "recmcp's user unit /usr/lib/systemd/user/" + unit + " is missing";
                }
                if !exists(join_path(out.rootfs, "usr/lib/systemd/user/default.target.wants/" + unit)) {
                    throw "recmcp's user unit " + unit + " is not enabled for every user in /usr/lib/systemd/user/default.target.wants";
                }
            }
        }
        if DEFINES.INIT == "openrc" {
            if !is_dir(join_path(out.rootfs, "etc/profile.d")) { throw "recmcp is missing /etc/profile.d"; }
            if !is_file(join_path(out.rootfs, "etc/profile.d/recmcp-connect.sh")) {
                throw "recmcp is missing /etc/profile.d/recmcp-connect.sh";
            }
            if !is_file(join_path(out.rootfs, "etc/bash/recmcp-connect.sh")) {
                throw "recmcp is missing /etc/bash/recmcp-connect.sh";
            }
        }
    }
}
