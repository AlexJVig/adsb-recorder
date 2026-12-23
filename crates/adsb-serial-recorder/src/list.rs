//! The serial ports that the system knows.

use std::io;

use serialport::{SerialPortInfo, SerialPortType};

/// The serial ports that the system knows, one line of text for each: the path,
/// then what is known about the port. The lines are in the order of the paths.
///
/// No port is opened.
pub fn list_ports() -> io::Result<Vec<String>> {
    // `serialport` panics on Linux when this folder is not there.
    #[cfg(target_os = "linux")]
    if !std::path::Path::new("/sys/class/tty").is_dir() {
        return Err(io::Error::other(
            "cannot list the serial ports: /sys/class/tty is not there",
        ));
    }
    let mut ports = serialport::available_ports()
        .map_err(|error| io::Error::other(format!("cannot list the serial ports: {error}")))?;
    ports.sort_by(|a, b| a.port_name.cmp(&b.port_name));
    Ok(ports.iter().map(line).collect())
}

fn line(port: &SerialPortInfo) -> String {
    let about = match &port.port_type {
        SerialPortType::UsbPort(usb) => {
            let mut about = format!("USB {:04x}:{:04x}", usb.vid, usb.pid);
            for (name, value) in [
                ("maker", &usb.manufacturer),
                ("product", &usb.product),
                ("serial number", &usb.serial_number),
            ] {
                if let Some(value) = value {
                    about += &format!(", {name} {value}");
                }
            }
            about
        }
        SerialPortType::BluetoothPort => "Bluetooth".to_owned(),
        // On macOS `serialport` says PCI for all that it cannot tell, also for
        // the Bluetooth ports of a new macOS. Only say what is sure.
        SerialPortType::PciPort if !cfg!(target_os = "macos") => "PCI".to_owned(),
        SerialPortType::PciPort | SerialPortType::Unknown => "kind not known".to_owned(),
    };
    // The names come from the devices: a control character in one must not
    // reach the terminal, and must not break the line.
    format!("{}  {about}", port.port_name)
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use serialport::UsbPortInfo;

    use super::*;

    fn port(port_type: SerialPortType) -> SerialPortInfo {
        SerialPortInfo {
            port_name: "/dev/a".to_owned(),
            port_type,
        }
    }

    #[test]
    fn a_usb_port_with_all_that_can_be_known() {
        let usb = UsbPortInfo {
            vid: 0x0403,
            pid: 0x6001,
            serial_number: Some("A1".to_owned()),
            manufacturer: Some("FTDI".to_owned()),
            product: Some("FT232R".to_owned()),
        };
        assert_eq!(
            line(&port(SerialPortType::UsbPort(usb))),
            "/dev/a  USB 0403:6001, maker FTDI, product FT232R, serial number A1"
        );
    }

    #[test]
    fn a_name_from_a_device_stays_on_its_line() {
        let usb = UsbPortInfo {
            vid: 1,
            pid: 2,
            serial_number: None,
            manufacturer: None,
            product: Some("a\n\x1b[2Jb".to_owned()),
        };
        assert_eq!(
            line(&port(SerialPortType::UsbPort(usb))),
            "/dev/a  USB 0001:0002, product a??[2Jb"
        );
    }

    #[test]
    fn the_other_kinds() {
        assert_eq!(
            line(&port(SerialPortType::BluetoothPort)),
            "/dev/a  Bluetooth"
        );
        assert_eq!(
            line(&port(SerialPortType::Unknown)),
            "/dev/a  kind not known"
        );
        let pci = if cfg!(target_os = "macos") {
            "/dev/a  kind not known"
        } else {
            "/dev/a  PCI"
        };
        assert_eq!(line(&port(SerialPortType::PciPort)), pci);
    }
}
