const RECIPE_API = 1;
// Compiles recsecret and pam_recsecret.so (tools/recsecret) in the variant's
// apps-build root so pam_recsecret.so links the distro's own C library:
//   - on glibc (LevitateOS): /usr/lib64/security/pam_recsecret.so
//   - on musl (AcornOS): /usr/lib/security/pam_recsecret.so, compiled with
//     `-C target-feature=-crt-static` because a PAM module must be a shared
//     library.
//   --input source=<offline source closure of tools/recsecret>
//   --define LIBC=<glibc|musl>
//   --define INIT=<systemd|openrc>
const NEEDS = #{
    inputs: #{ source: "directory" },
    defines: #{ LIBC: "", INIT: "" },
    outputs: #{ rootfs: "directory" },
    memory_mib: 8192,
    storage_max_bytes: 6442450944,
    storage_max_objects: 262144,
    timeout_secs: 7200,
};
const PACKAGE = #{ name: "recsecret" };

fn target_dir() { join_path(WORK, "target") }
fn crate_dir() { join_path(INPUTS.source, "tools/recsecret") }

fn cargo_env(extra_rustflags) {
    let env = #{
        HOME: WORK,
        LC_ALL: "C",
        CARGO_HOME: join_path(WORK, "cargo"),
        CARGO_BUILD_JOBS: JOBS.to_string(),
        CARGO_INCREMENTAL: "0",
        CARGO_PROFILE_RELEASE_STRIP: "true",
        CARGO_PROFILE_RELEASE_LTO: "thin",
        CARGO_PROFILE_RELEASE_CODEGEN_UNITS: "1",
    };
    if extra_rustflags != "" {
        env.RUSTFLAGS = extra_rustflags;
    }
    env
}

fn check_defines() {
    if DEFINES.LIBC != "glibc" && DEFINES.LIBC != "musl" {
        throw "recsecret.rhai needs --define LIBC=glibc or musl, got '" + DEFINES.LIBC + "'";
    }
    if DEFINES.INIT != "systemd" && DEFINES.INIT != "openrc" {
        throw "recsecret.rhai needs --define INIT=systemd or openrc, got '" + DEFINES.INIT + "'";
    }
}

fn build(src, out) {
    check_defines();
    for tool in ["/usr/bin/cargo", "/usr/bin/rustc", "/usr/bin/cc"] {
        if !is_file(tool) {
            throw "this root has no " + tool + ": recsecret is compiled in the variant's apps-build root";
        }
    }
    if is_dir(target_dir()) { rm(target_dir()); }
    let vendor_cfg = "source.vendored-sources.directory=\"" + join_path(INPUTS.source, "vendor") + "\"";

    // Build recsecret binary.
    progress(0, 2, "compiling recsecret");
    exec_checked("cargo", ["build", "--release", "--locked", "--offline",
        "--manifest-path", join_path(INPUTS.source, "Cargo.toml"),
        "--target-dir", target_dir(),
        "--config", vendor_cfg,
        "-p", "recsecret"], #{ cwd: INPUTS.source, env: cargo_env("") });

    // Build pam_recsecret.so shared library (musl requires -crt-static).
    progress(1, 2, "compiling pam_recsecret.so");
    let pam_flags = if DEFINES.LIBC == "musl" { "-C target-feature=-crt-static" } else { "" };
    exec_checked("cargo", ["build", "--release", "--locked", "--offline",
        "--manifest-path", join_path(INPUTS.source, "Cargo.toml"),
        "--target-dir", target_dir(),
        "--config", vendor_cfg,
        "-p", "pam_recsecret"], #{ cwd: INPUTS.source, env: cargo_env(pam_flags) });

    let pam_dest = if DEFINES.LIBC == "glibc" {
        "usr/lib64/security/pam_recsecret.so"
    } else {
        "usr/lib/security/pam_recsecret.so"
    };
    let files = [
        ["usr/bin/recsecret", 0o755, join_path(target_dir(), "release/recsecret")],
        [pam_dest, 0o755, join_path(target_dir(), "release/libpam_recsecret.so")],
        ["usr/share/dbus-1/services/org.freedesktop.secrets.service", 0o644,
            join_path(crate_dir(), "dist/org.freedesktop.secrets.service")],
        ["usr/share/licenses/recsecret/LICENSE-MIT", 0o644, join_path(INPUTS.source, "notice/LICENSE-MIT")],
        ["usr/share/licenses/recsecret/LICENSE-APACHE", 0o644, join_path(INPUTS.source, "notice/LICENSE-APACHE")],
        ["usr/share/licenses/recsecret/THIRD-PARTY-LICENSES.txt", 0o644, join_path(INPUTS.source, "notice/THIRD-PARTY-LICENSES.txt")],
    ];
    if DEFINES.INIT == "systemd" {
        files.push(["usr/lib/systemd/user/recsecret.service", 0o644,
            join_path(crate_dir(), "dist/recsecret.service")]);
    }
    for f in files {
        if !is_file(f[2]) { throw "recsecret build output missing " + f[2]; }
        let dest = join_path(out, f[0]);
        mkdir(dirname(dest));
        copy_file(f[2], dest);
        chmod(dest, f[1]);
        target_mode(out, f[0], f[1]);
    }
    progress(2, 2, "done");
}

fn verify(out) {
    let pam_dest = if DEFINES.LIBC == "glibc" {
        "usr/lib64/security/pam_recsecret.so"
    } else {
        "usr/lib/security/pam_recsecret.so"
    };
    for p in ["usr/bin/recsecret", pam_dest, "usr/share/dbus-1/services/org.freedesktop.secrets.service"] {
        if !is_file(join_path(out, p)) { throw "/" + p + " is not installed"; }
    }
}
