// The Rust core utilities (uutils coreutils) as the default ones of a base
// tree, with GNU coreutils kept beside them. The package-effects steps of
// all three systems call `make_default` on the tree of the locked packages:
//
//   /usr/lib/uutils-coreutils/coreutils   the Rust program, all utilities in one
//   /usr/bin/ls (where GNU's was)         a link to it, for each utility
//   /usr/lib/gnu-coreutils/bin/ls         the GNU program, as the package made it
//
// The utilities are the programs the GNU coreutils packages of the system put
// in place and the Rust program lists itself (`coreutils --list`), worked out
// here at every build. A name another package owns (kill, hostname, more,
// uptime) and a utility the Rust program lacks (chcon, runcon; stdbuf on musl)
// stay as they are, and so do the ones it gets wrong (`faulty`, `musl_cannot`).
import "system-files.rhai" as system;

fn rust_program() { "usr/lib/uutils-coreutils/coreutils" }
fn gnu_dir() { "usr/lib/gnu-coreutils/bin" }
fn license_dir() { "usr/share/licenses/uutils-coreutils" }
// The folders on PATH, where a utility is replaced.
fn program_dirs() { ["usr/bin", "usr/sbin", "bin", "sbin"] }
// Utilities that stay GNU on every system for a fault in the Rust ones, all seen
// in 0.13.0. Take each out when a release has it right:
//   mv     to another filesystem gives every file the time of the move and drops
//          the set-user-ID bit of files inside a moved folder (uutils/coreutils
//          issue 6004)
//   sync   `sync FILE` waits until every filesystem is written out, not that file
//          alone, and does not tell when the file could not be written (fixed
//          after 0.13.0, pull request 14592)
//   paste  writes each line by itself (issue 15265)
//   split  `-n l/N`, `-n r/N` and `-C` write each line by itself (issue 17392)
fn faulty() { ["mv", "sync", "paste", "split"] }
// Utilities the static musl program lists and cannot do: it has no login
// records ("may show '0 users'" in its own help), which Alpine's GNU ones read
// through utmps.
fn musl_cannot() { ["pinky", "users", "who"] }

// `path` of the tree (relative to its root) as a link in the folder `dir`
// names it.
fn relative_link(dir, path) {
    let up = "";
    for part in dir.split("/") { up += "../"; }
    up + path
}

// The names the Rust program lists and does right. The glibc program is run with
// the tree's own loader and libraries; the musl one is static.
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
        if name == "" || faulty().contains(name) || (!glibc && musl_cannot().contains(name)) { continue; }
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

// `payload` is the output of uutils-coreutils.rhai or uutils-coreutils-build.rhai,
// `notice` the third-party notice of the crates in the program, and `gnu_paths`
// every path of the GNU coreutils packages in the tree, relative to its root.
fn make_default(root, payload, notice, gnu_paths) {
    for dir in [dirname(rust_program()), dirname(gnu_dir()), gnu_dir(), license_dir()] { system::directory(root, dir, 0o755); }
    copy_file(join_path(payload, "coreutils"), join_path(root, rust_program()));
    target_mode(root, rust_program(), 0o755);
    for file in [[join_path(payload, "LICENSE"), "LICENSE"], [notice, "THIRD-PARTY-LICENSES.txt"]] {
        system::put(root, license_dir() + "/" + file[1], read_file(file[0]), 0o644);
    }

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
    for name in ["ls", "cp", "rm", "cat", "chown", "id", "date"] {
        if !replaced.contains(name) { throw "the Rust core utilities did not take the place of " + name; }
    }
    log(replaced.len() + " core utilities are uutils coreutils; the GNU ones are in /" + gnu_dir());
}
