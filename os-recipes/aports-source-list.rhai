const RECIPE_API = 1;
// The upstream files of Alpine source packages, for the release's source
// bundles (distro/builder/src/source_mirror/alpine.rs). The input `apkbuilds`
// holds one folder per source package, the aports folder of that origin at the
// commit its packages name (APKBUILD, patches, init files). Each APKBUILD is
// evaluated by the shell the way abuild evaluates it before a build, with no
// network: abuild's variables are set (CARCH, CLIBC, CBUILD, CHOST, CTARGET,
// CTARGET_ARCH, srcdir, pkgdir, startdir, subpkgdir), the helpers an APKBUILD
// may call at its top level (default_doc, default_dev, amove, die, msg and the
// like) do nothing, so `case $CARCH` lists resolve as in the real x86_64 build.
// Each folder is evaluated in a shell of its own, so nothing one APKBUILD sets
// reaches the next.
//
// The output `list` has one line per fact, fields separated by a tab:
//   <folder> source <entry>          one per entry of source= (name::url, a URL or a local file)
//   <folder> sha512 <hex> <file>     one per line of sha512sums=
//   <folder> version <pkgver>-r<pkgrel>
//   <folder> error <reason>          an APKBUILD that could not be evaluated
const NEEDS = #{
    inputs: #{ apkbuilds: "directory" },
    outputs: #{ list: "file" },
    memory_mib: 1024,
    timeout_secs: 3600,
    runtime: "minimal",
};
const PACKAGE = #{ name: "aports-source-list", version: "1", description: "The source= and sha512sums= of Alpine APKBUILDs" };

// The evaluator. $1: the folder of folders, $2: the list to write.
const EVALUATE = `set -f
out="$2"
: > "$out"
for dir in "$1"/*/; do
    folder=$(basename "$dir")
    (
        cd "$dir" || { printf '%s\terror\tthe folder cannot be entered\n' "$folder" >> "$out"; exit 0; }
        if [ ! -f APKBUILD ]; then
            printf '%s\terror\tthe folder has no APKBUILD\n' "$folder" >> "$out"
            exit 0
        fi
        CARCH=x86_64; CLIBC=musl; CBUILD=x86_64-alpine-linux-musl; CHOST=$CBUILD; CTARGET=$CBUILD
        CTARGET_ARCH=x86_64; CBUILD_ARCH=x86_64; CHOST_ARCH=x86_64; CTARGET_LIBC=musl
        startdir=$PWD; srcdir=$PWD/src; pkgdir=$PWD/pkg; subpkgdir=$PWD/pkg/subpkg; tmpdir=$PWD/tmp
        export CARCH CLIBC CBUILD CHOST CTARGET CTARGET_ARCH startdir srcdir pkgdir
        die() { :; }; msg() { :; }; msg2() { :; }; warning() { :; }; warning2() { :; }; error() { :; }
        plain() { :; }; amove() { :; }; default_doc() { :; }; default_dev() { :; }; default_static() { :; }
        default_libs() { :; }; default_openrc() { :; }; default_lang() { :; }; default_bashcomp() { :; }
        default_zshcomp() { :; }; default_fishcomp() { :; }; default_pyc() { :; }; default_dbg() { :; }
        default_prepare() { :; }; default_unpack() { :; }; abuild() { :; }; apk() { :; }
        options_has() { case " $options " in *" $1 "*) return 0;; esac; return 1; }
        want_check() { return 1; }
        source=; sha512sums=; pkgver=; pkgrel=
        . ./APKBUILD > /dev/null 2>&1 < /dev/null
        if [ -z "$pkgver" ]; then
            printf '%s\terror\tthe APKBUILD sets no pkgver\n' "$folder" >> "$out"
            exit 0
        fi
        for entry in $source; do
            printf '%s\tsource\t%s\n' "$folder" "$entry" >> "$out"
        done
        printf '%s\n' "$sha512sums" | while read -r sum file; do
            [ -n "$sum" ] && printf '%s\tsha512\t%s\t%s\n' "$folder" "$sum" "$file" >> "$out"
        done
        printf '%s\tversion\t%s-r%s\n' "$folder" "$pkgver" "$pkgrel" >> "$out"
    )
done
`;

fn build(src, out) {
    let script = join_path(WORK, "evaluate.sh");
    write_file(script, EVALUATE);
    exec_checked("sh", [script, INPUTS.apkbuilds, out.list]);
}

fn verify(out) {
    if !is_file(out.list) { throw "the source list was not written"; }
}
