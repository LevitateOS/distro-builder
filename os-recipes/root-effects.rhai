const RECIPE_API = 1;
// The root effects recipe of LevitateOS and AcornOS. The base ships it as
// /usr/lib/recipe/effects.rhai (installed-system.rhai, `root_effects`), and
// Recipe runs it after every system change to a root, with that root as the
// read-only input `root` (tools/recipe README, "Root effects"). It rebuilds
// the whole-root caches the packages' scripts and triggers would have
// rebuilt, which never run: GSettings schemas, GIO modules, GdkPixbuf
// loaders, GTK input methods, the MIME database, the font caches and the
// X server's font indexes, icon caches, the desktop database, udev's
// hardware database and the manual's search database. Each runs only where the
// root has its tool and its files.
//
// Every tool is the root's own, run through the root's own dynamic loader
// with the root's libraries first (the libc's loader names which: glibc on
// LevitateOS, musl on AcornOS), so one recipe serves both systems. Nothing
// else runs: this is the one recipe Recipe runs on the host with programs, as
// a user that owns nothing, and it starts only programs of this root (no
// shell). The root is the real one, not a copy, and read-only: a tool that
// writes beside its input runs on a scratch directory of links into the root,
// and only the files it generates are kept. The `system` output holds those
// generated files and nothing else; Recipe records it as the reserved package
// system-effects, replacing that package's files at each run, and finishes it
// as a system tree.
//
// ldconfig is not among them: /etc/ld.so.cache must be written inside the
// root, which this recipe sees only read-only, so Recipe itself runs the
// root's own ldconfig after the effects, on a glibc root (tools/recipe
// README, "Library cache"). musl has no cache.
//
// The caches follow the root, which changed: the recipe runs at every change
// (RERUN) and makes them all again.
const NEEDS = #{
    inputs: #{ root: "directory" },
    outputs: #{ system: "directory" },
    // The scratch folders hold a link per icon, font, schema and module, so a
    // system with many themes needs more than the default 16384.
    storage_max_objects: 262144,
};
// No name here: the image installs this file as /usr/lib/recipe/effects.rhai, and Recipe takes the name from the file name.
const PACKAGE = #{ version: "1", description: "The whole-root caches of a LevitateOS or AcornOS root" };
const RERUN = true;

// The root's C library, by its dynamic loader: [loader, library directories,
// the library directory the caches live under].
fn libc_of(root) {
    if is_file(join_path(root, "usr/lib64/ld-linux-x86-64.so.2")) {
        // systemd's programs and libproxy (a GIO module needs it) name their
        // own folder by its path in the system that runs them, which need not
        // be this root: given here, it is this root's.
        return ["usr/lib64/ld-linux-x86-64.so.2", ["usr/lib64", "usr/lib64/systemd", "usr/lib64/libproxy"], "usr/lib64"];
    }
    if is_file(join_path(root, "lib/ld-musl-x86_64.so.1")) {
        return ["lib/ld-musl-x86_64.so.1", ["lib", "usr/lib", "usr/lib/libproxy"], "usr/lib"];
    }
    throw "the root has neither the glibc nor the musl dynamic loader; it is not a LevitateOS or AcornOS root";
}

// The names in directory `dir` (absolute), one per entry.
fn entries(dir) {
    if !is_dir(dir) { return []; }
    glob_list(join_path(dir, "*")).map(|path| basename(path))
}

// `job` is this run's #{ root, system, scratch }: the root input, the output
// tree and the scratch folder under WORK.

// The first of the root's programs `names` (under usr/bin) it has, or "".
fn program(job, names) {
    for name in names {
        let path = "usr/bin/" + name;
        if is_file(join_path(job.root, path)) { return path; }
    }
    ""
}

// Runs the root's `program` (relative to the root) with `args` through the
// root's loader and libraries, and returns what it prints.
fn run(job, program, args) {
    let libc = libc_of(job.root);
    let path = "";
    for dir in libc[1] { path += (if path == "" { "" } else { ":" }) + join_path(job.root, dir); }
    log("  " + basename(program));
    exec_output(join_path(job.root, libc[0]), ["--library-path", path, join_path(job.root, program)] + args)
}

// A scratch directory `name` holding a link to every entry of the root's
// directory `dir` (absolute): a tool that writes its cache beside its input
// writes it here.
fn farm(job, name, dir) {
    let farm = join_path(job.scratch, name);
    if exists(farm) { rm(farm); }
    mkdir(farm);
    for entry in entries(dir) { ln_force(join_path(dir, entry), join_path(farm, entry)); }
    farm
}

// `from` (a generated file) at `path` in the output tree.
fn keep(job, from, path) {
    if !is_file(from) { throw "the cache tool made no " + basename(from); }
    let dest = join_path(job.system, path);
    mkdir(dirname(dest));
    if exists(dest) { rm(dest); }
    copy_file(from, dest);
    target_mode(job.system, path, 0o644);
}

// `text` at `path` in the output tree.
fn keep_text(job, path, text) {
    let dest = join_path(job.system, path);
    mkdir(dirname(dest));
    if exists(dest) { rm(dest); }
    write_file(dest, text);
    target_mode(job.system, path, 0o644);
}

fn gsettings_schemas(job) {
    let schemas = "usr/share/glib-2.0/schemas";
    let tool = program(job, ["glib-compile-schemas"]);
    if tool == "" || !is_dir(join_path(job.root, schemas)) { return; }
    // A schemas directory with no schema files (Rocky's glib2 ships an empty
    // one) gives glib-compile-schemas nothing to compile: it writes no cache.
    let any = false;
    for entry in entries(join_path(job.root, schemas)) {
        if entry.ends_with(".gschema.xml") { any = true; }
    }
    if !any { return; }
    let out = join_path(job.scratch, "schemas");
    mkdir(out);
    run(job, tool, ["--targetdir=" + out, join_path(job.root, "usr/share/glib-2.0/schemas")]);
    keep(job, join_path(out, "gschemas.compiled"), schemas + "/gschemas.compiled");
}

fn gio_modules(job, lib) {
    let modules = lib + "/gio/modules";
    let tool = program(job, ["gio-querymodules-64", "gio-querymodules"]);
    if tool == "" || !is_dir(join_path(job.root, modules)) { return; }
    let farm = farm(job, "gio-modules", join_path(job.root, modules));
    run(job, tool, [farm]);
    // With no module that registers anything, gio-querymodules writes no
    // cache (and removes an old one): nothing to keep.
    let cache = join_path(farm, "giomodule.cache");
    if !is_file(cache) { return; }
    keep(job, cache, modules + "/giomodule.cache");
}

// A program that prints its cache from the modules it is given, which it
// names by their paths: written without the root's prefix.
fn module_cache(job, names, modules, cache) {
    let tool = program(job, names);
    if tool == "" { return; }
    let files = [];
    for entry in entries(join_path(job.root, modules)) {
        if entry.ends_with(".so") { files.push(join_path(join_path(job.root, modules), entry)); }
    }
    if files.is_empty() { return; }
    let text = run(job, tool, files);
    keep_text(job, cache, replace(text, job.root, ""));
}

fn mime_database(job) {
    let mime = "usr/share/mime";
    let tool = program(job, ["update-mime-database"]);
    if tool == "" || !is_dir(join_path(job.root, mime + "/packages")) { return; }
    let work = join_path(job.scratch, "mime");
    if exists(work) { rm(work); }
    mkdir(work);
    ln_force(join_path(job.root, mime + "/packages"), join_path(work, "packages"));
    run(job, tool, [work]);
    // Everything it wrote: the caches and the per-type files, not the
    // packages' own sources.
    for entry in entries(work) {
        if entry == "packages" { continue; }
        let from = join_path(work, entry);
        let dest = join_path(job.system, mime + "/" + entry);
        mkdir(dirname(dest));
        mv(from, dest);
    }
}

// fontconfig's caches, made against a scratch system root whose fonts and
// configuration are links into the root, so the caches land in the cache
// folder the root's configuration names first. Only a folder under /usr is
// kept, usr/lib/fontconfig/cache: Recipe does not own files under /var. Fedora
// names it in fonts.conf; Alpine's fonts.conf names /var/cache/fontconfig, so
// the desktop-libs group adds conf.d/00-system-cache.conf naming the /usr one
// first (included before fonts.conf's own cachedir lines). Also the X server's
// core font indexes (fonts.scale and fonts.dir, as mkfontdir writes them)
// for each folder of bitmap fonts.
fn fonts(job) {
    let fonts = join_path(job.root, "usr/share/fonts");
    if !is_dir(fonts) { return; }
    let tool = program(job, ["fc-cache-64", "fc-cache"]);
    if tool != "" {
        let sysroot = join_path(job.scratch, "fontconfig-root");
        if exists(sysroot) { rm(sysroot); }
        for dir in ["etc", "usr/share", "usr/lib/fontconfig/cache", "var/cache/fontconfig"] { mkdir(join_path(sysroot, dir)); }
        for link in ["etc/fonts", "usr/share/fonts", "usr/share/fontconfig"] {
            if exists(join_path(job.root, link)) { ln_force(join_path(job.root, link), join_path(sysroot, link)); }
        }
        run(job, tool, ["--sysroot=" + sysroot, "--system-only"]);
        let caches = join_path(sysroot, "usr/lib/fontconfig/cache");
        for entry in entries(caches) {
            keep(job, join_path(caches, entry), "usr/lib/fontconfig/cache/" + entry);
        }
    }
    let index = program(job, ["mkfontscale"]);
    if index == "" { return; }
    for dir in entries(fonts) {
        let path = join_path(fonts, dir);
        if dir == "encodings" || !entries(path).some(|name| name.ends_with(".pcf.gz")) { continue; }
        let out = join_path(job.scratch, "fonts/" + dir);
        if exists(out) { rm(out); }
        mkdir(out);
        run(job, index, ["-o", join_path(out, "fonts.scale"), path]);
        run(job, index, ["-b", "-s", "-l", "-o", join_path(out, "fonts.dir"), path]);
        keep(job, join_path(out, "fonts.scale"), "usr/share/fonts/" + dir + "/fonts.scale");
        keep(job, join_path(out, "fonts.dir"), "usr/share/fonts/" + dir + "/fonts.dir");
    }
}

// Each theme's cache.
fn icon_caches(job) {
    let icons = join_path(job.root, "usr/share/icons");
    let tool = program(job, ["gtk-update-icon-cache"]);
    if tool == "" { return; }
    for theme in entries(icons) {
        let dir = join_path(icons, theme);
        if !is_file(join_path(dir, "index.theme")) { continue; }
        log("  icon cache of " + theme);
        let farm = farm(job, "icons-" + theme, dir);
        run(job, tool, ["-q", "-t", "-f", farm]);
        // A theme with no icon files (a cursor-only theme such as `default`,
        // which only names the theme it inherits) gets no cache from the tool.
        let cache = join_path(farm, "icon-theme.cache");
        if is_file(cache) { keep(job, cache, "usr/share/icons/" + theme + "/icon-theme.cache"); }
    }
}

fn desktop_database(job) {
    let applications = "usr/share/applications";
    let tool = program(job, ["update-desktop-database"]);
    if tool == "" || !is_dir(join_path(job.root, applications)) { return; }
    let farm = farm(job, "applications", join_path(job.root, applications));
    run(job, tool, ["-q", farm]);
    keep(job, join_path(farm, "mimeinfo.cache"), applications + "/mimeinfo.cache");
}

// udev's database of device properties (`systemd-hwdb update`), with the
// entries the groups add: scanners (which get their user's access from it),
// phones and players, drawing tablets, batteries. The base ships its own as
// usr/lib/udev/hwdb.bin, which stays; systemd reads this path before it. The
// sources are copied, not linked: with --root the tool reads an absolute link
// as a path inside that root. AcornOS' eudev has udevadm for it and reads no other
// path of the system's than usr/lib/udev/hwdb.bin, so its base ships none.
fn hardware_database(job) {
    let sources = "usr/lib/udev/hwdb.d";
    let tool = program(job, ["systemd-hwdb"]);
    let args = ["update"];
    let database = "usr/lib/systemd/hwdb/hwdb.bin";
    if tool == "" && is_file(join_path(job.root, "bin/udevadm")) {
        tool = "bin/udevadm";
        args = ["hwdb", "--update"];
        database = "usr/lib/udev/hwdb.bin";
    }
    if tool == "" || !is_dir(join_path(job.root, sources)) { return; }
    let work = join_path(job.scratch, "hwdb");
    if exists(work) { rm(work); }
    mkdir(join_path(work, sources));
    copy_tree_contents(join_path(job.root, sources), join_path(work, sources));
    run(job, tool, args + ["--usr", "--root=" + work]);
    keep(job, join_path(work, "usr/lib/udev/hwdb.bin"), database);
}

// What apropos, whatis and `man -k` search, from mandoc's makewhatis on
// AcornOS. The pages are copied, not linked: it passes over a page whose real
// path is outside the folder it is given. LevitateOS and EmberOS have man-db,
// which keeps its own in /var.
fn manual_index(job) {
    let tool = "usr/sbin/makewhatis";
    let pages = "usr/share/man";
    if !is_file(join_path(job.root, tool)) || !is_dir(join_path(job.root, pages)) { return; }
    let work = join_path(job.scratch, "man");
    if exists(work) { rm(work); }
    mkdir(work);
    copy_tree_contents(join_path(job.root, pages), work);
    run(job, tool, ["-T", "utf8", work]);
    keep(job, join_path(work, "mandoc.db"), pages + "/mandoc.db");
}

fn build(src, out) {
    let job = #{ root: INPUTS.root, system: out, scratch: join_path(WORK, "scratch") };
    let lib = libc_of(job.root)[2];
    if exists(job.scratch) { rm(job.scratch); }
    mkdir(job.scratch);
    log("Rebuilding the root's caches...");
    gsettings_schemas(job);
    gio_modules(job, lib);
    module_cache(job, ["gdk-pixbuf-query-loaders-64", "gdk-pixbuf-query-loaders"],
        lib + "/gdk-pixbuf-2.0/2.10.0/loaders", lib + "/gdk-pixbuf-2.0/2.10.0/loaders.cache");
    module_cache(job, ["gtk-query-immodules-3.0-64", "gtk-query-immodules-3.0"],
        lib + "/gtk-3.0/3.0.0/immodules", lib + "/gtk-3.0/3.0.0/immodules.cache");
    mime_database(job);
    fonts(job);
    icon_caches(job);
    desktop_database(job);
    hardware_database(job);
    manual_index(job);
}
