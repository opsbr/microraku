//! `xtask usb-reset MAC`: resets the USB device of an ESP board's
//! USB-Serial-JTAG (USB `303a:1001`, serial number = the chip's MAC) with
//! Linux's `USBDEVFS_RESET`, as `usbreset` does (ADR 0018 D5): the
//! recovery for a wedged USJ that neither the protocol's `--reset` nor the
//! line reset `--hard-reset` reaches. `tools/run-hw` calls it, so the
//! runner needs no `usbutils`.
//!
//! The device is found in sysfs (`/sys/bus/usb/devices/*` with `idVendor`
//! `303a`, `idProduct` `1001` and that `serial`), and its node is
//! `/dev/bus/usb/BBB/DDD` from its `busnum` and `devnum`; the device
//! descriptor read from that node must still say `303a:1001` before the
//! reset (the numbers may have moved on during a re-enumeration). Opening
//! that node needs the udev rule for `303a:1001` in `docs/board.md`. `ioctl`
//! is declared by hand (std links libc; no new dependency), as in
//! `crates/tether/src/lines.rs`.

use std::fs;
use std::path::{Path, PathBuf};

/// Where Linux lists USB devices.
pub const SYS_BUS_USB_DEVICES: &str = "/sys/bus/usb/devices";
/// Where their nodes are (`BBB/DDD`).
pub const DEV_BUS_USB: &str = "/dev/bus/usb";

fn read_trim(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

/// The node of the ESP USB-Serial-JTAG whose serial is `mac` (any case),
/// from the device list `devices` (sysfs) and the node tree `dev_bus_usb`.
pub fn find_device(devices: &Path, dev_bus_usb: &Path, mac: &str) -> Result<PathBuf, String> {
    let entries = fs::read_dir(devices)
        .map_err(|e| format!("usb-reset: cannot list {}: {e}", devices.display()))?;
    let mut found = Vec::new();
    for e in entries.flatten() {
        let d = e.path();
        let id = (
            read_trim(&d.join("idVendor")),
            read_trim(&d.join("idProduct")),
        );
        if id != (Some("303a".into()), Some("1001".into())) {
            continue;
        }
        if !read_trim(&d.join("serial")).is_some_and(|s| s.eq_ignore_ascii_case(mac)) {
            continue;
        }
        let bus: u32 = read_trim(&d.join("busnum"))
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("usb-reset: {} has no busnum", d.display()))?;
        let dev: u32 = read_trim(&d.join("devnum"))
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("usb-reset: {} has no devnum", d.display()))?;
        found.push(
            dev_bus_usb
                .join(format!("{bus:03}"))
                .join(format!("{dev:03}")),
        );
    }
    found.sort();
    found.dedup();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(format!(
            "usb-reset: no ESP board with USB serial {mac} (USB 303a:1001) in {}; is it plugged in?",
            devices.display()
        )),
        _ => Err(format!(
            "usb-reset: several USB devices have serial {mac}: {found:?}"
        )),
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use std::os::raw::{c_int, c_ulong};
    /// `USBDEVFS_RESET` (`_IO('U', 20)`).
    pub const USBDEVFS_RESET: c_ulong = 0x5514;
    extern "C" {
        pub fn ioctl(fd: c_int, req: c_ulong, ...) -> c_int;
    }
}

/// Whether `d` starts with the USB device descriptor of an ESP
/// USB-Serial-JTAG: `bLength` 18, `bDescriptorType` 1 (device), `idVendor`
/// `303a` and `idProduct` `1001` (little-endian at offsets 8 and 10). A
/// usbfs node read from its start gives that descriptor first.
pub fn is_esp_usj_descriptor(d: &[u8]) -> bool {
    d.len() >= 18
        && d[0] == 18
        && d[1] == 1
        && u16::from_le_bytes([d[8], d[9]]) == 0x303a
        && u16::from_le_bytes([d[10], d[11]]) == 0x1001
}

/// `USBDEVFS_RESET` on the device node `node`, after checking that the
/// node is still an ESP USB-Serial-JTAG: sysfs named it a moment ago, and
/// during a re-enumeration (when `tools/run-hw` calls this) its bus and
/// device numbers may have passed to another device.
#[cfg(target_os = "linux")]
pub fn reset_node(node: &Path) -> Result<(), String> {
    use std::io::Read;
    use std::os::unix::io::AsRawFd;
    let mut f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(node)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                format!(
                    "usb-reset: cannot open {}: permission denied (add the udev rule for 303a:1001 in docs/board.md)",
                    node.display()
                )
            } else {
                format!("usb-reset: cannot open {}: {e}", node.display())
            }
        })?;
    let mut desc = [0u8; 18];
    f.read_exact(&mut desc)
        .map_err(|e| format!("usb-reset: cannot read {}'s descriptor: {e}", node.display()))?;
    if !is_esp_usj_descriptor(&desc) {
        return Err(format!(
            "usb-reset: {} is no longer an ESP USB-Serial-JTAG (USB {:02x}{:02x}:{:02x}{:02x}): not reset",
            node.display(),
            desc[9],
            desc[8],
            desc[11],
            desc[10]
        ));
    }
    // SAFETY: `ioctl` is libc's (std links it); USBDEVFS_RESET takes no
    // argument, and the descriptor is open for the call's duration.
    let r = unsafe { sys::ioctl(f.as_raw_fd(), sys::USBDEVFS_RESET, 0) };
    if r < 0 {
        return Err(format!(
            "usb-reset: USBDEVFS_RESET on {} failed: {}",
            node.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// Not Linux: no `USBDEVFS_RESET`.
#[cfg(not(target_os = "linux"))]
pub fn reset_node(_node: &Path) -> Result<(), String> {
    Err(String::from(
        "usb-reset: USBDEVFS_RESET is Linux's: unplug and replug the board",
    ))
}

/// `xtask usb-reset MAC`: finds the board and resets its USB device.
pub fn run(mac: &str) -> Result<String, String> {
    let node = find_device(Path::new(SYS_BUS_USB_DEVICES), Path::new(DEV_BUS_USB), mac)?;
    reset_node(&node)?;
    Ok(format!(
        "usb-reset: reset {} (USB serial {mac})",
        node.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usb(root: &Path, name: &str, vid: &str, pid: &str, serial: &str, bus: u32, dev: u32) {
        let d = root.join("devices").join(name);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("idVendor"), format!("{vid}\n")).unwrap();
        fs::write(d.join("idProduct"), format!("{pid}\n")).unwrap();
        fs::write(d.join("serial"), format!("{serial}\n")).unwrap();
        fs::write(d.join("busnum"), format!("{bus}\n")).unwrap();
        fs::write(d.join("devnum"), format!("{dev}\n")).unwrap();
    }

    #[test]
    fn finds_the_board_by_mac_and_reports_a_failed_reset() {
        let root = std::env::temp_dir().join(format!("xtask-usbreset-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        usb(&root, "1-1", "303a", "1001", "F4:12:FA:00:00:01", 1, 5);
        usb(&root, "1-2", "303a", "1001", "F4:12:FA:00:00:02", 1, 17);
        usb(&root, "1-3", "2e8a", "000f", "F4:12:FA:00:00:03", 2, 3);
        let devices = root.join("devices");
        let nodes = root.join("bus");
        let n = find_device(&devices, &nodes, "f4:12:fa:00:00:02").unwrap();
        assert_eq!(n, nodes.join("001/017"));
        // Another vendor's device with that serial is not an ESP board.
        let e = find_device(&devices, &nodes, "F4:12:FA:00:00:03").unwrap_err();
        assert!(
            e.contains("no ESP board with USB serial F4:12:FA:00:00:03"),
            "{e}"
        );
        let e = find_device(&root.join("none"), &nodes, "x").unwrap_err();
        assert!(e.contains("cannot list"), "{e}");
        // The node missing: the open fails with a sentence; an empty file:
        // no descriptor to read; another device's descriptor: refused; an
        // ESP descriptor in a plain file: the ioctl fails (not a USB
        // device), never a panic.
        assert!(reset_node(&n).unwrap_err().contains("cannot open"));
        fs::create_dir_all(n.parent().unwrap()).unwrap();
        fs::write(&n, "").unwrap();
        let e = reset_node(&n).unwrap_err();
        if cfg!(target_os = "linux") {
            assert!(e.contains("cannot read"), "{e}");
            fs::write(&n, descriptor(0x2e8a, 0x000f)).unwrap();
            let e = reset_node(&n).unwrap_err();
            assert!(
                e.contains("is no longer an ESP USB-Serial-JTAG (USB 2e8a:000f)"),
                "{e}"
            );
            fs::write(&n, descriptor(0x303a, 0x1001)).unwrap();
            let e = reset_node(&n).unwrap_err();
            assert!(e.contains("USBDEVFS_RESET on"), "{e}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// A device descriptor with `vid:pid`.
    fn descriptor(vid: u16, pid: u16) -> Vec<u8> {
        let mut d = vec![18, 1, 0x00, 0x02, 0xEF, 0x02, 0x01, 64];
        d.extend(vid.to_le_bytes());
        d.extend(pid.to_le_bytes());
        d.extend([0x01, 0x01, 1, 2, 3, 1]);
        d
    }

    #[test]
    fn the_descriptor_check() {
        assert!(is_esp_usj_descriptor(&descriptor(0x303a, 0x1001)));
        assert!(!is_esp_usj_descriptor(&descriptor(0x303a, 0x1002)));
        assert!(!is_esp_usj_descriptor(&descriptor(0x2e8a, 0x1001)));
        assert!(!is_esp_usj_descriptor(&descriptor(0x303a, 0x1001)[..17]));
        let mut bad = descriptor(0x303a, 0x1001);
        bad[1] = 2;
        assert!(!is_esp_usj_descriptor(&bad));
    }
}
