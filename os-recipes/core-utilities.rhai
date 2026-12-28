// The Rust core utilities (uutils coreutils) of a base tree. The package-effects
// steps of all three systems put them into the tree of the locked packages:
//
//   /usr/lib/uutils-coreutils/coreutils   the Rust program, all utilities in one
//   /usr/bin/ls (where GNU's was)         a link to it, for each utility
//
// On LevitateOS and EmberOS (`make_only`) they are the only ones: GNU's programs
// and what only those use leave the tree. On AcornOS (`make_default`) GNU's stay
// beside them:
//
//   /usr/lib/gnu-coreutils/bin/ls         the GNU program, as the package made it
//
// The utilities are the programs the GNU coreutils packages of the system put
// in place and the Rust program lists itself (`coreutils --list`), worked out
// here at every build. A name another package owns (kill, hostname, more,
// uptime) stays as it is. A utility the Rust program lacks leaves LevitateOS and
// EmberOS (chcon, runcon) and stays GNU on AcornOS (stdbuf), and so do the ones
// that are better there as GNU's (`musl_keeps`).
import "system-files.rhai" as system;

fn rust_program() { "usr/lib/uutils-coreutils/coreutils" }
fn gnu_dir() { "usr/lib/gnu-coreutils/bin" }
fn license_dir() { "usr/share/licenses/uutils-coreutils" }
// The folders on PATH, where a utility is replaced.
fn program_dirs() { ["usr/bin", "usr/sbin", "bin", "sbin"] }
// Utilities that stay GNU on AcornOS. `mv` to another filesystem gives every file
// the time of the move and drops the set-user-ID bit of files inside a moved
// folder (uutils/coreutils issue 6004, open at 0.13.0). The static musl program
// has no login records ("may show '0 users'" in its own help), which Alpine's GNU
// `pinky`, `users` and `who` read through utmps.
fn musl_keeps() { ["mv", "pinky", "users", "who"] }
// The folders whose files of the coreutils packages belong to the GNU programs
// (the links in .build-id name those programs).
fn gnu_only_dirs() {
    ["usr/libexec/coreutils/", "usr/share/doc/coreutils-common/", "usr/share/locale/", "usr/lib/.build-id/"]
}
// The ones of them that only coreutils' files are in.
fn gnu_own_dirs() { ["usr/libexec/coreutils", "usr/share/doc/coreutils-common"] }

// `path` of the tree (relative to its root) as a link in the folder `dir`
// names it.
fn relative_link(dir, path) {
    let up = "";
    for part in dir.split("/") { up += "../"; }
    up + path
}

// The names the Rust program takes over. The glibc program is run with the tree's
// own loader and libraries; the musl one is static.
fn listed(root) {
    let program = join_path(root, rust_program());
    let loader = join_path(root, "usr/lib64/ld-linux-x86-64.so.2");
    let glibc = is_file(loader);
    let text = if glibc {
        exec_output(loader, ["--library-path", join_path(root, "usr/lib64"), program, "--list"])
    } else {
        exec_output(program, ["--list"])
    };
    let names = #{};
    for line in text.split("\n") {
        let name = trim(line);
        if name == "" || (!glibc && musl_keeps().contains(name)) { continue; }
        names[name] = true;
    }
    names
}

// The paths of the GNU coreutils packages (coreutils, coreutils-common) of an RPM
// system, from the composed tree's `owners` (owners.txt, `<package id> <path>`
// lines). Split at their ids, so the other packages' lines are not walked one by one.
fn rpm_paths(owners) {
    let paths = [];
    let records = ("\n" + owners).split("\ncoreutils-");
    records.remove(0);
    for record in records {
        let line = record.split("\n")[0];
        paths.push(line.sub_string(line.index_of(" ") + 1));
    }
    paths
}

// Puts the Rust program and its licences into the tree. `payload` is the output of
// uutils-coreutils.rhai or uutils-coreutils-build.rhai, `notice` the third-party
// notice of the crates in the program.
fn put_program(root, payload, notice) {
    for dir in [dirname(rust_program()), license_dir()] { system::directory(root, dir, 0o755); }
    copy_file(join_path(payload, "coreutils"), join_path(root, rust_program()));
    target_mode(root, rust_program(), 0o755);
    for file in [[join_path(payload, "LICENSE"), "LICENSE"], [notice, "THIRD-PARTY-LICENSES.txt"]] {
        system::put(root, license_dir() + "/" + file[1], read_file(file[0]), 0o644);
    }
}

fn check_replaced(names) {
    for name in ["ls", "cp", "rm", "cat", "chown", "id", "date"] {
        if !names.contains(name) { throw "the Rust core utilities did not take the place of " + name; }
    }
}

// LevitateOS and EmberOS: the Rust core utilities are the only ones. `owners` is
// the text of owners.txt. Of the coreutils packages stay the manual (the pages of
// the utilities and the info file), its licence, and the colour settings of `ls`
// (/etc/DIR_COLORS*, /etc/profile.d/colorls.*).
fn make_only(root, payload, notice, owners) {
    put_program(root, payload, notice);
    let rust = listed(root);
    // A GNU program is moved here before it is deleted: the move takes its recorded
    // metadata off its path, where the tree then has a link instead of a file.
    let leaving = dirname(rust_program()) + "/leaving";
    let replaced = [];
    let dropped = [];
    for path in rpm_paths(owners) {
        let name = basename(path);
        if program_dirs().contains(dirname(path)) {
            if !exists(join_path(root, path)) { throw "the tree lacks /" + path + ", which its coreutils package ships"; }
            target_move(root, path, leaving);
            rm(join_path(root, leaving));
            if name in rust {
                system::link(root, path, relative_link(dirname(path), rust_program()));
                replaced.push(name);
            } else {
                dropped.push(name);
            }
        } else if gnu_only_dirs().some(|dir| path.starts_with(dir)) {
            rm(join_path(root, path));
        }
    }
    for name in dropped { rm(join_path(root, "usr/share/man/man1/" + name + ".1*")); }
    for dir in gnu_own_dirs() { rm(join_path(root, dir)); }
    check_replaced(replaced);
    log(replaced.len() + " core utilities are uutils coreutils and no GNU one is left; without a Rust one: " + dropped);
}

// AcornOS: the Rust core utilities are the default ones, with GNU's beside them.
// `gnu_paths` is every path of the GNU coreutils packages in the tree, relative
// to its root.
fn make_default(root, payload, notice, gnu_paths) {
    put_program(root, payload, notice);
    for dir in [dirname(gnu_dir()), gnu_dir()] { system::directory(root, dir, 0o755); }
    let rust = listed(root);
    let links = #{};
    for line in shell_output("cd '" + root + "' && for d in usr/bin usr/sbin bin sbin; do [ -L $d ] || for f in $d/*; do " +
                             "[ -L \"$f\" ] && printf '%s %s\\n' \"$f\" \"$(readlink \"$f\")\"; done; done; true").split("\n") {
        let space = line.index_of(" ");
        if space > 0 { links[line.sub_string(0, space)] = line.sub_string(space + 1); }
    }
    let replaced = [];
    for path in gnu_paths {
        let name = basename(path);
        if !program_dirs().contains(dirname(path)) || !(name in rust) { continue; }
        if !exists(join_path(root, path)) { throw "the tree lacks /" + path + ", which its coreutils package ships"; }
        let gnu = gnu_dir() + "/" + name;
        if exists(join_path(root, gnu)) { throw "the coreutils packages ship two programs named " + name; }
        if path in links {
            // Alpine's coreutils is one program too, /bin/coreutils, with a
            // link to it for each utility. It stays; the GNU folder links to it.
            let program = "bin/" + basename(links[path]);
            if basename(program) in rust || !gnu_paths.contains(program) || (program in links) {
                throw "the GNU utility /" + path + " links to " + links[path] + ", not to a program of its packages that stays in place";
            }
            system::link(root, gnu, relative_link(gnu_dir(), program));
        } else {
            target_move(root, path, gnu);
        }
        system::link(root, path, relative_link(dirname(path), rust_program()));
        replaced.push(name);
    }
    check_replaced(replaced);
    log(replaced.len() + " core utilities are uutils coreutils; the GNU ones are in /" + gnu_dir());
}
