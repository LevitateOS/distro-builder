const RECIPE_API = 1;
// The uutils coreutils program for one C library (LIBC, "glibc" or "musl"),
// from the upstream release uutils-coreutils/metadata.rhai pins: the
// multi-call program `coreutils` and upstream's `LICENSE`. The package-effects
// step of LevitateOS and AcornOS puts it into the base (`core-utilities.rhai`);
// EmberOS's is compiled by uutils-coreutils-build.rhai.
// The archive depends on LIBC, the system's C library and not the build
// host's, so it is downloaded in build, not declared as SOURCES.
const NEEDS = #{
    defines: #{ LIBC: "glibc" },
    outputs: #{ payload: "directory" },
    network: ["github.com:443", "release-assets.githubusercontent.com:443"],
    memory_mib: 4096,
    runtime: "minimal",
};
const PACKAGE = #{ name: "uutils-coreutils", description: "The uutils coreutils program (Rust)" };
import "uutils-coreutils/metadata.rhai" as release;

fn archive_row() {
    if DEFINES.LIBC == "glibc" { return release::glibc(); }
    if DEFINES.LIBC == "musl" { return release::musl(); }
    throw "uutils coreutils is pinned for glibc and musl, not for " + DEFINES.LIBC;
}

fn build(src, out) {
    let row = archive_row();
    let archive = join_path(WORK, basename(row[2]));
    download(row[2], archive, row[3]);
    let unpacked = join_path(WORK, "unpacked");
    if is_dir(unpacked) { rm(unpacked); }
    mkdir(unpacked);
    extract(archive, unpacked);
    let dir = join_path(unpacked, basename(row[2]).replace(".tar.gz", ""));
    for file in ["coreutils", "LICENSE"] {
        if !is_file(join_path(dir, file)) { throw "the uutils release archive lacks " + file; }
        copy_file(join_path(dir, file), join_path(out, file));
    }
    chmod(join_path(out, "coreutils"), 0o755);
}

fn verify(out) {
    for file in ["coreutils", "LICENSE"] {
        if !is_file(join_path(out, file)) { throw "the uutils payload lacks " + file; }
    }
}
