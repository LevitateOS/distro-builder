# distro-builder

Builds a variant's products (rootfs, overlays, release ISOs) for LevitateOS and
AcornOS over Recipe. It reads each variant through `distro_contract::load`
(`distro/variants/<id>/distro.toml`); the product list is
`distro_contract::registry`.

## Where things live

- `src/parts.rs`: the cached parts a release is combined from, their keys,
  records and locks (see "Parts and the combiner" below).
- `src/release.rs`: the combiner, which writes a release ISO from its parts.
- `src/update_release.rs`: what makes an image updatable (the release's group
  recipes in the base, Recipe's `record-base`) and the update release a
  `release` build writes next to its ISO (see "Releases and updates" below).
- `src/pipeline/`: what goes into each part (the system tree, a product's
  overlay; `pipeline/products.rs`), the system sources' digest
  (`pipeline/sources.rs`), the kernel artifact layout (`pipeline/kernel.rs`)
  and Recipe's work directory (`pipeline/paths.rs`).
- `src/recipe/`: calling Recipe and reading what a recipe reports in
  the `outputs` of its result (`recipe/outputs.rs`). The outputs a rootfs-source preseed must
  report are read statically from that recipe's `NEEDS.outputs`. Recipes own
  network and resource grants; variant TOML selects recipes and binds inputs.
- `src/desktop_apps.rs`, `src/display_server.rs`: the Qt desktop apps from `tools/gui` and, for AcornOS, the display server compiled from source (see "Prebuilt programs").
- `src/artifact/`: EROFS and overlay images and filesystem copies.
- `distro_contract::runs` (`distro/contract`): the output directories (releases, parts) and the release run history.
- `src/bin/`: the `distro-builder` binary. Its `usage()` in
  `src/bin/distro-builder.rs` is the command reference. Normal use goes through
  `cargo xtask build` (`cargo xtask --help`).
- `os-recipes/`: OS artifact producers (source rootfs, installed system,
  live overlay, tools, kernel) and their shared modules and locks. Each recipe
  documents what it produces; [the collection guide](os-recipes/README.md)
  explains its boundary with user-managed software. The kernel recipes
  (`linux`, over its build dependencies `linux-source` and `linux-compile`, and
  `linux-prebuilt`) publish one output, `bundle`; the builder checks
  the kernel image and the modules inside it (`bundle_mismatch` from
  `kernel/metadata.rhai`).
- `guest/`: shell files installed into the live and installed systems.
- `install-split-pane/`: the live install screen's two-pane terminal: a root
  shell on the left, the installation guide on the right.

## Two consumers of one Recipe engine

The builder selects `distro/builder/os-recipes` explicitly and consumes the
files and trees those recipes publish. Their `build` functions assemble outputs
(inside Ginux when they start programs); the builder turns those outputs into OS images. Every image is
the base system alone; software above the base (the desktop, its apps, audio,
network, printing...) is group recipes in `recipes/`, installed through Recipe
during the installation (docs/product-handoff.md 2.4). recab owns the two roots
of an A/B installation.

The workspace's top-level [`recipes/`](../../recipes/README.md) is the official
source of user-managed software, a repository of its own pinned here. The
Recipe tool package ships it as a source: `/usr/share/recipe/sources/levitate.toml`
says where it is fetched from, and `/usr/share/recipe/sources/levitate/` is a
copy at the pinned commit, with its published `index.json`, that Recipe uses
until it has fetched a newer index. It sits alongside the builder's selected
pinned Ginux image layouts and the five Ginux tools (the `ginux` CLI, the helper, image tool,
runtime and allocator), Recipe's guard (`recipe-ginux-guard`, built with `recipe`, the one program the sudoers rule names) and that rule for `wheel`. Root's override catalog remains under `/var/lib/recipe`.

The builder always passes `--no-activate`: it consumes recipe outputs to compose
images, without activating packages on the build host. The user catalog is not
the builder's recipe search path.

Both collections use the same API 1 Rhai format and the same engine in
`tools/recipe`. The directory split identifies the consumer and lifecycle; it
does not introduce another recipe type or execution engine.

## Recipe and product verification

The builder links the current `levitate-recipe` library and normally builds its
CLI from that same workspace source (`RECIPE_BIN` explicitly selects a prepared
CLI). It builds the five Ginux tools from `tools/ginux` on first use in each run
(`recipe::ginux::tools`: the runtime freestanding, the `ginux` CLI and image tool as
static musl programs, the allocator for the host, the helper script as it is). Recipe
runs Ginux only through the helper as root, so the builder (root) copies the helper,
runtime, image tool and allocator into the root-owned `/var/lib/levitate-builder/ginux/`
and writes a wrapper there that exports `GINUX_RUNTIME`, `GINUX_IMAGE_TOOL` and
`GINUX_ALLOCATOR_LIBRARY` for those copies and execs the helper; the host's
`/usr/libexec` is never touched. Every invocation gets the CLI as `RECIPE_GINUX`, the
wrapper as `GINUX_INSTANCE_HELPER` and the CLI it runs as `RECIPE_WORKER_BIN`; ambient
values of those are ignored (and logged), so a build never runs older Ginux or an older
worker than the checkout. Recipe keeps its default Ginux roots (`/var/lib/recipe/ginux`,
`/run/recipe/ginux`). `RECIPE_IMAGE`, `RECIPE_IMAGE_LAYOUT` and
`RECIPE_OUTPUT_TIMEOUT_SECS` are forwarded; other ambient `RECIPE_*`/`GINUX_*` controls
are removed, and a retired variable of the fork's launcher (`GINUX_BIN`, `GINUX_ROOT`,
`GINUX_ROOTFS`, `GINUX_MINIMAL_ROOT`, `GINUX_MINIMAL_ROOTFS`) stops the builder. An
invocation whose recipes ask for Recipe's minimal runtime image (`NEEDS.runtime:
"minimal"`: every OS recipe that needs no compiler, see `os-recipes/README.md`) is given
it as `RECIPE_MINIMAL_IMAGE`/`RECIPE_MINIMAL_IMAGE_LAYOUT`: the image
`tools/recipe/bootstrap/minimal-runtime.json` pins (`image_digest`, the manifest
digest), at `.artifacts/ginux-env/prepared-image-minimal/image.oci.tar`, unless the
ambient pair names another; a run in its own root (the apps-build root, made a one-layer
image layout under `.artifacts/ginux-env/roots/<tar sha256>/`) has that root as both
images. Each pair (`RECIPE_IMAGE`/`RECIPE_IMAGE_LAYOUT`,
`RECIPE_MINIMAL_IMAGE`/`RECIPE_MINIMAL_IMAGE_LAYOUT`) is set whole or not at all; one
variable alone is refused. A run's done stamp, the unpack
store, the configured tree, the system part and every prebuilt key name the images its
recipes run in and no other (`recipe::RunImages`), so a new compiler image leaves the
keys of runs in the minimal image alone, and the other way round. The installed Recipe
ships the minimal image too, for recipes with `NEEDS.runtime: "minimal"`.

Each release records `system-sources.sha256` beside its rootfs: the digest of
every source its system rootfs is built from (the builder, contract, profile,
variant, the terminal apps in `tools/tui` and the Qt apps in `tools/gui`, the recipes repository and the rootfs tools' crate
closures, uncommitted edits included), the five Ginux tools built from
`tools/ginux` (by content: the system ships them as `usr/libexec/recipe/ginux`,
`usr/libexec/ginux/*` and `usr/lib64/ginux/libginux_allocator.so`),
the references of the two runtime images the installed Recipe ships (the compiler
image and the minimal image)
and Recipe's declared behaviour versions of the Recipe and Ginux that run the
recipe steps (`levitate_recipe::identity::declared`, not their bytes). It is
one input of the system part's key (below), so every
release carries a system built from the checkout's current sources. The
maintained Ginux/Recipe source pair is recorded in
`docs/ginux-contributions/delivery-sources.json` at the repository root. New local
consumer corrections still need integration and final-combination acceptance;
the contribution queue records their disposition.

The `tui-binary` recipe owns TUI dependency acquisition, compilation and checked
publication. Its separate `bun-toolchain` dependency acquires the pinned GNU
compiler and GNU/musl target runtime archives and verifies their hashes. Rust
supplies authored workspace files, the frozen root `bun.lock`, the selected app
entry and libc target as typed inputs. Host Bun and host `node_modules` are not
product inputs or product-build prerequisites. Host Bun is still used for
interactive TUI development and JavaScript checks.

The producer uses a frozen **hoisted** install with copyfile extraction, four
HTTP requests, an explicit 32,768-object storage request and hash-checked
readiness/reuse. Its npm authority is separate from the toolchain dependency's
GitHub authority. The configured runtime must provide the bounded owned FD-name,
stack metadata, eventfd/epoll and metadata-only O_PATH contracts documented by
Ginux. This compiler/installer path does not establish general Bun/JavaScript
runtime support inside Ginux. The installed programs run on the guest's Linux
kernel; their actual PTY behavior needs product/scenario verification.

## Parts and the combiner

A release ISO is combined from **parts**, each built once for what it is built
from and kept under `.artifacts/parts/<distro>/<kind>/<key>/`
(`docs/build-redesign.md`, section 0 at the repository root):

- `system`: the base system tree (`rootfs-source/`: the rootfs recipe's tree
  with the rootfs tools, the release's group recipes and the kernel's modules,
  its metadata completed, then Recipe's `base` entry from `record-base` as its
  last change), the rootfs EROFS, the installed initramfs and the release set
  (`release-set.json`, `live/` and `boot/` members, `system-sources.sha256`).
  Every product shares it.
- `overlay-<product>`: the product's overlay tree (test-release links
  release's, `ProductId::parts_product`; live session with the
  `network` group, overlay tools, install screen; on the release medium also
  the recab app for A/B installs, the Updater for mutable installs and the
  default software set's recipes and list, `src/default_set.rs`) built on the
  system part's tree, and its EROFS. On the release medium this part also
  holds the release's category parts (`parts-<category>.tar.zst`, below) as
  recorded outputs: the package cache is not in the overlay or the ISO.

**Category parts.** The default set's package cache (every file the
`[desktop].recipes` and their deps pin for the variant's C library, taken from
the download store the desktop lock's preseed fills; `os-recipes/release-medium.rhai`
downloads what the store lacks and verifies every file) is not on the ISO.
`[[desktop.categories]]` in `distro.toml` cuts the default set into named
groups (each recipe of `[desktop].recipes` in exactly one; the contract rejects
anything else with the recipe names). The overlay part of the release product
writes one `parts-<category>.tar.zst` per category into its own directory:
a tar (`sha256/<digest>` members after a `sha256` directory, sorted, regular
files 0644, root, mtime 0) through `zstd -T0 -19`, with paths relative to
`install_tools::RECIPE_CACHE_DIR`, so extracting a part there is its whole
install. A cache file goes into exactly one part: the first category, in the
table's order, whose recipes with their deps need it. A part over 1.5 GiB
fails the build and names the category to split. Being recorded outputs of the
overlay part, the files follow its key discipline (a changed variant, recipe,
pins file or builder rebuilds the overlay part; an unchanged one is reused with
its parts, checked by size and hash) and the combiner links them into the run
directory beside the ISO. The combiner fails an ISO over 2 GiB (the release
asset limit) with the run directory to look at.

A part's key is a SHA-256 over its kind, the distro and named inputs, all
recorded in its `part.json` with its output files (path, bytes, sha256):

- system: `system-sources.sha256`'s digest (which covers the variant, so its
  release serial, and the release keys in `distro/keys/release`), the source closure of
  the builder's own crates (recinit, reciso, levitate-recipe...),
  Recipe's declared behaviour versions and the identity mode (`declared`, or
  `exact` with the Recipe CLI's SHA-256 and the digest of the five Ginux tools), the Ginux image (`RECIPE_IMAGE`, and the
  `RECIPE_IMAGE_LAYOUT` digest), the minimal runtime image (`RECIPE_MINIMAL_IMAGE`, and the
  `RECIPE_MINIMAL_IMAGE_LAYOUT` digest), the kernel (release, image digest, module tree digest) and busybox;
- overlay: the system part's key and exact build, the product, the overlay
  tools' crate closures and the running builder executable.

A part is built in a sibling temporary directory and renamed into place only
when complete. If its inputs changed while it was built (the checkout was
edited, a kernel installed), it is discarded and built again. A part under its
key is used only when its record names exactly today's inputs and every output
file has its recorded size and hash; otherwise it is removed and rebuilt. An
`flock` on each key lets two products or distros build at once; a second
builder of one key reuses the first one's part. The build log has one line per
part: `[part:system:levitate] reused <key prefix>`, `building ...` or
`built ...`; in exact mode the label ends in `:exact`.

**Identity modes.** By default the tools that execute recipe steps are named
by declared behaviour versions, in Recipe's saved-state identities and in the
system part's key, so a Recipe or Ginux rebuild that behaves the same reuses
every step whose inputs did not change (a Ginux change still builds the system
part again, because the system ships the Ginux tools, but its Recipe steps are
reused). `release build <product> <distro> --exact` (`cargo xtask build
<product> <distro> --exact`) passes `--exact-identity` to every Recipe
invocation and puts the Recipe CLI's and the Ginux tools' bytes into the system
part's key, so a release comes only from what byte-identical tools built.
When to bump the declared versions is stated in
`tools/recipe/src/identity.rs`.

The **combiner** (`release build <product> <distro>`, `src/release.rs`)
ensures the product's system and overlay parts, hard-links their files into
the release run's directory (copies across filesystems; nothing is moved out of
a part), links `rootfs-source` and the overlay tree to the parts' trees for
readers such as the preflight, builds the live initramfs (never cached),
verifies the release set and writes the ISO with reciso. The run directory has
the same files as before parts existed.

**Release and test media.** The `release` ISO's live initramfs has no test
code: no boot injection reader, no serial test profile, no sshd. Every other
live product (test-live-ssh, test-install-base, test-release) is test media:
the combiner renders `os-recipes/test-hooks.rhai` (the serial test profile and
the enable links of `release_media::TEST_SERVICES`, sshd) into a `test-hooks/`
tree in its run directory, adds the overlay's `/etc/issue` and `live-help` with
the "SSH is off" line replaced by `install_ux::TEST_SSH_LINE`, and passes the
tree to recinit as `test_hooks`, whose `/init` copies it into the live root
and imports the `BOOT_INJECT` payload. Test products skip collecting the
sources (`source_mirror`); only `release` is published.
test-release is the release built from the release's parts
(`ProductId::parts_product`), so it differs from the shipped ISO only in the
live initramfs and the UKIs that embed it; `cargo xtask build release` builds
both. After writing a `release` ISO the combiner runs
`release_media::check` on what the ISO boots: the initramfs in each live
UKI's `.initrd` section must have no `/test-hooks` and no `BOOT_INJECT`, the
UKIs' command lines no `video=`, and the overlay EROFS image (read with
`dump.erofs`) no `99-serial-test.sh` and no `sshd*` unit in any `.wants`
directory or OpenRC runlevel. `--allow-test-hooks` turns the refusal into a warning;
`cargo xtask release publish` runs the same check, with the same override,
recorded in the signed manifest as `"test_hooks": true`. The live command
line forces no display mode; the scenario VMs ask libvirt for 1920x1080, and
the console fonts come from the kernel configuration. So before a `release`
ISO the build checks that the installed kernel's `kernel-build/.config` has
every option of the kconfig (`kernel::check_release_kconfig`); a kernel built
before a kconfig change is refused with `cargo xtask kernel publish <distro>`
as the way forward, and `--allow-kconfig-drift` turns that into a warning. No product is built on another:
building test-install-base builds no test-base-rootfs or test-live-ssh ISO. `product prepare`
ensures the same parts and copies their trees into its directory, so
`transform build product-erofs` may change them there. Parts are never
removed automatically; delete `.artifacts/parts` to reclaim the space (old
releases' tree links then dangle).

## The system tree: unpack store, composition, effects, configuration

The system part's tree comes from `pipeline::source::materialize_rootfs_source`
in four steps, each cached by what determines it (`docs/build-redesign.md`,
sections 1 and 2; `src/compose.rs`), each a timeline step:

1. **Unpack store** (LevitateOS). `.artifacts/store/unpacked/<key>/` holds
   one locked RPM each: `root/` (what `target_extract_rpm` makes of it in an
   empty root, its target metadata manifest included), `members.json` (the
   record of that extraction: members in archive order, file capabilities, the
   directory mode extraction creates parents with) and `unpacked.json`. The key
   is a SHA-256 over the package's SHA-256, the sources of
   `os-recipes/fedora-rpm-unpack.rhai` (with its imports, by content),
   Recipe's `ENGINE_BEHAVIOUR`, the root image recipes run in and the store
   layout version: a Ginux or Recipe rebuild unpacks nothing. Missing packages
   are unpacked by `fedora-rpm-unpack.rhai` inside Ginux, split into shards of
   at most 512 MiB or 250 packages (at least one per worker), balanced by size;
   the CPUs minus one (at most 6) run at once, each its own Recipe invocation
   with its own work directory (`.artifacts/work/unpack/<pid>-<n>`), log
   (`.artifacts/work/unpack/logs/`) and progress file; their counts show as one
   in `cargo xtask progress`. A finished shard's trees move into the store at
   once (temp directory, then rename); entries are never deleted. Builds that
   share packages wait on `flock`s per key bucket (`.locks/<xx>.lock`, taken
   in order) and unpack only what is still missing.
2. **Composition** (LevitateOS, on the host, no Ginux, no package code).
   `.artifacts/store/composed/<key>/root/` is the packages merged in lock
   order by `levitate_recipe::target::replay`, which applies each package's
   recorded extraction exactly as extracting the packages one after another
   into one root does (same overwrite rules, same link resolution, same
   manifest); files are hardlinked from the unpack store. The key is a SHA-256
   over the compose format and the ordered unpack keys. The Fedora apps-build
   root is composed from the same store (base and apps-build locks, without firmware). Paths two
   packages both ship are listed in `composed.json` (path, both packages,
   whether identical) and counted in the log. `tree.tar`
   (`target::write_tree`'s format) is written on first use, and recipes get it
   with `packages.txt` as their `composed` directory input, which they check
   against their locks, and `owners.txt` (the package each file is from). AcornOS installs its base lock with one apk run
   instead (`alpine-apk-base-tree.rhai`, in
   `.artifacts/work/apk-base-tree/<distro>`, reused by Recipe's own state):
   apk's database is one run's, so APKs are not composed.
3. **Package effects** (`<backend>-package-effects.rhai` over
   `package-effects.rhai`; the Fedora and Rocky Linux RPM backends share
   `rpm-effects.rhai` and differ only in their lock): copies the composed tree (AcornOS: the base tree),
   applies
   what the packages' scripts would have done (on Fedora that includes the CA
   trust bundles `update-ca-trust` writes, which the builder generates), makes Python's
   compiled modules valid whatever the files' times (`python_modules`), completes
   the target metadata and drops caches and logs. Its inputs are the composed tree,
   (AcornOS) the APKs, the uutils coreutils program, and (LevitateOS, EmberOS) the sudo-rs
   programs: a configuration change never reruns it. On AcornOS it
   makes no BusyBox applet link for a command the desktop lock ships (its
   `commands()`), so a group recipe's full-size tool never meets a base file.
   Last, the Rust core utilities take the place of the GNU ones (which stay beside
   them on AcornOS),
   and on LevitateOS and EmberOS sudo-rs the place of C sudo (see "Core utilities" and
   "sudo" below). It publishes the tree as one archive (`tree`).
4. **System configuration** (the variant's rootfs recipe over
   `rootfs-producer.rhai`): copies that archive's tree (input `system`),
   applies `installed-system.rhai` with the builder's configuration inputs
   (the base policy, the variant's branding, and the root effects recipe
   `os-recipes/root-effects.rhai` at `/usr/lib/recipe/effects.rhai`, which
   Recipe runs after each system change, with the root's own programs, to rebuild the
   whole-root caches),
   completes the tree and runs the capability check. The desktop's shipped
   choices (Firefox's one bookmark, the Recipe launcher on the Plasma panel,
   the login screen, the look) are the group recipes' own configuration.

### Core utilities

LevitateOS, EmberOS and AcornOS run uutils coreutils (Rust)
(`src/core_utilities.rs`). On LevitateOS and EmberOS it is the only one; AcornOS
keeps GNU coreutils beside it, and AcornOCI has both with AcornOS's base tree.

- The pin is `os-recipes/uutils-coreutils/metadata.rhai`, one version for all:
  upstream's glibc program for LevitateOS (it reads users and groups through
  NSS), its static musl program for AcornOS. `uutils-coreutils.rhai` downloads
  it, through the download store and the mirror like any pinned file
  (`cargo xtask mirror`).
- EmberOS's program is compiled from the same commit, since upstream's glibc
  program needs glibc 2.43 and Rocky Linux 10 has 2.39 (the static musl one has
  no NSS and no login records). `uutils-coreutils-build.rhai` compiles it in the
  compiler image, which is Rocky Linux 10, and stops when the program needs a
  newer glibc than `glibc_limit()` of the pin. It has upstream's `openssl`
  feature, linked to the system's OpenSSL (package `openssl-libs`), which Rocky's
  GNU checksum utilities use too; that makes checksums of large files about twice
  as fast and the start of every utility 1 to 2 ms slower. It lacks upstream's
  profile training (PGO). The result is the prebuilt
  `core-utilities ember` ("Prebuilt programs" below): after a new pin, a new
  compiler image or a new notice, run `cargo xtask prebuilt build core-utilities ember`,
  then `publish`; an image build compiles it when no release has it.
- `os-recipes/core-utilities.rhai` puts it into the tree: the program at
  `/usr/lib/uutils-coreutils/coreutils` and a link to it at each path where a
  coreutils package put a utility the program lists. The names are worked out at
  every build from the package owners and `coreutils --list`. The rpm and apk
  databases still name the old files, so `rpm -V coreutils coreutils-common`
  reports the replaced and the missing ones.
- LevitateOS and EmberOS (`make_only`): every GNU program leaves the tree, with
  its preload library (`/usr/libexec/coreutils`; the Rust `stdbuf` carries its own),
  translations, build-id links and release notes. `chcon` and `runcon` go with their
  manual pages, since the Rust build has no SELinux. The other manual pages, the info
  file, their licence and the colour settings (`/etc/DIR_COLORS*`,
  `/etc/profile.d/colorls.*`) stay.
- AcornOS (`make_default`): the GNU programs (links to Alpine's one program
  `/bin/coreutils`) are in `/usr/lib/gnu-coreutils/bin`. GNU's stay the default for
  `stdbuf` (the musl build has none), `who`, `users` and `pinky` (the static musl
  program has no login records) and `mv` (`musl_keeps()`).
- The Rust `mv` gives what it moves to another filesystem the time of the move, and
  drops the set-user-ID bit of files inside a moved folder (uutils/coreutils issue
  6004). A script that must keep them uses `cp -a` and removes the original.
- Known differences of 0.13.0 from GNU 9.11 in the utilities that are Rust:
  `ln -f` over an existing name reads `/dev/urandom`, so it fails in a root with
  an empty `/dev`; no SELinux labels (`ls -l` dot, `-Z`); `stat -c %N` quotes
  only names that need it; `id` can name a group twice; `stty speed` is missing;
  on AcornOS `uname -o` says `Linux`; `sync FILE` writes out every filesystem,
  not that file alone, so it can wait long; `cp` onto another user's file in
  `/tmp` is refused even to root. EmberOS's GNU is 9.5; of its options the Rust
  ones lack `cp --keep-directory-symlink`, `install --debug`, `split -u`,
  `stat --cached`, `df --direct`, `ln -d` and some of `pr`; `df /proc` fails there
  ("no file systems processed", exit 1).
- The licence and the notice of the crates in the program go to
  `/usr/share/licenses/uutils-coreutils/`. The notice is a file made once for each
  version: `distro-builder --repo-root . artifact uutils-notice` writes it, with
  `LEVITATE_RUST_SRC` naming the `library/` folder of the Rust the release was
  compiled with (`rust()` of the pin) when rustup does not have it. One notice
  covers the three programs, so writing it also needs the `rust-src` of the
  compiler image's Rust. The build refuses a notice of another version or
  without that Rust. `SOURCES.txt` lists the release's source and every crate of
  its `Cargo.lock`.

### sudo

LevitateOS and EmberOS run sudo-rs (Rust); AcornOS has doas beside
Alpine's sudo-rs (`src/sudo_rs.rs`).

- The pin is `os-recipes/sudo-rs/metadata.rhai`: upstream's release archive, one
  for both. It needs glibc 2.34. `sudo-rs.rhai` downloads it, through the download
  store and the mirror.
- `os-recipes/sudo.rhai` puts it into the tree: `/usr/bin/sudo` is the program
  itself, root:root 4111, with the links `sudoedit` and `sudo-rs`; `visudo` is
  where the package had it (`/usr/bin`, on EmberOS `/usr/sbin`), with the link
  `visudo-rs`. C sudo's programs, plugins (`/usr/libexec/sudo`), manual pages,
  translations, `/etc/sudo.conf` and `/etc/sudo-ldap.conf` leave the tree.
  Upstream's `su` is not installed: `su` stays util-linux's.
- The distribution's `sudo` package stays in the lock for `/etc/sudoers`,
  `/etc/sudoers.d` and `/etc/pam.d/sudo` and `sudo-i`. `rpm -V sudo` reports the
  files that were replaced or left out. The build stops when the package no longer
  has the files the step replaces or needs.
- The licence and the notice of the crates go to `/usr/share/licenses/sudo-rs/`.
  `distro-builder --repo-root . artifact sudo-rs-notice` writes the notice, as
  above for the core utilities.
- What people meet differently is in the website's docs, "Variants", "sudo".

Acquire the base package closure explicitly with
`cargo xtask build rootfs-source <distro>` when it must be refreshed. A
release build and `product prepare` need the variant's kernel installed;
reuse the pinned prebuilt kernel (`cargo xtask build kernel <distro>
--prebuilt` when preparation is needed). Do not replace this with kernel
recompilation.

`cargo xtask build` runs this builder through `sudo -n` (passwordless sudo or root is required), the builder picks the compiler image pinned in `tools/recipe/bootstrap/product-ci.json` itself (an ambient `RECIPE_IMAGE`/`RECIPE_IMAGE_LAYOUT` still wins) and a product build acquires its package locks itself; `artifact preseed-rootfs-source` remains for `--refresh`.

Recipe runs every Ginux instance through the Ginux helper as root, so OS builds
run as root and need `sudo` on the build host (root needs no sudoers rule). A
privileged xtask build also needs the operator's explicitly selected installed
Rust/Cargo toolchain (with the `x86_64-unknown-linux-musl` target, for the `ginux`
CLI and image tool) and dependency inputs; root's rustup defaults may be empty. Producer commands build artifacts; scenarios
consume existing artifacts.

On enforcing SELinux hosts, prepare each root-built public ISO for read-only
session-libvirt access: `sudo chcon -t virt_content_t -- /absolute/path/to/product.iso`.
Mode 0644 alone does not make a `user_home_t` ISO readable by sVirt. This per-file
label preserves artifact bytes and checksums; private Recipe exports retain their
existing permissions. See `tools/recqemu/README.md` at the repository root.

After explicit builds, run `cargo xtask test all levitate` and
`cargo xtask test all acorn` in the operator's session-libvirt context.
The test CLI defaults to A/B installation (`--mode ab`). Selecting `--mode mutable`
skips `other-root` in `all`; a standalone `other-root` still needs an A/B install. The
`test-install-base` scenario retains actual guest installer PTY interaction in
`install-pty.log`, in addition to its tool/split-pane smoke controls. Version/help
or smoke alone does not establish interaction. These commands are acceptance
procedures, not claims that a particular source/product combination passed.
The contribution queue owns current results and final delivery dependencies.

## Where the tools go

`src/pipeline/live_tools.rs` (`LIVE_TOOLS`) says which tool goes where:

- On the live medium only (the product's overlay): `recpart`, `recstrap`,
  `recfstab`, `recchroot`, `recsetup` and `install-split`.
- On the live medium, the recipes of the recab app and the Updater app, of
  which `recsetup` installs the one that fits the install with the default
  software set: `recab-gui` on A/B, `updater-gui` on a mutable system.
- The system's own programs (`src/own_programs.rs`) are Recipe packages: each is
  packed, unpacked into the base by its own repository's recipe, and named with
  its files in `/usr/lib/recipe/own-programs.json`. Their archives stay beside
  the ISO in `programs/`; the recipes in that image name exactly those bytes.
- In the system image, on both install modes: `recab`, the programs and
  polkit policies of the recab app and the Updater (`BASE_DESKTOP_APP_FILES`,
  `src/base_apps.rs`, for the systems that come from 1.3), `recipe`, `recguest` and `recupdate`. So every update
  replaces them. Only an A/B install's boot step writes and enables
  `recab-started`; on a mutable system every A/B command of recab refuses. Every system
  starts `recguest` only when the machine has its virtio port. `recupdate`'s
  tree is made per init system (`install-tools.rhai`, `INIT`): on systemd its
  `recupdate-notice.service` and `.timer` (enabled), on OpenRC
  `/etc/periodic/hourly/recupdate-notice` (BusyBox's `crond`, enabled by
  `installed-system.rhai`, runs it; it checks once a day), the after-update check that runs once
  per release at boot (`recupdate-after-update.service`, enabled by a link
  under `/usr/lib/systemd/system/multi-user.target.wants/`, or
  `/etc/init.d/recupdate-after-update` in the `default` runlevel), on both the
  autostart entry `/etc/xdg/autostart/recupdate-notify.desktop`, and the release public keys
  (`distro/keys/release/*.pub`) at `/usr/share/levitate/release-keys/`. A
  build without a key says so in one line; such an image refuses every
  release. These are on the live system too (it runs the system image).

## Timeline and progress

Every line the builder prints starts with the local time (`HH:MM:SS`; `tprintln!`/`teprintln!` in `src/timeline.rs`). `release build` records its run with `timeline::start`/`finish` (`src/bin/workflows/build.rs`); each part ensure (`reused` or `built`, with its short key), each combiner and part step (reading the kernel, EROFS writes, both initramfs builds, the ISO write), each Recipe invocation (by recipe file name) and each tool compile (`cargo build` of Recipe and Ginux) is a step that nests in the one around it.

- `<run directory>/timeline.jsonl`: two lines per step, `{"event":"start"|"end","step","kind","key"?,"note"?,"depth","at", ...}`; an `end` also has `start`, `seconds` and `ok`. Appended as it happens, so a killed build keeps what it did.
- `<run directory>/timeline.txt`, also printed at the end (and on failure): "where the time went", each step with its duration and share of the build.
- `.artifacts/progress/<distro>.json`: the current state (`distro`, `product`, `run_dir`, `pid`, `state` = `running`/`finished`/`failed`, `started`, `updated`, the step stack, the active Recipe invocation), replaced atomically at every change.
- `.artifacts/progress/<distro>/<recipe>-<pid>.json`: Recipe's own progress file. `Invocation::run` passes it as `--progress-file` to every `install` invocation and removes it when the invocation succeeds. Recipes report through `progress(done, total, what)`; `total` 0 means "no count". Recipe writes it at most once a second.

`cargo xtask progress` reads these (see `xtask/README.md`). Nothing here can fail a build: an unwritable file is skipped.

## Prebuilt programs

Our own tools (`recpart`, `recstrap`, `recab`, `recguest`, `recupdate`, `recweb`, `recfirewall`, `recipe`, `install-split`), the TUI
binary (`install-tui`), the Qt desktop apps (family `desktop-apps`, one whole tree per distro: programs, menu entries, polkit actions, Recipe's metadata, kept with exact modes and links) the display server (family `display-server`, AcornOS only), the login screen (family `login-screen`, reclogin, one tree per distro), the password store (family `recsecret`, with its PAM module, one tree per distro) and EmberOS's Rust core utilities (family `core-utilities`, the program with its licences) are identified by a **key**, the SHA-256 of
everything their compile depends on (`src/prebuilt.rs`): the prepared source closure,
the compile recipe, the target, the runtime images its recipes run in (the compiler image,
the minimal image, each only where a recipe of the part runs in it) and Recipe's two behaviour
versions (`ENGINE_BEHAVIOUR`, `GINUX_BEHAVIOUR`; `prebuilt::behaviour`). Nothing that does
not change what the compile writes is in it: not Ginux's contract digests, and not a
lock's `locked_on` date. So CI builds and publishes a part only when the program would
differ. A build takes each program from the
first of: the local cache `.artifacts/prebuilt/<family>/<key>/` (every file checked
against `prebuilt.json`), a download of release `<family>-<key16>` from `LevitateOS/prebuilt`
(`LEVITATE_PREBUILT_REPO` overrides; fetched by `os-recipes/prebuilt-fetch.rhai`, verified
again), or a compile, which fills the cache. Any download failure is a miss. One line per
program says which: `[prebuilt] recab: local|downloaded|compiled <key16>`.

- `release build --exact` never uses prebuilts and touches no cache.
- `--no-prebuilt` (`cargo xtask build ... --no-prebuilt`) compiles but still fills the cache.
- `distro-builder prebuilt key <tools|tui|desktop-apps|display-server|login-screen|recsecret|core-utilities> <name> [--distro <id>]` prints the key (CI uses it);
  a TUI key needs `--distro` for its libc; for the other families but `tools` the name is the distro and no flag is taken.
- The desktop apps key covers `tools/gui` (tracked files, modes, worktree content), the base and apps-build
  locks, the apps-build root, both preseed recipes and `desktop-apps.rhai` with their imports, the
  images the apps-build root is made in (the minimal image), Recipe's declared versions, the distro and its libc. On a hit `desktop_apps.rs` skips
  building the apps-build root and the compile; the cached tree is merged and `check` still runs.
  `prebuilt build desktop-apps <distro>` (elevated) fills the cache without ISO or download.
- The login screen (`src/login_screen.rs`, `os-recipes/reclogin.rhai`) links the distro's own libpam,
  libinput and libxkbcommon, so it is compiled like the desktop apps: in the apps-build root, with
  the distro's own Rust (`rust`, `cargo` and the libraries' development packages are in
  `desktop.apps_build_packages`). Its source is the offline closure the static tools use
  (`recipe::tools::prepare_crate_source`: the crate with `dist/` and `assets/`, a one-member
  workspace inheriting the root's package fields, the pruned `Cargo.lock`, every crate vendored),
  compiled `--locked --offline` with no network. Its key covers that closure, `reclogin.rhai`, the
  distro's `os_id` and init system, the apps-build root (both locks, its recipes), the compiler
  image, Recipe's declared versions, the distro and its libc. `prebuilt build login-screen <distro>`
  (elevated) fills the cache; no image carries the tree: the `login-screen` group recipe
  (`recipes/login-screen.rhai`) pins its published release.
- recweb is a tool of the `tools` family that no image carries: the `web-console` group recipe
  (`recipes/web-console.rhai`) pins its published release. Its archive holds, besides the
  program and `THIRD-PARTY-LICENSES.txt`, `LICENSE-MIT`, `LICENSE-APACHE` and the four files of
  `tools/recweb/data` (`TOOL_EXTRAS` in `src/recipe/tools.rs`). They are taken from the prepared
  source closure, so they count towards the key; the notice also carries the licence texts of
  the fonts and xterm.js that recweb embeds.
- recfirewall is the same: the `firewall` group recipe (`recipes/firewall.rhai`) pins its
  published release for all three systems, and the archive holds the two licences and the
  four files of `tools/recfirewall/data` besides the program and its notice. Other tools have no
  extras and their keys do not include the field.
- `distro-builder prebuilt get tools <package>` (also `cargo xtask prebuilt get`) takes a tool package the way an
  image build does and prints its key, the cache directory and one line saying where it came from: `from the local
  cache`, `downloaded tools-<key16>` or `compiled here`. `prebuilt build` always compiles; `get` compiles only when
  the cache and the release both miss (`cargo xtask release recipe` uses it for the Recipe program).
- `distro-builder prebuilt publish <tools|tui|desktop-apps|display-server|login-screen|recsecret|core-utilities> <name> [--distro <id>]` (also `cargo xtask
  prebuilt publish ...`, run as the user) uploads the cache entry of the current key with
  `gh`: it creates the release if missing, never replaces an asset with different bytes, and
  uploads `<family>-<name>.tar.gz` before `prebuilt.json`.
- `distro-builder prebuilt publish-runtime` (also `cargo xtask prebuilt publish-runtime`, run as the
  user) compresses each Recipe runtime image the installed Recipe ships, the compiler image and the
  minimal image (each an uncompressed OCI layout tar, `image.oci.tar`, `zstd -T0 -19`), and uploads it
  as `image.oci.tar.zst`, with `runtime.json`, to release `recipe-runtime-<manifest digest16>`; a
  release that already has `image.oci.tar.zst` is left alone. Recipe downloads it with
  `recipe runtime fetch` (root's first run does it too) and root imports it with `ginux import-image`
  (never through Recipe's guard, which allows no `import-image`).

## Release set

The system part writes `release-set.json` (`distro_contract::release`) beside
its other outputs. It is a small record of what the build produced: the
system's identity, the digest of its sources, its kernel release and
module-tree digest, and the size and SHA-256 of the rootfs image, kernel and
installed initramfs under their ISO paths (`live/`, `boot/`). The combiner
checks that set again in each release directory (identity, every member's
size and hash, the module tree of the system tree it was built from) and puts
it on the ISO. Preflight checks a release run against it. The format is in
[the release contract](../contract/docs/releases.md).

## Releases and updates

docs/release-engineering.md (at the repository root) is the design; the
variant's `[identity]` names the release: `os_version` (`MAJOR.MINOR.PATCH`,
e.g. `1.4.1`; the rule is in `docs/release-runbook.md`, section 1),
`release_serial` (raised by hand for every release, never automatically) and
`release_notes` (an https URL).

Every image is updatable (`src/update_release.rs`): the system tree carries
the release's group recipes (every `recipes/*.rhai` of `ABOUT.kind` `system`
or `library` that names the OS in `ABOUT.systems`) at
`/usr/lib/recipe/system-recipes/` and an empty
`/usr/lib/recipe/release-recipes/` (where the Recipe of release 1.0 looks for
them; without any it updates the base alone, see docs/release-engineering.md,
section 6), and its last change is Recipe's
`record-base` (the receipt entry `base` and `/usr/lib/levitate/release.json`
with the release's `schema`, `os`, `version`, `serial`, `date` and `notes`;
it cannot carry the digests of archives made from the tree it is in).

`release build release <distro>` (`cargo xtask build release <distro>`) then
writes the update release in the run directory, next to the ISO:

- `base.tar.zst`: the system tree, by the same tar writer as the EROFS image
  (`levitate_recipe::target::write_tar`: target metadata, numeric owners, a
  member per directory, pax xattrs, sorted names, mtime 0), compressed with
  `zstd -T0 -19`, in the format Recipe's `src/release.rs` documents;
- `boot.tar.zst`: `vmlinuz` and `initramfs.img` (the installed initramfs);
- `recipes.tar.zst`: the release's group recipes, flat;
- `parts-<category>.tar.zst`: one per `[[desktop.categories]]` (above), the
  package cache the ISO does not carry;
- `release.json`: the unsigned manifest (schema 1; `url`, `sha256`, `size`
  empty, `recipes.revision` the `recipes` submodule's commit, and `parts`:
  `[{"name": "parts-<category>", "category", "url", "sha256", "size"}]`, also
  empty).

`cargo xtask release publish <distro>` signs and publishes that folder: the
archives, the ISO and every part are assets of the one GitHub release
(nothing over 2 GiB is uploaded); `cargo xtask release site <distro>` records
the release in the website's `docs/website/src/data/releases.json`. The
test products' run directories have no update release.

## License

Licensed under either of:
- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or http://opensource.org/licenses/MIT)

at your option.
