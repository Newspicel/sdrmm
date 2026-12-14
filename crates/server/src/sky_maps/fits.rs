use sdrmm_recorder::{FitsError, FitsImage};
use sdrmm_wire::{SettingChoice, SkyFrame, SkyMapParams, SkyQuantity, SkyUnit, sky_map::SkyChart};

const HALF_TURN: f64 = 180.0;
const POLE: f64 = 90.0;

fn unit(quantity: SkyQuantity, unit: SkyUnit) -> &'static str {
    match (quantity, unit) {
        (SkyQuantity::Power, _) => "dB",
        (SkyQuantity::Integral, SkyUnit::Kelvin) => "K km s-1",
        (SkyQuantity::Integral, SkyUnit::Ratio) => "% km s-1",
        (_, SkyUnit::Kelvin) => "K",
        (_, SkyUnit::Ratio) => "%",
    }
}

/// The map as an all sky image in plate carree, longitude growing to the left as the sky is
/// seen from inside, zero in the middle. A cell nothing was measured in is blank.
pub(super) fn map(settings: &SkyMapParams, chart: &SkyChart) -> Result<Vec<u8>, FitsError> {
    let (columns, rows) = (settings.columns() as usize, settings.rows() as usize);
    let mut pixels = vec![f32::NAN; columns * rows];
    for cell in &chart.cells {
        let east = (cell.longitude_deg + HALF_TURN).rem_euclid(2.0 * HALF_TURN) - HALF_TURN;
        let column = ((HALF_TURN - east) / settings.cell_deg).floor() as usize;
        let row = ((cell.latitude_deg + POLE) / settings.cell_deg).floor() as usize;
        if let Some(pixel) = pixels.get_mut(row.min(rows - 1) * columns + column.min(columns - 1)) {
            *pixel = cell.value as f32;
        }
    }
    let (longitude, latitude) = match settings.frame {
        SkyFrame::Galactic => ("GLON-CAR", "GLAT-CAR"),
        SkyFrame::Equatorial => ("RA---CAR", "DEC--CAR"),
    };
    let image = FitsImage::new(&[columns, rows], pixels)?
        .text("BTYPE", settings.quantity.choice_label(), "")
        .text("BUNIT", unit(settings.quantity, chart.unit), "")
        .text("CTYPE1", longitude, "")
        .number("CRVAL1", 0.0, "[deg]")
        .number("CDELT1", -settings.cell_deg, "[deg]")
        .number("CRPIX1", columns as f64 / 2.0 + 0.5, "")
        .text("CUNIT1", "deg", "")
        .text("CTYPE2", latitude, "")
        .number("CRVAL2", 0.0, "[deg]")
        .number("CDELT2", settings.cell_deg, "[deg]")
        .number("CRPIX2", rows as f64 / 2.0 + 0.5, "")
        .text("CUNIT2", "deg", "")
        .text("TELESCOP", "SDRmm", "");
    Ok(match settings.frame {
        SkyFrame::Galactic => image,
        SkyFrame::Equatorial => image
            .text("RADESYS", "FK5", "")
            .number("EQUINOX", 2_000.0, ""),
    }
    .bytes())
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::SkyMapCell;

    use super::*;

    const BLOCK: usize = 2_880;

    fn pixel(file: &[u8], header_blocks: usize, index: usize) -> f32 {
        let at = header_blocks * BLOCK + index * 4;
        f32::from_be_bytes([file[at], file[at + 1], file[at + 2], file[at + 3]])
    }

    fn chart(cells: &[(f64, f64, f64)]) -> SkyChart {
        SkyChart {
            unit: SkyUnit::Kelvin,
            left_out: 0,
            cells: cells
                .iter()
                .map(|&(longitude_deg, latitude_deg, value)| SkyMapCell {
                    longitude_deg,
                    latitude_deg,
                    value,
                    seconds: 60.0,
                    readings: 1,
                })
                .collect(),
        }
    }

    #[test]
    fn the_centre_of_the_galaxy_lands_in_the_middle() {
        let settings = SkyMapParams {
            cell_deg: 10.0,
            ..SkyMapParams::default()
        };
        let cells = [(5.0, 5.0, 1.0), (355.0, -5.0, 2.0), (175.0, 85.0, 3.0)];
        let file = map(&settings, &chart(&cells)).expect("a file");
        let header = String::from_utf8_lossy(&file[..BLOCK]).into_owned();
        assert!(
            header.contains("NAXIS1  =                   36"),
            "{header}"
        );
        assert!(
            header.contains("NAXIS2  =                   18"),
            "{header}"
        );
        assert!(header.contains("CTYPE1  = 'GLON-CAR'"), "{header}");
        assert!(header.contains("BUNIT   = 'K km s-1'"), "{header}");
        assert_eq!(file.len(), BLOCK * 2);
        assert_eq!(pixel(&file, 1, 9 * 36 + 17), 1.0);
        assert_eq!(pixel(&file, 1, 8 * 36 + 18), 2.0);
        assert_eq!(pixel(&file, 1, 17 * 36), 3.0);
        assert!(pixel(&file, 1, 0).is_nan());
    }

    #[test]
    fn an_equatorial_map_names_its_frame() {
        let settings = SkyMapParams {
            frame: SkyFrame::Equatorial,
            quantity: SkyQuantity::Power,
            ..SkyMapParams::default()
        };
        let file = map(&settings, &chart(&[])).expect("a file");
        let header = String::from_utf8_lossy(&file[..BLOCK]).into_owned();
        assert!(header.contains("CTYPE1  = 'RA---CAR'"), "{header}");
        assert!(header.contains("RADESYS = 'FK5     '"), "{header}");
        assert!(header.contains("BUNIT   = 'dB      '"), "{header}");
    }
}
