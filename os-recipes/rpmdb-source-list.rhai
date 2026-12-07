const RECIPE_API = 1;
// The source RPM of every package an RPM database records, for the release's
// source list (distro/builder/src/source_mirror/rocky.rs): the Rocky rootfs
// tar that Recipe's runtime images are made from, read before any pruning.
// The input `root` holds what the query needs from that root, as the builder
// copied it out of the tar: usr/bin/rpm, the libraries under usr/lib64, rpm's
// own configuration (usr/lib/rpm/rpmrc and macros) and the database
// (usr/lib/sysimage/rpm). The root's own rpm runs through the root's own
// dynamic loader with the root's libraries, so the run needs nothing of its
// image but a shell: Recipe's minimal runtime image. The database is copied to
// WORK first, since sqlite writes beside a database it opens.
//
// The output `list` has one line per installed package, fields separated by a
// tab: its name, its source RPM (`(none)` for the gpg-pubkey entries, which
// have none) and its licence.
const NEEDS = #{
    inputs: #{ root: "directory" },
    outputs: #{ list: "file" },
    memory_mib: 1024,
    timeout_secs: 900,
    runtime: "minimal",
};
const PACKAGE = #{ name: "rpmdb-source-list", version: "1", description: "The source RPMs an RPM database records" };

fn build(src, out) {
    let root = INPUTS.root;
    let loader = join_path(root, "usr/lib64/ld-linux-x86-64.so.2");
    let rpm = join_path(root, "usr/bin/rpm");
    for path in [loader, rpm, join_path(root, "usr/lib/rpm/rpmrc"), join_path(root, "usr/lib/rpm/macros")] {
        if !is_file(path) { throw "the root lacks " + path + "; the builder copies it out of the rootfs tar"; }
    }
    let db = join_path(WORK, "rpmdb");
    mkdir(db);
    copy_tree_contents(join_path(root, "usr/lib/sysimage/rpm"), db);
    let list = exec_output(loader, [
        "--library-path", join_path(root, "usr/lib64"), rpm,
        "--rcfile", join_path(root, "usr/lib/rpm/rpmrc"),
        "--macros", join_path(root, "usr/lib/rpm/macros"),
        "--noplugins", "--dbpath", db,
        "-qa", "--qf", "%{NAME}\t%{SOURCERPM}\t%{LICENSE}\n",
    ]);
    if trim(list) == "" { throw "the RPM database lists no package"; }
    write_file(out.list, list);
}

fn verify(out) {
    if !is_file(out.list) { throw "the source RPM list was not written"; }
}
