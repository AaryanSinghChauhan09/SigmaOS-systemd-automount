// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]

use systemd_automount::{fstab_automounts, parse_automount_unit};

#[test]
fn parse_automount_unit_and_fstab_entries() {
    // Arrange
    let unit = parse_automount_unit(
        "mnt-data.automount",
        "[Automount]\nWhere=/mnt/data\nTimeoutIdleSec=60\n",
    );
    let fstab = "/dev/sdb1 /mnt/data ext4 defaults,x-systemd.automount 0 2\n";

    // Act
    let entries = fstab_automounts(fstab);

    // Assert
    assert_eq!(unit.where_.as_deref(), Some("/mnt/data"));
    assert_eq!(entries.len(), 1);
}
