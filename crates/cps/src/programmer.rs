use std::time::Duration;

use sdrmm_wire::cps::{Codeplug, ConversionReport, RadioIdent};

use crate::{
    CpsError, Image, RadioModel, RadioSession, RegionKind, SerialLink, Transfer, TransferControl,
    WritePlan,
};

const KNOCK_EVERY: Duration = Duration::from_secs(1);

/// Where a transfer runs: what opens the port, passes the time and shows how it goes.
pub trait Host: TransferControl + Sized {
    type Error: From<CpsError>;

    fn open(&self, baud: u32) -> Result<Box<dyn SerialLink>, CpsError>;
    fn pause(&self, time: Duration);
    fn waiting(&self) {}
    fn met(&self, ident: &RadioIdent) {
        let _ = ident;
    }
    fn fitted(&self, report: ConversionReport) {
        let _ = report;
    }
    /// Called before the first byte is changed. From here on nobody knows what the radio holds
    /// until the write ends well.
    fn overwriting(&self) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// What goes into one radio.
pub struct Order {
    pub codeplug: Codeplug,
    /// The image to start from instead of what the radio holds.
    pub backup: Option<Image>,
    /// What fitting the codeplug to the radio already changed.
    pub fitted: Option<ConversionReport>,
}

pub fn identify<H: Host>(radio: &dyn RadioModel, host: &H) -> Result<RadioIdent, H::Error> {
    with_radio(radio, host, |_, ident| Ok(ident.clone()))
}

pub fn read<H: Host>(radio: &dyn RadioModel, host: &H) -> Result<(Codeplug, Image), H::Error> {
    let (image, ident) = with_radio(radio, host, |session, ident| {
        Ok((Transfer::read(radio, session, host)?, ident.clone()))
    })?;
    let mut codeplug = radio.decode(&image)?;
    codeplug.meta.firmware = ident.firmware;
    codeplug.meta.bands = ident.bands;
    Ok((codeplug, image))
}

/// Reads the radio, sends only what differs, and reads that back from a radio that restarts.
pub fn write<H: Host>(radio: &dyn RadioModel, host: &H, order: Order) -> Result<(), H::Error> {
    let Order {
        codeplug,
        backup,
        fitted,
    } = order;
    let plan = with_radio(radio, host, |session, _| {
        let before = Transfer::read(radio, session, host)?;
        let mut after = backup.unwrap_or_else(|| before.clone());
        let report = radio.encode(&codeplug, &mut after)?;
        host.fitted(whole_report(fitted, report));
        let plan = WritePlan::new(session, &before, &after, host)?;
        if !plan.is_empty() {
            host.overwriting()?;
        }
        Transfer::write(session, &plan, host)?;
        Ok(plan)
    })?;
    if radio.restart().is_some() && !plan.is_empty() {
        with_radio(radio, host, |session, _| {
            Ok(Transfer::verify(session, &plan, host)?)
        })?;
    }
    Ok(())
}

/// A stored image, if it holds all that a restore needs.
#[must_use]
pub fn restorable(radio: &dyn RadioModel, bytes: &[u8]) -> Option<Image> {
    let image = Image::from_bytes(bytes)?;
    radio
        .regions()
        .iter()
        .all(|region| {
            matches!(region.kind, RegionKind::Sparse { .. })
                || image.get(region.addr, region.len as usize).is_some()
        })
        .then_some(image)
}

fn whole_report(fitted: Option<ConversionReport>, encoded: ConversionReport) -> ConversionReport {
    let Some(mut report) = fitted else {
        return encoded;
    };
    report.after = encoded.after;
    report.issues.extend(encoded.issues);
    report
}

/// Runs one session, and holds on until a radio that starts over has left its port. The
/// next session then waits for it to come back.
fn with_radio<H: Host, T>(
    radio: &dyn RadioModel,
    host: &H,
    work: impl FnOnce(&mut dyn RadioSession, &RadioIdent) -> Result<T, H::Error>,
) -> Result<T, H::Error> {
    let (mut session, ident) = knock(radio, host)?;
    host.met(&ident);
    let outcome = work(session.as_mut(), &ident);
    let finished = session.finish();
    drop(session);
    if let Some(restart) = radio.restart() {
        host.pause(restart.leaves_within);
    }
    let value = outcome?;
    finished?;
    Ok(value)
}

fn knock<H: Host>(
    radio: &dyn RadioModel,
    host: &H,
) -> Result<(Box<dyn RadioSession>, RadioIdent), CpsError> {
    let patience = radio
        .restart()
        .map_or(Duration::ZERO, |restart| restart.back_within);
    let mut waited = Duration::ZERO;
    loop {
        let error = match enter(radio, host) {
            Ok(entered) => return Ok(entered),
            Err(error @ CpsError::ModelMismatch { .. }) => return Err(error),
            Err(error) => error,
        };
        if waited >= patience {
            return Err(error);
        }
        if host.cancelled() {
            return Err(CpsError::Cancelled);
        }
        host.waiting();
        host.pause(KNOCK_EVERY);
        waited += KNOCK_EVERY;
    }
}

fn enter<H: Host>(
    radio: &dyn RadioModel,
    host: &H,
) -> Result<(Box<dyn RadioSession>, RadioIdent), CpsError> {
    let mut session = radio.open(host.open(radio.baud())?)?;
    let ident = session.identify()?;
    Ok((session, ident))
}
