use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use rustix::io::Errno;
use sdrmm_device::lock;

use crate::{
    discovery,
    error::{Error, Result},
    protocol::{self, REPORT_LEN, Report},
    radio::Link,
    raw::{
        Assembler, PACKET_BYTES, PACKETS, Packet, Pump, PumpState, RawStream, SAMPLES_PER_PACKET,
        TRANSFERS,
    },
};

mod usbfs;

use usbfs::{IsoPacket, IsoUrb, URB_ISO_ASAP, URB_TYPE_ISO, UrbHeader, UsbFs};

const INTERFACES: [u8; 3] = [0, 1, 2];
const STREAM_INTERFACE: u8 = 1;
const STREAM_ALT: u8 = 1;
const SAMPLES_IN: u8 = 0x81;
const HID_OUT: u8 = 0x02;
const HID_IN: u8 = 0x82;
const HID_TIMEOUT: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(100);
const QUEUED: Duration = Duration::from_millis((TRANSFERS * PACKETS) as u64);
const DRAIN: Duration = Duration::from_secs(1);
const SET_CUR: u8 = 0x01;
const CLASS_ENDPOINT_OUT: u8 = 0x22;
const SAMPLING_FREQ_CONTROL: u16 = 0x0100;

pub(crate) use crate::raw::{BLOCK_SAMPLES, FORMAT, RawStream as Stream};

struct Pinned {
    urbs: Box<[IsoUrb]>,
    buffers: Vec<Box<[u8]>>,
}

unsafe impl Send for Pinned {}

impl std::fmt::Debug for Pinned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pinned")
            .field("transfers", &self.urbs.len())
            .field("buffers", &self.buffers.len())
            .finish()
    }
}

#[derive(Debug)]
struct Claimed {
    node: UsbFs,
    pinned: Mutex<Vec<Pinned>>,
}

impl Claimed {
    fn new(node: UsbFs) -> Self {
        Self {
            node,
            pinned: Mutex::new(Vec::new()),
        }
    }

    fn keep(&self, pinned: Pinned) {
        lock(&self.pinned).push(pinned);
    }

    #[cfg(test)]
    fn pinned(&self) -> usize {
        lock(&self.pinned).len()
    }
}

impl Drop for Claimed {
    fn drop(&mut self) {
        for interface in INTERFACES {
            self.node.release_and_reconnect(interface);
        }
    }
}

fn node(info: &nusb::DeviceInfo) -> PathBuf {
    PathBuf::from(format!(
        "/dev/bus/usb/{:03}/{:03}",
        info.busnum(),
        info.device_address()
    ))
}

pub(crate) fn open(key: &str) -> Result<(Control, Port)> {
    let usb = Claimed::new(UsbFs::open(&node(&discovery::find(key)?))?);
    for interface in INTERFACES {
        usb.node.disconnect_claim(interface)?;
    }
    let usb = Arc::new(usb);
    Ok((Control { usb: usb.clone() }, Port { usb }))
}

pub(crate) struct Control {
    usb: Arc<Claimed>,
}

impl Link for Control {
    fn exchange(&mut self, request: &Report) -> Result<Report> {
        let mut out = *request;
        self.usb.node.transfer(HID_OUT, &mut out, HID_TIMEOUT)?;
        let deadline = Instant::now() + HID_TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let timeout = Error::Timeout {
                operation: protocol::name_of(request[0]),
                timeout: HID_TIMEOUT,
            };
            if left.is_zero() {
                return Err(timeout);
            }
            let mut reply = [0u8; REPORT_LEN];
            match self.usb.node.transfer(HID_IN, &mut reply, left) {
                Ok(_) if reply[0] == request[0] => return Ok(reply),
                Ok(_) => {}
                Err(Error::Usbfs {
                    errno: Errno::TIMEDOUT,
                    ..
                }) => return Err(timeout),
                Err(error) => return Err(error),
            }
        }
    }
}

pub(crate) struct Port {
    usb: Arc<Claimed>,
}

impl Port {
    pub(crate) fn start(&self) -> Result<Stream> {
        self.usb.node.set_interface(STREAM_INTERFACE, STREAM_ALT)?;
        let mut rate = protocol::SAMPLE_RATE_HZ.to_le_bytes()[..3].to_vec();
        if let Err(error) = self.usb.node.control_out(
            CLASS_ENDPOINT_OUT,
            SET_CUR,
            SAMPLING_FREQ_CONTROL,
            SAMPLES_IN.into(),
            &mut rate,
        ) {
            tracing::debug!("funcube sample rate request: {error}");
        }
        let mut pump = IsoPump::new(self.usb.clone());
        for index in 0..TRANSFERS {
            pump.submit(index)?;
        }
        RawStream::spawn(pump)
    }
}

struct IsoPump {
    usb: Arc<Claimed>,
    urbs: Box<[IsoUrb]>,
    buffers: Vec<Box<[u8]>>,
    in_flight: [bool; TRANSFERS],
}

unsafe impl Send for IsoPump {}

fn empty_urb() -> IsoUrb {
    IsoUrb {
        header: UrbHeader {
            kind: URB_TYPE_ISO,
            endpoint: SAMPLES_IN,
            status: 0,
            flags: URB_ISO_ASAP,
            buffer: std::ptr::null_mut(),
            buffer_length: 0,
            actual_length: 0,
            start_frame: 0,
            number_of_packets: 0,
            error_count: 0,
            signal: 0,
            context: std::ptr::null_mut(),
        },
        packets: [IsoPacket::default(); PACKETS],
    }
}

impl IsoPump {
    fn new(usb: Arc<Claimed>) -> Self {
        Self {
            usb,
            urbs: (0..TRANSFERS).map(|_| empty_urb()).collect(),
            buffers: (0..TRANSFERS)
                .map(|_| vec![0u8; PACKETS * PACKET_BYTES].into_boxed_slice())
                .collect(),
            in_flight: [false; TRANSFERS],
        }
    }

    fn submit(&mut self, index: usize) -> Result<()> {
        let buffer = self.buffers[index].as_mut_ptr();
        let urb = &mut self.urbs[index];
        urb.header.buffer = buffer.cast();
        urb.header.buffer_length = (PACKETS * PACKET_BYTES) as i32;
        urb.header.number_of_packets = PACKETS as i32;
        urb.header.status = 0;
        urb.header.actual_length = 0;
        urb.packets.fill(IsoPacket {
            length: PACKET_BYTES as u32,
            actual_length: 0,
            status: 0,
        });
        unsafe { self.usb.node.submit(&raw mut *urb) }?;
        self.in_flight[index] = true;
        Ok(())
    }

    fn reaped(&mut self, urb: *mut IsoUrb) -> Result<usize> {
        let index = self
            .urbs
            .iter_mut()
            .position(|owned| std::ptr::eq(&raw mut *owned, urb))
            .ok_or(Error::protocol(
                "reap transfer",
                "the kernel returned a transfer it was never given",
            ))?;
        self.in_flight[index] = false;
        Ok(index)
    }

    fn complete(&mut self, index: usize, assembler: &mut Assembler) -> Result<()> {
        let urb = &self.urbs[index];
        let status = -urb.header.status;
        if status == Errno::NODEV.raw_os_error() || status == Errno::SHUTDOWN.raw_os_error() {
            return Err(Error::usbfs("isochronous transfer")(Errno::NODEV));
        }
        let packets = urb.packets.iter().enumerate().map(|(slot, packet)| Packet {
            offset: slot * PACKET_BYTES,
            length: packet.actual_length as usize,
            ok: packet.status == 0,
        });
        assembler.transfer(&self.buffers[index], packets);
        Ok(())
    }

    fn drain(&mut self) -> bool {
        for index in 0..TRANSFERS {
            if self.in_flight[index] {
                unsafe { self.usb.node.discard(&raw mut self.urbs[index]) };
            }
        }
        let deadline = Instant::now() + DRAIN;
        while self.in_flight.contains(&true) && Instant::now() < deadline {
            if self.usb.node.wait(POLL).is_err() {
                break;
            }
            while let Ok(Some(urb)) = self.usb.node.reap() {
                if self.reaped(urb).is_err() {
                    break;
                }
            }
        }
        !self.in_flight.contains(&true)
    }

    fn reap_all(&mut self, assembler: &mut Assembler) -> Result<usize> {
        let mut reaped = 0;
        while let Some(urb) = self.usb.node.reap()? {
            let index = self.reaped(urb)?;
            self.complete(index, assembler)?;
            reaped += 1;
        }
        Ok(reaped)
    }

    fn resubmit(&mut self) -> Result<()> {
        for index in 0..TRANSFERS {
            if !self.in_flight[index] {
                self.submit(index)?;
            }
        }
        Ok(())
    }

    fn abandoned(&mut self) -> Pinned {
        Pinned {
            urbs: std::mem::replace(&mut self.urbs, Vec::new().into_boxed_slice()),
            buffers: std::mem::take(&mut self.buffers),
        }
    }
}

impl Pump for IsoPump {
    fn run(mut self, assembler: &mut Assembler, state: &PumpState) -> Result<()> {
        let mut refilled = Instant::now();
        while !state.stopping() && !assembler.is_closed() {
            self.usb.node.wait(POLL)?;
            if self.reap_all(assembler)? == 0 || state.stopping() {
                continue;
            }
            let now = Instant::now();
            if !self.in_flight.contains(&true) {
                tracing::warn!("funcube transfers ran dry; samples were lost");
                assembler.lost(ran_dry_loss(now.saturating_duration_since(refilled)));
            }
            self.resubmit()?;
            refilled = now;
        }
        Ok(())
    }
}

/// Samples the radio sent while every transfer sat reaped: the wait since the queue was last
/// refilled, beyond the time that queue could hold.
fn ran_dry_loss(waited: Duration) -> u64 {
    let unheld = waited.saturating_sub(QUEUED);
    (unheld.as_micros() * u128::from(SAMPLES_PER_PACKET) / 1000) as u64
}

impl Drop for IsoPump {
    fn drop(&mut self) {
        if !self.drain() {
            tracing::warn!(
                "funcube transfers stayed with the kernel; their buffers are held until the device is closed"
            );
            let abandoned = self.abandoned();
            self.usb.keep(abandoned);
        }
        if let Err(error) = self.usb.node.set_interface(STREAM_INTERFACE, 0) {
            tracing::debug!("funcube stream interface left streaming: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_queue_that_ran_dry_books_the_wait_beyond_what_it_held() {
        assert_eq!(ran_dry_loss(Duration::ZERO), 0);
        assert_eq!(ran_dry_loss(QUEUED), 0);
        assert_eq!(
            ran_dry_loss(QUEUED + Duration::from_millis(100)),
            19_200,
            "100 ms at 192 kS/s"
        );
    }

    #[test]
    fn transfers_the_kernel_still_owns_outlive_the_pump() {
        let claimed = Claimed::new(
            UsbFs::open(std::path::Path::new("/dev/null")).expect("a node to hold them against"),
        );
        assert_eq!(claimed.pinned(), 0);
        claimed.keep(Pinned {
            urbs: (0..TRANSFERS).map(|_| empty_urb()).collect(),
            buffers: (0..TRANSFERS)
                .map(|_| vec![0u8; PACKETS * PACKET_BYTES].into_boxed_slice())
                .collect(),
        });
        assert_eq!(
            claimed.pinned(),
            1,
            "buffers the kernel may still write to are freed with the file descriptor"
        );
    }
}
