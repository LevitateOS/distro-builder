const RECIPE_API = 1;
// Pinned Blood compiler toolchain and locked Rocky 10 Clang build dependencies.
//
// Downloads the official Blood v0.0.25 Linux x86_64 archive (verified by SHA-256)
// into `toolchain/blood/` and extracts the locked Rocky 10 Clang RPM set written
// by `cargo xtask base blood-deps` into `toolchain/clang/`.
const NEEDS = #{
    outputs: #{ toolchain: "directory" },
    network: ["github.com:443", "release-assets.githubusercontent.com:443", "dl.rockylinux.org:443"],
    network_max_bytes: 1073741824,
    memory_mib: 4096,
    storage_max_objects: 65536,
    timeout_secs: 900,
};
const PACKAGE = #{
    name: "blood-toolchain",
    version: "0.0.25",
    description: "Pinned Blood v0.0.25 compiler and locked Rocky 10 Clang toolchain",
};
import "sources/blood-deps-lock.rhai" as lock;

const BLOOD_VERSION = "0.0.25";
const BLOOD_URL = "https://github.com/anomalyco/blood/releases/download/v0.0.25/blood-0.0.25-linux-x86_64.tar.gz";
const BLOOD_SHA256 = "0c5e90877eda2a174500dbe02f37b35b0c5e771a7e60919b3eb42cb517fd7e84";

fn find_blood_root(unpacked) {
    if is_file(join_path(unpacked, "blood")) && is_dir(join_path(unpacked, "std-store")) {
        return unpacked;
    }
    for entry in glob_list(join_path(unpacked, "*")) {
        if is_dir(entry) && is_file(join_path(entry, "blood")) && is_dir(join_path(entry, "std-store")) {
            return entry;
        }
    }
    throw "Blood " + BLOOD_VERSION + " archive contains no directory with blood and std-store";
}

fn build(src, out) {
    let blood_archive = join_path(WORK, "blood.tar.gz");
    let blood_unpacked = join_path(WORK, "blood-unpacked");
    mkdir(blood_unpacked);
    download(BLOOD_URL, blood_archive, BLOOD_SHA256);
    extract(blood_archive, blood_unpacked);
    let blood_root = find_blood_root(blood_unpacked);
    let blood_out = join_path(out, "blood");
    mkdir(blood_out);
    copy_tree_contents(blood_root, blood_out);
    chmod(join_path(blood_out, "blood"), 0o755);

    let rpms = join_path(WORK, "rpms");
    mkdir(rpms);
    let clang_out = join_path(out, "clang");
    mkdir(clang_out);
    let rows = lock::packages();
    let total = rows.len();
    let done = 0;
    progress(0, total, "files");
    for row in rows {
        let file = join_path(rpms, basename(row[2]));
        try { download(row[2], file, row[3]); }
        catch (err) {
            throw "downloading " + row[1] + " failed (" + err + "); if that error is a 404 or a mismatch, neither upstream nor the mirror has it: run `cargo xtask mirror check` to see which pinned files the mirror lacks, then `cargo xtask mirror sync`, or relock (cargo xtask base blood-deps)";
        }
        done += 1;
        progress(done, total, "files");
    }

    for rpm in glob_list(join_path(rpms, "*.rpm")) {
        let cpio_file = rpm + ".cpio";
        let script = "rpm2cpio '" + rpm + "' > '" + cpio_file + "' || exit 1\n"
            + "cpio -idmu --quiet --no-preserve-owner './usr/*' < '" + cpio_file + "'\n"
            + "cpio -it --quiet './usr/*' < '" + cpio_file + "' | while IFS= read -r p; do\n"
            + "  if [ -d \"$p\" ] && [ ! -L \"$p\" ] && [ ! -w \"$p\" ]; then chmod u+w -- \"$p\"; fi\n"
            + "done\n"
            + "rm -f '" + cpio_file + "'\n"
            + "true\n";
        shell_in(clang_out, script);
    }
    shell_in(clang_out, "chmod -R u+w .");

    let doc = join_path(clang_out, "usr/share/doc");
    if is_dir(doc) { rm(doc); }
    for ld_name in ["ld", "ld.bfd", "ld.gold"] {
        let p = join_path(clang_out, "usr/bin/" + ld_name);
        if is_file(p) { rm(p); }
    }

    let clang_bin = join_path(clang_out, "usr/bin/clang");
    if !is_file(clang_bin) {
        throw "clang is not available in the locked RPMs (sources/blood-deps-lock.rhai)";
    }
    let ld_path = join_path(clang_out, "usr/lib64") + ":/usr/lib64:/usr/lib";
    let env = #{ LD_LIBRARY_PATH: ld_path };
    let blood_ver = trim(exec_output(join_path(blood_out, "blood"), ["--version"]));
    let clang_ver = trim(exec_output(clang_bin, ["--version"], #{ env: env }));
    if blood_ver == "" { throw "blood --version returned empty output"; }
    if clang_ver == "" { throw "clang --version returned empty output"; }
}

fn verify(out) {
    for rel in ["blood/blood", "blood/std-store", "blood/LICENSE", "blood/THIRD-PARTY-NOTICES.md", "clang/usr/bin/clang"] {
        let path = join_path(out, rel);
        if !exists(path) {
            throw "blood-toolchain is missing " + rel;
        }
    }
}
