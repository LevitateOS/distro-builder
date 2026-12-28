//! distro-builder: the command line over the library. Its one grammar is
//! `distro_builder::cli`; each command calls one workflow. A usage error exits 2,
//! a failed command exits 1.

use anyhow::{Context, Result};
use distro_builder::cli::{self, Command};
use distro_builder::process::{self, HostNeed};
use std::path::Path;
use std::process::ExitCode;

mod workflows;

use workflows::{artifacts, build, busybox, prebuilt};

/// Ginux reserves one descriptor per storage object a recipe may create, plus a
/// few (the desktop steps declare up to 262,144 objects), and refuses to start
/// when the open-file hard limit is lower. Hosts differ (524,288 here, much
/// less on CI runners): as root, raise both limits to what the kernel allows,
/// capped at 1,048,576, so every Recipe run below inherits enough. Unprivileged
/// runs leave the limits as they are.
fn raise_open_file_limit() {
    if unsafe { libc::geteuid() } != 0 {
        return;
    }
    let ceiling = std::fs::read_to_string("/proc/sys/fs/nr_open")
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok())
        .unwrap_or(1 << 20)
        .min(1 << 20);
    let mut current = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut current) } != 0 {
        return;
    }
    let target = ceiling.max(current.rlim_max);
    if current.rlim_cur >= target && current.rlim_max >= target {
        return;
    }
    let wanted = libc::rlimit { rlim_cur: target, rlim_max: target };
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &wanted) } != 0 {
        eprintln!(
            "distro-builder: could not raise the open-file limit to {target}: {}",
            std::io::Error::last_os_error()
        );
    }
}

fn main() -> ExitCode {
    raise_open_file_limit();
    let args: Result<Vec<String>, _> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string())
        .collect();
    let args = match args {
        Ok(args) => args,
        Err(arg) => return usage_error(&format!("argument {arg:?} is not UTF-8")),
    };
    if matches!(args.as_slice(), [flag] if flag == "--help" || flag == "-h") {
        println!("{}", cli::usage());
        return ExitCode::SUCCESS;
    }
    let (repo, command) = match cli::parse(&args) {
        Ok(parsed) => parsed,
        Err(cli::Usage(message)) => return usage_error(&message),
    };
    match run(&repo, command).with_context(|| format!("distro-builder {}", args[2..].join(" "))) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error:?}");
            ExitCode::FAILURE
        }
    }
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("distro-builder: {message}\n\n{}", cli::usage());
    ExitCode::from(2)
}

fn run(repo: &Path, command: Command) -> Result<()> {
    // If the launcher dies (cancel, abort), this build dies with it.
    process::die_with_parent().context("arming the parent-death signal for distro-builder")?;
    match command {
        Command::ReleaseBuild {
            product,
            distro,
            exact,
            no_prebuilt,
            allow_dirty,
            allow_test_hooks,
            allow_kconfig_drift,
            no_sources,
        } => {
            process::check_host_tools(HostNeed::Build)?;
            if no_sources {
                distro_builder::source_mirror::select_no_sources();
            }
            if allow_dirty {
                distro_builder::release::select_allow_dirty();
            }
            if allow_test_hooks {
                distro_builder::release_media::select_allow_test_hooks();
            }
            if allow_kconfig_drift {
                distro_builder::kernel::select_allow_kconfig_drift();
            }
            if no_prebuilt {
                distro_builder::prebuilt::select_no_prebuilt();
            }
            if exact {
                distro_builder::recipe::select_exact_identity();
            }
            if distro_builder::recipe::exact_identity() {
                distro_builder::tprintln!(
                    "exact identity: reusing only what byte-identical Recipe and Ginux built"
                );
            }
            build::build_one(repo, &distro, product)
        }
        Command::SourcesPlan { distro } => distro_builder::source_mirror::plan_cmd(repo, &distro),
        Command::SourcesCollect { distro } => {
            process::check_host_tools(HostNeed::Build)?;
            distro_builder::source_mirror::collect_cmd(repo, &distro)
        }
        Command::SourcesBackfill {
            distro,
            serial,
            list,
            base,
            tree,
            output,
        } => {
            process::check_host_tools(HostNeed::Build)?;
            distro_builder::source_mirror::backfill_cmd(repo, &distro, serial, &list, &base, &tree, &output)
        }
        Command::PrebuiltKey { family, name, distro } => {
            prebuilt::key_cmd(repo, &family, &name, distro.as_deref())
        }
        Command::PrebuiltList => prebuilt::list_cmd(repo),
        Command::PrebuiltPublishRuntime => prebuilt::publish_runtime_cmd(repo),
        Command::PrebuiltBuild { family, name, distro } => {
            prebuilt::build_cmd(repo, &family, &name, distro.as_deref())
        }
        Command::PrebuiltGet { family, name, distro } => {
            prebuilt::get_cmd(repo, &family, &name, distro.as_deref())
        }
        Command::PrebuiltPublish { family, name, distro } => {
            prebuilt::publish_cmd(repo, &family, &name, distro.as_deref())
        }
        Command::BusyboxBuild {
            tree,
            work,
            output,
            cache,
            log,
        } => busybox::build_cmd(repo, &tree, &work, &output, cache.as_deref(), log.as_deref()),
        Command::ProductPrepare {
            product,
            distro,
            output,
        } => artifacts::prepare_product_cmd(repo, product, &distro, &output),
        Command::ProductErofs { prepared } => {
            artifacts::build_prepared_product_erofs_cmd(&prepared)
        }
        Command::ContainerPack { prepared } => {
            artifacts::pack_container_cmd(repo, &prepared)
        }
        Command::PrepareToolSource { package, output } => {
            distro_builder::recipe::tools::prepare_tool_source_into(repo, &package, &output)?;
            println!("{}", output.display());
            Ok(())
        }
        Command::UutilsNotice => {
            println!("{}", distro_builder::core_utilities::write_notice(repo)?.display());
            Ok(())
        }
        Command::SudoRsNotice => {
            println!("{}", distro_builder::sudo_rs::write_notice(repo)?.display());
            Ok(())
        }
        Command::PreseedRootfsSource {
            distro,
            flavour,
            refresh,
        } => artifacts::preseed_rootfs_source_cmd(repo, &distro, flavour, refresh),
    }
}
