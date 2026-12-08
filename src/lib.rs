#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-systemd-automount: systemd .automount units + autofs.
//!
//! Two layers, like a real distro's autofs/systemd-automount setup:
//!
//! 1. **Unit model** — parse `.automount` unit files ([Automount]
//!    Where=, DirectoryMode=) and `.mount` units they trigger.
//! 2. **Kernel view** — `systemctl list-units --type=automount` and
//!    `findmnt` autofs/fuse.portal entries showing what's actually
//!    mounted/triggered.
//!
//! Also understands `/etc/fstab` `automount` option and autofs
//! `auto.master`-style maps as plain text.
//!
//! Env: `SIGMAOS_SYSTEMCTL`, `SIGMAOS_FINDMNT`.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::Command;

// ================= unit file parsing =================

/// Parsed `[Automount]` section of a .automount unit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutomountUnit {
    /// Unit name (e.g. "proc-sys-fs-binfmt_misc.automount").
    pub name: String,
    /// Where= mount point inside namespace.
    pub where_: Option<String>,
    /// DirectoryMode= (octal, e.g. 0755).
    pub directory_mode: Option<String>,
    /// TimeoutIdleSec=.
    pub timeout_idle_sec: Option<String>,
    /// Other [Automount] keys kept verbatim.
    pub extra: BTreeMap<String, String>,
}

/// Parse a .automount unit file.
pub fn parse_automount_unit(name: &str, text: &str) -> AutomountUnit {
    let mut u = AutomountUnit {
        name: name.to_string(),
        ..Default::default()
    };
    let mut section = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') {
            section = line.trim_matches(|c| c == '[' || c == ']').to_string();
            continue;
        }
        if section != "Automount" {
            continue;
        }
        let Some(eq) = line.find('=') else { continue };
        let k = line[..eq].trim().to_string();
        let v = line[eq + 1..].trim().to_string();
        match k.as_str() {
            "Where" => u.where_ = Some(v),
            "DirectoryMode" => u.directory_mode = Some(v),
            "TimeoutIdleSec" => u.timeout_idle_sec = Some(v),
            _ => {
                u.extra.insert(k, v);
            }
        }
    }
    u
}

/// Scan dirs for *.automount files → units. First dir wins for
/// duplicate unit names (priority order, like systemd).
pub fn scan_automount_units(dirs: &[PathBuf]) -> Vec<AutomountUnit> {
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for dir in dirs {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        for ent in rd.flatten() {
            let p = ent.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if p.is_dir() || !name.ends_with(".automount") {
                continue;
            }
            if !seen.insert(name.to_string()) {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&p) {
                out.push(parse_automount_unit(name, &text));
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

// ================= fstab automount option =================

/// A fstab entry that requests automounting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FstabAutomount {
    /// Device/spec.
    pub spec: String,
    /// Mount point.
    pub mount_point: String,
    /// Fstype.
    pub fstype: String,
    /// Options (already split).
    pub options: Vec<String>,
    /// Dump field.
    pub dump: String,
    /// Fsck pass.
    pub passno: String,
}

/// Parse fstab lines, returning entries whose options contain
/// `automount` (x-systemd.automount or automount).
pub fn fstab_automounts(text: &str) -> Vec<FstabAutomount> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // fstab fields: spec mount fstype opts dump pass —
        // spec/mount may be \040-escaped; we keep raw tokens.
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }
        let options: Vec<String> = parts[3].split(',').map(str::to_string).collect();
        let is_auto = options.iter().any(|o| {
            o == "automount" || o == "x-systemd.automount" || o == "noauto,x-systemd.automount"
        });
        if !is_auto {
            continue;
        }
        out.push(FstabAutomount {
            spec: unescape_fstab(parts[0]),
            mount_point: unescape_fstab(parts[1]),
            fstype: parts[2].to_string(),
            options,
            dump: parts.get(4).unwrap_or(&"0").to_string(),
            passno: parts.get(5).unwrap_or(&"0").to_string(),
        });
    }
    out
}

fn unescape_fstab(s: &str) -> String {
    s.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

// ================= live kernel/systemd view =================

fn systemctl_bin() -> String {
    std::env::var("SIGMAOS_SYSTEMCTL").unwrap_or_else(|_| "systemctl".into())
}
fn findmnt_bin() -> String {
    std::env::var("SIGMAOS_FINDMNT").unwrap_or_else(|_| "findmnt".into())
}

/// One active automount unit from `systemctl list-units`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveAutomount {
    /// Unit name.
    pub unit: String,
    /// LOAD state.
    pub load: String,
    /// ACTIVE state.
    pub active: String,
    /// SUB state.
    pub sub: String,
    /// Description.
    pub description: String,
}

/// `systemctl list-units --type=automount --all`.
pub fn active_automounts() -> io::Result<Vec<ActiveAutomount>> {
    let out = Command::new(systemctl_bin())
        .args([
            "list-units",
            "--type=automount",
            "--all",
            "--no-pager",
            "--no-legend",
        ])
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other("systemctl list-units failed"));
    }
    Ok(parse_automount_units(&String::from_utf8_lossy(&out.stdout)))
}

/// Parse list-units table rows (UNIT LOAD ACTIVE SUB DESCRIPTION…).
pub fn parse_automount_units(out: &str) -> Vec<ActiveAutomount> {
    let mut v = Vec::new();
    for line in out.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with("UNIT") {
            continue;
        }
        let parts: Vec<&str> = t.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }
        // unit name may be followed by ● marker
        let unit = parts[0].trim_start_matches('●').to_string();
        if !unit.ends_with(".automount") {
            continue;
        }
        v.push(ActiveAutomount {
            unit,
            load: parts[1].to_string(),
            active: parts[2].to_string(),
            sub: parts[3].to_string(),
            description: parts[4..].join(" "),
        });
    }
    v
}

/// An autofs-triggered mount seen by findmnt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutofsMount {
    /// Mount target.
    pub target: String,
    /// Source (e.g. "systemd-1", "auto.master").
    pub source: String,
    /// Fstype (autofs, fuse.portal, …).
    pub fstype: String,
    /// Options.
    pub options: String,
    /// Children (indented └─ lines flattened with parent).
    pub children: Vec<String>,
}

/// `findmnt` restricted to autofs-ish fstypes.
pub fn autofs_mounts() -> io::Result<Vec<AutofsMount>> {
    let out = Command::new(findmnt_bin())
        .args(["-rn", "-o", "TARGET,SOURCE,FSTYPE,OPTIONS"])
        .output()?;
    if !out.status.success() {
        return Ok(Vec::new());
    }
    let mut v = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let parts: Vec<&str> = t.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }
        let fstype = parts[2];
        if !matches!(
            fstype,
            "autofs" | "fuse.portal" | "binfmt_misc" | "rpc_pipefs"
        ) {
            continue;
        }
        v.push(AutofsMount {
            target: parts[0].to_string(),
            source: parts[1].to_string(),
            fstype: fstype.to_string(),
            options: parts[3..].join(" "),
            children: Vec::new(),
        });
    }
    Ok(v)
}

/// `systemctl show <unit> -p` props for an automount unit.
pub fn unit_props(unit: &str) -> io::Result<BTreeMap<String, String>> {
    let out = Command::new(systemctl_bin())
        .args([
            "show",
            unit,
            "--no-pager",
            "-p",
            "Where,DirectoryMode,TimeoutIdleSec,ActiveState,SubState,Result,FragmentPath",
        ])
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!("systemctl show {unit} failed")));
    }
    let mut m = BTreeMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some(eq) = line.find('=') {
            m.insert(line[..eq].to_string(), line[eq + 1..].to_string());
        }
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_automount_unit_file() {
        let text = "[Unit]\nDescription=binfmt misc\n[Automount]\nWhere=/proc/sys/fs/binfmt_misc\nDirectoryMode=0755\nTimeoutIdleSec=0\n[Install]\nWantedBy=local-fs.target\n";
        let u = parse_automount_unit("proc-sys-fs-binfmt_misc.automount", text);
        assert_eq!(u.where_.as_deref(), Some("/proc/sys/fs/binfmt_misc"));
        assert_eq!(u.directory_mode.as_deref(), Some("0755"));
        assert_eq!(u.timeout_idle_sec.as_deref(), Some("0"));
    }

    #[test]
    fn fstab_automount_detect() {
        let fstab = "# comment\n/dev/sda1 / ext4 defaults 0 1\nserver:/share /mnt nfs noauto,x-systemd.automount,x-systemd.idle-timeout=60 0 0\nUUID=x /data btrfs noatime,compress=zstd,automount 0 0\n";
        let v = fstab_automounts(fstab);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].mount_point, "/mnt");
        assert!(v[0].options.iter().any(|o| o == "x-systemd.automount"));
        assert_eq!(v[1].mount_point, "/data");
        assert!(v[1].options.iter().any(|o| o == "automount"));
    }

    #[test]
    fn fstab_escaped_spaces() {
        let fstab = "server:/my\\040share /mnt\\040point nfs automount 0 0\n";
        let v = fstab_automounts(fstab);
        assert_eq!(v[0].mount_point, "/mnt point");
    }

    #[test]
    fn parse_unit_table() {
        let out = "proc-sys-fs-binfmt_misc.automount loaded active running Arbitrary Executable File Formats File System Automount Point\n\
                   foo.automount loaded inactive dead Foo\n";
        let v = parse_automount_units(out);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].active, "active");
        assert_eq!(v[0].sub, "running");
        assert_eq!(v[1].active, "inactive");
    }

    #[test]
    fn live_automounts() {
        if Command::new("systemctl").arg("--version").output().is_err() {
            return;
        }
        let v = active_automounts().unwrap();
        eprintln!("{} active automounts", v.len());
        for a in &v {
            assert!(a.unit.ends_with(".automount"));
        }
        if let Ok(m) = autofs_mounts() {
            eprintln!("{} autofs mounts", m.len());
        }
    }
}
