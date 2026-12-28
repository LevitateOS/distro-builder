// What linux-compile and linux put before every kernel `make`. Imported only
// by those two recipes (distro-builder does not evaluate this module).

/// Environment prefix for kernel make invocations.
///
/// Resolve BISON_PKGDATADIR from the active `bison` on PATH so this works
/// with either host tools or `linux-deps` extracted tools.
fn env_prefix() {
    let env = "";
    let bison = "";
    if shell_status("command -v bison >/dev/null 2>&1") == 0 {
        bison = trim(shell_output("command -v bison"));
    }
    if bison != "" {
        let bison_pkgdatadir = join_path(dirname(dirname(bison)), "share/bison");
        if is_dir(bison_pkgdatadir) {
            env += "BISON_PKGDATADIR='" + bison_pkgdatadir + "' ";
        }
    }

    // Prefer m4 next to bison. Some packaged bison binaries use a hardcoded
    // fallback m4 path that may not exist on the host.
    let m4 = "";
    if bison != "" {
        let sibling_m4 = join_path(dirname(bison), "m4");
        if is_file(sibling_m4) {
            m4 = sibling_m4;
        }
    }
    if m4 == "" && shell_status("command -v m4 >/dev/null 2>&1") == 0 {
        m4 = trim(shell_output("command -v m4"));
    }
    if m4 != "" {
        env += "M4='" + m4 + "' ";
    }

    // Host tools (objtool, scripts/*) need libelf headers/libs.
    if bison != "" {
        let tools_usr = dirname(dirname(bison));
        let include_dir = join_path(tools_usr, "include");
        if is_dir(include_dir) {
            env += "C_INCLUDE_PATH='" + include_dir + "' ";
        }

        let lib_search_path = "";
        let lib64_dir = join_path(tools_usr, "lib64");
        if is_dir(lib64_dir) {
            lib_search_path = lib64_dir;
        }
        let lib_dir = join_path(tools_usr, "lib");
        if is_dir(lib_dir) {
            if lib_search_path != "" {
                lib_search_path += ":";
            }
            lib_search_path += lib_dir;
        }
        if lib_search_path != "" {
            env += "LIBRARY_PATH='" + lib_search_path + "' ";
            env += "LD_LIBRARY_PATH='" + lib_search_path + "' ";
        }

        // The tools tree's perl carries the distribution's absolute @INC
        // (/usr/local/lib64/perl5/...), which does not follow it into the
        // tree: core modules (strict.pm, needed by lib/build_OID_registry)
        // are in the tree's own perl5 directories, so name them. Without
        // this every perl script in the build fails to find its modules.
        let perl_paths = "";
        for dir in ["share/perl5", "share/perl5/vendor_perl", "lib64/perl5", "lib64/perl5/vendor_perl", "share/perl5/5.40", "lib64/perl5/5.40"] {
            let perl_dir = join_path(tools_usr, dir);
            if is_dir(perl_dir) {
                if perl_paths != "" { perl_paths += ":"; }
                perl_paths += perl_dir;
            }
        }
        if perl_paths != "" {
            env += "PERL5LIB='" + perl_paths + "' ";
        }
    }

    env
}
