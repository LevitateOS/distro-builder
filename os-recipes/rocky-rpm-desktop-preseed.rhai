//! extends: locked-preseed.rhai
const RECIPE_API = 1;
// The locked Rocky Linux 10 RPMs the server group recipes in recipes/ pin
// beyond the base. No image is made of them: the download store they land in
// fills the release medium's package cache (src/default_set.rs).
const NEEDS = #{
    inputs: #{ store: "directory?" },
    outputs: #{ desktop_rpms: "directory" },
    network: ["dl.rockylinux.org:443"],
    memory_mib: 8192,
    runtime: "minimal",
};
import "sources/ember-rpm-desktop-lock.rhai" as lock;
const PACKAGE = #{ name: "rocky-rpm-desktop-preseed", description: "Locked Rocky Linux 10 server group RPM set" };
fn rows() { lock::packages() }
