use super::{L1Error, Reader, Writer};
use crate::atsc3::{CodeRate, FecFrame, FecType, Modulation, OuterCode, TimeInterleaving};

/// Channel bonding of one PLP (A/322 9.3.6).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bonding {
    /// `L1D_plp_num_channel_bonded`: other channels this PLP is bonded with.
    pub channels: u8,
    pub format: u8,
    /// `L1D_plp_bonded_rf_id` for `k = 0..=channels`, as Table 9.8 loops.
    pub rf_ids: [u8; 8],
}

/// MIMO precoding options of one PLP (A/322 9.3.7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MimoPlp {
    pub stream_combining: bool,
    pub iq_interleaving: bool,
    pub phase_hopping: bool,
}

/// A dispersed PLP's subslices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Subslicing {
    /// Subslices, 2 to 16384.
    pub count: u16,
    pub interval: u32,
}

/// Convolutional time interleaver parameters (A/322 9.3.9.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cti {
    /// `N_rows`, from `L1D_plp_CTI_depth` and extended interleaving.
    pub rows: u16,
    /// The commutator position at the start of the subframe.
    pub start_row: u16,
}

/// Hybrid time interleaver parameters (A/322 9.3.9.2), counts as they are, not less one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hti {
    pub inter_subframe: bool,
    /// `N_TI` within a subframe, or `N_IU` across subframes.
    pub ti_blocks: u8,
    pub fec_blocks_max: u16,
    /// FEC blocks per interleaving frame: one entry within a subframe; across subframes the
    /// frame beginning now first, then the frames that began before.
    pub fec_blocks: [u16; 16],
    pub cell_interleaver: bool,
}

impl Hti {
    /// The entries of [`Self::fec_blocks`] L1-Detail sent.
    #[must_use]
    pub fn sent_fec_blocks(&self) -> &[u16] {
        let count = if self.inter_subframe {
            usize::from(self.ti_blocks)
        } else {
            1
        };
        &self.fec_blocks[..count.min(16)]
    }
}

/// Parameters only a core PLP carries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Core {
    pub subslicing: Option<Subslicing>,
    /// `L1D_plp_TI_extended_interleaving`, sent only for time interleaved QPSK.
    pub extended: bool,
    pub cti: Option<Cti>,
    pub hti: Option<Hti>,
}

/// One PLP of a subframe (A/322 Table 9.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plp {
    pub id: u8,
    pub lls: bool,
    /// 0 for the core layer.
    pub layer: u8,
    pub start: u32,
    pub size: u32,
    pub scrambler: u8,
    pub fec: FecType,
    pub modulation: Modulation,
    pub rate: CodeRate,
    pub ti: TimeInterleaving,
    /// `L1D_plp_fec_block_start` without time interleaving, `L1D_plp_CTI_fec_block_start`
    /// with the convolutional one.
    pub fec_block_start: Option<u32>,
    pub bonding: Option<Bonding>,
    pub mimo: Option<MimoPlp>,
    pub core: Option<Core>,
    /// `L1D_plp_ldm_injection_level` of an enhanced PLP.
    pub injection_level: Option<u8>,
}

impl Default for Plp {
    fn default() -> Self {
        Self {
            id: 0,
            lls: false,
            layer: 0,
            start: 0,
            size: 0,
            scrambler: 0,
            fec: FecType {
                outer: OuterCode::Bch,
                frame: FecFrame::Long,
            },
            modulation: Modulation::Qpsk,
            rate: CodeRate::R2_15,
            ti: TimeInterleaving::Off,
            fec_block_start: None,
            bonding: None,
            mimo: None,
            core: Some(Core::default()),
            injection_level: None,
        }
    }
}

/// `N_rows` for `L1D_plp_CTI_depth` (Table 9.24).
const fn cti_rows(depth: u32, extended: bool) -> Option<u16> {
    match (depth, extended) {
        (0, _) => Some(512),
        (1, _) => Some(724),
        (2, false) => Some(887),
        (2, true) => Some(1254),
        (3, false) => Some(1024),
        (3, true) => Some(1448),
        _ => None,
    }
}

fn cti_depth(rows: u16, extended: bool) -> Result<u32, L1Error> {
    (0..4)
        .find(|&depth| cti_rows(depth, extended) == Some(rows))
        .ok_or(L1Error::Range {
            field: "L1D_plp_CTI_depth",
        })
}

const fn fec_code(fec: FecType) -> u32 {
    let outer = match fec.outer {
        OuterCode::Bch => 0,
        OuterCode::Crc => 2,
        OuterCode::None => 4,
    };
    outer + matches!(fec.frame, FecFrame::Long) as u32
}

const fn modulation_code(modulation: Modulation) -> u32 {
    match modulation {
        Modulation::Qpsk => 0,
        Modulation::Qam16 => 1,
        Modulation::Qam64 => 2,
        Modulation::Qam256 => 3,
        Modulation::Qam1024 => 4,
        Modulation::Qam4096 => 5,
    }
}

impl Plp {
    /// Cells in one FEC block, `N_cells = N_ldpc / eta_mod`.
    #[must_use]
    pub const fn fec_block_cells(&self) -> usize {
        self.fec.frame.bits() / self.modulation.bits()
    }

    /// Whether extended interleaving is signalled for this PLP at all.
    const fn carries_extended(&self) -> bool {
        !matches!(self.ti, TimeInterleaving::Off) && matches!(self.modulation, Modulation::Qpsk)
    }

    pub(super) fn read(
        &mut self,
        bits: &mut Reader<'_>,
        bonded: bool,
        mimo: bool,
    ) -> Result<(), L1Error> {
        self.id = bits.take(6)? as u8;
        self.lls = bits.flag()?;
        self.layer = bits.take(2)? as u8;
        self.start = bits.take(24)?;
        self.size = bits.take(24)?;
        self.scrambler = bits.take(2)? as u8;
        self.fec = bits.typed(4, "L1D_plp_fec_type", FecType::from_signalled)?;
        self.modulation = bits.typed(4, "L1D_plp_mod", Modulation::from_signalled)?;
        self.rate = bits.typed(4, "L1D_plp_cod", CodeRate::from_signalled)?;
        self.ti = bits.typed(2, "L1D_plp_TI_mode", TimeInterleaving::from_signalled)?;
        self.fec_block_start = match self.ti {
            TimeInterleaving::Off => Some(bits.take(15)?),
            TimeInterleaving::Convolutional => Some(bits.take(22)?),
            TimeInterleaving::Hybrid => None,
        };
        self.bonding = if bonded {
            Some(read_bonding(bits)?)
        } else {
            None
        };
        self.mimo = if mimo {
            Some(MimoPlp {
                stream_combining: bits.flag()?,
                iq_interleaving: bits.flag()?,
                phase_hopping: bits.flag()?,
            })
        } else {
            None
        };
        if self.layer == 0 {
            self.core = Some(self.read_core(bits)?);
            self.injection_level = None;
        } else {
            self.core = None;
            self.injection_level = Some(bits.take(5)? as u8);
        }
        Ok(())
    }

    fn read_core(&self, bits: &mut Reader<'_>) -> Result<Core, L1Error> {
        let mut core = Core::default();
        if bits.flag()? {
            core.subslicing = Some(Subslicing {
                count: bits.take(14)? as u16 + 1,
                interval: bits.take(24)?,
            });
        }
        core.extended = self.carries_extended() && bits.flag()?;
        match self.ti {
            TimeInterleaving::Off => {}
            TimeInterleaving::Convolutional => {
                let depth = bits.take(3)?;
                let rows = cti_rows(depth, core.extended).ok_or(L1Error::Reserved {
                    field: "L1D_plp_CTI_depth",
                    value: depth,
                })?;
                core.cti = Some(Cti {
                    rows,
                    start_row: bits.take(11)? as u16,
                });
            }
            TimeInterleaving::Hybrid => core.hti = Some(read_hti(bits)?),
        }
        Ok(core)
    }

    pub(super) fn write(&self, out: &mut Writer, bonded: bool, mimo: bool) -> Result<(), L1Error> {
        out.put(self.id.into(), 6, "L1D_plp_id")?;
        out.flag(self.lls);
        out.put(self.layer.into(), 2, "L1D_plp_layer")?;
        out.put(self.start, 24, "L1D_plp_start")?;
        out.put(self.size, 24, "L1D_plp_size")?;
        out.put(self.scrambler.into(), 2, "L1D_plp_scrambler_type")?;
        out.put(fec_code(self.fec), 4, "L1D_plp_fec_type")?;
        out.put(modulation_code(self.modulation), 4, "L1D_plp_mod")?;
        out.put(self.rate as u32, 4, "L1D_plp_cod")?;
        out.put(self.ti as u32, 2, "L1D_plp_TI_mode")?;
        match (self.ti, self.fec_block_start) {
            (TimeInterleaving::Off, Some(start)) => {
                out.put(start, 15, "L1D_plp_fec_block_start")?;
            }
            (TimeInterleaving::Convolutional, Some(start)) => {
                out.put(start, 22, "L1D_plp_CTI_fec_block_start")?;
            }
            (TimeInterleaving::Hybrid, None) => {}
            _ => {
                return Err(L1Error::Range {
                    field: "L1D_plp_fec_block_start",
                });
            }
        }
        match (bonded, self.bonding) {
            (true, Some(bonding)) => write_bonding(&bonding, out)?,
            (false, None) => {}
            _ => {
                return Err(L1Error::Range {
                    field: "L1D_plp_num_channel_bonded",
                });
            }
        }
        match (mimo, self.mimo) {
            (true, Some(options)) => {
                out.flag(options.stream_combining);
                out.flag(options.iq_interleaving);
                out.flag(options.phase_hopping);
            }
            (false, None) => {}
            _ => {
                return Err(L1Error::Range {
                    field: "L1D_plp_mimo",
                });
            }
        }
        match (self.layer, self.core, self.injection_level) {
            (0, Some(core), None) => self.write_core(&core, out),
            (1.., None, Some(level)) => out.put(level.into(), 5, "L1D_plp_ldm_injection_level"),
            _ => Err(L1Error::Range {
                field: "L1D_plp_layer",
            }),
        }
    }

    fn write_core(&self, core: &Core, out: &mut Writer) -> Result<(), L1Error> {
        out.flag(core.subslicing.is_some());
        if let Some(subslicing) = core.subslicing {
            out.count(subslicing.count.into(), 14, "L1D_plp_num_subslices")?;
            out.put(subslicing.interval, 24, "L1D_plp_subslice_interval")?;
        }
        if self.carries_extended() {
            out.flag(core.extended);
        } else if core.extended {
            return Err(L1Error::Range {
                field: "L1D_plp_TI_extended_interleaving",
            });
        }
        match (self.ti, core.cti, core.hti) {
            (TimeInterleaving::Off, None, None) => Ok(()),
            (TimeInterleaving::Convolutional, Some(cti), None) => {
                out.put(cti_depth(cti.rows, core.extended)?, 3, "L1D_plp_CTI_depth")?;
                out.put(cti.start_row.into(), 11, "L1D_plp_CTI_start_row")
            }
            (TimeInterleaving::Hybrid, None, Some(hti)) => write_hti(&hti, out),
            _ => Err(L1Error::Range {
                field: "L1D_plp_TI_mode",
            }),
        }
    }
}

fn read_bonding(bits: &mut Reader<'_>) -> Result<Bonding, L1Error> {
    let mut bonding = Bonding {
        channels: bits.take(3)? as u8,
        ..Bonding::default()
    };
    if bonding.channels > 0 {
        bonding.format = bits.take(2)? as u8;
        for slot in &mut bonding.rf_ids[..=usize::from(bonding.channels)] {
            *slot = bits.take(3)? as u8;
        }
    }
    Ok(bonding)
}

fn write_bonding(bonding: &Bonding, out: &mut Writer) -> Result<(), L1Error> {
    out.put(bonding.channels.into(), 3, "L1D_plp_num_channel_bonded")?;
    if bonding.channels > 0 {
        out.put(bonding.format.into(), 2, "L1D_plp_channel_bonding_format")?;
        for &id in &bonding.rf_ids[..=usize::from(bonding.channels)] {
            out.put(id.into(), 3, "L1D_plp_bonded_rf_id")?;
        }
    }
    Ok(())
}

fn read_hti(bits: &mut Reader<'_>) -> Result<Hti, L1Error> {
    let mut hti = Hti {
        inter_subframe: bits.flag()?,
        ti_blocks: bits.take(4)? as u8 + 1,
        fec_blocks_max: bits.take(12)? as u16 + 1,
        ..Hti::default()
    };
    let sent = hti.sent_fec_blocks().len();
    for slot in &mut hti.fec_blocks[..sent] {
        *slot = bits.take(12)? as u16 + 1;
    }
    hti.cell_interleaver = bits.flag()?;
    Ok(hti)
}

fn write_hti(hti: &Hti, out: &mut Writer) -> Result<(), L1Error> {
    out.flag(hti.inter_subframe);
    out.count(hti.ti_blocks.into(), 4, "L1D_plp_HTI_num_ti_blocks")?;
    out.count(
        hti.fec_blocks_max.into(),
        12,
        "L1D_plp_HTI_num_fec_blocks_max",
    )?;
    for &blocks in hti.sent_fec_blocks() {
        out.count(blocks.into(), 12, "L1D_plp_HTI_num_fec_blocks")?;
    }
    out.flag(hti.cell_interleaver);
    Ok(())
}
