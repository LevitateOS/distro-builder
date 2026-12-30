const RECIPE_API = 1;
// Compiles the desktop apps (tools/gui/: recipe-gui, recab-gui, disk-gui,
// updater-gui) and publishes the tree they install: the programs in usr/bin,
// stripped, the four apps' menu entries and icons, the polkit actions of
// recipe, recab and updater, and the apps' licence and Qt notice in
// usr/share/licenses/desktop-apps. The story code (--shots) is left out
// (-DLEVITATE_STORIES=OFF).
//   --input source=<the files of tools/gui/ the builder selects, the root
//   LICENSE-MIT, LICENSE-APACHE and NOTICE included>
// This recipe does not run in Recipe's usual root. The builder runs it in the
// variant's apps-build root (the `*-apps-build-root.rhai` recipe's tree, as a
// root image), so `cmake` and the compiler it finds are the distro's own and
// the programs link the C library, C++ runtime and Qt the desktop system
// ships. JOBS is how many compilers run at once.
const NEEDS = #{
    inputs: #{ source: "directory" },
    outputs: #{ rootfs: "directory" },
    memory_mib: 8192,
    timeout_secs: 7200,
};
const PACKAGE = #{ name: "desktop-apps-bloodloss" };
const PROGRAMS = ["recipe-gui", "recab-gui", "disk-gui", "updater-gui", "recsecret-ask"];

fn work() { join_path(WORK, "cmake") }
// Where the one build puts each program: in the folder of its first name part,
// except recsecret-ask which lives in secret/.
fn built(program) {
    let folder = if program == "recsecret-ask" { "secret" } else { program.split("-")[0] };
    join_path(work(), folder + "/" + program)
}
// The build tools' temporary files go below the run's output root (/out), not
// in /work/tmp, which the instance backs with memory: Alpine's binutils `as`
// cannot read the compiler's temporary assembly file back from there ("can't
// read from ...: Function not implemented"), while Fedora's can. /out is the
// host-backed output root and is in the contract's write set. Only compiler
// and assembler temporaries come here; the build tree stays in /work (work())
// and the finished programs are installed into `out`.
const OUT_TMP = "/out/tmp";
fn tools_env() { #{ HOME: WORK, LC_ALL: "C", TMPDIR: OUT_TMP } }

// Configure; when CMake cannot find its build tools, say what this root's
// PATH and tools look like and print CMake's configure log before failing,
// since CMake only reports "not set".
// The compiler and make are named outright: they are the ones the apps-build
// root's `missing()` requires (/usr/bin), and naming them keeps CMake from
// searching, which it does not do reliably in the Alpine root.
fn cmake_configure(dir) {
    try {
        exec_checked("cmake", ["-S", INPUTS.source, "-B", dir, "-G", "Unix Makefiles",
            "-DCMAKE_BUILD_TYPE=Release", "-DCMAKE_INSTALL_PREFIX=/usr", "-DLEVITATE_STORIES=OFF",
            "-DLEVITATE_BLOODLOSS=ON",
            "-DCMAKE_MAKE_PROGRAM=/usr/bin/make", "-DCMAKE_C_COMPILER=/usr/bin/gcc",
            "-DCMAKE_CXX_COMPILER=/usr/bin/g++"],
            #{ env: tools_env() });
    } catch (err) {
        report_tools();
        // CMake's own compiler test writes why gcc/g++ were rejected here; the
        // exec error only says the test's module file was not written.
        for name in ["CMakeConfigureLog.yaml", "CMakeError.log", "CMakeOutput.log"] {
            let log_path = join_path(join_path(dir, "CMakeFiles"), name);
            if is_file(log_path) {
                try {
                    let lines = read_file(log_path).split("\n");
                    let first = 0;
                    if lines.len() > 80 { first = lines.len() - 80; }
                    let tail = "";
                    let i = first;
                    while i < lines.len() {
                        tail += lines[i] + "\n";
                        i += 1;
                    }
                    log("cmake configure log " + log_path + " (last " +
                        (lines.len() - first).to_string() + " lines):\n" + tail);
                } catch (read_err) {
                    log("could not read cmake configure log " + log_path + ": " + read_err);
                }
            }
        }
        throw err;
    }
}

fn report_tools() {
    let probe = "echo \"PATH=$PATH\"; for t in make gmake cc gcc c++ g++; do " +
        "printf '%s: ' \"$t\"; command -v \"$t\" || echo missing; done; " +
        "ls -l /usr/bin/make /usr/bin/gcc /usr/bin/g++ /usr/bin/cc 2>&1; " +
        "for t in /usr/bin/make /usr/bin/gcc /usr/bin/g++; do " +
        "test -x \"$t\" && echo \"$t: executable\" || echo \"$t: not executable\"; done; " +
        "/usr/bin/make --version 2>&1 | head -1";
    try { log("tools in this root:\n" + exec_output("sh", ["-c", probe], #{ env: tools_env() })); }
    catch (err) { log("could not inspect this root's tools: " + err); }
    // Compile and link a trivial program with the very compilers CMake was
    // given, without CMake, so a failure prints gcc's own error instead of
    // CMake's "CMAKE_C_COMPILER not set" and the missing CMakeCCompiler.cmake.
    let probe_dir = join_path(work(), "probe");
    let compile = "set +e\n" +
        "d=\"$1\"\n" +
        "mkdir -p \"$d\" 2>/dev/null\n" +
        "printf 'int main(void) { return 0; }\\n' > \"$d/probe.c\"\n" +
        "printf 'int main() { return 0; }\\n' > \"$d/probe.cc\"\n" +
        "echo \"direct compiler probe in $d (without cmake)\"\n" +
        "probe() {\n" +
        "  echo \"--- $1 $2 -o $3\"\n" +
        "  out=$(\"$1\" \"$2\" -o \"$3\" 2>&1)\n" +
        "  code=$?\n" +
        "  echo \"$out\" | tail -20\n" +
        "  echo \"$1 exit: $code\"\n" +
        "  if [ \"$code\" -ne 0 ]; then\n" +
        "    echo \"--- $1 -v $2 -o $3 (retry, why it failed)\"\n" +
        "    out=$(\"$1\" -v \"$2\" -o \"$3\" 2>&1)\n" +
        "    echo \"$out\" | tail -40\n" +
        "  fi\n" +
        "}\n" +
        "probe /usr/bin/gcc \"$d/probe.c\" \"$d/probe-c\"\n" +
        "probe /usr/bin/g++ \"$d/probe.cc\" \"$d/probe-cxx\"\n" +
        "echo \"probe dir contents:\"\n" +
        "ls -l \"$d\" 2>&1\n" +
        "exit 0";
    try { log(exec_output("sh", ["-c", compile, "probe", probe_dir], #{ env: tools_env() })); }
    catch (err) { log("could not run the direct compiler probe: " + err); }
    // CMake's own account of where it looked for the build program, and why
    // each candidate was refused.
    let trace = "cmake -S \"$1\" -B \"$2\" -G 'Unix Makefiles' --debug-find-var=CMAKE_MAKE_PROGRAM 2>&1 | " +
        "grep -v '^$' | tail -60";
    try {
        log("cmake's search for the build program:\n" + exec_output("sh",
            ["-c", trace, "trace", INPUTS.source, join_path(WORK, "cmake-trace")],
            #{ env: tools_env() }));
    } catch (err) { log("could not trace cmake's search: " + err); }
}

// What installing puts into the tree, with the mode each file gets.
fn installed_files() {
    let files = [];
    for program in PROGRAMS { files.push(["usr/bin/" + program, 0o755]); }
    for name in ["recipe", "recab", "disk", "updater"] { files.push(["usr/share/applications/org.levitateos." + name + ".desktop", 0o644]); }
    for name in ["recipe", "recab", "disk", "updater"] { files.push(["usr/share/icons/hicolor/scalable/apps/org.levitateos." + name + ".svg", 0o644]); }
    for name in ["recipe", "recab", "updater"] { files.push(["usr/share/polkit-1/actions/org.levitateos." + name + ".policy", 0o644]); }
    for name in ["LICENSE-MIT", "LICENSE-APACHE", "NOTICE"] { files.push(["usr/share/licenses/desktop-apps/" + name, 0o644]); }
    files
}

fn build(src, out) {
    if !is_file(join_path(INPUTS.source, "CMakeLists.txt")) {
        throw "Import the tools/gui/ folder with --input source=PATH";
    }
    if !is_file("/usr/bin/cmake") {
        throw "this root has no cmake: the desktop apps are compiled in the variant's apps-build root, not in Recipe's usual one";
    }
    let dir = work();
    if is_dir(dir) { rm(dir); }
    mkdir(OUT_TMP);
    progress(0, 0, "configuring (cmake)");
    cmake_configure(dir);
    progress(0, PROGRAMS.len(), "compiling the apps (cmake --build)");
    exec_checked("cmake", ["--build", dir, "--parallel", JOBS.to_string()], #{ env: tools_env() });
    let found = 0;
    for program in PROGRAMS {
        if !is_file(built(program)) { throw "the build wrote no " + program; }
        found += 1;
        progress(found, PROGRAMS.len(), "programs built");
    }

    let env = tools_env();
    env.DESTDIR = out;
    // --strip: the programs ship without symbols (nothing reads them).
    progress(0, 0, "installing into the tree (cmake --install --strip)");
    exec_checked("cmake", ["--install", dir, "--strip"], #{ env: env });
    for file in installed_files() {
        if !is_file(join_path(out, file[0])) { throw "installing wrote no /" + file[0]; }
        target_mode(out, file[0], file[1]);
    }
}

fn verify(out) {
    for file in installed_files() {
        if !is_file(join_path(out, file[0])) { throw "/" + file[0] + " is not installed"; }
    }
}
