const RECIPE_API = 1;
// The root the desktop apps (tools/gui/) are compiled in for BLOODLOSS: the
// base lock's RPMs and the apps-build lock's, without firmware and without
// their scripts.
const NEEDS = #{ inputs: #{ composed: "directory" }, outputs: #{ root: "directory" }, memory_mib: 8192, storage_max_objects: 262144, timeout_secs: 7200, runtime: "minimal" };
const PACKAGE = #{ name: "bloodloss-rpm-apps-build-root", description: "The Fedora 45 root BLOODLOSS desktop apps are compiled in" };
import "sources/bloodloss-rpm-lock.rhai" as lock;
import "sources/bloodloss-rpm-apps-build-lock.rhai" as build_lock;

fn wanted(name) { !name.contains("firmware") && !name.contains("microcode") }

fn root_rows() {
    let rows = [];
    for rpms in [lock::packages(), build_lock::packages()] { for rpm in rpms { if wanted(rpm[0]) { rows.push(rpm); } } }
    rows
}

fn composed_file(name) { join_path(INPUTS.composed, name) }

fn verify_inputs() {
    if !is_file(composed_file("tree.tar")) { throw "the composed input lacks tree.tar"; }
    let lines = [];
    for line in read_file(composed_file("packages.txt")).split("\n") {
        let line = trim(line);
        if line != "" { lines.push(line); }
    }
    let expected = root_rows();
    if lines.len() != expected.len() {
        throw "the composed root is made of " + lines.len() + " packages, the locks name " + expected.len();
    }
    for i in 0..expected.len() {
        if lines[i].split(" ")[0] != expected[i][3].to_lower() {
            throw "package " + (i + 1) + " of the composed root is " + lines[i] + ", the locks name " + expected[i][1];
        }
    }
}

fn missing(root) {
    for path in ["usr/bin/g++", "usr/bin/ld", "usr/bin/make", "usr/bin/cmake", "usr/bin/sh",
                 "usr/lib64/cmake/Qt6Widgets/Qt6WidgetsConfig.cmake", "usr/lib64/cmake/Qt6Svg/Qt6SvgConfig.cmake",
                 "usr/bin/cargo", "usr/bin/rustc", "usr/bin/cc",
                 "usr/lib64/libpam.so", "usr/lib64/libinput.so", "usr/lib64/libxkbcommon.so"] {
        if !exists(join_path(root, path)) { return "/" + path; }
    }
    ""
}

fn build(src, out) {
    verify_inputs();
    log("Copying the composed Fedora " + lock::release() + " compiler root...");
    progress(0, 0, "copying the composed root");
    target_unpack_tree(composed_file("tree.tar"), out);
    if !exists(join_path(out, "usr/bin/ld")) {
        if !is_file(join_path(out, "usr/bin/ld.bfd")) { throw "the root has no linker (/usr/bin/ld.bfd)"; }
        ln_force("ld.bfd", join_path(out, "usr/bin/ld"));
    }
}

fn verify(out) {
    let gap = missing(out);
    if gap != "" { throw "the unpacked root lacks " + gap + ": add the package that has it to desktop.apps_build_packages and lock again"; }
}
