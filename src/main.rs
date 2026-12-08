#![forbid(unsafe_code)]
//! SigmaOS-systemd-automount — automount CLI.
//!
//! Commands:
//!   active                 list active .automount units (systemctl)
//!   autofs                 findmnt autofs/fuse.portal mounts
//!   units [dirs...]        scan *.automount unit files
//!   fstab [path]           fstab entries with automount option
//!   show <unit>            systemctl show props
//!   where <unit>           Where= of an automount unit file
//!
//! Env: SIGMAOS_SYSTEMCTL, SIGMAOS_FINDMNT, SIGMAOS_UNIT_DIRS.

use std::path::PathBuf;
use std::process::ExitCode;

use systemd_automount::{
    active_automounts, autofs_mounts, fstab_automounts, scan_automount_units, unit_props,
};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-automount: {msg}");
    ExitCode::from(1)
}

fn usage() -> ExitCode {
    eprintln!("usage: sigmaos-automount <active|autofs|units|fstab|show|where> ...");
    ExitCode::from(2)
}

fn default_dirs() -> Vec<PathBuf> {
    if let Ok(d) = std::env::var("SIGMAOS_UNIT_DIRS") {
        return d.split(':').map(PathBuf::from).collect();
    }
    vec![
        PathBuf::from("/etc/systemd/system"),
        PathBuf::from("/usr/lib/systemd/system"),
        PathBuf::from("/lib/systemd/system"),
    ]
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        return usage();
    };
    match cmd.as_str() {
        "active" => match active_automounts() {
            Ok(v) => {
                if v.is_empty() {
                    println!("no automount units");
                }
                for a in v {
                    println!(
                        "{:<50} {:<10} {:<10} {}",
                        a.unit, a.active, a.sub, a.description
                    );
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        "autofs" => match autofs_mounts() {
            Ok(v) => {
                if v.is_empty() {
                    println!("no autofs mounts");
                }
                for m in v {
                    println!(
                        "{:<40} {:<15} {:<15} {}",
                        m.target, m.fstype, m.source, m.options
                    );
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        "units" => {
            let dirs: Vec<PathBuf> = if args.len() > 1 {
                args[1..].iter().map(PathBuf::from).collect()
            } else {
                default_dirs()
            };
            let units = scan_automount_units(&dirs);
            if units.is_empty() {
                println!("no .automount units found");
            }
            for u in units {
                println!(
                    "{:<50} where={} mode={} idle={}",
                    u.name,
                    u.where_.as_deref().unwrap_or("-"),
                    u.directory_mode.as_deref().unwrap_or("-"),
                    u.timeout_idle_sec.as_deref().unwrap_or("-")
                );
            }
            ExitCode::SUCCESS
        }
        "fstab" => {
            let path = args.get(1).map(String::as_str).unwrap_or("/etc/fstab");
            match std::fs::read_to_string(path) {
                Ok(text) => {
                    let v = fstab_automounts(&text);
                    if v.is_empty() {
                        println!("no automount fstab entries");
                    }
                    for e in v {
                        println!(
                            "{:<30} {:<30} {:<10} {}",
                            e.spec,
                            e.mount_point,
                            e.fstype,
                            e.options.join(",")
                        );
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => fail(format!("{path}: {e}")),
            }
        }
        "show" => {
            let Some(unit) = args.get(1) else {
                return usage();
            };
            match unit_props(unit) {
                Ok(m) => {
                    for (k, v) in m {
                        println!("{k}={v}");
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "where" => {
            let Some(unit) = args.get(1) else {
                return usage();
            };
            let dirs = default_dirs();
            let units = scan_automount_units(&dirs);
            match units
                .iter()
                .find(|u| u.name == *unit || u.where_.as_deref() == Some(unit.as_str()))
            {
                Some(u) => {
                    println!("{}", u.where_.as_deref().unwrap_or(""));
                    ExitCode::SUCCESS
                }
                None => fail(format!("no automount unit matching '{unit}'")),
            }
        }
        _ => usage(),
    }
}
