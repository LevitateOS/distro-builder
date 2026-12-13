//! extends: rootfs-producer.rhai
const RECIPE_API = 1;
// The RPM backend of the system recipe: the systemd system configured over
// the package tree of the locked RPM set (the `system` input, which the
// package-effects step makes: the composed RPMs with what their scripts
// would have done). Both RPM upstreams share this recipe — LevitateOS
// (Fedora) and EmberOS (Rocky Linux) — because it is lock-agnostic: the
// lock it verifies against lives in the package-effects backend. The base
// system only; nothing above the base is in it. The default software set
// is installed through Recipe during the installation.
const NEEDS = #{ inputs: #{ system: "file", capabilities: "file", system_setup: "file", os_release: "file", licenses: "file", license_texts: "file", licence_files: "directory", admin_rule_file: "file", admin_rule: "file", root_effects: "file", wallpaper_light: "file?", wallpaper_dark: "file?", logo_ink: "file", logo_paper: "file", logo_micro_ink: "file", logo_micro_paper: "file" }, outputs: #{ rootfs: "directory" }, memory_mib: 8192, storage_max_objects: 262144, timeout_secs: 14400, runtime: "minimal" };
const PACKAGE = #{ name: "fedora-rpm-source-rootfs", description: "The configured system rootfs from the locked RPM set" };
const INIT_SYSTEM = "systemd";
