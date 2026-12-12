use alpm::{Alpm, SigLevel, TransFlag};
use anyhow::{Context, Result, bail};
use fs_extra::dir::{CopyOptions, copy};
use inquire::{MultiSelect, Select, Text};
use log::{LevelFilter, debug, info};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct ArchTarget {
    pub arch: String,
    pub rootfs_dir: PathBuf,
    pub db_path: PathBuf,
    pub cache_dir: PathBuf,
    pub server: String,
    pub repos: Vec<String>,
    pub packages: Vec<String>,
}

impl ArchTarget {
    pub fn riscv64(packages: Vec<String>) -> Self {
        Self::new(
            "riscv64",
            "https://riscv.mirror.pkgbuild.com/repo/{}",
            vec!["core", "extra", "unsupported"],
            packages,
        )
    }

    pub fn x86_64(packages: Vec<String>) -> Self {
        Self::new(
            "x86_64",
            "https://fastly.mirror.pkgbuild.com/{}/os/x86_64",
            vec!["core", "extra", "multilib"],
            packages,
        )
    }

    pub fn aarch64(packages: Vec<String>) -> Self {
        Self::new(
            "aarch64",
            "http://mirror.archlinuxarm.org/aarch64/{}",
            vec!["core", "extra", "alarm"],
            packages,
        )
    }

    fn new(arch: &str, server: &str, repos: Vec<&str>, packages: Vec<String>) -> Self {
        let rootfs_dir = PathBuf::from(format!("initramfs-{arch}"));
        let db_path = rootfs_dir.join("var/lib/pacman");
        let cache_dir = rootfs_dir.join("var/cache/pacman/pkg");

        Self {
            arch: arch.to_string(),
            rootfs_dir,
            db_path,
            cache_dir,
            server: server.to_string(),
            repos: repos.into_iter().map(String::from).collect(),
            packages,
        }
    }

    pub fn build(&self) -> Result<()> {
        info!("getting ready directories: {}", self.arch);
        fs::create_dir_all(&self.db_path)?;
        fs::create_dir_all(&self.cache_dir)?;

        let mut handle = Alpm::new(
            self.rootfs_dir
                .to_str()
                .context("wrong initramfs directory")?,
            self.db_path.to_str().context("wrong db directory")?,
        )?;

        handle.add_architecture(self.arch.as_str())?;
        handle.add_cachedir(self.cache_dir.to_str().context("wrong cache directory")?)?;

        let sig_level = SigLevel::NONE;

        for repo_name in &self.repos {
            let db = handle.register_syncdb_mut(repo_name.as_str(), sig_level)?;
            let url = self.server.replace("{}", repo_name);
            debug!("adding repo {} -> {}", repo_name, url);
            db.add_server(url)?;
        }

        info!("syncing db and updating packages(if initramfs exists)");
        handle.syncdbs_mut().update(true)?;

        handle.trans_init(TransFlag::NO_HOOKS)?;

        for pkg_name in &self.packages {
            let pkg = handle
                .syncdbs()
                .iter()
                .find_map(|db| db.pkg(pkg_name.as_str()).ok())
                .with_context(|| format!("couldn't find: {}", pkg_name))?;

            info!("added to transaction: {}", pkg_name);
            handle
                .trans_add_pkg(pkg)
                .map_err(|e| anyhow::anyhow!("error adding {}: {}", pkg_name, e))?;
        }

        info!("preparing and commiting transaction");
        handle
            .trans_prepare()
            .map_err(|e| anyhow::anyhow!("error preparing transction: {}", e))?;
        handle
            .trans_commit()
            .map_err(|e| anyhow::anyhow!("error commiting transaction: {}", e))?;
        handle.trans_release()?;

        info!("removing package cache");
        fs::remove_dir_all(&self.cache_dir).context("couldn't remove package cache")?;

        info!("initramfs ready: {:?}", self.rootfs_dir);
        Ok(())
    }
}

pub fn add_uinit(arch: &str) -> Result<()> {
    let repo_url = "https://github.com/MoreUtopia/uinit";
    let clone_dir = Path::new("uinit-src");
    let initramfs_dir = format!("initramfs-{arch}");

    if !clone_dir.exists() {
        info!("clonning uinit");
        let status = Command::new("git")
            .args([
                "clone",
                "--depth",
                "1",
                repo_url,
                clone_dir.to_str().unwrap(),
            ])
            .status()
            .context("couldn't run git clone")?;

        if !status.success() {
            bail!("git clone failed");
        }
    }

    info!("running git pull");
    let git_status = Command::new("git")
        .args(["pull"])
        .current_dir(clone_dir)
        .status()
        .context("couldn't run git pull")?;

    if !git_status.success() {
        bail!("uinit clonning failed {}", arch);
    }

    let make_task = format!("build_{arch}");

    info!("building uinit: cargo make {}", make_task);
    let cargo_status = Command::new("cargo")
        .args(["make", &make_task])
        .current_dir(clone_dir)
        .status()
        .context("couldn't run cargo make")?;

    if !cargo_status.success() {
        bail!("uinit building failed {}", arch);
    }

    let src = clone_dir.join("rootfs");
    info!("copying {:?} -> {}", src, initramfs_dir);
    let mut options = CopyOptions::new();
    options.overwrite = true;
    options.content_only = true;

    copy(&src, &initramfs_dir, &options)
        .with_context(|| format!("error copying {:?} -> {}", src, initramfs_dir))?;

    info!("uinit added to {}", initramfs_dir);
    Ok(())
}

fn main() -> Result<()> {
    let arch = vec!["x86_64", "riscv64", "aarch64"];
    let selected_arch = Select::new("choose arch to build initramfs for:", arch).prompt()?;

    let optional_pkgs = vec![
        "bash",
        "busybox",
        "coreutils",
        "uutils-coreutils",
        "binutils",
        "fastfetch",
        "python",
    ];
    let selected_pkgs = MultiSelect::new("choose optional(tested) packages:", optional_pkgs)
        .with_default(&[0])
        .prompt()?;

    let input_pkgs = Text::new("enter packages (diffrent than selected):")
        .with_help_message("e.g. bash busybox vim fastfetch (leave empty for none)")
        .prompt()?;

    env_logger::Builder::new()
        .filter_level(LevelFilter::Trace)
        .init();

    let mut packages = vec!["filesystem".to_string()];
    for pkg in selected_pkgs
        .into_iter()
        .chain(input_pkgs.split_whitespace())
    {
        if !packages.iter().any(|p| p == pkg) {
            packages.push(pkg.to_string());
        }
    }

    let target = match selected_arch {
        "riscv64" => ArchTarget::riscv64(packages),
        "x86_64" => ArchTarget::x86_64(packages),
        "aarch64" => ArchTarget::aarch64(packages),
        other => anyhow::bail!("unsupported arch: {}", other),
    };

    target.build()?;
    add_uinit(selected_arch)?;
    Ok(())
}
