//! What the radio found, as plain data. Nothing here needs a radio.

use btleplug::api::CharPropFlags;
use uuid::Uuid;

/// What a scan knows about one device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    /// The id that the system gives the device. On macOS it is a UUID that
    /// macOS makes up, not the hardware address.
    pub id: String,
    /// The name that the device gives, if it gives one.
    pub name: Option<String>,
    /// The signal strength in dBm, if the system knows it.
    pub rssi: Option<i16>,
    /// The service UUIDs that the device advertises.
    pub services: Vec<Uuid>,
}

/// One service of a connected device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServiceInfo {
    /// The UUID of the service.
    pub uuid: Uuid,
    /// True for a primary service.
    pub primary: bool,
}

/// One characteristic of a connected device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CharacteristicInfo {
    /// The UUID of the service that holds it.
    pub service: Uuid,
    /// The UUID of the characteristic.
    pub characteristic: Uuid,
    /// What the device says that it can do.
    pub properties: CharPropFlags,
}
