use super::frame::PAGE_BYTES;
use crate::Region;

const FIRST_WRITE_CODE: u8 = 0x90;

/// What the firmware takes writes for, in the order of its write codes. The first page of a
/// segment erases all of it; every later page only clears bits.
pub static SEGMENTS: [Region; 9] = [
    Region::fixed("settings", 0x0_2000, 0x0_0400),
    Region::fixed("channels", 0x0_4000, 0x0_c000),
    Region::fixed("VFO", 0x1_c000, 0x0_0400),
    Region::fixed("zones", 0x1_e000, 0x2_0000),
    Region::packed("contacts", 0x5_e000, 0x3_4000, 8),
    Region::fixed("group lists", 0xc_6000, 0x0_5000),
    Region::fixed("keys", 0xd_0000, 0x0_3000),
    Region::fixed("messages", 0xd_6000, 0x0_1000),
    Region::fixed("FM radio", 0xf_0000, 0x0_1000),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub code: u8,
    pub page: u16,
}

pub fn segment_at(addr: u32) -> Option<Region> {
    SEGMENTS
        .iter()
        .find(|segment| (segment.addr..segment.end()).contains(&addr))
        .copied()
}

pub fn place(addr: u32) -> Option<Placement> {
    let segment = segment_at(addr)?;
    let number = SEGMENTS
        .iter()
        .position(|other| other.addr == segment.addr)?;
    let offset = addr - segment.addr;
    if !offset.is_multiple_of(PAGE_BYTES as u32) {
        return None;
    }
    Some(Placement {
        code: FIRST_WRITE_CODE + u8::try_from(number).ok()?,
        page: u16::try_from(offset / PAGE_BYTES as u32).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_maps_to_its_write_code_and_page() {
        let at = |addr| place(addr).map(|at| (at.code, at.page));
        assert_eq!(at(0x2000), Some((0x90, 0)));
        assert_eq!(at(0x4800), Some((0x91, 2)));
        assert_eq!(at(0x9_1c00), Some((0x94, 207)));
        assert_eq!(at(0xf_0c00), Some((0x98, 3)));
    }

    #[test]
    fn gaps_and_misalignment_have_no_placement() {
        for addr in [0x0000, 0x2400, 0x4010, 0x1_c400, 0xf_1000] {
            assert_eq!(place(addr), None, "{addr:#x}");
        }
    }

    #[test]
    fn segments_hold_whole_pages() {
        for segment in &SEGMENTS {
            assert_eq!(segment.len as usize % PAGE_BYTES, 0, "{}", segment.name);
        }
    }
}
