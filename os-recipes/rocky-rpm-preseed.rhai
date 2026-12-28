//! extends: locked-preseed.rhai
const RECIPE_API = 1;
// The locked Rocky Linux 10 RPM set, which the rootfs recipe imports as `rpms`.
const NEEDS = #{
    inputs: #{ store: "directory?" },
    outputs: #{ rpms: "directory" },
    network: ["dl.rockylinux.org:443"],
    memory_mib: 8192,
    runtime: "minimal",
};
const PACKAGE = #{ name: "rocky-rpm-preseed", description: "Locked Rocky Linux 10 RPM set" };
import "sources/ember-rpm-lock.rhai" as lock;
fn rows() { lock::packages() }
