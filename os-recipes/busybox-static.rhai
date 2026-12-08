const RECIPE_API = 1;
// The static busybox the live and the installed initramfs run (recinit), for
// both variants: busybox.net's source built against musl, both pinned by
// SHA-256, with the committed configuration `busybox/config`. The build root
// is the compiler image with the Rocky kernel-deps tools (`linux-deps`) on
// PATH: their gcc, make and kernel headers. musl is built first into
// WORK/musl, with the kernel headers busybox needs copied into its include
// folder; busybox is then built with musl-gcc, with the time fixed, so the
// same sources give the same binary (the busybox-reproducible scenario checks
// it).
//
// musl gets two fixes from musl's master branch before it is built (the
// files in busybox/musl-patches, pinned below by SHA-256): 7813e911
// (CVE-2026-107891, integer overflow in regcomp) and 67219f01
// (CVE-2026-6042, the iconv gb18030 decoder). Both apply to 1.2.6 as they
// are. The build root has no `patch` program, so _apply_patch applies them
// with exact text replacements.
//
// The builder passes four inputs (distro-builder release::busybox_build):
//   config        busybox/config, the whole .config
//   applets       busybox/applets.expected, the applets the binary should
//                 have (the list of busybox.net's 1.35.0 binary this
//                 replaced), each deliberate drop written `-<applet>  # reason`
//   init_applets  the applets recinit's inits run, one per line, written by
//                 the builder from recinit's INSTALL_INIT_APPLETS,
//                 LIVE_INIT_APPLETS and TEST_HOOKS_APPLETS
//   musl_patches  busybox/musl-patches
const NEEDS = #{
    inputs: #{ config: "file", applets: "file", init_applets: "file", musl_patches: "directory" },
    outputs: #{ busybox: "file" },
    network: ["busybox.net:443", "musl.libc.org:443"],
    memory_mib: 4096,
    // The archive taken out of the run is /work (both sources and the
    // dependency's ~19k-entry tools tree) plus /out.
    storage_max_objects: 65536,
};
const PACKAGE = #{ name: "busybox-static", version: "1.37.0", description: "Static busybox for the initramfs" };
const SOURCES = #{
    busybox: #{
        url: "https://busybox.net/downloads/busybox-1.37.0.tar.bz2",
        sha256: "3311dff32e746499f4df0d5df04d7eb396382d7e108bb9250e7b519b837043a4",
    },
    musl: #{
        url: "https://musl.libc.org/releases/musl-1.2.6.tar.gz",
        sha256: "d585fd3b613c66151fc3249e8ed44f77020cb5e6c1e635a616d3f9f82460512a",
    },
};

let build_deps = ["linux-deps"];

// The build time every timestamp in the binary takes: busybox 1.37.0's
// release day, 2024-09-27 00:00:00 UTC.
const BUILD_EPOCH = "1727395200";

// The kernel header folders busybox includes, copied from the tools root's
// kernel-headers into musl's include folder.
const KERNEL_HEADER_DIRS = ["linux", "asm", "asm-generic", "mtd"];

// The musl patches, in the order they are applied, with their SHA-256.
const MUSL_PATCHES = [
    ["01-regex-avoid-int-overflow-in-regcomp.patch", "dd487e58214013aabd6a07d3a9df85213068e0526752f33ead1f4d65693266ab"],
    ["02-iconv-fix-gb18030-decoder.patch", "1d0be2e72b9d5bd16546b923aa8af861d271322f01644716a81823bec4065c99"],
];

// What build leaves in WORK for verify, which starts no program.
const LIST_FILE = "busybox-list.txt";
const HEADERS_FILE = "busybox-program-headers.txt";

/// The shell prefix of every compile: the tools' include and library
/// folders (which hold glibc's headers) out of the environment, so musl-gcc
/// sees only musl and the kernel headers; the clock, locale and build names
/// fixed.
fn _env() {
    "unset C_INCLUDE_PATH CPLUS_INCLUDE_PATH LIBRARY_PATH CFLAGS CPPFLAGS LDFLAGS; " +
    "export TZ=UTC LC_ALL=C SOURCE_DATE_EPOCH=" + BUILD_EPOCH +
    " KBUILD_BUILD_TIMESTAMP=@" + BUILD_EPOCH +
    " KBUILD_BUILD_USER=levitate KBUILD_BUILD_HOST=levitate; "
}

/// `items` joined with ", ".
fn _join(items) {
    let text = "";
    for item in items {
        if text != "" { text += ", "; }
        text += item;
    }
    text
}

/// The `CONFIG_` lines of a .config (set, and "is not set"), as a map.
fn _config_lines(path) {
    let lines = #{};
    for line in read_file(path).split("\n") {
        let line = trim(line);
        if line.starts_with("CONFIG_") || line.starts_with("# CONFIG_") {
            lines[line] = true;
        }
    }
    lines
}

/// The line count of a hunk range, `start,count` or `start` (one line).
fn _hunk_count(range) {
    let comma = range.index_of(",");
    if comma < 0 { return 1; }
    parse_int(range.sub_string(comma + 1))
}

/// Apply the unified diff `patch` (paths `a/...` and `b/...`, as git writes
/// them) to `tree` with exact text replacements: each hunk's old text, as
/// whole lines, must be in its file exactly once, and is replaced by its new
/// text; a hunk from /dev/null makes a new file. Anything else fails.
fn _apply_patch(patch, tree) {
    let name = basename(patch);
    let lines = read_file(patch).split("\n");
    let i = 0;
    let target = "";
    let hunks = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        if line.starts_with("+++ ") {
            let path = trim(line.sub_string(4));
            if !path.starts_with("b/") { throw name + ": the file " + path + " is not a b/ path"; }
            target = join_path(tree, path.sub_string(2));
            continue;
        }
        if !line.starts_with("@@ ") { continue; }
        if target == "" { throw name + ": a hunk comes before its file"; }
        hunks += 1;
        let fields = line.split(" ");
        let old_left = _hunk_count(fields[1].sub_string(1));
        let new_left = _hunk_count(fields[2].sub_string(1));
        let before = "";
        let after = "";
        while old_left > 0 || new_left > 0 {
            if i >= lines.len() { throw name + ": hunk " + hunks + " ends early"; }
            let body = lines[i];
            i += 1;
            if body.starts_with("\\") { continue; }
            let kind = if body == "" { " " } else { body.sub_string(0, 1) };
            let text = if body == "" { "" } else { body.sub_string(1) };
            if kind == " " {
                before += text + "\n"; after += text + "\n"; old_left -= 1; new_left -= 1;
            } else if kind == "-" {
                before += text + "\n"; old_left -= 1;
            } else if kind == "+" {
                after += text + "\n"; new_left -= 1;
            } else {
                throw name + ": hunk " + hunks + " has the line '" + body + "'";
            }
        }
        if before == "" {
            if exists(target) { throw name + ": hunk " + hunks + " makes " + target + ", which exists"; }
            write_file(target, after);
            continue;
        }
        let content = "\n" + read_file(target);
        let needle = "\n" + before;
        let at = content.index_of(needle);
        if at < 0 { throw name + ": hunk " + hunks + " does not apply: its old text is not in " + target; }
        if content.index_of(needle, at + 1) >= 0 { throw name + ": hunk " + hunks + " does not apply: its old text is in " + target + " more than once"; }
        content = content.sub_string(0, at + 1) + after + content.sub_string(at + 1 + before.len());
        write_file(target, content.sub_string(1));
    }
    if hunks == 0 { throw name + " holds no hunk"; }
}

/// musl, static only, installed into `prefix`, with the kernel headers.
fn _build_musl(source, prefix) {
    let patches = INPUTS.musl_patches;
    let found = glob_list(join_path(patches, "*"));
    if found.len() != MUSL_PATCHES.len() {
        throw "busybox/musl-patches holds " + found.len() + " files; busybox-static.rhai pins " + MUSL_PATCHES.len() + " (MUSL_PATCHES). Pin every patch there, or remove the file.";
    }
    for pinned in MUSL_PATCHES {
        let file = join_path(patches, pinned[0]);
        verify_sha256(file, pinned[1]);
        log("Applying " + pinned[0] + " to musl");
        _apply_patch(file, source);
    }
    log("Building musl into " + prefix);
    shell_in(source, _env() + "./configure --prefix='" + prefix + "' --disable-shared");
    shell_in(source, _env() + "make -j" + JOBS.to_string());
    shell_in(source, _env() + "make install");
    let headers = join_path(DEPS["linux-deps"], "usr/include");
    for dir in KERNEL_HEADER_DIRS {
        let from = join_path(headers, dir);
        if !is_dir(from) {
            throw "the linux-deps tools have no " + from + ": the kernel-headers RPM of sources/kernel-deps-lock.rhai must provide it (relock with cargo xtask base kernel-deps)";
        }
        let target = join_path(join_path(prefix, "include"), basename(from));
        shell("mkdir -p '" + target + "' && tar -C '" + from + "' -cf - . | tar -C '" + target + "' -xf - --no-same-permissions --no-same-owner --mode='u+rwX,go+rX,ug-s'");
    }
    let wrapper = join_path(prefix, "bin/musl-gcc");
    if !is_file(wrapper) { throw "musl's install made no " + wrapper; }
    wrapper
}

fn build(src, out) {
    let musl_gcc = _build_musl(src.musl, join_path(WORK, "musl"));
    let source = src.busybox;
    let config = join_path(source, ".config");

    // The committed configuration, resolved as it is. Every CONFIG_ line it
    // has must come out of oldconfig unchanged.
    copy_file(INPUTS.config, config);
    shell_in(source, _env() + "make oldconfig </dev/null");
    let resolved = _config_lines(config);
    let changed = [];
    for line in _config_lines(INPUTS.config).keys() {
        if !(line in resolved) { changed.push(line); }
    }
    if changed.len() > 0 {
        throw "busybox's oldconfig changed lines of busybox/config (it does not fit busybox " + PACKAGE.version + "): " + _join(changed) + ". Regenerate the file from this version's defconfig, as its header says.";
    }

    log("Building busybox " + PACKAGE.version + " with " + musl_gcc);
    shell_in(source, _env() + "make -j" + JOBS.to_string() + " CC='" + musl_gcc + "' HOSTCC=gcc busybox");
    copy_file(join_path(source, "busybox"), out);
    chmod(out, 0o755);

    // The facts verify judges (verify starts no program).
    write_file(join_path(WORK, LIST_FILE), exec_output(out, ["--list"]));
    write_file(join_path(WORK, HEADERS_FILE), exec_output("readelf", ["-lW", out]));
}

/// A static binary whose applets include every one the two inits run. Each
/// other applet of busybox/applets.expected that it lacks, and that the file
/// does not mark as a deliberate drop, is a warning.
fn verify(out) {
    let headers = read_file(join_path(WORK, HEADERS_FILE));
    if !headers.contains("LOAD") {
        throw "readelf printed no program headers for " + out + ":\n" + headers;
    }
    if headers.contains("INTERP") || headers.contains("DYNAMIC") {
        throw "busybox is not static: its program headers name a loader or a dynamic section. busybox/config must set CONFIG_STATIC=y.\n" + headers;
    }

    let have = #{};
    for line in read_file(join_path(WORK, LIST_FILE)).split("\n") {
        let name = trim(line);
        if name != "" { have[name] = true; }
    }
    let missing = [];
    for line in read_file(INPUTS.init_applets).split("\n") {
        let name = trim(line);
        if name == "" || name.starts_with("#") { continue; }
        if !(name in have) && !missing.contains(name) { missing.push(name); }
    }
    if missing.len() > 0 {
        throw "busybox lacks applets the initramfs inits run: " + _join(missing) + ". Enable them in busybox/config; recinit cannot boot without them.";
    }

    for line in read_file(INPUTS.applets).split("\n") {
        let line = trim(line);
        if line == "" || line.starts_with("#") || line.starts_with("-") { continue; }
        let name = trim(line.split("#")[0]);
        if !(name in have) {
            warn("busybox lacks the applet " + name + " that busybox/applets.expected lists. Enable it in busybox/config, or mark it in applets.expected as `-" + name + "  # <reason>`.");
        }
    }
}
