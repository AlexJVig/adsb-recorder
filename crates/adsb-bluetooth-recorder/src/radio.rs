//! The only part that talks to the radio.
//!
//! **It has never run against one.** It follows the source and the examples of
//! `btleplug` 0.13. What can be decided without a radio is in the other
//! modules, which have tests.
//!
//! Everything here must run inside a tokio runtime with its timer on, and
//! `btleplug` starts tasks of its own on that runtime. So one runtime must
//! live, and keep running, for as long as a [`Radio`] or a [`Link`] does.
//!
//! No call of the library is waited for without a limit: on macOS a connection
//! attempt never gives up by itself.

use std::pin::{Pin, pin};
use std::time::{Duration, Instant};

use adsb_recorder_core::record::Level;
use adsb_recorder_core::session::{Sink, StopFlag};
use btleplug::api::{
    Central as _, CentralState, Characteristic, Manager as _, Peripheral as _, ScanFilter,
    ValueNotification,
};
use btleplug::platform::{Adapter, Manager, Peripheral, PeripheralId};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use tokio_stream::{Stream, StreamExt};
use uuid::Uuid;

use crate::choose::{DeviceChoice, choose_characteristics, choose_device};
use crate::found::{CharacteristicInfo, Device, ServiceInfo};
use crate::record::put_notification;
use crate::text::{
    error_text, label, no_adapter_text, not_found_text, not_ready_text, several_text,
    sort_by_signal, switched_off_text,
};

/// How often the stop flag is looked at.
const TICK: Duration = Duration::from_millis(100);
/// For a call that needs no answer from the device.
const CALL: Duration = Duration::from_secs(5);
/// To open the adapter. A person may have a permission prompt to answer.
const OPEN: Duration = Duration::from_secs(60);
/// For the adapter to say that it is on.
const READY: Duration = Duration::from_secs(10);
/// Between two looks at what a scan has found.
const LOOK: Duration = Duration::from_millis(200);
/// After a name has matched, more devices of the same name get this long to
/// show up.
const SETTLE: Duration = Duration::from_secs(3);
/// To connect.
const CONNECT: Duration = Duration::from_secs(10);
/// To list the services and characteristics.
const DISCOVER: Duration = Duration::from_secs(20);
/// To subscribe. The system may first ask a person to pair.
const SUBSCRIBE: Duration = Duration::from_secs(30);
/// Between two questions if the device is still connected.
const CHECK: Duration = Duration::from_secs(1);
/// Between two tries to connect again.
const RETRY: Duration = Duration::from_secs(3);
/// How long one such try scans for the device.
const SEEK: Duration = Duration::from_secs(3);
/// To stop a scan or to disconnect, which is done on the way out.
const CLOSE: Duration = Duration::from_secs(1);

/// Why a call of the library gave no result.
#[derive(Debug)]
enum Trouble {
    Stopped,
    TimedOut(Duration),
    Failed(btleplug::Error),
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Trouble::Stopped => f.write_str("stopped"),
            Trouble::TimedOut(limit) => write!(f, "no answer in {} s", limit.as_secs()),
            Trouble::Failed(error) => f.write_str(&error_text(error)),
        }
    }
}

/// Waits for a call of the library, but no longer than `limit`, and gives it up
/// when `stop` is set.
async fn within<T>(
    limit: Duration,
    stop: &StopFlag,
    call: impl Future<Output = btleplug::Result<T>>,
) -> Result<T, Trouble> {
    let mut call = pin!(call);
    let started = Instant::now();
    loop {
        if stop.is_stopped() {
            return Err(Trouble::Stopped);
        }
        if let Ok(result) = timeout(TICK, call.as_mut()).await {
            return result.map_err(Trouble::Failed);
        }
        if started.elapsed() >= limit {
            return Err(Trouble::TimedOut(limit));
        }
    }
}

/// Sleeps for `time`. Gives false, early, when `stop` is set.
async fn pause(time: Duration, stop: &StopFlag) -> bool {
    let started = Instant::now();
    while !stop.is_stopped() {
        let left = time.saturating_sub(started.elapsed());
        if left.is_zero() {
            return true;
        }
        sleep(left.min(TICK)).await;
    }
    false
}

/// The Bluetooth adapter of this computer.
#[derive(Debug)]
pub struct Radio {
    adapter: Adapter,
}

/// A connected device, with the characteristics to subscribe to.
#[derive(Debug)]
pub struct Link {
    adapter: Adapter,
    id: PeripheralId,
    device: Device,
    wanted: Vec<Uuid>,
    attached: Attached,
}

/// What one connection to the device holds. It is made anew after each drop.
#[derive(Debug)]
struct Attached {
    peripheral: Peripheral,
    services: Vec<ServiceInfo>,
    listed: Vec<CharacteristicInfo>,
    /// The chosen characteristics, as the library wants them.
    handles: Vec<Characteristic>,
    chosen: Vec<CharacteristicInfo>,
}

/// The subscriptions of one connection.
struct Listening {
    /// The task that records what arrives. It holds a [`Sink`].
    reader: JoinHandle<()>,
    /// The number of subscriptions made.
    made: usize,
    /// The label and the reason of each subscription that failed.
    failed: Vec<(String, String)>,
}

impl Listening {
    /// The reason to give when not one subscription was made.
    fn nothing_subscribed(&self) -> String {
        let first = self
            .failed
            .first()
            .map_or_else(String::new, |(source, why)| format!(": {source}: {why}"));
        format!("could not subscribe to any characteristic{first}")
    }

    /// Shows each subscription that failed.
    fn alert_failures(&self, sink: &Sink) {
        for (source, why) in &self.failed {
            sink.alert(Some(source), format!("could not subscribe: {why}"));
        }
    }
}

impl Radio {
    /// Takes the first Bluetooth adapter, and makes sure that it is on.
    ///
    /// On macOS this is the first use of Bluetooth, so the system can show a
    /// permission prompt here.
    pub async fn open() -> Result<Radio, String> {
        let never = StopFlag::new();
        let refused = |trouble| match trouble {
            Trouble::Failed(error) => error_text(&error),
            Trouble::Stopped | Trouble::TimedOut(_) => not_ready_text(),
        };
        let manager = within(OPEN, &never, Manager::new())
            .await
            .map_err(refused)?;
        let adapters = within(OPEN, &never, manager.adapters())
            .await
            .map_err(refused)?;
        let Some(adapter) = adapters.into_iter().next() else {
            return Err(no_adapter_text());
        };
        // A scan on an adapter that is not on finds nothing and says nothing.
        let started = Instant::now();
        loop {
            let state = within(CALL, &never, adapter.adapter_state())
                .await
                .map_err(refused)?;
            match state {
                CentralState::PoweredOn => return Ok(Radio { adapter }),
                CentralState::PoweredOff => return Err(switched_off_text()),
                CentralState::Unknown if started.elapsed() >= READY => return Err(not_ready_text()),
                CentralState::Unknown => sleep(TICK).await,
            }
        }
    }

    /// Scans for `time` and gives the devices, the strongest signal first.
    pub async fn scan(&self, time: Duration) -> Result<Vec<Device>, String> {
        self.start_scan().await?;
        sleep(time).await;
        let seen = self.seen().await;
        self.stop_scan().await;
        let mut devices: Vec<Device> = seen?.into_iter().map(|(_, device)| device).collect();
        sort_by_signal(&mut devices);
        Ok(devices)
    }

    /// Finds the device that `wanted` names, in at most `seconds`, connects to
    /// it, and chooses what to subscribe to: all that can notify, or only the
    /// `characteristics`.
    pub async fn connect(
        self,
        wanted: &str,
        seconds: u64,
        characteristics: &[Uuid],
    ) -> Result<Link, String> {
        let (id, device) = self.find(wanted, seconds).await?;
        let never = StopFlag::new();
        let peripheral = within(CALL, &never, self.adapter.peripheral(&id))
            .await
            .map_err(|trouble| format!("the device is gone again: {trouble}"))?;
        let attached = attach(peripheral, characteristics, &never).await?;
        Ok(Link {
            adapter: self.adapter,
            id,
            device,
            wanted: characteristics.to_vec(),
            attached,
        })
    }

    /// Scans until one device matches `wanted`, or the time is over.
    async fn find(&self, wanted: &str, seconds: u64) -> Result<(PeripheralId, Device), String> {
        fn pairs(seen: &[(PeripheralId, Device)]) -> Vec<(&str, Option<&str>)> {
            seen.iter()
                .map(|(_, device)| (device.id.as_str(), device.name.as_deref()))
                .collect()
        }

        self.start_scan().await?;
        let limit = Duration::from_secs(seconds);
        let started = Instant::now();
        let mut first_match = None;
        let mut seen = loop {
            sleep(LOOK.min(limit.saturating_sub(started.elapsed()))).await;
            let seen = self.seen().await?;
            // An id names one device only, so there is nothing to wait for.
            if seen.iter().any(|(_, device)| device.id == wanted) {
                break seen;
            }
            if choose_device(&pairs(&seen), wanted) != DeviceChoice::NoMatch
                && first_match.get_or_insert_with(Instant::now).elapsed() >= SETTLE
            {
                break seen;
            }
            if started.elapsed() >= limit {
                break seen;
            }
        };
        self.stop_scan().await;
        match choose_device(&pairs(&seen), wanted) {
            DeviceChoice::NoMatch => Err(not_found_text(wanted, seconds, seen.len())),
            DeviceChoice::One(place) => Ok(seen.swap_remove(place)),
            DeviceChoice::Several(places) => {
                let matches: Vec<&Device> = places.iter().map(|&place| &seen[place].1).collect();
                Err(several_text(wanted, &matches))
            }
        }
    }

    async fn start_scan(&self) -> Result<(), String> {
        let call = self.adapter.start_scan(ScanFilter::default());
        within(CALL, &StopFlag::new(), call)
            .await
            .map_err(|trouble| format!("could not scan: {trouble}"))
    }

    async fn stop_scan(&self) {
        // A scan that does not stop ends with the process.
        let _ = timeout(CLOSE, self.adapter.stop_scan()).await;
    }

    /// What the scan has found so far.
    async fn seen(&self) -> Result<Vec<(PeripheralId, Device)>, String> {
        let never = StopFlag::new();
        let peripherals = within(CALL, &never, self.adapter.peripherals())
            .await
            .map_err(|trouble| format!("could not list the devices: {trouble}"))?;
        let mut seen = Vec::with_capacity(peripherals.len());
        for peripheral in peripherals {
            // A device can vanish between the list and this question.
            let Ok(Some(properties)) = within(CALL, &never, peripheral.properties()).await else {
                continue;
            };
            let id = peripheral.id();
            let device = Device {
                id: id.to_string(),
                name: properties
                    .local_name
                    .or(properties.advertisement_name)
                    .filter(|name| !name.is_empty()),
                rssi: properties.rssi,
                services: properties.services,
            };
            seen.push((id, device));
        }
        Ok(seen)
    }
}

impl Link {
    /// The device, as the scan saw it.
    pub fn device(&self) -> &Device {
        &self.device
    }

    /// The services of the device.
    pub fn services(&self) -> &[ServiceInfo] {
        &self.attached.services
    }

    /// Every characteristic of the device.
    pub fn listed(&self) -> &[CharacteristicInfo] {
        &self.attached.listed
    }

    /// The characteristics that [`Link::record`] subscribes to.
    pub fn chosen(&self) -> &[CharacteristicInfo] {
        &self.attached.chosen
    }

    /// Disconnects, without a recording.
    pub async fn close(self) {
        close(&self.attached.peripheral).await;
    }

    /// Subscribes, and records each notification until `stop` is set. When the
    /// connection drops, it connects again, as often as it takes.
    ///
    /// Fails only when the device is connected and the first subscriptions give
    /// nothing at all. It drops the `sink` before it disconnects, so that the
    /// file can be finished at once.
    pub async fn record(self, sink: Sink, stop: StopFlag) -> Result<(), String> {
        let Link {
            adapter,
            id,
            wanted,
            mut attached,
            ..
        } = self;
        let mut reader = match first_listen(&attached, &sink, &stop).await {
            Ok(reader) => reader,
            Err(why) => {
                sink.note(Level::Warn, None, why.clone());
                drop(sink);
                close(&attached.peripheral).await;
                return Err(why);
            }
        };
        while let Some(lost) = watch(&attached.peripheral, &reader, &stop).await {
            end(reader).await;
            sink.alert(
                None,
                format!(
                    "connection lost ({lost}): trying again every {} s",
                    RETRY.as_secs()
                ),
            );
            // The device may still be connected, and then no scan would see it.
            close(&attached.peripheral).await;
            match reconnect(&adapter, &id, &wanted, &sink, &stop).await {
                Some((again, listening)) => {
                    attached = again;
                    reader = listening.reader;
                }
                None => return Ok(()),
            }
        }
        end(reader).await;
        drop(sink);
        close(&attached.peripheral).await;
        Ok(())
    }
}

/// Connects and looks at what the device has. On failure it leaves no half-made
/// connection behind.
async fn attach(
    peripheral: Peripheral,
    wanted: &[Uuid],
    stop: &StopFlag,
) -> Result<Attached, String> {
    let attached = examine(&peripheral, wanted, stop).await;
    if attached.is_err() {
        close(&peripheral).await;
    }
    attached
}

async fn examine(
    peripheral: &Peripheral,
    wanted: &[Uuid],
    stop: &StopFlag,
) -> Result<Attached, String> {
    within(CONNECT, stop, peripheral.connect())
        .await
        .map_err(|trouble| format!("could not connect: {trouble}"))?;
    within(DISCOVER, stop, peripheral.discover_services())
        .await
        .map_err(|trouble| format!("could not list the services: {trouble}"))?;
    let found = peripheral.services();
    let services = found
        .iter()
        .map(|service| ServiceInfo {
            uuid: service.uuid,
            primary: service.primary,
        })
        .collect();
    // Service by service, so that the file lists them together.
    let characteristics: Vec<Characteristic> = found
        .into_iter()
        .flat_map(|service| service.characteristics)
        .collect();
    let info = |c: &Characteristic| CharacteristicInfo {
        service: c.service_uuid,
        characteristic: c.uuid,
        properties: c.properties,
    };
    let listed: Vec<CharacteristicInfo> = characteristics.iter().map(info).collect();
    let chosen = choose_characteristics(&listed, wanted).map_err(|error| error.to_string())?;
    let handles = characteristics
        .into_iter()
        .filter(|c| chosen.contains(&info(c)))
        .collect();
    Ok(Attached {
        peripheral: peripheral.clone(),
        services,
        listed,
        handles,
        chosen,
    })
}

/// Starts to record the notifications, and only then subscribes, so that the
/// first ones are not lost and get their time when they arrive.
async fn listen(attached: &Attached, sink: &Sink, stop: &StopFlag) -> Result<Listening, String> {
    let peripheral = &attached.peripheral;
    // Asks nothing of the device, so it is not given up at a stop: a stop must
    // not look like a failure.
    let stream = within(CALL, &StopFlag::new(), peripheral.notifications())
        .await
        .map_err(|trouble| format!("could not listen for notifications: {trouble}"))?;
    let reader = tokio::spawn(read(stream, peripheral.id().to_string(), sink.clone()));
    let mut made = 0;
    let mut failed = Vec::new();
    for handle in &attached.handles {
        match within(SUBSCRIBE, stop, peripheral.subscribe(handle)).await {
            Ok(()) => made += 1,
            Err(Trouble::Stopped) => break,
            Err(trouble) => failed.push((
                label(&handle.service_uuid, &handle.uuid),
                trouble.to_string(),
            )),
        }
    }
    Ok(Listening {
        reader,
        made,
        failed,
    })
}

/// [`listen`] for the first time. Gives the task that records, and fails when
/// a device that is connected gave not one subscription.
async fn first_listen(
    attached: &Attached,
    sink: &Sink,
    stop: &StopFlag,
) -> Result<JoinHandle<()>, String> {
    let listening = listen(attached, sink, stop).await?;
    listening.alert_failures(sink);
    // After a stop, not all were tried. And when the connection has dropped,
    // that is the reason: then this is a drop like any later one.
    if listening.made == 0
        && !stop.is_stopped()
        && matches!(
            within(CALL, stop, attached.peripheral.is_connected()).await,
            Ok(true)
        )
    {
        let why = listening.nothing_subscribed();
        end(listening.reader).await;
        return Err(why);
    }
    Ok(listening.reader)
}

/// Records each notification as soon as it arrives.
async fn read(
    mut stream: Pin<Box<dyn Stream<Item = ValueNotification> + Send>>,
    peer: String,
    sink: Sink,
) {
    while let Some(notification) = stream.next().await {
        put_notification(&sink, &peer, notification);
    }
}

/// Ends the task of [`read`], and waits until it has given up its sink.
async fn end(reader: JoinHandle<()>) {
    reader.abort();
    let _ = reader.await;
}

/// Waits while the connection holds. Gives `None` when `stop` is set, else why
/// the connection is lost.
///
/// The library's stream of notifications does not end when a device goes, so
/// the device is asked about.
async fn watch(
    peripheral: &Peripheral,
    reader: &JoinHandle<()>,
    stop: &StopFlag,
) -> Option<String> {
    let mut checked = Instant::now();
    while pause(TICK, stop).await {
        if reader.is_finished() {
            return Some("the notifications ended".to_owned());
        }
        if checked.elapsed() >= CHECK {
            match within(CALL, stop, peripheral.is_connected()).await {
                Ok(true) => checked = Instant::now(),
                Ok(false) => return Some("the device is not connected".to_owned()),
                Err(Trouble::Stopped) => return None,
                Err(trouble) => return Some(trouble.to_string()),
            }
        }
    }
    None
}

/// Tries each few seconds to connect and subscribe again. Gives `None` when
/// `stop` is set first.
async fn reconnect(
    adapter: &Adapter,
    id: &PeripheralId,
    wanted: &[Uuid],
    sink: &Sink,
    stop: &StopFlag,
) -> Option<(Attached, Listening)> {
    let lost = Instant::now();
    let mut told = String::new();
    while pause(RETRY, stop).await {
        match try_again(adapter, id, wanted, sink, stop).await {
            Ok((attached, listening)) => {
                sink.note(
                    Level::Info,
                    None,
                    format!(
                        "connected again after {} s, subscribed to {} of {} characteristics",
                        lost.elapsed().as_secs(),
                        listening.made,
                        attached.handles.len()
                    ),
                );
                listening.alert_failures(sink);
                return Some((attached, listening));
            }
            // A reason is written when it changes, not each few seconds.
            Err(why) if why != told && !stop.is_stopped() => {
                sink.note(Level::Warn, None, format!("not connected yet: {why}"));
                told = why;
            }
            Err(_) => {}
        }
    }
    None
}

async fn try_again(
    adapter: &Adapter,
    id: &PeripheralId,
    wanted: &[Uuid],
    sink: &Sink,
    stop: &StopFlag,
) -> Result<(Attached, Listening), String> {
    let peripheral = seek(adapter, id, stop).await?;
    let attached = attach(peripheral, wanted, stop).await?;
    match listen(&attached, sink, stop).await {
        Ok(listening) if listening.made > 0 => Ok((attached, listening)),
        Ok(listening) => {
            let why = listening.nothing_subscribed();
            end(listening.reader).await;
            close(&attached.peripheral).await;
            Err(why)
        }
        Err(why) => {
            close(&attached.peripheral).await;
            Err(why)
        }
    }
}

/// Scans for the device with this id. The library forgets a device that has
/// disconnected, so only a scan can bring it back.
async fn seek(adapter: &Adapter, id: &PeripheralId, stop: &StopFlag) -> Result<Peripheral, String> {
    if let Ok(CentralState::PoweredOff) = within(CALL, stop, adapter.adapter_state()).await {
        return Err(switched_off_text());
    }
    // The library is made to forget what it saw before. Then only a device that
    // this scan sees can be connected, with nothing left over from an attempt
    // that was given up. On Linux this does nothing.
    within(CALL, stop, adapter.clear_peripherals())
        .await
        .map_err(|trouble| format!("could not scan again: {trouble}"))?;
    within(CALL, stop, adapter.start_scan(ScanFilter::default()))
        .await
        .map_err(|trouble| format!("could not scan: {trouble}"))?;
    let started = Instant::now();
    let mut found = Err("the device is not in range".to_owned());
    while pause(LOOK, stop).await {
        if let Ok(peripheral) = within(CALL, stop, adapter.peripheral(id)).await {
            found = Ok(peripheral);
            break;
        }
        if started.elapsed() >= SEEK {
            break;
        }
    }
    // Not given up when `stop` is set: the scan must end.
    let _ = timeout(CLOSE, adapter.stop_scan()).await;
    found
}

/// Disconnects, as well as can be done in a short time.
async fn close(peripheral: &Peripheral) {
    let _ = timeout(CLOSE, peripheral.disconnect()).await;
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};

    use adsb_recorder_core::record::{Payload, Record};
    use btleplug::api::bleuuid::uuid_from_u16;
    use tokio::runtime::{Builder, Runtime};

    use super::*;
    use crate::args::RecordArgs;
    use crate::record::session_config;
    use crate::record::tests::recorded;

    // Nothing here touches a radio: only the waiting, and the path from a
    // stream of made-up notifications into a file.

    fn runtime() -> Runtime {
        Builder::new_current_thread().enable_all().build().unwrap()
    }

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn a_call_that_answers() {
        runtime().block_on(async {
            let stop = StopFlag::new();
            let got = within(LONG, &stop, ready(Ok(7))).await;
            assert_eq!(got.unwrap(), 7);
            let got = within(
                LONG,
                &stop,
                ready(Err::<(), _>(btleplug::Error::NotConnected)),
            )
            .await;
            assert_eq!(got.unwrap_err().to_string(), "Not connected");
        });
    }

    #[test]
    fn a_call_that_answers_after_a_while() {
        runtime().block_on(async {
            let late = async {
                sleep(TICK * 2 + TICK / 2).await;
                Ok(1)
            };
            assert_eq!(within(LONG, &StopFlag::new(), late).await.unwrap(), 1);
        });
    }

    #[test]
    fn a_call_that_never_answers_is_given_up() {
        runtime().block_on(async {
            let call = pending::<btleplug::Result<()>>();
            let got = within(TICK, &StopFlag::new(), call).await;
            assert!(matches!(got, Err(Trouble::TimedOut(limit)) if limit == TICK));
        });
    }

    #[test]
    fn the_stop_flag_ends_a_wait() {
        runtime().block_on(async {
            let stop = StopFlag::new();
            let other = stop.clone();
            tokio::spawn(async move {
                sleep(TICK).await;
                other.stop();
            });
            let started = Instant::now();
            let got = within(LONG, &stop, pending::<btleplug::Result<()>>()).await;
            assert!(matches!(got, Err(Trouble::Stopped)));
            assert!(started.elapsed() < LONG / 2);
            // Once set, nothing more is waited for, and no call is made.
            let got = within(LONG, &stop, ready(Ok(()))).await;
            assert!(matches!(got, Err(Trouble::Stopped)));
            assert!(!pause(LONG, &stop).await);
        });
    }

    #[test]
    fn a_pause_lasts_its_time() {
        runtime().block_on(async {
            let started = Instant::now();
            let time = TICK + TICK / 2;
            assert!(pause(time, &StopFlag::new()).await);
            assert!(started.elapsed() >= time);
            assert!(pause(Duration::ZERO, &StopFlag::new()).await);
        });
    }

    #[test]
    fn what_a_stream_gives_is_recorded_in_order() {
        let args = RecordArgs {
            device: "x".to_owned(),
            characteristics: Vec::new(),
            out: None,
            seconds: None,
            scan_seconds: 1,
            quiet: true,
        };
        let notification = |byte| ValueNotification {
            uuid: uuid_from_u16(0xffe1),
            service_uuid: uuid_from_u16(0xffe0),
            value: vec![byte],
        };
        let (_, records) = recorded(
            "stream",
            |path| {
                let args = RecordArgs {
                    out: Some(path),
                    ..args
                };
                session_config(&args, 0, &Device::default(), &[])
            },
            |sink| {
                let stream = tokio_stream::iter((0..50).map(notification));
                runtime().block_on(read(Box::pin(stream), "ID".to_owned(), sink.clone()));
            },
        );
        let bytes: Vec<Payload> = records
            .into_iter()
            .filter_map(|record| match record {
                Record::Event(event) => Some(event.payload),
                _ => None,
            })
            .collect();
        let expected: Vec<Payload> = (0..50).map(|byte| Payload::Bytes(vec![byte])).collect();
        assert_eq!(bytes, expected);
    }
}
