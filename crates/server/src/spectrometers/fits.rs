use sdrmm_recorder::{FitsError, FitsImage};
use sdrmm_wire::SkyUnit;

use super::reduce::{Capture, Measured};

const METRES_PER_KM: f64 = 1_000.0;

/// The reduced spectrum of one integration on its frequency axis, with what a reader needs to
/// place it on the sky and refer it to the local standard of rest.
pub(super) fn spectrum(capture: &Capture, measured: &Measured) -> Result<Vec<u8>, FitsError> {
    let (spectrum, reading) = (&measured.spectrum, &measured.reading);
    let pixels: Vec<f32> = spectrum
        .values
        .iter()
        .map(|bin| bin.unwrap_or(f32::NAN))
        .collect();
    let image = FitsImage::new(&[pixels.len()], pixels)?;
    let image = match spectrum.unit {
        SkyUnit::Kelvin => image
            .text("BTYPE", "Antenna temperature", "")
            .text("BUNIT", "K", ""),
        SkyUnit::Ratio => image.text("BTYPE", "Excess over system noise", "As a fraction of it"),
    };
    let image = image
        .text("CTYPE1", "FREQ", "Frequency at the antenna")
        .number("CRVAL1", spectrum.first_hz, "[Hz] Centre of the first bin")
        .number("CDELT1", spectrum.step_hz, "[Hz] Bin width")
        .number("CRPIX1", 1.0, "")
        .text("CUNIT1", "Hz", "")
        .number(
            "RESTFRQ",
            reading.rest_hz,
            "[Hz] Rest frequency of the line",
        )
        .text("SPECSYS", "TOPOCENT", "Frame of the frequency axis")
        .text(
            "DATE-OBS",
            &capture.started.to_string(),
            "Start of the integration, UTC",
        )
        .number("EXPTIME", capture.seconds, "[s] Integration time")
        .number(
            "TSYS",
            reading.system_k.unwrap_or(f64::NAN),
            "[K] System temperature",
        )
        .text("TELESCOP", "SDRmm", "");
    Ok(match capture.look {
        Some(look) => image
            .number(
                "VELOSYS",
                look.lsr_km_s * METRES_PER_KM,
                "[m/s] Add to a velocity to refer it to the LSR",
            )
            .text("RADESYS", "FK5", "")
            .number("EQUINOX", 2_000.0, "")
            .number("RA", look.pointing.ra_deg, "[deg] Right ascension, J2000")
            .number("DEC", look.pointing.dec_deg, "[deg] Declination, J2000")
            .number(
                "GLON",
                look.pointing.longitude_deg,
                "[deg] Galactic longitude",
            )
            .number(
                "GLAT",
                look.pointing.latitude_deg,
                "[deg] Galactic latitude",
            )
            .number(
                "AZIMUTH",
                look.pointing.azimuth_deg,
                "[deg] From north through east",
            )
            .number(
                "ELEVATIO",
                look.pointing.elevation_deg,
                "[deg] Over the horizon",
            )
            .number("SITELAT", look.site.latitude_deg, "[deg] Antenna latitude")
            .number(
                "SITELONG",
                look.site.longitude_deg,
                "[deg] Antenna longitude, east",
            )
            .number("SITEELEV", look.site.altitude_m, "[m] Antenna height"),
        None => image,
    }
    .bytes())
}
