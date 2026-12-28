const RECIPE_API = 1;
// The uutils coreutils program for EmberOS, compiled from the release that
// uutils-coreutils/metadata.rhai pins: the multi-call program `coreutils` and
// upstream's `LICENSE`, as uutils-coreutils.rhai gives them for the other
// systems. Upstream's glibc program needs a newer glibc than Rocky Linux 10 has,
// and its static musl one knows neither NSS accounts nor login records.
//
// It runs in Recipe's usual root, the pinned compiler image, which is Rocky
// Linux 10 with its glibc. The source is upstream's commit, and cargo fetches
// the crates its Cargo.lock names, each checked against the digest there; the
// compile itself runs offline. Upstream's `openssl` feature is on, as in its own
// release, but linked to the system's OpenSSL (OPENSSL_NO_VENDOR: libcrypto, and
// libssl for its start function) instead of a copy inside the program. Upstream
// also trains its release with a profile (PGO); this compile does not.
//
// The builder keeps the result as the prebuilt `core-utilities ember`
// (distro/builder/src/core_utilities.rs).
const NEEDS = #{
    outputs: #{ payload: "directory" },
    network: ["github.com:443", "index.crates.io:443", "static.crates.io:443", "dl.rockylinux.org:443"],
    memory_mib: 8192,
    storage_max_bytes: 6442450944,
    storage_max_objects: 262144,
    timeout_secs: 7200,
};
const PACKAGE = #{ name: "uutils-coreutils-build", description: "The uutils coreutils program (Rust), compiled for EmberOS" };
import "uutils-coreutils/metadata.rhai" as release;

const GIT = "https://github.com/uutils/coreutils";
// The target and features distro/builder/src/core_utilities.rs (BUILDS) names
// for the notice of the crates.
const TARGET = "x86_64-unknown-linux-gnu";
const FEATURES = "feat_os_unix,openssl";

// OpenSSL as the openssl-sys crate looks for it: the header files of the pinned
// package, and the image's own libraries under the names the linker asks for.
fn openssl_dir() {
    let row = release::openssl_headers();
    let archive = join_path(WORK, basename(row[2]));
    download(row[2], archive, row[3]);
    let dir = join_path(WORK, "openssl");
    if is_dir(dir) { rm(dir); }
    target_extract_rpm(archive, dir);
    mkdir(join_path(dir, "link"));
    for name in ["crypto", "ssl"] {
        exec_checked("ln", ["-s", "/usr/lib64/lib" + name + ".so.3", join_path(dir, "link/lib" + name + ".so")]);
    }
    dir
}

// "2.4" as [2, 4], so that 2.39 is newer than 2.4.
fn numbers(version) { version.split(".").map(|part| parse_int(part)) }
fn newer(a, b) {
    let a = numbers(a);
    let b = numbers(b);
    if a[0] != b[0] { a[0] > b[0] } else { a[1] > b[1] }
}

// Stops when the program asks for a glibc newer than EmberOS's, or for a
// library EmberOS's base does not have.
fn check_needs(program) {
    let newest = "2.0";
    for word in exec_output("readelf", ["--wide", "--version-info", program]).split(" ") {
        let word = trim(word);
        if !word.starts_with("GLIBC_") { continue; }
        let version = word.sub_string(6);
        if version.split(".").len() < 2 { continue; }
        if newer(version, newest) { newest = version; }
    }
    if newest == "2.0" { throw "readelf names no glibc version the program needs"; }
    if newer(newest, release::glibc_limit()) {
        throw "the compiled coreutils needs glibc " + newest + ", and EmberOS has " + release::glibc_limit() +
              ": the compiler image's glibc is newer than Rocky Linux 10's";
    }
    let known = ["libc.so.6", "libm.so.6", "libgcc_s.so.1", "libcrypto.so.3", "libssl.so.3", "ld-linux-x86-64.so.2"];
    let crypto = false;
    for line in exec_output("readelf", ["--wide", "--dynamic", program]).split("\n") {
        if !line.contains("(NEEDED)") { continue; }
        let library = line.split("[")[1].split("]")[0];
        if !known.contains(library) { throw "the compiled coreutils needs " + library + ", which is not expected of it"; }
        if library == "libcrypto.so.3" { crypto = true; }
    }
    if !crypto { throw "the compiled coreutils does not use the system's libcrypto"; }
    log("coreutils needs glibc " + newest + " or newer");
}

fn build(src, out) {
    let source = join_path(WORK, "source");
    git_checkout(GIT, source, release::commit());
    let openssl = openssl_dir();
    let env = #{
        HOME: WORK,
        // The program carries its messages in the language of the build: English.
        LANG: "C",
        LC_ALL: "C",
        CARGO_HOME: join_path(WORK, "cargo"),
        CARGO_BUILD_JOBS: JOBS.to_string(),
        CARGO_INCREMENTAL: "0",
        CARGO_PROFILE_RELEASE_STRIP: "true",
        OPENSSL_NO_VENDOR: "1",
        OPENSSL_INCLUDE_DIR: join_path(openssl, "usr/include"),
        OPENSSL_LIB_DIR: join_path(openssl, "link"),
        LD_LIBRARY_PATH: "/usr/lib",
    };
    progress(0, 0, "downloading the crates (cargo fetch)");
    exec_checked("cargo", ["fetch", "--locked", "--target", TARGET], #{ cwd: source, env: env });
    progress(0, 0, "compiling coreutils (cargo build)");
    let target_dir = join_path(WORK, "target");
    exec_checked("cargo", ["build", "--release", "--locked", "--offline", "--bin", "coreutils", "--features", FEATURES,
        "--target", TARGET, "--target-dir", target_dir], #{ cwd: source, env: env });

    let program = join_path(target_dir, TARGET + "/release/coreutils");
    check_needs(program);
    let version = trim(exec_output(program, ["ls", "--version"]).split("\n")[0]);
    if !version.ends_with(" " + release::version()) {
        throw "the compiled coreutils says it is " + version + ", not " + release::version();
    }
    copy_file(program, join_path(out, "coreutils"));
    chmod(join_path(out, "coreutils"), 0o755);
    copy_file(join_path(source, "LICENSE"), join_path(out, "LICENSE"));
}

fn verify(out) {
    for file in ["coreutils", "LICENSE"] {
        if !is_file(join_path(out, file)) { throw "the uutils payload lacks " + file; }
    }
}
