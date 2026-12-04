//! USB identities of serial devices, read from Linux's sysfs (ADR 0018 D5).
//!
//! An ESP board's console is its chip's USB-Serial-JTAG: USB `303a:1001`
//! whatever firmware runs, with the chip's MAC as its serial number, so it
//! is found by that ID (and confirmed with `HELLO`), never by USB strings
//! as a Pico's is. Every function takes the sysfs directory it reads
//! (`/sys/class/tty` on a real system), so tests can use a fake one.

use std::fs;
use std::path::{Path, PathBuf};

/// The USB ID of every ESP chip's USB-Serial-JTAG (fixed in hardware).
pub const ESP_USJ: (u16, u16) = (0x303a, 0x1001);

/// Where Linux lists ttys (`/sys/class/tty/<name>/device`).
pub const SYS_CLASS_TTY: &str = "/sys/class/tty";

/// A USB device's identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbId {
    /// `idVendor`.
    pub vid: u16,
    /// `idProduct`.
    pub pid: u16,
    /// `serial` ("" when the device has none).
    pub serial: String,
}

impl UsbId {
    /// True for an ESP chip's USB-Serial-JTAG.
    pub fn is_esp_usj(&self) -> bool {
        (self.vid, self.pid) == ESP_USJ
    }
}

fn read_hex(p: &Path) -> Option<u16> {
    u16::from_str_radix(fs::read_to_string(p).ok()?.trim(), 16).ok()
}

/// The USB device a sysfs device directory belongs to: the directory
/// itself or the nearest parent with `idVendor` (a tty's `device` link
/// names the USB interface, whose parent is the device).
fn usb_device_of(dir: &Path) -> Option<UsbId> {
    let mut d = fs::canonicalize(dir).ok()?;
    for _ in 0..4 {
        if let (Some(vid), Some(pid)) = (
            read_hex(&d.join("idVendor")),
            read_hex(&d.join("idProduct")),
        ) {
            let serial = fs::read_to_string(d.join("serial"))
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            return Some(UsbId { vid, pid, serial });
        }
        d = d.parent()?.to_path_buf();
    }
    None
}

/// The USB identity of the tty `tty` (a device node or a link to one,
/// such as a `/dev/serial/by-id` name), from `sys_class_tty`; `None` when
/// it is not a USB tty (or not a tty at all).
pub fn usb_id_of_tty(sys_class_tty: &Path, tty: &Path) -> Option<UsbId> {
    let real = fs::canonicalize(tty).ok()?;
    let name = real.file_name()?;
    usb_device_of(&sys_class_tty.join(name).join("device"))
}

/// The ttys of ESP USB-Serial-JTAG consoles: (`dev`/NAME, the MAC), sorted.
pub fn esp_ttys(sys_class_tty: &Path, dev: &Path) -> Vec<(PathBuf, String)> {
    let Ok(entries) = fs::read_dir(sys_class_tty) else {
        return Vec::new();
    };
    let mut out: Vec<(PathBuf, String)> = entries
        .flatten()
        .filter_map(|e| {
            let id = usb_device_of(&e.path().join("device"))?;
            id.is_esp_usj()
                .then(|| (dev.join(e.file_name()), id.serial))
        })
        .collect();
    out.sort();
    out
}

#[cfg(test)]
pub(crate) mod fake {
    //! A fake sysfs: `class/tty/<name>/device` links to USB interfaces
    //! under `devices/`, whose parents carry the USB IDs, as on Linux.
    use std::path::{Path, PathBuf};

    pub struct FakeSys {
        pub root: PathBuf,
    }

    impl FakeSys {
        pub fn new(tag: &str) -> FakeSys {
            let root =
                std::env::temp_dir().join(format!("tether-sys-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("class/tty")).unwrap();
            std::fs::create_dir_all(root.join("dev")).unwrap();
            FakeSys { root }
        }

        pub fn class_tty(&self) -> PathBuf {
            self.root.join("class/tty")
        }

        pub fn dev(&self) -> PathBuf {
            self.root.join("dev")
        }

        /// A USB tty `name` of device `vid:pid` with `serial`; creates its
        /// device node (a plain file) under `dev/` and returns it.
        pub fn usb_tty(&self, name: &str, vid: u16, pid: u16, serial: &str) -> PathBuf {
            let usb = self.root.join(format!("devices/usb1/1-{name}"));
            let intf = usb.join(format!("1-{name}:1.0"));
            std::fs::create_dir_all(intf.join("tty").join(name)).unwrap();
            std::fs::write(usb.join("idVendor"), format!("{vid:04x}\n")).unwrap();
            std::fs::write(usb.join("idProduct"), format!("{pid:04x}\n")).unwrap();
            std::fs::write(usb.join("serial"), format!("{serial}\n")).unwrap();
            let class = self.class_tty().join(name);
            std::fs::create_dir_all(&class).unwrap();
            std::os::unix::fs::symlink(&intf, class.join("device")).unwrap();
            let node = self.dev().join(name);
            std::fs::write(&node, "").unwrap();
            node
        }

        /// A tty that is not on USB (a built-in UART: its `device` is a
        /// platform device).
        pub fn plain_tty(&self, name: &str) -> PathBuf {
            let p = self
                .root
                .join(format!("devices/platform/serial8250/{name}"));
            std::fs::create_dir_all(&p).unwrap();
            let class = self.class_tty().join(name);
            std::fs::create_dir_all(&class).unwrap();
            std::os::unix::fs::symlink(&p, class.join("device")).unwrap();
            let node = self.dev().join(name);
            std::fs::write(&node, "").unwrap();
            node
        }

        /// A by-id style link to `node`.
        pub fn link(&self, name: &str, node: &Path) -> PathBuf {
            let dir = self.root.join("by-id");
            std::fs::create_dir_all(&dir).unwrap();
            let l = dir.join(name);
            std::os::unix::fs::symlink(node, &l).unwrap();
            l
        }
    }

    impl Drop for FakeSys {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeSys;
    use super::*;

    #[test]
    fn finds_usb_ids_through_links() {
        let s = FakeSys::new("ids");
        let esp = s.usb_tty("ttyACM0", 0x303a, 0x1001, "F4:12:FA:01:02:03");
        let pico = s.usb_tty("ttyACM1", 0x1209, 0x0001, "E66");
        let uart = s.plain_tty("ttyS0");
        let id = usb_id_of_tty(&s.class_tty(), &esp).unwrap();
        assert!(id.is_esp_usj());
        assert_eq!(id.serial, "F4:12:FA:01:02:03");
        // Through a by-id link, as `--board /dev/serial/by-id/...` gives it.
        let by_id = s.link(
            "usb-Espressif_USB_JTAG_serial_debug_unit_F4:12:FA:01:02:03-if00",
            &esp,
        );
        assert_eq!(usb_id_of_tty(&s.class_tty(), &by_id), Some(id));
        let p = usb_id_of_tty(&s.class_tty(), &pico).unwrap();
        assert_eq!((p.vid, p.pid, p.serial.as_str()), (0x1209, 1, "E66"));
        assert!(!p.is_esp_usj());
        assert_eq!(usb_id_of_tty(&s.class_tty(), &uart), None);
        assert_eq!(
            usb_id_of_tty(&s.class_tty(), Path::new("/no/such/tty")),
            None
        );
        assert_eq!(
            esp_ttys(&s.class_tty(), &s.dev()),
            vec![(s.dev().join("ttyACM0"), String::from("F4:12:FA:01:02:03"))]
        );
    }

    #[test]
    fn no_sysfs_means_no_esp_ttys() {
        assert!(esp_ttys(Path::new("/no/such/sys"), Path::new("/dev")).is_empty());
    }
}
